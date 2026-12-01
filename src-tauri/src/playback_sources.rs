//! Resolve a native playback track into a validated, local or streaming source.
use crate::{
    acquisition::{self, AcquisitionManager},
    models::{Candidate, Settings, Track},
    native_output::{AudioSource, AudioSourceDecoderHint},
    radio::{get_radio_stations_saved, RadioStation},
    storage::Store,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::watch;

use crate::playback_failure::SOULSEEK_DOWNLOAD_REQUIRED;

#[path = "musicbrainz_video_link.rs"]
mod musicbrainz_video_link;
#[path = "playback_match.rs"]
mod policy_matching;
#[path = "spotify_role_context.rs"]
pub(crate) mod spotify_role_context;
#[path = "spotify_role_diagnostics.rs"]
pub(crate) mod spotify_role_diagnostics;

pub(crate) const SOURCE_NO_RESULTS: &str = "No audio results were returned by the available providers. Open the catalog source or choose another source.";
pub(crate) const SOURCE_IDENTITY_REJECTED: &str = "Audio results were found, but none could be verified as the requested recording and version. Open the catalog source or choose another source.";
pub(crate) const SOURCE_MISSING_DURATION: &str = "Audio results were found, but the saved recording has no duration and no source provided enough verified identity evidence. Open the catalog source or choose another source.";
const SOURCE_COMPETING_VERSIONS: &str = "Several distinct versions match this recording, and the catalog does not identify which one was requested. Open the catalog source to specify the version or choose a source manually.";

/// Store methods use a synchronous rusqlite connection. Resolver callers run on
/// Tokio's multithread runtime, so isolate the settings read from async timers
/// while preserving the single-connection mutex and profile-lock ordering.
/// Resolved-stage assessment for the Monochrome lossless resolver: the
/// user's matching level and Flexible options with verified artist aliases,
/// as for every other playback candidate.
fn monochrome_resolver_assessment(
    store: &Store,
    settings: &Settings,
    track: &Track,
    candidate: &Candidate,
) -> crate::recording_match::MatchAssessment {
    crate::recording_match_context::assess_with_context(
        store,
        track,
        candidate,
        settings.matching_level,
        crate::recording_match::MatchStage::Resolved,
        &mut crate::recording_match_context::AssessmentContext::with_flexible_options(
            settings.flexible_matching,
        ),
    )
}

fn store_settings_blocking(store: &Store) -> Result<Settings, String> {
    store.playback_settings()
}

fn run_store_on_blocking_worker<T>(operation: impl FnOnce() -> T) -> T {
    let is_multithread_runtime = tokio::runtime::Handle::try_current()
        .is_ok_and(|handle| handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread);
    if is_multithread_runtime {
        tokio::task::block_in_place(operation)
    } else {
        // Tokio's current-thread runtime (used by lightweight resolver tests)
        // cannot hand off a borrowed Store to spawn_blocking. Production Tauri
        // uses the multithread runtime and takes the branch above.
        operation()
    }
}

pub(crate) const EXTRACTION_ATTEMPTS_EXHAUSTED: &str = "Playback extraction attempts exhausted";

/// Preserve meaningful failure evidence across providers. Provider APIs still
/// return strings; fixed resolver outcomes are classified before inspecting any
/// free-form error so recording metadata cannot imply a network/cancel category.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ResolutionFailureKind {
    NoResults,
    ProviderSearchDeadline,
    ExtractionBudget,
    IdentityRejected,
    SourceOrSearch,
    Retryable,
    Deadline,
    Storage,
    Cancelled,
}

#[derive(Debug)]
struct ResolutionFailure {
    kind: ResolutionFailureKind,
    message: String,
}
impl ResolutionFailure {
    fn new(message: String) -> Self {
        let lower = message.to_ascii_lowercase();
        let kind = if message == "Cancelled" {
            ResolutionFailureKind::Cancelled
        } else if message == "No verified publicly streamable Bandcamp recording was found" {
            ResolutionFailureKind::NoResults
        } else if message == SOURCE_NO_RESULTS
            || lower.starts_with("no playable audio match was found")
        {
            ResolutionFailureKind::NoResults
        } else if provider_search_timeouts_only(&message) {
            // Acquisition receives a provider opportunity, not necessarily the
            // whole operation deadline. Keep this failure visible if it is the
            // only evidence, but do not erase completed identity assessments.
            // The final resolver normalization still enforces the real shared
            // deadline and cancellation, regardless of this error priority.
            ResolutionFailureKind::ProviderSearchDeadline
        } else if [
            SOURCE_IDENTITY_REJECTED,
            SOURCE_MISSING_DURATION,
            SOURCE_COMPETING_VERSIONS,
            "The resolved audio source identity does not match this recording",
        ]
        .contains(&message.as_str())
        {
            ResolutionFailureKind::IdentityRejected
        } else if message == "Audio source storage operation failed"
            || message == crate::playback_failure::EXTRACTOR_TEMP_STORAGE_FULL
        {
            ResolutionFailureKind::Storage
        } else if message == EXTRACTION_ATTEMPTS_EXHAUSTED
            || message == "Playback extraction attempt budget exhausted"
        {
            ResolutionFailureKind::ExtractionBudget
        } else if ["deadline", "timed out", "timeout", "budget"]
            .iter()
            .any(|marker| lower.contains(marker))
        {
            ResolutionFailureKind::Deadline
        } else if [
            "network",
            "connection",
            "temporarily unavailable",
            "rate limit",
            "http 429",
            "http 500",
            "http 502",
            "http 503",
            "http 504",
            "http status 429",
            "http status 500",
            "http status 502",
            "http status 503",
            "http status 504",
        ]
        .iter()
        .any(|marker| lower.contains(marker))
        {
            ResolutionFailureKind::Retryable
        } else {
            ResolutionFailureKind::SourceOrSearch
        };
        Self { kind, message }
    }
    fn preferred(self, other: Self) -> Self {
        // Stable provider order breaks equal-category ties, never completion
        // timing. A later empty search cannot erase a source/network failure.
        if other.kind > self.kind
            || (other.kind == self.kind
                && other.message == crate::playback_failure::EXTRACTOR_TEMP_STORAGE_FULL)
        {
            other
        } else {
            self
        }
    }
}
/// A provider search that ran out of its own budget, possibly joined with
/// other providers' search timeouts ("Playback candidate search timed out;
/// soundcloud: search timed out"). It never outranks completed evidence such
/// as an identity rejection from a provider that did finish.
fn provider_search_timeouts_only(message: &str) -> bool {
    let mut parts = message.split("; ").peekable();
    parts.peek().is_some()
        && parts.all(|part| {
            part == "Playback candidate search timed out"
                || part == "Monochrome search timed out"
                || part
                    .strip_suffix(": search timed out")
                    .is_some_and(|provider| {
                        !provider.is_empty()
                            && provider.bytes().all(|byte| byte.is_ascii_lowercase())
                    })
        })
}

fn merge_resolution_errors(preferred: String, fallback: String) -> String {
    ResolutionFailure::new(preferred)
        .preferred(ResolutionFailure::new(fallback))
        .message
}
#[derive(Default)]
struct SerialResolutionFailures {
    had_results: bool,
    failure: Option<ResolutionFailure>,
}
impl SerialResolutionFailures {
    fn record(&mut self, error: String) {
        let error = ResolutionFailure::new(error);
        self.failure = Some(match self.failure.take() {
            Some(prior) => prior.preferred(error),
            None => error,
        });
    }
    fn record_retry_validation_failure(
        &mut self,
        trace: &SourceTrace,
        provider: &str,
        error: String,
        retry_elapsed: Duration,
    ) {
        // The extractor completed, but this retry still failed. Record its
        // entire elapsed time without opening a new provider rescue slot.
        trace.record_provider_attempt(
            provider,
            &error,
            crate::playback_failure::FailureStage::Extraction,
            crate::playback_failure::ProviderAttemptPhase::Extraction,
            Some(retry_elapsed.as_millis().min(u64::MAX as u128) as u64),
        );
        self.record(error);
    }

    fn deadline(&self) -> String {
        match &self.failure {
            Some(error) if error.kind == ResolutionFailureKind::Storage => error.message.clone(),
            _ => PLAYBACK_DEADLINE_MESSAGE.to_owned(),
        }
    }
    fn finish(self, missing_duration: bool) -> String {
        if let Some(error) = self.failure {
            // Rows that completed and were rejected are better evidence than
            // another provider's unfinished search.
            if error.kind > ResolutionFailureKind::NoResults
                && !(self.had_results
                    && error.kind == ResolutionFailureKind::ProviderSearchDeadline)
            {
                return error.message;
            }
        }
        if self.had_results {
            if missing_duration {
                SOURCE_MISSING_DURATION
            } else {
                SOURCE_IDENTITY_REJECTED
            }
        } else {
            SOURCE_NO_RESULTS
        }
        .to_owned()
    }
}

/// Favor the first configured provider while reserving time for later rescues.
fn provider_opportunity_budget(remaining: Duration, providers_left: usize) -> Duration {
    let count = providers_left.max(1).min(u32::MAX as usize) as u32;
    let rescue = Duration::from_secs(4).min(remaining / count);
    remaining.saturating_sub(rescue * (count - 1))
}

/// Absolute monotonic deadline shared by every phase of one playback lookup.
/// Clones preserve the same instant; they never restart the startup budget.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PlaybackDeadline(tokio::time::Instant);

impl PlaybackDeadline {
    pub(crate) fn after(budget: Duration) -> Self {
        Self(tokio::time::Instant::now() + budget)
    }

    pub(crate) fn at(instant: tokio::time::Instant) -> Self {
        Self(instant)
    }

    pub(crate) fn instant(self) -> tokio::time::Instant {
        self.0
    }

    pub(crate) fn remaining(self) -> Duration {
        self.0
            .saturating_duration_since(tokio::time::Instant::now())
    }

    pub(crate) fn cap(self, operation_limit: Duration) -> tokio::time::Instant {
        (tokio::time::Instant::now() + operation_limit).min(self.0)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum PreloadResolution {
    Scheduled {
        handoff: tokio::time::Instant,
    },
    ManualNext {
        startup_deadline: tokio::time::Instant,
    },
    ManualSelection {
        startup_deadline: tokio::time::Instant,
        soft_deadline: tokio::time::Instant,
    },
}

impl PreloadResolution {
    pub(crate) fn deadline(self) -> tokio::time::Instant {
        match self {
            Self::Scheduled { handoff } => handoff,
            Self::ManualNext { startup_deadline }
            | Self::ManualSelection {
                startup_deadline, ..
            } => startup_deadline,
        }
    }
}

/// One playback request has a single budget across searches, extraction, access
/// probes, retries, and provider fallbacks. Per-operation timeouts alone can add
/// up to minutes when several providers fail in sequence.
pub const PLAYBACK_RESOLUTION_DEADLINE: Duration = Duration::from_secs(20);
/// Separate bounded idle lead time for stable next-track source discovery.
/// Stream URLs and decoders are still prepared close to the queue handoff.
pub(crate) const NEXT_SOURCE_DISCOVERY_BUDGET: Duration = Duration::from_secs(45);
/// Leave a small readiness window for output setup before the queue handoff.
/// A fallback that is already ready can be chosen immediately inside this window.
const PREPARATION_HANDOFF_RESERVE: Duration = Duration::from_secs(2);
const PLAYBACK_DEADLINE_MESSAGE: &str =
    "Audio lookup exceeded the playback startup deadline; try again or choose a source";
const ORDINARY_EXTRACTION_LIMIT: usize = 2;

fn normalize_resolver_deadline<T>(
    result: Result<T, String>,
    deadline: PlaybackDeadline,
    cancelled: bool,
) -> Result<T, String> {
    if cancelled {
        Err("Cancelled".into())
    } else if deadline.remaining().is_zero() {
        Err(PLAYBACK_DEADLINE_MESSAGE.into())
    } else {
        result
    }
}

fn is_resolver_deadline_error<T>(result: &Result<T, String>) -> bool {
    result
        .as_ref()
        .err()
        .is_some_and(|error| error == PLAYBACK_DEADLINE_MESSAGE)
}

// Created only when the resolver chooses the original, unedited M3U link
// after ordinary matching. A typed operation-local binding keeps imported
// metadata and other pinned candidates from opting into transport recovery.
#[derive(Clone)]
struct OriginalPlaylistYoutubeLink {
    track_id: String,
    candidate_id: String,
    source_url: String,
}

impl OriginalPlaylistYoutubeLink {
    fn matches(&self, track: &Track, candidate: &Candidate) -> bool {
        track.provider == "import"
            && track.id == self.track_id
            && track.source_url == self.source_url
            && track.local_path.is_none()
            && track.asset_id.is_none()
            && candidate.provider == "youtube"
            && candidate.id == self.candidate_id
            && candidate.url == self.source_url
    }
}

#[derive(Clone)]
pub(crate) struct SourceTrace {
    id: uuid::Uuid,
    started: Instant,
    enabled: bool,
    environment_enabled: bool,
    native_operation_id: Option<String>,
    native_seek_operation_id: Option<String>,
    webview_generation: Option<u64>,
    preparation_handoff: Option<tokio::time::Instant>,
    manual_selection_soft_deadline: Option<tokio::time::Instant>,
    shared_lookup_id: Option<uuid::Uuid>,
    event_provider: Option<&'static str>,
    bound_soundcloud_fallback_search: bool,
    pub(crate) exact_release_projection: bool,
    extraction_attempts: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    extraction_ceiling: usize,
    original_playlist_youtube_link: Option<OriginalPlaylistYoutubeLink>,
    recorded_acquisition_attempt: bool,
    exact_album_audio_counterpart_attempt: bool,
    attempted_sources: std::sync::Arc<std::sync::Mutex<Vec<FailedPlaybackCandidate>>>,
    identity_rejected_sources: std::sync::Arc<std::sync::Mutex<Vec<FailedPlaybackCandidate>>>,
    other_failed_sources: std::sync::Arc<std::sync::Mutex<Vec<FailedPlaybackCandidate>>>,
    provider_attempts:
        std::sync::Arc<std::sync::Mutex<Vec<crate::playback_failure::ProviderAttemptSummary>>>,
    startup_evidence:
        Option<Arc<std::sync::Mutex<crate::playback_failure::PlaybackStartupEvidence>>>,
    source_rescue: std::sync::Arc<std::sync::Mutex<(Option<String>, bool)>>,
    fresh_exact_catalog_track: std::sync::Arc<std::sync::Mutex<Option<Track>>>,
    lastfm_catalog_leads: Arc<std::sync::Mutex<Vec<Candidate>>>,
    lastfm_catalog_query: Option<String>,
    fresh_exact_alias_track: std::sync::Arc<std::sync::Mutex<Option<(Track, Track)>>>,
    spotify_track_role_context: std::sync::Arc<
        std::sync::Mutex<Option<(Track, spotify_role_context::SpotifyTrackRoleContext)>>,
    >,
    spotify_track_role_started: std::sync::Arc<std::sync::atomic::AtomicBool>,
    spotify_track_role_finished: tokio::sync::watch::Sender<Option<bool>>,
    spotify_track_role_deadline: std::sync::Arc<std::sync::Mutex<Option<tokio::time::Instant>>>,
    pub(crate) skip_youtube_forbidden_retry: bool,
    recovery_attempts: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    bandcamp_linked_album_started: std::sync::Arc<std::sync::atomic::AtomicBool>,
    catalog_duration_enriched: bool,
    catalog_artist_variants: Vec<String>,
    classical_disc_track: Option<Arc<Track>>,
    verified_search_titles: Vec<String>,
    /// Latest Resolved-stage rejection per extracted candidate. Used only for
    /// fingerprint verification and for the explicit "Play anyway" offer.
    resolved_rejections: std::sync::Arc<std::sync::Mutex<Vec<ResolvedRejection>>>,
    /// Search-stage candidates held back only by metadata differences (title
    /// and runtime agree, no conflict), in search order. Offered through
    /// "Play anyway" only when the candidate was never extracted.
    search_near_misses: std::sync::Arc<std::sync::Mutex<Vec<ResolvedRejection>>>,
    /// Public Deezer recording used to locate a release.
    isrc_crosswalk: Option<Arc<crate::isrc_crosswalk::CrosswalkRecording>>,
    /// The lookup used release metadata and supplied no authoritative request ISRC.
    release_recovery_nomination: bool,
    release_recovery_recording_id: Option<String>,
    #[cfg(test)]
    test_sink: Option<Arc<dyn Fn(Value) + Send + Sync>>,
}

/// The fresh extractor rendering and its Resolved verdict for one candidate
/// that identity verification did not accept.
#[derive(Clone, Debug)]
pub(crate) struct ResolvedRejection {
    pub(crate) resolved: Candidate,
    pub(crate) assessment: crate::recording_match::MatchAssessment,
}

const MAX_RESOLVED_REJECTIONS: usize = 8;
impl SourceTrace {
    pub(crate) fn new(
        native_operation_id: Option<String>,
        native_seek_operation_id: Option<String>,
        webview_generation: Option<u64>,
    ) -> Self {
        fn safe_id(id: Option<String>) -> Option<String> {
            id.filter(|id| {
                !id.is_empty()
                    && id.len() <= 80
                    && id.bytes().all(|c| {
                        c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.' | b':')
                    })
            })
        }
        let environment_enabled =
            std::env::var("BURRATA_PLAYBACK_TRACE").is_ok_and(|value| value == "1");
        Self {
            id: uuid::Uuid::new_v4(),
            started: Instant::now(),
            enabled: environment_enabled || crate::playback_diagnostics::is_enabled(),
            environment_enabled,
            native_operation_id: safe_id(native_operation_id),
            native_seek_operation_id: safe_id(native_seek_operation_id),
            webview_generation,
            preparation_handoff: None,
            manual_selection_soft_deadline: None,
            shared_lookup_id: None,
            event_provider: None,
            bound_soundcloud_fallback_search: false,
            exact_release_projection: false,
            extraction_attempts: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            extraction_ceiling: ORDINARY_EXTRACTION_LIMIT,
            original_playlist_youtube_link: None,
            recorded_acquisition_attempt: false,
            exact_album_audio_counterpart_attempt: false,
            attempted_sources: Default::default(),
            identity_rejected_sources: Default::default(),
            other_failed_sources: Default::default(),
            provider_attempts: Default::default(),
            startup_evidence: None,
            source_rescue: Default::default(),
            fresh_exact_catalog_track: Default::default(),
            lastfm_catalog_leads: Default::default(),
            lastfm_catalog_query: None,
            fresh_exact_alias_track: Default::default(),
            spotify_track_role_context: Default::default(),
            spotify_track_role_started: Default::default(),
            spotify_track_role_finished: tokio::sync::watch::channel(None).0,
            spotify_track_role_deadline: Default::default(),
            skip_youtube_forbidden_retry: false,
            recovery_attempts: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            bandcamp_linked_album_started: Default::default(),
            catalog_duration_enriched: false,
            catalog_artist_variants: Vec::new(),
            classical_disc_track: None,
            verified_search_titles: Vec::new(),
            resolved_rejections: Default::default(),
            search_near_misses: Default::default(),
            isrc_crosswalk: None,
            release_recovery_nomination: false,
            release_recovery_recording_id: None,
            #[cfg(test)]
            test_sink: None,
        }
    }

    pub(crate) fn remember_resolved_rejection(
        &self,
        resolved: &Candidate,
        assessment: &crate::recording_match::MatchAssessment,
    ) {
        if let Ok(mut rows) = self.resolved_rejections.lock() {
            rows.retain(|row| row.resolved.id != resolved.id);
            if rows.len() >= MAX_RESOLVED_REJECTIONS {
                rows.remove(0);
            }
            rows.push(ResolvedRejection {
                resolved: resolved.clone(),
                assessment: assessment.clone(),
            });
        }
    }

    pub(crate) fn resolved_rejection(&self, candidate_id: &str) -> Option<ResolvedRejection> {
        self.resolved_rejections
            .lock()
            .ok()?
            .iter()
            .rev()
            .find(|row| row.resolved.id == candidate_id)
            .cloned()
    }

    /// Remember a search-stage candidate whose only blockers were metadata
    /// differences. Hard conflicts are never remembered.
    pub(crate) fn remember_search_near_miss(
        &self,
        candidate: &Candidate,
        assessment: &crate::recording_match::MatchAssessment,
    ) {
        if !crate::acoustid_verification::metadata_only_blockers(assessment) {
            return;
        }
        if let Ok(mut rows) = self.search_near_misses.lock() {
            if rows.iter().any(|row| row.resolved.id == candidate.id)
                || rows.len() >= MAX_RESOLVED_REJECTIONS
            {
                return;
            }
            rows.push(ResolvedRejection {
                resolved: candidate.clone(),
                assessment: assessment.clone(),
            });
        }
    }

    /// The first extracted candidate whose only blockers were metadata
    /// differences and that can be offered (an exact YouTube video), in the
    /// order playback attempted them. Without one, the first such search-stage
    /// near-miss that playback never extracted: an extracted candidate's
    /// Resolved verdict (or extraction failure) always supersedes its
    /// search-stage verdict. Providers extract concurrently, so a SoundCloud
    /// near-miss recorded first must not hide an offerable YouTube one.
    pub(crate) fn play_anyway_candidate(&self) -> Option<ResolvedRejection> {
        let resolved = self.resolved_rejections.lock().ok()?.clone();
        if let Some(row) = resolved
            .iter()
            .find(|row| play_anyway_offer_from(row).is_some())
        {
            return Some(row.clone());
        }
        let failed = self
            .other_failed_sources
            .lock()
            .map(|rows| rows.clone())
            .unwrap_or_default();
        let identity_rejected = self
            .identity_rejected_sources
            .lock()
            .map(|rows| rows.clone())
            .unwrap_or_default();
        self.search_near_misses
            .lock()
            .ok()?
            .iter()
            .find(|row| {
                let id = &row.resolved.id;
                play_anyway_offer_from(row).is_some()
                    && !resolved.iter().any(|seen| &seen.resolved.id == id)
                    && !failed.iter().any(|seen| &seen.id == id)
                    && !identity_rejected.iter().any(|seen| &seen.id == id)
            })
            .cloned()
    }

    pub(crate) fn with_isrc_crosswalk(
        mut self,
        recording: Option<crate::isrc_crosswalk::CrosswalkRecording>,
    ) -> Self {
        self.isrc_crosswalk = recording.map(Arc::new);
        self.release_recovery_nomination = false;
        self.release_recovery_recording_id = None;
        self
    }

    /// A retrieval-only query from the public ISRC crosswalk, when its
    /// canonical rendering differs from the request's own.
    pub(crate) fn isrc_crosswalk_query(&self, track: &Track) -> Option<String> {
        self.isrc_crosswalk
            .as_ref()
            .and_then(|recording| recording.search_query(track))
    }
    pub(crate) fn with_preparation_handoff(mut self, handoff: tokio::time::Instant) -> Self {
        self.preparation_handoff = Some(handoff);
        self
    }
    fn with_preload_resolution(mut self, preparation: PreloadResolution) -> Self {
        match preparation {
            PreloadResolution::Scheduled { handoff } => self.with_preparation_handoff(handoff),
            PreloadResolution::ManualSelection { soft_deadline, .. } => {
                self.manual_selection_soft_deadline = Some(soft_deadline);
                self
            }
            PreloadResolution::ManualNext { .. } => self,
        }
    }
    pub(crate) fn resolution_id(&self) -> uuid::Uuid {
        self.id
    }
    pub(crate) fn verified_discogs_edition_query(&self, track: &Track) -> Option<String> {
        let proof = &track.provenance["playbackCatalogDurationProof"];
        if !self.catalog_duration_enriched
            || proof["provider"] != "discogsAppleCompleteAlbum"
            || proof["releaseDateClaim"] != "barcodeMatched"
        {
            return None;
        }
        let evidence = &proof["evidence"];
        let artist = evidence["appleArtist"].as_str()?;
        let title = evidence["appleTitle"].as_str()?;
        let album = track.album.as_deref()?;
        // The crosswalk already verified the release date and album against
        // the physical edition. Search only needs its year to locate uploads.
        let year = evidence["appleAlbumDate"].as_str()?.get(..4)?;
        let query = format!("{artist} {title} {album} {year}");
        crate::youtube_web_search::safe_query_part(&query).ok()?;
        Some(query)
    }

    pub(crate) fn lastfm_catalog_retrieval_query(&self) -> Option<&str> {
        self.lastfm_catalog_query.as_deref()
    }

    pub(crate) fn playback_release_retrieval_query(&self, track: &Track) -> Option<String> {
        self.verified_discogs_edition_query(track)
            .or_else(|| self.lastfm_catalog_retrieval_query().map(str::to_owned))
    }

    pub(crate) fn verified_search_titles(&self) -> &[String] {
        &self.verified_search_titles
    }

    fn with_occurrence_search_titles(
        &self,
        track: &Track,
        occurrences: &[crate::artist_alias_discovery::VerifiedReleaseRuntimeVariant],
    ) -> Self {
        let mut trace = self.clone();
        trace.verified_search_titles.clear();
        if track.provenance["manualFields"]["title"] == true {
            return trace;
        }
        let mut seen = std::collections::HashSet::new();
        trace.verified_search_titles = occurrences
            .iter()
            .filter(|occurrence| {
                crate::artist_alias_discovery::recording_title_variant_compatible(
                    &track.title,
                    &occurrence.recording_title,
                )
            })
            .map(|occurrence| &occurrence.release_track_title)
            .filter(|title| {
                !crate::recording_match::same_retrieval_title(&track.title, title)
                    && crate::youtube_web_search::safe_query_part(title).is_ok()
                    && seen.insert(title.as_str())
            })
            .take(2)
            .cloned()
            .collect();
        trace
    }

    fn claim_bandcamp_linked_album_lookup(&self) -> bool {
        !self
            .bandcamp_linked_album_started
            .swap(true, std::sync::atomic::Ordering::AcqRel)
    }

    fn fallback_grace(&self, settings: &Settings) -> Duration {
        self.preparation_handoff
            .map(|handoff| {
                handoff
                    .saturating_duration_since(tokio::time::Instant::now())
                    .saturating_sub(PREPARATION_HANDOFF_RESERVE)
            })
            .unwrap_or_else(|| Duration::from_millis(settings.streaming_fallback_delay_ms.into()))
    }

    fn with_automatic_fallback_search(mut self, track: &Track, providers: &[String]) -> Self {
        self.bound_soundcloud_fallback_search =
            providers.iter().any(|provider| provider == "soundcloud")
                && exact_musicbrainz_fallback_recording(track);
        self
    }

    pub(crate) fn provider_search_timeout(&self, provider: &str) -> Option<Duration> {
        (self.bound_soundcloud_fallback_search && provider == "soundcloud")
            .then_some(Duration::from_secs(8))
    }

    pub(crate) fn with_shared_lookup(mut self, id: uuid::Uuid) -> Self {
        self.shared_lookup_id = Some(id);
        self
    }

    /// Retain an account-validated exact provider read for this playback request.
    /// Cache hits and search results never call this method.
    pub(crate) fn remember_lastfm_catalog_leads(&self, track: &Track, candidates: &[Candidate]) {
        if !crate::artists::lastfm_top_track_metadata_available(track) {
            return;
        }
        let Ok(mut leads) = self.lastfm_catalog_leads.lock() else {
            return;
        };
        for candidate in candidates.iter().filter(|candidate| {
            candidate.provider == "youtube"
                && candidate
                    .source_metadata
                    .as_ref()
                    .is_some_and(|metadata| metadata["playbackMusicCatalogCandidate"] == true)
        }) {
            // Nine distinct leads signal that the bounded nomination set overflowed.
            if leads.len() >= 9 {
                return;
            }
            if !leads.iter().any(|lead| {
                lead.id == candidate.id && lead.source_metadata == candidate.source_metadata
            }) {
                leads.push(candidate.clone());
            }
        }
    }

    pub(crate) fn remember_fresh_exact_catalog_track(
        &self,
        original: &Track,
        fresh: Track,
    ) -> bool {
        if original.provider != "spotify"
            || fresh.provider != original.provider
            || original.provider_id.is_empty()
            || fresh.provider_id != original.provider_id
            || fresh.id != format!("spotify:{}", original.provider_id)
            || fresh.source_url
                != format!("https://open.spotify.com/track/{}", original.provider_id)
        {
            return false;
        }
        self.fresh_exact_catalog_track
            .lock()
            .map(|mut slot| {
                *slot = Some(fresh);
                true
            })
            .unwrap_or(false)
    }

    /// Consume the request-local exact result only for the same provider identity.
    pub(crate) fn take_fresh_exact_catalog_track(&self, original: &Track) -> Option<Track> {
        let mut slot = self.fresh_exact_catalog_track.lock().ok()?;
        let fresh = slot.as_ref()?;
        if original.provider != "spotify"
            || fresh.provider != original.provider
            || original.provider_id.is_empty()
            || fresh.provider_id != original.provider_id
            || fresh.id != format!("spotify:{}", original.provider_id)
            || fresh.source_url
                != format!("https://open.spotify.com/track/{}", original.provider_id)
        {
            return None;
        }
        slot.take()
    }

    /// Retain verified artist-credit context from a successful exact Spotify
    /// getTrack read. This slot is independent of the consumable catalog refresh
    /// slot so refresh cannot erase alias evidence.
    pub(crate) fn remember_fresh_exact_alias_track(
        &self,
        original: &Track,
        hydrated: Track,
    ) -> bool {
        if !crate::artist_credit_aliases::exact_spotify_request_matches_hydrated_credits(
            original, &hydrated,
        ) {
            return false;
        }
        self.fresh_exact_alias_track
            .lock()
            .map(|mut slot| {
                *slot = Some((original.clone(), hydrated));
                true
            })
            .unwrap_or(false)
    }

    /// Borrow the exact request-local artist-credit result only when its full
    /// provider recording identity still matches the current playback request.
    pub(crate) fn fresh_exact_alias_track(&self, original: &Track) -> Option<Track> {
        let slot = self.fresh_exact_alias_track.lock().ok()?;
        let (request, hydrated) = slot.as_ref()?;
        if request != original
            || !crate::artist_credit_aliases::exact_spotify_request_matches_hydrated_credits(
                original, hydrated,
            )
        {
            return None;
        }
        Some(hydrated.clone())
    }

    /// Request-local positive contributor roles are retained only for the
    /// exact unchanged Track that authorized their provider read.
    pub(crate) fn remember_spotify_track_role_context(
        &self,
        original: &Track,
        context: spotify_role_context::SpotifyTrackRoleContext,
    ) -> bool {
        if !context.is_for_track(original) {
            return false;
        }
        self.spotify_track_role_context
            .lock()
            .map(|mut slot| {
                *slot = Some((original.clone(), context));
                true
            })
            .unwrap_or(false)
    }

    pub(crate) fn spotify_track_role_context(
        &self,
        original: &Track,
    ) -> Option<spotify_role_context::SpotifyTrackRoleContext> {
        let slot = self.spotify_track_role_context.lock().ok()?;
        let (_request, context) = slot.as_ref()?;
        // The context validates every original identity field itself and only
        // permits a later ISRC addition when its catalog sidecar verifies it.
        context.is_for_track(original).then(|| context.clone())
    }

    pub(crate) fn store_spotify_track_role_task(
        &self,
        deadline: tokio::time::Instant,
        task: tokio::task::JoinHandle<()>,
    ) {
        if let Ok(mut stored_deadline) = self.spotify_track_role_deadline.lock() {
            *stored_deadline = Some(deadline);
        }
        self.spotify_track_role_started
            .store(true, std::sync::atomic::Ordering::Release);
        // Dropping a Tokio JoinHandle detaches the bounded role read. A
        // cancellation or drop by one waiter must not abort the shared task.
        drop(task);
    }

    fn finish_spotify_track_role_task(&self, available: bool) {
        self.spotify_track_role_finished
            .send_replace(Some(available));
    }

    /// True while this request's role read was started and has not finished.
    pub(crate) fn spotify_track_role_pending(&self) -> bool {
        self.spotify_track_role_started
            .load(std::sync::atomic::Ordering::Acquire)
            && self.spotify_track_role_finished.borrow().is_none()
    }

    /// Wait for the started role read to finish, independent of the Search
    /// gate's two-second window, but never past `until`.
    pub(crate) async fn wait_for_spotify_track_role_completion(&self, until: tokio::time::Instant) {
        if !self.spotify_track_role_pending() {
            return;
        }
        let mut completed = self.spotify_track_role_finished.subscribe();
        let _ = tokio::time::timeout_at(until, completed.wait_for(Option::is_some)).await;
    }

    pub(crate) async fn await_spotify_track_role_context(
        &self,
        original: &Track,
    ) -> Option<spotify_role_context::SpotifyTrackRoleContext> {
        if self
            .spotify_track_role_started
            .load(std::sync::atomic::Ordering::Acquire)
        {
            let mut completed = self.spotify_track_role_finished.subscribe();
            while completed.borrow().is_none() {
                let deadline = self
                    .spotify_track_role_deadline
                    .lock()
                    .ok()
                    .and_then(|deadline| *deadline);
                match deadline {
                    Some(deadline) => {
                        tokio::select! {
                            _ = tokio::time::sleep_until(deadline) => return None,
                            changed = completed.changed() => {
                                if changed.is_err() {
                                    return None;
                                }
                            }
                        }
                    }
                    None => return None,
                }
            }
        }
        self.spotify_track_role_context(original)
    }

    pub(crate) fn with_event_provider(mut self, provider: &str) -> Self {
        self.event_provider = match provider {
            "youtube" => Some("youtube"),
            "soundcloud" => Some("soundcloud"),
            "monochrome" => Some("monochrome"),
            _ => None,
        };
        self
    }

    /// Cap a resolver phase while sharing the request-wide extraction counter.
    fn with_extraction_ceiling(mut self, ceiling: usize) -> Self {
        self.extraction_ceiling = self.extraction_ceiling.min(ceiling);
        self
    }

    /// Clones share one request-wide budget, including parallel providers and
    /// fresh retries. Reusing already extracted metadata does not spend it.
    pub(crate) fn try_spend_extraction(&self) -> bool {
        self.extraction_attempts
            .fetch_update(
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
                |used| (used < self.extraction_ceiling).then_some(used + 1),
            )
            .is_ok()
    }

    fn record_provider_attempt(
        &self,
        provider: &str,
        error: &str,
        stage: crate::playback_failure::FailureStage,
        phase: crate::playback_failure::ProviderAttemptPhase,
        phase_elapsed_ms: Option<u64>,
    ) {
        let mut failure = if phase == crate::playback_failure::ProviderAttemptPhase::Extraction {
            crate::playback_failure::classify_extractor_failure(error)
        } else {
            crate::playback_failure::classify(error)
        };
        if error.starts_with("Invalid Monochrome catalog") {
            failure.category = crate::playback_failure::FailureCategory::Parser;
            failure.stage = crate::playback_failure::FailureStage::Resolver;
            failure.scope = crate::playback_failure::FailureScope::Source;
            failure.retryable = true;
        } else if failure.stage == crate::playback_failure::FailureStage::Unknown {
            failure.stage = stage;
        }
        let summary = crate::playback_failure::ProviderAttemptSummary {
            provider: match provider {
                "youtube" => crate::playback_failure::PlaybackProvider::Youtube,
                "soundcloud" => crate::playback_failure::PlaybackProvider::Soundcloud,
                "monochrome" => crate::playback_failure::PlaybackProvider::Monochrome,
                "bandcamp" => crate::playback_failure::PlaybackProvider::Bandcamp,
                _ => crate::playback_failure::PlaybackProvider::Other,
            },
            phase: if failure.category == crate::playback_failure::FailureCategory::Parser {
                crate::playback_failure::ProviderAttemptPhase::Parser
            } else if failure.stage == crate::playback_failure::FailureStage::Transport {
                crate::playback_failure::ProviderAttemptPhase::Transport
            } else {
                phase
            },
            stage: failure.stage,
            category: failure.category,
            retryable: failure.retryable,
            observed_elapsed_ms: self.elapsed_ms().min(u64::MAX as u128) as u64,
            phase_elapsed_ms,
            http_status: failure.http_status,
        };
        if let Ok(mut attempts) = self.provider_attempts.lock() {
            if attempts.len() == 32 {
                attempts.remove(0);
            }
            attempts.push(summary.clone());
        }
        self.event(
            "provider_attempt",
            provider,
            serde_json::to_value(summary).unwrap_or_default(),
        );
    }

    fn note_source_failure(&self, provider: &str, error: &str, pinned: bool) {
        self.note_source_failure_timed(provider, error, pinned, None);
    }

    fn note_source_failure_timed(
        &self,
        provider: &str,
        error: &str,
        pinned: bool,
        phase_elapsed_ms: Option<u64>,
    ) {
        use crate::playback_failure::{FailureCategory, FailureScope};
        // This method is called only for one attempted candidate, never for a
        // whole-recording resolver outcome. The extractor classifier narrows
        // even canonical identity/no-match errors to that candidate's source.
        let failure = crate::playback_failure::classify_extractor_failure(error);
        // Keep one sanitized event per attempted provider source. The summary
        // contains only closed-vocabulary classification, elapsed time, and
        // an optional status; never include the extractor's raw error string.
        self.record_provider_attempt(
            provider,
            error,
            crate::playback_failure::FailureStage::Extraction,
            crate::playback_failure::ProviderAttemptPhase::Extraction,
            phase_elapsed_ms,
        );
        let source_specific = failure.scope == FailureScope::Source
            && matches!(
                failure.category,
                FailureCategory::Timeout
                    | FailureCategory::Network
                    | FailureCategory::RateLimited
                    | FailureCategory::SourceAccess
                    | FailureCategory::SourceUnavailable
                    | FailureCategory::SourcePrivate
                    | FailureCategory::SourceDeleted
                    | FailureCategory::UnsupportedAudio
                    | FailureCategory::NoMatch
                    | FailureCategory::RecordingIdentityMismatch
            );
        if !pinned && source_specific && self.extraction_ceiling == ORDINARY_EXTRACTION_LIMIT {
            if let Ok(mut state) = self.source_rescue.lock() {
                if state.0.is_none() {
                    state.0 = Some(provider.to_owned());
                }
            }
        }
    }

    // The ordinary limit is two. After a source-specific failure, allow at
    // most one additional extraction, exclusively on a different provider.
    /// Advisory preflight only; the launch-time reservation remains atomic.
    pub(crate) fn can_spend_extraction_for(&self, provider: &str) -> bool {
        self.extraction_attempts_used() < self.extraction_ceiling
            || (self.extraction_ceiling == ORDINARY_EXTRACTION_LIMIT
                && self.source_rescue.lock().is_ok_and(|state| {
                    !state.1 && state.0.as_deref().is_some_and(|failed| failed != provider)
                }))
    }

    pub(crate) fn try_spend_extraction_for(&self, provider: &str) -> bool {
        if self.try_spend_extraction() {
            return true;
        }
        if self.release_recovery_nomination || self.extraction_ceiling < ORDINARY_EXTRACTION_LIMIT {
            return false;
        }
        let Ok(mut state) = self.source_rescue.lock() else {
            return false;
        };
        if state.1 || !state.0.as_deref().is_some_and(|failed| failed != provider) {
            return false;
        }
        state.1 = true;
        self.extraction_attempts
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        true
    }

    fn try_spend_recovery(&self) -> bool {
        self.recovery_attempts
            .fetch_update(
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
                |used| (used < 1).then_some(used + 1),
            )
            .is_ok()
    }

    pub(crate) fn extraction_attempts_used(&self) -> usize {
        self.extraction_attempts
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn is_enabled(&self) -> bool {
        #[cfg(test)]
        if self.test_sink.is_some() {
            return true;
        }
        self.enabled || crate::playback_diagnostics::is_enabled()
    }

    pub(crate) fn elapsed_ms(&self) -> u128 {
        self.started.elapsed().as_millis()
    }

    #[cfg(test)]
    pub(crate) fn with_test_sink(mut self, sink: Arc<dyn Fn(Value) + Send + Sync>) -> Self {
        self.test_sink = Some(sink);
        self
    }

    pub(crate) fn event(&self, phase: &'static str, provider: &str, details: Value) {
        if !self.is_enabled() {
            #[cfg(test)]
            if let Some(sink) = &self.test_sink {
                sink(self.payload(phase, provider, details));
            }
            return;
        }
        // Callers supply bounded categorical enums, counts, timings and booleans.
        // Public page URLs and closed-vocabulary error summaries pass the export sanitizer.
        // Never record stream URLs, titles, credentials, arguments or raw errors.
        let payload = self.payload(phase, provider, details);
        if crate::playback_diagnostics::is_enabled() {
            crate::playback_diagnostics::record_safe_event(payload.clone());
        }
        #[cfg(test)]
        if let Some(sink) = &self.test_sink {
            sink(payload.clone());
        }
        if self.environment_enabled {
            eprintln!("burrata_playback_phase {}", payload);
        }
    }

    pub(crate) fn record_resolved_assessment(
        &self,
        provider: &str,
        assessment: &crate::recording_match::MatchAssessment,
    ) {
        self.event(
            "resolved_recording_assessment",
            provider,
            policy_matching::resolved_assessment_diagnostic_details(assessment),
        );
    }

    pub(crate) fn event_scoped(&self, phase: &'static str, details: Value) {
        self.event(phase, self.event_provider.unwrap_or("other"), details);
    }
    pub(crate) fn payload(&self, phase: &'static str, provider: &str, details: Value) -> Value {
        let provider = match provider {
            "youtube" | "soundcloud" | "monochrome" | "bandcamp" | "spotify" | "deezer" => provider,
            _ => "other",
        };
        let phase = if crate::playback_diagnostics::phase_is_allowed(phase) {
            phase
        } else {
            "other"
        };
        json!({"resolutionId":self.id.to_string(),
            "nativeOperationId":self.native_operation_id,
            "nativeSeekOperationId":self.native_seek_operation_id,
            "webviewGeneration":self.webview_generation,
            "sharedLookupId":self.shared_lookup_id.map(|id| id.to_string()),
            "preparationKind":self.native_operation_id.as_deref().and_then(crate::playback_diagnostics::preparation_kind),
            "atUnixMs":chrono::Utc::now().timestamp_millis(),"elapsedMs":self.started.elapsed().as_millis(),
            "phase":phase,"provider":provider,"details":crate::playback_diagnostics::sanitize_details(details)})
    }
}

/// Completes a started resolution even when its caller drops the future.
/// Retain the original trace so terminal correlation never invents a new ID.
pub(crate) struct ResolutionTraceGuard {
    trace: SourceTrace,
    provider: &'static str,
    cancel: watch::Receiver<bool>,
    deadline: PlaybackDeadline,
    finished: bool,
}
impl ResolutionTraceGuard {
    pub(crate) fn begin(
        trace: SourceTrace,
        provider: &str,
        selected: bool,
        cancel: watch::Receiver<bool>,
        deadline: PlaybackDeadline,
    ) -> Self {
        let provider = match provider {
            "youtube" => "youtube",
            "soundcloud" => "soundcloud",
            "monochrome" => "monochrome",
            _ => "other",
        };
        trace.event("resolution_start", provider, json!({"selected": selected}));
        Self {
            trace,
            provider,
            cancel,
            deadline,
            finished: false,
        }
    }

    pub(crate) fn finish<T>(mut self, result: &Result<T, String>) {
        self.finished = true;
        self.trace.event(
            "resolution_end",
            self.provider,
            json!({
                "ok": result.is_ok(),
                "cancelled": result.as_ref().err().is_some_and(|error| error == "Cancelled"),
                "deadline": is_resolver_deadline_error(result),
                "category": result.as_ref().err().map(|error|crate::playback_failure::classify(error).category),
                "httpStatus": result.as_ref().err().and_then(|error|crate::playback_failure::classify(error).http_status),
            }),
        );
    }
}
impl Drop for ResolutionTraceGuard {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        // The outer deadline owner drops this future before publishing its
        // timer-generated cancellation, so a true watch value here is a real
        // cancellation, preserving cancellation's priority over deadline.
        let cancelled = *self.cancel.borrow();
        let deadline = !cancelled && self.deadline.remaining().is_zero();
        self.trace.event(
            "resolution_end",
            self.provider,
            json!({
                "ok": false, "cancelled": cancelled, "deadline": deadline,
                "abandoned": !cancelled && !deadline,
            }),
        );
    }
}

/// Emits a matching end phase even when the outer startup deadline drops a
/// provider future. The operation-level resolution_end event distinguishes a
/// deadline from other future drops using the same operation ID.
pub(crate) struct TraceSpan {
    trace: SourceTrace,
    provider: &'static str,
    start_phase: &'static str,
    end_phase: &'static str,
    started: Instant,
    finished: bool,
}

impl TraceSpan {
    pub(crate) fn begin(
        trace: SourceTrace,
        provider: &'static str,
        start_phase: &'static str,
        end_phase: &'static str,
    ) -> Self {
        let span = Self {
            trace,
            provider,
            start_phase,
            end_phase,
            started: Instant::now(),
            finished: false,
        };
        span.trace.event(span.start_phase, span.provider, json!({}));
        span
    }

    pub(crate) fn finish(mut self, outcome: &'static str) {
        self.emit_end(outcome);
        self.finished = true;
    }

    fn emit_end(&self, outcome: &'static str) {
        self.trace.event(
            self.end_phase,
            self.provider,
            json!({"durationMs":self.started.elapsed().as_millis(),"outcome":outcome}),
        );
    }
}

impl Drop for TraceSpan {
    fn drop(&mut self) {
        if !self.finished {
            self.emit_end("abandoned");
        }
    }
}

/// Only an explicit true value cancels. A closed false channel has no more
/// updates, so keep this branch pending rather than turning closure into a
/// source failure or spinning on repeated receive errors.
pub(crate) async fn wait_for_cancellation(mut cancel: watch::Receiver<bool>) {
    loop {
        if *cancel.borrow() {
            return;
        }
        if cancel.changed().await.is_err() {
            if *cancel.borrow() {
                return;
            }
            std::future::pending::<()>().await;
        }
    }
}

async fn within_deadline<T>(
    duration: Duration,
    future: std::pin::Pin<Box<dyn std::future::Future<Output = Result<T, String>> + Send + '_>>,
) -> Result<T, String> {
    tokio::time::timeout(duration, future)
        .await
        .unwrap_or_else(|_| Err(PLAYBACK_DEADLINE_MESSAGE.into()))
}

async fn within_shared_deadline<T>(
    deadline: PlaybackDeadline,
    future: std::pin::Pin<Box<dyn std::future::Future<Output = Result<T, String>> + Send + '_>>,
) -> Result<T, String> {
    tokio::time::timeout_at(deadline.instant(), future)
        .await
        .unwrap_or_else(|_| Err(PLAYBACK_DEADLINE_MESSAGE.into()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolvedSourceOrigin {
    Existing,
    /// Anonymous experimental player response; chapter information is unknown.
    DirectYoutube,
}
impl ResolvedSourceOrigin {
    pub(crate) fn permits_automatic_chapter_inspection(self) -> bool {
        self == Self::Existing
    }
}

#[derive(Clone)]
pub struct ResolvedSource {
    pub origin: ResolvedSourceOrigin,
    pub source: AudioSource,
    pub candidate: Option<Candidate>,
    pub quality: Value,
    pub station: Option<RadioStation>,
    pub duration: Option<f64>,
}

pub(crate) fn validate_candidate_attempt_limit(limit: Option<usize>) -> Result<usize, String> {
    let limit = limit.unwrap_or(2);
    if (1..=2).contains(&limit) {
        Ok(limit)
    } else {
        Err("Playback candidate attempt limit must be one or two".into())
    }
}

fn remaining_candidate_attempts(
    limit: usize,
    used: usize,
    global: bool,
    provider_used: usize,
) -> usize {
    limit.saturating_sub(if global { used } else { provider_used })
}

fn preview_audio_quality(audio: &acquisition::PreviewAudio) -> Value {
    json!({
        "codec": audio.codec,
        "mimeType": audio.mime_type,
        "bitrateKbps": audio.bitrate_kbps,
        "formatId": audio.selected_format_id,
        "formatHasVideo": audio.selected_format_has_video,
        "expectedContentLength": audio.expected_content_length,
        "extractedDurationSeconds": audio.duration_seconds,
        "resolvedProviderId": audio.resolved_provider_id,
    })
}

/// Resolve audio without exposing any short-lived stream URL through the returned candidate.
pub async fn resolve(
    store: &Store,
    acquisition: &AcquisitionManager,
    track: &Track,
    selected: Option<Candidate>,
    cancel: watch::Receiver<bool>,
) -> Result<ResolvedSource, String> {
    resolve_with_trace_context(
        store,
        acquisition,
        track,
        selected,
        cancel,
        None,
        None,
        None,
    )
    .await
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct FailedPlaybackCandidate {
    pub provider: String,
    pub id: String,
}
pub(crate) fn validate_failed_candidates(values: &[FailedPlaybackCandidate]) -> Result<(), String> {
    if values.len() > 2
        || values.iter().any(|value| {
            value.provider.is_empty()
                || value.provider.len() > 32
                || !value.provider.bytes().all(|byte| byte.is_ascii_lowercase())
                || value.id.is_empty()
                || value.id.len() > 512
                || value.id.chars().any(char::is_control)
        })
    {
        return Err("Failed playback candidate exclusions are invalid".into());
    }
    Ok(())
}
fn candidate_failed(candidate: &Candidate, failed: &[FailedPlaybackCandidate]) -> bool {
    failed
        .iter()
        .any(|value| value.provider == candidate.provider && value.id == candidate.id)
}

fn eligible_after_webview_failure(
    candidates: impl IntoIterator<Item = Candidate>,
    failed: &[FailedPlaybackCandidate],
    attempted_mapping_id: Option<&str>,
    remaining: usize,
) -> Vec<Candidate> {
    candidates
        .into_iter()
        .filter(|candidate| {
            !candidate_failed(candidate, failed)
                && Some(candidate.id.as_str()) != attempted_mapping_id
        })
        .take(remaining)
        .collect()
}
fn remembered_for_request(
    track: &Track,
    mapping: &crate::storage::VerifiedPlaybackSource,
    failed: &[FailedPlaybackCandidate],
) -> Option<Candidate> {
    remembered_candidate(track, mapping).filter(|candidate| !candidate_failed(candidate, failed))
}

pub(crate) fn exact_search_mapping(
    store: &Store,
    track: &Track,
    settings: &Settings,
) -> Option<String> {
    let level = settings.matching_level;
    let fingerprint = policy_matching::request_fingerprint_with_options(
        track,
        level,
        settings.flexible_matching,
    )?;
    let mapping = store
        .verified_playback_source(&track.id, &fingerprint, "youtube")
        .ok()
        .flatten()?;
    let mut candidate = remembered_for_request(track, &mapping, &[])?;
    mapped_youtube_anchors(track, &candidate, mapping.verification_proof.as_ref(), 2)?;
    policy_matching::restore_evidence(store, track, &mut candidate, level);
    let assessment = &candidate.source_metadata.as_ref()?["matching"]["assessment"];
    if assessment["relationship"] != "exact" || assessment["action"] != "accept" {
        return None;
    }
    policy_matching::cached_direct_allowed(store, track, &candidate, level, Default::default())
        .then_some(mapping.provider_id)
}

pub async fn resolve_with_trace_context(
    store: &Store,
    acquisition: &AcquisitionManager,
    track: &Track,
    selected: Option<Candidate>,
    cancel: watch::Receiver<bool>,
    native_operation_id: Option<String>,
    native_seek_operation_id: Option<String>,
    webview_generation: Option<u64>,
) -> Result<ResolvedSource, String> {
    resolve_with_trace_context_excluding(
        store,
        acquisition,
        track,
        selected,
        cancel,
        native_operation_id,
        native_seek_operation_id,
        webview_generation,
        &[],
    )
    .await
}

pub(crate) async fn resolve_with_trace_context_excluding(
    store: &Store,
    acquisition: &AcquisitionManager,
    track: &Track,
    selected: Option<Candidate>,
    cancel: watch::Receiver<bool>,
    native_operation_id: Option<String>,
    native_seek_operation_id: Option<String>,
    webview_generation: Option<u64>,
    failed: &[FailedPlaybackCandidate],
) -> Result<ResolvedSource, String> {
    let deadline =
        PlaybackDeadline::after(store_settings_blocking(store)?.playback_startup_timeout());
    within_shared_deadline(
        deadline,
        Box::pin(resolve_with_trace_context_excluding_until(
            store,
            acquisition,
            track,
            selected,
            cancel,
            native_operation_id,
            native_seek_operation_id,
            webview_generation,
            failed,
            deadline,
        )),
    )
    .await
}

pub(crate) async fn resolve_with_trace_context_excluding_until(
    store: &Store,
    acquisition: &AcquisitionManager,
    track: &Track,
    selected: Option<Candidate>,
    cancel: watch::Receiver<bool>,
    native_operation_id: Option<String>,
    native_seek_operation_id: Option<String>,
    webview_generation: Option<u64>,
    failed: &[FailedPlaybackCandidate],
    deadline: PlaybackDeadline,
) -> Result<ResolvedSource, String> {
    resolve_with_trace_context_excluding_until_attempt_limit(
        store,
        acquisition,
        track,
        selected,
        cancel,
        native_operation_id,
        native_seek_operation_id,
        webview_generation,
        failed,
        deadline,
        2,
    )
    .await
}

pub(crate) async fn resolve_with_trace_context_excluding_until_attempt_limit(
    store: &Store,
    acquisition: &AcquisitionManager,
    track: &Track,
    selected: Option<Candidate>,
    cancel: watch::Receiver<bool>,
    native_operation_id: Option<String>,
    native_seek_operation_id: Option<String>,
    webview_generation: Option<u64>,
    failed: &[FailedPlaybackCandidate],
    deadline: PlaybackDeadline,
    attempt_limit: usize,
) -> Result<ResolvedSource, String> {
    resolve_with_trace_context_excluding_until_attempt_limit_with_handoff(
        store,
        acquisition,
        track,
        selected,
        cancel,
        native_operation_id,
        native_seek_operation_id,
        webview_generation,
        failed,
        deadline,
        attempt_limit,
        None,
        false,
        None,
    )
    .await
}

pub(crate) fn can_bypass_failed_local(track: &Track, explicit: bool, settings: &Settings) -> bool {
    let url = track.source_url.trim();
    !matches!(
        track.provider.as_str(),
        "local" | "slsk" | "slskd" | "upload"
    ) && !url.is_empty()
        && !url.starts_with("local:")
        && !url.starts_with("file:")
        && !Path::new(url).is_absolute()
        && !source_resolution_is_pinned(track, explicit, settings, false)
        && track.provenance.get("portablePlaybackSource").is_none()
}

/// Retry a failed registered file without selecting any local cached asset.
pub(crate) async fn resolve_remote_after_local_failure(
    store: &Store,
    acquisition: &AcquisitionManager,
    track: &Track,
    cancel: watch::Receiver<bool>,
    operation_id: Option<String>,
    seek_id: Option<String>,
    webview_generation: Option<u64>,
    deadline: PlaybackDeadline,
) -> Result<ResolvedSource, String> {
    if !can_bypass_failed_local(track, false, &store_settings_blocking(store)?) {
        return Err("This local source cannot be replaced automatically".into());
    }
    resolve_with_trace_context_excluding_until_attempt_limit_with_handoff(
        store,
        acquisition,
        track,
        None,
        cancel,
        operation_id,
        seek_id,
        webview_generation,
        &[],
        deadline,
        2,
        None,
        true,
        None,
    )
    .await
}

/// Resolve a queued source under the time remaining until its predicted
/// handoff. The fallback can become ready early, but it does not displace a
/// preferred source that becomes ready before the handoff.
pub(crate) async fn resolve_for_preload_until(
    store: &Store,
    acquisition: &AcquisitionManager,
    track: &Track,
    candidate: Option<Candidate>,
    cancel: watch::Receiver<bool>,
    native_operation_id: String,
    preparation: PreloadResolution,
) -> Result<ResolvedSource, String> {
    let deadline = PlaybackDeadline::at(preparation.deadline());
    within_shared_deadline(
        deadline,
        Box::pin(
            resolve_with_trace_context_excluding_until_attempt_limit_with_handoff(
                store,
                acquisition,
                track,
                candidate,
                cancel,
                Some(native_operation_id),
                None,
                None,
                &[],
                deadline,
                2,
                Some(preparation),
                false,
                None,
            ),
        ),
    )
    .await
}

/// Playback-state entrypoint that retains bounded attempt summaries for the
/// same operation. The caller owns the collectors, so attempts cannot leak
/// between concurrent tracks or playback generations.
/// Ordinary foreground resolution that excludes candidates which already
/// failed earlier in this playback request, and reports the candidates that
/// failed in this pass (extraction/transport failures, not identity rejects).
/// The player uses it for one bounded startup source rescue instead of
/// skipping a recording while another source can still be tried.
pub(crate) async fn resolve_excluding_with_failure_collectors(
    store: &Store,
    acquisition: &AcquisitionManager,
    track: &Track,
    selected: Option<Candidate>,
    cancel: watch::Receiver<bool>,
    native_operation_id: Option<String>,
    native_seek_operation_id: Option<String>,
    webview_generation: Option<u64>,
    failed: &[FailedPlaybackCandidate],
    deadline: PlaybackDeadline,
    provider_attempts: std::sync::Arc<
        std::sync::Mutex<Vec<crate::playback_failure::ProviderAttemptSummary>>,
    >,
    failed_sources: std::sync::Arc<std::sync::Mutex<Vec<FailedPlaybackCandidate>>>,
    startup_evidence: Arc<std::sync::Mutex<crate::playback_failure::PlaybackStartupEvidence>>,
) -> Result<ResolvedSource, String> {
    resolve_with_trace_context_excluding_until_attempt_limit_collecting(
        store,
        acquisition,
        track,
        selected,
        cancel,
        native_operation_id,
        native_seek_operation_id,
        webview_generation,
        failed,
        deadline,
        2,
        None,
        false,
        Some(provider_attempts),
        Some(failed_sources),
        Some(startup_evidence),
    )
    .await
}

async fn resolve_with_trace_context_excluding_until_attempt_limit_with_handoff(
    store: &Store,
    acquisition: &AcquisitionManager,
    track: &Track,
    selected: Option<Candidate>,
    cancel: watch::Receiver<bool>,
    native_operation_id: Option<String>,
    native_seek_operation_id: Option<String>,
    webview_generation: Option<u64>,
    failed: &[FailedPlaybackCandidate],
    deadline: PlaybackDeadline,
    attempt_limit: usize,
    preparation: Option<PreloadResolution>,
    bypass_local: bool,
    provider_attempts: Option<
        std::sync::Arc<std::sync::Mutex<Vec<crate::playback_failure::ProviderAttemptSummary>>>,
    >,
) -> Result<ResolvedSource, String> {
    resolve_with_trace_context_excluding_until_attempt_limit_collecting(
        store,
        acquisition,
        track,
        selected,
        cancel,
        native_operation_id,
        native_seek_operation_id,
        webview_generation,
        failed,
        deadline,
        attempt_limit,
        preparation,
        bypass_local,
        provider_attempts,
        None,
        None,
    )
    .await
}

async fn resolve_with_trace_context_excluding_until_attempt_limit_collecting(
    store: &Store,
    acquisition: &AcquisitionManager,
    track: &Track,
    selected: Option<Candidate>,
    cancel: watch::Receiver<bool>,
    native_operation_id: Option<String>,
    native_seek_operation_id: Option<String>,
    webview_generation: Option<u64>,
    failed: &[FailedPlaybackCandidate],
    deadline: PlaybackDeadline,
    attempt_limit: usize,
    preparation: Option<PreloadResolution>,
    bypass_local: bool,
    provider_attempts: Option<
        std::sync::Arc<std::sync::Mutex<Vec<crate::playback_failure::ProviderAttemptSummary>>>,
    >,
    failed_sources: Option<std::sync::Arc<std::sync::Mutex<Vec<FailedPlaybackCandidate>>>>,
    startup_evidence: Option<
        Arc<std::sync::Mutex<crate::playback_failure::PlaybackStartupEvidence>>,
    >,
) -> Result<ResolvedSource, String> {
    if (native_operation_id
        .as_deref()
        .is_some_and(|id| !id.starts_with("preparation:")))
        || webview_generation.is_some()
    {
        crate::source_preparation::yield_to_playback();
    }
    if !(1..=2).contains(&attempt_limit) {
        return Err("Playback candidate attempt limit must be one or two".into());
    }
    validate_failed_candidates(failed)?;
    let mut trace = SourceTrace::new(
        native_operation_id,
        native_seek_operation_id,
        webview_generation,
    );
    if let Some(provider_attempts) = provider_attempts {
        trace.provider_attempts = provider_attempts;
    }
    trace.startup_evidence = startup_evidence;
    let preload = preparation.is_some();
    if let Some(preparation) = preparation {
        trace = trace.with_preload_resolution(preparation);
    }
    let completion = ResolutionTraceGuard::begin(
        trace.clone(),
        &track.provider,
        selected.is_some(),
        cancel.clone(),
        deadline,
    );
    if let Some(source) = prepared_search_result_source(
        store,
        track,
        selected.is_none(),
        failed,
        preload,
        bypass_local,
        &trace,
    ) {
        let result = Ok(source);
        record_play_anyway_offer(track, &result, &trace);
        completion.finish(&result);
        return result;
    }
    let result = tokio::select! {
        biased;
        _ = wait_for_cancellation(cancel.clone()) => Err("Cancelled".into()),
        result = resolve_inner(store, acquisition, track, selected, cancel.clone(), &trace, failed, deadline, attempt_limit, bypass_local) => result,
    };
    if let Some(evidence) = trace
        .startup_evidence
        .as_ref()
        .and_then(|evidence| evidence.lock().ok())
    {
        let mut evidence = evidence;
        evidence.deadline_elapsed |= deadline.remaining().is_zero();
        evidence.verified_stream |= result
            .as_ref()
            .is_ok_and(|source| source.candidate.is_some());
    }
    let result = normalize_resolver_deadline(result, deadline, *cancel.borrow());
    if result.is_err() {
        if let (Some(sink), Ok(rows)) = (failed_sources, trace.other_failed_sources.lock()) {
            if let Ok(mut sink) = sink.lock() {
                sink.extend(rows.iter().cloned());
            }
        }
    }
    record_play_anyway_offer(track, &result, &trace);
    completion.finish(&result);
    result
}

/// A foreground request for a MusicBrainz search result whose verified source
/// was resolved in the background moments ago starts from that source, like
/// a warm replay. Explicit selections, retries that exclude failed sources,
/// local playback and background contexts always resolve normally.
fn prepared_search_result_source(
    store: &Store,
    track: &Track,
    automatic: bool,
    failed: &[FailedPlaybackCandidate],
    preload: bool,
    bypass_local: bool,
    trace: &SourceTrace,
) -> Option<ResolvedSource> {
    if !automatic
        || !failed.is_empty()
        || preload
        || bypass_local
        || track.local_path.is_some()
        || trace
            .native_operation_id
            .as_deref()
            .is_some_and(|id| id.starts_with("preparation:"))
    {
        return None;
    }
    if store
        .user_chosen_playback_source(&track.id)
        .ok()
        .flatten()
        .is_some()
    {
        return None;
    }
    let settings = store_settings_blocking(store).ok()?;
    let (source, age) = crate::search_result_preparation::take_prepared_source(track, &settings)?;
    trace.event(
        "search_result_prepared_source",
        source
            .candidate
            .as_ref()
            .map_or("other", |candidate| candidate.provider.as_str()),
        json!({"preparationKind":"searchResult","ageMs":age.as_millis(),
            "sourceFingerprint":source.candidate.as_ref().and_then(source_diagnostic_fingerprint)}),
    );
    Some(source)
}

/// A candidate that playback extracted but did not verify only because of
/// metadata differences. The frontend may offer to play it with an explicit
/// user override. It is never a verified source.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlayAnywayOffer {
    pub(crate) provider: String,
    pub(crate) candidate_id: String,
    pub(crate) url: String,
    pub(crate) title: String,
    pub(crate) uploader: Option<String>,
    pub(crate) duration_seconds: Option<f64>,
    pub(crate) reasons: Vec<crate::recording_match::MatchReason>,
}

const MAX_PLAY_ANYWAY_OFFERS: usize = 64;
const PLAY_ANYWAY_OFFER_TTL: Duration = Duration::from_secs(30 * 60);

fn play_anyway_offers() -> &'static std::sync::Mutex<Vec<(String, Instant, PlayAnywayOffer)>> {
    static OFFERS: std::sync::OnceLock<std::sync::Mutex<Vec<(String, Instant, PlayAnywayOffer)>>> =
        std::sync::OnceLock::new();
    OFFERS.get_or_init(Default::default)
}

fn safe_offer_text(value: &str, limit: usize) -> Option<String> {
    let value = value.trim();
    (!value.is_empty() && !value.chars().any(char::is_control))
        .then(|| value.chars().take(limit).collect())
}

pub(crate) fn play_anyway_offer_from(rejection: &ResolvedRejection) -> Option<PlayAnywayOffer> {
    if !crate::acoustid_verification::metadata_only_blockers(&rejection.assessment) {
        return None;
    }
    let candidate = &rejection.resolved;
    let (provider, provider_id) = candidate.id.split_once(':')?;
    let url = match provider {
        "youtube" if valid_youtube_video_id(provider_id) => {
            format!("https://www.youtube.com/watch?v={provider_id}")
        }
        // SoundCloud pages have no stable extractor-independent ID here.
        _ => return None,
    };
    Some(PlayAnywayOffer {
        provider: provider.to_owned(),
        candidate_id: candidate.id.clone(),
        url,
        title: safe_offer_text(&candidate.title, 200)?,
        uploader: candidate
            .uploader
            .as_deref()
            .and_then(|value| safe_offer_text(value, 120)),
        duration_seconds: candidate
            .duration_seconds
            .filter(|value| value.is_finite() && *value > 0.),
        reasons: rejection
            .assessment
            .reasons
            .iter()
            .copied()
            .take(16)
            .collect(),
    })
}

fn record_play_anyway_offer(
    track: &Track,
    result: &Result<ResolvedSource, String>,
    trace: &SourceTrace,
) {
    let Ok(mut offers) = play_anyway_offers().lock() else {
        return;
    };
    let now = Instant::now();
    offers.retain(|(_, at, _)| now.duration_since(*at) < PLAY_ANYWAY_OFFER_TTL);
    let clear = |offers: &mut Vec<(String, Instant, PlayAnywayOffer)>| {
        offers.retain(|(id, _, _)| id != &track.id);
    };
    let Err(error) = result else {
        clear(&mut offers);
        return;
    };
    use crate::playback_failure::FailureCategory;
    let category = crate::playback_failure::classify(error).category;
    match category {
        // Identity rejections, and deadlines that ended a lookup after its
        // candidates were assessed, may leave a metadata-only near-miss.
        FailureCategory::RecordingIdentityMismatch | FailureCategory::Timeout => {}
        // Cancellation says nothing new about this recording's sources.
        FailureCategory::Cancelled => return,
        _ => {
            clear(&mut offers);
            return;
        }
    }
    let candidate = trace.play_anyway_candidate();
    let offer = candidate.as_ref().and_then(play_anyway_offer_from);
    trace.event(
        "play_anyway_offer",
        candidate
            .as_ref()
            .map_or("other", |row| row.resolved.provider.as_str()),
        json!({"playAnywayCandidate":candidate.is_some(),"playAnywayOffered":offer.is_some(),
            "resolvedRejectionCount":trace.resolved_rejections.lock().map_or(0, |rows| rows.len()),
            "searchNearMissCount":trace.search_near_misses.lock().map_or(0, |rows| rows.len())}),
    );
    let Some(offer) = offer else {
        // A retry that excluded the offered candidate, or that ended before
        // reaching it, keeps the earlier offer: that candidate's verdict has
        // not changed. A hard conflict for the same candidate withdraws it.
        let withdrawn = trace.resolved_rejections.lock().is_ok_and(|rows| {
            rows.iter().any(|row| {
                offers
                    .iter()
                    .any(|(id, _, offer)| id == &track.id && offer.candidate_id == row.resolved.id)
            })
        });
        if withdrawn {
            clear(&mut offers);
        }
        return;
    };
    clear(&mut offers);
    if offers.len() >= MAX_PLAY_ANYWAY_OFFERS {
        offers.remove(0);
    }
    offers.push((track.id.clone(), now, offer));
}

/// The current "Play anyway" offer for a failed request, if any.
pub(crate) fn play_anyway_offer(track_id: &str) -> Option<PlayAnywayOffer> {
    let offers = play_anyway_offers().lock().ok()?;
    offers
        .iter()
        .rev()
        .find(|(id, at, _)| id == track_id && at.elapsed() < PLAY_ANYWAY_OFFER_TTL)
        .map(|(_, _, offer)| offer.clone())
}

/// Persist the user's explicit choice of an offered source for one recording.
/// The choice is marked user-chosen and unverified; playback then plays that
/// exact source for this recording instead of searching.
pub(crate) fn choose_play_anyway_source(
    store: &Store,
    track_id: &str,
    candidate_id: &str,
) -> Result<PlayAnywayOffer, String> {
    let offer = play_anyway_offer(track_id)
        .filter(|offer| offer.candidate_id == candidate_id)
        .ok_or(
            "This source is no longer offered for this recording. Play the track again first.",
        )?;
    store.set_user_chosen_playback_source(
        track_id,
        &json!({"schemaVersion":1,"userChosen":true,"verified":false,
            "provider":offer.provider,"candidateId":offer.candidate_id,"url":offer.url,
            "title":offer.title,"uploader":offer.uploader,"durationSeconds":offer.duration_seconds,
            "chosenAt":chrono::Utc::now().to_rfc3339()}),
    )?;
    Ok(offer)
}

/// The persisted user-chosen source for a request, as an explicit candidate.
fn user_chosen_candidate(store: &Store, track: &Track) -> Option<Candidate> {
    let value = store
        .user_chosen_playback_source(&track.id)
        .ok()
        .flatten()?;
    if value["schemaVersion"] != 1 || value["userChosen"] != true {
        return None;
    }
    let provider = value["provider"].as_str()?;
    let id = value["candidateId"].as_str()?;
    let url = value["url"].as_str()?;
    let (id_provider, provider_id) = id.split_once(':')?;
    let canonical = linked_candidate(&Track {
        source_url: url.to_owned(),
        ..Track::default()
    })?;
    if provider != "youtube"
        || id_provider != provider
        || canonical.provider != provider
        || canonical.id != id
        || !valid_youtube_video_id(provider_id)
    {
        return None;
    }
    Some(Candidate {
        id: id.to_owned(),
        provider: provider.to_owned(),
        url: canonical.url,
        title: value["title"].as_str().unwrap_or(&track.title).to_owned(),
        uploader: value["uploader"].as_str().map(str::to_owned),
        duration_seconds: value["durationSeconds"].as_f64(),
        permission: "unknown".into(),
        confidence: "review".into(),
        source_metadata: Some(json!({"userChosenSource":true})),
        ..Candidate::default()
    })
}

fn mark_user_chosen(source: &mut ResolvedSource) {
    if let Some(candidate) = source.candidate.as_mut() {
        let metadata = candidate.source_metadata.get_or_insert_with(|| json!({}));
        if !metadata.is_object() {
            *metadata = json!({});
        }
        metadata["userChosenSource"] = json!(true);
        metadata["userChosenSourceVerified"] = json!(false);
    }
}

/// Refresh the exact candidate that was already playing after a transport stall.
/// This is intentionally separate from ordinary resolution: it bypasses only the
/// cached signed URL for this candidate and never performs a broad search.
pub(crate) async fn resolve_candidate_fresh_until(
    store: &Store,
    acquisition: &AcquisitionManager,
    track: &Track,
    mut candidate: Candidate,
    explicitly_pinned: bool,
    cancel: watch::Receiver<bool>,
    webview_generation: u64,
    deadline: PlaybackDeadline,
    seek_recovery: bool,
) -> Result<ResolvedSource, String> {
    let trace = SourceTrace::new(None, None, Some(webview_generation));
    let completion = ResolutionTraceGuard::begin(
        trace.clone(),
        &track.provider,
        true,
        cancel.clone(),
        deadline,
    );
    let result = tokio::select! {
        biased;
        _ = wait_for_cancellation(cancel.clone()) => Err("Cancelled".into()),
        result = async {
            if *cancel.borrow() { return Err("Cancelled".into()); }
            let settings = store_settings_blocking(store)?;
            if candidate.provider == "bandcamp" && !explicitly_pinned
                && crate::bandcamp_fallback::eligible(track, &settings, false, 2) {
                return crate::bandcamp_fallback::refresh(store, acquisition, track, &candidate,
                    &settings, cancel.clone(), trace.clone(), deadline).await;
            }
            if candidate.id.split_once(':').map(|(provider, _)| provider) != Some(candidate.provider.as_str()) {
                return Err("The stalled playback candidate identity is invalid".into());
            }
            let pinned = source_resolution_is_pinned(track, explicitly_pinned, &settings, true);
            let mut aliases = if pinned {
                crate::artist_credit_aliases::VerifiedPlaybackArtistAliases::default()
            } else {
                crate::artist_credit_aliases::cached_verified_playback_artist_aliases(store, track)
            };
            include_candidate_aliases(&mut aliases,track,&candidate,None);
            if !pinned
                && !policy_matching::evaluate_with_options(
                    track,
                    aliases.tracks(),
                    aliases.isrc_enriched(),
                    aliases.verified_recording_isrc(),
                    &candidate, settings.matching_level, store, settings.flexible_matching)
                .accepted()
            {
                return Err("The stalled playback candidate no longer passes recording identity checks".into());
            }
            // A timed-out WebView seek can be a container-index limitation even
            // when the exact candidate's refreshed WebM URL is otherwise valid.
            // Offer a same-video AAC URL first, but only for the strict explicit
            // YouTube case; ordinary transport refreshes retain the extractor path.
            let seek_compatible_audio = if seek_recovery
                && direct_youtube_enabled()
                && acquisition::uses_managed_ytdlp(&settings.yt_dlp_path)
                && direct_youtube_foreground_context(&trace)
                && direct_youtube_explicit_id(track, &candidate, 2).is_some()
            {
                try_direct_youtube_explicit_recovery(
                    acquisition,
                    track,
                    &candidate,
                    pinned,
                    cancel.clone(),
                    &trace,
                    deadline,
                )
                .await?
            } else {
                None
            };
            let audio = if let Some(audio) = seek_compatible_audio {
                audio
            } else {
                acquisition.extract_playback_audio_fresh_or_prepared_traced(
                    &candidate, &settings, cancel.clone(), true, trace.clone(), deadline, None,
                ).await?
            };
            if *cancel.borrow() { return Err("Cancelled".into()); }
            if !fresh_candidate_audio_identity_matches(track, &candidate, &audio) {
                return Err("The refreshed audio source did not resolve to the same provider recording".into());
            }
            bind_linked_soundcloud_provider_id(&mut candidate, &audio);
            include_candidate_aliases(&mut aliases,track,&candidate,Some(&audio));
            let requires_identity_check = !pinned || candidate.provider == "bandcamp";
            if verify_with_playback_alias_context_traced(track, &aliases, &mut candidate, &audio, requires_identity_check, settings.matching_level, store, settings.flexible_matching, Some(&trace)).is_none() {
                return Err("The refreshed audio source identity does not match this recording".into());
            }
            if pinned {
                record_exact_album_length_mismatch(&trace, track, &candidate, &audio);
            }
            let audio = acquisition.validate_playback_audio_traced(
                &candidate, audio, cancel.clone(), trace.clone(), deadline,
            ).await?;
            let duration = audio.duration_seconds.or(candidate.duration_seconds)
                .filter(|value| value.is_finite() && *value >= 0.);
            Ok(ResolvedSource {
                origin: ResolvedSourceOrigin::Existing,
                source: AudioSource {
                    input: audio.url.clone(),
                    ffmpeg: crate::tools::executable(&settings.ffmpeg_path, "ffmpeg"),
                    headers: audio.headers.clone(),
                    decoder_hint: Some(AudioSourceDecoderHint {
                        mime_type: Some(audio.mime_type.clone()), codec: audio.codec.clone(),
                        duration_seconds: audio.duration_seconds,
                        content_length: audio.expected_content_length,
                        has_video: audio.selected_format_has_video,
                        decode_policy: crate::native_output::AudioSourceDecodePolicy::Automatic,
                        decoder_fingerprint: None,
                    }),

                    cenc: None,
                },
                quality: resolved_audio_quality(track, &candidate, &audio),
                candidate: Some(candidate), station: None, duration,
            })
        } => result,
    };
    let result = normalize_resolver_deadline(result, deadline, *cancel.borrow());
    completion.finish(&result);
    result
}

fn fresh_candidate_audio_identity_matches(
    track: &Track,
    candidate: &Candidate,
    audio: &acquisition::PreviewAudio,
) -> bool {
    let Some((provider, expected_id)) = candidate.id.split_once(':') else {
        // A linked SoundCloud page is the selected source identity until the
        // extractor supplies its numeric provider ID. Keep this exception
        // limited to the exact canonical page saved on the track.
        return candidate.provider == "soundcloud"
            && candidate.id.is_empty()
            && linked_soundcloud_page_matches(track, candidate)
            && audio
                .resolved_provider_id
                .as_deref()
                .is_some_and(valid_soundcloud_provider_id)
            && valid_soundcloud_audio_stream_url(&audio.url)
            && audio
                .resolved_title
                .as_deref()
                .is_some_and(|title| !title.trim().is_empty());
    };
    if provider != candidate.provider {
        return false;
    }
    if provider == "monochrome" {
        // Monochrome's normal resolver has no extractor title/id fields. Its
        // canonical catalog URL is its stable identity, and Client::inspect
        // probes that same URL before returning playable container metadata.
        let mut source_track = track.clone();
        source_track.source_url = candidate.url.clone();
        source_track.playback_range = None;
        let Some(canonical) = linked_candidate(&source_track) else {
            return false;
        };
        canonical.provider == candidate.provider
            && canonical.id == candidate.id
            && canonical.url == candidate.url
            && audio.url == canonical.url
            && crate::monochrome::validate_url(&audio.url).is_ok()
    } else {
        audio.resolved_provider_id.as_deref() == Some(expected_id)
            && audio
                .resolved_title
                .as_deref()
                .is_some_and(|title| !title.trim().is_empty())
    }
}

fn valid_soundcloud_provider_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= 20 && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn valid_soundcloud_audio_stream_url(value: &str) -> bool {
    let Ok(url) = url::Url::parse(value) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && (host == "soundcloud.com"
            || host.ends_with(".soundcloud.com")
            || host == "sndcdn.com"
            || host.ends_with(".sndcdn.com")
            || host == "playback.media-streaming.soundcloud.cloud")
}

fn linked_soundcloud_page_matches(track: &Track, candidate: &Candidate) -> bool {
    fn canonical_page(raw: &str) -> Option<String> {
        let mut url = acquisition::validate_source_url(raw, "soundcloud").ok()?;
        let host = url.host_str()?;
        if host != "soundcloud.com" && !host.ends_with(".soundcloud.com") {
            return None;
        }
        let parts = url
            .path_segments()?
            .filter(|segment| !segment.is_empty())
            .collect::<Vec<_>>();
        if parts.len() != 2
            || parts[1] == "sets"
            || matches!(
                parts[0],
                "discover" | "search" | "charts" | "you" | "stream"
            )
        {
            return None;
        }
        url.set_query(None);
        url.set_fragment(None);
        Some(url.to_string())
    }

    let source_url = track
        .playback_range
        .as_ref()
        .map(|range| range.source_url.as_str())
        .filter(|url| !url.trim().is_empty())
        .unwrap_or(&track.source_url);
    canonical_page(source_url)
        .zip(canonical_page(&candidate.url))
        .is_some_and(|(source, selected)| source == selected)
}

fn bind_linked_soundcloud_provider_id(
    candidate: &mut Candidate,
    audio: &acquisition::PreviewAudio,
) {
    if candidate.provider == "soundcloud" && candidate.id.is_empty() {
        if let Some(id) = audio
            .resolved_provider_id
            .as_deref()
            .filter(|id| valid_soundcloud_provider_id(id))
        {
            candidate.id = format!("soundcloud:{id}");
        }
    }
}

fn resolved_registered_local_duration(
    track: &Track,
    asset_track: &Track,
    asset_duration_seconds: Option<f64>,
) -> Option<f64> {
    let duration = track
        .playback_range
        .as_ref()
        .map(|range| range.end_time - range.start_time)
        .or_else(|| {
            if asset_track.provenance["automaticExcerpt"].is_object() {
                asset_duration_seconds
            } else {
                // Keep an existing catalog duration authoritative, but use
                // the registered asset's measured duration when the catalog
                // omitted one. Decoder fallbacks (such as FFmpeg for local
                // Opus) may not be able to report duration themselves.
                track.duration_seconds.or(asset_duration_seconds)
            }
        });
    duration.filter(|value| value.is_finite() && *value >= 0.)
}

struct CancelSourceChildren(watch::Sender<bool>);
impl Drop for CancelSourceChildren {
    fn drop(&mut self) {
        self.0.send_replace(true);
    }
}

struct SpotifyRoleTaskCompletion {
    trace: SourceTrace,
    completed: bool,
}

impl SpotifyRoleTaskCompletion {
    fn new(trace: SourceTrace) -> Self {
        Self {
            trace,
            completed: false,
        }
    }

    fn finish(mut self, available: bool) {
        self.trace.finish_spotify_track_role_task(available);
        self.completed = true;
    }
}

impl Drop for SpotifyRoleTaskCompletion {
    fn drop(&mut self) {
        if !self.completed {
            self.trace.finish_spotify_track_role_task(false);
        }
    }
}

// The gate may wait only through its original two-second window. The
// request-owned loader can finish during concurrent search/extraction, bounded
// by the unchanged absolute startup deadline and its caller cancellation.
fn spawn_spotify_role_lookup<F, Fut>(
    trace: &SourceTrace,
    original: &Track,
    deadline: PlaybackDeadline,
    read: F,
) where
    F: FnOnce(tokio::time::Instant) -> Fut + Send + 'static,
    Fut: std::future::Future<
            Output = Result<
                Option<spotify_role_context::SpotifyTrackRoleContext>,
                spotify_role_diagnostics::RoleLookupFailure,
            >,
        > + Send
        + 'static,
{
    let wait_deadline = deadline.cap(Duration::from_secs(2));
    if wait_deadline <= tokio::time::Instant::now() {
        return;
    }
    let loader_deadline = deadline.instant();
    let request = original.clone();
    let role_trace = trace.clone();
    let task = tokio::spawn(async move {
        let completion = SpotifyRoleTaskCompletion::new(role_trace.clone());
        let started = Instant::now();
        let result = read(loader_deadline).await;
        let (accepted, stage, outcome) = match result {
            Ok(Some(context)) => {
                let accepted = role_trace.remember_spotify_track_role_context(&request, context);
                (
                    accepted,
                    "retain_context",
                    if accepted {
                        "available"
                    } else {
                        "binding_rejected"
                    },
                )
            }
            Ok(None) => (false, "service", "service_missing"),
            Err(failure) => (false, failure.stage(), failure.outcome()),
        };
        role_trace.event(
            "spotify_track_role_context",
            "spotify",
            json!({"durationMs":started.elapsed().as_millis(), "available":accepted,
                        "roleStage":stage,"roleOutcome":outcome}),
        );
        completion.finish(accepted);
    });
    trace.store_spotify_track_role_task(wait_deadline, task);
}

fn catalog_entry_requires_audio_identity(track: &Track) -> bool {
    if track.provider != "catalog" {
        return false;
    }
    if track.title.trim().is_empty() {
        return true;
    }
    if !crate::recording_identity::placeholder_title(&track.title) {
        return false;
    }
    if crate::recording_identity::RecordingIdentity::from_track(track)
        .isrc
        .is_some()
    {
        return false;
    }
    // "Unknown" is also a literal song title. A known artist or structured
    // performer lets the normal verifier try that title. Legacy data-track
    // markers still require an identified recording or a playable source.
    crate::matching::normalize(&track.title) != "unknown"
        || crate::search_plan::SearchPlan::for_track(track, &[])
            .queries
            .is_empty()
}

// Keep Subsonic's authenticated relay and fallback futures off the ordinary
// resolver stack, including when no Subsonic account is configured.
async fn resolve_media_server(
    store: &Store,
    acquisition: &AcquisitionManager,
    track: &Track,
    cancel: watch::Receiver<bool>,
    settings: Settings,
    trace: &SourceTrace,
    failed: &[FailedPlaybackCandidate],
    deadline: PlaybackDeadline,
    attempt_limit: usize,
) -> Result<ResolvedSource, String> {
    let service = acquisition
        .media_server_service(&track.provider)
        .ok_or("Media server playback is unavailable")?;
    let direct_deadline = if service.fallback_track(track).is_some() {
        deadline.cap(Duration::from_secs(5))
    } else {
        deadline.instant()
    };
    let direct = tokio::time::timeout_at(direct_deadline, service.resolve(track, &settings))
        .await
        .unwrap_or_else(|_| Err("The media server did not respond in time".into()));
    let fallback = match direct {
        Ok(source) => return Ok(source),
        Err(error) => service.fallback_track(track).ok_or(error)?,
    };
    let mut exact_settings = settings;
    exact_settings.matching_level = crate::recording_match::MatchLevel::Exact;
    let request = without_stale_local_asset(&fallback);
    let alternate = Box::pin(resolve_inner_prepared(
        store,
        acquisition,
        &request,
        None,
        cancel,
        exact_settings,
        trace,
        failed,
        deadline,
        attempt_limit,
    ))
    .await?;
    if service.fallback_track(track).is_none() {
        return Err("Online fallback for this media server is no longer available".into());
    }
    if !crate::subsonic::verified_alternate(&alternate) {
        return Err(
            "The media server is unavailable and no verified alternate recording was found".into(),
        );
    }
    Ok(alternate)
}

// A catalog shelf can point at an unrelated same-title video. An explicit
// user selection remains pinned; automatic album rows must not hide fresh
// evidence that their video is another performance or mix.
fn youtube_music_automatic_version_conflict(
    track: &Track,
    selected: bool,
    fresh_title: Option<&str>,
) -> bool {
    if selected
        || !exact_youtube_music_selection(track)
        || track.provenance["albumBrowseId"].as_str().is_none()
        || !catalog_source_replaceable(track)
    {
        return false;
    }
    let Some(fresh_title) = fresh_title else {
        return false;
    };
    let keys = |text: &str| {
        let parsed = crate::recording_identity::parse_recording_text(text);
        parsed
            .semantic_versions()
            .filter_map(|label| {
                let c = crate::recording_identity::version_categories(label);
                (c.performance || c.mix || c.cover)
                    .then(|| crate::recording_identity::canonical_version_key(label))
            })
            .collect::<std::collections::BTreeSet<_>>()
    };
    let mut expected = keys(&track.title);
    if let Some(version) = track.version.as_deref() {
        expected.extend(keys(&format!("Track ({version})")));
    }
    let has_performance = expected
        .iter()
        .any(|key| crate::recording_identity::version_categories(key).performance);
    if !has_performance
        && track.album.as_deref().is_some_and(|album| {
            crate::matching::normalize(album).split_whitespace().last() == Some("live")
        })
    {
        expected.insert("live".into());
    }
    let observed = keys(fresh_title);
    observed.iter().any(|actual| {
        let category = crate::recording_identity::version_categories(actual);
        let same_category: Vec<_> = expected
            .iter()
            .filter(|known| {
                let c = crate::recording_identity::version_categories(known);
                (category.performance && c.performance)
                    || (category.mix && c.mix)
                    || (category.cover && c.cover)
            })
            .collect();
        if same_category.is_empty() {
            return true;
        }
        // A generic live label lacks venue/date information, so it cannot
        // contradict a more specific live observation by itself.
        if category.performance
            && (actual == "live" || same_category.iter().any(|key| key.as_str() == "live"))
        {
            return false;
        }
        !same_category.iter().any(|key| *key == actual)
    })
}

fn youtube_music_flexible_fallback_enabled(settings: &Settings) -> bool {
    let options = settings.flexible_matching;
    settings.matching_level == crate::recording_match::MatchLevel::Flexible
        && (options.allow_other_performances
            || options.allow_other_mixes
            || options.allow_other_releases
            || options.allow_other_artists)
}

fn youtube_music_verified_policy_alternative(source: &ResolvedSource, settings: &Settings) -> bool {
    use crate::recording_match::MatchAssessment;
    let Some(metadata) = source
        .candidate
        .as_ref()
        .and_then(|candidate| candidate.source_metadata.as_ref())
    else {
        return false;
    };
    let Ok(assessment) =
        serde_json::from_value::<MatchAssessment>(metadata["matching"]["assessment"].clone())
    else {
        return false;
    };
    youtube_music_policy_assessment_allowed(&assessment, settings)
}

fn youtube_music_policy_assessment_allowed(
    assessment: &crate::recording_match::MatchAssessment,
    settings: &Settings,
) -> bool {
    use crate::recording_match::{
        AlternativeKind, Comparison, MatchAction, MatchRelationship, ProofStrength,
    };
    let options = settings.flexible_matching;
    let enabled = match assessment.alternative_kind {
        Some(AlternativeKind::Performance) => options.allow_other_performances,
        Some(AlternativeKind::Remix) => options.allow_other_mixes,
        Some(AlternativeKind::Release) => options.allow_other_releases,
        Some(AlternativeKind::OtherArtist) => options.allow_other_artists,
        None => false,
    };
    youtube_music_flexible_fallback_enabled(settings)
        && enabled
        && assessment.relationship == MatchRelationship::Alternative
        && assessment.action == MatchAction::Accept
        && assessment.proof_strength != ProofStrength::MetadataOnly
        && assessment.dimensions.title == Comparison::Agree
        && assessment.dimensions.work != Comparison::Conflict
}

fn youtube_music_fallback_error(error: &str) -> bool {
    use crate::playback_failure::{classify, FailureCategory};
    matches!(
        classify(error).category,
        FailureCategory::SourceAccess
            | FailureCategory::SourceUnavailable
            | FailureCategory::SourcePrivate
            | FailureCategory::SourceDeleted
            | FailureCategory::UnsupportedAudio
            | FailureCategory::Timeout
    ) || error == SOURCE_IDENTITY_REJECTED
}

fn recently_observed_youtube_premiere(track: &Track, now: i64) -> bool {
    track.provider == "youtube"
        && track.local_path.is_none()
        && track.asset_id.is_none()
        && track.provenance["youtubeUpcoming"] == true
        && track.provenance["youtubeUpcomingObservedAt"]
            .as_i64()
            .is_some_and(|observed| {
                now.checked_sub(observed)
                    .is_some_and(|age| (0..60).contains(&age))
            })
}

async fn resolve_inner(
    store: &Store,
    acquisition: &AcquisitionManager,
    track: &Track,
    selected: Option<Candidate>,
    cancel: watch::Receiver<bool>,
    trace: &SourceTrace,
    failed: &[FailedPlaybackCandidate],
    deadline: PlaybackDeadline,
    attempt_limit: usize,
    bypass_local: bool,
) -> Result<ResolvedSource, String> {
    trace.event("settings_read_start", &track.provider, json!({}));
    let settings_started = Instant::now();
    let settings = store_settings_blocking(store)?;
    trace.event(
        "settings_read_end",
        &track.provider,
        json!({"durationMs":settings_started.elapsed().as_millis()}),
    );
    if matches!(track.provider.as_str(), "subsonic" | "jellyfin") {
        if selected.is_some() {
            return Err("Play the saved server recording without an override".into());
        }
        return Box::pin(resolve_after_local_preflight(
            store,
            track,
            bypass_local,
            |prepared| async move {
                if !bypass_local && prepared.local_path.is_some() {
                    resolve_inner_prepared(
                        store,
                        acquisition,
                        &prepared,
                        None,
                        cancel,
                        settings,
                        trace,
                        failed,
                        deadline,
                        attempt_limit,
                    )
                    .await
                } else {
                    resolve_media_server(
                        store,
                        acquisition,
                        &prepared,
                        cancel,
                        settings,
                        trace,
                        failed,
                        deadline,
                        attempt_limit,
                    )
                    .await
                }
            },
        ))
        .await;
    }
    // An explicit "Play anyway" choice for this recording replaces search.
    // A playable local file still wins over the remembered online source.
    let user_choice = (selected.is_none() && !bypass_local && track.local_path.is_none())
        .then(|| user_chosen_candidate(store, track))
        .flatten();
    let user_chosen = user_choice.is_some();
    if user_chosen {
        trace.event(
            "user_chosen_source",
            &track.provider,
            json!({"selected":true}),
        );
    }
    let selected = selected.or(user_choice);
    let explicit_source = source_resolution_is_pinned(track, selected.is_some(), &settings, false)
        || track.provenance.get("portablePlaybackSource").is_some();
    let automatic_source = !explicit_source && selected.is_none();
    // Positive Spotify contributor roles refine performer facts at each
    // matching level; the normal evaluator retains control of completeness and
    // acceptance policy. Run the exact-ID read alongside candidate retrieval.
    if automatic_source
        && (track.local_path.is_none() || bypass_local)
        && spotify_role_context::request_is_unmodified_exact_spotify_track(track)
    {
        let acquisition = acquisition.clone();
        let request = track.clone();
        let cancel = cancel.clone();
        spawn_spotify_role_lookup(trace, track, deadline, move |loader_deadline| async move {
            acquisition
                .read_spotify_track_role_context(&request, loader_deadline, cancel)
                .await
        });
    }
    let bypassed_track;
    let track = if bypass_local {
        bypassed_track = without_stale_local_asset(track);
        &bypassed_track
    } else {
        track
    };
    let soulseek_file = track.provider == "slskd"
        && selected
            .as_ref()
            .is_none_or(|candidate| candidate.provider == "slskd");
    let use_saved_local = selected.is_none() && exact_youtube_music_selection(track);
    let result = resolve_after_local_preflight(store, track, (explicit_source && !soulseek_file && !use_saved_local) || bypass_local, |prepared_track| {
        Box::pin(async move {
            if prepared_track.local_availability == "missing"
                && prepared_track.local_path.is_none()
                && track.local_path.as_deref().is_none_or(|path| {
                    std::path::Path::new(path).try_exists().is_ok_and(|exists| !exists)
                })
            {
                if let Some(mut evidence) = trace.startup_evidence.as_ref().and_then(|item| item.lock().ok()) {
                    evidence.missing_download = true;
                }
            }
            if selected.is_none() && recently_observed_youtube_premiere(&prepared_track, chrono::Utc::now().timestamp()) {
                return Err(crate::playback_failure::YOUTUBE_PREMIERE_PENDING.into());
            }
            if soulseek_file && prepared_track.local_path.is_none() {
                return Err(SOULSEEK_DOWNLOAD_REQUIRED.into());
            }
            if !explicit_source
                && prepared_track.local_path.is_none()
                && catalog_entry_requires_audio_identity(&prepared_track)
            {
                return Err("This catalog entry does not identify a playable audio recording. Choose a named recording.".into());
            }
            let mut prepared_track = prepared_track;
            if selected.is_none() && prepared_track.local_path.is_none()
                && crate::bandcamp::playback_enabled()
                && !overrides_import_url(&prepared_track, &settings)
                && matches!(prepared_track.provider.as_str(), "import" | "bandcamp")
                && crate::bandcamp::validate_album_page_url(&prepared_track.source_url).is_ok()
            {
                let started = Instant::now();
                let album = tokio::select! {
                    biased;
                    _ = wait_for_cancellation(cancel.clone()) => return Err("Cancelled".into()),
                    result = tokio::time::timeout(deadline.remaining().min(Duration::from_secs(6)), crate::collection_sources::import_bandcamp(&prepared_track.source_url)) => result.ok().and_then(Result::ok),
                };
                let resolved = album.as_ref().and_then(|album| imported_bandcamp_album_track(&prepared_track, &album.entries));
                trace.event("bandcamp_reference_verification_end", "bandcamp", json!({"durationMs":started.elapsed().as_millis(),"accepted":resolved.is_some(),"hasResults":album.is_some()}));
                if let Some(resolved) = resolved { prepared_track = resolved; }
            }
            let mut effective_track = crate::matching::chart_playback_identity(&prepared_track).into_owned();
            crate::artists::strip_unverified_lastfm_recording_proof(store, &mut effective_track);
            // Recover missing exact-catalog facts before spending scarce audio
            // extractions. Exact catalog IDs never authorize a different mix.
            let missing_duration_prepass = automatic_source
                && duration_prepass_needed(&effective_track, selected.is_some(), &settings);
            let duration_prepass_deadline = PlaybackDeadline::at(deadline.cap(Duration::from_secs(2)));
            let early_catalog_refresh = should_refresh_incomplete_catalog(
                &effective_track, selected.is_some(), &settings, Some(store),
            );
            if early_catalog_refresh || missing_duration_prepass && supports_catalog_playback_refresh(&effective_track) {
                effective_track = refresh_incomplete_catalog(
                    effective_track, cancel.clone(),
                    if missing_duration_prepass { duration_prepass_deadline } else { deadline },
                    Some(store),
                    |request, progress| async move { acquisition.refresh_playback_catalog_track(&request, Some(&progress)).await },
                ).await?;
            }
            let excerpt_request_track = effective_track.clone();
            crate::recording_identity::hydrate_identifiers(&mut effective_track);
            // A valid registered download takes priority over an online binding.
            // If local preflight removed a stale file, resolve only the reviewed
            // provider identity; a failed binding must not become flexible search.
            let selected = if selected.is_none() && effective_track.local_path.is_none() {
                crate::playlist_sync::resolve_portable_playback_candidate(
                    store, acquisition, &effective_track, &settings, cancel.clone(),
                ).await?
            } else {
                selected
            };
            if !bypass_local && selected.is_none()
                && !source_resolution_is_pinned(&effective_track, false, &settings, true)
                && effective_track.local_path.is_none()
            {
                if let Some(asset) = crate::compilation_excerpt::cached_asset(
                    store,
                    &excerpt_request_track,
                    &settings,
                ) {
                    effective_track.local_path = Some(asset.path.clone());
                    effective_track.asset_id = Some(asset.id.clone());
                    effective_track.local_availability = "available".into();
                    if !effective_track.provenance.is_object() {
                        effective_track.provenance = json!({});
                    }
                    effective_track.provenance["approximateExcerpt"] =
                        asset.track.provenance["automaticExcerpt"].clone();
                }
            }
            let mut effective_trace = trace.clone();
            if automatic_source
                && !bypass_local
                && !source_resolution_is_pinned(&effective_track, selected.is_some(), &settings, true)
                && deadline.remaining() > Duration::from_secs(8)
                && crate::musicbrainz_apple_disc::eligible(&effective_track)
            {
                let started = Instant::now();
                let prepared = Box::pin(crate::musicbrainz_apple_disc::prepare_playback_track(
                    store, &effective_track, cancel.clone(),
                    deadline.instant() - Duration::from_secs(8),
                )).await;
                if *cancel.borrow() {
                    return Err("Cancelled".into());
                }
                let accepted = matches!(&prepared, Ok(Some(_)));
                if let Ok(Some(enriched)) = prepared {
                    effective_trace.classical_disc_track = Some(Arc::new(enriched.clone()));
                    effective_track = enriched;
                }
                trace.event("classical_disc_lookup_end", "musicbrainz", json!({
                    "accepted":accepted,
                    "classicalAliasCount":effective_track.provenance["playbackMusicBrainzAppleDiscProof"]["artistAliases"]
                        .as_array().map_or(0, Vec::len),
                    "durationMs":started.elapsed().as_millis(),
                }));
            }
            if automatic_source
                && !bypass_local
                && effective_track.duration_seconds.is_none()
                && !source_resolution_is_pinned(&effective_track, selected.is_some(), &settings, true)
                && deadline.remaining() > Duration::from_secs(8)
                && crate::traxsource_duration_proof::is_eligible(&prepared_track)
            {
                let started = Instant::now();
                let until = if missing_duration_prepass { duration_prepass_deadline.instant() }
                    else { deadline.instant() - Duration::from_secs(8) };
                let prepared = tokio::time::timeout_at(until, crate::traxsource_duration_proof::prepare(
                    store, acquisition, &prepared_track, cancel.clone(), until,
                )).await.unwrap_or(Ok(None));
                if *cancel.borrow() {
                    return Err("Cancelled".into());
                }
                let outcome = match prepared {
                    Ok(Some(enriched)) => {
                        effective_track = enriched;
                        effective_trace.catalog_duration_enriched = true;
                        "success"
                    }
                    Ok(None) => "no_verified_evidence",
                    Err(_) => "failed",
                };
                trace.event("catalog_duration_lookup_end", "other", json!({
                    "catalogProvider":effective_track.provenance["playbackCatalogDurationProof"]["provider"].as_str().unwrap_or("traxsourceMalformedClock"),
                    "accepted":effective_trace.catalog_duration_enriched,
                    "outcome":outcome,
                    "durationMs":started.elapsed().as_millis(),
                }));
            }
            if !source_resolution_is_pinned(&effective_track, selected.is_some(), &settings, true)
                && effective_track.provider == "radio_song"
                && effective_track.duration_seconds.is_none()
                && effective_track.isrc.is_some()
            {
                if let Some(enriched) = crate::artist_alias_discovery::cached_identifier_track(store, &effective_track) {
                    effective_track = enriched;
                } else if deadline.remaining() > Duration::from_secs(12) {
                    let started = Instant::now();
                    let opportunity = if missing_duration_prepass { duration_prepass_deadline }
                        else { PlaybackDeadline::after(Duration::from_secs(3)) };
                    let _ = crate::artist_alias_lookup::lookup(acquisition, &effective_track, cancel.clone(), opportunity, trace).await;
                    if *cancel.borrow() { return Err("Cancelled".into()); }
                    if let Some(enriched) = crate::artist_alias_discovery::cached_identifier_track(store, &effective_track) {
                        effective_track = enriched;
                    }
                    trace.event("identifier_lookup_end", "musicbrainz", json!({"accepted":effective_track.duration_seconds.is_some(),"elapsedMs":started.elapsed().as_millis()}));
                }
            }
            if should_prepare_catalog_duration(
                &effective_track,
                selected.is_some(),
                &settings,
            ) && deadline.remaining() > Duration::from_secs(8)
                || missing_duration_prepass
                    && effective_track.duration_seconds.is_none()
                    && !duration_prepass_deadline.remaining().is_zero()
            {
                let started = Instant::now();
                let catalog_duration_policy =
                    crate::discogs_duration_orchestration::CatalogDurationPolicy {
                        matching_level: settings.matching_level,
                        flexible_options: settings.flexible_matching,
                    };
                trace.event("catalog_duration_lookup_start", "other", json!({"catalogProvider":"independentCatalog"}));
                let until = if missing_duration_prepass { duration_prepass_deadline.instant() }
                    else { deadline.instant() - Duration::from_secs(8) };
                let prepared = tokio::select! {
                    biased;
                    _ = wait_for_cancellation(cancel.clone()) => return Err("Cancelled".into()),
                    lookup = tokio::time::timeout_at(until, acquisition.prepare_catalog_duration_track(
                        &effective_track, catalog_duration_policy, cancel.clone(), until,
                    )) => lookup.unwrap_or(Ok(None)),
                };
                if *cancel.borrow() || prepared.as_ref().is_err_and(|error| error == "Spotify recording verification was canceled") {
                    return Err("Cancelled".into());
                }
                if let Ok(Some(prepared)) = prepared {
                    let verified_artist_variants = prepared.verified_artist_variants.clone();
                    if let Some(mut enriched) = validated_catalog_duration_track(
                        &effective_track,
                        prepared,
                        catalog_duration_policy,
                    ) {
                        let proof = &enriched.provenance["playbackCatalogDurationProof"];
                        if proof["provider"] == "discogsAppleCompleteAlbum"
                            && proof["releaseDateClaim"] == "barcodeMatched"
                        {
                            // This title belongs to the same verified UPC and track
                            // position. Use it only in this playback request.
                            if let Some(title) = proof["evidence"]["appleTitle"].as_str() {
                                enriched.title = title.to_owned();
                            }
                        }
                        effective_track = enriched;
                        effective_trace.catalog_duration_enriched = true;
                        effective_trace.catalog_artist_variants = verified_artist_variants;
                    }
                }
                trace.event("catalog_duration_lookup_end", "other", json!({"catalogProvider":if effective_trace.catalog_duration_enriched {effective_track.provenance["playbackCatalogDurationProof"]["provider"].as_str().unwrap_or("independentCatalog")}else{"independentCatalog"},"accepted":effective_trace.catalog_duration_enriched,"catalogDurationSeconds":if effective_trace.catalog_duration_enriched {effective_track.duration_seconds}else{None},"sourceFingerprint":if effective_trace.catalog_duration_enriched {effective_track.provenance["playbackCatalogDurationProof"]["sourceFingerprint"].clone()}else{Value::Null},"durationMs":started.elapsed().as_millis()}));
            }
            if automatic_source
                && !bypass_local
                && effective_track.local_path.is_none()
                && !source_resolution_is_pinned(&effective_track, selected.is_some(), &settings, true)
            {
                let mut exact_deezer = None;
                if effective_track.provider == "deezer" && deadline.remaining() > Duration::from_secs(10) {
                    let until = deadline.cap(crate::isrc_crosswalk::FOREGROUND_BUDGET);
                    if let Some((enriched, recording)) = tokio::select! {
                        biased;
                        _ = wait_for_cancellation(cancel.clone()) => return Err("Cancelled".into()),
                        result = tokio::time::timeout_at(
                            until,
                            crate::discovery::enrich_deezer_search_track(&effective_track, until),
                        ) => result.ok().flatten(),
                    } {
                        effective_track = enriched;
                        exact_deezer = Some(recording);
                    }
                }
                if let Some(isrc) = crate::isrc_crosswalk::request_isrc(&effective_track) {
                    let started = Instant::now();
                    // MusicBrainz requests wait briefly for the crosswalk; other
                    // requests use a cached answer and refresh it off the path.
                    let lastfm_proof = &effective_track.provenance["playbackLastfmMusicBrainzProof"];
                    let verified_lastfm_isrc = crate::artists::lastfm_artist_proof_matches(store, &effective_track, lastfm_proof)
                        && lastfm_proof["isrcAuthority"] == "musicbrainz-exact-recording"
                        && lastfm_proof["isrc"].as_str() == Some(isrc.as_str())
                        && effective_track.provenance["manualFields"]["isrc"] != true;
                    let foreground = (effective_track.provider == "musicbrainz" || verified_lastfm_isrc)
                        && deadline.remaining() > Duration::from_secs(10);
                    let lookup = if let Some(recording) = exact_deezer.filter(|recording| recording.isrc == isrc) {
                        Ok(crate::isrc_crosswalk::Lookup::Found { recording, cached: false })
                    } else if let Some(cached) = crate::isrc_crosswalk::cached(store, &isrc) {
                        Ok(cached)
                    } else if foreground {
                        let until = deadline.cap(crate::isrc_crosswalk::FOREGROUND_BUDGET);
                        tokio::select! {
                            biased;
                            _ = wait_for_cancellation(cancel.clone()) => return Err("Cancelled".into()),
                            result = crate::isrc_crosswalk::lookup(store, &isrc, until) => result,
                        }
                    } else {
                        let store = acquisition.alias_store();
                        let code = isrc.clone();
                        tokio::spawn(async move {
                            let until = tokio::time::Instant::now() + Duration::from_secs(5);
                            let _ = crate::isrc_crosswalk::lookup(&store, &code, until).await;
                        });
                        Err(())
                    };
                    let outcome = match &lookup {
                        Ok(crate::isrc_crosswalk::Lookup::Found { recording, cached }) => {
                            if !recording.consistent_with(&effective_track) { "inconsistent" }
                            else if *cached { "cached" } else { "found" }
                        }
                        Ok(crate::isrc_crosswalk::Lookup::NotFound { .. }) => "not_found",
                        Err(()) if foreground => "failed",
                        Err(()) => "skipped",
                    };
                    let recording = lookup
                        .ok()
                        .and_then(crate::isrc_crosswalk::Lookup::recording)
                        .filter(|recording| recording.consistent_with(&effective_track));
                    let query_added = recording
                        .as_ref()
                        .is_some_and(|recording| recording.search_query(&effective_track).is_some());
                    effective_trace = effective_trace.with_isrc_crosswalk(recording);
                    trace.event("isrc_crosswalk_lookup_end", "other", json!({
                        "crosswalkOutcome":outcome,"queryAdded":query_added,
                        "durationMs":started.elapsed().as_millis(),
                    }));
                }
            }
            // A missing download's locator is an untrusted retrieval hint.
            // Give it one extraction before discovery, using the same recording
            // and transport checks as other automatic candidates.
            let mut acquisition_exclusions = None;
            if automatic_source && !bypass_local && selected.is_none() && effective_track.local_path.is_none() {
                if let Some(candidate) = recorded_acquisition_candidate(
                    &prepared_track, failed, acquisition.bandcamp_playback_enabled(),
                ).filter(|candidate| trace.can_spend_extraction_for(&candidate.provider)) {
                    let mut attempt_trace = effective_trace.clone();
                    attempt_trace.recorded_acquisition_attempt = true;
                    let attempt_deadline = recorded_acquisition_deadline(deadline);
                    let pass = AliasResolutionPass::default();
                    let result = within_shared_deadline(attempt_deadline, Box::pin(resolve_serial(
                        store, acquisition, &effective_track, Some(candidate.clone()),
                        cancel.clone(), settings.clone(), &attempt_trace, failed,
                        attempt_deadline, 1, &pass,
                    ))).await;
                    match result {
                        Ok(source) => return Ok(source),
                        Err(error) if implicit_link_error_is_terminal(&error, deadline) => {
                            return Err(error);
                        }
                        Err(error) => {
                            trace.note_source_failure(&candidate.provider, &error, false);
                            acquisition_exclusions = Some(failed_with_excluded_candidate(failed, &candidate));
                        }
                    }
                }
            }
            let failed = acquisition_exclusions.as_deref().unwrap_or(failed);
            let background_allowed = automatic_source
                && !*cancel.borrow()
                && !trace.native_operation_id.as_deref().is_some_and(|id| id.starts_with("preparation:"));
            let exact_youtube_music = exact_youtube_music_selection(&effective_track)
                && effective_track.local_path.is_none()
                && selected.as_ref().is_none_or(|candidate| {
                    candidate.provider == "youtube" && candidate.id == effective_track.id
                });
            if exact_youtube_music {
                if let Some(mut evidence) = trace.startup_evidence.as_ref().and_then(|item| item.lock().ok()) {
                    evidence.attempted = true;
                }
            }
            if effective_track.local_path.is_none()
                && effective_track.duration_seconds.is_some_and(|seconds| seconds.is_finite() && seconds > 0.0)
                && selected.as_ref().is_none_or(|candidate| {
                    exact_youtube_music_album_candidate(&effective_track, candidate)
                })
                && deadline.remaining() > Duration::from_secs(3)
                && trace.can_spend_extraction_for("youtube")
                && attempt_limit > 1
                && trace.extraction_attempts_used() == 0
            {
                if let Some(counterpart) = cached_exact_album_audio_counterpart(store, &effective_track) {
                    let pass = AliasResolutionPass::default();
                    let mut counterpart_trace = effective_trace.clone();
                    counterpart_trace.exact_album_audio_counterpart_attempt = true;
                    let opportunity = PlaybackDeadline::at(
                        deadline.cap((deadline.remaining() / 3).min(Duration::from_secs(6))),
                    );
                    let attempt = within_shared_deadline(opportunity, Box::pin(resolve_serial(
                        store, acquisition, &counterpart, None, cancel.clone(), settings.clone(),
                        &counterpart_trace, failed, opportunity, 1, &pass,
                    ))).await;
                    if let Ok(source) = attempt {
                        if source.candidate.as_ref().is_some_and(|candidate| candidate.id == counterpart.id)
                        {
                            if let Some(mut evidence) = trace.startup_evidence.as_ref().and_then(|item| item.lock().ok()) {
                                evidence.verified_candidate = true;
                            }
                            return Ok(source);
                        }
                    }
                    if *cancel.borrow() {
                        return Err("Cancelled".into());
                    }
                }
            }
            let youtube_alternate = selected.is_none()
                && exact_youtube_music_selection(&effective_track)
                && catalog_source_replaceable(&effective_track)
                && effective_track.local_path.is_none()
                && settings.streaming_fallback_enabled;
            let exact_deadline = if youtube_alternate && deadline.remaining() > Duration::from_secs(12) {
                PlaybackDeadline::at(deadline.cap(Duration::from_secs(9)))
            } else {
                deadline
            };
            let deezer_nomination_eligible = automatic_source && !bypass_local && !*cancel.borrow()
                && deezer_nomination_request(&effective_track, &settings);
            let deezer_task = (deezer_nomination_eligible && background_allowed
                && deadline.remaining() >= DEEZER_RECOVERY_MIN_REMAINING)
                .then(|| start_deezer_release_nomination(
                    acquisition.clone(), effective_track.clone(), cancel.clone(), trace.clone(), deadline,
                ));
            let mut result = resolve_inner_prepared(store, acquisition, &effective_track, selected.clone(), cancel.clone(),
                settings.clone(), &effective_trace, failed, exact_deadline, attempt_limit).await;
            if exact_youtube_music {
                if let Some(mut evidence) = trace.startup_evidence.as_ref().and_then(|item| item.lock().ok()) {
                    evidence.exact_failed |= result.is_err();
                    evidence.verified_candidate |= result.as_ref().is_ok_and(|source| source.candidate.as_ref()
                        .is_some_and(|candidate| candidate.provider == "youtube" && candidate.id == effective_track.id));
                }
            }
            if youtube_alternate && !*cancel.borrow() && deadline.remaining() > Duration::from_secs(2)
                && result.as_ref().err().is_some_and(|error| youtube_music_fallback_error(error))
            {
                let mut request = effective_track.clone();
                request.source_url.clear();
                if let Some(provenance) = request.provenance.as_object_mut() {
                    provenance.remove("catalogProvider");
                }
                let mut exclusions = failed.to_vec();
                exclusions.push(FailedPlaybackCandidate {
                    provider: "youtube".into(),
                    id: format!("youtube:{}", effective_track.provider_id),
                });
                let mut exact_settings = settings.clone();
                exact_settings.matching_level = crate::recording_match::MatchLevel::Exact;
                trace.event("youtube_music_verified_fallback_start", "youtube", json!({}));
                let flexible_enabled = youtube_music_flexible_fallback_enabled(&settings);
                let exact_fallback_deadline = if flexible_enabled && deadline.remaining() > Duration::from_secs(8) {
                    PlaybackDeadline::at(deadline.cap(deadline.remaining() - Duration::from_secs(4)))
                } else { deadline };
                let alternate = Box::pin(resolve_inner_prepared(store, acquisition, &request, None,
                    cancel.clone(), exact_settings, &effective_trace, &exclusions, exact_fallback_deadline, attempt_limit)).await;
                let accepted = alternate.as_ref().is_ok_and(crate::subsonic::verified_alternate);
                trace.event("youtube_music_verified_fallback_end", "youtube", json!({"accepted":accepted}));
                if accepted {
                    note_youtube_music_verified_alternate(trace, &effective_track, &alternate);
                    result = alternate;
                } else if flexible_enabled && !*cancel.borrow() && deadline.remaining() > Duration::from_secs(2) {
                    // Re-enter ordinary discovery with the original identity and
                    // user policy; the failed video is no longer a pinned link.
                    trace.event("youtube_music_policy_alternative_start", "youtube", json!({}));
                    let alternate = Box::pin(resolve_inner_prepared(store, acquisition, &request, None,
                        cancel.clone(), settings.clone(), &effective_trace, failed, deadline, attempt_limit)).await;
                    let accepted = alternate.as_ref().is_ok_and(|source| youtube_music_verified_policy_alternative(source, &settings));
                    trace.event("youtube_music_policy_alternative_end", "youtube", json!({"accepted":accepted}));
                    if accepted {
                        note_youtube_music_verified_alternate(trace, &effective_track, &alternate);
                        result = alternate;
                    }
                }
            }
            let refresh_failure_kind = result
                .as_ref()
                .err()
                .map(|error| ResolutionFailure::new(error.clone()).kind);
            let refresh_after_empty_search = refresh_failure_kind
                == Some(ResolutionFailureKind::NoResults)
                && supports_catalog_playback_refresh(&effective_track);
            // Failure reporting may prefer a transport failure from one source
            // over a later identity rejection. Keep that reporting priority,
            // but do not lose the evidence that fresh catalog metadata could
            // rescue another source. A successful resolution needs no refresh.
            let refresh_after_identity_rejection = result.is_err()
                && (refresh_failure_kind == Some(ResolutionFailureKind::IdentityRejected)
                    || trace.identity_rejected_sources.lock().is_ok_and(|sources| !sources.is_empty()));
            let mut lastfm_has_normal_hints = effective_track.provenance["playbackLastfmCandidates"].is_object()
                || effective_track.provenance["playbackLastfmMusicBrainzProof"].is_object();
            if (refresh_after_identity_rejection || refresh_after_empty_search)
                && !missing_duration_prepass
                && late_catalog_refresh_allowed(early_catalog_refresh, &effective_track)
                && automatic_source && !*cancel.borrow() && !deadline.remaining().is_zero()
            {
                let fresh = tokio::select! {
                    biased;
                    _ = wait_for_cancellation(cancel.clone()) => return Err("Cancelled".into()),
                    fresh = async {
                        if let Some(fresh) = trace.take_fresh_exact_catalog_track(&effective_track) {
                            trace.event(
                                "catalog_request_refresh_reused_exact_lookup",
                                &effective_track.provider,
                                json!({"reused":true}),
                            );
                            Some(fresh)
                        } else {
                            let (progress, partial) = watch::channel(None);
                            let result = tokio::time::timeout_at(
                                deadline.cap(Duration::from_secs(4)),
                                acquisition.refresh_playback_catalog_track(&effective_track, Some(&progress)),
                            )
                            .await
                            .ok()
                            .and_then(Result::ok)
                            .flatten();
                            result.or_else(|| partial.borrow().clone())
                        }
                    } => fresh,
                };
                if effective_track.provider == "lastfm" {
                    lastfm_has_normal_hints |= fresh.as_ref().is_some_and(|fresh| {
                        fresh.provenance["playbackLastfmCandidates"].is_object()
                            || fresh.provenance["playbackLastfmMusicBrainzProof"].is_object()
                    });
                }
                if let Some(refreshed) = fresh.as_ref().and_then(|fresh| refreshed_request_track(&effective_track, fresh, Some(store))) {
                    if refreshed.title != effective_track.title || refreshed.artist != effective_track.artist
                        || refreshed.duration_seconds != effective_track.duration_seconds || refreshed.version != effective_track.version
                        || refreshed.provenance["playbackCatalogAnnotations"] != effective_track.provenance["playbackCatalogAnnotations"]
                        || refreshed.provenance["playbackLastfmMusicBrainzProof"] != effective_track.provenance["playbackLastfmMusicBrainzProof"]
                    {
                        trace.event("catalog_request_refresh", &effective_track.provider, json!({"accepted":true}));
                        let refresh_failed = match (
                            trace.attempted_sources.lock(),
                            trace.identity_rejected_sources.lock(),
                            trace.other_failed_sources.lock(),
                        ) {
                            (Ok(attempted), Ok(identity_rejected), Ok(other_failed)) => {
                                let mut refresh_failed = failed.to_vec();
                                refresh_failed.extend(refreshed_candidate_exclusions(
                                    &attempted,
                                    &identity_rejected,
                                    &other_failed,
                                ));
                                Some(refresh_failed)
                            }
                            _ => None,
                        };
                        if let Some(refresh_failed) = refresh_failed {
                            // A late Last.fm proof was unavailable during the first
                            // crosswalk pass. Bind its independently verified ISRC
                            // before retrying source discovery.
                            let proof = &refreshed.provenance["playbackLastfmMusicBrainzProof"];
                            if crate::artists::lastfm_artist_proof_matches(store, &refreshed, proof)
                                && proof["isrcAuthority"] == "musicbrainz-exact-recording"
                                && refreshed.provenance["manualFields"]["isrc"] != true
                                && deadline.remaining() > Duration::from_secs(10)
                            {
                                if let Some(isrc) = crate::isrc_crosswalk::request_isrc(&refreshed)
                                    .filter(|isrc| proof["isrc"].as_str() == Some(isrc.as_str()))
                                {
                                    let until = deadline.cap(crate::isrc_crosswalk::FOREGROUND_BUDGET);
                                    let lookup = tokio::select! {
                                        biased;
                                        _ = wait_for_cancellation(cancel.clone()) => return Err("Cancelled".into()),
                                        result = crate::isrc_crosswalk::lookup(store, &isrc, until) => result,
                                    };
                                    let recording = lookup.ok().and_then(crate::isrc_crosswalk::Lookup::recording)
                                        .filter(|recording| recording.consistent_with(&refreshed));
                                    if recording.is_some() {
                                        effective_trace = effective_trace.with_isrc_crosswalk(recording);
                                    }
                                }
                            }
                            result = resolve_inner_prepared(store, acquisition, &refreshed, selected.clone(), cancel.clone(),
                                settings.clone(), &effective_trace, &refresh_failed, deadline, attempt_limit).await;
                        }
                    }
                }
            }
            // The normal Last.fm refresh above keeps its full budget and
            // authoritative hints take priority. This optional final pass
            // only changes retrieval against the unchanged request.
            if result.is_err() && automatic_source && !bypass_local && !*cancel.borrow()
                && effective_track.provider == "lastfm"
                && !lastfm_has_normal_hints
                && settings.streaming_fallback_enabled
                && (refresh_after_identity_rejection || refresh_after_empty_search)
                && trace.can_spend_extraction_for("youtube")
            {
                let leads = trace.lastfm_catalog_leads.lock().map(|leads| leads.clone()).unwrap_or_default();
                let outcome = if leads.is_empty() {
                    "no_lead"
                } else if let Some(until) = lastfm_catalog_lead_deadline(deadline) {
                    let query = tokio::select! {
                        biased;
                        _ = wait_for_cancellation(cancel.clone()) => return Err("Cancelled".into()),
                        query = tokio::time::timeout_at(
                            until,
                            acquisition.playback_lastfm_catalog_retrieval_query(&effective_track, &leads),
                        ) => query,
                    };
                    match query {
                        Ok(Ok(query)) => {
                            let mut lead_trace = effective_trace.clone();
                            lead_trace.lastfm_catalog_query = Some(query);
                            let mut exclusions = failed.to_vec();
                            if let Ok(attempted) = trace.attempted_sources.lock() {
                                exclusions.extend(attempted.iter().cloned());
                            }
                            let mut exact_settings = settings.clone();
                            exact_settings.matching_level = crate::recording_match::MatchLevel::Exact;
                            let alternate = Box::pin(resolve_inner_prepared(
                                store, acquisition, &effective_track, None, cancel.clone(),
                                exact_settings, &lead_trace, &exclusions, deadline, attempt_limit,
                            )).await;
                            if alternate.is_ok() {
                                result = alternate;
                                "used"
                            } else {
                                "retry_failed"
                            }
                        }
                        Ok(Err(status)) => status,
                        Err(_) => "timeout",
                    }
                } else {
                    "insufficient_time"
                };
                trace.event("lastfm_catalog_lead", "youtube", json!({"lastfmCatalogLeadOutcome":outcome}));
            }
            if result.is_err() && !*cancel.borrow()
                && effective_track.provider == "spotify" && effective_track.local_path.is_none()
                && crate::isrc_crosswalk::request_isrc(&effective_track).is_none()
            {
                let remaining_ms = deadline.remaining().as_millis();
                let fingerprint_available = acquisition.acoustid_lookup_key().is_some();
                let outcome = if !automatic_source || bypass_local
                    || source_resolution_is_pinned(&effective_track, selected.is_some(), &settings, true)
                {
                    "explicit_source"
                } else if !settings.streaming_fallback_enabled {
                    "fallback_disabled"
                } else if !refresh_after_identity_rejection
                    && refresh_failure_kind != Some(ResolutionFailureKind::NoResults)
                {
                    "ineligible_failure"
                } else if !deezer_nomination_eligible {
                    "ineligible_failure"
                } else if !fingerprint_available {
                    "fingerprint_unavailable"
                } else if let Some(mut task) = deezer_task {
                    if !task.0.is_finished() {
                        "nomination_not_ready"
                    } else {
                        match (&mut task.0).await {
                            Ok(Ok(_)) if deadline.remaining() < DEEZER_RECOVERY_MIN_REMAINING => "insufficient_time",
                            Ok(Ok(_)) if trace.extraction_attempts_used() >= trace.extraction_ceiling => "extraction_budget",
                            Ok(Ok((release, recording_id))) => {
                                let candidate = release.candidate(&effective_track);
                                let already_tried = trace.attempted_sources.lock()
                                    .map_or(true, |attempted| candidate_failed(&candidate, &attempted));
                                if already_tried || candidate_failed(&candidate, failed) {
                                    "candidate_excluded"
                                } else {
                                    let mut recovery_trace = effective_trace.clone()
                                        .with_extraction_ceiling(trace.extraction_attempts_used() + 1);
                                    recovery_trace.release_recovery_nomination = true;
                                    recovery_trace.release_recovery_recording_id = Some(recording_id.clone());
                                    recovery_trace.resolved_rejections = Default::default();
                                    let mut exact_settings = settings.clone();
                                    exact_settings.matching_level = crate::recording_match::MatchLevel::Exact;
                                    let context = crate::artist_credit_aliases::cached_verified_playback_artist_aliases_with_fresh_exact_track(
                                        store, &effective_track, None,
                                    );
                                    let attempt = try_verified_candidate(
                                        store, acquisition, &effective_track, &context, candidate,
                                        &exact_settings, cancel.clone(), None, &recovery_trace, deadline, 1, Some(&release),
                                    ).await;
                                    if *cancel.borrow() { return Err("Cancelled".into()); }
                                    if attempt.as_ref().is_ok_and(|source| deezer_recovery_fingerprint_confirmed(source, &recording_id)) {
                                        result = attempt;
                                        "verified"
                                    } else {
                                        "unverified"
                                    }
                                }
                            }
                            Ok(Err("recording_unconfirmed")) => "occurrence_unconfirmed",
                            Ok(Err("occurrence_conflict")) => "occurrence_conflict",
                            Ok(Err("fingerprint_unavailable")) => "fingerprint_unavailable",
                            Ok(Err("no_nomination")) => "no_nomination",
                            Ok(Err("nomination_lookup_timeout")) => "nomination_lookup_timeout",
                            Ok(Err("cancelled")) => "task_cancelled",
                            Ok(Err(_)) => "release_lookup_failed",
                            Err(_) => "task_failed",
                        }
                    }
                } else {
                    "no_nomination"
                };
                trace.event(
                    "deezer_release_recovery",
                    "deezer",
                    json!({"deezerRecoveryOutcome":outcome,"remainingMs":remaining_ms,
                           "fingerprintAvailable":fingerprint_available,
                           "attemptsUsed":trace.extraction_attempts_used()}),
                );
            }
            if result.is_err() && !*cancel.borrow()
                && settings.streaming_fallback_sources.iter().any(|provider| provider == "bandcamp")
                && settings.bandcamp_fallback_enabled
                && settings.streaming_fallback_enabled
                && !trace.native_operation_id.as_deref().is_some_and(|id| id.starts_with("preparation:"))
            {
                crate::bandcamp_fallback::schedule_verification(acquisition, &effective_track, &settings);
            }
            if result.is_err() && background_allowed {
                crate::compilation_excerpt::schedule(
                    std::sync::Arc::new(acquisition.clone()), effective_track, settings,
                );
            }
            result
        })
    })
    .await;
    match result {
        Ok(mut source) if user_chosen => {
            mark_user_chosen(&mut source);
            Ok(source)
        }
        Err(error) if user_chosen && is_definitive_source_failure(&error) => {
            // The chosen upload is gone; forget the override so the next
            // play searches normally again.
            let _ = store.clear_user_chosen_playback_source(&track.id);
            Err(error)
        }
        result => result,
    }
}

fn refreshed_candidate_exclusions(
    attempted: &[FailedPlaybackCandidate],
    identity_rejected: &[FailedPlaybackCandidate],
    other_failed: &[FailedPlaybackCandidate],
) -> Vec<FailedPlaybackCandidate> {
    attempted
        .iter()
        .filter(|attempted| {
            !identity_rejected.iter().any(|rejected| {
                rejected.provider == attempted.provider && rejected.id == attempted.id
            }) || other_failed
                .iter()
                .any(|failed| failed.provider == attempted.provider && failed.id == attempted.id)
        })
        .cloned()
        .collect()
}

fn lastfm_catalog_lead_deadline(deadline: PlaybackDeadline) -> Option<tokio::time::Instant> {
    (deadline.remaining() > Duration::from_secs(7)).then(|| {
        deadline
            .cap(Duration::from_secs(4))
            .min(deadline.instant() - Duration::from_secs(4))
    })
}

const DEEZER_RECOVERY_DECODE_RESERVE: Duration = Duration::from_millis(1500);
const DEEZER_RECOVERY_EXTRACTION_BUDGET: Duration = Duration::from_secs(3);
const DEEZER_RECOVERY_MIN_REMAINING: Duration = Duration::from_millis(7500);

fn deezer_recovery_extraction_deadline(deadline: PlaybackDeadline) -> Option<PlaybackDeadline> {
    (deadline.remaining() >= DEEZER_RECOVERY_MIN_REMAINING).then(|| {
        PlaybackDeadline::at(deadline.cap(DEEZER_RECOVERY_EXTRACTION_BUDGET).min(
            deadline.instant()
                - DEEZER_RECOVERY_DECODE_RESERVE
                - crate::acoustid_verification::TOTAL_BUDGET,
        ))
    })
}

fn deezer_nomination_request(track: &Track, settings: &Settings) -> bool {
    track.provider == "spotify"
        && track.local_path.is_none()
        && track.asset_id.is_none()
        && track.playback_range.is_none()
        && settings.streaming_fallback_enabled
        && settings
            .streaming_fallback_sources
            .iter()
            .any(|source| source == "youtube")
        && !source_resolution_is_pinned(track, false, settings, true)
        && crate::isrc_crosswalk::request_isrc(track).is_none()
        && track
            .album
            .as_deref()
            .is_some_and(|album| !album.trim().is_empty())
        && track
            .duration_seconds
            .is_some_and(|seconds| seconds.is_finite() && seconds > 30.0)
}

struct DeezerReleaseNominationTask(
    tokio::task::JoinHandle<Result<(ExactYoutubeRelease, String), &'static str>>,
);

impl Drop for DeezerReleaseNominationTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn start_deezer_release_nomination(
    acquisition: AcquisitionManager,
    track: Track,
    cancel: watch::Receiver<bool>,
    trace: SourceTrace,
    deadline: PlaybackDeadline,
) -> DeezerReleaseNominationTask {
    DeezerReleaseNominationTask(tokio::spawn(async move {
        // Give warm or healthy requests a head start. This child owns only
        // metadata requests and is never awaited while normal playback runs.
        let operation = async {
            tokio::time::sleep(Duration::from_millis(600)).await;
            if acquisition.acoustid_lookup_key().is_none() {
                return Err("fingerprint_unavailable");
            }
            // The exact Spotify occurrence must predate the Deezer lead.
            // An AcoustID metadata match alone cannot identify the requested release.
            let reject_occurrence = |check: &'static str| {
                trace.event(
                    "deezer_occurrence_check",
                    "deezer",
                    json!({"deezerOccurrenceCheck": check}),
                );
                "recording_unconfirmed"
            };
            let store = acquisition.alias_store();
            let occurrence =
                crate::artist_credit_aliases::check_cached_spotify_recording_occurrence(
                    &store, &track,
                )
                .map_err(reject_occurrence)?;
            let album = track
                .album
                .as_deref()
                .ok_or_else(|| reject_occurrence("request_album_missing"))?;
            let release = store
                .get_provider_cache(
                    "artists.release-tracks.musicbrainz",
                    &occurrence.musicbrainz_release_id,
                )
                .ok()
                .flatten()
                .ok_or_else(|| reject_occurrence("musicbrainz_release_missing"))?;
            let rows =
                musicbrainz_release_rows(&release, &occurrence.musicbrainz_release_id, album)
                    .ok_or_else(|| reject_occurrence("musicbrainz_release_shape_conflict"))?;
            let (index, row) =
                unique_musicbrainz_occurrence(rows, &occurrence.musicbrainz_recording_id)
                    .ok_or_else(|| reject_occurrence("musicbrainz_recording_not_unique"))?;
            if row["id"].as_str() != Some(occurrence.musicbrainz_track_id.as_str())
                || occurrence.medium_position != 1
                || occurrence.medium_track_position as usize != index + 1
                || occurrence
                    .spotify_duration_ms
                    .zip(track.duration_seconds)
                    .is_none_or(|(expected, duration)| {
                        (expected as f64 / 1000.0 - duration).abs() > 2.0
                    })
            {
                return Err(reject_occurrence("musicbrainz_occurrence_conflict"));
            }
            let until = deadline.cap(crate::isrc_crosswalk::FOREGROUND_BUDGET);
            let recording = tokio::time::timeout_at(
                until,
                crate::discovery::find_deezer_release_recording(&track, until),
            )
            .await
            .map_err(|_| "nomination_lookup_timeout")?
            .ok_or("no_nomination")?;
            if recording.track_position != Some(occurrence.medium_track_position) {
                return Err("occurrence_conflict");
            }
            let started = Instant::now();
            let lookup_deadline = PlaybackDeadline::at(deadline.cap(Duration::from_millis(2500)));
            let release = tokio::time::timeout_at(
                lookup_deadline.instant(),
                ExactYoutubeRelease::find(
                    store,
                    &track,
                    &recording,
                    true,
                    cancel.clone(),
                    lookup_deadline,
                ),
            )
            .await
            .unwrap_or(Err("timeout"));
            trace.event("isrc_release_lookup", "youtube", json!({
                "releaseLookupOutcome":release.as_ref().map_or_else(|reason| *reason, |_| "found"),
                "releaseLookupOrigin":"deezerNomination",
                "durationMs":started.elapsed().as_millis(),
            }));
            release.map(|release| (release, occurrence.musicbrainz_recording_id))
        };
        tokio::select! {
            biased;
            _ = wait_for_cancellation(cancel.clone()) => Err("cancelled"),
            result = operation => result,
        }
    }))
}

fn deezer_recovery_fingerprint_confirmed(source: &ResolvedSource, recording_id: &str) -> bool {
    crate::subsonic::verified_alternate(source)
        && source
            .candidate
            .as_ref()
            .and_then(|candidate| candidate.source_metadata.as_ref())
            .is_some_and(|metadata| {
                metadata["matching"]["assessment"]["proofStrength"] == "audioFingerprint"
                    && metadata["audioFingerprint"]["recordingId"]
                        .as_str()
                        .is_some_and(|observed| observed.eq_ignore_ascii_case(recording_id))
            })
}

fn should_refresh_incomplete_catalog(
    track: &Track,
    selected: bool,
    settings: &Settings,
    store: Option<&Store>,
) -> bool {
    matches!(
        track.provider.as_str(),
        "beatport" | "traxsource" | "lastfm"
    ) && supports_catalog_playback_refresh(track)
        && (track.duration_seconds.is_none()
            || (track.provider == "lastfm"
                && crate::isrc_crosswalk::request_isrc(track).is_none()
                && !store.is_some_and(|store| {
                    crate::artists::lastfm_artist_proof_matches(
                        store,
                        track,
                        &track.provenance["playbackLastfmMusicBrainzProof"],
                    )
                })))
        && track.provenance["manualFields"]["durationSeconds"] != true
        && track.local_path.is_none()
        && track.asset_id.is_none()
        && track.playback_range.is_none()
        && !source_resolution_is_pinned(track, selected, settings, true)
}

fn late_catalog_refresh_allowed(early_attempted: bool, track: &Track) -> bool {
    !early_attempted
        || (track.provider == "lastfm" && crate::isrc_crosswalk::request_isrc(track).is_none())
}

async fn refresh_incomplete_catalog<F, Fut>(
    track: Track,
    cancel: watch::Receiver<bool>,
    deadline: PlaybackDeadline,
    store: Option<&Store>,
    fetch: F,
) -> Result<Track, String>
where
    F: FnOnce(Track, watch::Sender<Option<Track>>) -> Fut,
    Fut: std::future::Future<Output = Result<Option<Track>, String>>,
{
    if *cancel.borrow() {
        return Err("Cancelled".into());
    }
    // Leave most of the shared startup deadline for source search and decoding.
    let provider_budget = if track.provider == "lastfm" {
        Duration::from_millis(1500)
    } else {
        Duration::from_secs(4)
    };
    let opportunity = (deadline.remaining() / 2).min(provider_budget);
    if opportunity < Duration::from_millis(250) {
        return Ok(track);
    }
    let (progress, partial) = watch::channel(None);
    let result = tokio::select! {
        biased;
        _ = wait_for_cancellation(cancel.clone()) => return Err("Cancelled".into()),
        result = tokio::time::timeout(opportunity, fetch(track.clone(), progress)) => result,
    };
    if *cancel.borrow() {
        return Err("Cancelled".into());
    }
    Ok(result
        .ok()
        .and_then(Result::ok)
        .flatten()
        .or_else(|| partial.borrow().clone())
        .filter(|fresh| {
            fresh
                .duration_seconds
                .or_else(|| {
                    let proof = &fresh.provenance["playbackLastfmMusicBrainzProof"];
                    store.filter(|store| {
                        crate::artists::lastfm_artist_proof_matches(store, &track, proof)
                    })?;
                    proof["durationSeconds"].as_f64()
                })
                .is_some_and(|d| d.is_finite() && (1.0..=86_400.0).contains(&d))
                || (fresh.provider == "lastfm"
                    && fresh.provenance["playbackLastfmCandidates"].is_object())
        })
        .and_then(|fresh| refreshed_request_track(&track, &fresh, store))
        .unwrap_or(track))
}

fn supports_catalog_playback_refresh(track: &Track) -> bool {
    if track.provider_id.is_empty() {
        return false;
    }
    match track.provider.as_str() {
        "spotify" => true,
        "lastfm" => crate::artists::lastfm_top_track_metadata_available(track),
        "beatport" | "traxsource" => track.provider_id.bytes().all(|byte| byte.is_ascii_digit()),
        _ => false,
    }
}

/// Exact provider identity permits correcting stale catalog fields only within
/// this request. Recording/version conflicts veto the refresh; manual edits and
/// all library identifiers stay on the original row.
fn refreshed_request_track(
    original: &Track,
    fresh: &Track,
    store: Option<&Store>,
) -> Option<Track> {
    if original.provider != fresh.provider
        || original.provider_id != fresh.provider_id
        || original.provider_id.is_empty()
    {
        return None;
    }
    let fresh = &crate::matching::chart_playback_identity(fresh);
    let old = crate::recording_identity::RecordingIdentity::from_track(original);
    let new = crate::recording_identity::RecordingIdentity::from_track(fresh);
    if old.identifier_conflict
        || new.identifier_conflict
        || old
            .isrc
            .as_ref()
            .zip(new.isrc.as_ref())
            .is_some_and(|(a, b)| a != b)
        || old
            .recording_id
            .as_ref()
            .zip(new.recording_id.as_ref())
            .is_some_and(|(a, b)| a != b)
    {
        return None;
    }
    let versions = |track: &Track| {
        let parsed = crate::recording_identity::parse_recording_text(&track.title);
        track
            .version
            .as_deref()
            .into_iter()
            .chain(parsed.semantic_versions())
            .map(|version| crate::matching::normalize_version_for_title(&track.title, version))
            .map(|version| crate::recording_identity::canonical_version_key(&version))
            .filter(|version| !version.is_empty())
            .collect::<std::collections::BTreeSet<_>>()
    };
    // A declared mix must not hide conflicting version evidence in the title.
    if versions(original) != versions(fresh) {
        return None;
    }
    let manual = &original.provenance["manualFields"];
    let mut result = original.clone();
    if manual["title"] != true {
        result.title = fresh.title.clone();
    }
    if manual["artist"] != true {
        result.artist = fresh.artist.clone();
    }
    if manual["durationSeconds"] != true {
        result.duration_seconds = fresh.duration_seconds;
    }
    if manual["album"] != true {
        result.album = fresh.album.clone();
    }
    if manual["version"] != true {
        result.version = fresh.version.clone();
    }
    if crate::recording_match::native_catalog_annotation_source(fresh) {
        // Retain the exact catalog observation for title suffixes and
        // release-linked label uploads. This clone never updates saved tags.
        let observation = Track {
            provider: fresh.provider.clone(),
            provider_id: fresh.provider_id.clone(),
            source_url: fresh.source_url.clone(),
            genre: fresh.genre.clone(),
            release_date: fresh.release_date.clone(),
            title: fresh.title.clone(),
            artist: fresh.artist.clone(),
            label: fresh.label.clone(),
            version: fresh.version.clone(),
            duration_seconds: fresh.duration_seconds,
            provenance: json!({
                "catalog":fresh.provenance["catalog"],
                "catalogProvider":fresh.provenance["catalogProvider"],
                "releaseId":fresh.provenance["releaseId"],
                "raw":{"id":fresh.provider_id}
            }),
            ..Track::default()
        };
        if !result.provenance.is_object() {
            result.provenance = json!({});
        }
        result.provenance["playbackCatalogAnnotations"] = serde_json::to_value(observation).ok()?;
    }
    // Only an independently corroborated recording can supply release or
    // recording identity. Last.fm's own associations remain discovery hints.
    if original.provider == "lastfm" {
        let proof = &fresh.provenance["playbackLastfmMusicBrainzProof"];
        if store.is_some_and(|store| {
            crate::artists::lastfm_artist_proof_matches(store, original, proof)
        }) {
            if let Some(recording) = proof["recordingMbid"].as_str().filter(|id| {
                uuid::Uuid::parse_str(id).is_ok()
                    && old.recording_id.as_deref().is_none_or(|known| known == *id)
            }) {
                result.provenance["recordingId"] = json!(recording);
                result.provenance["playbackLastfmMusicBrainzProof"] = proof.clone();
                if manual["isrc"] != true && proof["isrcAuthority"] == "musicbrainz-exact-recording"
                {
                    if let Some(code) = proof["isrc"]
                        .as_str()
                        .and_then(crate::recording_identity::normalize_isrc)
                    {
                        let existing_codes = original.provenance["catalog"]["isrcs"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .filter_map(crate::recording_identity::normalize_isrc)
                            .chain(old.isrc.clone())
                            .collect::<std::collections::BTreeSet<_>>();
                        if original.isrc.as_deref().is_none_or(|value| {
                            crate::recording_identity::normalize_isrc(value).as_deref()
                                == Some(code.as_str())
                        }) && (existing_codes.is_empty()
                            || (existing_codes.len() == 1 && existing_codes.contains(&code)))
                        {
                            result.isrc = Some(code);
                        }
                    }
                }
                if result.album.is_none() && manual["album"] != true {
                    result.album = proof["album"]
                        .as_str()
                        .filter(|album| !album.is_empty())
                        .map(str::to_owned);
                }
                if result.duration_seconds.is_none() && manual["durationSeconds"] != true {
                    result.duration_seconds = proof["durationSeconds"]
                        .as_f64()
                        .filter(|duration| (1.0..=86_400.0).contains(duration));
                }
                if result.provenance["artistCredits"].is_null() && manual["artist"] != true {
                    if let Some(credits) = proof["artistCredit"].as_array() {
                        let parsed: Vec<Value> = credits.iter().take(16).filter_map(|credit| {
                            let name = credit["name"].as_str().or_else(|| credit["artist"]["name"].as_str())?;
                            let id = credit["artist"]["id"].as_str()?;
                            uuid::Uuid::parse_str(id).ok()?;
                            Some(json!({"name":name,"artist":{"provider":"musicbrainz","id":id},"role":"artist credit"}))
                        }).collect();
                        if parsed.len() == credits.len() {
                            result.provenance["artistCredits"] = json!(parsed);
                        }
                    }
                }
            }
        }
        if let Some(candidates) = fresh.provenance.get("playbackLastfmCandidates") {
            if !result.provenance.is_object() {
                result.provenance = json!({});
            }
            result.provenance["playbackLastfmCandidates"] = candidates.clone();
        }
    }
    // Keep the original recording context, identifiers, locks and permissions.
    // Fresh catalog evidence is not a license to relax source matching.
    Some(result)
}

fn validated_catalog_duration_track(
    original: &Track,
    prepared: crate::remote_playlists::PreparedCatalogDuration,
    policy: crate::discogs_duration_orchestration::CatalogDurationPolicy,
) -> Option<Track> {
    let fingerprint = format!(
        "{:x}",
        Sha256::digest(prepared.original_fingerprint.to_string().as_bytes())
    );
    if crate::remote_playlists::alias_hydration_key(original)
        .ok()
        .as_deref()
        != Some(fingerprint.as_str())
        || original.duration_seconds.is_some()
        || !prepared
            .track
            .duration_seconds
            .is_some_and(|duration| duration.is_finite() && (1.0..=86_400.0).contains(&duration))
        || original
            .isrc
            .as_ref()
            .is_some_and(|known| prepared.track.isrc.as_ref() != Some(known))
    {
        return None;
    }
    if prepared.track.provenance["playbackCatalogDurationProof"]["provider"]
        == "discogsAppleCompleteAlbum"
    {
        let proof = &prepared.track.provenance["playbackCatalogDurationProof"];
        let request_fingerprint =
            crate::discogs_duration_orchestration::full_request_fingerprint(original)?;
        let policy_fingerprint = policy.fingerprint(&request_fingerprint)?;
        let flexible_release_allowed = policy.matching_level
            == crate::recording_match::MatchLevel::Flexible
            && policy.flexible_options.allow_other_releases;
        let verified_barcode_title = |value: &Value| {
            value.as_str().is_some_and(|value| {
                !value.trim().is_empty()
                    && value.len() <= 512
                    && !value.chars().any(char::is_control)
            })
        };
        if proof["requestFingerprint"].as_str() != Some(request_fingerprint.as_str())
            || proof["policyFingerprint"].as_str() != Some(policy_fingerprint.as_str())
            || proof["matchingLevel"] != serde_json::to_value(policy.matching_level).ok()?
            || proof["flexibleOptions"] != serde_json::to_value(policy.flexible_options).ok()?
            || (proof["releaseDateClaim"] == "sameYearOtherReleaseDate"
                && !flexible_release_allowed)
            || !matches!(
                proof["releaseDateClaim"].as_str(),
                Some("dateMatched" | "sameYearOtherReleaseDate" | "barcodeMatched")
            )
        {
            return None;
        }
        if proof["releaseDateClaim"] == "barcodeMatched" {
            let evidence = &proof["evidence"];
            if proof["discoveryMethod"] != "physicalReleaseBarcode"
                || evidence["method"] != "discogs-apple-physical-release-barcode-v1"
                || evidence["discogsReleaseId"] != original.provenance["releaseId"]
                || evidence["discogsTrackPosition"] != original.provenance["trackPosition"]
                || evidence["durationMillis"]
                    .as_u64()
                    .map(|ms| ms as f64 / 1000.)
                    != prepared.track.duration_seconds
                || !verified_barcode_title(&evidence["appleTitle"])
                || !verified_barcode_title(&evidence["appleArtist"])
            {
                return None;
            }
        }
    }
    // Only the private catalog lookup can supply this overlay. Neither source
    // search metadata nor a saved provenance sidecar authorizes enrichment.
    let mut expected = original.clone();
    expected.duration_seconds = prepared.track.duration_seconds;
    expected.isrc = prepared.track.isrc.clone();
    expected.provenance["playbackCatalogDurationProof"] =
        prepared.track.provenance["playbackCatalogDurationProof"].clone();
    (expected == prepared.track).then_some(prepared.track)
}

/// A request-scoped source audition. The queued/library identity remains intact;
/// only lookup-local asset hints and source bounds follow the reviewed candidate.
pub(crate) fn selected_preview_track(track: &Track, candidate: &Candidate) -> Track {
    let mut request = track.clone();
    request.local_path = None;
    request.asset_id = None;
    request.source_url = candidate.url.clone();
    if let Some(range) = request.playback_range.as_mut() {
        range.source_url = candidate.url.clone();
    }
    request
}

async fn resolve_after_local_preflight<T, F, Fut>(
    store: &Store,
    incoming: &Track,
    explicit_source: bool,
    resolve: F,
) -> Result<T, String>
where
    F: FnOnce(Track) -> Fut,
    Fut: std::future::Future<Output = Result<T, String>> + Send,
{
    let prepared_track = run_store_on_blocking_worker(|| {
        let mut chapter_checked = incoming.clone();
        chapter_checked.hydrate_chapter_range()?;
        let mut prepared = reconcile_stale_local_asset(store, &chapter_checked, explicit_source)?;
        if prepared.duration_seconds.is_none()
            && prepared.provenance["manualFields"]["durationSeconds"] != true
        {
            if let Some(saved) = store.get_track(&prepared.id)? {
                if saved.provenance["durationSource"] == "asset" {
                    prepared.duration_seconds = saved.duration_seconds;
                    if !prepared.provenance.is_object() {
                        prepared.provenance = json!({});
                    }
                    prepared.provenance["durationSource"] = json!("asset");
                }
            }
        }
        if !explicit_source
            && prepared.local_path.is_none()
            && exact_youtube_music_selection(&prepared)
        {
            if let Ok(matches) =
                store.match_artist_playback_sources(&[], std::slice::from_ref(&prepared))
            {
                if let Some(asset) = matches.into_iter().next().flatten() {
                    prepared.local_path = Some(asset.path);
                    prepared.asset_id = Some(asset.id);
                    prepared.local_availability = "available".into();
                    return reconcile_stale_local_asset(store, &prepared, false);
                }
            }
        }
        Ok(prepared)
    })?;
    let source_url = prepared_track
        .playback_range
        .as_ref()
        .map(|range| range.source_url.as_str())
        .filter(|url| !url.trim().is_empty())
        .unwrap_or(&prepared_track.source_url);
    let local_only = source_url.starts_with("local:")
        || source_url.starts_with("file:")
        || (prepared_track.provider == "local"
            && (source_url.is_empty() || Path::new(source_url).is_absolute()));
    // Hydration removes unusable paths. A local-only identity must not turn
    // into a remote catalog lookup merely because its file disappeared or
    // changed; catalog tracks with a remote source keep their existing fallback.
    if local_only && prepared_track.local_path.is_none() {
        return Err(
            "Local file is missing or has changed. Reconnect its folder or choose another file."
                .into(),
        );
    }
    resolve(prepared_track).await
}

pub(crate) fn reconcile_stale_local_asset(
    store: &Store,
    incoming: &Track,
    explicit_source: bool,
) -> Result<Track, String> {
    let Some(path) = incoming.local_path.as_deref() else {
        if !explicit_source {
            if let Some(saved) = store.get_track(&incoming.id)? {
                if saved.local_availability == "available" && saved.local_path.is_some() {
                    let mut prepared = incoming.clone();
                    prepared.local_path = saved.local_path;
                    prepared.asset_id = saved.asset_id;
                    prepared.local_availability = saved.local_availability;
                    return reconcile_stale_local_asset(store, &prepared, explicit_source);
                }
                if saved.local_availability == "missing" {
                    return Ok(with_missing_download_provenance(incoming, &saved));
                }
            }
        }
        return Ok(incoming.clone());
    };
    let settings = store.settings()?;
    if let Some(asset) = store.get_asset_by_path(path)? {
        let same_recording =
            store.recording_id(&incoming.id).ok().as_deref() == Some(asset.recording_id.as_str());
        let direct_local_choice = matches!(
            incoming.provider.as_str(),
            "local" | "upload" | "slsk" | "slskd"
        ) || incoming.source_url.starts_with("file:")
            || incoming.source_url.starts_with("local:");
        if !same_recording
            && !direct_local_choice
            && !crate::storage::local_asset_matches_request(store, incoming, &asset, &settings)
        {
            return Ok(without_stale_local_asset(incoming));
        }
        if !crate::compilation_excerpt::asset_proof_is_eligible_with_options(
            incoming,
            &asset.track.provenance,
            settings.matching_level,
            settings.flexible_matching,
        ) || !crate::compilation_excerpt::asset_file_hash_matches(&asset)
        {
            return Ok(without_stale_local_asset(incoming));
        }
    }
    if Path::new(path).is_file()
        || incoming.playback_range.is_some() && !incoming.provenance["chapter"].is_object()
    {
        return Ok(incoming.clone());
    }

    let Some(refreshed) = store.get_track(&incoming.id)? else {
        if !explicit_source {
            return Err("Downloaded audio file is missing".into());
        }
        return Ok(without_stale_local_asset(incoming));
    };
    if refreshed
        .local_path
        .as_deref()
        .is_some_and(|refreshed_path| Path::new(refreshed_path).is_file())
    {
        let mut prepared = incoming.clone();
        prepared.local_path = refreshed.local_path;
        prepared.asset_id = refreshed.asset_id;
        prepared.local_availability = refreshed.local_availability;
        return Ok(prepared);
    }

    Ok(with_missing_download_provenance(incoming, &refreshed))
}

fn with_missing_download_provenance(incoming: &Track, saved: &Track) -> Track {
    let mut prepared = without_stale_local_asset(incoming);
    if !prepared.provenance["acquisition"].is_object()
        && saved.provenance["acquisition"].is_object()
    {
        if !prepared.provenance.is_object() {
            prepared.provenance = json!({});
        }
        prepared.provenance["acquisition"] = saved.provenance["acquisition"].clone();
    }
    prepared
}

fn without_stale_local_asset(incoming: &Track) -> Track {
    let mut prepared = incoming.clone();
    prepared.local_path = None;
    prepared.asset_id = None;
    prepared.local_availability = "missing".into();
    if let Some(provenance) = prepared.provenance.as_object_mut() {
        provenance.remove("approximateExcerpt");
    }
    prepared
}

#[cfg(test)]
struct DropSignal(Option<tokio::sync::oneshot::Sender<()>>);

#[cfg(test)]
impl Drop for DropSignal {
    fn drop(&mut self) {
        if let Some(sender) = self.0.take() {
            let _ = sender.send(());
        }
    }
}

struct AbortOnDropAliasTask(tokio::task::JoinHandle<Result<(), String>>);

impl Drop for AbortOnDropAliasTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Default)]
struct AliasResolutionPass {
    retry: bool,
    implicit_failed: std::sync::Mutex<Vec<FailedPlaybackCandidate>>,
    rejected: std::sync::Mutex<Vec<Candidate>>,
    attempts: std::sync::Mutex<std::collections::HashMap<String, usize>>,
    spare_queries: std::sync::Mutex<std::collections::HashMap<String, bool>>,
    empty_search: std::sync::atomic::AtomicBool,
    fresh_alias_lookup_started: std::sync::atomic::AtomicBool,
    alias_lookahead_started: std::sync::atomic::AtomicBool,
    alias_lookahead_task: std::sync::Mutex<Option<AbortOnDropAliasTask>>,
}
fn fresh_alias_budget(remaining: Duration) -> Duration {
    remaining.saturating_sub(Duration::from_secs(3))
}

fn should_start_artist_alias_lookahead(
    track: &Track,
    search_candidate_qualifies: bool,
    pinned: bool,
    enabled: bool,
    catalog_duration_enriched: bool,
    has_cached_lexical_alias: bool,
) -> bool {
    !pinned
        && enabled
        && !catalog_duration_enriched
        && !has_cached_lexical_alias
        && search_candidate_qualifies
        // This parser validates the original Spotify album-entry identity,
        // structured credit IDs, manual fields, version and playback range.
        // It intentionally accepts both saved and unsaved library requests.
        && crate::discogs_release_lexical_aliases::spotify_request(track).is_some()
}

fn start_artist_alias_lookahead(
    alias_pass: &AliasResolutionPass,
    acquisition: &AcquisitionManager,
    track: &Track,
    cancel: watch::Receiver<bool>,
    deadline: PlaybackDeadline,
    trace: &SourceTrace,
) -> bool {
    let remaining = deadline.remaining();
    if remaining <= Duration::from_secs(3) {
        return false;
    }
    let lookup_deadline = PlaybackDeadline::at(deadline.instant() - Duration::from_secs(3));
    let acquisition = acquisition.clone();
    let track = track.clone();
    let trace = trace.clone();
    alias_pass.start_alias_lookahead(async move {
        crate::artist_alias_lookup::lookup(&acquisition, &track, cancel, lookup_deadline, &trace)
            .await
    })
}

fn start_catalog_alias_preparation(
    alias_pass: &AliasResolutionPass,
    acquisition: &AcquisitionManager,
    track: &Track,
    cancel: watch::Receiver<bool>,
    deadline: PlaybackDeadline,
    trace: &SourceTrace,
) -> bool {
    let remaining = deadline.remaining();
    if remaining <= Duration::from_secs(3) || !alias_pass.claim_fresh_alias_attempt() {
        return false;
    }
    let lookup_deadline = PlaybackDeadline::at(
        deadline
            .instant()
            .checked_sub(Duration::from_secs(3))
            .unwrap_or(deadline.instant()),
    );
    let acquisition = acquisition.clone();
    let track = track.clone();
    let trace = trace.clone();
    alias_pass.start_alias_lookahead(async move {
        crate::artist_alias_lookup::lookup(&acquisition, &track, cancel, lookup_deadline, &trace)
            .await
    })
}

impl AliasResolutionPass {
    fn start_alias_lookahead(
        &self,
        work: impl std::future::Future<Output = Result<(), String>> + Send + 'static,
    ) -> bool {
        if self
            .alias_lookahead_started
            .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            return false;
        }
        let task = AbortOnDropAliasTask(tokio::spawn(work));
        match self.alias_lookahead_task.lock() {
            Ok(mut slot) => {
                *slot = Some(task);
                true
            }
            Err(_) => {
                drop(task);
                false
            }
        }
    }

    fn has_alias_lookahead(&self) -> bool {
        self.alias_lookahead_started
            .load(std::sync::atomic::Ordering::Acquire)
    }

    fn claim_fresh_alias_attempt(&self) -> bool {
        !self
            .fresh_alias_lookup_started
            .swap(true, std::sync::atomic::Ordering::AcqRel)
    }

    fn has_fresh_alias_attempt(&self) -> bool {
        self.fresh_alias_lookup_started
            .load(std::sync::atomic::Ordering::Acquire)
    }

    async fn wait_for_alias_lookahead(
        &self,
        cancel: watch::Receiver<bool>,
        deadline: PlaybackDeadline,
    ) -> Option<Result<(), String>> {
        self.wait_for_alias_lookahead_for(
            cancel,
            deadline,
            fresh_alias_budget(deadline.remaining()),
            false,
        )
        .await
    }

    async fn wait_for_alias_headstart(
        &self,
        cancel: watch::Receiver<bool>,
        deadline: PlaybackDeadline,
    ) -> Option<Result<(), String>> {
        self.wait_for_alias_lookahead_for(cancel, deadline, Duration::from_secs(2), true)
            .await
    }

    fn alias_lookahead_is_finished(&self) -> bool {
        self.alias_lookahead_task
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().map(|task| task.0.is_finished()))
            .unwrap_or(false)
    }

    async fn consume_finished_alias_lookahead(
        &self,
        cancel: watch::Receiver<bool>,
        deadline: PlaybackDeadline,
    ) -> Option<Result<(), String>> {
        if !self.alias_lookahead_is_finished() {
            return None;
        }
        self.wait_for_alias_lookahead(cancel, deadline).await
    }

    async fn wait_for_alias_lookahead_for(
        &self,
        cancel: watch::Receiver<bool>,
        deadline: PlaybackDeadline,
        wait_budget: Duration,
        preserve_pending: bool,
    ) -> Option<Result<(), String>> {
        let mut task = self.alias_lookahead_task.lock().ok()?.take()?;
        let cutoff = tokio::time::Instant::now() + wait_budget;
        let alias_cutoff = deadline
            .instant()
            .checked_sub(Duration::from_secs(3))
            .unwrap_or(deadline.instant());
        let cutoff = cutoff.min(alias_cutoff);
        let waited = tokio::select! {
            biased;
            _ = wait_for_cancellation(cancel) => {
                Some(Err("Cancelled".to_owned()))
            }
            result = tokio::time::timeout_at(cutoff, &mut task.0) => match result {
                Ok(Ok(result)) => Some(result),
                Ok(Err(_)) => Some(Err("Alias lookahead task failed".to_owned())),
                Err(_) => None,
            }
        };
        if waited.is_none() && preserve_pending {
            // A head-start timeout is not a lookup cancellation. Restore the
            // abort-on-drop owner so extraction can proceed while the same
            // bounded flight continues in the background.
            if let Ok(mut slot) = self.alias_lookahead_task.lock() {
                if slot.is_none() {
                    *slot = Some(task);
                }
            }
            return Some(Err("Alias lookup still pending".to_owned()));
        }
        waited.or_else(|| Some(Err("Alias lookup deadline exceeded".to_owned())))
    }

    fn claim_fresh_alias_lookup(&self, track: &Track, fresh: &Candidate, budget: Duration) -> bool {
        !budget.is_zero()
            && plausible_artist_alias_block(track, fresh)
            && self.claim_fresh_alias_attempt()
    }
    fn remember(&self, candidate: &Candidate) {
        if self.retry {
            return;
        }
        if let Ok(mut rows) = self.rejected.lock() {
            if rows.len() < 200
                && !rows
                    .iter()
                    .any(|row| row.provider == candidate.provider && row.id == candidate.id)
            {
                rows.push(candidate.clone());
            }
        }
    }
    fn attempted(&self, provider: &str) {
        if let Ok(mut counts) = self.attempts.lock() {
            *counts.entry(provider.to_owned()).or_default() += 1;
        }
    }
    fn used(&self, provider: &str) -> usize {
        self.attempts
            .lock()
            .ok()
            .and_then(|counts| counts.get(provider).copied())
            .unwrap_or(0)
    }
    fn total_used(&self) -> usize {
        self.attempts
            .lock()
            .map(|counts| counts.values().sum())
            .unwrap_or(usize::MAX)
    }
    fn has_remaining_alias_attempt(&self, limit: usize) -> bool {
        if limit == 1 && self.total_used() >= 1 {
            return false;
        }
        let candidates = self
            .rejected
            .lock()
            .map(|rows| rows.iter().any(|row| self.used(&row.provider) < limit))
            .unwrap_or(false);
        let spare = self
            .spare_queries
            .lock()
            .map(|queries| {
                queries
                    .iter()
                    .any(|(provider, spare)| *spare && self.used(provider) < limit)
            })
            .unwrap_or(false);
        candidates || spare
    }
    fn collected(&self, provider: &str) -> Vec<Candidate> {
        self.rejected
            .lock()
            .map(|rows| {
                rows.iter()
                    .filter(|row| row.provider == provider)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }
}

impl Drop for AliasResolutionPass {
    fn drop(&mut self) {
        if let Ok(slot) = self.alias_lookahead_task.get_mut() {
            drop(slot.take());
        }
    }
}

#[cfg(test)]
fn needs_catalog_alias_preparation(
    store: &Store,
    track: &Track,
    settings: &Settings,
    pinned: bool,
) -> bool {
    catalog_alias_preparation_context_skip_reason(store, track, settings, pinned).is_none()
}

fn catalog_alias_preparation_context_skip_reason(
    store: &Store,
    track: &Track,
    settings: &Settings,
    pinned: bool,
) -> Option<&'static str> {
    if pinned {
        return Some("pinned_source");
    }
    if track.provider != "catalog" {
        return Some("not_catalog_track");
    }
    if !matches!(
        track.provenance["catalogProvider"].as_str(),
        Some("discogs" | "musicbrainz")
    ) {
        return Some("unsupported_catalog_provider");
    }
    if !crate::artist_alias_lookup::enabled() {
        return Some("alias_discovery_disabled");
    }
    // A previously verified source already has replay priority. Do not delay it
    // for optional metadata preparation merely because artist aliases are cold.
    if let Some(fingerprint) = policy_matching::request_fingerprint_with_options(
        track,
        settings.matching_level,
        settings.flexible_matching,
    ) {
        for provider in ["youtube", "soundcloud"] {
            if store
                .verified_playback_source(&track.id, &fingerprint, provider)
                .ok()
                .flatten()
                .is_some()
            {
                return Some("verified_source_or_locator");
            }
            if policy_matching::locator_with_options(
                store,
                track,
                &fingerprint,
                provider,
                settings.matching_level,
                settings.flexible_matching,
            )
            .is_some()
            {
                return Some("verified_source_or_locator");
            }
        }
    }
    None
}

fn catalog_alias_preparation_skip_reason(
    store: &Store,
    track: &Track,
    settings: &Settings,
    pinned: bool,
    catalog_duration_enriched: bool,
    selected: Option<&Candidate>,
    failed: &[FailedPlaybackCandidate],
    deadline: PlaybackDeadline,
) -> Option<&'static str> {
    if catalog_duration_enriched {
        return Some("catalog_duration_enriched");
    }
    if implicit_first_candidate(track, selected.is_some(), settings, failed).is_some() {
        return Some("implicit_first_candidate");
    }
    if settings.preferred_streaming_source == "bandcamp" {
        return Some("bandcamp_preferred");
    }
    if deadline.remaining() <= Duration::from_secs(8) {
        return Some("insufficient_deadline");
    }
    catalog_alias_preparation_context_skip_reason(store, track, settings, pinned)
}

struct AbortCanonicalWarmup(tokio::task::JoinHandle<()>);

impl Drop for AbortCanonicalWarmup {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn start_canonical_warmup(
    acquisition: &AcquisitionManager,
    track: &Track,
    settings: &Settings,
    cancel: watch::Receiver<bool>,
    deadline: PlaybackDeadline,
    trace: &SourceTrace,
) -> AbortCanonicalWarmup {
    let acquisition = acquisition.clone();
    let track = track.clone();
    let settings = settings.clone();
    let trace = trace.clone();
    let provider = match settings.preferred_streaming_source.as_str() {
        "youtube" | "soundcloud" | "monochrome" | "bandcamp" => {
            settings.preferred_streaming_source.clone()
        }
        _ => "youtube".to_owned(),
    };
    AbortCanonicalWarmup(tokio::spawn(async move {
        let started = Instant::now();
        let result = acquisition
            .warm_canonical_playback_query_cancelled(
                &track,
                &provider,
                &settings,
                cancel.clone(),
                deadline,
            )
            .await;
        trace.event(
            "canonical_search_warmup_end",
            &provider,
            json!({"durationMs":started.elapsed().as_millis(),
                "rows":result.as_ref().copied().unwrap_or_default(),
                "completed":result.is_ok(),
                "cancelled":result.as_ref().is_err_and(|error| error == "Cancelled")}),
        );
    }))
}

async fn resolve_inner_prepared(
    store: &Store,
    acquisition: &AcquisitionManager,
    track: &Track,
    selected: Option<Candidate>,
    cancel: watch::Receiver<bool>,
    settings: Settings,
    trace: &SourceTrace,
    failed: &[FailedPlaybackCandidate],
    deadline: PlaybackDeadline,
    attempt_limit: usize,
) -> Result<ResolvedSource, String> {
    let mut pass = AliasResolutionPass::default();
    // A typed source must enter the serial resolver before the preferred and
    // fallback providers can race. Only the caller can request an alternate.
    if exact_youtube_music_selection(track)
        || selected.is_none() && exact_bandcamp_artist_release_selection(track)
    {
        return resolve_serial(
            store,
            acquisition,
            track,
            selected,
            cancel,
            settings,
            trace,
            failed,
            deadline,
            attempt_limit,
            &pass,
        )
        .await;
    }
    let pinned = source_resolution_is_pinned(track, selected.is_some(), &settings, true);
    let alias_preparation_skip_reason = catalog_alias_preparation_skip_reason(
        store,
        track,
        &settings,
        pinned,
        trace.catalog_duration_enriched,
        selected.as_ref(),
        failed,
        deadline,
    );
    let prepare_aliases = alias_preparation_skip_reason.is_none();
    if !prepare_aliases && track.provider == "catalog" {
        trace.event(
            "catalog_alias_preparation_skipped",
            &track.provider,
            json!({"reason":alias_preparation_skip_reason.unwrap_or("not_eligible")}),
        );
    }
    let _canonical_warmup = prepare_aliases.then(|| {
        start_canonical_warmup(
            acquisition,
            track,
            &settings,
            cancel.clone(),
            deadline,
            trace,
        )
    });
    if prepare_aliases {
        let started = Instant::now();
        let prepared = if start_catalog_alias_preparation(
            &pass,
            acquisition,
            track,
            cancel.clone(),
            deadline,
            trace,
        ) {
            let result = pass
                .wait_for_alias_headstart(cancel.clone(), deadline)
                .await;
            if *cancel.borrow() {
                return Err("Cancelled".into());
            }
            if deadline.remaining().is_zero() {
                return Err(PLAYBACK_DEADLINE_MESSAGE.into());
            }
            matches!(result, Some(Ok(())))
        } else {
            false
        };
        trace.event("catalog_alias_preparation_end", &track.provider,
            json!({"durationMs":started.elapsed().as_millis(),"completed":prepared,"extractionAttemptsUsed":trace.extraction_attempts_used()}));
    }
    let result = Box::pin(resolve_inner_prepared_ordinary(
        store,
        acquisition,
        track,
        selected,
        cancel.clone(),
        settings.clone(),
        trace,
        failed,
        deadline,
        attempt_limit,
        &pass,
    ))
    .await;
    if result.is_ok()
        || pinned
        || trace.catalog_duration_enriched
        || !crate::artist_alias_lookup::enabled()
        || *cancel.borrow()
        || deadline.remaining().is_zero()
        || !pass.has_remaining_alias_attempt(attempt_limit)
    {
        trace.event(
            "alias_lookup_skipped",
            &track.provider,
            json!({"reason":if result.is_ok(){"ordinary_resolution_succeeded"}else{"ineligible"}}),
        );
        return result;
    }
    let plausible = pass
        .rejected
        .lock()
        .map(|rows| !rows.is_empty())
        .unwrap_or(false)
        || (pass.empty_search.load(std::sync::atomic::Ordering::Relaxed)
            && ((track.provider == "spotify"
                && track.source_url
                    == format!("https://open.spotify.com/track/{}", track.provider_id))
                || (track.provider == "catalog"
                    && matches!(
                        track.provenance["catalogProvider"].as_str(),
                        Some("musicbrainz" | "discogs")
                    ))
                || (matches!(
                    track.provider.as_str(),
                    "beatport" | "traxsource" | "local" | "radio_song"
                ) && track.isrc.is_some())));
    if !plausible {
        trace.event(
            "alias_lookup_skipped",
            &track.provider,
            json!({"reason":"no_artist_identity_block"}),
        );
        return result;
    }
    let alias_lookup = if pass.has_alias_lookahead() {
        pass.wait_for_alias_lookahead(cancel.clone(), deadline)
            .await
            .unwrap_or(Ok(()))
    } else if pass.has_fresh_alias_attempt() {
        Ok(())
    } else {
        crate::artist_alias_lookup::lookup(acquisition, track, cancel.clone(), deadline, trace)
            .await
    };
    match &alias_lookup {
        Err(_) if *cancel.borrow() => return Err("Cancelled".into()),
        Err(_) if deadline.remaining().is_zero() => return Err(PLAYBACK_DEADLINE_MESSAGE.into()),
        _ => {}
    }
    let context = crate::artist_credit_aliases::cached_verified_playback_artist_aliases_with_fresh_exact_track(
        store,
        track,
        trace.fresh_exact_alias_track(track).as_ref(),
    );
    if alias_lookup.is_err() && context.tracks().is_empty() {
        return result;
    }
    if !context.has_verified_credit_sets() && context.tracks().is_empty() {
        let identity_error = if track.duration_seconds.is_none() {
            SOURCE_MISSING_DURATION
        } else {
            SOURCE_IDENTITY_REJECTED
        };
        return Err(merge_resolution_errors(
            result.err().unwrap_or_else(|| SOURCE_NO_RESULTS.into()),
            identity_error.into(),
        ));
    }
    pass.retry = true;
    let started = Instant::now();
    let mut retry_failed = failed.to_vec();
    if let Ok(rows) = pass.implicit_failed.lock() {
        retry_failed.extend(rows.iter().cloned());
    }
    let retried = resolve_serial(
        store,
        acquisition,
        track,
        None,
        cancel,
        settings,
        trace,
        &retry_failed,
        deadline,
        attempt_limit,
        &pass,
    )
    .await;
    trace.event("alias_candidate_recheck",&track.provider,json!({"durationMs":started.elapsed().as_secs_f64()*1000.0,"accepted":retried.is_ok(),"count":pass.rejected.lock().map(|rows|rows.len()).unwrap_or(0)}));
    retried.map_err(|error| {
        merge_resolution_errors(
            result.err().unwrap_or_else(|| SOURCE_NO_RESULTS.into()),
            error,
        )
    })
}

async fn resolve_inner_prepared_ordinary(
    store: &Store,
    acquisition: &AcquisitionManager,
    track: &Track,
    selected: Option<Candidate>,
    cancel: watch::Receiver<bool>,
    settings: Settings,
    trace: &SourceTrace,
    failed: &[FailedPlaybackCandidate],
    deadline: PlaybackDeadline,
    attempt_limit: usize,
    alias_pass: &AliasResolutionPass,
) -> Result<ResolvedSource, String> {
    if let Some(linked) = selected
        .is_none()
        .then(|| legacy_playlist_link_candidate(track, &settings))
        .flatten()
    {
        // The playlist locator belongs to the second phase. As an embedded
        // audio-search candidate it would otherwise short-circuit provider
        // discovery and be tested against sparse M3U recording metadata.
        let mut lookup_track = track.clone();
        if let Some(provenance) = lookup_track.provenance.as_object_mut() {
            provenance.remove("audioCandidate");
        }
        let link_available = !excludes_legacy_playlist_link(&linked, failed);
        let lookup_deadline = if link_available {
            playlist_lookup_deadline(deadline)
        } else {
            deadline
        };
        let lookup_trace = if link_available && attempt_limit > 1 {
            trace
                .clone()
                .with_extraction_ceiling(ORDINARY_EXTRACTION_LIMIT - 1)
        } else {
            trace.clone()
        };
        match within_shared_deadline(
            lookup_deadline,
            Box::pin(resolve_ordinary_streaming_sources(
                store,
                acquisition,
                &lookup_track,
                None,
                cancel.clone(),
                settings.clone(),
                &lookup_trace,
                failed,
                lookup_deadline,
                attempt_limit,
                alias_pass,
            )),
        )
        .await
        {
            Ok(source) => return Ok(source),
            Err(error) => {
                if *cancel.borrow() {
                    return Err("Cancelled".into());
                }
                if !link_available
                    || !playlist_lookup_can_try_link(&error, deadline)
                    || (attempt_limit == 1 && trace.extraction_attempts_used() > 0)
                    || !trace.can_spend_extraction_for(&linked.provider)
                    || trace
                        .other_failed_sources
                        .lock()
                        .is_ok_and(|failures| excludes_legacy_playlist_link(&linked, &failures))
                {
                    return Err(error);
                }
                // Resolve the original page as a source selection. The pinned
                // path verifies its provider identity without publishing a
                // verified recording match for the untrusted M3U tags.
                let mut linked_track = track.clone();
                linked_track.source_url = linked.url.clone();
                let mut linked_trace = trace.clone();
                if linked.provider == "youtube" {
                    linked_trace.original_playlist_youtube_link =
                        Some(OriginalPlaylistYoutubeLink {
                            track_id: track.id.clone(),
                            candidate_id: linked.id.clone(),
                            source_url: linked.url.clone(),
                        });
                }
                return Box::pin(resolve_serial(
                    store,
                    acquisition,
                    &linked_track,
                    Some(linked),
                    cancel,
                    settings,
                    &linked_trace,
                    failed,
                    deadline,
                    attempt_limit,
                    alias_pass,
                ))
                .await
                .map_err(|link_error| {
                    if error == PLAYBACK_DEADLINE_MESSAGE {
                        link_error
                    } else {
                        merge_resolution_errors(error, link_error)
                    }
                });
            }
        }
    }
    let implicit_link = implicit_first_candidate(track, selected.is_some(), &settings, failed);
    let catalog_video = if implicit_link.is_none()
        && !source_resolution_is_pinned(track, selected.is_some(), &settings, true)
        && !matches!(
            settings.preferred_streaming_source.as_str(),
            "bandcamp" | "monochrome" | "soundcloud"
        )
        && trace.can_spend_extraction_for("youtube")
        && deadline.remaining() >= Duration::from_secs(5)
        && musicbrainz_video_link::eligible(track)
    {
        let video_lookup = Box::pin(musicbrainz_video_link::VideoLink::load(
            acquisition.alias_store(),
            track,
        ));
        let link = tokio::select! {
            biased;
            _ = wait_for_cancellation(cancel.clone()) => return Err("Cancelled".into()),
            result = tokio::time::timeout_at(deadline.cap(Duration::from_secs(3)), video_lookup) => {
                result.ok().flatten()
            }
        };
        let link = link.filter(|link| !candidate_failed(&link.candidate(track), failed));
        trace.event(
            "musicbrainz_video_link_lookup",
            "youtube",
            json!({"found":link.is_some()}),
        );
        link
    } else {
        None
    };
    if let Some(linked) =
        implicit_link.or_else(|| catalog_video.as_ref().map(|link| link.candidate(track)))
    {
        // A saved link gets the first half of the operation to resolve. At that
        // boundary, start ordinary source resolution but leave the linked
        // attempt alive against the same overall deadline.
        let fallback_failed = failed_with_excluded_candidate(failed, &linked);
        let linked_provider = linked.provider.clone();
        let linked_id = linked.id.clone();
        let (branch_stop, branch_cancel) = watch::channel(false);
        let linked_primary = async {
            let result = Box::pin(resolve_serial(
                store,
                acquisition,
                track,
                Some(linked),
                branch_cancel.clone(),
                settings.clone(),
                trace,
                failed,
                deadline,
                attempt_limit,
                alias_pass,
            ))
            .await;
            let result = result.and_then(|source| {
                if let Some(link) = &catalog_video {
                    let accepted = source
                        .candidate
                        .as_ref()
                        .is_some_and(|candidate| link.matches_resolved(candidate, &source.quality));
                    trace.event(
                        "musicbrainz_video_link_verification",
                        "youtube",
                        json!({"accepted":accepted}),
                    );
                    if !accepted {
                        return Err(SOURCE_IDENTITY_REJECTED.into());
                    }
                }
                Ok(source)
            });
            if let Err(error) = &result {
                if !implicit_link_error_is_terminal(error, deadline) {
                    trace.note_source_failure(&linked_provider, error, false);
                    if let Ok(mut rows) = alias_pass.implicit_failed.lock() {
                        rows.push(FailedPlaybackCandidate {
                            provider: linked_provider.clone(),
                            id: linked_id.clone(),
                        });
                    }
                }
            }
            result
        };
        let start_after = settings
            .streaming_fallback_enabled
            .then(|| deadline.remaining() / 2);
        let linked_result = tokio::select! {
            biased;
            _ = wait_for_cancellation(cancel.clone()) => Err("Cancelled".into()),
            result = prefer_primary_after_delay(
                Box::pin(linked_primary),
                || Box::pin(resolve_ordinary_streaming_sources(
                    store, acquisition, track, selected.clone(), branch_cancel.clone(),
                    settings.clone(), trace, &fallback_failed, deadline, attempt_limit, alias_pass,
                )),
                start_after,
                |error| implicit_link_error_is_terminal(error, deadline),
            ) => result,
        };
        // Stop only this resolver's losing waiter. Shared cache owners for
        // other consumers remain independent.
        branch_stop.send_replace(true);
        return linked_result;
    }
    Box::pin(resolve_ordinary_streaming_sources(
        store,
        acquisition,
        track,
        selected,
        cancel,
        settings,
        trace,
        failed,
        deadline,
        attempt_limit,
        alias_pass,
    ))
    .await
}

fn exact_musicbrainz_fallback_recording(track: &Track) -> bool {
    let catalog = &track.provenance["catalog"];
    track.provider == "musicbrainz"
        && crate::spotify_mb_crosswalk::valid_mbid(&track.provider_id)
        && track.id == format!("musicbrainz:{}", track.provider_id)
        && track.source_url == format!("https://musicbrainz.org/recording/{}", track.provider_id)
        && catalog["provider"] == "musicbrainz"
        && catalog["verified"] == true
        && catalog["recordingId"].as_str() == Some(track.provider_id.as_str())
        && track
            .duration_seconds
            .is_some_and(|seconds| seconds.is_finite() && seconds > 0.0)
        && [
            "artist",
            "artistCredits",
            "title",
            "version",
            "durationSeconds",
            "isrc",
            "playbackMode",
        ]
        .iter()
        .all(|field| track.provenance["manualFields"][*field] != true)
}

async fn resolve_ordinary_streaming_sources(
    store: &Store,
    acquisition: &AcquisitionManager,
    track: &Track,
    selected: Option<Candidate>,
    cancel: watch::Receiver<bool>,
    settings: Settings,
    trace: &SourceTrace,
    failed: &[FailedPlaybackCandidate],
    deadline: PlaybackDeadline,
    attempt_limit: usize,
    alias_pass: &AliasResolutionPass,
) -> Result<ResolvedSource, String> {
    let pinned = source_resolution_is_pinned(track, selected.is_some(), &settings, true);
    let primary = match settings.preferred_streaming_source.as_str() {
        "monochrome" | "soundcloud" | "bandcamp" => settings.preferred_streaming_source.as_str(),
        _ => "youtube",
    };
    let fallbacks = crate::source_fallback::provider_order(
        primary,
        settings.streaming_fallback_enabled,
        &settings.streaming_fallback_sources,
        false,
    );
    if pinned || fallbacks.is_empty() {
        return Box::pin(resolve_serial(
            store,
            acquisition,
            track,
            selected,
            cancel,
            settings,
            trace,
            failed,
            deadline,
            attempt_limit,
            alias_pass,
        ))
        .await;
    }
    let mut preferred = settings.clone();
    preferred.streaming_fallback_enabled = false;
    // Preserve the original provider order before deriving branch settings.
    // The fallback branch otherwise presents its first provider as preferred.
    let fallback_trace = trace
        .clone()
        .with_automatic_fallback_search(track, &fallbacks);
    if attempt_limit == 1 {
        return Box::pin(resolve_serial(
            store,
            acquisition,
            track,
            None,
            cancel,
            settings,
            &fallback_trace,
            failed,
            deadline,
            attempt_limit,
            alias_pass,
        ))
        .await;
    }
    // Run the ordered fallback chain beside the preferred source. A failed
    // fallback can then advance without waiting for a stalled preferred source,
    // while only one fallback provider searches at a time.
    let fallback = ordered_fallback_settings(&settings, &fallbacks);
    let (stop, child) = watch::channel(false);
    let grace = trace.fallback_grace(&settings);
    let result = tokio::select! {
        biased;
        _ = wait_for_cancellation(cancel.clone()) => Err("Cancelled".into()),
        result = prefer_with_grace(
            Box::pin(resolve_serial(store, acquisition, track, None, child.clone(), preferred, trace, failed, deadline, attempt_limit, alias_pass)),
            Box::pin(resolve_serial(store, acquisition, track, None, child, fallback, &fallback_trace, failed, deadline, attempt_limit, alias_pass)),
            grace,
        ) => result,
    };
    stop.send_replace(true);
    result
}

fn implicit_link_error_is_terminal(error: &str, deadline: PlaybackDeadline) -> bool {
    use crate::playback_failure::FailureCategory;
    // A linked source failing (even with a timeout or a network error on its
    // own host) says nothing about the other providers. Only cancellation, an
    // exhausted shared deadline, or local storage failure stops the fallback.
    error == "Cancelled"
        || deadline.remaining().is_zero()
        || matches!(
            crate::playback_failure::classify(error).category,
            FailureCategory::Cancelled | FailureCategory::Storage
        )
}

fn failed_with_excluded_candidate(
    failed: &[FailedPlaybackCandidate],
    candidate: &Candidate,
) -> Vec<FailedPlaybackCandidate> {
    let mut excluded = failed.to_vec();
    excluded.push(FailedPlaybackCandidate {
        provider: candidate.provider.clone(),
        id: candidate.id.clone(),
    });
    excluded
}

async fn prefer_primary_after_delay<T, P, F, Fut, Stop>(
    primary: P,
    start_fallback: F,
    delay: Option<Duration>,
    stop_on_error: Stop,
) -> Result<T, String>
where
    P: std::future::Future<Output = Result<T, String>>,
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<T, String>>,
    Stop: Fn(&str) -> bool,
{
    tokio::pin!(primary);
    if let Some(delay) = delay {
        let timer = tokio::time::sleep(delay);
        tokio::pin!(timer);
        tokio::select! {
            biased;
            result = &mut primary => match result {
                Ok(value) => return Ok(value),
                Err(error) if stop_on_error(&error) => return Err(error),
                Err(primary_error) => {
                    return start_fallback()
                        .await
                        .map_err(|fallback_error| merge_resolution_errors(primary_error, fallback_error));
                },
            },
            _ = &mut timer => {}
        }
    } else {
        match primary.await {
            Ok(value) => return Ok(value),
            Err(error) if stop_on_error(&error) => return Err(error),
            Err(primary_error) => {
                return start_fallback().await.map_err(|fallback_error| {
                    merge_resolution_errors(primary_error, fallback_error)
                });
            }
        }
    }

    let fallback = start_fallback();
    tokio::pin!(fallback);
    tokio::select! {
        biased;
        result = &mut primary => match result {
            Ok(value) => Ok(value),
            Err(error) if stop_on_error(&error) => Err(error),
            Err(primary_error) => fallback
                .await
                .map_err(|fallback_error| merge_resolution_errors(primary_error, fallback_error)),
        },
        result = &mut fallback => match result {
            Ok(value) => Ok(value),
            Err(fallback_error) => primary.await.map_err(|primary_error| {
                merge_resolution_errors(primary_error, fallback_error)
            }),
        },
    }
}

fn ordered_fallback_settings(settings: &Settings, fallbacks: &[String]) -> Settings {
    let mut fallback = settings.clone();
    fallback.preferred_streaming_source = fallbacks[0].clone();
    fallback.streaming_fallback_sources = fallbacks[1..].to_vec();
    fallback
}

fn note_youtube_music_verified_alternate(
    trace: &SourceTrace,
    track: &Track,
    alternate: &Result<ResolvedSource, String>,
) {
    if alternate
        .as_ref()
        .ok()
        .and_then(|source| source.candidate.as_ref())
        .is_some_and(|candidate| candidate.id != track.id)
    {
        if let Some(mut evidence) = trace
            .startup_evidence
            .as_ref()
            .and_then(|item| item.lock().ok())
        {
            evidence.verified_alternate = true;
        }
    }
}

pub(crate) fn exact_youtube_music_selection(track: &Track) -> bool {
    let id = &track.provider_id;
    track.provider == "youtube"
        && track.provenance["catalogProvider"] == "youtube-music"
        && valid_youtube_video_id(id)
        && track.id == format!("youtube:{id}")
        && track.source_url == format!("https://www.youtube.com/watch?v={id}")
}

const EXACT_ALBUM_LENGTH_TOLERANCE_SECONDS: f64 = 2.0;

fn exact_youtube_music_album_id(track: &Track) -> Option<&str> {
    exact_youtube_music_selection(track)
        .then(|| track.provenance["albumBrowseId"].as_str())
        .flatten()
        .filter(|id| crate::youtube_music::valid_playback_album_id(id))
}

fn exact_youtube_music_album_candidate(track: &Track, candidate: &Candidate) -> bool {
    exact_youtube_music_album_id(track).is_some()
        && candidate.provider == "youtube"
        && candidate.id == track.id
        && acquisition::validate_source_url(&candidate.url, "youtube").is_ok()
        && acquisition::youtube_video_id(&candidate.url).as_deref()
            == Some(track.provider_id.as_str())
}

fn album_audio_length_matches(catalog: f64, fresh: f64) -> bool {
    fresh.is_finite()
        && fresh > 0.0
        && (fresh - catalog).abs() <= EXACT_ALBUM_LENGTH_TOLERANCE_SECONDS
}

fn exact_album_length_mismatch(
    track: &Track,
    candidate: &Candidate,
    audio: &acquisition::PreviewAudio,
) -> Option<(f64, f64)> {
    if !exact_youtube_music_album_candidate(track, candidate)
        || !fresh_candidate_audio_identity_matches(track, candidate, audio)
    {
        return None;
    }
    let (catalog, fresh) = track.duration_seconds.zip(audio.duration_seconds)?;
    (catalog.is_finite()
        && catalog > 0.0
        && fresh.is_finite()
        && fresh > 0.0
        && (catalog - fresh).abs() > EXACT_ALBUM_LENGTH_TOLERANCE_SECONDS)
        .then_some((catalog, fresh))
}

fn record_exact_album_length_mismatch(
    trace: &SourceTrace,
    track: &Track,
    candidate: &Candidate,
    audio: &acquisition::PreviewAudio,
) {
    if let Some((catalog, fresh)) = exact_album_length_mismatch(track, candidate, audio) {
        trace.event(
            "exact_selection_length_mismatch",
            "youtube",
            json!({"catalogDuration":catalog,"resolvedDuration":fresh}),
        );
    }
}

fn resolved_audio_quality(
    track: &Track,
    candidate: &Candidate,
    audio: &acquisition::PreviewAudio,
) -> Value {
    let mut quality = preview_audio_quality(audio);
    if let Some((_, fresh)) = exact_album_length_mismatch(track, candidate, audio) {
        quality["musicVideoDurationSeconds"] = json!(fresh);
    }
    quality
}

fn cached_exact_album_audio_counterpart(store: &Store, track: &Track) -> Option<Track> {
    let album_id = exact_youtube_music_album_id(track)?;
    if track.provenance["albumAudioVideoId"].as_str() == Some(track.provider_id.as_str()) {
        return None;
    }
    let rows = crate::youtube_music::catalog::cached_release_tracks(store, album_id)?;
    exact_album_audio_counterpart(track, &rows)
}

fn exact_album_audio_counterpart(track: &Track, rows: &[Track]) -> Option<Track> {
    let catalog = track
        .duration_seconds
        .filter(|duration| duration.is_finite() && *duration > 0.0)?;
    let artist = crate::source_fallback::normalize_artist_credit(&track.artist);
    let title = crate::matching::normalize(&track.title);
    if title.is_empty() || artist.is_empty() {
        return None;
    }
    let mut matches = rows.iter().filter_map(|row| {
        let id = row.provenance["albumAudioVideoId"].as_str()?;
        (valid_youtube_video_id(id)
            && id != track.provider_id
            && row
                .duration_seconds
                .is_some_and(|duration| album_audio_length_matches(catalog, duration))
            && crate::matching::normalize(&row.title) == title
            && crate::source_fallback::normalize_artist_credit(&row.artist) == artist
            && track
                .isrc
                .as_deref()
                .zip(row.isrc.as_deref())
                .is_none_or(|(requested, found)| requested.eq_ignore_ascii_case(found)))
        .then_some(id)
    });
    let id = matches.next()?;
    if matches.any(|other| other != id) {
        return None;
    }
    let mut request = track.clone();
    request.id = format!("youtube:{id}");
    request.provider_id = id.to_owned();
    request.source_url = format!("https://www.youtube.com/watch?v={id}");
    Some(request)
}

fn exact_bandcamp_artist_release_selection(track: &Track) -> bool {
    if track.provider != "bandcamp"
        || track.provenance["manualFields"]["sourceUrl"] == true
        || (track.provenance["playbackMode"] == "lookup"
            && track.provenance["manualFields"]["playbackMode"] == true)
    {
        return false;
    }
    let linked = Candidate {
        id: track.id.clone(),
        provider: "bandcamp".into(),
        url: track.source_url.clone(),
        ..Candidate::default()
    };
    crate::bandcamp::requires_artist_release_proof(track, &linked)
}

pub(crate) fn source_resolution_is_pinned(
    track: &Track,
    selected: bool,
    _settings: &Settings,
    local_path_pins: bool,
) -> bool {
    let playback_mode = track.provenance["playbackMode"].as_str();
    selected
        || (local_path_pins && track.local_path.is_some())
        || matches!(
            track.provider.as_str(),
            "radio" | "local" | "upload" | "slsk" | "slskd"
        )
        || track.playback_range.is_some()
        || (playback_mode == Some("source") && !automatic_browser_source_mode(track))
        || track.provenance["userSelectedSource"].as_bool() == Some(true)
        || track.provenance["explicitSourceLock"].as_bool() == Some(true)
        || matches!(
            track.provenance["sourceKind"].as_str(),
            Some("youtubeRadio" | "upload" | "uploaded" | "localUpload")
        )
}

fn duration_prepass_needed(track: &Track, selected: bool, settings: &Settings) -> bool {
    track.duration_seconds.is_none()
        && track.provenance["manualFields"]["durationSeconds"] != true
        && track.local_path.is_none()
        && track.playback_range.is_none()
        && !source_resolution_is_pinned(track, selected, settings, true)
}

fn should_prepare_catalog_duration(track: &Track, selected: bool, settings: &Settings) -> bool {
    if track.duration_seconds.is_some() {
        return false;
    }
    let unpinned = !source_resolution_is_pinned(track, selected, settings, true);
    (matches!(
        track.provider.as_str(),
        "radio_song" | "import" | "beatport" | "traxsource"
    ) && unpinned
        && track.provenance["manualFields"]["durationSeconds"] != true
        && track.playback_range.is_none()
        && track.local_path.is_none()
        && track.asset_id.is_none())
        || (track.provider == "catalog"
            && track.provenance["catalogProvider"] == "discogs"
            && track.provenance["sourceKind"] == "catalog"
            && track.local_path.is_none()
            && track.asset_id.is_none()
            && track.playback_range.is_none()
            && unpinned)
}

fn failed_unlocked_audio_search_candidate(
    track: &Track,
    provider: &str,
    failed: &[FailedPlaybackCandidate],
) -> bool {
    if track.provenance["sourceKind"].as_str() != Some("audioSearch")
        || track.provenance["playbackMode"].as_str() != Some("lookup")
        || track.playback_range.is_some()
        || track.provenance["explicitSourceLock"].as_bool() == Some(true)
        || (!track.provenance["userSelectedSource"].is_null()
            && track.provenance["userSelectedSource"].as_bool() != Some(false))
    {
        return false;
    }
    let Some(candidate) = track
        .provenance
        .get("audioCandidate")
        .and_then(|value| serde_json::from_value::<Candidate>(value.clone()).ok())
    else {
        return false;
    };
    candidate.provider == provider
        && failed
            .iter()
            .any(|failed| failed.provider == candidate.provider && failed.id == candidate.id)
}

fn automatic_browser_source_mode(track: &Track) -> bool {
    track.provenance["browserImport"].as_bool() == Some(true)
        && track.provenance["captureProvider"].as_str() == Some("youtube")
        && track.provenance["playbackMode"].as_str() == Some("source")
        && track.provenance["manualFields"]["playbackMode"].as_bool() != Some(true)
}

fn catalog_source_replaceable(track: &Track) -> bool {
    track.playback_range.is_none()
        && !matches!(
            track.provider.as_str(),
            "radio" | "local" | "upload" | "slsk" | "slskd"
        )
        && !matches!(
            track.provenance["sourceKind"].as_str(),
            Some("upload" | "uploaded" | "localUpload")
        )
        && (track.provenance["playbackMode"].as_str() != Some("source")
            || automatic_browser_source_mode(track))
        && track.provenance["userSelectedSource"].as_bool() != Some(true)
        && track.provenance["explicitSourceLock"].as_bool() != Some(true)
        && track.provenance["sourceKind"].as_str() != Some("youtubeRadio")
}

fn linked_candidate_for_resolution(
    track: &Track,
    failed: &[FailedPlaybackCandidate],
    settings: &Settings,
    pinned: bool,
) -> Option<Candidate> {
    let candidate = linked_candidate(track)?;
    // Preserve explicitly chosen uploads. An automatic Monochrome link only
    // gets priority when Monochrome is the preferred streaming provider.
    if candidate.provider == "monochrome"
        && !pinned
        && settings.preferred_streaming_source != "monochrome"
    {
        return None;
    }
    if catalog_source_replaceable(track) && candidate_failed(&candidate, failed) {
        return None;
    }
    Some(candidate)
}

fn implicit_first_candidate(
    track: &Track,
    selected: bool,
    settings: &Settings,
    failed: &[FailedPlaybackCandidate],
) -> Option<Candidate> {
    if source_resolution_is_pinned(track, selected, settings, true)
        || overrides_import_url(track, settings)
    {
        return None;
    }
    linked_candidate_for_resolution(track, failed, settings, false)
}

// Poll both attempts immediately; preserve preferred-source priority until the grace expires.
async fn prefer_with_grace<T>(
    preferred: std::pin::Pin<Box<dyn std::future::Future<Output = Result<T, String>> + Send + '_>>,
    fallback: std::pin::Pin<Box<dyn std::future::Future<Output = Result<T, String>> + Send + '_>>,
    grace: Duration,
) -> Result<T, String> {
    tokio::pin!(preferred, fallback);
    let deadline = tokio::time::sleep(grace);
    tokio::pin!(deadline);
    tokio::select! {
        biased;
        result = &mut preferred => match result {
            Ok(value) => Ok(value),
            Err(preferred_error) => fallback.await.map_err(|fallback_error| merge_resolution_errors(preferred_error, fallback_error)),
        },
        result = &mut fallback => match result {
            Err(fallback_error) => preferred.await.map_err(|preferred_error| merge_resolution_errors(preferred_error, fallback_error)),
            Ok(value) => tokio::select! {
                biased;
                result = &mut preferred => result.or(Ok(value)),
                _ = &mut deadline => Ok(value),
            },
        },
    }
}

fn direct_youtube_enabled() -> bool {
    direct_youtube_policy(
        std::env::var("BURRATA_DIRECT_YOUTUBE")
            .ok()
            .or_else(|| std::env::var("BURRATA_DIRECT_YOUTUBE_EXPERIMENT").ok())
            .as_deref(),
    )
}

fn direct_youtube_policy(value: Option<&str>) -> bool {
    value.is_none_or(|value| value == "1")
}

fn youtube_playlist_occurrence_has_no_duration(track: &Track) -> bool {
    track.duration_seconds.is_none()
        && track.id.strip_prefix("youtube:") == Some(track.provider_id.as_str())
        && track.provenance["remotePlaylist"] == true
        && track.provenance["available"] == true
        && track.provenance["youtubeUpcoming"] != true
        && track.provenance["remoteEntryId"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
}

pub(crate) fn direct_youtube_explicit_id<'a>(
    track: &Track,
    candidate: &'a Candidate,
    attempt_limit: usize,
) -> Option<&'a str> {
    if attempt_limit != 2
        || track.provider != "youtube"
        || candidate.provider != "youtube"
        || track.local_path.is_some()
        || track.asset_id.is_some()
        || candidate.source.is_some()
        || track.playback_range.is_some()
        || track
            .version
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty())
        || candidate
            .chapters
            .as_ref()
            .is_some_and(|chapters| !chapters.is_empty())
        || track.provenance["chapters"]
            .as_array()
            .is_some_and(|chapters| !chapters.is_empty())
        || !match track.duration_seconds {
            Some(duration) => (5.0..=86_400.0).contains(&duration),
            None => youtube_playlist_occurrence_has_no_duration(track),
        }
    {
        return None;
    }
    let id = candidate.id.strip_prefix("youtube:")?;
    if track.provider_id != id
        || acquisition::validate_source_url(&candidate.url, "youtube").is_err()
        || acquisition::validate_source_url(&track.source_url, "youtube").is_err()
        || acquisition::youtube_video_id(&candidate.url).as_deref() != Some(id)
        || acquisition::youtube_video_id(&track.source_url).as_deref() != Some(id)
    {
        return None;
    }
    Some(id)
}

fn direct_youtube_mapped_anchors(
    track: &Track,
    candidate: &Candidate,
    proof: Option<&Value>,
    attempt_limit: usize,
) -> Option<VerifiedYoutubeRecordingAnchors> {
    // A bare catalog clock such as Traxsource's "(6:01)" is timing, not a
    // version label: the track is still flat for cached promotion. Any label
    // (including "Original Mix") keeps the stricter flat-track-only rule.
    if track.version.as_deref().is_some_and(|value| {
        !crate::matching::strip_trailing_display_runtime(value)
            .trim()
            .is_empty()
    }) {
        return None;
    }
    mapped_youtube_anchors(track, candidate, proof, attempt_limit)
}

/// Fresh identity verification may authorize same-operation recovery for an
/// explicit version. The cached promotion path above intentionally keeps its
/// stricter flat-track-only rule.
fn mapped_youtube_anchors(
    track: &Track,
    candidate: &Candidate,
    proof: Option<&Value>,
    attempt_limit: usize,
) -> Option<VerifiedYoutubeRecordingAnchors> {
    if attempt_limit != 2
        || candidate.provider != "youtube"
        || candidate.source.is_some()
        || track.local_path.is_some()
        || track.asset_id.is_some()
        || track.playback_range.is_some()
        || candidate
            .chapters
            .as_ref()
            .is_some_and(|chapters| !chapters.is_empty())
        || track.provenance["chapters"]
            .as_array()
            .is_some_and(|chapters| !chapters.is_empty())
    {
        return None;
    }
    let video_id = candidate.id.strip_prefix("youtube:")?;
    if acquisition::validate_source_url(&candidate.url, "youtube").is_err()
        || acquisition::youtube_video_id(&candidate.url).as_deref() != Some(video_id)
    {
        return None;
    }
    parse_v2_youtube_recording_anchors(proof?, video_id)
}

fn direct_youtube_opportunity_deadline(deadline: PlaybackDeadline) -> Option<PlaybackDeadline> {
    // Include validation in the opportunity; preserve eight seconds for the
    // existing extractor, rather than restarting its absolute deadline.
    let available = deadline.remaining().checked_sub(Duration::from_secs(8))?;
    if available < Duration::from_millis(250) {
        return None;
    }
    Some(PlaybackDeadline::at(
        (deadline.instant() - Duration::from_secs(8))
            .min(tokio::time::Instant::now() + Duration::from_secs(4)),
    ))
}

fn direct_youtube_recovery_deadline(deadline: PlaybackDeadline) -> Option<PlaybackDeadline> {
    // Fresh denied-source recovery has already spent the primary extractor
    // budget. Give this one same-ID retry at most six seconds, while retaining
    // one second of the original absolute deadline for the media handoff.
    let remaining = deadline.remaining();
    if remaining <= Duration::from_secs(1) {
        return None;
    }
    Some(PlaybackDeadline::at(
        (deadline.instant() - Duration::from_secs(1))
            .min(tokio::time::Instant::now() + Duration::from_secs(6)),
    ))
}

fn direct_youtube_foreground_context(trace: &SourceTrace) -> bool {
    !trace
        .native_operation_id
        .as_deref()
        .is_some_and(|id| id.starts_with("preparation:"))
        && (trace.webview_generation.is_some() || trace.native_operation_id.is_some())
}

fn explicit_youtube_direct_opportunity(
    trace: &SourceTrace,
    deadline: PlaybackDeadline,
    pinned: bool,
) -> Option<PlaybackDeadline> {
    if direct_youtube_foreground_context(trace) {
        return direct_youtube_opportunity_deadline(deadline);
    }
    let soft_deadline = trace.manual_selection_soft_deadline.filter(|_| pinned)?;
    // Leave time for the output to make the preloaded track ready before
    // manual selection falls back. The extractor reserve uses the original
    // startup deadline, which is also carried into the hard start.
    let readiness_deadline = soft_deadline.checked_sub(Duration::from_millis(750))?;
    let opportunity = PlaybackDeadline::at(
        direct_youtube_opportunity_deadline(deadline)?
            .instant()
            .min(readiness_deadline),
    );
    (opportunity.remaining() >= Duration::from_millis(250)).then_some(opportunity)
}

/// Source search stores the parsed song title separately from its artist,
/// while YouTube's fresh player response retains the full upload caption.
/// Accept that exact caption shape only; never drop version text or use a
/// substring/fuzzy match. The caller independently binds video ID and duration.
fn explicit_youtube_title_matches(track: &Track, candidate: &Candidate, fresh: &str) -> bool {
    let fresh = crate::matching::normalize(fresh);
    if fresh.is_empty() {
        return false;
    }
    if fresh == crate::matching::normalize(&candidate.title)
        || fresh == crate::matching::normalize(&track.title)
    {
        return true;
    }
    let artist = crate::matching::normalize(&track.artist);
    let title = crate::matching::normalize(&track.title);
    !artist.is_empty() && !title.is_empty() && fresh == format!("{artist} {title}")
}

fn explicit_youtube_metadata_matches(
    track: &Track,
    candidate: &Candidate,
    audio: &acquisition::PreviewAudio,
    pinned: bool,
) -> bool {
    if !fresh_candidate_audio_identity_matches(track, candidate, audio) {
        return false;
    }
    let Some(fresh_duration) = audio.duration_seconds else {
        return false;
    };
    let Some(fresh_title) = audio.resolved_title.as_deref() else {
        return false;
    };
    if pinned && exact_youtube_music_album_candidate(track, candidate) {
        return fresh_duration.is_finite() && fresh_duration > 0.0;
    }
    let exact_selection = pinned && direct_youtube_explicit_id(track, candidate, 2).is_some();
    match track.duration_seconds {
        // An exact upload already has independent duration evidence. Its
        // caption can change without changing the selected source.
        Some(expected) => {
            (fresh_duration - expected).abs() <= 2.0
                && (exact_selection
                    || explicit_youtube_title_matches(track, candidate, fresh_title))
        }
        // Public playlist entries can omit duration. Require the same video
        // and caption, and use the finite VOD duration supplied by the player.
        None => {
            exact_selection
                && (5.0..=86_400.0).contains(&fresh_duration)
                && explicit_youtube_title_matches(track, candidate, fresh_title)
        }
    }
}

async fn try_direct_youtube_explicit(
    acquisition: &AcquisitionManager,
    track: &Track,
    candidate: &Candidate,
    settings: &Settings,
    pinned: bool,
    cancel: watch::Receiver<bool>,
    trace: &SourceTrace,
    deadline: PlaybackDeadline,
) -> Result<Option<acquisition::PreviewAudio>, String> {
    if *cancel.borrow() {
        return Err("Cancelled".into());
    }
    if let Some(reason) = acquisition.direct_youtube_skip_reason(candidate, settings) {
        trace.event(
            "direct_youtube_skipped",
            "youtube",
            json!({"reason":reason}),
        );
        return Ok(None);
    }
    try_direct_youtube_explicit_with_opportunity(
        acquisition,
        track,
        candidate,
        pinned,
        cancel,
        trace,
        deadline,
        |deadline| explicit_youtube_direct_opportunity(trace, deadline, pinned),
        |id, budget, cancel| async move {
            crate::youtube_direct_experiment::resolve_explicit_aac(&id, budget, cancel).await
        },
        |audio, cancel, trace, deadline| {
            acquisition
                .validate_playback_audio_uncached_traced(candidate, audio, cancel, trace, deadline)
        },
    )
    .await
}

async fn try_direct_youtube_explicit_recovery(
    acquisition: &AcquisitionManager,
    track: &Track,
    candidate: &Candidate,
    pinned: bool,
    cancel: watch::Receiver<bool>,
    trace: &SourceTrace,
    deadline: PlaybackDeadline,
) -> Result<Option<acquisition::PreviewAudio>, String> {
    try_direct_youtube_explicit_with_opportunity(
        acquisition,
        track,
        candidate,
        pinned,
        cancel,
        trace,
        deadline,
        direct_youtube_recovery_deadline,
        |id, budget, cancel| async move {
            crate::youtube_direct_experiment::resolve_explicit_aac(&id, budget, cancel).await
        },
        |audio, cancel, trace, deadline| {
            acquisition
                .validate_playback_audio_uncached_traced(candidate, audio, cancel, trace, deadline)
        },
    )
    .await
}

async fn try_direct_youtube_explicit_with<R, RF, V, VF>(
    acquisition: &AcquisitionManager,
    track: &Track,
    candidate: &Candidate,
    cancel: watch::Receiver<bool>,
    trace: &SourceTrace,
    deadline: PlaybackDeadline,
    resolve: R,
    validate: V,
) -> Result<Option<acquisition::PreviewAudio>, String>
where
    R: FnOnce(String, u64, watch::Receiver<bool>) -> RF,
    RF: std::future::Future<
        Output = Result<
            crate::youtube_direct_experiment::DirectResolved,
            crate::youtube_direct_experiment::DirectFailure,
        >,
    >,
    V: FnOnce(
        acquisition::PreviewAudio,
        watch::Receiver<bool>,
        SourceTrace,
        PlaybackDeadline,
    ) -> VF,
    VF: std::future::Future<Output = Result<acquisition::PreviewAudio, String>>,
{
    try_direct_youtube_explicit_with_opportunity(
        acquisition,
        track,
        candidate,
        false,
        cancel,
        trace,
        deadline,
        direct_youtube_opportunity_deadline,
        resolve,
        validate,
    )
    .await
}

async fn try_direct_youtube_explicit_with_opportunity<R, RF, V, VF, D>(
    acquisition: &AcquisitionManager,
    track: &Track,
    candidate: &Candidate,
    pinned: bool,
    cancel: watch::Receiver<bool>,
    trace: &SourceTrace,
    deadline: PlaybackDeadline,
    opportunity_deadline: D,
    resolve: R,
    validate: V,
) -> Result<Option<acquisition::PreviewAudio>, String>
where
    D: FnOnce(PlaybackDeadline) -> Option<PlaybackDeadline>,
    R: FnOnce(String, u64, watch::Receiver<bool>) -> RF,
    RF: std::future::Future<
        Output = Result<
            crate::youtube_direct_experiment::DirectResolved,
            crate::youtube_direct_experiment::DirectFailure,
        >,
    >,
    V: FnOnce(
        acquisition::PreviewAudio,
        watch::Receiver<bool>,
        SourceTrace,
        PlaybackDeadline,
    ) -> VF,
    VF: std::future::Future<Output = Result<acquisition::PreviewAudio, String>>,
{
    if *cancel.borrow() {
        return Err("Cancelled".into());
    }
    let Some(opportunity) = opportunity_deadline(deadline) else {
        return Ok(None);
    };
    let stamp = acquisition.playback_provider_stamp("youtube")?;
    if !trace.try_spend_extraction_for("youtube") {
        return Ok(None);
    }
    let started = Instant::now();
    trace.event("direct_youtube_start", "youtube", json!({"youtubeClient":"visionos","budgetMs":opportunity.remaining().as_millis(),"attemptsUsed":trace.extraction_attempts_used(),"sourcePageUrl":candidate.url,"sourceFingerprint":source_diagnostic_fingerprint(candidate)}));
    let operation = async {
        let id = candidate
            .id
            .strip_prefix("youtube:")
            .ok_or("Direct source ID changed")?;
        let resolved = resolve(
            id.to_owned(),
            opportunity.remaining().as_millis().min(20_000) as u64,
            cancel.clone(),
        )
        .await
        .map_err(|failure| {
            if failure.stage == "format"
                && matches!(failure.code, "FORMAT_MISMATCH" | "FORMAT_UNAVAILABLE")
            {
                acquisition.remember_direct_youtube_format_miss(candidate, stamp.clone());
            }
            trace.event(
                "direct_youtube_failure",
                "youtube",
                json!({"code":failure.code,"stage":failure.stage,"httpStatus":failure.http_status,"sourcePageUrl":candidate.url,"sourceFingerprint":source_diagnostic_fingerprint(candidate)}),
            );
            if failure.code == "CANCELLED" {
                "Cancelled".to_owned()
            } else {
                "Direct source unavailable".to_owned()
            }
        })?;
        let mut audio = resolved.audio;
        audio.provider_session = Some(stamp.clone());
        if !audio.provider_session_current() {
            return Err("Audio source provider session changed during resolution".to_owned());
        }
        if !explicit_youtube_metadata_matches(track, candidate, &audio, pinned) {
            return Err("Direct source identity rejected".to_owned());
        }
        if pinned {
            record_exact_album_length_mismatch(trace, track, candidate, &audio);
        }
        let audio = validate(audio, cancel.clone(), trace.clone(), opportunity).await?;
        // The parser caps this at both URL expiry and the player response TTL.
        // No direct media URL enters the metadata/access caches in this first experiment.
        if resolved.valid_until_unix_ms - chrono::Utc::now().timestamp_millis() as f64 <= 30_000.0 {
            return Err("Direct source expired".to_owned());
        }
        Ok(audio)
    };
    tokio::pin!(operation);
    let result = tokio::select! {
        biased;
        _ = wait_for_cancellation(cancel.clone()) => Err("Cancelled".to_owned()),
        _ = tokio::time::sleep_until(opportunity.instant()) => Err("Direct source opportunity elapsed".to_owned()),
        result = &mut operation => result,
    };
    trace.event("direct_youtube_end", "youtube", json!({"ok":result.is_ok(),"elapsedMs":started.elapsed().as_millis(),"attemptsUsed":trace.extraction_attempts_used(),"sourcePageUrl":candidate.url,"sourceFingerprint":source_diagnostic_fingerprint(candidate)}));
    if *cancel.borrow() {
        return Err("Cancelled".into());
    }
    if !stamp.is_current() {
        return Err("Audio source provider session changed during resolution".into());
    }
    match result {
        Ok(audio) => Ok(Some(audio)),
        Err(error)
            if error == "Cancelled"
                || error == "Audio source provider session changed during resolution" =>
        {
            Err(error)
        }
        Err(_) if *cancel.borrow() => Err("Cancelled".into()),
        Err(_) if deadline.remaining().is_zero() => Err(PLAYBACK_DEADLINE_MESSAGE.into()),
        Err(_) => Ok(None),
    }
}

async fn try_direct_youtube_mapped(
    acquisition: &AcquisitionManager,
    store: &Store,
    track: &Track,
    settings: &Settings,
    candidate: &Candidate,
    anchors: &VerifiedYoutubeRecordingAnchors,
    cancel: watch::Receiver<bool>,
    trace: &SourceTrace,
    deadline: PlaybackDeadline,
    mapping_deadline: PlaybackDeadline,
) -> Result<Option<acquisition::PreviewAudio>, String> {
    try_direct_youtube_mapped_with_opportunity(
        acquisition,
        candidate,
        anchors,
        cancel,
        trace,
        deadline,
        |deadline| {
            let retry_reserve = mapping_deadline
                .instant()
                .checked_sub(Duration::from_millis(1500))?;
            let until = direct_youtube_opportunity_deadline(deadline)?
                .instant()
                .min(retry_reserve);
            (until > tokio::time::Instant::now()).then_some(PlaybackDeadline::at(until))
        },
        false,
        |id, budget, cancel| async move {
            crate::youtube_direct_experiment::resolve_explicit_aac(&id, budget, cancel).await
        },
        |audio, cancel, trace, deadline| async move {
            let observed_before = candidate
                .source_metadata
                .as_ref()
                .and_then(|metadata| metadata["duration"].as_f64())
                .or(candidate.duration_seconds);
            if let Some(runtime) = audio
                .duration_seconds
                .filter(|runtime| Some(*runtime) != observed_before)
            {
                let mut fresh = candidate.clone();
                fresh.duration_seconds = Some(runtime);
                if let Some(metadata) = fresh.source_metadata.as_mut() {
                    metadata["duration"] = json!(runtime);
                }
                if !policy_matching::cached_direct_allowed(
                    store,
                    track,
                    &fresh,
                    settings.matching_level,
                    settings.flexible_matching,
                ) {
                    return Err("Remembered direct source runtime no longer matches".into());
                }
            }
            acquisition
                .validate_playback_audio_uncached_traced(candidate, audio, cancel, trace, deadline)
                .await
        },
    )
    .await
}

#[cfg(test)]
async fn try_direct_youtube_mapped_with<R, RF, V, VF>(
    acquisition: &AcquisitionManager,
    candidate: &Candidate,
    anchors: &VerifiedYoutubeRecordingAnchors,
    cancel: watch::Receiver<bool>,
    trace: &SourceTrace,
    deadline: PlaybackDeadline,
    resolve: R,
    validate: V,
) -> Result<Option<acquisition::PreviewAudio>, String>
where
    R: FnOnce(String, u64, watch::Receiver<bool>) -> RF,
    RF: std::future::Future<
        Output = Result<
            crate::youtube_direct_experiment::DirectResolved,
            crate::youtube_direct_experiment::DirectFailure,
        >,
    >,
    V: FnOnce(
        acquisition::PreviewAudio,
        watch::Receiver<bool>,
        SourceTrace,
        PlaybackDeadline,
    ) -> VF,
    VF: std::future::Future<Output = Result<acquisition::PreviewAudio, String>>,
{
    try_direct_youtube_mapped_with_opportunity(
        acquisition,
        candidate,
        anchors,
        cancel,
        trace,
        deadline,
        direct_youtube_opportunity_deadline,
        false,
        resolve,
        validate,
    )
    .await
}

async fn try_direct_youtube_mapped_with_opportunity<R, RF, V, VF, D>(
    acquisition: &AcquisitionManager,
    candidate: &Candidate,
    anchors: &VerifiedYoutubeRecordingAnchors,
    cancel: watch::Receiver<bool>,
    trace: &SourceTrace,
    deadline: PlaybackDeadline,
    opportunity_deadline: D,
    recovery: bool,
    resolve: R,
    validate: V,
) -> Result<Option<acquisition::PreviewAudio>, String>
where
    D: FnOnce(PlaybackDeadline) -> Option<PlaybackDeadline>,
    R: FnOnce(String, u64, watch::Receiver<bool>) -> RF,
    RF: std::future::Future<
        Output = Result<
            crate::youtube_direct_experiment::DirectResolved,
            crate::youtube_direct_experiment::DirectFailure,
        >,
    >,
    V: FnOnce(
        acquisition::PreviewAudio,
        watch::Receiver<bool>,
        SourceTrace,
        PlaybackDeadline,
    ) -> VF,
    VF: std::future::Future<Output = Result<acquisition::PreviewAudio, String>>,
{
    if *cancel.borrow() {
        return Err("Cancelled".into());
    }
    let Some(opportunity) = opportunity_deadline(deadline) else {
        trace.event(
            "verified_source_transport_recovery_skipped",
            "youtube",
            json!({"reason":"insufficient_time"}),
        );
        return Ok(None);
    };
    let stamp = acquisition.playback_provider_stamp("youtube")?;
    if !(if recovery {
        trace.try_spend_recovery()
    } else {
        trace.try_spend_extraction_for("youtube")
    }) {
        trace.event(
            "verified_source_transport_recovery_skipped",
            "youtube",
            json!({"reason":"recovery_budget_exhausted"}),
        );
        return Ok(None);
    }
    let started = Instant::now();
    trace.event(
        "mapped_direct_youtube_start",
        "youtube",
        json!({
            "budgetMs":opportunity.remaining().as_millis(),
            "attemptsUsed":trace.extraction_attempts_used(),
            "recoveryAttemptsUsed":trace.recovery_attempts.load(std::sync::atomic::Ordering::Acquire),
            "sourcePageUrl":format!("https://www.youtube.com/watch?v={}", anchors.video_id),"youtubeClient":"visionos","sourceFingerprint":source_diagnostic_fingerprint_parts("youtube", &anchors.video_id)
        }),
    );
    let operation = async {
        let resolved = resolve(
            anchors.video_id.clone(),
            opportunity.remaining().as_millis().min(20_000) as u64,
            cancel.clone(),
        )
        .await
        .map_err(|failure| {
            trace.event(
                "mapped_direct_youtube_failure",
                "youtube",
                json!({
                    "code":failure.code,"stage":failure.stage,"httpStatus":failure.http_status,
                    "sourcePageUrl":format!("https://www.youtube.com/watch?v={}", anchors.video_id),"youtubeClient":"visionos","sourceFingerprint":source_diagnostic_fingerprint_parts("youtube", &anchors.video_id)
                }),
            );
            if failure.code == "CANCELLED" {
                "Cancelled".to_owned()
            } else {
                "Direct source unavailable".to_owned()
            }
        })?;
        let mut audio = resolved.audio;
        if anchors.kind == RecordingProofKind::ExplicitSource
            && audio.selected_format_id.as_deref() != Some("140")
        {
            return Err("Explicit preview transport format changed".into());
        }
        let title_matches = audio.resolved_title.as_deref().is_some_and(|title| {
            valid_anchor_title(title)
                && crate::matching::normalize(title) == crate::matching::normalize(&anchors.title)
        });
        let duration_matches = audio
            .duration_seconds
            .filter(|duration| valid_anchor_duration(*duration))
            .is_some_and(|duration| (duration - anchors.duration_seconds).abs() <= 1.0);
        if resolved.source_channel_id.as_deref() != Some(anchors.channel_id.as_str())
            || audio.resolved_provider_id.as_deref() != Some(anchors.video_id.as_str())
            || !title_matches
            || !duration_matches
        {
            return Err("Remembered direct source identity rejected".to_owned());
        }
        audio.provider_session = Some(stamp.clone());
        if !audio.provider_session_current() {
            return Err("Audio source provider session changed during resolution".to_owned());
        }
        // The direct response contains no structured credits or verified-channel
        // claim. Keep the remembered locator marker out of the resolved result.
        audio.source_metadata = None;
        audio.chapters = None;
        let audio = validate(audio, cancel.clone(), trace.clone(), opportunity).await?;
        if resolved.valid_until_unix_ms - chrono::Utc::now().timestamp_millis() as f64 <= 30_000.0 {
            return Err("Direct source expired".to_owned());
        }
        Ok(audio)
    };
    tokio::pin!(operation);
    let result = tokio::select! {
        biased;
        _ = wait_for_cancellation(cancel.clone()) => Err("Cancelled".to_owned()),
        _ = tokio::time::sleep_until(opportunity.instant()) => Err("Direct source opportunity elapsed".to_owned()),
        result = &mut operation => result,
    };
    trace.event(
        "mapped_direct_youtube_end",
        "youtube",
        json!({
            "ok":result.is_ok(),"elapsedMs":started.elapsed().as_millis(),
            "attemptsUsed":trace.extraction_attempts_used(),
            "recoveryAttemptsUsed":trace.recovery_attempts.load(std::sync::atomic::Ordering::Acquire),
            "sourcePageUrl":format!("https://www.youtube.com/watch?v={}", anchors.video_id),"youtubeClient":"visionos","sourceFingerprint":source_diagnostic_fingerprint_parts("youtube", &anchors.video_id)
        }),
    );
    if *cancel.borrow() {
        return Err("Cancelled".into());
    }
    if !stamp.is_current() {
        return Err("Audio source provider session changed during resolution".into());
    }
    match result {
        Ok(audio) => Ok(Some(audio)),
        Err(error)
            if error == "Cancelled"
                || error == "Audio source provider session changed during resolution" =>
        {
            Err(error)
        }
        Err(_) if *cancel.borrow() => Err("Cancelled".into()),
        Err(_) if deadline.remaining().is_zero() => Err(PLAYBACK_DEADLINE_MESSAGE.into()),
        Err(_) => Ok(None),
    }
}

/// The searched YouTube row that the extraction loop would try first, when
/// it qualifies for a split (identity-only extractor + direct transport) read.
/// Rows of competing editions are left to the ordinary ordered loop.
#[allow(clippy::too_many_arguments)]
fn speculative_split_candidate(
    track: &Track,
    settings: &Settings,
    gate_filtered: &[(Candidate, CandidateGateResult)],
    failed: &[FailedPlaybackCandidate],
    attempted_mapping_id: Option<&str>,
    pinned: bool,
    attempt_limit: usize,
    direct_youtube_allowed: bool,
    deadline: PlaybackDeadline,
    provider: &str,
) -> Option<Candidate> {
    if provider != "youtube"
        || pinned
        || gate_filtered.iter().any(|(_, gate)| {
            gate.shared.relationship == crate::recording_match::MatchRelationship::Alternative
        })
    {
        return None;
    }
    let mut ranked = gate_filtered.to_vec();
    ranked.sort_by_key(|(candidate, path)| {
        policy_matching::priority(track, candidate, *path, settings.matching_level)
    });
    let leading = eligible_after_webview_failure(
        ranked.into_iter().map(|(candidate, _)| candidate),
        failed,
        attempted_mapping_id,
        1,
    )
    .pop()?;
    split_extraction_eligible(
        track,
        &leading,
        settings,
        pinned,
        attempt_limit,
        direct_youtube_allowed,
        deadline,
    )
    .then_some(leading)
}

/// A split read replaces the ordinary extractor run only for a searched,
/// unpinned YouTube row whose identity must be verified, with enough time
/// left for the ordinary extraction if the split is unavailable.
fn split_extraction_eligible(
    track: &Track,
    candidate: &Candidate,
    settings: &Settings,
    pinned: bool,
    attempt_limit: usize,
    direct_youtube_allowed: bool,
    deadline: PlaybackDeadline,
) -> bool {
    !pinned
        && attempt_limit == 2
        && candidate.provider == "youtube"
        && candidate.source.is_none()
        && candidate
            .chapters
            .as_ref()
            .is_none_or(|chapters| chapters.is_empty())
        && track.playback_range.is_none()
        && track.local_path.is_none()
        && direct_youtube_allowed
        && acquisition::uses_managed_ytdlp(&settings.yt_dlp_path)
        && deadline.remaining() > Duration::from_secs(8)
        && candidate
            .id
            .strip_prefix("youtube:")
            .is_some_and(|id| acquisition::youtube_video_id(&candidate.url).as_deref() == Some(id))
}

/// A split read started while the Search gate waits for the bounded Spotify
/// role read. It is consumed only by the identical row; otherwise it is
/// aborted. It never spends extraction budget until it is consumed.
struct SpeculativeSplit {
    candidate_id: String,
    task: Option<tokio::task::JoinHandle<Result<Option<acquisition::PreviewAudio>, String>>>,
}

impl SpeculativeSplit {
    fn start(
        acquisition: &AcquisitionManager,
        settings: &Settings,
        candidate: Candidate,
        cancel: watch::Receiver<bool>,
        trace: &SourceTrace,
        deadline: PlaybackDeadline,
    ) -> Self {
        let acquisition = acquisition.clone();
        let settings = settings.clone();
        let trace = trace.clone();
        let candidate_id = candidate.id.clone();
        trace.event(
            "split_extraction_speculative_start",
            "youtube",
            json!({"sourcePageUrl":candidate.url,"sourceFingerprint":source_diagnostic_fingerprint(&candidate)}),
        );
        let task = tokio::spawn(async move {
            acquisition
                .extract_youtube_split_playback_audio(
                    &candidate, &settings, cancel, trace, deadline,
                )
                .await
        });
        Self {
            candidate_id,
            task: Some(task),
        }
    }

    async fn take_for(
        slot: &mut Option<Self>,
        candidate: &Candidate,
        trace: &SourceTrace,
    ) -> Option<Result<Option<acquisition::PreviewAudio>, String>> {
        let speculative = slot.take()?;
        if speculative.candidate_id != candidate.id {
            trace.event(
                "split_extraction_speculative_discarded",
                "youtube",
                json!({"reason":"different_leading_row"}),
            );
            return None;
        }
        let mut speculative = speculative;
        let task = speculative.task.take()?;
        Some(task.await.unwrap_or(Ok(None)))
    }
}

impl Drop for SpeculativeSplit {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

fn automatic_bandcamp_discovery(
    provider: &str,
    pinned: bool,
    no_selected_candidates: bool,
) -> bool {
    provider == "bandcamp" && !pinned && no_selected_candidates
}

struct OrdinarySearchTask(tokio::task::JoinHandle<Result<Vec<Candidate>, String>>);

impl Drop for OrdinarySearchTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn resolve_serial(
    store: &Store,
    acquisition: &AcquisitionManager,
    track: &Track,
    selected: Option<Candidate>,
    cancel: watch::Receiver<bool>,
    settings: Settings,
    trace: &SourceTrace,
    failed: &[FailedPlaybackCandidate],
    deadline: PlaybackDeadline,
    attempt_limit: usize,
    alias_pass: &AliasResolutionPass,
) -> Result<ResolvedSource, String> {
    if *cancel.borrow() {
        return Err("Cancelled".into());
    }
    let ffmpeg = crate::tools::executable(&settings.ffmpeg_path, "ffmpeg");

    // A registered local asset is the most direct and reliable source, including for clips.
    if let Some(path) = track.local_path.as_deref() {
        let asset = store
            .get_asset_by_path(path)?
            .ok_or("Local audio is not registered in the library")?;
        if !Path::new(path).is_file() {
            return Err("Downloaded audio file is missing".into());
        }
        let approximate_excerpt = asset.track.provenance["automaticExcerpt"].is_object();
        let local_matching = store.local_alternative_notice(&asset, track).ok().flatten();
        let duration =
            resolved_registered_local_duration(track, &asset.track, asset.duration_seconds);
        return Ok(ResolvedSource {
            origin: ResolvedSourceOrigin::Existing,
            source: AudioSource {
                input: path.to_owned(),
                ffmpeg,
                headers: vec![],
                decoder_hint: asset.final_codec.eq_ignore_ascii_case("opus").then(|| {
                    AudioSourceDecoderHint {
                        mime_type: None,
                        codec: Some("opus".into()),
                        duration_seconds: duration,
                        content_length: None,
                        has_video: false,
                        decode_policy: crate::native_output::AudioSourceDecodePolicy::Automatic,
                        decoder_fingerprint: None,
                    }
                }),

                cenc: None,
            },
            candidate: None,
            quality: json!({
                "assetId": asset.id,
                "matching": local_matching,
                "hash": asset.hash,
                "codec": asset.final_codec,
                "bitrateKbps": asset.final_bitrate,
                "bitrateOrigin": asset.bitrate_origin,
                "sampleRate": asset.sample_rate,
                "channels": asset.channels,
                "bitDepth": asset.bit_depth,
                "durationSeconds": asset.duration_seconds,
                "sizeBytes": asset.size_bytes,
                "sourceKind": if approximate_excerpt { "approximateAlbumExcerpt" } else { "localAsset" },
                "approximateExcerpt": asset.track.provenance["automaticExcerpt"]
            }),
            station: None,
            duration,
        });
    }

    if track.provider == "radio" && selected.is_none() {
        let station_id = track.provenance["stationId"]
            .as_str()
            .unwrap_or(&track.provider_id);
        let station = get_radio_stations_saved(store)?
            .into_iter()
            .find(|station| station.id == station_id)
            .ok_or("Radio station no longer exists")?;
        return Ok(ResolvedSource {
            origin: ResolvedSourceOrigin::Existing,
            source: AudioSource {
                input: station.stream_url.clone(),
                ffmpeg,
                headers: vec![],
                decoder_hint: None,

                cenc: None,
            },
            candidate: None,
            quality: json!({
                "codec": station.codec,
                "bitrateKbps": station.bitrate_kbps
            }),
            station: Some(station),
            duration: None,
        });
    }

    let exact_bandcamp = selected.is_none() && exact_bandcamp_artist_release_selection(track);
    let pinned = !trace.recorded_acquisition_attempt
        && (exact_youtube_music_selection(track)
            || exact_bandcamp
            || source_resolution_is_pinned(track, selected.is_some(), &settings, true));
    let linked = if exact_bandcamp {
        if !acquisition.bandcamp_playback_enabled() {
            trace.event(
                "provider_skipped",
                "bandcamp",
                json!({"reason":"bandcamp_playback_disabled"}),
            );
            return Err("Bandcamp playback is disabled".into());
        }
        let mut candidate = linked_candidate_with_bandcamp(track, true)
            .ok_or("Exact Bandcamp source is unavailable")?;
        candidate.id = track.id.clone();
        if candidate_failed(&candidate, failed) {
            return Err("Exact Bandcamp source is unavailable".into());
        }
        Some(candidate)
    } else if alias_pass.retry || (overrides_import_url(track, &settings) && selected.is_none()) {
        None
    } else {
        linked_candidate_for_resolution(track, failed, &settings, pinned)
    };
    let cache_started = Instant::now();
    let mut verified_artist_aliases = if pinned {
        crate::artist_credit_aliases::VerifiedPlaybackArtistAliases::default()
    } else if trace.catalog_duration_enriched {
        crate::artist_credit_aliases::VerifiedPlaybackArtistAliases::from_catalog_recording_variants(
            track,
            &trace.catalog_artist_variants,
        )
    } else {
        crate::artist_credit_aliases::cached_verified_playback_artist_aliases(store, track)
    };
    trace.event("alias_cache_lookup_end", &track.provider, json!({"durationMs":cache_started.elapsed().as_secs_f64()*1000.0,"aliases":verified_artist_aliases.tracks().len(),"verifiedCreditSets":verified_artist_aliases.has_verified_credit_sets()}));
    let alternate_search_artists = verified_artist_aliases.search_artist_candidates();
    let trace_with_search_titles = trace
        .with_occurrence_search_titles(track, verified_artist_aliases.release_runtime_variants());
    let trace = &trace_with_search_titles;
    let mut candidates = Vec::new();
    let selected_candidate_present = selected.is_some();
    if let Some(candidate) = selected.or(linked) {
        candidates.push(candidate);
    }

    let primary = match settings.preferred_streaming_source.as_str() {
        "youtube" | "soundcloud" | "monochrome" | "bandcamp" => {
            settings.preferred_streaming_source.as_str()
        }
        _ => "youtube",
    };
    let mut providers = if pinned || trace.recorded_acquisition_attempt {
        // A selected source owns this request; trace and retry its actual provider.
        vec![candidates
            .first()
            .map(|candidate| candidate.provider.clone())
            .unwrap_or_else(|| primary.to_owned())]
    } else {
        vec![primary.to_owned()]
    };
    if !pinned && !trace.recorded_acquisition_attempt {
        providers.extend(crate::source_fallback::provider_order(
            primary,
            settings.streaming_fallback_enabled,
            &settings.streaming_fallback_sources,
            false,
        ));
    }

    use crate::bandcamp_fallback::LinkedAlbumLookup;
    let bandcamp_eligible = !selected_candidate_present
        && crate::bandcamp_fallback::eligible_in_order(track, &settings, pinned, attempt_limit);
    // A provider that cannot attempt this recording must not reserve part of
    // the startup deadline. An explicit or linked Bandcamp page still gets
    // its existing opportunity independently of discovery eligibility.
    if !pinned
        && !bandcamp_eligible
        && candidates
            .iter()
            .all(|candidate| candidate.provider != "bandcamp")
    {
        let prior_count = providers.len();
        providers.retain(|provider| provider != "bandcamp");
        if providers.len() != prior_count {
            trace.event(
                "provider_skipped",
                "bandcamp",
                json!({"reason":"ordered_fallback_ineligible"}),
            );
        }
    }
    let mut linked_album_lookup = LinkedAlbumLookup::Inline;
    if bandcamp_eligible && crate::bandcamp_fallback::has_exact_linked_album_reference(track) {
        if let Some(position) = providers.iter().position(|provider| provider == "bandcamp") {
            linked_album_lookup = if !trace.claim_bandcamp_linked_album_lookup() {
                LinkedAlbumLookup::AlreadyAttempted
            } else if position > 0 {
                trace.event(
                    "bandcamp_linked_album_lookahead_start",
                    "bandcamp",
                    json!({}),
                );
                LinkedAlbumLookup::prefetch(
                    acquisition.alias_store(),
                    track.clone(),
                    cancel.clone(),
                    deadline,
                )
            } else {
                LinkedAlbumLookup::Inline
            };
        }
    }

    let mut failures = SerialResolutionFailures {
        had_results: !candidates.is_empty(),
        ..Default::default()
    };
    let mut tried_linked = false;
    let mut transient_retry_attempted = false;
    #[cfg(feature = "playback-early-candidate-experiment")]
    let mut early_candidate_attempt: Option<EarlyCandidateAttempt> = None;
    // An enriched duration belongs to its independent catalog proof, not the
    // saved row's fingerprint. Do not publish or consume a crosswalk under a
    // silently changed recording identity.
    let mapping_fingerprint = if pinned || trace.lastfm_catalog_retrieval_query().is_some() {
        // A catalog-derived Last.fm query must never create or consume a
        // verified locator in this retry.
        None
    } else {
        policy_matching::request_fingerprint_with_options(
            track,
            settings.matching_level,
            settings.flexible_matching,
        )
    };
    let global_attempt_cap = attempt_limit == 1;
    let mut alternative_version_history = AlternativeVersionHistory::default();
    let mut total_candidate_attempts = if alias_pass.retry {
        alias_pass.total_used()
    } else {
        0
    };
    let multiple_providers = providers.len() > 1;
    let provider_count = providers.len();
    'providers: for (provider_index, provider) in providers.into_iter().enumerate() {
        // Preserve the configured order's priority. Equal division gave a cold
        // extractor less time than it needed even when useful rescue time remained.
        // Later providers retain bounded opportunities under the same deadline.
        let deadline = if pinned {
            deadline
        } else {
            PlaybackDeadline::at(deadline.cap(provider_opportunity_budget(
                deadline.remaining(),
                provider_count - provider_index,
            )))
        };
        if global_attempt_cap && total_candidate_attempts >= attempt_limit {
            break;
        }
        trace.event("provider_start", &provider, json!({"pinned":pinned}));
        // An explicit Bandcamp page is already selected. Discovery eligibility
        // deliberately rejects pinned requests and must not intercept that path.
        if automatic_bandcamp_discovery(&provider, pinned, candidates.is_empty()) {
            if !bandcamp_eligible {
                trace.event(
                    "provider_skipped",
                    "bandcamp",
                    json!({"reason":"ordered_fallback_ineligible"}),
                );
                continue;
            }
            let started = Instant::now();
            let result = Box::pin(crate::bandcamp_fallback::resolve_with_linked_album_lookup(
                store,
                acquisition,
                track,
                &settings,
                cancel.clone(),
                trace.clone(),
                deadline,
                failed,
                false,
                std::mem::replace(
                    &mut linked_album_lookup,
                    LinkedAlbumLookup::AlreadyAttempted,
                ),
            ))
            .await;
            trace.event(
                "bandcamp_fallback_end",
                "bandcamp",
                json!({"accepted":result.is_ok(),"elapsedMs":started.elapsed().as_millis()}),
            );
            match result {
                Ok(source) => return Ok(source),
                Err(error) if error == "Cancelled" || *cancel.borrow() => {
                    return Err("Cancelled".into())
                }
                Err(error) => {
                    failures.record(error);
                    continue;
                }
            }
        }
        // The lossless resolver path is opt-in through an injected service and
        // runs only for the user's preferred Monochrome source. It never
        // replaces a selected/pinned candidate or consumes extra fallback
        // attempts; absent auth/service preserves the legacy route.
        if provider == "monochrome"
            && !pinned
            && settings.preferred_streaming_source == "monochrome"
            && candidates.is_empty()
        {
            if let Some(service) = acquisition.monochrome_playback_service() {
                let started = Instant::now();
                let assess = |candidate: &Candidate| {
                    monochrome_resolver_assessment(store, &settings, track, candidate)
                };
                match service
                    .resolve(
                        track,
                        settings.matching_level,
                        &assess,
                        ffmpeg.clone(),
                        trace.webview_generation.unwrap_or_default(),
                        deadline,
                        cancel.clone(),
                    )
                    .await
                {
                    Ok(Some(resolved)) => {
                        let same_candidate = resolved.candidate.provider == "monochrome"
                            && resolved
                                .candidate
                                .source_metadata
                                .as_ref()
                                .is_some_and(|metadata| {
                                    metadata.get("resolverSource").and_then(Value::as_str)
                                        == resolved.quality.get("source").and_then(Value::as_str)
                                });
                        if same_candidate {
                            trace.event(
                                "monochrome_resolver_end",
                                "monochrome",
                                json!({"ok":true,"elapsedMs":started.elapsed().as_millis(),"quality":resolved.quality}),
                            );
                            return Ok(ResolvedSource {
                                origin: ResolvedSourceOrigin::Existing,
                                duration: resolved.duration,
                                source: resolved.source,
                                candidate: Some(resolved.candidate),
                                quality: resolved.quality,
                                station: None,
                            });
                        }
                        trace.event(
                            "monochrome_resolver_end",
                            "monochrome",
                            json!({"ok":false,"elapsedMs":started.elapsed().as_millis(),"reason":"source_binding_mismatch"}),
                        );
                    }
                    Ok(None) => trace.event(
                        "monochrome_resolver_end",
                        "monochrome",
                        json!({"ok":false,"elapsedMs":started.elapsed().as_millis(),"reason":"unsupported_or_unmatched"}),
                    ),
                    Err(crate::monochrome_playback::MonochromePlaybackFailure::Cancelled) => {
                        return Err("Cancelled".into())
                    }
                    Err(error) => trace.event(
                        "monochrome_resolver_end",
                        "monochrome",
                        json!({"ok":false,"elapsedMs":started.elapsed().as_millis(),"reason":error.code()}),
                    ),
                }
            }
        }
        // A rate-limited service cannot supply even a remembered/static URL.
        // Skip it without spending the remaining foreground attempt, while
        // preserving an explicit source's provider-only scope.
        if provider == "monochrome" {
            if let Err(error) =
                crate::monochrome::Client::new().and_then(|client| client.check_cooldown())
            {
                failures.record(error);
                trace.event("provider_cooldown", &provider, json!({"rateLimited":true}));
                continue;
            }
        }
        if *cancel.borrow() {
            return Err("Cancelled".into());
        }
        let mut attempted_mapping_id: Option<String> = None;
        let mut provider_attempt_count = if alias_pass.retry {
            alias_pass.used(&provider)
        } else {
            0
        };
        if alias_pass.retry {
            let _ = trace.await_spotify_track_role_context(track).await;
            let collected = alias_pass.collected(&provider);
            for candidate in &collected {
                include_candidate_aliases(&mut verified_artist_aliases, track, candidate, None);
            }
            let mut ranked = collected
                .into_iter()
                .filter_map(|candidate| {
                    let path = policy_matching::evaluate_with_trace_and_options(
                        track,
                        verified_artist_aliases.tracks(),
                        verified_artist_aliases.isrc_enriched(),
                        verified_artist_aliases.verified_recording_isrc(),
                        &candidate,
                        settings.matching_level,
                        store,
                        settings.flexible_matching,
                        trace,
                    );
                    path.accepted().then_some((candidate, path))
                })
                .collect::<Vec<_>>();
            if let Some(competition) = alternative_version_history.observe(&ranked) {
                trace.event(
                    "candidate_gate_ambiguous_versions",
                    &provider,
                    json!({"versionSignatures":competition.version_signatures,"candidateIds":competition.candidate_ids,"decision":"inspect","reason":"distinct_semantic_versions"}),
                );
                failures.had_results = true;
                failures.record(SOURCE_COMPETING_VERSIONS.to_owned());
                ranked.retain(|(_, gate)| {
                    gate.shared.relationship
                        != crate::recording_match::MatchRelationship::Alternative
                });
            }
            ranked.sort_by_key(|(candidate, path)| {
                policy_matching::priority(track, candidate, *path, settings.matching_level)
            });
            candidates = eligible_after_webview_failure(
                ranked.into_iter().map(|(candidate, _)| candidate),
                failed,
                None,
                remaining_candidate_attempts(
                    attempt_limit,
                    total_candidate_attempts,
                    global_attempt_cap,
                    provider_attempt_count,
                ),
            );
        }
        if alias_pass.retry
            && candidates.is_empty()
            && provider_attempt_count < attempt_limit
            && alias_pass
                .spare_queries
                .lock()
                .ok()
                .and_then(|mut queries| queries.remove(&provider))
                .unwrap_or(false)
        {
            if let Some(alternate) = alternate_search_artists.iter().find(|artist| {
                crate::matching::normalize(artist) != crate::matching::normalize(&track.artist)
            }) {
                let mut query_track = track.clone();
                query_track.artist = alternate.clone();
                trace.event(
                    "alias_search_start",
                    &provider,
                    json!({"remainingQuerySlots":1}),
                );
                match acquisition
                    .prefetch_playback_candidates_cancelled_traced(
                        &query_track,
                        &[],
                        std::slice::from_ref(&provider),
                        &settings,
                        cancel.clone(),
                        deadline,
                        trace.clone().with_event_provider(&provider),
                    )
                    .await
                {
                    Ok(found) => {
                        let _ = trace.await_spotify_track_role_context(track).await;
                        for candidate in &found {
                            include_candidate_aliases(
                                &mut verified_artist_aliases,
                                track,
                                candidate,
                                None,
                            );
                        }
                        let mut ranked = found
                            .into_iter()
                            .filter_map(|candidate| {
                                let gate = policy_matching::evaluate_with_trace_and_options(
                                    track,
                                    verified_artist_aliases.tracks(),
                                    verified_artist_aliases.isrc_enriched(),
                                    verified_artist_aliases.verified_recording_isrc(),
                                    &candidate,
                                    settings.matching_level,
                                    store,
                                    settings.flexible_matching,
                                    trace,
                                );
                                gate.accepted().then_some((candidate, gate))
                            })
                            .collect::<Vec<_>>();
                        if let Some(competition) = alternative_version_history.observe(&ranked) {
                            trace.event(
                                "candidate_gate_ambiguous_versions",
                                &provider,
                                json!({"versionSignatures":competition.version_signatures,"candidateIds":competition.candidate_ids,"decision":"inspect","reason":"distinct_semantic_versions"}),
                            );
                            failures.had_results = true;
                            failures.record(SOURCE_COMPETING_VERSIONS.to_owned());
                            ranked.retain(|(_, gate)| {
                                gate.shared.relationship
                                    != crate::recording_match::MatchRelationship::Alternative
                            });
                        }
                        ranked.sort_by_key(|(candidate, gate)| {
                            policy_matching::priority(
                                track,
                                candidate,
                                *gate,
                                settings.matching_level,
                            )
                        });
                        candidates = eligible_after_webview_failure(
                            ranked.into_iter().map(|(candidate, _)| candidate),
                            failed,
                            None,
                            remaining_candidate_attempts(
                                attempt_limit,
                                total_candidate_attempts,
                                global_attempt_cap,
                                provider_attempt_count,
                            ),
                        );
                    }
                    Err(error) if *cancel.borrow() || error == "Cancelled" => {
                        return Err("Cancelled".into());
                    }
                    Err(error) => {
                        failures.record(error);
                    }
                }
            }
        }
        if candidates.is_empty()
            && !pinned
            && !alias_pass.retry
            && (!global_attempt_cap || total_candidate_attempts < attempt_limit)
        {
            if let Some(fingerprint) = mapping_fingerprint.as_ref() {
                if let Ok(Some(mapping)) = store
                    .verified_playback_source(&track.id, fingerprint, &provider)
                    .map(|current| {
                        current.or_else(|| {
                            policy_matching::locator_with_options(
                                store,
                                track,
                                fingerprint,
                                &provider,
                                settings.matching_level,
                                settings.flexible_matching,
                            )
                        })
                    })
                    .and_then(|current| {
                        if current.is_some() {
                            Ok(current)
                        } else if let Some(legacy) = recording_identity_fingerprint(track) {
                            store.verified_playback_source(&track.id, &legacy, &provider)
                        } else {
                            Ok(None)
                        }
                    })
                {
                    if let Some(mut candidate) = remembered_for_request(track, &mapping, failed) {
                        policy_matching::restore_evidence(
                            store,
                            track,
                            &mut candidate,
                            settings.matching_level,
                        );
                        trace.event("mapping_resolve_start", &provider, json!({}));
                        // A dead remembered source must leave time to verify a
                        // different candidate in the same provider.
                        let mapping_deadline = if attempt_limit > 1 {
                            PlaybackDeadline::at(deadline.cap(Duration::from_millis(3500)))
                        } else {
                            deadline
                        };
                        attempted_mapping_id = Some(candidate.id.clone());
                        provider_attempt_count = 1;
                        total_candidate_attempts += 1;
                        alias_pass.attempted(&provider);
                        include_candidate_aliases(
                            &mut verified_artist_aliases,
                            track,
                            &candidate,
                            None,
                        );
                        if direct_youtube_enabled()
                            && policy_matching::cached_direct_allowed(
                                store,
                                track,
                                &candidate,
                                settings.matching_level,
                                settings.flexible_matching,
                            )
                            && acquisition::uses_managed_ytdlp(&settings.yt_dlp_path)
                            && direct_youtube_foreground_context(trace)
                            && trace.extraction_attempts_used() == 0
                        {
                            if let Some(anchors) = direct_youtube_mapped_anchors(
                                track,
                                &candidate,
                                mapping.verification_proof.as_ref(),
                                attempt_limit,
                            ) {
                                if let Some(audio) = try_direct_youtube_mapped(
                                    acquisition,
                                    store,
                                    track,
                                    &settings,
                                    &candidate,
                                    &anchors,
                                    cancel.clone(),
                                    trace,
                                    deadline,
                                    mapping_deadline,
                                )
                                .await?
                                {
                                    candidate.chapters = None;
                                    if let Some(title) = audio.resolved_title.as_ref() {
                                        candidate.title = title.clone();
                                    }
                                    candidate.duration_seconds = audio.duration_seconds;
                                    let duration = audio.duration_seconds;
                                    let quality = preview_audio_quality(&audio);
                                    trace.event(
                                        "mapping_resolve_end",
                                        &provider,
                                        json!({"ok":true,"direct":true}),
                                    );
                                    return Ok(ResolvedSource {
                                        origin: ResolvedSourceOrigin::DirectYoutube,
                                        source: AudioSource {
                                            input: audio.url,
                                            ffmpeg: crate::tools::executable(
                                                &settings.ffmpeg_path,
                                                "ffmpeg",
                                            ),
                                            headers: audio.headers,
                                            decoder_hint: Some(AudioSourceDecoderHint {
                                                mime_type: Some(audio.mime_type),
                                                codec: audio.codec,
                                                duration_seconds: audio.duration_seconds,
                                                content_length: audio.expected_content_length,
                                                has_video: audio.selected_format_has_video,
                                                decode_policy: crate::native_output::AudioSourceDecodePolicy::Automatic,
                                                decoder_fingerprint: None,
                                            }),

                                            cenc: None,
                                        },
                                        quality,
                                        candidate: Some(candidate),
                                        station: None,
                                        duration,
                                    });
                                }
                            }
                        }
                        let mapped_source = tokio::time::timeout_at(
                            mapping_deadline.instant(),
                            try_verified_candidate(
                                store,
                                acquisition,
                                track,
                                &verified_artist_aliases,
                                candidate.clone(),
                                &settings,
                                cancel.clone(),
                                Some(fingerprint),
                                trace,
                                mapping_deadline,
                                attempt_limit,
                                None,
                            ),
                        )
                        .await
                        .unwrap_or_else(|_| Err(PLAYBACK_DEADLINE_MESSAGE.to_owned()));
                        match mapped_source {
                            Ok(source) => {
                                trace.event("mapping_resolve_end", &provider, json!({"ok":true}));
                                return Ok(source);
                            }
                            Err(error) if *cancel.borrow() || error == "Cancelled" => {
                                return Err("Cancelled".into());
                            }
                            Err(error) if is_definitive_source_failure(&error) => {
                                trace.event(
                                    "mapping_resolve_end",
                                    &provider,
                                    json!({"ok":false,"definitive":true}),
                                );
                                policy_matching::invalidate_locator(
                                    store,
                                    track,
                                    fingerprint,
                                    &provider,
                                    &mapping.provider_id,
                                );
                                let _ = store.invalidate_verified_playback_source(
                                    &track.id,
                                    fingerprint,
                                    &provider,
                                    mapping.provider_id.as_str(),
                                );
                                trace.note_source_failure(&provider, &error, pinned);
                                failures.record(error);
                            }
                            Err(error) => {
                                trace.event(
                                    "mapping_resolve_end",
                                    &provider,
                                    json!({"ok":false,"definitive":false}),
                                );
                                // Preserve the mapping on transient failures while allowing
                                // normal source fallback within this provider to proceed.
                                trace.note_source_failure(&provider, &error, pinned);
                                failures.record(error);
                            }
                        }
                    } else if remembered_candidate(track, &mapping).is_none() {
                        policy_matching::invalidate_locator(
                            store,
                            track,
                            fingerprint,
                            &provider,
                            &mapping.provider_id,
                        );
                        let _ = store.invalidate_verified_playback_source(
                            &track.id,
                            fingerprint,
                            &provider,
                            &mapping.provider_id,
                        );
                    }
                }
            }
        }
        let mut parallel_search: Option<(Instant, OrdinarySearchTask)> = None;
        if provider == "youtube"
            && candidates.is_empty()
            && !pinned
            && !alias_pass.retry
            && attempt_limit > 1
            && total_candidate_attempts == 0
            && trace.extraction_attempts_used() == 0
            && trace.can_spend_extraction_for("youtube")
            && deadline.remaining() >= Duration::from_secs(12)
        {
            if let Some((recording, fingerprint)) = trace
                .isrc_crosswalk
                .as_deref()
                .zip(mapping_fingerprint.as_deref())
            {
                if !failed_unlocked_audio_search_candidate(track, &provider, failed) {
                    let acquisition = acquisition.clone();
                    let track = track.clone();
                    let artists = alternate_search_artists.clone();
                    let provider = provider.clone();
                    let settings = settings.clone();
                    let cancel = cancel.clone();
                    let search_trace = trace.clone().with_event_provider(&provider);
                    trace.event(
                        "search_start",
                        &provider,
                        json!({"overlapsReleaseLookup":true}),
                    );
                    parallel_search = Some((
                        Instant::now(),
                        OrdinarySearchTask(tokio::spawn(async move {
                            acquisition
                                .prefetch_playback_candidates_cancelled_traced(
                                    &track,
                                    &artists,
                                    &[provider],
                                    &settings,
                                    cancel,
                                    deadline,
                                    search_trace,
                                )
                                .await
                        })),
                    ));
                }
                let start = Instant::now();
                let lookup_deadline =
                    PlaybackDeadline::at(deadline.cap(Duration::from_millis(2500)));
                let release = tokio::select! {
                    biased;
                    _ = wait_for_cancellation(cancel.clone()) => return Err("Cancelled".into()),
                    result = tokio::time::timeout_at(
                        lookup_deadline.instant(),
                        ExactYoutubeRelease::find(acquisition.alias_store(), track, recording, trace.release_recovery_nomination, cancel.clone(), lookup_deadline),
                    ) => result.unwrap_or(Err("timeout")),
                };
                trace.event(
                    "isrc_release_lookup",
                    "youtube",
                    json!({"releaseLookupOutcome":release.as_ref().map_or_else(|reason| *reason, |_| "found"),"durationMs":start.elapsed().as_millis()}),
                );
                if let Ok(release) = release {
                    let candidate = release.candidate(track);
                    if !candidate_failed(&candidate, failed) {
                        let attempt_deadline =
                            PlaybackDeadline::at(deadline.cap(Duration::from_secs(4)));
                        total_candidate_attempts += 1;
                        provider_attempt_count += 1;
                        alias_pass.attempted(&provider);
                        let result = tokio::time::timeout_at(
                            attempt_deadline.instant(),
                            try_verified_candidate(
                                store,
                                acquisition,
                                track,
                                &verified_artist_aliases,
                                candidate.clone(),
                                &settings,
                                cancel.clone(),
                                Some(fingerprint),
                                trace,
                                attempt_deadline,
                                1,
                                Some(&release),
                            ),
                        )
                        .await;
                        trace.event(
                            "isrc_release_verification",
                            "youtube",
                            json!({"ok":result.as_ref().is_ok_and(Result::is_ok)}),
                        );
                        match result {
                            Ok(Ok(source)) => return Ok(source),
                            _ if *cancel.borrow() => return Err("Cancelled".into()),
                            Ok(Err(error)) if error == "Cancelled" => return Err(error),
                            Ok(Err(error)) => failures.record(error),
                            Err(_) => {}
                        }
                    }
                }
            }
        }
        let mut speculative_split: Option<SpeculativeSplit> = None;
        if candidates.is_empty()
            && !pinned
            && !alias_pass.retry
            && (!global_attempt_cap || total_candidate_attempts < attempt_limit)
        {
            let provider_search_started = parallel_search.as_ref().map_or_else(
                || {
                    trace.event("search_start", &provider, json!({}));
                    Instant::now()
                },
                |(started, _)| *started,
            );
            if provider == "youtube" {
                if let Some(support) = crate::youtube_support::global() {
                    let search_cancel = cancel.clone();
                    // Start the local helper while search is in flight. Extraction
                    // still waits for the usual readiness check before using it.
                    tokio::spawn(async move {
                        tokio::select! {
                            biased;
                            _ = wait_for_cancellation(search_cancel) => {}
                            _ = tokio::time::sleep_until(deadline.instant()) => {}
                            _ = support.ensure_provider() => {}
                        }
                    });
                }
            }
            let recover_failed_audio_candidate =
                failed_unlocked_audio_search_candidate(track, &provider, failed);
            #[cfg(feature = "playback-early-candidate-experiment")]
            let early_enabled = total_candidate_attempts == 0
                && provider_attempt_count == 0
                && early_candidate_experiment_enabled(
                    track,
                    pinned,
                    &settings,
                    attempt_limit,
                    deadline,
                );
            #[cfg(feature = "playback-early-candidate-experiment")]
            let search_result = if let Some((_, search)) = parallel_search.as_mut() {
                (&mut search.0)
                    .await
                    .unwrap_or_else(|_| Err("Parallel YouTube search stopped".into()))
                    .map(|found| (found, None::<()>))
            } else if recover_failed_audio_candidate {
                acquisition
                    .prefetch_playback_candidates_after_audio_candidate_failure_traced(
                        track,
                        &alternate_search_artists,
                        &provider,
                        &settings,
                        cancel.clone(),
                        deadline,
                        trace.clone(),
                    )
                    .await
                    .map(|found| (found, None::<()>))
            } else if early_enabled {
                prefetch_with_early_candidate_experiment(
                    acquisition,
                    track,
                    &alternate_search_artists,
                    &provider,
                    &settings,
                    cancel.clone(),
                    deadline,
                    trace,
                    &mut verified_artist_aliases,
                    failed,
                )
                .await
                .map(|(found, early)| {
                    if let Some(early) = early {
                        total_candidate_attempts += 1;
                        provider_attempt_count += 1;
                        alias_pass.attempted(&provider);
                        early_candidate_attempt = Some(early);
                    }
                    (found, None::<()>)
                })
            } else {
                acquisition
                    .prefetch_playback_candidates_cancelled_traced(
                        track,
                        &alternate_search_artists,
                        std::slice::from_ref(&provider),
                        &settings,
                        cancel.clone(),
                        deadline,
                        trace.clone().with_event_provider(&provider),
                    )
                    .await
                    .map(|found| (found, None::<()>))
            };
            #[cfg(not(feature = "playback-early-candidate-experiment"))]
            let search_result = if let Some((_, search)) = parallel_search.as_mut() {
                (&mut search.0)
                    .await
                    .unwrap_or_else(|_| Err("Parallel YouTube search stopped".into()))
                    .map(|found| (found, None::<()>))
            } else if recover_failed_audio_candidate {
                acquisition
                    .prefetch_playback_candidates_after_audio_candidate_failure_traced(
                        track,
                        &alternate_search_artists,
                        &provider,
                        &settings,
                        cancel.clone(),
                        deadline,
                        trace.clone(),
                    )
                    .await
                    .map(|found| (found, None::<()>))
            } else {
                acquisition
                    .prefetch_playback_candidates_cancelled_traced(
                        track,
                        &alternate_search_artists,
                        std::slice::from_ref(&provider),
                        &settings,
                        cancel.clone(),
                        deadline,
                        trace.clone().with_event_provider(&provider),
                    )
                    .await
                    .map(|found| (found, None::<()>))
            };
            let found = match search_result {
                Ok(found) => found,
                Err(error) if *cancel.borrow() || error == "Cancelled" => {
                    return Err("Cancelled".into());
                }
                Err(error) => {
                    trace.event("search_end", &provider, json!({"ok":false}));
                    trace.record_provider_attempt(
                        &provider,
                        &error,
                        crate::playback_failure::FailureStage::Resolver,
                        crate::playback_failure::ProviderAttemptPhase::Search,
                        Some(
                            provider_search_started
                                .elapsed()
                                .as_millis()
                                .min(u64::MAX as u128) as u64,
                        ),
                    );
                    failures.record(error);
                    continue;
                }
            };
            #[cfg(feature = "playback-early-candidate-experiment")]
            let mut found = found.0;
            #[cfg(not(feature = "playback-early-candidate-experiment"))]
            let mut found = found.0;
            trace.event(
                "search_end",
                &provider,
                json!({"ok":true,"found":found.len()}),
            );
            failures.had_results |= !found.is_empty();
            if found.is_empty() {
                alias_pass
                    .empty_search
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            }
            let spare = !(provider == "youtube" && track.duration_seconds.is_none())
                && alternate_search_artists.is_empty()
                && trace.verified_search_titles().is_empty()
                && track
                    .version
                    .as_deref()
                    .is_none_or(|version| version.trim().is_empty());
            if let Ok(mut queries) = alias_pass.spare_queries.lock() {
                queries.insert(provider.clone(), spare);
            }

            for candidate in &found {
                include_candidate_aliases(&mut verified_artist_aliases, track, candidate, None);
            }
            // Score the rows before waiting for the Spotify role read, and start
            // the leading row's same-ID identity/transport reads meanwhile. The
            // role read keeps its bounded wait; when it lands within that window
            // the rows are scored again, exactly as if scoring had waited for it.
            let role_context_at_first_score = trace.spotify_track_role_context(track).is_some();
            let role_pending_at_first_score = trace.spotify_track_role_pending();
            let unscored = role_pending_at_first_score.then(|| found.clone());
            let evaluate_gate = |mut found: Vec<Candidate>| {
                let mut gate_evidence = CandidateGateEvidence::new_if_trace_enabled(&trace);
                for candidate in &mut found {
                    rescore_candidate_with_verified_aliases(
                        track,
                        verified_artist_aliases.tracks(),
                        verified_artist_aliases.isrc_enriched(),
                        candidate,
                    );
                }
                let mut alias_rejections = Vec::new();
                let gate_filtered = found
                    .into_iter()
                    .filter_map(|candidate| {
                        let (path, shared_diagnostic) = if gate_evidence.is_some() {
                            let (path, diagnostic) =
                                policy_matching::evaluate_with_diagnostics_trace_and_options(
                                    track,
                                    verified_artist_aliases.tracks(),
                                    verified_artist_aliases.isrc_enriched(),
                                    verified_artist_aliases.verified_recording_isrc(),
                                    &candidate,
                                    settings.matching_level,
                                    store,
                                    settings.flexible_matching,
                                    trace,
                                );
                            (path, Some(diagnostic))
                        } else {
                            (
                                policy_matching::evaluate_with_trace_and_options(
                                    track,
                                    verified_artist_aliases.tracks(),
                                    verified_artist_aliases.isrc_enriched(),
                                    verified_artist_aliases.verified_recording_isrc(),
                                    &candidate,
                                    settings.matching_level,
                                    store,
                                    settings.flexible_matching,
                                    trace,
                                ),
                                None,
                            )
                        };
                        if let (Some(evidence), Some(diagnostic)) =
                            (gate_evidence.as_mut(), shared_diagnostic.as_ref())
                        {
                            evidence.observe_with_proofs(
                                track,
                                verified_artist_aliases.tracks(),
                                verified_artist_aliases.isrc_enriched(),
                                &candidate,
                                path.path,
                                Some(diagnostic),
                            );
                        }
                        if !trace.catalog_duration_enriched
                            && !path.accepted()
                            && plausible_artist_alias_block(track, &candidate)
                        {
                            alias_rejections.push(candidate.clone());
                        }
                        path.accepted().then_some((candidate, path))
                    })
                    .collect::<Vec<_>>();
                (gate_evidence, gate_filtered, alias_rejections)
            };
            let (mut gate_evidence, mut gate_filtered, mut alias_rejections) = evaluate_gate(found);
            if role_pending_at_first_score {
                if let Some(leading) = speculative_split_candidate(
                    track,
                    &settings,
                    &gate_filtered,
                    failed,
                    attempted_mapping_id.as_deref(),
                    pinned,
                    attempt_limit,
                    direct_youtube_enabled(),
                    deadline,
                    &provider,
                ) {
                    speculative_split = Some(SpeculativeSplit::start(
                        acquisition,
                        &settings,
                        leading,
                        cancel.clone(),
                        trace,
                        deadline,
                    ));
                }
                let role = trace.await_spotify_track_role_context(track).await;
                if role.is_some() && !role_context_at_first_score {
                    trace.event(
                        "candidate_gate_rescored",
                        &provider,
                        json!({"reason":"spotify_role_context_arrived"}),
                    );
                    (gate_evidence, gate_filtered, alias_rejections) =
                        evaluate_gate(unscored.unwrap_or_default());
                }
            } else {
                let _ = trace.await_spotify_track_role_context(track).await;
            }
            for candidate in &alias_rejections {
                alias_pass.remember(candidate);
            }
            if let Some(competition) = alternative_version_history.observe(&gate_filtered) {
                trace.event(
                    "candidate_gate_ambiguous_versions",
                    &provider,
                    json!({"versionSignatures":competition.version_signatures,"candidateIds":competition.candidate_ids,"decision":"inspect","reason":"distinct_semantic_versions"}),
                );
                failures.had_results = true;
                failures.record(SOURCE_COMPETING_VERSIONS.to_owned());
                gate_filtered.retain(|(_, gate)| {
                    gate.shared.relationship
                        != crate::recording_match::MatchRelationship::Alternative
                });
            }
            // Evaluate every collected row before spending either extraction
            // slot. Early provisional matches must not hide a later candidate
            // that already satisfies recording identity and catalog duration.
            gate_filtered.sort_by_key(|(candidate, path)| {
                policy_matching::priority(track, candidate, *path, settings.matching_level)
            });
            let alias_lookahead_candidate = gate_filtered
                .first()
                .filter(|(_, gate)| {
                    gate.path == CandidateGatePath::PolicyInspect && gate.artist_alias_lookahead
                })
                .map(|(candidate, _)| candidate.clone());
            let gate_filtered = gate_filtered.into_iter().map(|(candidate, _)| candidate);

            candidates.extend(eligible_after_webview_failure(
                gate_filtered,
                failed,
                attempted_mapping_id.as_deref(),
                remaining_candidate_attempts(
                    attempt_limit,
                    total_candidate_attempts,
                    global_attempt_cap,
                    provider_attempt_count,
                ),
            ));
            if alias_lookahead_candidate.as_ref().is_some_and(|candidate| {
                candidates
                    .first()
                    .is_some_and(|first| same_candidate_search_row(first, candidate))
            }) {
                let has_cached_lexical_alias =
                    crate::artist_alias_discovery::has_cached_request_scoped_discogs_lexical_alias(
                        store, track,
                    );
                if should_start_artist_alias_lookahead(
                    track,
                    true,
                    pinned,
                    crate::artist_alias_lookup::enabled(),
                    trace.catalog_duration_enriched,
                    has_cached_lexical_alias,
                ) && deadline.remaining() > Duration::from_secs(3)
                    && alias_pass.claim_fresh_alias_attempt()
                {
                    let started = start_artist_alias_lookahead(
                        alias_pass,
                        acquisition,
                        track,
                        cancel.clone(),
                        deadline,
                        trace,
                    );
                    if !started {
                        trace.event(
                            "alias_lookup_skipped",
                            &track.provider,
                            json!({"reason":"ineligible"}),
                        );
                    }
                }
            }
            if let Some(gate_evidence) = gate_evidence {
                trace.event(
                    "candidate_gate_evidence",
                    &provider,
                    json!({
                        "scope":"candidatesEvaluatedBeforeForegroundCap",
                        "counts":gate_evidence.counts,
                        "candidateRowsLimit":MAX_CANDIDATE_GATE_ROWS,
                        "candidateRowsTruncated":gate_evidence.counts.get("candidatesEvaluatedBeforeForegroundCap").copied().unwrap_or(0) as usize > MAX_CANDIDATE_GATE_ROWS,
                        "durationDeltaBasis":"request-vs-candidate-search-metadata; descriptive-only",
                    }),
                );
                let total_candidates = gate_evidence
                    .counts
                    .get("candidatesEvaluatedBeforeForegroundCap")
                    .copied()
                    .unwrap_or(0) as usize;
                for (chunk_index, rows) in gate_evidence
                    .candidate_rows
                    .chunks(MAX_CANDIDATE_GATE_ROWS_PER_EVENT)
                    .enumerate()
                {
                    trace.event(
                        "candidate_gate_evidence_rows",
                        &provider,
                        json!({
                            "firstOrdinal":chunk_index * MAX_CANDIDATE_GATE_ROWS_PER_EVENT + 1,
                            "totalCandidates":total_candidates,
                            "candidateRowsLimit":MAX_CANDIDATE_GATE_ROWS,
                            "candidateRowsTruncated":total_candidates > MAX_CANDIDATE_GATE_ROWS,
                            "rows":rows,
                        }),
                    );
                }
            }
        }

        if provider == "youtube"
            && candidates.is_empty()
            && !pinned
            && !alias_pass.retry
            && attempt_limit > 1
            && total_candidate_attempts == 0
            && trace.extraction_attempts_used() == 0
            && deadline.remaining() >= Duration::from_secs(9)
        {
            if let Some((fingerprint, album)) =
                mapping_fingerprint.as_deref().zip(track.album.as_deref())
            {
                if let Some((release_id, recording_id)) = musicbrainz_release_request(track, album)
                {
                    let started = Instant::now();
                    let lookup_deadline =
                        PlaybackDeadline::at(deadline.cap(Duration::from_millis(2750)));
                    let release = tokio::select! {
                        biased;
                        _ = wait_for_cancellation(cancel.clone()) => return Err("Cancelled".into()),
                        result = tokio::time::timeout_at(lookup_deadline.instant(), ExactYoutubeRelease::find_musicbrainz(
                            acquisition.alias_store(), track, album, release_id, recording_id, cancel.clone(), lookup_deadline,
                        )) => result.ok().flatten(),
                    };
                    trace.event(
                        "musicbrainz_release_lookup",
                        "youtube",
                        json!({"ok":release.is_some(),"durationMs":started.elapsed().as_millis()}),
                    );
                    if let Some(release) = release {
                        let candidate = release.candidate(track);
                        if !candidate_failed(&candidate, failed) {
                            let attempt_deadline =
                                PlaybackDeadline::at(deadline.cap(Duration::from_secs(4)));
                            total_candidate_attempts += 1;
                            provider_attempt_count += 1;
                            alias_pass.attempted(&provider);
                            match tokio::time::timeout_at(
                                attempt_deadline.instant(),
                                try_verified_candidate(
                                    store,
                                    acquisition,
                                    track,
                                    &verified_artist_aliases,
                                    candidate,
                                    &settings,
                                    cancel.clone(),
                                    Some(fingerprint),
                                    trace,
                                    attempt_deadline,
                                    1,
                                    Some(&release),
                                ),
                            )
                            .await
                            {
                                Ok(Ok(source)) => return Ok(source),
                                _ if *cancel.borrow() => return Err("Cancelled".into()),
                                Ok(Err(error)) if error == "Cancelled" => return Err(error),
                                Ok(Err(error)) => failures.record(error),
                                Err(_) => {}
                            }
                        }
                    }
                }
            }
        }

        #[cfg(feature = "playback-early-candidate-experiment")]
        if let Some(early) = early_candidate_attempt.take() {
            let selected_first = candidates.first().is_some_and(|candidate| {
                same_candidate_search_row(candidate, &early.search_candidate)
            });
            let failed_early_attempt = early.result.is_err();
            match early.result {
                Ok((mut candidate, audio, proof)) if selected_first => {
                    trace.event(
                        "early_candidate_final_rank",
                        &provider,
                        json!({"reused":true,"sameSearchRow":true,"sharedExtractionAttemptsUsed":trace.extraction_attempts_used(),"sharedExtractionAttemptsRemaining":2usize.saturating_sub(trace.extraction_attempts_used())}),
                    );
                    remember_verified_source(
                        store,
                        track,
                        &candidate,
                        &audio,
                        Some(&proof).filter(|_| !pinned && !trace.release_recovery_nomination),
                        mapping_fingerprint.as_deref(),
                        Some(&settings),
                    );
                    let duration = audio
                        .duration_seconds
                        .or(candidate.duration_seconds)
                        .filter(|value| value.is_finite() && *value >= 0.);
                    let quality = preview_audio_quality(&audio);
                    return Ok(ResolvedSource {
                        origin: ResolvedSourceOrigin::Existing,
                        source: AudioSource {
                            input: audio.url,
                            ffmpeg,
                            headers: audio.headers,
                            decoder_hint: Some(AudioSourceDecoderHint {
                                mime_type: Some(audio.mime_type.clone()),
                                codec: audio.codec.clone(),
                                duration_seconds: audio.duration_seconds,
                                content_length: audio.expected_content_length,
                                has_video: audio.selected_format_has_video,
                                decode_policy:
                                    crate::native_output::AudioSourceDecodePolicy::Automatic,
                                decoder_fingerprint: None,
                            }),

                            cenc: None,
                        },
                        quality,
                        candidate: Some(candidate),
                        station: None,
                        duration,
                    });
                }
                Err(error) if error == "Cancelled" => return Err("Cancelled".into()),
                Err(error) if error == PLAYBACK_DEADLINE_MESSAGE => continue 'providers,
                Err(error) => failures.record(error),
                Ok(_) => {}
            }
            if failed_early_attempt {
                candidates.retain(|candidate| {
                    !same_candidate_search_row(candidate, &early.search_candidate)
                });
            }
            trace.event(
                "early_candidate_final_rank",
                &provider,
                json!({"reused":false,"sameSearchRow":selected_first,"sharedExtractionAttemptsUsed":trace.extraction_attempts_used(),"sharedExtractionAttemptsRemaining":2usize.saturating_sub(trace.extraction_attempts_used())}),
            );
        }

        let attempt_count = candidates.len();
        trace.event(
            "candidate_gate",
            &provider,
            json!({"eligible":attempt_count}),
        );
        failures.had_results |= !candidates.is_empty();
        for (attempt, mut candidate) in candidates.drain(..).enumerate() {
            if provider_attempt_count >= attempt_limit
                || (global_attempt_cap && total_candidate_attempts >= attempt_limit)
            {
                break;
            }
            if *cancel.borrow() {
                return Err("Cancelled".into());
            }
            if deadline.remaining().is_zero() {
                failures.record(PLAYBACK_DEADLINE_MESSAGE.to_owned());
                break;
            }
            total_candidate_attempts += 1;
            provider_attempt_count += 1;
            alias_pass.attempted(&provider);
            tried_linked = true;
            if let Ok(mut attempted) = trace.attempted_sources.lock() {
                attempted.push(FailedPlaybackCandidate {
                    provider: candidate.provider.clone(),
                    id: candidate.id.clone(),
                });
            }
            let exact_selected_attempt = pinned
                && !trace.exact_album_audio_counterpart_attempt
                && exact_youtube_music_selection(track)
                && candidate.id == track.id;
            let requires_identity_check = !pinned || candidate.provider == "bandcamp";
            if !trace.recorded_acquisition_attempt
                && direct_youtube_enabled()
                && acquisition::uses_managed_ytdlp(&settings.yt_dlp_path)
                && trace.extraction_attempts_used() == 0
                && direct_youtube_explicit_id(track, &candidate, attempt_limit).is_some()
            {
                if let Some(audio) = try_direct_youtube_explicit(
                    acquisition,
                    track,
                    &candidate,
                    &settings,
                    pinned,
                    cancel.clone(),
                    trace,
                    deadline,
                )
                .await?
                {
                    if youtube_music_automatic_version_conflict(
                        track,
                        selected_candidate_present,
                        audio.resolved_title.as_deref(),
                    ) {
                        return Err(SOURCE_IDENTITY_REJECTED.into());
                    }
                    let quality = resolved_audio_quality(track, &candidate, &audio);
                    let duration = audio.duration_seconds;
                    candidate.source_metadata = None;
                    if let Some(title) = audio.resolved_title.as_ref() {
                        candidate.title = title.clone();
                    }
                    candidate.duration_seconds = audio.duration_seconds;
                    // Explicit source proof is not a catalog crosswalk. Never
                    // persist a mapping or pretend unknown chapters are empty.
                    return Ok(ResolvedSource {
                        origin: ResolvedSourceOrigin::DirectYoutube,
                        source: AudioSource {
                            input: audio.url,
                            ffmpeg,
                            headers: audio.headers,
                            decoder_hint: Some(AudioSourceDecoderHint {
                                mime_type: Some(audio.mime_type),
                                codec: audio.codec,
                                duration_seconds: audio.duration_seconds,
                                content_length: audio.expected_content_length,
                                has_video: audio.selected_format_has_video,
                                decode_policy:
                                    crate::native_output::AudioSourceDecodePolicy::Automatic,
                                decoder_fingerprint: None,
                            }),

                            cenc: None,
                        },
                        candidate: Some(candidate),
                        quality,
                        station: None,
                        duration,
                    });
                }
            }
            let extraction_attempt_started = Instant::now();
            trace.event(
                "extract_and_validate_start",
                &provider,
                json!({"attempt":attempt+1,"sourcePageUrl":candidate.url,"sourceFingerprint":source_diagnostic_fingerprint(&candidate),"trackFingerprint":recording_identity_fingerprint(track)}),
            );
            let prepared_alternate = std::sync::Arc::new(std::sync::Mutex::new(None));
            let mut extracted_identity_rejected = false;
            let mut extracted_audio = false;
            let split_eligible = split_extraction_eligible(
                track,
                &candidate,
                &settings,
                pinned,
                attempt_limit,
                direct_youtube_enabled(),
                deadline,
            ) && trace.can_spend_extraction_for("youtube");
            let resolved = async {
                let split_audio = if split_eligible {
                    let split = match SpeculativeSplit::take_for(&mut speculative_split, &candidate, trace).await {
                        Some(result) => result,
                        None => {
                            acquisition
                                .extract_youtube_split_playback_audio(
                                    &candidate,
                                    &settings,
                                    cancel.clone(),
                                    trace.clone(),
                                    deadline,
                                )
                                .await
                        }
                    }?;
                    // The split read replaces this attempt's extractor run.
                    split.filter(|_| trace.try_spend_extraction_for("youtube"))
                } else {
                    speculative_split = None;
                    None
                };
                if split_audio.is_some() && trace.spotify_track_role_pending() {
                    // The ordinary extractor run outlasted the bounded role read;
                    // keep its contributor facts available to this verification.
                    let until = deadline
                        .instant()
                        .checked_sub(Duration::from_secs(4))
                        .unwrap_or_else(tokio::time::Instant::now)
                        .min(tokio::time::Instant::now() + Duration::from_millis(2500));
                    let started = Instant::now();
                    trace.wait_for_spotify_track_role_completion(until).await;
                    trace.event(
                        "split_extraction_role_wait",
                        "spotify",
                        json!({"durationMs":started.elapsed().as_millis(),"available":trace.spotify_track_role_context(track).is_some()}),
                    );
                }
                let audio = if let Some(audio) = split_audio {
                    audio
                } else if trace.recorded_acquisition_attempt
                    || crate::bandcamp::needs_fresh_exact_source(track, &candidate)
                {
                    // Verify saved acquisition evidence against fresh extraction.
                    // Exact Bandcamp requests also need a new signed stream token.
                    acquisition
                        .extract_playback_audio_fresh_or_prepared_traced(
                            &candidate,
                            &settings,
                            cancel.clone(),
                            false,
                            trace.clone(),
                            deadline,
                            None,
                        )
                        .await?
                } else {
                    acquisition
                        .extract_playback_audio_traced_preparing_alternate(
                            &candidate,
                            &settings,
                            cancel.clone(),
                            trace.clone(),
                            deadline,
                            Some(prepared_alternate.clone()),
                        )
                        .await?
                };
                    extracted_audio = true;
                    let mut audio = audio;
                    if trace.exact_album_audio_counterpart_attempt {
                        if !track.duration_seconds.zip(audio.duration_seconds)
                            .is_some_and(|(catalog, fresh)| album_audio_length_matches(catalog, fresh))
                        {
                            return Err(SOURCE_IDENTITY_REJECTED.into());
                        }
                    } else if pinned {
                        record_exact_album_length_mismatch(trace, track, &candidate, &audio);
                    }
                    if youtube_music_automatic_version_conflict(track, selected_candidate_present, audio.resolved_title.as_deref()) {
                        return Err(SOURCE_IDENTITY_REJECTED.into());
                    }
                    if !pinned && requires_identity_check {
                        confirm_youtube_music_album_position(acquisition.alias_store(), track, &candidate, &mut audio, trace, deadline, false).await;
                    }
                    if pinned && matches!(candidate.provider.as_str(), "youtube" | "soundcloud")
                        && !fresh_candidate_audio_identity_matches(track, &candidate, &audio) {
                        return Err("The resolved audio source did not retain the pinned provider recording".to_owned());
                    }
                    bind_linked_soundcloud_provider_id(&mut candidate, &audio);
                    include_candidate_aliases(
                        &mut verified_artist_aliases,
                        track,
                        &candidate,
                        Some(&audio),
                    );
                    let mut proof = verify_with_playback_alias_context_traced(
                        track,
                        &verified_artist_aliases,
                        &mut candidate,
                        &audio,
                        requires_identity_check,
                        settings.matching_level,
                        store,
                        settings.flexible_matching,
                        Some(trace),
                    );
                    if proof.is_none()
                        && !pinned
                        && requires_identity_check
                        && confirm_youtube_music_album_position(
                            acquisition.alias_store(), track, &candidate, &mut audio, trace, deadline, true,
                        ).await
                    {
                        proof = verify_with_playback_alias_context_traced(
                            track, &verified_artist_aliases, &mut candidate, &audio,
                            true, settings.matching_level, store, settings.flexible_matching, Some(trace),
                        );
                    }
                    if proof.is_none()
                        && !pinned
                        && track.provider == "catalog"
                        && alias_pass.has_alias_lookahead()
                        && !trace.catalog_duration_enriched
                        && crate::artist_alias_lookup::enabled()
                    {
                        let mut search_candidate = candidate.clone();
                        if let Some(metadata) = &audio.source_metadata {
                            search_candidate.source_metadata = Some(metadata.clone());
                        }
                        if let Some(title) = &audio.resolved_title {
                            search_candidate.title = title.clone();
                        }
                        search_candidate.duration_seconds =
                            audio.duration_seconds.or(search_candidate.duration_seconds);
                        let has_search_artist_gap =
                            policy_matching::candidate_has_artist_alias_lookahead(
                                track,
                                verified_artist_aliases.tracks(),
                                verified_artist_aliases.isrc_enriched(),
                                verified_artist_aliases.verified_recording_isrc(),
                                &search_candidate,
                                settings.matching_level,
                                store,
                                settings.flexible_matching,
                            );
                        if has_search_artist_gap
                            && alias_pass.alias_lookahead_is_finished()
                        {
                            // Do not spend foreground budget waiting here. If the
                            // early catalog lookup has completed, consume it and
                            // refresh proof before rejecting this first extraction;
                            // if it is still running, preserve the existing retry path.
                            let _ = alias_pass
                                .consume_finished_alias_lookahead(cancel.clone(), deadline)
                                .await;
                            if *cancel.borrow() {
                                return Err("Cancelled".into());
                            }
                            if deadline.remaining().is_zero() {
                                return Err(failures.deadline());
                            }
                            verified_artist_aliases = crate::artist_credit_aliases::cached_verified_playback_artist_aliases_with_fresh_exact_track(
                                store,
                                track,
                                trace.fresh_exact_alias_track(track).as_ref(),
                            );
                            include_candidate_aliases(
                                &mut verified_artist_aliases,
                                track,
                                &candidate,
                                Some(&audio),
                            );
                            proof = verify_with_playback_alias_context_traced(
                                track,
                                &verified_artist_aliases,
                                &mut candidate,
                                &audio,
                                requires_identity_check,
                                settings.matching_level,
                                store,
                                settings.flexible_matching,
                                Some(trace),
                            );
                        }
                    }
                    if proof.is_none() && !pinned && track.provider == "spotify"
                        && crate::artist_alias_lookup::enabled()
                        && !trace.catalog_duration_enriched
                    {
                        let mut fresh = candidate.clone();
                        if let Some(metadata) = &audio.source_metadata {
                            fresh.source_metadata = Some(metadata.clone());
                        }
                        if let Some(title) = &audio.resolved_title {
                            fresh.title = title.clone();
                        }
                        fresh.duration_seconds = audio.duration_seconds.or(fresh.duration_seconds);
                        let alias_budget = fresh_alias_budget(deadline.remaining());
                        if alias_pass.has_alias_lookahead() {
                            let _ = alias_pass
                                .wait_for_alias_lookahead(cancel.clone(), deadline)
                                .await;
                            if *cancel.borrow() {
                                return Err("Cancelled".into());
                            }
                            if deadline.remaining().is_zero() {
                                return Err(failures.deadline());
                            }
                            verified_artist_aliases = crate::artist_credit_aliases::cached_verified_playback_artist_aliases_with_fresh_exact_track(
                                store, track, trace.fresh_exact_alias_track(track).as_ref());
                            include_candidate_aliases(
                                &mut verified_artist_aliases,
                                track,
                                &candidate,
                                Some(&audio),
                            );
                            proof = verify_with_playback_alias_context_traced(
                                track,
                                &verified_artist_aliases,
                                &mut candidate,
                                &audio,
                                requires_identity_check,
                                settings.matching_level,
                                store,
                                settings.flexible_matching,
                                Some(trace),
                            );
                        } else if alias_pass.claim_fresh_alias_lookup(track, &fresh, alias_budget) {
                            let canonical_started = Instant::now();
                            trace.event("alias_canonical_lookup_start", &track.provider, json!({}));
                            let canonical = tokio::select! {
                                biased;
                                _ = wait_for_cancellation(cancel.clone()) => return Err("Cancelled".into()),
                                result = tokio::time::timeout(alias_budget,
                                    crate::artist_alias_discovery::discover_spotify_canonical_credits_traced(store, track, trace.clone())) => result.ok(),
                            };
                            trace.event("alias_canonical_lookup_end", &track.provider, json!({"durationMs":canonical_started.elapsed().as_millis(),"metadataRequests":canonical.as_ref().map(|r|r.stats.requests),"ok":canonical.as_ref().is_some_and(|r|r.result.is_ok())}));
                            if *cancel.borrow() { return Err("Cancelled".into()); }
                            if deadline.remaining().is_zero() { return Err(failures.deadline()); }
                            verified_artist_aliases = crate::artist_credit_aliases::cached_verified_playback_artist_aliases_with_fresh_exact_track(
                                store, track, trace.fresh_exact_alias_track(track).as_ref());
                            include_candidate_aliases(&mut verified_artist_aliases, track, &candidate, Some(&audio));
                            proof = verify_with_playback_alias_context_traced(
                                track, &verified_artist_aliases, &mut candidate, &audio,
                                requires_identity_check, settings.matching_level, store, settings.flexible_matching, Some(trace));
                            let remaining = fresh_alias_budget(deadline.remaining());
                            if proof.is_none() && !remaining.is_zero() {
                                let _ = tokio::time::timeout(remaining, crate::artist_alias_lookup::lookup(
                                    acquisition, track, cancel.clone(), deadline, trace,
                                )).await;
                                if *cancel.borrow() { return Err("Cancelled".into()); }
                                if deadline.remaining().is_zero() { return Err(failures.deadline()); }
                                verified_artist_aliases = crate::artist_credit_aliases::cached_verified_playback_artist_aliases_with_fresh_exact_track(
                                    store, track, trace.fresh_exact_alias_track(track).as_ref());
                                include_candidate_aliases(&mut verified_artist_aliases, track, &candidate, Some(&audio));
                                proof = verify_with_playback_alias_context_traced(track, &verified_artist_aliases, &mut candidate, &audio,
                                    requires_identity_check, settings.matching_level, store, settings.flexible_matching, Some(trace));
                            }
                        }
                    }
                    if proof.is_none() && !pinned && requires_identity_check {
                        proof = audio_fingerprint_rescue(
                            acquisition, store, track, &mut candidate, &audio, &settings,
                            trace, deadline, cancel.clone(), true,
                        ).await;
                        if *cancel.borrow() {
                            return Err("Cancelled".into());
                        }
                    }
                    let identity_ok = proof.is_some();
                    trace.event("full_identity_check", &provider, json!({"ok":identity_ok,
                        "proofKind":proof.map(VerifiedRecordingProof::diagnostic_label).unwrap_or("none"),
                        "candidateArtistMetadataPresent":candidate_artist_metadata_present(candidate.source_metadata.as_ref()),
                        "resolvedArtistMetadataPresent":candidate_artist_metadata_present(audio.source_metadata.as_ref()),
                        "candidateTitleArtistCreditPresent":title_artist_credit_present(&candidate.title),
                        "resolvedTitleArtistCreditPresent":audio.resolved_title.as_deref().is_some_and(title_artist_credit_present),
                        "candidateArtistSpellingsCount":candidate_artist_spellings(&candidate, Some(&audio)).len().min(16),
                        "resolvedIdentityMetadataUncertain":audio.source_metadata.as_ref().is_some_and(|metadata| metadata["identityMetadataUncertain"].as_bool() == Some(true)),
                        "resolvedChannelIdPresent":audio.source_metadata.as_ref().and_then(|metadata| metadata["channelId"].as_str()).is_some_and(|value| !value.trim().is_empty()),
                        "sourcePageUrl":candidate.url,"sourceFingerprint":source_diagnostic_fingerprint(&candidate),
                        "trackFingerprint":recording_identity_fingerprint(track),
                        "providerIdMatches":audio.resolved_provider_id.as_deref().is_some_and(|id|candidate.id.split_once(':').map(|(_,value)|value)==Some(id)),
                        "resolvedTitlePresent":audio.resolved_title.as_ref().is_some_and(|title|!title.is_empty()),
                        "catalogDuration":track.duration_seconds,"resolvedDuration":audio.duration_seconds,
                        "topicUploader":candidate.uploader.as_ref().is_some_and(|value|value.trim_end().ends_with("- Topic")),
                        "requestedVersion":track.version.as_ref().is_some_and(|value|!value.trim().is_empty())}));
                    if !identity_ok {
                        extracted_identity_rejected = true;
                        if let Ok(mut rejected) = trace.identity_rejected_sources.lock() {
                            rejected.push(FailedPlaybackCandidate { provider: candidate.provider.clone(), id: candidate.id.clone() });
                        }
                        if !trace.catalog_duration_enriched {
                            let mut fresh = candidate.clone();
                            if let Some(metadata) = &audio.source_metadata {
                                fresh.source_metadata = Some(metadata.clone());
                            }
                            if let Some(title) = &audio.resolved_title {
                                fresh.title = title.clone();
                            }
                            fresh.duration_seconds = audio.duration_seconds.or(fresh.duration_seconds);
                            if plausible_artist_alias_block(track, &fresh) {
                                alias_pass.remember(&fresh);
                            }
                        }
                        return Err("The resolved audio source identity does not match this recording".to_owned());
                    }
                    if exact_selected_attempt {
                        if let Some(mut evidence) = trace.startup_evidence.as_ref().and_then(|item| item.lock().ok()) {
                            evidence.verified_candidate = true;
                        }
                    }
                    let audio = validate_or_recover_denied_source(
                        acquisition, track, &settings, &candidate, audio, proof,
                        pinned, selected_candidate_present, attempt_limit, cancel.clone(), trace, deadline,
                    ).await?;
                    Ok::<_, String>((audio, proof))
            }.await;
            if !extracted_audio
                && exact_selected_attempt
                && resolved.as_ref().is_err_and(|error| {
                    crate::playback_failure::classify(error).category
                        == crate::playback_failure::FailureCategory::Timeout
                })
            {
                if let Some(mut evidence) = trace
                    .startup_evidence
                    .as_ref()
                    .and_then(|item| item.lock().ok())
                {
                    evidence.exact_extraction_timed_out = true;
                }
            }
            trace.event(
                "extract_and_validate_end",
                &provider,
                json!({"attempt":attempt+1,"ok":resolved.is_ok(),"sourcePageUrl":candidate.url,"sourceFingerprint":source_diagnostic_fingerprint(&candidate),"trackFingerprint":recording_identity_fingerprint(track)}),
            );
            if resolved.as_ref().is_err_and(|error| {
                excludes_candidate_after_failed_attempt(error, extracted_identity_rejected)
            }) {
                if let Ok(mut failed) = trace.other_failed_sources.lock() {
                    failed.push(FailedPlaybackCandidate {
                        provider: candidate.provider.clone(),
                        id: candidate.id.clone(),
                    });
                }
            }
            match resolved {
                Ok((audio, proof)) => {
                    remember_verified_source(
                        store,
                        track,
                        &candidate,
                        &audio,
                        proof
                            .as_ref()
                            .filter(|_| !pinned && !trace.release_recovery_nomination),
                        mapping_fingerprint.as_deref(),
                        Some(&settings),
                    );
                    let duration = audio
                        .duration_seconds
                        .or(candidate.duration_seconds)
                        .filter(|value| value.is_finite() && *value >= 0.);
                    let quality = resolved_audio_quality(track, &candidate, &audio);
                    return Ok(ResolvedSource {
                        origin: ResolvedSourceOrigin::Existing,
                        source: AudioSource {
                            input: audio.url,
                            ffmpeg,
                            headers: audio.headers,
                            decoder_hint: Some(AudioSourceDecoderHint {
                                mime_type: Some(audio.mime_type.clone()),
                                codec: audio.codec.clone(),
                                duration_seconds: audio.duration_seconds,
                                content_length: audio.expected_content_length,
                                has_video: audio.selected_format_has_video,
                                decode_policy:
                                    crate::native_output::AudioSourceDecodePolicy::Automatic,
                                decoder_fingerprint: None,
                            }),

                            cenc: None,
                        },
                        quality,
                        candidate: Some(candidate),
                        station: None,
                        duration,
                    });
                }
                Err(error)
                    if candidate.provider != "bandcamp"
                        && attempt_limit > 1
                        && !transient_retry_attempted
                        && provider_attempt_count < attempt_limit
                        && (!selected_candidate_present
                            || trace.extraction_attempts_used() < attempt_limit)
                        && can_retry_same_candidate(&error, deadline) =>
                {
                    trace.note_source_failure_timed(
                        &provider,
                        &error,
                        pinned,
                        Some(
                            extraction_attempt_started
                                .elapsed()
                                .as_millis()
                                .min(u64::MAX as u128) as u64,
                        ),
                    );
                    // Keep the concrete first failure if the fresh retry cannot
                    // even launch (for example, a shared extraction budget).
                    failures.record(error.clone());
                    transient_retry_attempted = true;
                    alias_pass.attempted(&provider);
                    provider_attempt_count += 1;
                    total_candidate_attempts += 1;
                    if *cancel.borrow() {
                        return Err("Cancelled".into());
                    }
                    let prepared = prepared_alternate
                        .lock()
                        .ok()
                        .and_then(|mut slot| slot.take())
                        // A different format from the same extractor response may
                        // carry the same denied access context. Spend the existing
                        // second attempt on fresh URLs for this exact candidate.
                        .filter(|_| {
                            crate::playback_failure::classify(&error).http_status != Some(403)
                        });
                    let fresh_retry_started = Instant::now();
                    match acquisition
                        .extract_playback_audio_fresh_or_prepared_traced(
                            &candidate,
                            &settings,
                            cancel.clone(),
                            true,
                            trace.clone(),
                            deadline,
                            prepared,
                        )
                        .await
                    {
                        Ok(audio) => {
                            if pinned {
                                record_exact_album_length_mismatch(
                                    trace, track, &candidate, &audio,
                                );
                            }
                            if youtube_music_automatic_version_conflict(
                                track,
                                selected_candidate_present,
                                audio.resolved_title.as_deref(),
                            ) {
                                return Err(SOURCE_IDENTITY_REJECTED.into());
                            }
                            if pinned
                                && matches!(candidate.provider.as_str(), "youtube" | "soundcloud")
                                && !fresh_candidate_audio_identity_matches(
                                    track, &candidate, &audio,
                                )
                            {
                                failures.record_retry_validation_failure(
                                    trace,
                                    &provider,
                                    "The resolved audio source did not retain the pinned provider recording".into(),
                                    fresh_retry_started.elapsed(),
                                );
                                continue;
                            }
                            bind_linked_soundcloud_provider_id(&mut candidate, &audio);
                            include_candidate_aliases(
                                &mut verified_artist_aliases,
                                track,
                                &candidate,
                                Some(&audio),
                            );
                            let Some(proof) = verify_with_playback_alias_context_traced(
                                track,
                                &verified_artist_aliases,
                                &mut candidate,
                                &audio,
                                requires_identity_check,
                                settings.matching_level,
                                store,
                                settings.flexible_matching,
                                Some(trace),
                            ) else {
                                failures.record_retry_validation_failure(
                                    trace,
                                    &provider,
                                    "The resolved audio source identity does not match this recording".into(),
                                    fresh_retry_started.elapsed(),
                                );
                                continue;
                            };
                            let audio = match acquisition
                                .validate_playback_audio_traced(
                                    &candidate,
                                    audio,
                                    cancel.clone(),
                                    trace.clone(),
                                    deadline,
                                )
                                .await
                            {
                                Ok(audio) => audio,
                                Err(error) => {
                                    failures.record_retry_validation_failure(
                                        trace,
                                        &provider,
                                        error,
                                        fresh_retry_started.elapsed(),
                                    );
                                    continue;
                                }
                            };
                            remember_verified_source(
                                store,
                                track,
                                &candidate,
                                &audio,
                                Some(&proof)
                                    .filter(|_| !pinned && !trace.release_recovery_nomination),
                                mapping_fingerprint.as_deref(),
                                Some(&settings),
                            );
                            let duration = audio
                                .duration_seconds
                                .or(candidate.duration_seconds)
                                .filter(|value| value.is_finite() && *value >= 0.);
                            let quality = resolved_audio_quality(track, &candidate, &audio);
                            return Ok(ResolvedSource {
                                origin: ResolvedSourceOrigin::Existing,
                                source: AudioSource {
                                    input: audio.url,
                                    ffmpeg,
                                    headers: audio.headers,
                                    decoder_hint: Some(AudioSourceDecoderHint {
                                        mime_type: Some(audio.mime_type.clone()),
                                        codec: audio.codec.clone(),
                                        duration_seconds: audio.duration_seconds,
                                        content_length: audio.expected_content_length,
                                        has_video: audio.selected_format_has_video,
                                        decode_policy:
                                            crate::native_output::AudioSourceDecodePolicy::Automatic,
                                        decoder_fingerprint: None,
                                    }),

                                    cenc: None,
                                },
                                quality,
                                candidate: Some(candidate),
                                station: None,
                                duration,
                            });
                        }
                        Err(retry_error) => {
                            trace.note_source_failure_timed(
                                &provider,
                                &retry_error,
                                pinned,
                                Some(
                                    fresh_retry_started
                                        .elapsed()
                                        .as_millis()
                                        .min(u64::MAX as u128)
                                        as u64,
                                ),
                            );
                            failures.record(retry_error);
                            if pinned {
                                break;
                            }
                        }
                    }
                }
                Err(error) => {
                    trace.event(
                        "extract_and_validate_end",
                        &provider,
                        json!({"attempt":attempt+1,"ok":false,"sourcePageUrl":candidate.url,"sourceFingerprint":source_diagnostic_fingerprint(&candidate),"trackFingerprint":recording_identity_fingerprint(track)}),
                    );
                    trace.note_source_failure_timed(
                        &provider,
                        &error,
                        pinned,
                        Some(
                            extraction_attempt_started
                                .elapsed()
                                .as_millis()
                                .min(u64::MAX as u128) as u64,
                        ),
                    );
                    failures.record(error);
                }
            }
        }
        // A pinned video, chapter, or user-selected source must never switch recordings.
        if pinned && (tried_linked || attempt_count > 0) {
            break;
        }
    }
    let failure = failures.finish(track.duration_seconds.is_none());
    let identity_rejected = trace
        .identity_rejected_sources
        .lock()
        .is_ok_and(|sources| !sources.is_empty());
    Err(final_resolution_failure(
        failure,
        pinned,
        multiple_providers,
        identity_rejected,
    ))
}

fn final_resolution_failure(
    failure: String,
    pinned: bool,
    multiple_providers: bool,
    identity_rejected: bool,
) -> String {
    if !pinned
        && multiple_providers
        && failure == "Audio source is DRM protected; choose another source"
    {
        return if identity_rejected {
            "One source is DRM protected; other candidates failed recording identity verification."
                .into()
        } else {
            "One source is DRM protected; no other verified source could be played.".into()
        };
    }
    failure
}

fn candidate_artist_spellings(
    candidate: &Candidate,
    audio: Option<&acquisition::PreviewAudio>,
) -> Vec<String> {
    let mut names = Vec::new();
    for metadata in candidate
        .source_metadata
        .iter()
        .chain(audio.and_then(|audio| audio.source_metadata.as_ref()))
    {
        for key in ["artist", "catalogArtist", "channel", "uploader"] {
            if let Some(value) = metadata[key].as_str() {
                names.push(value.trim_end().trim_end_matches(" - Topic").to_owned());
            }
        }
        for key in ["artists", "artistNames"] {
            if let Some(values) = metadata[key].as_array() {
                let names_joined = values
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ");
                if !names_joined.is_empty() {
                    names.push(names_joined);
                }
            }
        }
    }
    if let Some(value) = candidate.uploader.as_deref() {
        names.push(value.trim_end().trim_end_matches(" - Topic").to_owned());
    }
    if let Some(artist) = crate::source_fallback::youtube_flat_artist_credit(&candidate.title) {
        names.push(artist);
    }
    if let Some(artist) = audio
        .and_then(|audio| audio.resolved_title.as_deref())
        .and_then(crate::source_fallback::youtube_flat_artist_credit)
    {
        names.push(artist);
    }
    if let Some((artist, _)) = candidate.title.split_once(" - ") {
        names.push(artist.to_owned());
    }
    if let Some((artist, _)) = audio
        .and_then(|audio| audio.resolved_title.as_deref())
        .and_then(|title| title.split_once(" - "))
    {
        names.push(artist.to_owned());
    }
    names.sort();
    names.dedup();
    names.retain(|name| !name.is_empty() && name.len() <= 4096);
    names
}

fn candidate_artist_metadata_present(metadata: Option<&Value>) -> bool {
    let Some(metadata) = metadata else {
        return false;
    };
    ["artist", "catalogArtist", "channel", "uploader"]
        .iter()
        .any(|key| {
            metadata[*key]
                .as_str()
                .is_some_and(|value| !value.trim().is_empty())
        })
        || ["artists", "artistNames"].iter().any(|key| {
            metadata[*key].as_array().is_some_and(|values| {
                values
                    .iter()
                    .any(|value| value.as_str().is_some_and(|name| !name.trim().is_empty()))
            })
        })
}

fn title_artist_credit_present(title: &str) -> bool {
    crate::source_fallback::youtube_flat_artist_credit(title).is_some()
        || title
            .split_once(" - ")
            .is_some_and(|(artist, _)| !artist.trim().is_empty())
}

fn include_candidate_aliases(
    context: &mut crate::artist_credit_aliases::VerifiedPlaybackArtistAliases,
    track: &Track,
    candidate: &Candidate,
    audio: Option<&acquisition::PreviewAudio>,
) {
    for artist in candidate_artist_spellings(candidate, audio) {
        context.include_candidate_artist(track, &artist);
    }
}

fn discogs_credit_variant_for_fresh_caption(
    aliases: &crate::artist_credit_aliases::VerifiedPlaybackArtistAliases,
    track: &Track,
    candidate: &Candidate,
    audio: &acquisition::PreviewAudio,
) -> Option<crate::recording_identity::VerifiedArtistCreditSetVariant> {
    if candidate.provider != "youtube" {
        return None;
    }
    let fresh_title = audio
        .resolved_title
        .as_deref()
        .filter(|title| !title.trim().is_empty())?;
    let fresh_artist = crate::source_fallback::youtube_flat_artist_credit(fresh_title)?;
    aliases.discogs_credit_variant(track, &fresh_artist)
}

fn verify_with_playback_alias_context(
    track: &Track,
    aliases: &crate::artist_credit_aliases::VerifiedPlaybackArtistAliases,
    candidate: &mut Candidate,
    audio: &acquisition::PreviewAudio,
    required: bool,
    level: crate::recording_match::MatchLevel,
    store: &Store,
    options: crate::recording_match::FlexibleMatchingOptions,
) -> Option<VerifiedRecordingProof> {
    verify_with_playback_alias_context_traced(
        track, aliases, candidate, audio, required, level, store, options, None,
    )
}

fn verify_with_playback_alias_context_traced(
    track: &Track,
    aliases: &crate::artist_credit_aliases::VerifiedPlaybackArtistAliases,
    candidate: &mut Candidate,
    audio: &acquisition::PreviewAudio,
    required: bool,
    level: crate::recording_match::MatchLevel,
    store: &Store,
    options: crate::recording_match::FlexibleMatchingOptions,
    trace: Option<&SourceTrace>,
) -> Option<VerifiedRecordingProof> {
    if let Some(proof) = verify_exact_direct_bandcamp_identity(track, candidate, audio, required) {
        return Some(proof);
    }
    if required && crate::bandcamp::requires_artist_release_proof(track, candidate) {
        if let Some(trace) = trace {
            trace.event(
                "bandcamp_artist_release_proof_rejected",
                "bandcamp",
                json!({}),
            );
        }
        return None;
    }
    let discogs_variant =
        discogs_credit_variant_for_fresh_caption(aliases, track, candidate, audio);
    let proof = policy_matching::verify_with_discogs_credit_variant_and_options_traced(
        track,
        aliases.tracks(),
        aliases.isrc_enriched(),
        aliases.verified_recording_isrc(),
        candidate,
        audio,
        required,
        level,
        store,
        discogs_variant.as_ref(),
        options,
        trace,
    );
    if required
        && proof.is_some()
        && exact_youtube_music_selection(track)
        && candidate.provider == "youtube"
        && candidate.id == track.id
    {
        if let Some(mut evidence) = trace
            .and_then(|trace| trace.startup_evidence.as_ref())
            .and_then(|item| item.lock().ok())
        {
            evidence.verified_candidate = true;
        }
    }
    proof
}

/// Verify an explicitly selected, exact Bandcamp source using only the fresh
/// track-page extraction. Keep the candidate unchanged unless every direct
/// source identity guard succeeds.
fn verify_exact_direct_bandcamp_identity(
    track: &Track,
    candidate: &mut Candidate,
    audio: &acquisition::PreviewAudio,
    required: bool,
) -> Option<VerifiedRecordingProof> {
    if !required || !crate::bandcamp::needs_fresh_exact_source(track, candidate) {
        return None;
    }
    let mut checked = candidate.clone();
    checked.id = track.id.clone();
    if !crate::bandcamp::exact_direct_source_identity_matches(track, &checked, audio) {
        return None;
    }

    checked.source_metadata = audio.source_metadata.clone();
    checked.chapters = audio.chapters.clone();
    checked.uploader = audio.source_metadata.as_ref().and_then(|metadata| {
        metadata["channel"]
            .as_str()
            .filter(|value| !value.is_empty())
            .or_else(|| {
                metadata["uploader"]
                    .as_str()
                    .filter(|value| !value.is_empty())
            })
            .map(str::to_owned)
    });
    checked.title = audio.resolved_title.clone()?;
    checked.duration_seconds = audio.duration_seconds;
    checked.confidence = "review".into();
    *candidate = checked;
    Some(VerifiedRecordingProof {
        kind: RecordingProofKind::VerifiedExtractor,
    })
}
fn plausible_artist_alias_block(track: &Track, candidate: &Candidate) -> bool {
    if candidate.permission == "restricted" {
        return false;
    }
    candidate_artist_spellings(candidate, None)
        .into_iter()
        .any(|artist| {
            if crate::matching::normalize(&artist) == crate::matching::normalize(&track.artist) {
                return false;
            }
            let mut probe = track.clone();
            probe.artist = artist;
            crate::source_fallback::playback_recording_matches(&probe, candidate)
                || crate::source_fallback::is_topic_playback_candidate(&probe, candidate)
                || crate::source_fallback::is_provisional_playback_candidate(&probe, candidate)
        })
}

fn valid_artist_alias_variant(track: &Track, variant: &Track) -> bool {
    let mut restored = variant.clone();
    restored.artist = track.artist.clone();
    &restored == track
}

fn valid_artist_alias_variant_with_proof(
    track: &Track,
    variant: &Track,
    isrc_enriched_aliases: &[Track],
) -> bool {
    if valid_artist_alias_variant(track, variant) {
        return true;
    }
    if !isrc_enriched_aliases.contains(variant) {
        return false;
    }
    let mut restored = variant.clone();
    restored.artist = track.artist.clone();
    restored.isrc = track.isrc.clone();
    &restored == track
}

fn rescore_candidate_with_verified_aliases(
    track: &Track,
    aliases: &[Track],
    isrc_enriched_aliases: &[Track],
    candidate: &mut Candidate,
) -> bool {
    if candidate.confidence != "low"
        || candidate.permission == "restricted"
        || candidate
            .reasons
            .iter()
            .any(|reason| reason.to_ascii_lowercase().contains("version conflicts"))
    {
        return false;
    }
    let mut best: Option<Candidate> = None;
    for identity in aliases.iter().filter(|variant| {
        valid_artist_alias_variant_with_proof(track, variant, isrc_enriched_aliases)
    }) {
        let mut rescored = candidate.clone();
        crate::matching::score_candidate(identity, &mut rescored);
        if rescored.confidence == "low"
            || rescored
                .reasons
                .iter()
                .any(|reason| reason.to_ascii_lowercase().contains("version conflicts"))
        {
            continue;
        }
        if best
            .as_ref()
            .is_none_or(|current| rescored.score > current.score)
        {
            best = Some(rescored);
        }
    }
    let Some(best) = best else {
        return false;
    };
    candidate.confidence = best.confidence;
    candidate.score = best.score;
    candidate
        .reasons
        .push("Confidence rescored against a verified artist-credit alias".into());
    true
}

fn conflicts_with_verified_recording_isrc(
    candidate: &Candidate,
    verified_recording_isrc: Option<&str>,
) -> bool {
    conflicts_with_verified_recording_isrc_metadata(
        candidate.source_metadata.as_ref(),
        verified_recording_isrc,
    )
}

fn conflicts_with_verified_recording_isrc_metadata(
    metadata: Option<&Value>,
    verified_recording_isrc: Option<&str>,
) -> bool {
    let Some(expected) = verified_recording_isrc else {
        return false;
    };
    metadata
        .and_then(|metadata| metadata.get("isrc"))
        .and_then(Value::as_str)
        .is_some_and(|actual| {
            !actual.trim().is_empty()
                && !crate::recording_identity::same_isrc(expected, actual.trim())
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CandidateGatePath {
    PolicyExact,
    PolicyProbable,
    PolicyInspect,
    PolicyAlternative,
    RecordingCanonical,
    RecordingVerifiedAlias,
    TopicCanonical,
    TopicVerifiedAlias,
    MusicCatalogLocator,
    ProvisionalCanonical,
    ProvisionalVerifiedAlias,
    Rejected,
}

impl CandidateGatePath {
    fn counter(self) -> &'static str {
        match self {
            Self::PolicyExact => "policyExact",
            Self::PolicyProbable => "policyProbable",
            Self::PolicyInspect => "policyInspect",
            Self::PolicyAlternative => "policyAlternative",
            Self::RecordingCanonical => "acceptedRecordingCanonical",
            Self::RecordingVerifiedAlias => "acceptedRecordingVerifiedAlias",
            Self::TopicCanonical => "acceptedTopicCanonical",
            Self::TopicVerifiedAlias => "acceptedTopicVerifiedAlias",
            Self::MusicCatalogLocator => "acceptedMusicCatalogLocator",
            Self::ProvisionalCanonical => "acceptedProvisionalCanonical",
            Self::ProvisionalVerifiedAlias => "acceptedProvisionalVerifiedAlias",
            Self::Rejected => "rejectedAllGates",
        }
    }

    fn accepted(self) -> bool {
        self != Self::Rejected
    }

    fn evidence_priority(self) -> u8 {
        match self {
            Self::PolicyExact => 0,
            Self::PolicyProbable => 1,
            Self::PolicyInspect => 2,
            Self::PolicyAlternative => 4,
            Self::RecordingCanonical | Self::RecordingVerifiedAlias => 0,
            Self::TopicCanonical | Self::TopicVerifiedAlias => 1,
            Self::MusicCatalogLocator => 2,
            Self::ProvisionalCanonical | Self::ProvisionalVerifiedAlias => 3,
            Self::Rejected => 3,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::PolicyExact => "policy_exact",
            Self::PolicyProbable => "policy_probable",
            Self::PolicyInspect => "policy_inspect",
            Self::PolicyAlternative => "policy_alternative",
            Self::RecordingCanonical => "recording_canonical",
            Self::RecordingVerifiedAlias => "recording_verified_alias",
            Self::TopicCanonical => "topic_canonical",
            Self::TopicVerifiedAlias => "topic_verified_alias",
            Self::MusicCatalogLocator => "music_catalog_locator",
            Self::ProvisionalCanonical => "provisional_canonical",
            Self::ProvisionalVerifiedAlias => "provisional_verified_alias",
            Self::Rejected => "rejected",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CandidateGateResult {
    path: CandidateGatePath,
    shared: policy_matching::SharedEvidenceRank,
    artist_alias_lookahead: bool,
}

impl CandidateGateResult {
    fn accepted(self) -> bool {
        self.path.accepted()
    }
}

#[derive(Debug)]
struct CompetingAlternativeVersions {
    version_signatures: Vec<Vec<String>>,
    candidate_ids: Vec<String>,
}

#[derive(Default)]
struct AlternativeVersionHistory {
    editions: std::collections::BTreeMap<Vec<String>, std::collections::BTreeSet<String>>,
}

/// Prevent a flexible request from extracting an arbitrary member of a set of
/// distinct plausible editions. Duplicate sources for one semantic version
/// remain eligible, and any same-recording Exact/Probable candidate wins first.
/// Runs at every level (Alternative relationships exist only in Flexible).
impl AlternativeVersionHistory {
    fn observe(
        &mut self,
        ranked: &[(Candidate, CandidateGateResult)],
    ) -> Option<CompetingAlternativeVersions> {
        let has_stronger_candidate = ranked.iter().any(|(_, gate)| {
            matches!(
                gate.shared.relationship,
                crate::recording_match::MatchRelationship::Exact
                    | crate::recording_match::MatchRelationship::Probable
            )
        });
        for (candidate, gate) in ranked {
            if gate.shared.relationship != crate::recording_match::MatchRelationship::Alternative {
                continue;
            }
            let mut text_values = Vec::new();
            if !candidate.title.trim().is_empty() {
                text_values.push(candidate.title.as_str());
            }
            if let Some(metadata) = candidate.source_metadata.as_ref() {
                for field in ["track", "catalogTitle"] {
                    if let Some(value) = metadata[field].as_str() {
                        text_values.push(value);
                    }
                }
            }
            // Release-only labels (remasters, restored editions) name the
            // same recording on another release: they never make two
            // candidates competing editions.
            let edition_version = |version: &str| {
                let category = crate::recording_identity::version_categories(version);
                !(category.known()
                    && category.release
                    && !category.performance
                    && !category.mix
                    && !category.cover)
            };
            let mut candidate_versions = std::collections::BTreeSet::new();
            for value in text_values {
                let parsed = crate::recording_identity::parse_recording_text(value);
                for version in parsed.semantic_versions() {
                    let normalized = crate::matching::normalize_version(version);
                    if !normalized.is_empty() && edition_version(version) {
                        candidate_versions.insert(normalized);
                    }
                }
            }
            if let Some(metadata) = candidate.source_metadata.as_ref() {
                for field in ["version", "mix"] {
                    if let Some(value) = metadata[field].as_str() {
                        // Structured version values use the same semantic
                        // annotation parser as title observations. Unknown text
                        // in a version-shaped field is not a version key.
                        let synthetic = format!("Candidate ({value})");
                        let parsed = crate::recording_identity::parse_recording_text(&synthetic);
                        for version in parsed.semantic_versions() {
                            let normalized = crate::matching::normalize_version(version);
                            if !normalized.is_empty() && edition_version(version) {
                                candidate_versions.insert(normalized);
                            }
                        }
                    }
                }
            }
            if candidate_versions.is_empty() {
                continue;
            }
            self.editions
                .entry(candidate_versions.into_iter().collect())
                .or_default()
                .insert(candidate.id.clone());
        }

        if has_stronger_candidate || self.editions.len() <= 1 {
            return None;
        }
        Some(CompetingAlternativeVersions {
            version_signatures: self.editions.keys().cloned().collect(),
            candidate_ids: self.editions.values().flatten().cloned().collect(),
        })
    }
}

/// Reuses the live outer gate predicates in their original short-circuit order
/// and records only the first accepting predicate family. The recording
/// predicate itself includes `topic_original_playback_matches`, so these
/// counters do not distinguish that internal Topic subpath from its other
/// recording matches. Independent evidence counters below are not causal
/// failure labels.
fn evaluate_candidate_gate(
    track: &Track,
    aliases: &[Track],
    candidate: &Candidate,
) -> CandidateGatePath {
    evaluate_candidate_gate_with_proofs(track, aliases, &[], None, candidate)
}

fn evaluate_candidate_gate_with_proofs(
    track: &Track,
    aliases: &[Track],
    isrc_enriched_aliases: &[Track],
    verified_recording_isrc: Option<&str>,
    candidate: &Candidate,
) -> CandidateGatePath {
    if conflicts_with_verified_recording_isrc(candidate, verified_recording_isrc) {
        return CandidateGatePath::Rejected;
    }
    if crate::source_fallback::playback_recording_matches(track, candidate) {
        return CandidateGatePath::RecordingCanonical;
    }
    if aliases
        .iter()
        .filter(|variant| {
            valid_artist_alias_variant_with_proof(track, variant, isrc_enriched_aliases)
        })
        .any(|variant| crate::source_fallback::playback_recording_matches(variant, candidate))
    {
        return CandidateGatePath::RecordingVerifiedAlias;
    }
    if crate::source_fallback::is_topic_playback_candidate(track, candidate) {
        return CandidateGatePath::TopicCanonical;
    }
    if crate::source_fallback::is_provisional_youtube_music_catalog_candidate(track, candidate)
        && crate::source_fallback::is_provisional_playback_candidate(track, candidate)
    {
        return CandidateGatePath::MusicCatalogLocator;
    }
    if aliases
        .iter()
        .filter(|variant| {
            valid_artist_alias_variant_with_proof(track, variant, isrc_enriched_aliases)
        })
        .any(|variant| crate::source_fallback::is_topic_playback_candidate(variant, candidate))
    {
        return CandidateGatePath::TopicVerifiedAlias;
    }
    if crate::source_fallback::is_provisional_playback_candidate(track, candidate) {
        return CandidateGatePath::ProvisionalCanonical;
    }
    if aliases
        .iter()
        .filter(|variant| {
            valid_artist_alias_variant_with_proof(track, variant, isrc_enriched_aliases)
        })
        .any(|variant| {
            crate::source_fallback::is_provisional_playback_candidate(variant, candidate)
        })
    {
        return CandidateGatePath::ProvisionalVerifiedAlias;
    }
    CandidateGatePath::Rejected
}

/// Evidence counters are collected only when SourceTrace is enabled. Duration
/// deltas are descriptive raw fields, not effective gate thresholds: Topic
/// matching allows 2s, provisional matching 7s, and Monochrome has an exact
/// catalog-title exception when requested duration is absent.
const MAX_CANDIDATE_GATE_ROWS: usize = 200;
// Include durations and a public locator without exceeding the event byte cap,
// even for the longest accepted SoundCloud page path.
const MAX_CANDIDATE_GATE_ROWS_PER_EVENT: usize = 6;

fn diagnostic_requested_version(track: &Track) -> String {
    let parsed = crate::recording_identity::parse_title(&track.title);
    crate::matching::normalize_version_for_title(
        &track.title,
        track
            .version
            .as_deref()
            .or(parsed.version.as_deref())
            .unwrap_or(""),
    )
}

#[derive(Default)]
struct CandidateGateEvidence {
    counts: std::collections::BTreeMap<&'static str, u64>,
    candidate_rows: Vec<Value>,
}

impl CandidateGateEvidence {
    fn new_if_trace_enabled(trace: &SourceTrace) -> Option<Self> {
        trace.is_enabled().then(Self::default)
    }

    fn increment(&mut self, key: &'static str) {
        *self.counts.entry(key).or_default() += 1;
    }

    fn observe(
        &mut self,
        track: &Track,
        aliases: &[Track],
        candidate: &Candidate,
        path: CandidateGatePath,
    ) {
        self.observe_with_proofs(track, aliases, &[], candidate, path, None);
    }

    fn observe_with_proofs(
        &mut self,
        track: &Track,
        aliases: &[Track],
        isrc_enriched_aliases: &[Track],
        candidate: &Candidate,
        path: CandidateGatePath,
        shared_diagnostic: Option<&policy_matching::SharedGateDiagnostic>,
    ) {
        self.increment("candidatesEvaluatedBeforeForegroundCap");
        self.increment(path.counter());
        let ordinal = self.counts["candidatesEvaluatedBeforeForegroundCap"] as usize;
        if self.candidate_rows.len() < MAX_CANDIDATE_GATE_ROWS {
            let provider_class = match candidate.provider.as_str() {
                "youtube" => "youtube",
                "soundcloud" => "soundcloud",
                "monochrome" => "monochrome",
                _ => "other",
            };
            let confidence_class = match candidate.confidence.as_str() {
                "high" => "high",
                "review" => "review",
                "low" => "low",
                _ => "unknown",
            };
            let permission_class = match candidate.permission.as_str() {
                "restricted" => "restricted",
                "unknown" => "unknown",
                "allowed" | "unrestricted" => "allowed",
                _ => "other",
            };
            let requested_version = diagnostic_requested_version(track);
            let candidate_title = crate::matching::normalize(&candidate.title);
            let requested_title = crate::matching::normalize(&track.title);
            let requested_title_phrase_present = !requested_title.is_empty()
                && format!(" {candidate_title} ").contains(&format!(" {requested_title} "));
            let catalog_title_exact = candidate
                .source_metadata
                .as_ref()
                .and_then(|metadata| metadata.get("catalogTitle"))
                .and_then(Value::as_str)
                .is_some_and(|title| crate::matching::normalize(title) == requested_title);
            let canonical_artist = crate::matching::normalize(&track.artist);
            let canonical_artist_phrase_present = !canonical_artist.is_empty()
                && format!(" {candidate_title} ").contains(&format!(" {canonical_artist} "));
            let verified_alias_artist_phrase_present = aliases
                .iter()
                .filter(|variant| {
                    valid_artist_alias_variant_with_proof(track, variant, isrc_enriched_aliases)
                })
                .any(|variant| {
                    let artist = crate::matching::normalize(&variant.artist);
                    !artist.is_empty()
                        && format!(" {candidate_title} ").contains(&format!(" {artist} "))
                });
            let duration_within_five_seconds = track
                .duration_seconds
                .filter(|value| value.is_finite() && *value > 0.0)
                .zip(
                    candidate
                        .duration_seconds
                        .filter(|value| value.is_finite() && *value > 0.0),
                )
                .is_some_and(|(expected, actual)| (expected - actual).abs() <= 5.0);
            let version_present = !requested_version.is_empty();
            let version_matches = !version_present
                || matches!(requested_version.as_str(), "original" | "original mix")
                || format!(" {candidate_title} ").contains(&format!(" {requested_version} "));
            let version_conflict_flag = candidate
                .reasons
                .iter()
                .any(|reason| reason.to_ascii_lowercase().contains("version conflicts"));
            let recording_canonical_match =
                crate::source_fallback::playback_recording_matches(track, candidate);
            let recording_verified_alias_match = aliases
                .iter()
                .filter(|variant| {
                    valid_artist_alias_variant_with_proof(track, variant, isrc_enriched_aliases)
                })
                .any(|variant| {
                    crate::source_fallback::playback_recording_matches(variant, candidate)
                });
            let topic_canonical_match =
                crate::source_fallback::is_topic_playback_candidate(track, candidate);
            let topic_verified_alias_match = aliases
                .iter()
                .filter(|variant| {
                    valid_artist_alias_variant_with_proof(track, variant, isrc_enriched_aliases)
                })
                .any(|variant| {
                    crate::source_fallback::is_topic_playback_candidate(variant, candidate)
                });
            let provisional_canonical_match =
                crate::source_fallback::is_provisional_playback_candidate(track, candidate);
            let provisional_verified_alias_match = aliases
                .iter()
                .filter(|variant| {
                    valid_artist_alias_variant_with_proof(track, variant, isrc_enriched_aliases)
                })
                .any(|variant| {
                    crate::source_fallback::is_provisional_playback_candidate(variant, candidate)
                });
            let mut row = json!({
                "ordinal": ordinal,
                "providerClass": provider_class,
                "catalogDurationSeconds": track.duration_seconds,
                "candidateDurationSeconds": candidate.duration_seconds,
                "confidenceClass": confidence_class,
                "permissionClass": permission_class,
                "gate": path.label(),
                "accepted": path.accepted(),
                "requestedTitlePhrasePresent": requested_title_phrase_present,
                "catalogTitleExact": catalog_title_exact,
                "canonicalArtistPhrasePresent": canonical_artist_phrase_present,
                "verifiedAliasArtistPhrasePresent": verified_alias_artist_phrase_present,
                "recordingCanonicalMatch": recording_canonical_match,
                "recordingVerifiedAliasMatch": recording_verified_alias_match,
                "topicCanonicalMatch": topic_canonical_match,
                "topicVerifiedAliasMatch": topic_verified_alias_match,
                "provisionalCanonicalMatch": provisional_canonical_match,
                "provisionalVerifiedAliasMatch": provisional_verified_alias_match,
                "descriptiveDurationWithinFiveSeconds": duration_within_five_seconds,
                "requestedVersionPresent": version_present,
                "descriptiveVersionTextPresentOrNotRequired": version_matches,
                "versionConflictFlag": version_conflict_flag,
            });
            if let Some(source_page_url) =
                crate::playback_diagnostics::public_source_page(&candidate.url)
            {
                row["sourcePageUrl"] = json!(source_page_url);
            }
            if let Some(sanitized_title) =
                crate::playback_diagnostics::sanitize_candidate_title(&candidate.title)
            {
                row["sanitizedCandidateTitle"] = json!(sanitized_title);
            }
            if let Some(shared) = shared_diagnostic {
                row["sharedAction"] = json!(shared.action);
                row["sharedRelationship"] = json!(shared.relationship);
                row["sharedReasons"] = json!(shared.reasons);
                row["sharedDimensions"] = json!(shared.dimensions);
            }
            self.candidate_rows.push(row);
        }
        if candidate.permission == "restricted" {
            self.increment("permissionRestricted");
        }
        if candidate.confidence == "low" {
            self.increment("confidenceLow");
        }
        if candidate
            .reasons
            .iter()
            .any(|reason| reason.to_ascii_lowercase().contains("version conflicts"))
        {
            self.increment("versionConflictReasonFlagAsciiCaseInsensitive");
        }
        let expected_version = diagnostic_requested_version(track);
        if !expected_version.is_empty() {
            self.increment("requestedVersionPresent");
        }
        if !expected_version.is_empty()
            && format!(" {} ", crate::matching::normalize(&candidate.title))
                .contains(&format!(" {expected_version} "))
        {
            self.increment("requestedVersionTextPresentInCandidateTitle");
        }
        let expected_duration = track
            .duration_seconds
            .filter(|value| value.is_finite() && *value > 0.0);
        let candidate_duration = candidate
            .duration_seconds
            .filter(|value| value.is_finite() && *value > 0.0);
        if expected_duration.is_none() {
            self.increment("expectedDurationMissingOrInvalid");
        }
        if candidate_duration.is_none() {
            self.increment("candidateDurationMissingOrInvalid");
        }
        if let (Some(expected), Some(actual)) = (expected_duration, candidate_duration) {
            if (expected - actual).abs() <= 5.0 {
                self.increment("durationDeltaLe5s");
            } else {
                self.increment("durationDeltaGt5s");
            }
        }
        let requested_title = crate::matching::normalize(&track.title);
        let candidate_title = crate::matching::normalize(&candidate.title);
        if !requested_title.is_empty()
            && format!(" {candidate_title} ").contains(&format!(" {requested_title} "))
        {
            self.increment("requestedTitlePhrasePresentInCandidateTitle");
        }
        let canonical_artist = crate::matching::normalize(&track.artist);
        if !canonical_artist.is_empty()
            && format!(" {candidate_title} ").contains(&format!(" {canonical_artist} "))
        {
            self.increment("canonicalArtistPhrasePresentInCandidateTitle");
        }
        for alias in aliases.iter().filter(|variant| {
            valid_artist_alias_variant_with_proof(track, variant, isrc_enriched_aliases)
        }) {
            let alias_artist = crate::matching::normalize(&alias.artist);
            if !alias_artist.is_empty()
                && format!(" {candidate_title} ").contains(&format!(" {alias_artist} "))
            {
                self.increment("verifiedAliasArtistPhrasePresentInCandidateTitle");
                break;
            }
        }
        if candidate.provider == "monochrome"
            && candidate
                .source_metadata
                .as_ref()
                .and_then(|metadata| metadata.get("catalogTitle"))
                .and_then(Value::as_str)
                .is_some_and(|title| crate::matching::normalize(title) == requested_title)
        {
            self.increment("monochromeCatalogTitleExact");
        }
        let normalize_credit = |value: &str| {
            crate::matching::normalize(
                &value
                    .to_lowercase()
                    .replace('&', " and ")
                    .replace(',', " and "),
            )
            .split_whitespace()
            .map(|word| match word {
                "feat" | "featuring" => "and",
                other => other,
            })
            .collect::<Vec<_>>()
            .join(" ")
        };
        let uploader = normalize_credit(candidate.uploader.as_deref().unwrap_or_default());
        if !uploader.is_empty() && uploader == normalize_credit(&track.artist) {
            self.increment("uploaderMatchesCanonicalArtistCredit");
        }
        if !uploader.is_empty()
            && aliases
                .iter()
                .filter(|variant| {
                    valid_artist_alias_variant_with_proof(track, variant, isrc_enriched_aliases)
                })
                .any(|variant| uploader == normalize_credit(&variant.artist))
        {
            self.increment("uploaderMatchesVerifiedAliasCredit");
        }
    }
}

fn playback_recording_matches_with_aliases(
    track: &Track,
    aliases: &[Track],
    candidate: &Candidate,
) -> bool {
    playback_recording_matches_with_proofs(track, aliases, &[], None, candidate)
}

fn playback_recording_matches_with_proofs(
    track: &Track,
    aliases: &[Track],
    isrc_enriched_aliases: &[Track],
    verified_recording_isrc: Option<&str>,
    candidate: &Candidate,
) -> bool {
    !conflicts_with_verified_recording_isrc(candidate, verified_recording_isrc)
        && (crate::source_fallback::playback_recording_matches(track, candidate)
            || aliases
                .iter()
                .filter(|variant| {
                    valid_artist_alias_variant_with_proof(track, variant, isrc_enriched_aliases)
                })
                .any(|variant| {
                    crate::source_fallback::playback_recording_matches(variant, candidate)
                }))
}

fn topic_playback_matches_with_aliases(
    track: &Track,
    aliases: &[Track],
    candidate: &Candidate,
) -> bool {
    topic_playback_matches_with_proofs(track, aliases, &[], None, candidate)
}

fn topic_playback_matches_with_proofs(
    track: &Track,
    aliases: &[Track],
    isrc_enriched_aliases: &[Track],
    verified_recording_isrc: Option<&str>,
    candidate: &Candidate,
) -> bool {
    !conflicts_with_verified_recording_isrc(candidate, verified_recording_isrc)
        && (crate::source_fallback::is_topic_playback_candidate(track, candidate)
            || aliases
                .iter()
                .filter(|variant| {
                    valid_artist_alias_variant_with_proof(track, variant, isrc_enriched_aliases)
                })
                .any(|variant| {
                    crate::source_fallback::is_topic_playback_candidate(variant, candidate)
                }))
}

fn provisional_playback_matches_with_aliases(
    track: &Track,
    aliases: &[Track],
    candidate: &Candidate,
) -> bool {
    provisional_playback_matches_with_proofs(track, aliases, &[], None, candidate)
}

fn provisional_playback_matches_with_proofs(
    track: &Track,
    aliases: &[Track],
    isrc_enriched_aliases: &[Track],
    verified_recording_isrc: Option<&str>,
    candidate: &Candidate,
) -> bool {
    !conflicts_with_verified_recording_isrc(candidate, verified_recording_isrc)
        && (crate::source_fallback::is_provisional_playback_candidate(track, candidate)
            || aliases
                .iter()
                .filter(|variant| {
                    valid_artist_alias_variant_with_proof(track, variant, isrc_enriched_aliases)
                })
                .any(|variant| {
                    crate::source_fallback::is_provisional_playback_candidate(variant, candidate)
                }))
}

fn accept_resolved_identity_with_aliases(
    track: &Track,
    aliases: &[Track],
    candidate: &mut Candidate,
    audio: &acquisition::PreviewAudio,
    required: bool,
) -> bool {
    accept_resolved_identity_with_aliases_and_proofs(
        track,
        aliases,
        &[],
        None,
        candidate,
        audio,
        required,
    )
}

fn accept_resolved_identity_with_aliases_and_proofs(
    track: &Track,
    aliases: &[Track],
    isrc_enriched_aliases: &[Track],
    verified_recording_isrc: Option<&str>,
    candidate: &mut Candidate,
    audio: &acquisition::PreviewAudio,
    required: bool,
) -> bool {
    verify_resolved_identity_with_aliases_and_proofs(
        track,
        aliases,
        isrc_enriched_aliases,
        verified_recording_isrc,
        candidate,
        audio,
        required,
    )
    .is_some()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RecordingProofKind {
    Recording,
    VerifiedExtractor,
    TopicCreditSuperset,
    YoutubeMusicCatalog,
    ExplicitSource,
}

impl RecordingProofKind {
    fn diagnostic_label(self) -> &'static str {
        match self {
            Self::Recording => "recording",
            Self::VerifiedExtractor => "verified_extractor",
            Self::TopicCreditSuperset => "topic_credit_superset",
            Self::YoutubeMusicCatalog => "youtube_music_catalog",
            Self::ExplicitSource => "explicit_source",
        }
    }
}

/// Produced only by fresh resolved-identity verification. V2 proofs retain a
/// few fresh YouTube source facts so a direct resolver can verify it is still
/// serving the exact source accepted by the existing identity gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct VerifiedRecordingProof {
    kind: RecordingProofKind,
}

/// Fresh YouTube source facts. ExplicitSource authority is operation-local
/// provider selection, never a persisted recording crosswalk or artist proof.
#[derive(Clone, PartialEq)]
struct VerifiedYoutubeRecordingAnchors {
    kind: RecordingProofKind,
    video_id: String,
    channel_id: String,
    title: String,
    duration_seconds: f64,
}

pub(crate) fn same_candidate_search_row(left: &Candidate, right: &Candidate) -> bool {
    left.provider == right.provider
        && left.id == right.id
        && left.url == right.url
        && left.title == right.title
        && left.uploader == right.uploader
        && left.duration_seconds == right.duration_seconds
        && left.source_metadata == right.source_metadata
}

#[cfg(feature = "playback-early-candidate-experiment")]
fn early_candidate_gate(path: CandidateGatePath) -> bool {
    path == CandidateGatePath::RecordingVerifiedAlias
}

#[cfg(feature = "playback-early-candidate-experiment")]
struct EarlyCandidateAttempt {
    search_candidate: Candidate,
    result: Result<(Candidate, acquisition::PreviewAudio, VerifiedRecordingProof), String>,
}

impl VerifiedRecordingProof {
    fn diagnostic_label(self) -> &'static str {
        self.kind.diagnostic_label()
    }

    fn persisted(
        self,
        candidate: &Candidate,
        audio: &acquisition::PreviewAudio,
    ) -> Option<serde_json::Value> {
        let kind = match self.kind {
            RecordingProofKind::Recording => "recording",
            RecordingProofKind::VerifiedExtractor => "verified_extractor",
            RecordingProofKind::TopicCreditSuperset => "topic_credit_superset",
            RecordingProofKind::YoutubeMusicCatalog => "youtube_music_catalog",
            RecordingProofKind::ExplicitSource => return None,
        };
        if let Some(proof) = persisted_v2_youtube_recording_anchors(self.kind, candidate, audio) {
            return Some(proof);
        }
        Some(json!({"version":1,"kind":kind}))
    }

    fn catalog_locator(value: Option<&serde_json::Value>, expected_video_id: &str) -> bool {
        value.is_some_and(|value| {
            (value["version"].as_u64() == Some(1)
                && value["kind"].as_str() == Some("youtube_music_catalog"))
                || parse_v2_youtube_recording_anchors(value, expected_video_id)
                    .is_some_and(|anchors| anchors.kind == RecordingProofKind::YoutubeMusicCatalog)
        })
    }
}

fn persisted_v2_youtube_recording_anchors(
    kind: RecordingProofKind,
    candidate: &Candidate,
    audio: &acquisition::PreviewAudio,
) -> Option<serde_json::Value> {
    let video_id = candidate.id.strip_prefix("youtube:")?;
    if candidate.provider != "youtube"
        || !valid_youtube_video_id(video_id)
        || audio.resolved_provider_id.as_deref() != Some(video_id)
        || audio.source_metadata.as_ref().is_none_or(|metadata| {
            metadata["provider"].as_str() != Some("youtube")
                || (kind == RecordingProofKind::YoutubeMusicCatalog
                    && metadata["channelIsVerified"].as_bool() != Some(true))
        })
    {
        return None;
    }
    let channel_id = audio.source_metadata.as_ref()?.get("channelId")?.as_str()?;
    let title = audio.resolved_title.as_deref()?;
    let duration_seconds = audio.duration_seconds?;
    if !valid_youtube_channel_id(channel_id)
        || !valid_anchor_title(title)
        || !valid_anchor_duration(duration_seconds)
    {
        return None;
    }
    let proof_kind = match kind {
        RecordingProofKind::Recording => "recording",
        RecordingProofKind::VerifiedExtractor => "verified_extractor",
        RecordingProofKind::TopicCreditSuperset => "topic_credit_superset",
        RecordingProofKind::YoutubeMusicCatalog => "youtube_music_catalog",
        RecordingProofKind::ExplicitSource => return None,
    };
    Some(json!({"version":2,"kind":proof_kind,
        "videoId":video_id,"channelId":channel_id,"title":title,
        "durationSeconds":duration_seconds}))
}

fn valid_youtube_video_id(value: &str) -> bool {
    value.len() == 11
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn valid_youtube_channel_id(value: &str) -> bool {
    value.len() == 24
        && value.starts_with("UC")
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn valid_anchor_title(value: &str) -> bool {
    !value.trim().is_empty()
        && value.chars().count() <= 512
        && !value.chars().any(char::is_control)
        && !crate::matching::normalize(value).is_empty()
}

fn valid_anchor_duration(value: f64) -> bool {
    value.is_finite() && (5.0..=86_400.0).contains(&value)
}

fn parse_v2_youtube_recording_anchors(
    value: &serde_json::Value,
    expected_video_id: &str,
) -> Option<VerifiedYoutubeRecordingAnchors> {
    let object = value.as_object()?;
    let kind = match value["kind"].as_str()? {
        "recording" => RecordingProofKind::Recording,
        "verified_extractor" => RecordingProofKind::VerifiedExtractor,
        "topic_credit_superset" => RecordingProofKind::TopicCreditSuperset,
        "youtube_music_catalog" => RecordingProofKind::YoutubeMusicCatalog,
        _ => return None,
    };
    if object.len() != 6 || value["version"].as_u64() != Some(2) {
        return None;
    }
    let video_id = value["videoId"].as_str()?;
    let channel_id = value["channelId"].as_str()?;
    let title = value["title"].as_str()?;
    let duration_seconds = value["durationSeconds"].as_f64()?;
    if video_id != expected_video_id
        || !valid_youtube_video_id(video_id)
        || !valid_youtube_channel_id(channel_id)
        || !valid_anchor_title(title)
        || !valid_anchor_duration(duration_seconds)
    {
        return None;
    }
    Some(VerifiedYoutubeRecordingAnchors {
        kind,
        video_id: video_id.to_owned(),
        channel_id: channel_id.to_owned(),
        title: title.to_owned(),
        duration_seconds,
    })
}

/// Derive recovery anchors only from the fresh extractor response that just
/// passed the existing recording gate in this operation. A saved/search sidecar
/// cannot authorize a different transport or manufacture artist verification.
fn fresh_denied_source_recovery_anchors(
    track: &Track,
    candidate: &Candidate,
    audio: &acquisition::PreviewAudio,
    proof: Option<VerifiedRecordingProof>,
    error: &str,
    pinned: bool,
    attempt_limit: usize,
    trace: &SourceTrace,
    settings: &Settings,
) -> Option<VerifiedYoutubeRecordingAnchors> {
    let proof = proof?;
    recoverable_source_transport_status(error)?;
    if pinned
        || !crate::acquisition::uses_managed_ytdlp(&settings.yt_dlp_path)
        || !audio.resolved_title.as_ref().is_some_and(|title| {
            crate::matching::normalize(title) == crate::matching::normalize(&candidate.title)
        })
        || audio.duration_seconds != candidate.duration_seconds
        || proof.kind == RecordingProofKind::ExplicitSource
        || !audio.provider_session_current()
        || audio
            .chapters
            .as_ref()
            .is_some_and(|chapters| !chapters.is_empty())
        || trace
            .native_operation_id
            .as_deref()
            .is_some_and(|id| id.starts_with("preparation:"))
    {
        return None;
    }
    let value = persisted_v2_youtube_recording_anchors(proof.kind, candidate, audio)?;
    let anchors = mapped_youtube_anchors(track, candidate, Some(&value), attempt_limit)?;
    (anchors.kind == proof.kind).then_some(anchors)
}

fn captured_youtube_playlist_link(track: &Track, id: &str) -> bool {
    let has_video = |url: &str| {
        acquisition::validate_source_url(url, "youtube").is_ok()
            && acquisition::youtube_video_id(url).as_deref() == Some(id)
    };
    track.provider == "youtube"
        && track.provider_id == id
        && track.id == format!("youtube:{id}")
        && track.local_path.is_none()
        && track.asset_id.is_none()
        && track.provenance["browserImport"] == true
        && track.provenance["captureProvider"] == "youtube"
        && matches!(
            track.provenance["sourceKind"].as_str(),
            Some("playlist" | "collection")
        )
        && has_video(track.source_url.as_str())
        && track.provenance["rawCaptures"]
            .as_array()
            .is_some_and(|captures| {
                captures.iter().any(|capture| {
                    capture["providerId"].as_str() == Some(id)
                        && capture["sourceUrl"].as_str().is_some_and(has_video)
                })
            })
}

fn playlist_transport_recovery_deadline(deadline: PlaybackDeadline) -> Option<PlaybackDeadline> {
    let latest = deadline.instant().checked_sub(Duration::from_secs(8))?;
    let now = tokio::time::Instant::now();
    (latest.saturating_duration_since(now) >= Duration::from_millis(250))
        .then(|| PlaybackDeadline::at(latest.min(now + Duration::from_secs(2))))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExplicitYoutubeTransportScope {
    Catalog,
    Playlist,
}

/// Bind a selected catalog preview or preserved playlist link to the video
/// accepted in this operation. This supports transport recovery without a
/// recording crosswalk.
fn fresh_explicit_youtube_transport_anchors(
    track: &Track,
    candidate: &Candidate,
    audio: &acquisition::PreviewAudio,
    proof: Option<VerifiedRecordingProof>,
    explicitly_selected: bool,
    pinned: bool,
    attempt_limit: usize,
    trace: &SourceTrace,
    settings: &Settings,
    direct_transport_enabled: bool,
    deadline: PlaybackDeadline,
) -> Option<(
    VerifiedYoutubeRecordingAnchors,
    ExplicitYoutubeTransportScope,
)> {
    let id = candidate.id.strip_prefix("youtube:")?;
    let captured_link = captured_youtube_playlist_link(track, id);
    let original_playlist_link = trace
        .original_playlist_youtube_link
        .as_ref()
        .is_some_and(|link| link.matches(track, candidate));
    let scope = if captured_link || original_playlist_link {
        ExplicitYoutubeTransportScope::Playlist
    } else if track.provider == "catalog" {
        ExplicitYoutubeTransportScope::Catalog
    } else {
        return None;
    };
    let valid_format = match audio.selected_format_id.as_deref() {
        Some("140") => !audio.selected_format_has_video,
        Some("18") => captured_link && audio.selected_format_has_video,
        _ => false,
    };
    let opportunity = match scope {
        ExplicitYoutubeTransportScope::Playlist => playlist_transport_recovery_deadline(deadline),
        ExplicitYoutubeTransportScope::Catalog => direct_youtube_recovery_deadline(deadline),
    };
    if !explicitly_selected
        || !pinned
        || proof?.kind != RecordingProofKind::ExplicitSource
        || attempt_limit != 2
        || trace.extraction_attempts_used() != 1
        || !direct_youtube_foreground_context(trace)
        || !direct_transport_enabled
        || !acquisition::uses_managed_ytdlp(&settings.yt_dlp_path)
        || opportunity.is_none()
        || candidate.provider != "youtube"
        || candidate.source.is_some()
        || track.playback_range.is_some()
        || !valid_format
        || candidate
            .chapters
            .as_ref()
            .is_some_and(|chapters| !chapters.is_empty())
        || audio
            .chapters
            .as_ref()
            .is_some_and(|chapters| !chapters.is_empty())
        || track.provenance["chapters"]
            .as_array()
            .is_some_and(|chapters| !chapters.is_empty())
        || audio.provider_session.is_none()
        || !audio.provider_session_current()
    {
        return None;
    }
    if !valid_youtube_video_id(id)
        || acquisition::validate_source_url(&candidate.url, "youtube").is_err()
        || acquisition::youtube_video_id(&candidate.url).as_deref() != Some(id)
        || audio.resolved_provider_id.as_deref() != Some(id)
        || audio.duration_seconds != candidate.duration_seconds
        || audio.resolved_title.as_deref().is_none_or(|title| {
            crate::matching::normalize(title) != crate::matching::normalize(&candidate.title)
        })
    {
        return None;
    }
    let metadata = audio.source_metadata.as_ref()?;
    let channel = metadata["channelId"].as_str()?;
    let title = audio.resolved_title.as_deref()?;
    let duration = audio.duration_seconds?;
    if metadata["provider"].as_str() != Some("youtube")
        || (scope == ExplicitYoutubeTransportScope::Playlist
            && (metadata["sourceMetadataOrigin"] != "ytDlpFullInfo"
                || metadata["resolvedProviderId"].as_str() != Some(id)))
        || !valid_youtube_channel_id(channel)
        || !valid_anchor_title(title)
        || !valid_anchor_duration(duration)
    {
        return None;
    }
    Some((
        VerifiedYoutubeRecordingAnchors {
            kind: RecordingProofKind::ExplicitSource,
            video_id: id.to_owned(),
            channel_id: channel.to_owned(),
            title: title.to_owned(),
            duration_seconds: duration,
        },
        scope,
    ))
}

fn recoverable_source_transport_status(error: &str) -> Option<u16> {
    // The shared failure classifier intentionally treats only 4xx/5xx as HTTP
    // failures. Read a redirect code here only from explicit status syntax; this
    // recovery retries the same verified ID through AAC and never follows the
    // redirect response.
    let status = crate::playback_failure::classify(error)
        .http_status
        .or_else(|| explicit_redirect_status(error))?;
    matches!(status, 301 | 302 | 303 | 307 | 308 | 403).then_some(status)
}

fn explicit_redirect_status(error: &str) -> Option<u16> {
    let message = error.to_ascii_lowercase();
    for (index, _) in message.char_indices() {
        let remaining = &message[index..];
        for prefix in [
            "http error ",
            "http status ",
            "http ",
            "status code ",
            "status ",
        ] {
            if let Some(tail) = remaining.strip_prefix(prefix) {
                let digits: String = tail.chars().take_while(char::is_ascii_digit).collect();
                let status = digits.parse::<u16>().ok()?;
                if matches!(status, 301 | 302 | 303 | 307 | 308) {
                    return Some(status);
                }
            }
        }
    }
    None
}

async fn validate_or_recover_denied_source(
    acquisition: &AcquisitionManager,
    track: &Track,
    settings: &Settings,
    candidate: &Candidate,
    audio: acquisition::PreviewAudio,
    proof: Option<VerifiedRecordingProof>,
    pinned: bool,
    explicitly_selected: bool,
    attempt_limit: usize,
    cancel: watch::Receiver<bool>,
    trace: &SourceTrace,
    deadline: PlaybackDeadline,
) -> Result<acquisition::PreviewAudio, String> {
    let explicit = fresh_explicit_youtube_transport_anchors(
        track,
        candidate,
        &audio,
        proof,
        explicitly_selected,
        pinned,
        attempt_limit,
        trace,
        settings,
        direct_youtube_enabled(),
        deadline,
    );
    let mut validation_trace = trace.clone();
    validation_trace.skip_youtube_forbidden_retry = fresh_denied_source_recovery_anchors(
        track,
        candidate,
        &audio,
        proof,
        "HTTP 403",
        pinned,
        attempt_limit,
        trace,
        settings,
    )
    .is_some()
        // Playlist links retain the normal same-URL retry before recovery.
        || explicit
            .as_ref()
            .is_some_and(|(_, scope)| *scope == ExplicitYoutubeTransportScope::Catalog);
    // The forced managed mweb client is SABR-only for adaptive formats, so
    // yt-dlp can only return muxed format 18 whose signed URL googlevideo
    // refuses with HTTP 403. Probing that URL first costs a round trip (and
    // sometimes a same-URL retry) before the verified AAC transport is used.
    // Go to the verified same-ID transport first; keep the ordinary probe as
    // the fallback when the pre-emptive transport is unavailable.
    let preempt_sabr_fallback =
        youtube_sabr_muxed_fallback(candidate, &audio) && audio.provider_session_current();
    let mut preempted = false;
    if preempt_sabr_fallback {
        let anchors = explicit.clone().or_else(|| {
            fresh_denied_source_recovery_anchors(
                track,
                candidate,
                &audio,
                proof,
                "HTTP 403",
                pinned,
                attempt_limit,
                trace,
                settings,
            )
            .map(|anchors| (anchors, ExplicitYoutubeTransportScope::Catalog))
        });
        if let Some((anchors, scope)) = anchors {
            preempted = true;
            let explicitly_selected_recovery = explicit.is_some();
            let playlist_link =
                explicitly_selected_recovery && scope == ExplicitYoutubeTransportScope::Playlist;
            if let Some(recovered) = run_verified_source_transport_recovery(
                acquisition,
                candidate,
                &audio,
                &anchors,
                explicitly_selected_recovery,
                playlist_link,
                Some(403),
                cancel.clone(),
                trace,
                deadline,
            )
            .await?
            {
                return Ok(recovered);
            }
        }
    }
    match acquisition
        .validate_playback_audio_traced(
            candidate,
            audio.clone(),
            cancel.clone(),
            validation_trace,
            deadline,
        )
        .await
    {
        Ok(validated) => Ok(validated),
        // The single verified transport recovery was already spent above.
        Err(error) if preempted => Err(error),
        Err(error) => {
            let explicit = explicit.filter(|_| {
                crate::playback_failure::classify(&error).http_status == Some(403)
                    && audio.provider_session_current()
            });
            let explicitly_selected_recovery = explicit.is_some();
            let playlist_link = explicit
                .as_ref()
                .is_some_and(|(_, scope)| *scope == ExplicitYoutubeTransportScope::Playlist);
            let Some(anchors) = explicit.map(|(anchors, _)| anchors).or_else(|| {
                fresh_denied_source_recovery_anchors(
                    track,
                    candidate,
                    &audio,
                    proof,
                    &error,
                    pinned,
                    attempt_limit,
                    trace,
                    settings,
                )
            }) else {
                return Err(error);
            };
            match run_verified_source_transport_recovery(
                acquisition,
                candidate,
                &audio,
                &anchors,
                explicitly_selected_recovery,
                playlist_link,
                recoverable_source_transport_status(&error),
                cancel,
                trace,
                deadline,
            )
            .await?
            {
                Some(recovered) => Ok(recovered),
                None => Err(error),
            }
        }
    }
}

/// yt-dlp's forced mweb extraction fell back to muxed format 18 because the
/// client's adaptive https formats are SABR-only. That URL is refused (HTTP 403).
fn youtube_sabr_muxed_fallback(candidate: &Candidate, audio: &acquisition::PreviewAudio) -> bool {
    candidate.provider == "youtube"
        && audio.selected_format_id.as_deref() == Some("18")
        && audio.selected_format_has_video
        && url::Url::parse(&audio.url).is_ok_and(|url| {
            url.host_str()
                .is_some_and(|host| host.ends_with(".googlevideo.com"))
                && url
                    .query_pairs()
                    .any(|(key, value)| key == "c" && value.eq_ignore_ascii_case("MWEB"))
        })
}

/// One verified same-ID AAC transport attempt for a source whose identity was
/// accepted in this operation. `Ok(None)` means the attempt was unavailable or
/// failed without a terminal error, so the caller keeps its original outcome.
async fn run_verified_source_transport_recovery(
    acquisition: &AcquisitionManager,
    candidate: &Candidate,
    audio: &acquisition::PreviewAudio,
    anchors: &VerifiedYoutubeRecordingAnchors,
    explicitly_selected_recovery: bool,
    playlist_link: bool,
    http_status: Option<u16>,
    cancel: watch::Receiver<bool>,
    trace: &SourceTrace,
    deadline: PlaybackDeadline,
) -> Result<Option<acquisition::PreviewAudio>, String> {
    trace.event(
        "verified_source_transport_recovery_start",
        "youtube",
        json!({"httpStatus":http_status}),
    );
    // AAC preserves the existing seekable MP4 path on macOS WebView;
    // the experimental Opus first-choice route remains opt-in.
    let opportunity: fn(PlaybackDeadline) -> Option<PlaybackDeadline> = if playlist_link {
        playlist_transport_recovery_deadline
    } else {
        direct_youtube_recovery_deadline
    };
    let recovered = try_direct_youtube_mapped_with_opportunity(
        acquisition,
        candidate,
        anchors,
        cancel,
        trace,
        deadline,
        opportunity,
        // Leave the playlist link's second extraction available when
        // alternate transport fails. Recovery has one shared slot.
        !explicitly_selected_recovery || playlist_link,
        |id, budget, cancel| async move {
            crate::youtube_direct_experiment::resolve_explicit_aac(&id, budget, cancel).await
        },
        |audio, cancel, trace, deadline| {
            acquisition
                .validate_playback_audio_uncached_traced(candidate, audio, cancel, trace, deadline)
        },
    )
    .await?;
    trace.event(
        "verified_source_transport_recovery_end",
        "youtube",
        json!({"ok":recovered.is_some()}),
    );
    match recovered {
        Some(mut recovered) => {
            if explicitly_selected_recovery && !audio.provider_session_current() {
                return Err("Audio source provider session changed during resolution".into());
            }
            // ID, channel, title and duration matched the fresh identity
            // above, and the new URL passed uncached access validation.
            // Preserve that same-operation evidence for mapping writes.
            recovered.source_metadata = audio.source_metadata.clone();
            Ok(Some(recovered))
        }
        None => Ok(None),
    }
}

fn verify_resolved_identity_with_aliases_and_proofs(
    track: &Track,
    aliases: &[Track],
    isrc_enriched_aliases: &[Track],
    verified_recording_isrc: Option<&str>,
    candidate: &mut Candidate,
    audio: &acquisition::PreviewAudio,
    required: bool,
) -> Option<VerifiedRecordingProof> {
    if conflicts_with_verified_recording_isrc(candidate, verified_recording_isrc)
        || conflicts_with_verified_recording_isrc_metadata(
            audio.source_metadata.as_ref(),
            verified_recording_isrc,
        )
    {
        return None;
    }
    let original = candidate.clone();
    let mut checked = original.clone();
    if let Some(proof) = verify_resolved_identity(track, &mut checked, audio, required) {
        *candidate = checked;
        return Some(proof);
    }
    for variant in aliases.iter().filter(|variant| {
        valid_artist_alias_variant_with_proof(track, variant, isrc_enriched_aliases)
    }) {
        let mut checked = original.clone();
        if let Some(proof) = verify_resolved_identity(variant, &mut checked, audio, required) {
            *candidate = checked;
            return Some(proof);
        }
    }
    None
}

#[cfg(feature = "playback-early-candidate-experiment")]
async fn verify_early_playback_candidate(
    acquisition: &AcquisitionManager,
    track: &Track,
    aliases: &mut crate::artist_credit_aliases::VerifiedPlaybackArtistAliases,
    mut candidate: Candidate,
    settings: &Settings,
    cancel: watch::Receiver<bool>,
    trace: &SourceTrace,
    deadline: PlaybackDeadline,
) -> Result<(Candidate, acquisition::PreviewAudio, VerifiedRecordingProof), String> {
    let store = acquisition.alias_store();
    let started = Instant::now();
    let provider = candidate.provider.clone();
    trace.event(
        "early_candidate_verification_start",
        &provider,
        json!({"candidateCount":1,"sharedExtractionAttemptsUsed":trace.extraction_attempts_used(),"sharedExtractionBudgetLimit":2}),
    );
    let prepared_alternate = std::sync::Arc::new(std::sync::Mutex::new(None));
    let work = async {
        let audio = acquisition
            .extract_playback_audio_traced_preparing_alternate(
                &candidate,
                settings,
                cancel.clone(),
                trace.clone(),
                deadline,
                Some(prepared_alternate),
            )
            .await?;
        include_candidate_aliases(aliases, track, &candidate, Some(&audio));
        let proof = verify_with_playback_alias_context_traced(
            track,
            aliases,
            &mut candidate,
            &audio,
            true,
            settings.matching_level,
            &store,
            settings.flexible_matching,
            Some(trace),
        )
        .ok_or_else(|| {
            "The resolved audio source identity does not match this recording".to_owned()
        })?;
        let audio = acquisition
            .validate_playback_audio_traced(
                &candidate,
                audio,
                cancel.clone(),
                trace.clone(),
                deadline,
            )
            .await?;
        Ok::<_, String>((candidate, audio, proof))
    };
    let result = tokio::select! {
        biased;
        _ = wait_for_cancellation(cancel.clone()) => Err("Cancelled".into()),
        result = tokio::time::timeout(deadline.remaining(), work) => {
            result.unwrap_or_else(|_| Err(PLAYBACK_DEADLINE_MESSAGE.into()))
        }
    };
    let (outcome, proof_kind) = match &result {
        Ok((_, _, proof)) => (
            "verified",
            match proof.kind {
                RecordingProofKind::Recording => "recording",
                RecordingProofKind::VerifiedExtractor => "verified_extractor",
                RecordingProofKind::TopicCreditSuperset => "topic_credit_superset",
                RecordingProofKind::YoutubeMusicCatalog => "youtube_music_catalog",
                RecordingProofKind::ExplicitSource => "explicit_source",
            },
        ),
        Err(error) if error == "Cancelled" => ("cancelled", "none"),
        Err(error) if error == PLAYBACK_DEADLINE_MESSAGE => ("deadline", "none"),
        Err(_) => ("rejected_or_failed", "none"),
    };
    trace.event(
        "early_candidate_verification_end",
        &provider,
        json!({"outcome":outcome,"proofKind":proof_kind,"durationMs":started.elapsed().as_secs_f64()*1000.0,"sharedExtractionAttemptsUsed":trace.extraction_attempts_used(),"sharedExtractionAttemptsRemaining":2usize.saturating_sub(trace.extraction_attempts_used())}),
    );
    result
}

#[cfg(feature = "playback-early-candidate-experiment")]
fn early_candidate_experiment_enabled(
    track: &Track,
    pinned: bool,
    settings: &Settings,
    attempt_limit: usize,
    deadline: PlaybackDeadline,
) -> bool {
    std::env::var("BURRATA_PLAYBACK_EARLY_CANDIDATE_EXPERIMENT").is_ok_and(|value| value == "1")
        && !pinned
        && attempt_limit > 1
        && !settings.streaming_fallback_enabled
        && settings.preferred_streaming_source == "youtube"
        && track.provider != "youtube"
        && track.provider != "soundcloud"
        && track.playback_range.is_none()
        && track
            .duration_seconds
            .is_some_and(|duration| duration.is_finite() && duration > 0.)
        && track.provenance["chapters"]
            .as_array()
            .is_none_or(|chapters| chapters.is_empty())
        && track.version.as_deref().is_none_or(|version| {
            matches!(
                crate::matching::normalize_version(version).as_str(),
                "" | "original" | "original mix"
            )
        })
        && deadline.remaining() > crate::acquisition::PLAYBACK_EXTRACTION_RESERVE
}

#[cfg(feature = "playback-early-candidate-experiment")]
async fn prefetch_with_early_candidate_experiment(
    acquisition: &AcquisitionManager,
    track: &Track,
    alternate_artists: &[String],
    provider: &str,
    settings: &Settings,
    cancel: watch::Receiver<bool>,
    deadline: PlaybackDeadline,
    trace: &SourceTrace,
    aliases: &mut crate::artist_credit_aliases::VerifiedPlaybackArtistAliases,
    failed: &[FailedPlaybackCandidate],
) -> Result<(Vec<Candidate>, Option<EarlyCandidateAttempt>), String> {
    let store = acquisition.alias_store();
    let providers = vec![provider.to_owned()];
    let (batch_tx, batch_rx) = tokio::sync::oneshot::channel();
    let search = acquisition.prefetch_playback_candidates_with_early_observer(
        track,
        alternate_artists,
        &providers,
        settings,
        cancel.clone(),
        deadline,
        trace.clone().with_event_provider(provider),
        Box::new(move |batch| {
            let _ = batch_tx.send(batch);
        }),
    );
    tokio::pin!(search);
    let batch = tokio::select! {
        biased;
        _ = wait_for_cancellation(cancel.clone()) => return Err("Cancelled".into()),
        result = &mut search => return result.map(|found| (found, None)),
        batch = batch_rx => batch.ok(),
    };
    let Some(batch) = batch else {
        return search.await.map(|found| (found, None));
    };
    let _ = trace.await_spotify_track_role_context(track).await;
    let batch_count = batch.len();
    let mut ranked = batch
        .into_iter()
        .filter_map(|candidate| {
            if candidate_failed(&candidate, failed) {
                return None;
            }
            let path = policy_matching::evaluate_with_trace_and_options(
                track,
                aliases.tracks(),
                aliases.isrc_enriched(),
                aliases.verified_recording_isrc(),
                &candidate,
                settings.matching_level,
                &store,
                settings.flexible_matching,
                &trace,
            );
            early_candidate_gate(path.path).then_some((candidate, path))
        })
        .collect::<Vec<_>>();
    let strong_eligible_count = ranked.len();
    ranked.sort_by_key(|(candidate, gate)| {
        policy_matching::priority(track, candidate, *gate, settings.matching_level)
    });
    let Some((candidate, gate)) = ranked.into_iter().next() else {
        trace.event(
            "early_candidate_batch",
            provider,
            json!({"rows":batch_count,"eligible":0,"attempted":false}),
        );
        return search.await.map(|found| (found, None));
    };
    trace.event(
        "early_candidate_batch",
        provider,
        json!({"rows":batch_count,"eligible":strong_eligible_count,"gate":gate.path.label(),"attempted":true}),
    );
    let search_candidate = candidate.clone();
    let mut verification_aliases = aliases.clone();
    let verification = verify_early_playback_candidate(
        acquisition,
        track,
        &mut verification_aliases,
        candidate,
        settings,
        cancel.clone(),
        trace,
        deadline,
    );
    // Poll search and extraction together. The search future owns catalog
    // completion and the full cache insertion; it is never detached.
    let (search_result, result) = tokio::join!(search, verification);
    let found = search_result?;
    Ok((
        found,
        Some(EarlyCandidateAttempt {
            search_candidate,
            result,
        }),
    ))
}

fn accept_resolved_identity(
    track: &Track,
    candidate: &mut Candidate,
    audio: &acquisition::PreviewAudio,
    required: bool,
) -> bool {
    verify_resolved_identity(track, candidate, audio, required).is_some()
}

fn verify_resolved_identity(
    track: &Track,
    candidate: &mut Candidate,
    audio: &acquisition::PreviewAudio,
    required: bool,
) -> Option<VerifiedRecordingProof> {
    if let Some(proof) = verify_exact_direct_bandcamp_identity(track, candidate, audio, required) {
        return Some(proof);
    }
    if required && crate::bandcamp::requires_artist_release_proof(track, candidate) {
        return None;
    }
    let youtube_music_catalog_locator = candidate
        .source_metadata
        .as_ref()
        .is_some_and(|metadata| metadata["playbackMusicCatalogCandidate"].as_bool() == Some(true));
    let no_catalog_duration_youtube = required
        && candidate.provider == "youtube"
        && crate::matching::ephemeral_playback_identity(track)
            .duration_seconds
            .is_none();
    let extractor_provider = matches!(
        candidate.provider.as_str(),
        "youtube" | "soundcloud" | "bandcamp"
    );
    if candidate.provider == "bandcamp" && candidate.id.is_empty() {
        if crate::bandcamp::needs_fresh_exact_source(track, candidate) {
            // Bind only the validated saved Bandcamp ID, before comparing it
            // with the ID returned by this exact fresh page extraction.
            candidate.id = track.id.clone();
        } else {
            let Some(id) = audio
                .resolved_provider_id
                .as_deref()
                .filter(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()))
            else {
                return None;
            };
            candidate.id = format!("bandcamp:{id}");
        }
    }
    if required && candidate.provider == "bandcamp" {
        let resolved_artist = audio.source_metadata.as_ref().and_then(|metadata| {
            metadata["channel"]
                .as_str()
                .or_else(|| metadata["uploader"].as_str())
        });
        if resolved_artist.is_none_or(|artist| {
            let artist = crate::matching::normalize(artist);
            artist.is_empty() || artist != crate::matching::normalize(&track.artist)
        }) {
            return None;
        }
    }
    // Fresh extraction replaces search/cache evidence even when it is absent.
    // A verified channel is useful proof, never a reason to retain stale fields.
    if extractor_provider {
        candidate.source_metadata = audio.source_metadata.clone();
    }
    if let Some(chapters) = audio.chapters.as_ref() {
        candidate.chapters = Some(chapters.clone());
    }
    let resolved_id_matches = audio
        .resolved_provider_id
        .as_deref()
        .is_some_and(|resolved_id| {
            candidate.id.split_once(':').map(|(_, id)| id) == Some(resolved_id)
        });
    if required
        && extractor_provider
        && (!resolved_id_matches || audio.resolved_title.as_deref().is_none_or(str::is_empty))
    {
        return None;
    }
    if no_catalog_duration_youtube {
        let Some(metadata) = audio.source_metadata.as_ref() else {
            // Never let uploader/channel evidence inherited from search or a
            // remembered source stand in for this extractor response.
            candidate.source_metadata = None;
            return None;
        };
        if metadata["provider"].as_str() != Some("youtube")
            || metadata["channelIsVerified"].as_bool() != Some(true)
        {
            return None;
        }
    }
    if extractor_provider && resolved_id_matches {
        // Remembered mappings retain recording identity, not a stale search
        // channel label. Restore the freshly extracted channel so Topic-source
        // verification behaves identically on a cache miss and a cache hit.
        candidate.uploader = audio
            .source_metadata
            .as_ref()
            .and_then(|metadata| {
                metadata["channel"]
                    .as_str()
                    .filter(|value| !value.is_empty())
                    .or_else(|| {
                        metadata["uploader"]
                            .as_str()
                            .filter(|value| !value.is_empty())
                    })
            })
            .map(str::to_owned);
        if let Some(title) = audio.resolved_title.as_ref() {
            candidate.title = title.clone();
            // Search confidence cannot override the metadata returned by the
            // extractor. Re-evaluate the actual title and duration instead.
            candidate.confidence = "review".into();
        }
        candidate.duration_seconds = audio.duration_seconds;
    }
    if !required {
        return Some(VerifiedRecordingProof {
            kind: RecordingProofKind::ExplicitSource,
        });
    }
    let verified_integer_duration = candidate.provider == "youtube"
        && resolved_id_matches
        && audio
            .resolved_title
            .as_deref()
            .is_some_and(|title| !title.is_empty())
        && audio.duration_seconds.is_some_and(|duration| {
            duration.is_finite() && duration > 0.0 && duration.fract().abs() < f64::EPSILON
        });
    let verified_missing_duration_youtube = no_catalog_duration_youtube
        && audio.duration_seconds.is_some_and(|duration| {
            duration.is_finite() && duration > 30.0 && duration <= 86_400.0
        });
    let verified_versioned_youtube = verified_integer_duration
        && crate::source_fallback::playback_music_catalog_has_explicit_version(track);
    let kind = if (verified_missing_duration_youtube
        || youtube_music_catalog_locator
        || verified_versioned_youtube)
        && crate::source_fallback::playback_music_catalog_recording_matches_verified_extractor(
            track, candidate,
        ) {
        RecordingProofKind::YoutubeMusicCatalog
    } else if verified_integer_duration || verified_missing_duration_youtube {
        if !crate::source_fallback::playback_recording_matches_verified_extractor(track, candidate)
        {
            return None;
        }
        RecordingProofKind::VerifiedExtractor
    } else {
        if !crate::source_fallback::playback_recording_matches(track, candidate) {
            return None;
        }
        RecordingProofKind::Recording
    };
    if kind == RecordingProofKind::YoutubeMusicCatalog {
        if let Some(metadata) = candidate
            .source_metadata
            .as_mut()
            .and_then(Value::as_object_mut)
        {
            // Keep only the locator policy alongside fresh evidence so a same-
            // candidate transport refresh can enter the same verification path.
            metadata.insert("playbackMusicCatalogCandidate".into(), json!(true));
            metadata.insert("catalogTitle".into(), json!(track.title));
            metadata.insert("catalogArtist".into(), json!(track.artist));
        }
    }
    Some(VerifiedRecordingProof { kind })
}

/// Reuse the exact retained matching scope for recognition input bindings.
/// This computes identity only; it does not resolve or play a source.
pub(crate) fn recognition_request_fingerprint(
    track: &Track,
    level: crate::recording_match::MatchLevel,
) -> Option<String> {
    policy_matching::request_fingerprint(track, level)
}

pub(crate) fn recording_identity_fingerprint(track: &Track) -> Option<String> {
    let normalize = |value: Option<&str>| {
        value
            .unwrap_or_default()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    let duration_ms = track
        .duration_seconds
        .filter(|value| value.is_finite() && *value > 0.0)
        .map(|value| (value * 1000.0).round() as i64);
    let range = track.playback_range.as_ref().map(|range| {
        json!({
            "parentTrackId": range.parent_track_id,
            "chapterId": range.chapter_id,
            "startMs": (range.start_time * 1000.0).round() as i64,
            "endMs": (range.end_time * 1000.0).round() as i64,
        })
    });
    let identity = json!({
        "title": normalize(Some(&track.title)),
        "artist": normalize(Some(&track.artist)),
        "albumArtist": normalize(track.album_artist.as_deref()),
        "version": normalize(track.version.as_deref()),
        "durationMs": duration_ms,
        "isrc": track.isrc.as_deref().map(|value| value.chars().filter(|ch| !ch.is_whitespace()).collect::<String>().to_ascii_uppercase()),
        "playbackRange": range,
    });
    let bytes = serde_json::to_vec(&identity).ok()?;
    Some(format!("{:x}", Sha256::digest(bytes)))
}

/// Correlate diagnostic events for one provider candidate without exporting its
/// provider ID, title, URL, or other source metadata.
fn source_diagnostic_fingerprint(candidate: &Candidate) -> Option<String> {
    source_diagnostic_fingerprint_parts(&candidate.provider, &candidate.id)
}

fn source_diagnostic_fingerprint_parts(provider: &str, id: &str) -> Option<String> {
    if provider.len() > 64 || id.is_empty() || id.len() > 2048 {
        return None;
    }
    let canonical_prefix = format!("{provider}:");
    let id = id.strip_prefix(&canonical_prefix).unwrap_or(id);
    let mut digest = Sha256::new();
    digest.update(provider.as_bytes());
    digest.update([0]);
    digest.update(id.as_bytes());
    Some(format!("{:x}", digest.finalize()))
}

fn remembered_candidate(
    track: &Track,
    source: &crate::storage::VerifiedPlaybackSource,
) -> Option<Candidate> {
    let candidate_id = match source.provider.as_str() {
        "youtube" => {
            let id = acquisition::youtube_video_id(&source.permanent_url)?;
            if id != source.provider_id {
                return None;
            }
            if source.permanent_url != format!("https://www.youtube.com/watch?v={id}") {
                return None;
            }
            format!("youtube:{id}")
        }
        "soundcloud" => {
            if !source
                .provider_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            {
                return None;
            }
            let canonical = linked_candidate(&Track {
                source_url: source.permanent_url.clone(),
                ..Track::default()
            })?;
            if canonical.provider != "soundcloud" {
                return None;
            }
            format!("soundcloud:{}", source.provider_id)
        }
        _ => return None,
    };
    let is_youtube_catalog_locator = VerifiedRecordingProof::catalog_locator(
        source.verification_proof.as_ref(),
        candidate_id.strip_prefix("youtube:").unwrap_or_default(),
    );
    Some(Candidate {
        id: candidate_id,
        provider: source.provider.clone(),
        url: source.permanent_url.clone(),
        title: track.title.clone(),
        duration_seconds: track.duration_seconds,
        permission: "unknown".into(),
        confidence: "review".into(),
        source_metadata: is_youtube_catalog_locator
            .then(|| json!({"provider":"youtube","playbackMusicCatalogCandidate":true})),
        ..Candidate::default()
    })
}

fn remember_verified_source(
    store: &Store,
    track: &Track,
    candidate: &Candidate,
    audio: &acquisition::PreviewAudio,
    proof: Option<&VerifiedRecordingProof>,
    fingerprint: Option<&str>,
    settings: Option<&Settings>,
) {
    let Some(mut persisted_proof) = proof.and_then(|proof| proof.persisted(candidate, audio))
    else {
        return;
    };
    if !audio.provider_session_current()
        || audio.resolved_title.as_deref().is_none_or(str::is_empty)
        || candidate.id.split_once(':').map(|(_, id)| id) != audio.resolved_provider_id.as_deref()
    {
        return;
    }
    let Some(fingerprint) = fingerprint else {
        return;
    };
    let Some(provider_id) = candidate
        .id
        .strip_prefix(&format!("{}:", candidate.provider))
    else {
        return;
    };
    let permanent_url = match candidate.provider.as_str() {
        "youtube" => {
            if acquisition::youtube_video_id(&candidate.url).as_deref() != Some(provider_id) {
                return;
            }
            format!("https://www.youtube.com/watch?v={provider_id}")
        }
        "soundcloud" => {
            let Some(canonical) = linked_candidate(&Track {
                source_url: candidate.url.clone(),
                ..Track::default()
            }) else {
                return;
            };
            if canonical.provider != "soundcloud" {
                return;
            }
            canonical.url
        }
        _ => return,
    };
    if let Some(settings) = settings {
        policy_matching::save_locator_with_options(
            store,
            track,
            fingerprint,
            &candidate.provider,
            provider_id,
            &permanent_url,
            &persisted_proof,
            settings.matching_level,
            settings.flexible_matching,
        );
    } else {
        policy_matching::save_locator(
            store,
            track,
            fingerprint,
            &candidate.provider,
            provider_id,
            &permanent_url,
            &persisted_proof,
        );
    }
    let _ = store.save_verified_playback_source_with_proof(
        &track.id,
        fingerprint,
        &candidate.provider,
        provider_id,
        &permanent_url,
        &persisted_proof,
    );
}

fn is_definitive_source_failure(error: &str) -> bool {
    use crate::playback_failure::{classify, FailureCategory, FailureStage};

    let failure = classify(error);
    match failure.category {
        FailureCategory::RecordingIdentityMismatch => failure.stage == FailureStage::Resolver,
        FailureCategory::SourcePrivate | FailureCategory::SourceDeleted => true,
        FailureCategory::SourceUnavailable => matches!(failure.http_status, Some(404 | 410)),
        // Some extractors give this exact provider verdict without a status.
        FailureCategory::Unknown => matches!(
            error.trim().to_ascii_lowercase().as_str(),
            "the video is unavailable" | "video is unavailable"
        ),
        _ => false,
    }
}

async fn try_verified_candidate(
    store: &Store,
    acquisition: &AcquisitionManager,
    track: &Track,
    context: &crate::artist_credit_aliases::VerifiedPlaybackArtistAliases,
    mut candidate: Candidate,
    settings: &Settings,
    cancel: watch::Receiver<bool>,
    fingerprint: Option<&str>,
    trace: &SourceTrace,
    deadline: PlaybackDeadline,
    attempt_limit: usize,
    exact_release: Option<&ExactYoutubeRelease>,
) -> Result<ResolvedSource, String> {
    let extraction_deadline = if trace.release_recovery_nomination {
        if exact_release.is_none_or(|release| release.isrc.is_some()) {
            return Err(SOURCE_IDENTITY_REJECTED.into());
        }
        deezer_recovery_extraction_deadline(deadline).ok_or(PLAYBACK_DEADLINE_MESSAGE)?
    } else {
        deadline
    };
    let mut audio = if let Some(release) = exact_release {
        let mut extraction_trace = trace.clone();
        extraction_trace.exact_release_projection = release.isrc.is_some();
        acquisition
            .extract_playback_audio_fresh_or_prepared_traced(
                &candidate,
                settings,
                cancel.clone(),
                false,
                extraction_trace,
                extraction_deadline,
                None,
            )
            .await?
    } else {
        acquisition
            .extract_playback_audio_traced_preparing_alternate(
                &candidate,
                settings,
                cancel.clone(),
                trace.clone(),
                deadline,
                None,
            )
            .await?
    };
    if audio.resolved_title.as_deref().is_none_or(str::is_empty)
        || candidate.id.split_once(':').map(|(_, id)| id) != audio.resolved_provider_id.as_deref()
    {
        return Err("Resolved source identity could not be verified".into());
    }
    let projected;
    let assessment_track = if let Some(release) = exact_release {
        if !release.verifies_audio(&candidate, &audio) {
            return Err(SOURCE_IDENTITY_REJECTED.into());
        }
        projected = if release.isrc.is_some() {
            Track {
                title: audio.resolved_title.clone().expect("fresh title checked"),
                ..release.assessment_track(track)
            }
        } else {
            release.assessment_track(track)
        };
        if let Some(metadata) = audio
            .source_metadata
            .as_mut()
            .filter(|value| value.is_object())
        {
            metadata["youtubeMusicAlbumPosition"] =
                json!({"album":release.album,"position":release.position});
        }
        &projected
    } else {
        track
    };
    let (level, options) = if trace.release_recovery_nomination {
        (
            crate::recording_match::MatchLevel::Exact,
            crate::recording_match::FlexibleMatchingOptions::default(),
        )
    } else if exact_release.is_some() {
        // An exact-release attempt may not use the user's alternative
        // settings to stamp a different recording with an exact locator.
        (
            crate::recording_match::MatchLevel::Balanced,
            crate::recording_match::FlexibleMatchingOptions::default(),
        )
    } else {
        (settings.matching_level, settings.flexible_matching)
    };
    let mut context = context.clone();
    include_candidate_aliases(&mut context, assessment_track, &candidate, Some(&audio));
    let proof = verify_with_playback_alias_context_traced(
        assessment_track,
        &context,
        &mut candidate,
        &audio,
        true,
        level,
        store,
        options,
        Some(trace),
    );
    // A source accepted earlier through its audio fingerprint is re-confirmed
    // from the permanent verdict cache only; a warm replay sends no lookup.
    let proof = match proof {
        _ if trace.release_recovery_nomination => {
            audio_fingerprint_rescue(
                acquisition,
                store,
                track,
                &mut candidate,
                &audio,
                settings,
                trace,
                deadline,
                cancel.clone(),
                true,
            )
            .await
        }
        Some(proof) => Some(proof),
        None if exact_release.is_none() => {
            audio_fingerprint_rescue(
                acquisition,
                store,
                track,
                &mut candidate,
                &audio,
                settings,
                trace,
                deadline,
                cancel.clone(),
                false,
            )
            .await
        }
        None => None,
    };
    let identity_ok = proof.is_some();
    trace.event("mapping_identity_check", &candidate.provider, json!({"ok":identity_ok,
        "providerIdMatches":audio.resolved_provider_id.as_deref().is_some_and(|id|candidate.id.split_once(':').map(|(_,value)|value)==Some(id)),
        "resolvedTitlePresent":audio.resolved_title.as_ref().is_some_and(|title|!title.is_empty()),
        "catalogDuration":track.duration_seconds,"resolvedDuration":audio.duration_seconds,
        "topicUploader":candidate.uploader.as_ref().is_some_and(|value|value.trim_end().ends_with("- Topic"))}));
    if !identity_ok {
        return Err("Verified source identity mismatch".into());
    }
    let audio = if trace.release_recovery_nomination {
        acquisition
            .validate_playback_audio_uncached_traced(
                &candidate,
                audio,
                cancel.clone(),
                trace.clone(),
                deadline,
            )
            .await?
    } else {
        validate_or_recover_denied_source(
            acquisition,
            track,
            settings,
            &candidate,
            audio,
            proof,
            false,
            false,
            attempt_limit,
            cancel.clone(),
            trace,
            deadline,
        )
        .await?
    };
    remember_verified_source(
        store,
        track,
        &candidate,
        &audio,
        proof
            .as_ref()
            .filter(|_| !trace.release_recovery_nomination),
        fingerprint,
        Some(settings),
    );
    let duration = audio
        .duration_seconds
        .or(candidate.duration_seconds)
        .filter(|value| value.is_finite() && *value >= 0.);
    let quality = preview_audio_quality(&audio);
    Ok(ResolvedSource {
        origin: ResolvedSourceOrigin::Existing,
        source: AudioSource {
            input: audio.url,
            ffmpeg: crate::tools::executable(&settings.ffmpeg_path, "ffmpeg"),
            headers: audio.headers,
            decoder_hint: Some(AudioSourceDecoderHint {
                mime_type: Some(audio.mime_type.clone()),
                codec: audio.codec.clone(),
                duration_seconds: audio.duration_seconds,
                content_length: audio.expected_content_length,
                has_video: audio.selected_format_has_video,
                decode_policy: crate::native_output::AudioSourceDecodePolicy::Automatic,
                decoder_fingerprint: None,
            }),

            cenc: None,
        },
        quality,
        candidate: Some(candidate),
        station: None,
        duration,
    })
}

/// A fresh YouTube Music shelf read, scoped to the distributor release found
/// for this request's ISRC. None of its retrieval fields are copied onto the
/// requested Track, and the resulting video still requires fresh verification.
struct ExactYoutubeRelease {
    artist: String,
    album: String,
    isrc: Option<String>,
    title: String,
    position: u32,
    tracks: Vec<crate::youtube_music::YouTubeMusicItem>,
}

pub(crate) async fn warm_following_release_metadata(
    store: &Arc<Store>,
    track: &Track,
    cancel: watch::Receiver<bool>,
) {
    let Ok(settings) = store.playback_settings() else {
        return;
    };
    if *cancel.borrow()
        || exact_youtube_music_selection(track)
        || source_resolution_is_pinned(track, false, &settings, true)
    {
        return;
    }
    let Some(isrc) = crate::isrc_crosswalk::request_isrc(track) else {
        return;
    };
    let deadline = PlaybackDeadline::after(Duration::from_secs(4));
    let work = async {
        let lookup = match crate::isrc_crosswalk::cached(store, &isrc) {
            Some(cached) => Some(cached),
            None => crate::isrc_crosswalk::lookup(
                store,
                &isrc,
                deadline.cap(crate::isrc_crosswalk::FOREGROUND_BUDGET),
            )
            .await
            .ok(),
        };
        let youtube_enabled = settings.preferred_streaming_source == "youtube"
            || (settings.streaming_fallback_enabled
                && settings
                    .streaming_fallback_sources
                    .iter()
                    .any(|source| source == "youtube"));
        if let Some(recording) = lookup
            .and_then(crate::isrc_crosswalk::Lookup::recording)
            .filter(|_| youtube_enabled)
        {
            let _ = ExactYoutubeRelease::find(
                store.clone(),
                track,
                &recording,
                false,
                cancel.clone(),
                deadline,
            )
            .await;
        }
    };
    tokio::select! {
        biased;
        _ = wait_for_cancellation(cancel.clone()) => {}
        _ = tokio::time::timeout_at(deadline.instant(), work) => {}
    }
}

impl ExactYoutubeRelease {
    async fn find(
        store: Arc<Store>,
        track: &Track,
        recording: &crate::isrc_crosswalk::CrosswalkRecording,
        release_nomination: bool,
        cancel: watch::Receiver<bool>,
        deadline: PlaybackDeadline,
    ) -> Result<Self, &'static str> {
        if track.playback_range.is_some()
            || track.provenance["chapters"]
                .as_array()
                .is_some_and(|chapters| !chapters.is_empty())
            || !recording.consistent_with(track)
            || (!release_nomination
                && crate::isrc_crosswalk::request_isrc(track).as_deref()
                    != Some(recording.isrc.as_str()))
            || [
                "title",
                "artist",
                "version",
                "album",
                "durationSeconds",
                "isrc",
                "releaseDate",
            ]
            .iter()
            .any(|key| track.provenance["manualFields"][*key] == true)
            || recording.disk_number.is_some_and(|disc| disc != 1)
        {
            return Err("ineligible");
        }
        let album = recording.album.as_deref().ok_or("missing_release")?;
        let position = recording
            .track_position
            .filter(|position| (1..=50).contains(position))
            .ok_or("missing_release")?;
        let key = crate::matching::normalize_single_artist_name;
        let expected_artist = key(&recording.artist);
        if expected_artist.is_empty()
            || !crate::recording_identity::declared_credit_names(track)
                .is_some_and(|names| names.iter().any(|name| key(name) == expected_artist))
                && key(&track.artist) != expected_artist
        {
            return Err("artist_conflict");
        }
        let edition_title = format!("{} {album}", recording.title);
        if !release_supports_requested_version(track, &edition_title) {
            return Err("edition_conflict");
        }
        if !crosswalk_album_compatible(track, album) {
            if release_nomination || !alternate_isrc_release_eligible(track, recording, album) {
                return Err("edition_conflict");
            }
            let service =
                crate::artists::ArtistService::new(store).map_err(|_| "recording_unconfirmed")?;
            let uniqueness_deadline = deadline
                .instant()
                .checked_sub(Duration::from_secs(1))
                .ok_or("recording_lookup_timeout")?;
            if uniqueness_deadline <= tokio::time::Instant::now() {
                return Err("recording_lookup_timeout");
            }
            let confirmed = tokio::time::timeout_at(
                uniqueness_deadline,
                service.musicbrainz_isrc_identifies_recording(&recording.isrc, &track.provider_id),
            )
            .await
            .map_err(|_| "recording_lookup_timeout")?;
            if !confirmed {
                return Err("recording_unconfirmed");
            }
        }
        let (tracks, artist_id) = crate::youtube_music::exact_release_tracks(
            album,
            &recording.artist,
            [&recording.title, &track.title],
            position,
            f64::from(recording.duration_seconds),
            cancel,
            deadline,
        )
        .await
        .map_err(|_| "album_request_failed")?
        .ok_or("album_not_found")?;
        let item = tracks.get((position - 1) as usize).ok_or("missing_track")?;
        if !valid_youtube_video_id(&item.id)
            || !album_position_matches(
                &tracks,
                &item.id,
                position,
                Some(f64::from(recording.duration_seconds)),
            )
            || !std::iter::once(recording.title.as_str())
                .chain(std::iter::once(track.title.as_str()))
                .any(|title| crate::recording_match::same_retrieval_title(title, &item.title))
            || item
                .isrc
                .as_deref()
                .is_some_and(|code| !crate::recording_identity::same_isrc(code, &recording.isrc))
            || (!item.artist_credits.is_empty()
                && !item
                    .artist_credits
                    .iter()
                    .any(|credit| credit.provider_id.as_deref() == Some(artist_id.as_str())))
        {
            return Err("track_conflict");
        }
        Ok(Self {
            artist: recording.artist.clone(),
            album: album.to_owned(),
            isrc: (!release_nomination).then(|| recording.isrc.clone()),
            title: recording.title.clone(),
            position,
            tracks,
        })
    }

    async fn find_musicbrainz(
        store: Arc<Store>,
        track: &Track,
        album: &str,
        release_id: &str,
        recording_id: &str,
        cancel: watch::Receiver<bool>,
        deadline: PlaybackDeadline,
    ) -> Option<Self> {
        let release = crate::artists::ArtistService::new(store)
            .ok()?
            .musicbrainz_release_for_playback(release_id)
            .await
            .ok()?;
        let rows = musicbrainz_release_rows(&release, release_id, album)?;
        let (index, row) = unique_musicbrainz_occurrence(rows, recording_id)?;
        let title = row["title"].as_str()?;
        let position = u32::try_from(index + 1).ok()?;
        let runtime = row["length"].as_u64()? as f64 / 1000.0;
        if !track
            .duration_seconds
            .is_some_and(|duration| (duration - runtime).abs() <= 2.0)
            || !release_supports_requested_version(track, &format!("{title} {album}"))
        {
            return None;
        }
        let (tracks, artist_id) = crate::youtube_music::exact_release_tracks(
            album,
            &track.artist,
            [title, &track.title],
            position,
            runtime,
            cancel,
            deadline,
        )
        .await
        .ok()??;
        let item = tracks.get(index)?;
        matching_musicbrainz_album_position(
            &release,
            release_id,
            recording_id,
            track,
            album,
            &tracks,
            &item.id,
            Some(runtime),
        )?;
        if !item.artist_credits.is_empty()
            && !item
                .artist_credits
                .iter()
                .any(|credit| credit.provider_id.as_deref() == Some(artist_id.as_str()))
        {
            return None;
        }
        Some(Self {
            artist: track.artist.clone(),
            album: album.to_owned(),
            isrc: None,
            title: title.to_owned(),
            position,
            tracks,
        })
    }

    fn item(&self) -> &crate::youtube_music::YouTubeMusicItem {
        &self.tracks[(self.position - 1) as usize]
    }

    fn candidate(&self, track: &Track) -> Candidate {
        let item = self.item();
        if let Some(candidate) = acquisition::playback_music_catalog_candidate_for_search(
            &self.assessment_track(track),
            item.clone(),
            &[],
        ) {
            return candidate;
        }
        Candidate {
            provider: "youtube".into(),
            id: format!("youtube:{}", item.id),
            url: format!("https://www.youtube.com/watch?v={}", item.id),
            title: item.title.clone(),
            duration_seconds: item.duration_seconds,
            artwork_url: item.artwork_url.clone(),
            confidence: "review".into(),
            permission: "unknown".into(),
            ..Candidate::default()
        }
    }

    fn verifies_audio(&self, candidate: &Candidate, audio: &acquisition::PreviewAudio) -> bool {
        let Some(meta) = audio.source_metadata.as_ref() else {
            return false;
        };
        let item = self.item();
        let title_key = crate::matching::normalize;
        let performer_key = crate::matching::normalize_single_artist_name;
        let artist = performer_key(&self.artist);
        let album = title_key(&self.album);
        let catalog_album = (meta["artistCreditSource"] == "youtubeMusicCatalogVerifiedAlbum")
            .then(|| meta["album"].as_str())
            .flatten();
        let observed_albums = [
            meta["topicAlbum"].as_str(),
            meta["youtubeGeneratedAlbum"].as_str(),
            catalog_album,
        ];
        let observed_artist = meta["artists"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .chain(meta["artist"].as_str())
            .any(|name| performer_key(name) == artist);
        let edition = format!("{} {}", self.title, self.album);
        let consistent_versions = ["version", "mix", "performanceVersion"]
            .iter()
            .filter_map(|field| meta[*field].as_str())
            .all(|version| release_version_compatible(version, &edition));
        let title_agrees = audio
            .resolved_title
            .as_deref()
            .is_some_and(|title| title_key(title) == title_key(&item.title));
        let official_live_suffix = self.isrc.is_some()
            && meta["artistCreditSource"] == "youtubeMusicCatalogVerifiedAlbum"
            && audio.resolved_title.as_deref().is_some_and(|title| {
                crate::youtube_recording_metadata::exact_release_title_matches(
                    &item.title,
                    title,
                    &self.album,
                )
            });
        candidate.provider == "youtube"
            && candidate.id.strip_prefix("youtube:") == Some(item.id.as_str())
            && audio.resolved_provider_id.as_deref() == Some(item.id.as_str())
            && (title_agrees || official_live_suffix)
            && album_position_matches(
                &self.tracks,
                &item.id,
                self.position,
                audio.duration_seconds,
            )
            && meta["sourceMetadataOrigin"] == "ytDlpFullInfo"
            && meta["provider"] == "youtube"
            && meta["resolvedProviderId"].as_str() == Some(item.id.as_str())
            && meta["identityMetadataUncertain"] != true
            && meta["isPreview"] != true
            && meta["isFullAlbum"] != true
            && meta["isRestricted"] != true
            && meta["catalogMetadataConflict"] != true
            && self.isrc.as_deref().is_none_or(|expected| {
                meta["isrc"]
                    .as_str()
                    .is_none_or(|code| crate::recording_identity::same_isrc(code, expected))
            })
            && consistent_versions
            && audio.chapters.as_ref().is_none_or(Vec::is_empty)
            && observed_albums.iter().flatten().next().is_some()
            && observed_albums
                .iter()
                .flatten()
                .all(|value| title_key(value) == album)
            && observed_artist
    }

    fn assessment_track(&self, track: &Track) -> Track {
        if self.isrc.is_none() {
            return track.clone();
        }
        // Only this operation's verification sees the independently bound
        // release title. Recording ID, ISRC, artist credits and runtime stay
        // unchanged; the saved source stays keyed on the original request.
        let same_album = track.album.as_deref().is_some_and(|album| {
            crate::matching::normalize(album) == crate::matching::normalize(&self.album)
        });
        Track {
            title: self.item().title.clone(),
            album: Some(self.album.clone()),
            // The exact shelf position supplies the named release context,
            // even if the provider caption does not repeat a live suffix.
            version: None,
            release_date: same_album.then(|| track.release_date.clone()).flatten(),
            ..track.clone()
        }
    }
}

fn crosswalk_album_compatible(track: &Track, album: &str) -> bool {
    track.album.as_deref().is_none_or(|requested| {
        crate::matching::normalize(requested) == crate::matching::normalize(album)
    })
}

fn alternate_isrc_release_eligible(
    track: &Track,
    recording: &crate::isrc_crosswalk::CrosswalkRecording,
    album: &str,
) -> bool {
    use crate::recording_identity::{parse_recording_text, version_categories};

    let catalog = &track.provenance["catalog"];
    if recording.compilation
        || track.provider != "musicbrainz"
        || catalog["provider"] != "musicbrainz"
        || catalog["verified"] != true
        || catalog["recordingId"].as_str() != Some(track.provider_id.as_str())
        || track.id != format!("musicbrainz:{}", track.provider_id)
        || !track
            .duration_seconds
            .is_some_and(|seconds| (seconds - f64::from(recording.duration_seconds)).abs() <= 2.0)
    {
        return false;
    }
    let requested = parse_recording_text(&track.title);
    let observed = parse_recording_text(&recording.title);
    let request_labels = requested
        .semantic_versions()
        .chain(track.version.as_deref())
        .collect::<Vec<_>>();
    let album_version = version_categories(album);
    let requested_performance = request_labels
        .iter()
        .any(|label| version_categories(label).performance);
    // Allow a generic performance tag in the lookup album only if the
    // more specific request already agrees with the release, as tested above.
    if requested.parsing_incomplete
        || observed.parsing_incomplete
        || album_version.cover
        || album_version.mix
        || album_version.release
        || album_version.performance && !requested_performance
    {
        return false;
    }
    let request_version = request_labels.join(" ");
    let observed_versions_agree = observed
        .semantic_versions()
        .all(|label| release_version_compatible(label, &request_version));
    observed_versions_agree
}

fn release_supports_requested_version(track: &Track, edition_title: &str) -> bool {
    let title = crate::recording_identity::parse_recording_text(&track.title);
    !title.parsing_incomplete
        && title
            .semantic_versions()
            .chain(track.version.as_deref())
            .all(|label| release_version_compatible(label, edition_title))
}

fn release_version_compatible(label: &str, edition_title: &str) -> bool {
    let normalized = crate::matching::normalize(label);
    if matches!(normalized.as_str(), "" | "original" | "original mix") {
        return true;
    }
    let edition_title = crate::matching::normalize(edition_title);
    let category = crate::recording_identity::version_categories(label);
    // A named mix or edition is corroborated only by its complete label,
    // not merely a generic word such as "remix" or "version".
    if category.cover {
        return false;
    }
    if category.mix || category.release || !category.performance {
        return normalized.contains(' ')
            && format!(" {edition_title} ").contains(&format!(" {normalized} "));
    }
    let has_word = |title: &str, word: &str| title.split_whitespace().any(|part| part == word);
    let required = ["live", "acoustic", "demo"]
        .into_iter()
        .filter(|kind| has_word(&normalized, kind))
        .collect::<Vec<_>>();
    let category = crate::recording_identity::version_categories(label);
    if required.is_empty()
        || category.mix
        || category.release
        || category.cover
        || !required
            .into_iter()
            .all(|kind| has_word(&edition_title, kind))
    {
        return false;
    }
    let years = |title: &str| {
        title
            .split_whitespace()
            .filter_map(|word| word.parse::<u16>().ok())
            .filter(|year| (1900..=2100).contains(year))
            .collect::<Vec<_>>()
    };
    let requested_years = years(&normalized);
    let release_years = years(&edition_title);
    requested_years.is_empty()
        || release_years.is_empty()
        || requested_years
            .iter()
            .any(|year| release_years.contains(year))
}

/// The requested release and track position a YouTube Music album page can
/// confirm: the request's own album and track number, or the ISRC
/// crosswalk's catalog album and position.
fn requested_album_position(
    track: &Track,
    trace: &SourceTrace,
    catalog_album: &str,
) -> Option<(String, u32)> {
    let key = crate::matching::normalize;
    let wanted = key(catalog_album);
    if wanted.is_empty() {
        return None;
    }
    if let (Some(album), Some(position)) = (track.album.as_deref(), track.track_number) {
        if key(album) == wanted && track.disc_number.is_none_or(|disc| disc == 1) {
            return Some((album.to_owned(), position));
        }
    }
    let crosswalk = trace.isrc_crosswalk.as_ref()?;
    let album = crosswalk.album.as_deref()?;
    (key(album) == wanted
        && crosswalk.disk_number.is_none_or(|disc| disc == 1)
        && track
            .album
            .as_deref()
            .is_none_or(|requested| key(requested) == wanted))
    .then_some((album.to_owned(), crosswalk.track_position?))
}

/// Exact-position check of one candidate against its bounded YouTube Music
/// album page (`youtube_music::album_tracks`, one complete shelf). The fresh
/// metadata gains `youtubeMusicAlbumPosition` only when the video sits at
/// the requested position of the requested album with the same runtime;
/// `recording_match::fresh_same_release_evidence` reads it as album evidence.
pub(crate) fn album_position_matches(
    items: &[crate::youtube_music::YouTubeMusicItem],
    video_id: &str,
    position: u32,
    duration: Option<f64>,
) -> bool {
    let Some(item) = position
        .checked_sub(1)
        .and_then(|index| items.get(index as usize))
    else {
        return false;
    };
    item.id == video_id
        && items.iter().filter(|row| row.id == video_id).count() == 1
        && match (item.duration_seconds, duration) {
            (Some(listed), Some(actual)) => (listed - actual).abs() <= 2.,
            _ => false,
        }
}

fn musicbrainz_release_request<'a>(track: &'a Track, album: &str) -> Option<(&'a str, &'a str)> {
    if crate::isrc_crosswalk::request_isrc(track).is_some()
        || track.playback_range.is_some()
        || track.provenance["chapters"]
            .as_array()
            .is_some_and(|chapters| !chapters.is_empty())
        || track.album.as_deref().is_none_or(|name| {
            crate::matching::normalize(name) != crate::matching::normalize(album)
        })
        || track.disc_number.is_some_and(|disc| disc != 1)
        || [
            "title",
            "artist",
            "version",
            "album",
            "durationSeconds",
            "releaseDate",
            "trackNumber",
            "discNumber",
        ]
        .iter()
        .any(|field| track.provenance["manualFields"][*field] == true)
    {
        return None;
    }
    if track.provider == "musicbrainz" {
        let recording = &track.provider_id;
        let release = track.provenance["releaseId"].as_str()?;
        if track.id == format!("musicbrainz:{recording}")
            && track.source_url == format!("https://musicbrainz.org/recording/{recording}")
            && crate::spotify_mb_crosswalk::valid_mbid(recording)
            && crate::spotify_mb_crosswalk::valid_mbid(release)
        {
            return Some((release, recording));
        }
        return None;
    }
    let (release, recording, _) = crate::artist_credit_aliases::verified_occurrence_ids(track)?;
    (track.source_url == format!("https://musicbrainz.org/release/{release}"))
        .then_some((release, recording))
}

fn matching_musicbrainz_album_position(
    release: &Value,
    release_id: &str,
    recording_id: &str,
    track: &Track,
    album: &str,
    items: &[crate::youtube_music::YouTubeMusicItem],
    video_id: &str,
    duration: Option<f64>,
) -> Option<u32> {
    let rows = musicbrainz_release_rows(release, release_id, album)?;
    if rows.len() != items.len() {
        return None;
    }
    let (index, row) = unique_musicbrainz_occurrence(rows, recording_id)?;
    let position = u32::try_from(index + 1).ok()?;
    if track
        .track_number
        .is_some_and(|expected| expected != position)
        || !crate::recording_match::same_retrieval_title(&track.title, row["title"].as_str()?)
        || !album_position_matches(items, video_id, position, duration)
    {
        return None;
    }
    let start = index.saturating_sub(1);
    let end = (index + 1).min(rows.len() - 1);
    let compares_at = |offset: usize| {
        let row = &rows[offset];
        let item = &items[offset];
        row["position"].as_u64() == Some((offset + 1) as u64)
            && row["title"].as_str().is_some_and(|title| {
                // Keep mix and edition markers on adjacent tracks meaningful
                // even when titles share a base.
                crate::matching::normalize(title) == crate::matching::normalize(&item.title)
            })
            && row["length"]
                .as_u64()
                .zip(item.duration_seconds)
                .is_some_and(|(ms, observed)| ((ms as f64 / 1000.0) - observed).abs() <= 2.0)
    };
    (start..=end).all(compares_at).then_some(position)
}

fn musicbrainz_release_rows<'a>(
    release: &'a Value,
    release_id: &str,
    album: &str,
) -> Option<&'a [Value]> {
    let media = release["media"].as_array()?;
    if release["id"].as_str() != Some(release_id)
        || crate::matching::normalize(release["title"].as_str()?)
            != crate::matching::normalize(album)
        || media.len() != 1
        || media[0]["position"].as_u64() != Some(1)
    {
        return None;
    }
    let rows = media[0]["tracks"].as_array()?;
    (2..=50).contains(&rows.len()).then_some(rows.as_slice())
}

fn unique_musicbrainz_occurrence<'a>(
    rows: &'a [Value],
    recording_id: &str,
) -> Option<(usize, &'a Value)> {
    let mut occurrences = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row["recording"]["id"].as_str() == Some(recording_id));
    let (index, row) = occurrences.next()?;
    occurrences.next().is_none().then_some((index, row))
}

async fn confirm_youtube_music_album_position(
    store: Arc<Store>,
    track: &Track,
    candidate: &Candidate,
    audio: &mut acquisition::PreviewAudio,
    trace: &SourceTrace,
    deadline: PlaybackDeadline,
    recover_musicbrainz_position: bool,
) -> bool {
    let Some(search) = candidate.source_metadata.as_ref() else {
        return false;
    };
    let (Some(browse_id), Some(catalog_album)) = (
        search["albumBrowseId"].as_str(),
        search["catalogAlbum"].as_str(),
    ) else {
        return false;
    };
    let Some(video_id) = candidate.id.strip_prefix("youtube:") else {
        return false;
    };
    if candidate.provider != "youtube"
        || audio.resolved_provider_id.as_deref() != Some(video_id)
        || search["catalogMetadataConflict"] == true
    {
        return false;
    }
    let requested = requested_album_position(track, trace, catalog_album);
    let musicbrainz = (recover_musicbrainz_position && requested.is_none())
        .then(|| musicbrainz_release_request(track, catalog_album))
        .flatten();
    if recover_musicbrainz_position && musicbrainz.is_none() {
        return false;
    }
    if musicbrainz.is_none() && requested.is_none() {
        return false;
    }
    if deadline.remaining() < Duration::from_secs(8) {
        return false;
    }
    static ALBUMS: std::sync::OnceLock<
        std::sync::Mutex<Vec<(String, Vec<crate::youtube_music::YouTubeMusicItem>)>>,
    > = std::sync::OnceLock::new();
    let cache = ALBUMS.get_or_init(Default::default);
    let cached = cache.lock().ok().and_then(|rows| {
        rows.iter()
            .find(|(id, _)| id == browse_id)
            .map(|(_, items)| items.clone())
    });
    let started = Instant::now();
    let fetch_album = async {
        if cached.is_some() {
            return cached;
        }
        crate::youtube_music::album_tracks(browse_id)
            .await
            .ok()
            .inspect(|items| {
                if let Ok(mut rows) = cache.lock() {
                    if rows.len() >= 32 {
                        rows.remove(0);
                    }
                    rows.push((browse_id.to_owned(), items.clone()));
                }
            })
    };
    let fetch_musicbrainz = async {
        let (release, _) = musicbrainz?;
        crate::artists::ArtistService::new(store)
            .ok()?
            .musicbrainz_release_for_playback(release)
            .await
            .ok()
    };
    let Ok((items, release)) =
        tokio::time::timeout_at(deadline.cap(Duration::from_millis(2500)), async {
            tokio::join!(fetch_album, fetch_musicbrainz)
        })
        .await
    else {
        return false;
    };
    let verified = items.as_deref().and_then(|items| {
        if let Some((release_id, recording_id)) = musicbrainz {
            matching_musicbrainz_album_position(
                release.as_ref()?,
                release_id,
                recording_id,
                track,
                catalog_album,
                items,
                video_id,
                audio.duration_seconds,
            )
            .map(|position| (catalog_album.to_owned(), position))
        } else {
            let (album, position) = requested?;
            album_position_matches(items, video_id, position, audio.duration_seconds)
                .then_some((album, position))
        }
    });
    trace.event(
        "youtube_music_album_position",
        "youtube",
        json!({"albumPositionVerified":verified.is_some(),"available":items.is_some(),"durationMs":started.elapsed().as_millis()}),
    );
    if let Some((album, position)) = verified {
        if let Some(metadata) = audio
            .source_metadata
            .as_mut()
            .filter(|value| value.is_object())
        {
            metadata["youtubeMusicAlbumPosition"] =
                json!({"album":album,"position":position,"browseId":browse_id});
            return true;
        }
    }
    false
}

/// Fingerprint verification for a candidate whose Resolved verdict was held
/// back only by uncertain identity metadata. Bounded to
/// `acoustid_verification::TOTAL_BUDGET` and to the playback reserve; any
/// failure leaves the metadata verdict unchanged. `allow_lookup = false`
/// consults only the permanent verdict cache.
#[allow(clippy::too_many_arguments)]
async fn audio_fingerprint_rescue(
    acquisition: &AcquisitionManager,
    store: &Store,
    track: &Track,
    candidate: &mut Candidate,
    audio: &acquisition::PreviewAudio,
    settings: &Settings,
    trace: &SourceTrace,
    deadline: PlaybackDeadline,
    cancel: watch::Receiver<bool>,
    allow_lookup: bool,
) -> Option<VerifiedRecordingProof> {
    let verified_recording_id = if trace.release_recovery_nomination {
        Some(trace.release_recovery_recording_id.as_deref()?)
    } else {
        None
    };
    let rejection = trace.resolved_rejection(&candidate.id)?;
    if !crate::acoustid_verification::metadata_only_blockers(&rejection.assessment) {
        return None;
    }
    let started = Instant::now();
    // Keep the usual fallback reserve for the next candidate or provider.
    let reserve = if trace.release_recovery_nomination {
        DEEZER_RECOVERY_DECODE_RESERVE
    } else {
        Duration::from_secs(4)
    };
    let latest = deadline
        .instant()
        .checked_sub(reserve)
        .unwrap_or_else(tokio::time::Instant::now);
    let request = crate::acoustid_verification::Request {
        store,
        key: if allow_lookup {
            acquisition.acoustid_lookup_key()
        } else {
            None
        },
        track,
        verified_recording_id,
        persist_verdict: !trace.release_recovery_nomination,
        candidate: &rejection.resolved,
        assessment: &rejection.assessment,
        candidate_duration: audio
            .duration_seconds
            .or(rejection.resolved.duration_seconds),
        deadline: latest,
    };
    let outcome = if latest <= tokio::time::Instant::now() + Duration::from_millis(800) {
        crate::acoustid_verification::Outcome::Skipped(
            crate::acoustid_verification::SkipReason::Budget,
        )
    } else {
        crate::acoustid_verification::verify(request, audio, cancel).await
    };
    let mut details = outcome.diagnostic();
    details["durationMs"] = json!(started.elapsed().as_millis());
    details["sourceFingerprint"] = json!(source_diagnostic_fingerprint(candidate));
    details["lookupAllowed"] = json!(allow_lookup);
    trace.event(
        "audio_fingerprint_verification",
        &candidate.provider,
        details,
    );
    let (recording_id, score) = outcome.confirmed()?;
    policy_matching::accept_with_audio_fingerprint(
        track,
        candidate,
        rejection,
        settings.matching_level,
        (!trace.release_recovery_nomination).then_some(store),
        recording_id,
        score,
    )
}

// Discovery captures can link every album row to the album page and omit its
// runtime. Resolve one exact row from that same public album, without changing
// saved metadata or substituting another performance found through search.
fn imported_bandcamp_album_track(
    track: &Track,
    entries: &[crate::browser_bridge::BrowserEntry],
) -> Option<Track> {
    let album_url = crate::bandcamp::validate_album_page_url(&track.source_url).ok()?;
    let normalize = crate::matching::normalize_single_artist_name;
    if normalize(&track.title).is_empty() || normalize(&track.artist).is_empty() {
        return None;
    }
    let mut matching = entries.iter().filter(|row| {
        normalize(&row.title) == normalize(&track.title)
            && normalize(&row.artist) == normalize(&track.artist)
            && track
                .album
                .as_deref()
                .filter(|a| !a.trim().is_empty())
                .is_none_or(|album| {
                    row.album
                        .as_deref()
                        .is_some_and(|actual| normalize(actual) == normalize(album))
                })
            && row.version == track.version
    });
    let row = matching.next()?;
    if matching.next().is_some() {
        return None;
    }
    let page = crate::bandcamp::validate_track_page_url(row.source_url.as_deref()?).ok()?;
    if page.host_str() != album_url.host_str() {
        return None;
    }
    let duration = row
        .duration_seconds
        .filter(|d| d.is_finite() && *d >= 1. && *d <= 21600.)?;
    if track
        .duration_seconds
        .is_some_and(|saved| !saved.is_finite() || (saved - duration).abs() > 2.)
    {
        return None;
    }
    let mut prepared = track.clone();
    prepared.source_url = page.to_string();
    if prepared.duration_seconds.is_none() {
        prepared.duration_seconds = Some(duration);
    }
    Some(prepared)
}

fn overrides_import_url(track: &Track, settings: &Settings) -> bool {
    if exact_bandcamp_artist_release_selection(track)
        || source_resolution_is_pinned(track, false, settings, false)
    {
        return false;
    }
    if track.provenance["playbackMode"].as_str() == Some("source")
        && !automatic_browser_source_mode(track)
    {
        return false;
    }
    // The importer writes "lookup" even for exact first-party Bandcamp links.
    // Respect a manual lookup and the configured provider policy, then let a
    // verified original link use the existing linked-source-first path.
    if !settings.override_playlist_track_urls
        && (settings.preferred_streaming_source == "bandcamp"
            || (settings.streaming_fallback_enabled
                && settings.bandcamp_fallback_enabled
                && settings
                    .streaming_fallback_sources
                    .iter()
                    .any(|source| source == "bandcamp")))
        && crate::bandcamp::playback_enabled()
        && crate::bandcamp::is_original_browser_track_link(track)
    {
        return false;
    }
    (track.provenance["playbackMode"].as_str() == Some("lookup")
        || (settings.override_playlist_track_urls
            && (track.provider == "import"
                || automatic_browser_source_mode(track)
                    && matches!(
                        track.provenance["sourceKind"].as_str(),
                        Some("playlist" | "collection")
                    ))))
        && track.playback_range.is_none()
        && track.provenance["sourceKind"].as_str() != Some("youtubeRadio")
}

fn legacy_playlist_link_candidate(track: &Track, settings: &Settings) -> Option<Candidate> {
    let provenance = &track.provenance;
    if track.provider != "import"
        || !settings.override_playlist_track_urls
        || source_resolution_is_pinned(track, false, settings, true)
        || (!provenance["userSelectedSource"].is_null()
            && provenance["userSelectedSource"] != false)
        || !provenance["playbackMode"].is_null()
        || !provenance["portablePlaybackSource"].is_null()
        || provenance["sourceKind"] != "audioSearch"
        || !matches!(
            provenance["importFormat"].as_str(),
            Some("m3u" | "m3u-url" | "m3u-filename")
        )
        || !matches!(
            provenance["identity"].as_str(),
            Some("unverified playlist audio source" | "unverified playlist comment")
        )
        || [
            "artist",
            "artistCredits",
            "title",
            "version",
            "durationSeconds",
            "isrc",
            "sourceUrl",
            "playbackMode",
        ]
        .iter()
        .any(|field| provenance["manualFields"][*field] == true)
    {
        return None;
    }
    let entry = provenance["playlistEntry"].as_str()?;
    if entry != track.source_url {
        return None;
    }
    // Re-derive the public locator through the same parser as M3U import.
    // Only its exact saved binding can re-enter playback as a selected source.
    let mut parsed = Track::default();
    if !crate::playlist_files::attach_playlist_audio_candidate(&mut parsed, entry) {
        return None;
    }
    let candidate = &parsed.provenance["audioCandidate"];
    let embedded = &provenance["audioCandidate"];
    if provenance["candidateUrl"] != candidate["url"]
        || ["provider", "id", "url"]
            .iter()
            .any(|field| embedded[*field] != candidate[*field])
    {
        return None;
    }
    parsed.source_url = candidate["url"].as_str()?.to_owned();
    parsed.title = track.title.clone();
    parsed.duration_seconds = track.duration_seconds;
    parsed.artwork_url = track.artwork_url.clone();
    let mut linked = linked_candidate_with_bandcamp(&parsed, false)?;
    linked.confidence = "low".into();
    linked
        .reasons
        .push("Explicit playlist URL; recording identity and permission are unverified".into());
    Some(linked)
}

fn excludes_legacy_playlist_link(
    candidate: &Candidate,
    failed: &[FailedPlaybackCandidate],
) -> bool {
    // SoundCloud's stable numeric ID is assigned by extraction. With only a
    // page URL, a prior failure for that provider cannot be ruled out.
    candidate_failed(candidate, failed)
        || (candidate.provider == "soundcloud"
            && candidate.id.is_empty()
            && failed.iter().any(|source| source.provider == "soundcloud"))
}

fn excludes_candidate_after_failed_attempt(error: &str, identity_rejected: bool) -> bool {
    // An exhausted launch budget or request cancellation never established a
    // source failure. In particular, lookup's limited phase must leave the
    // original playlist URL available for its own reserved extraction.
    !identity_rejected
        && !matches!(
            ResolutionFailure::new(error.to_owned()).kind,
            ResolutionFailureKind::ExtractionBudget | ResolutionFailureKind::Cancelled
        )
}

fn playlist_lookup_deadline(deadline: PlaybackDeadline) -> PlaybackDeadline {
    let reserved = (deadline.remaining() / 3).min(Duration::from_secs(8));
    PlaybackDeadline::at(deadline.instant() - reserved)
}

fn playlist_lookup_can_try_link(error: &str, deadline: PlaybackDeadline) -> bool {
    use crate::playback_failure::{FailureCategory, FailureScope};
    let failure = crate::playback_failure::classify(error);
    !deadline.remaining().is_zero()
        && failure.scope != FailureScope::Global
        && failure.category != FailureCategory::Cancelled
}

fn should_retry_same_candidate(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    if error == "cancelled"
        || error.contains("not found")
        || error.contains("drm protected")
        || error.contains("drm-protected")
    {
        return false;
    }
    // A media 3xx is a transport redirect, not an indication that the selected
    // audio format is unusable. Let the identity-gated same-ID AAC recovery
    // handle it instead of spending the generic alternate-format attempt.
    if explicit_redirect_status(&error).is_some() {
        return false;
    }
    let failure = crate::playback_failure::classify(&error);
    if failure.category == crate::playback_failure::FailureCategory::UnsupportedAudio
        && failure.scope == crate::playback_failure::FailureScope::Source
        && failure.retryable
    {
        // A denied default extractor format may spend the existing single
        // alternate attempt. The caller retains its shared attempt/deadline cap.
        return true;
    }
    // `safe_extractor_error` removes raw "HTTP Error 403" text; recognise
    // its fixed messages too, so a sanitized access/rate/network failure
    // still earns the one bounded fresh retry.
    if error == crate::playback_failure::YOUTUBE_SUPPORT_OUTDATED.to_ascii_lowercase()
        || error.contains("sign-in verification")
    {
        return false;
    }
    if matches!(
        failure.category,
        crate::playback_failure::FailureCategory::SourceAccess
            | crate::playback_failure::FailureCategory::RateLimited
            | crate::playback_failure::FailureCategory::Network
    ) && failure.retryable
        && failure.scope != crate::playback_failure::FailureScope::Recording
    {
        return true;
    }
    [
        "http 403",
        "http 410",
        "http 429",
        "http 5",
        "timed out",
        "timeout",
        "stream access",
        "streamaccess",
        "access was denied",
        "rate limit reached",
        "network connection failed",
    ]
    .iter()
    .any(|marker| error.contains(marker))
}

fn can_retry_same_candidate(error: &str, deadline: PlaybackDeadline) -> bool {
    !deadline.remaining().is_zero() && should_retry_same_candidate(error)
}

/// Resolve a fresh stream for the same candidate after a decoder or CDN failure.
pub async fn recover(
    store: &Store,
    acquisition: &AcquisitionManager,
    track: &Track,
    candidate: &Candidate,
    alternate_format: bool,
    cancel: watch::Receiver<bool>,
) -> Result<ResolvedSource, String> {
    recover_with_trace_context(
        store,
        acquisition,
        track,
        candidate,
        alternate_format,
        cancel,
        None,
        None,
        None,
    )
    .await
}

pub(crate) async fn recover_with_trace_context(
    store: &Store,
    acquisition: &AcquisitionManager,
    track: &Track,
    candidate: &Candidate,
    alternate_format: bool,
    cancel: watch::Receiver<bool>,
    native_operation_id: Option<String>,
    native_seek_operation_id: Option<String>,
    webview_generation: Option<u64>,
) -> Result<ResolvedSource, String> {
    let deadline =
        PlaybackDeadline::after(store_settings_blocking(store)?.playback_startup_timeout());
    recover_with_trace_context_until(
        store,
        acquisition,
        track,
        candidate,
        alternate_format,
        cancel,
        native_operation_id,
        native_seek_operation_id,
        webview_generation,
        deadline,
        true,
    )
    .await
}

pub(crate) async fn recover_with_trace_context_until(
    store: &Store,
    acquisition: &AcquisitionManager,
    track: &Track,
    candidate: &Candidate,
    alternate_format: bool,
    cancel: watch::Receiver<bool>,
    native_operation_id: Option<String>,
    native_seek_operation_id: Option<String>,
    webview_generation: Option<u64>,
    deadline: PlaybackDeadline,
    strict_recording_verification: bool,
) -> Result<ResolvedSource, String> {
    let trace = SourceTrace::new(
        native_operation_id,
        native_seek_operation_id,
        webview_generation,
    );
    trace.event(
        "recovery_start",
        &candidate.provider,
        json!({"alternateFormat":alternate_format}),
    );
    let result = tokio::select! {
        biased;
        _ = wait_for_cancellation(cancel.clone()) => Err("Cancelled".into()),
        result = within_shared_deadline(
            deadline,
            Box::pin(recover_inner(store, acquisition, track, candidate, alternate_format,
                cancel.clone(), trace.clone(), deadline, strict_recording_verification)),
        ) => result,
    };
    let result = normalize_resolver_deadline(result, deadline, *cancel.borrow());
    trace.event("recovery_end", &candidate.provider, json!({"ok":result.is_ok(), "cancelled":result.as_ref().err().is_some_and(|e| e == "Cancelled"), "deadline":result.as_ref().err().is_some_and(|e| e == PLAYBACK_DEADLINE_MESSAGE)}));
    result
}

async fn recover_inner(
    store: &Store,
    acquisition: &AcquisitionManager,
    track: &Track,
    candidate: &Candidate,
    alternate_format: bool,
    cancel: watch::Receiver<bool>,
    trace: SourceTrace,
    deadline: PlaybackDeadline,
    strict_recording_verification: bool,
) -> Result<ResolvedSource, String> {
    if *cancel.borrow() {
        return Err("Cancelled".into());
    }
    let settings = store_settings_blocking(store)?;
    if candidate.provider == "monochrome"
        && candidate
            .source_metadata
            .as_ref()
            .and_then(|metadata| metadata.get("resolverProtocol"))
            .and_then(Value::as_str)
            == Some("v2")
    {
        let service = acquisition
            .monochrome_playback_service()
            .ok_or("Monochrome resolver authorization is unavailable")?;
        let assess =
            |fresh: &Candidate| monochrome_resolver_assessment(store, &settings, track, fresh);
        let fresh = service
            .resolve(
                track,
                settings.matching_level,
                &assess,
                crate::tools::executable(&settings.ffmpeg_path, "ffmpeg"),
                trace.webview_generation.unwrap_or_default(),
                deadline,
                cancel.clone(),
            )
            .await
            .map_err(|error| error.to_string())?
            .ok_or("Monochrome resolver no longer returns a supported source")?;
        if !crate::monochrome_playback::same_resolver_identity(candidate, &fresh.candidate) {
            return Err("Refreshed Monochrome source did not match the selected recording".into());
        }
        return Ok(ResolvedSource {
            origin: ResolvedSourceOrigin::Existing,
            source: fresh.source,
            candidate: Some(fresh.candidate),
            quality: fresh.quality,
            station: None,
            duration: fresh.duration,
        });
    }
    if candidate.provider == "bandcamp"
        && strict_recording_verification
        && crate::bandcamp_fallback::eligible(track, &settings, false, 2)
    {
        return crate::bandcamp_fallback::refresh(
            store,
            acquisition,
            track,
            candidate,
            &settings,
            cancel,
            trace,
            deadline,
        )
        .await;
    }
    let pinned = !strict_recording_verification
        || source_resolution_is_pinned(track, false, &settings, true);
    // Recovery has a new request-scoped trace. Re-read contributor roles for
    // automatic Spotify requests alongside extraction; prior matching evidence
    // is not authority to restore these account-bound roles.
    if !pinned && spotify_role_context::request_is_unmodified_exact_spotify_track(track) {
        let acquisition = acquisition.clone();
        let request = track.clone();
        let role_cancel = cancel.clone();
        spawn_spotify_role_lookup(&trace, track, deadline, move |loader_deadline| async move {
            acquisition
                .read_spotify_track_role_context(&request, loader_deadline, role_cancel)
                .await
        });
    }
    let mut candidate = candidate.clone();
    // Use the same bounded, exact-video AAC resolver that starts explicit
    // YouTube playback. A stall must not force an otherwise working source
    // onto a different client/token profile just because this is recovery.
    let direct_audio = if pinned
        && direct_youtube_enabled()
        && acquisition::uses_managed_ytdlp(&settings.yt_dlp_path)
        && direct_youtube_explicit_id(track, &candidate, 2).is_some()
    {
        try_direct_youtube_explicit_recovery(
            acquisition,
            track,
            &candidate,
            pinned,
            cancel.clone(),
            &trace,
            deadline,
        )
        .await?
    } else {
        None
    };
    let direct_validated = direct_audio.is_some();
    let audio = if let Some(audio) = direct_audio {
        audio
    } else {
        acquisition
            .extract_playback_audio_fresh_or_prepared_traced(
                &candidate,
                &settings,
                cancel.clone(),
                alternate_format,
                trace.clone(),
                deadline,
                None,
            )
            .await?
    };
    if !fresh_candidate_audio_identity_matches(track, &candidate, &audio) {
        return Err(
            "The refreshed audio source did not resolve to the same provider recording".into(),
        );
    }
    bind_linked_soundcloud_provider_id(&mut candidate, &audio);
    let mut aliases = if pinned {
        crate::artist_credit_aliases::VerifiedPlaybackArtistAliases::default()
    } else {
        crate::artist_credit_aliases::cached_verified_playback_artist_aliases(store, track)
    };
    include_candidate_aliases(&mut aliases, track, &candidate, Some(&audio));
    let _ = trace.await_spotify_track_role_context(track).await;
    let requires_identity_check = !pinned || candidate.provider == "bandcamp";
    let proof = verify_with_playback_alias_context_traced(
        track,
        &aliases,
        &mut candidate,
        &audio,
        requires_identity_check,
        settings.matching_level,
        store,
        settings.flexible_matching,
        Some(&trace),
    );
    if proof.is_none() {
        return Err("The refreshed audio source identity does not match this recording".into());
    }
    let audio = if direct_validated {
        audio
    } else {
        // Initial playback and recovery share the same verified-ID transport
        // rescue. A newly extracted URL returning 403 is not a reason to
        // discard a recording that has just passed identity verification.
        validate_or_recover_denied_source(
            acquisition,
            track,
            &settings,
            &candidate,
            audio,
            proof,
            pinned,
            !strict_recording_verification,
            2,
            cancel,
            &trace,
            deadline,
        )
        .await?
    };
    let duration = audio
        .duration_seconds
        .or(candidate.duration_seconds)
        .or(track.duration_seconds)
        .filter(|value| value.is_finite() && *value >= 0.);
    let quality = preview_audio_quality(&audio);
    Ok(ResolvedSource {
        origin: ResolvedSourceOrigin::Existing,
        source: AudioSource {
            input: audio.url,
            ffmpeg: crate::tools::executable(&settings.ffmpeg_path, "ffmpeg"),
            headers: audio.headers,
            decoder_hint: Some(AudioSourceDecoderHint {
                mime_type: Some(audio.mime_type.clone()),
                codec: audio.codec.clone(),
                duration_seconds: audio.duration_seconds,
                content_length: audio.expected_content_length,
                has_video: audio.selected_format_has_video,
                decode_policy: crate::native_output::AudioSourceDecodePolicy::Automatic,
                decoder_fingerprint: None,
            }),

            cenc: None,
        },
        candidate: Some(candidate.clone()),
        quality,
        station: None,
        duration,
    })
}

/// Enrich a resolved candidate with chapter metadata without delaying audio startup.
/// Call this in a background task and apply the result only if the queue item is current.
pub async fn enrich_candidate_chapters(
    track: &Track,
    mut candidate: Candidate,
    settings: &Settings,
    cancel: watch::Receiver<bool>,
) -> Option<Candidate> {
    if candidate.chapters.is_some() {
        return Some(candidate);
    }
    if *cancel.borrow() {
        return None;
    }
    let chapters = tokio::select! {
        _ = tokio::time::sleep(Duration::from_secs(20)) => return None,
        _ = wait_for_cancellation(cancel.clone()) => return None,
        result = acquisition::inspect_chapters(track, &candidate, settings) => result.ok()?,
    };
    if *cancel.borrow() {
        return None;
    }
    candidate.chapters = Some(chapters);
    Some(candidate)
}

#[cfg(test)]
pub(crate) fn linked_candidate_for_tests(track: &Track) -> Option<Candidate> {
    linked_candidate(track)
}

fn linked_candidate(track: &Track) -> Option<Candidate> {
    linked_candidate_with_bandcamp(track, crate::bandcamp::playback_enabled())
}

fn linked_candidate_with_bandcamp(track: &Track, bandcamp_enabled: bool) -> Option<Candidate> {
    let raw = track
        .playback_range
        .as_ref()
        .map(|range| range.source_url.as_str())
        .filter(|url| !url.trim().is_empty())
        .unwrap_or(&track.source_url);

    linked_candidate_from_url(track, raw, bandcamp_enabled)
}

fn recorded_acquisition_deadline(deadline: PlaybackDeadline) -> PlaybackDeadline {
    let now = tokio::time::Instant::now();
    let remaining = deadline.instant().saturating_duration_since(now);
    PlaybackDeadline::at(now + (remaining / 3).min(Duration::from_secs(6)))
}

fn recorded_acquisition_candidate(
    track: &Track,
    failed: &[FailedPlaybackCandidate],
    bandcamp_enabled: bool,
) -> Option<Candidate> {
    if track.local_path.is_some() || track.local_availability != "missing" {
        return None;
    }
    let acquisition = &track.provenance["acquisition"];
    if acquisition["permission"].as_str() == Some("restricted") {
        return None;
    }
    let provider = acquisition["provider"].as_str()?;
    let id = acquisition["id"].as_str()?;
    let (id_provider, provider_id) = id.split_once(':')?;
    if provider != id_provider || provider_id.is_empty() {
        return None;
    }
    let locator = linked_candidate_from_url(track, acquisition["url"].as_str()?, bandcamp_enabled)?;
    if locator.provider != provider
        || if locator.id.is_empty() {
            provider_id.len() > 20 || !provider_id.bytes().all(|byte| byte.is_ascii_digit())
        } else {
            locator.id != id
        }
    {
        return None;
    }
    // The saved locator provides no fresh artist, title or duration evidence.
    let candidate = Candidate {
        provider: locator.provider,
        id: id.to_owned(),
        url: locator.url,
        confidence: "review".into(),
        permission: "unknown".into(),
        ..Candidate::default()
    };
    (!candidate_failed(&candidate, failed)).then_some(candidate)
}

pub(crate) fn linked_candidate_from_url(
    track: &Track,
    raw: &str,
    bandcamp_enabled: bool,
) -> Option<Candidate> {
    // The source URL itself is the explicit Bandcamp selection. Imports may
    // retain `provider = import`, so do not require that catalog label here.
    if let Some(url) = bandcamp_enabled
        .then(|| crate::bandcamp::validate_track_page_url(raw).ok())
        .flatten()
    {
        return Some(Candidate {
            id: String::new(),
            provider: "bandcamp".into(),
            url: url.to_string(),
            title: track.title.clone(),
            uploader: Some(track.artist.clone()),
            duration_seconds: track.duration_seconds,
            artwork_url: track.artwork_url.clone(),
            permission: "unknown".into(),
            confidence: "review".into(),
            ..Candidate::default()
        });
    }

    // A catalog search selection is pinned just like an explicit video link.
    // Derive its identity from the validated canonical URL, never an import hash
    // or a stale provenance ID. Container/access checks still run on resolution.
    if crate::monochrome::validate_url(raw).is_ok() {
        let url = url::Url::parse(raw).ok()?;
        let id = format!("monochrome:{}", url.path().strip_prefix("/track/")?);
        if let Some(candidate) = track
            .provenance
            .get("audioCandidate")
            .and_then(|value| serde_json::from_value::<Candidate>(value.clone()).ok())
            .filter(|candidate| {
                candidate.provider == "monochrome" && candidate.id == id && candidate.url == raw
            })
        {
            return Some(candidate);
        }
        return Some(Candidate {
            id,
            provider: "monochrome".into(),
            url: raw.to_owned(),
            title: track.title.clone(),
            uploader: Some(track.artist.clone()),
            duration_seconds: track.duration_seconds,
            artwork_url: track.artwork_url.clone(),
            permission: "unknown".into(),
            confidence: "review".into(),
            ..Candidate::default()
        });
    }

    if let Some(video_id) = acquisition::youtube_video_id(raw) {
        acquisition::validate_source_url(raw, "youtube").ok()?;
        return Some(Candidate {
            id: format!("youtube:{video_id}"),
            artwork_url: track
                .artwork_url
                .clone()
                .or_else(|| Some(format!("https://i.ytimg.com/vi/{video_id}/hqdefault.jpg"))),
            provider: "youtube".into(),
            url: raw.to_owned(),
            title: track.title.clone(),
            duration_seconds: track.duration_seconds,
            permission: "unknown".into(),
            confidence: "review".into(),
            ..Candidate::default()
        });
    }

    let url = acquisition::validate_source_url(raw, "soundcloud").ok()?;
    let host = url.host_str()?;
    if host != "soundcloud.com" && !host.ends_with(".soundcloud.com") {
        return None;
    }
    let parts = url
        .path_segments()?
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>();
    if parts.len() != 2
        || parts[1] == "sets"
        || matches!(
            parts[0],
            "discover" | "search" | "charts" | "you" | "stream"
        )
    {
        return None;
    }

    // Source imports sometimes put a catalog hash in provider_id. For SoundCloud, the
    // canonical page is the safe identity until inspection supplies a real provider ID.
    let mut canonical = url;
    canonical.set_query(None);
    canonical.set_fragment(None);
    Some(Candidate {
        id: String::new(),
        provider: "soundcloud".into(),
        url: canonical.to_string(),
        title: track.title.clone(),
        duration_seconds: track.duration_seconds,
        permission: "unknown".into(),
        confidence: "review".into(),
        ..Candidate::default()
    })
}

#[cfg(test)]
mod tests {
    include!("explicit_preview_transport_tests.rs");

    #[test]
    fn catalog_placeholders_require_evidence_but_unknown_can_name_a_song() {
        let mut track = Track {
            provider: "catalog".into(),
            artist: "Black Distortion".into(),
            title: "Unknown".into(),
            ..Track::default()
        };
        assert!(!catalog_entry_requires_audio_identity(&track));
        track.artist = "Unknown artist".into();
        assert!(catalog_entry_requires_audio_identity(&track));
        track.artist = "Artist".into();
        track.title = "Data Track".into();
        assert!(catalog_entry_requires_audio_identity(&track));
        track.isrc = Some("USABC2600001".into());
        assert!(!catalog_entry_requires_audio_identity(&track));
    }

    #[test]
    fn fresh_alias_lookup_is_bounded_to_one_plausible_candidate() {
        assert_eq!(
            fresh_alias_budget(Duration::from_secs(20)),
            Duration::from_secs(17)
        );
        assert_eq!(fresh_alias_budget(Duration::from_secs(3)), Duration::ZERO);
        let track = Track {
            artist: "Quantic, Nidia Gongora".into(),
            title: "Amor en Francia".into(),
            duration_seconds: Some(270.293),
            ..Track::default()
        };
        let candidate = Candidate {
            id: "youtube:x1aO1kcVeu4".into(),
            provider: "youtube".into(),
            title: "Quantic, Nidia Góngora - Amor en Francia".into(),
            duration_seconds: Some(270.0),
            confidence: "review".into(),
            permission: "unknown".into(),
            uploader: Some("Tru Thoughts Records".into()),
            ..Candidate::default()
        };
        let pass = AliasResolutionPass::default();
        assert!(!pass.claim_fresh_alias_lookup(&track, &candidate, Duration::ZERO));
        let wrong = Candidate {
            title: "Quantic, Nidia Góngora - Different Song".into(),
            ..candidate.clone()
        };
        assert!(!pass.claim_fresh_alias_lookup(&track, &wrong, Duration::from_secs(1)));
        assert!(pass.claim_fresh_alias_lookup(&track, &candidate, Duration::from_secs(1)));
        assert!(!pass.claim_fresh_alias_lookup(&track, &candidate, Duration::from_secs(1)));
    }

    fn retained_travelling_song_request() -> Track {
        let fixture: Value = serde_json::from_str(include_str!(
            "../fixtures/travelling-song-spotify-request.json"
        ))
        .unwrap();
        serde_json::from_value(fixture["tracks"][0].clone()).unwrap()
    }

    fn alias_lookahead_gate() -> CandidateGateResult {
        CandidateGateResult {
            path: CandidateGatePath::PolicyInspect,
            shared: policy_matching::SharedEvidenceRank {
                relationship: crate::recording_match::MatchRelationship::Unresolved,
                action: crate::recording_match::MatchAction::Inspect,
                proof_strength: crate::recording_match::ProofStrength::MetadataOnly,
                ambiguity_count: 0,
                alternative_category: 0,
            },
            artist_alias_lookahead: true,
        }
    }

    #[test]
    fn spotify_request_lookahead_accepts_saved_and_unsaved_rows_and_keeps_guards() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(&directory.path().join("lookahead-saved.sqlite")).unwrap();
        let track = retained_travelling_song_request();
        assert!(crate::discogs_release_lexical_aliases::spotify_request(&track).is_some());
        let gate = alias_lookahead_gate();
        assert_eq!(gate.path, CandidateGatePath::PolicyInspect);
        assert!(store.get_library_track(&track.id).unwrap().is_none());
        assert!(should_start_artist_alias_lookahead(
            &track,
            gate.artist_alias_lookahead,
            false,
            true,
            false,
            false,
        ));

        store.save_track(&track).unwrap();
        assert!(store.get_library_track(&track.id).unwrap().is_some());
        assert!(should_start_artist_alias_lookahead(
            &track,
            gate.artist_alias_lookahead,
            false,
            true,
            false,
            false,
        ));

        let mut locked = track.clone();
        locked.provenance["explicitSourceLock"] = json!(true);
        let settings = store.settings().unwrap();
        let pinned = source_resolution_is_pinned(&locked, false, &settings, true);
        assert!(pinned);
        assert!(!should_start_artist_alias_lookahead(
            &locked, true, pinned, true, false, false,
        ));

        for (search_gap, pinned, enabled, duration_enriched, cached) in [
            (false, false, true, false, false),
            (true, true, true, false, false),
            (true, false, false, false, false),
            (true, false, true, true, false),
            (true, false, true, false, true),
        ] {
            assert!(!should_start_artist_alias_lookahead(
                &track,
                search_gap,
                pinned,
                enabled,
                duration_enriched,
                cached,
            ));
        }

        for changed in [
            Track {
                version: Some("Live".into()),
                ..track.clone()
            },
            Track {
                playback_range: Some(crate::models::PlaybackRange {
                    parent_track_id: "parent".into(),
                    chapter_id: "chapter".into(),
                    source_url: "https://example.invalid/audio".into(),
                    start_time: 0.0,
                    end_time: 30.0,
                    parent_title: "Parent".into(),
                    parent_duration_seconds: Some(60.0),
                }),
                ..track.clone()
            },
        ] {
            assert!(!should_start_artist_alias_lookahead(
                &changed, true, false, true, false, false,
            ));
        }
        for field in ["artist", "title", "album", "durationSeconds", "version"] {
            let mut manual = track.clone();
            manual.provenance["manualFields"][field] = json!(true);
            assert!(
                !should_start_artist_alias_lookahead(&manual, true, false, true, false, false,),
                "manual {field}"
            );
        }
    }

    #[tokio::test]
    async fn alias_lookahead_starts_before_extraction_and_is_consumed_once() {
        let pass = AliasResolutionPass::default();
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (finish_tx, finish_rx) = tokio::sync::oneshot::channel();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let worker_calls = calls.clone();
        let order = Arc::new(std::sync::Mutex::new(Vec::new()));
        let worker_order = order.clone();
        assert!(pass.claim_fresh_alias_attempt());
        assert!(pass.start_alias_lookahead(async move {
            worker_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            worker_order.lock().unwrap().push("alias started");
            let _ = started_tx.send(());
            let _ = finish_rx.await;
            Ok(())
        }));
        started_rx.await.unwrap();

        let candidate_track = Track {
            artist: "Quantic, Nidia Gongora".into(),
            title: "Amor en Francia".into(),
            duration_seconds: Some(270.293),
            ..Track::default()
        };
        let candidate = Candidate {
            id: "youtube:x1aO1kcVeu4".into(),
            provider: "youtube".into(),
            title: "Quantic, Nidia Góngora - Amor en Francia".into(),
            duration_seconds: Some(270.0),
            confidence: "review".into(),
            permission: "unknown".into(),
            uploader: Some("Tru Thoughts Records".into()),
            ..Candidate::default()
        };
        assert!(plausible_artist_alias_block(&candidate_track, &candidate));
        assert!(!pass.claim_fresh_alias_lookup(
            &candidate_track,
            &candidate,
            Duration::from_secs(1),
        ));

        order.lock().unwrap().push("extraction started");
        assert_eq!(
            *order.lock().unwrap(),
            ["alias started", "extraction started"]
        );
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        finish_tx.send(()).unwrap();
        assert_eq!(
            pass.wait_for_alias_lookahead(
                watch::channel(false).1,
                PlaybackDeadline::after(Duration::from_secs(5)),
            )
            .await,
            Some(Ok(())),
        );
        assert!(pass.has_fresh_alias_attempt());
        assert!(pass.has_alias_lookahead());
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(pass
            .wait_for_alias_lookahead(
                watch::channel(false).1,
                PlaybackDeadline::after(Duration::from_secs(5)),
            )
            .await
            .is_none());
    }

    #[tokio::test]
    async fn aborting_alias_lookahead_waiter_aborts_only_its_consumer() {
        let pass = Arc::new(AliasResolutionPass::default());
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (dropped_tx, dropped_rx) = tokio::sync::oneshot::channel();
        assert!(pass.claim_fresh_alias_attempt());
        assert!(pass.start_alias_lookahead(async move {
            let _drop_signal = DropSignal(Some(dropped_tx));
            let _ = started_tx.send(());
            std::future::pending::<()>().await;
            Ok(())
        }));
        started_rx.await.unwrap();
        let waiting_pass = pass.clone();
        let waiter = tokio::spawn(async move {
            waiting_pass
                .wait_for_alias_lookahead(
                    watch::channel(false).1,
                    PlaybackDeadline::after(Duration::from_secs(5)),
                )
                .await
        });
        tokio::task::yield_now().await;
        waiter.abort();
        assert!(dropped_rx.await.is_ok());
        assert!(pass.has_alias_lookahead());
        assert!(pass.has_fresh_alias_attempt());
        assert!(!pass.claim_fresh_alias_attempt());
    }

    #[tokio::test]
    async fn alias_lookahead_cancel_deadline_and_pass_drop_abort_owned_task() {
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let pass = AliasResolutionPass::default();
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (dropped_tx, dropped_rx) = tokio::sync::oneshot::channel();
        assert!(pass.claim_fresh_alias_attempt());
        assert!(pass.start_alias_lookahead(async move {
            let _drop_signal = DropSignal(Some(dropped_tx));
            let _ = started_tx.send(());
            std::future::pending::<()>().await;
            Ok(())
        }));
        started_rx.await.unwrap();
        cancel_tx.send(true).unwrap();
        assert_eq!(
            pass.wait_for_alias_lookahead(
                cancel_rx,
                PlaybackDeadline::after(Duration::from_secs(5))
            )
            .await,
            Some(Err("Cancelled".into())),
        );
        assert!(dropped_rx.await.is_ok());
        assert!(pass.has_fresh_alias_attempt());
        assert!(!pass.claim_fresh_alias_attempt());

        let pass = AliasResolutionPass::default();
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (dropped_tx, dropped_rx) = tokio::sync::oneshot::channel();
        assert!(pass.claim_fresh_alias_attempt());
        assert!(pass.start_alias_lookahead(async move {
            let _drop_signal = DropSignal(Some(dropped_tx));
            let _ = started_tx.send(());
            std::future::pending::<()>().await;
            Ok(())
        }));
        started_rx.await.unwrap();
        assert!(pass
            .wait_for_alias_lookahead(
                watch::channel(false).1,
                PlaybackDeadline::at(tokio::time::Instant::now()),
            )
            .await
            .unwrap()
            .is_err());
        assert!(dropped_rx.await.is_ok());
        assert!(pass.has_fresh_alias_attempt());
        assert!(!pass.claim_fresh_alias_attempt());

        let pass = AliasResolutionPass::default();
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (dropped_tx, dropped_rx) = tokio::sync::oneshot::channel();
        assert!(pass.claim_fresh_alias_attempt());
        assert!(pass.start_alias_lookahead(async move {
            let _drop_signal = DropSignal(Some(dropped_tx));
            let _ = started_tx.send(());
            std::future::pending::<()>().await;
            Ok(())
        }));
        started_rx.await.unwrap();
        drop(pass);
        assert!(dropped_rx.await.is_ok());
    }

    #[tokio::test]
    async fn catalog_alias_headstart_keeps_one_flight_alive_while_extraction_proceeds() {
        let pass = AliasResolutionPass::default();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let worker_calls = calls.clone();
        let order = Arc::new(std::sync::Mutex::new(Vec::new()));
        let worker_order = order.clone();
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (finish_tx, finish_rx) = tokio::sync::oneshot::channel();
        let (dropped_tx, mut dropped_rx) = tokio::sync::oneshot::channel();
        assert!(pass.claim_fresh_alias_attempt());
        assert!(pass.start_alias_lookahead(async move {
            let _drop_signal = DropSignal(Some(dropped_tx));
            worker_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            worker_order.lock().unwrap().push("alias started");
            let _ = started_tx.send(());
            let _ = finish_rx.await;
            worker_order.lock().unwrap().push("alias completed");
            Ok(())
        }));
        started_rx.await.unwrap();

        let headstart = pass
            .wait_for_alias_lookahead_for(
                watch::channel(false).1,
                PlaybackDeadline::after(Duration::from_secs(5)),
                Duration::from_millis(5),
                true,
            )
            .await;
        assert_eq!(headstart, Some(Err("Alias lookup still pending".into())));
        assert!(
            dropped_rx.try_recv().is_err(),
            "head-start timeout keeps worker alive"
        );
        assert!(pass.has_alias_lookahead());

        // Candidate extraction can run while the exact same alias flight is pending.
        order.lock().unwrap().push("extraction started");
        assert_eq!(
            *order.lock().unwrap(),
            ["alias started", "extraction started"]
        );
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        finish_tx.send(()).unwrap();
        assert_eq!(
            pass.wait_for_alias_lookahead(
                watch::channel(false).1,
                PlaybackDeadline::after(Duration::from_secs(5)),
            )
            .await,
            Some(Ok(())),
        );
        assert_eq!(
            *order.lock().unwrap(),
            ["alias started", "extraction started", "alias completed"]
        );
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(
            dropped_rx.await.is_ok(),
            "completed worker is consumed once"
        );
        assert!(pass.has_fresh_alias_attempt());
        assert!(
            !pass.claim_fresh_alias_attempt(),
            "late resolution cannot start a duplicate lookup"
        );
    }

    #[tokio::test]
    async fn completed_catalog_alias_task_is_consumed_before_a_second_extraction() {
        let pass = AliasResolutionPass::default();
        let trace = SourceTrace::new(None, None, None);
        assert!(pass.claim_fresh_alias_attempt());
        assert!(pass.start_alias_lookahead(async { Ok(()) }));
        for _ in 0..10 {
            if pass.alias_lookahead_is_finished() {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(pass.alias_lookahead_is_finished());
        assert!(
            trace.try_spend_extraction(),
            "first extraction already happened"
        );
        assert_eq!(
            pass.consume_finished_alias_lookahead(
                watch::channel(false).1,
                PlaybackDeadline::after(Duration::from_secs(5)),
            )
            .await,
            Some(Ok(())),
        );
        assert_eq!(trace.extraction_attempts_used(), 1);
        assert!(pass.has_fresh_alias_attempt());
        assert!(
            !pass.claim_fresh_alias_attempt(),
            "no second lookup is started"
        );
    }
    #[test]
    fn recovery_has_one_shared_slot_independent_of_normal_extractions() {
        let trace = SourceTrace::new(None, None, None);
        let parallel = trace.clone();
        assert!(trace.try_spend_extraction());
        assert!(parallel.try_spend_extraction());
        assert!(!trace.try_spend_extraction());
        assert!(trace.try_spend_recovery());
        assert!(!parallel.try_spend_recovery());
        assert_eq!(trace.extraction_attempts_used(), 2);
    }

    #[test]
    fn verified_alias_rescore_opens_exact_provisional_caption_without_weakening_restrictions() {
        let track = Track {
            id: "catalog:legacy-spelling".into(),
            provider: "catalog".into(),
            title: "Song".into(),
            artist: "Legacy Spelling".into(),
            duration_seconds: Some(180.0),
            ..Track::default()
        };
        let alias = Track {
            artist: "Canonical Artist".into(),
            ..track.clone()
        };
        let candidate = || {
            let mut candidate = Candidate {
                id: "youtube:exact-caption".into(),
                provider: "youtube".into(),
                url: "https://www.youtube.com/watch?v=abcdefghijk".into(),
                title: "Canonical Artist - Song".into(),
                duration_seconds: Some(180.0),
                permission: "unknown".into(),
                ..Candidate::default()
            };
            crate::matching::score_candidate(&track, &mut candidate);
            candidate
        };

        let mut valid = candidate();
        assert!(rescore_candidate_with_verified_aliases(
            &track,
            std::slice::from_ref(&alias),
            &[],
            &mut valid,
        ));
        assert_ne!(valid.confidence, "low");
        assert!(crate::source_fallback::is_provisional_playback_candidate(
            &alias, &valid
        ));

        let mut unproven = Track {
            title: "Different recording".into(),
            ..alias.clone()
        };
        unproven.artist = "Canonical Artist".into();
        let mut rejected_alias = candidate();
        assert!(!rescore_candidate_with_verified_aliases(
            &track,
            &[unproven],
            &[],
            &mut rejected_alias,
        ));
        assert_eq!(rejected_alias.confidence, "low");
        assert!(!crate::source_fallback::is_provisional_playback_candidate(
            &alias,
            &rejected_alias
        ));

        let mut wrong_version = candidate();
        wrong_version.title = "Canonical Artist - Song (Live)".into();
        wrong_version
            .reasons
            .push("Recording version conflicts with catalog".into());
        assert!(!rescore_candidate_with_verified_aliases(
            &track,
            std::slice::from_ref(&alias),
            &[],
            &mut wrong_version,
        ));
        assert_eq!(wrong_version.confidence, "low");

        let mut restricted = candidate();
        restricted.permission = "restricted".into();
        assert!(!rescore_candidate_with_verified_aliases(
            &track,
            std::slice::from_ref(&alias),
            &[],
            &mut restricted,
        ));
        assert_eq!(restricted.confidence, "low");
    }

    #[test]
    fn absent_bandcamp_fallback_cannot_hide_a_primary_identity_failure() {
        assert_eq!(
            merge_resolution_errors(
                SOURCE_IDENTITY_REJECTED.into(),
                "No verified publicly streamable Bandcamp recording was found".into()
            ),
            SOURCE_IDENTITY_REJECTED
        );
    }

    #[test]
    fn independent_catalog_duration_overlay_cannot_rewrite_recording_identity() {
        let original = Track {
            id: "radio_song:catalog-overlay".into(),
            provider: "radio_song".into(),
            provider_id: "catalog-overlay".into(),
            title: "Recording".into(),
            artist: "Artist & Guest".into(),
            ..Track::default()
        };
        let snapshot = original.clone();
        // This is the request identity consumed by the catalog service. The
        // resolver checks its digest against the service's existing key API.
        let fingerprint = json!({"id":original.id,"provider":original.provider,
            "providerId":original.provider_id,"sourceUrl":original.source_url,
            "title":original.title,"artist":original.artist,"album":original.album,
            "albumArtist":original.album_artist,"duration":original.duration_seconds,
            "isrc":original.isrc,"version":original.version,"range":original.playback_range});
        let mut enriched = original.clone();
        enriched.duration_seconds = Some(197.123);
        enriched.isrc = Some("USABC2600001".into());
        enriched.provenance["playbackCatalogDurationProof"] = json!({"version":1});
        let prepared = crate::remote_playlists::PreparedCatalogDuration {
            track: enriched.clone(),
            original_fingerprint: fingerprint,
            verified_artist_variants: Vec::new(),
        };
        let policy = crate::discogs_duration_orchestration::CatalogDurationPolicy {
            matching_level: crate::recording_match::MatchLevel::Balanced,
            flexible_options: crate::recording_match::FlexibleMatchingOptions::default(),
        };
        assert_eq!(
            validated_catalog_duration_track(&original, prepared.clone(), policy),
            Some(enriched)
        );
        assert_eq!(original, snapshot);
        for field in [
            "title",
            "artist",
            "provider",
            "range",
            "fingerprint",
            "duration",
        ] {
            let mut changed = prepared.clone();
            match field {
                "title" => changed.track.title = "Different recording".into(),
                "artist" => changed.track.artist = "Different performer".into(),
                "provider" => changed.track.provider_id = "different".into(),
                "range" => changed.track.local_path = Some("/unregistered/audio".into()),
                "fingerprint" => {
                    changed.original_fingerprint["title"] = json!("Different recording")
                }
                _ => changed.track.duration_seconds = Some(f64::NAN),
            }
            assert!(
                validated_catalog_duration_track(&original, changed, policy).is_none(),
                "{field}"
            );
        }
    }

    #[test]
    fn discogs_edition_search_uses_only_the_verified_album_query() {
        let mut track = Track {
            album: Some("Edition Two".into()),
            provenance: json!({
                "playbackCatalogDurationProof": {
                    "provider": "discogsAppleCompleteAlbum",
                    "releaseDateClaim": "barcodeMatched",
                    "evidence": {
                        "appleArtist": "A. Rivera & G. Mukherjee",
                        "appleTitle": "Sonata, Act II (Arr. S. Dubois): Moderato",
                        "appleAlbumDate": "2024-02-09"
                    }
                }
            }),
            ..Track::default()
        };
        let mut trace = SourceTrace::new(None, None, None);
        assert!(trace.verified_discogs_edition_query(&track).is_none());
        trace.catalog_duration_enriched = true;
        assert_eq!(
            trace.verified_discogs_edition_query(&track).as_deref(),
            Some("A. Rivera & G. Mukherjee Sonata, Act II (Arr. S. Dubois): Moderato Edition Two 2024"),
        );
        track.provenance["playbackCatalogDurationProof"]["releaseDateClaim"] = json!("dateMatched");
        assert!(trace.verified_discogs_edition_query(&track).is_none());
    }

    #[test]
    fn discogs_other_release_duration_overlay_is_bound_to_original_flexible_policy() {
        let original: Track = serde_json::from_str(include_str!(
            "../tests/fixtures/bacc-discogs-request-track.json"
        ))
        .unwrap();
        let release: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/bacc-discogs-release.json"))
                .unwrap();
        let mut apple: serde_json::Value = serde_json::from_str(include_str!(
            "../tests/fixtures/bacc-apple-album-lookup.json"
        ))
        .unwrap();
        // Synthetic date-only variant of the explicit edition. The real
        // current lookup is cleaned and must never authorize this overlay.
        for row in apple["results"].as_array_mut().unwrap() {
            row["releaseDate"] = json!("2026-08-13T12:00:00Z");
        }
        assert!(
            crate::remote_playlists::catalog_duration_proof::discogs_apple_duration_crosswalk::verify(
                &original, &release, &apple,
            )
            .is_none()
        );
        let policy = crate::discogs_duration_orchestration::CatalogDurationPolicy {
            matching_level: crate::recording_match::MatchLevel::Flexible,
            flexible_options: crate::recording_match::FlexibleMatchingOptions::default(),
        };
        let crosswalk =
            crate::remote_playlists::catalog_duration_proof::discogs_apple_duration_crosswalk::verify_same_year_other_release(
                &original,
                &release,
                &apple,
                policy.matching_level,
                policy.flexible_options,
            )
            .unwrap();
        let request_fingerprint =
            crate::discogs_duration_orchestration::full_request_fingerprint(&original).unwrap();
        let policy_fingerprint = policy.fingerprint(&request_fingerprint).unwrap();
        let mut prepared_track = original.clone();
        prepared_track.duration_seconds = Some(crosswalk.duration_seconds);
        prepared_track.provenance["playbackCatalogDurationProof"] = json!({
            "version": 2,
            "provider": "discogsAppleCompleteAlbum",
            "requestFingerprint": request_fingerprint,
            "policyFingerprint": policy_fingerprint,
            "matchingLevel": policy.matching_level,
            "flexibleOptions": policy.flexible_options,
            "releaseDateClaim": crosswalk.evidence["releaseDateClaim"],
            "sourceFingerprint": "a".repeat(64),
            "checkedAt": 1,
            "evidence": crosswalk.evidence,
        });
        let prepared = crate::remote_playlists::PreparedCatalogDuration {
            track: prepared_track,
            original_fingerprint: crate::remote_playlists::alias_hydration_identity(&original),
            verified_artist_variants: Vec::new(),
        };
        assert!(validated_catalog_duration_track(&original, prepared.clone(), policy).is_some());

        let balanced = crate::discogs_duration_orchestration::CatalogDurationPolicy {
            matching_level: crate::recording_match::MatchLevel::Balanced,
            flexible_options: policy.flexible_options,
        };
        assert!(validated_catalog_duration_track(&original, prepared.clone(), balanced).is_none());
        let flexible_without_release =
            crate::discogs_duration_orchestration::CatalogDurationPolicy {
                matching_level: crate::recording_match::MatchLevel::Flexible,
                flexible_options: crate::recording_match::FlexibleMatchingOptions {
                    allow_other_releases: false,
                    ..policy.flexible_options
                },
            };
        assert!(
            validated_catalog_duration_track(&original, prepared, flexible_without_release)
                .is_none()
        );
    }

    #[test]
    fn direct_youtube_gate_preserves_explicit_source_and_rejects_ranges_and_catalog_rows() {
        let track = Track {
            id: "saved-library-occurrence".into(),
            provider: "youtube".into(),
            provider_id: "uZGRATckoBM".into(),
            source_url: "https://www.youtube.com/watch?v=uZGRATckoBM".into(),
            title: "Matthew".into(),
            duration_seconds: Some(228.),
            ..Track::default()
        };
        let candidate = Candidate {
            id: "youtube:uZGRATckoBM".into(),
            provider: "youtube".into(),
            url: track.source_url.clone(),
            title: track.title.clone(),
            ..Candidate::default()
        };
        assert_eq!(
            direct_youtube_explicit_id(&track, &candidate, 2),
            Some("uZGRATckoBM")
        );
        assert!(direct_youtube_explicit_id(&track, &candidate, 1).is_none());
        for changed in [
            Track {
                provider: "spotify".into(),
                ..track.clone()
            },
            Track {
                provider_id: "aqz-KE-bpKQ".into(),
                ..track.clone()
            },
            Track {
                source_url: "https://www.youtube.com/watch?v=aqz-KE-bpKQ".into(),
                ..track.clone()
            },
            Track {
                version: Some("Live".into()),
                ..track.clone()
            },
            Track {
                version: Some("Original Mix".into()),
                ..track.clone()
            },
            Track {
                local_path: Some("local.wav".into()),
                ..track.clone()
            },
            Track {
                asset_id: Some("asset".into()),
                ..track.clone()
            },
            Track {
                duration_seconds: None,
                ..track.clone()
            },
            Track {
                duration_seconds: Some(f64::NAN),
                ..track.clone()
            },
            Track {
                provenance: json!({"chapters":[{"startTime":0}]}),
                ..track.clone()
            },
        ] {
            assert!(direct_youtube_explicit_id(&changed, &candidate, 2).is_none());
        }
        let chapter = crate::models::Chapter {
            id: "chapter".into(),
            title: "part".into(),
            start_seconds: 0.,
            end_seconds: 30.,
            confidence: "review".into(),
            suggested_track: None,
            suggestion_confidence: None,
        };
        let changed = Candidate {
            chapters: Some(vec![chapter]),
            ..candidate.clone()
        };
        assert!(direct_youtube_explicit_id(&track, &changed, 2).is_none());
        for changed in [
            Candidate {
                id: "youtube:aqz-KE-bpKQ".into(),
                ..candidate.clone()
            },
            Candidate {
                provider: "soundcloud".into(),
                ..candidate.clone()
            },
            Candidate {
                url: "http://www.youtube.com/watch?v=uZGRATckoBM".into(),
                ..candidate.clone()
            },
            Candidate {
                url: "https://www.youtube.com:444/watch?v=uZGRATckoBM".into(),
                ..candidate.clone()
            },
            Candidate {
                url: "https://user:private@www.youtube.com/watch?v=uZGRATckoBM".into(),
                ..candidate.clone()
            },
            Candidate {
                url: "https://www.youtube.com/watch?v=aqz-KE-bpKQ".into(),
                ..candidate.clone()
            },
        ] {
            assert!(direct_youtube_explicit_id(&track, &changed, 2).is_none());
        }
    }

    #[test]
    fn direct_youtube_opportunity_preserves_absolute_fallback_reserve() {
        let original = PlaybackDeadline::after(Duration::from_secs(20));
        let first = direct_youtube_opportunity_deadline(original).unwrap();
        assert!(first.remaining() <= Duration::from_secs(4));
        assert!(first.remaining() > Duration::from_secs(3));
        let late_original = PlaybackDeadline::after(Duration::from_secs(10));
        let late = direct_youtube_opportunity_deadline(late_original).unwrap();
        assert_eq!(
            late.instant(),
            late_original.instant() - Duration::from_secs(8)
        );
        assert!(
            direct_youtube_opportunity_deadline(PlaybackDeadline::after(Duration::from_secs(8)))
                .is_none()
        );
        assert!(
            direct_youtube_opportunity_deadline(PlaybackDeadline::after(Duration::from_secs(1)))
                .is_none()
        );
    }

    #[test]
    fn fresh_recovery_has_a_small_bounded_budget_after_primary_reserve_expires() {
        let late_original = PlaybackDeadline::after(Duration::from_secs(4));
        assert!(direct_youtube_opportunity_deadline(late_original).is_none());
        let recovery = direct_youtube_recovery_deadline(late_original).unwrap();
        assert!(recovery.remaining() <= Duration::from_secs(3));
        assert!(recovery.remaining() > Duration::from_secs(2));
        assert_eq!(
            recovery.instant(),
            late_original.instant() - Duration::from_secs(1)
        );

        let short = PlaybackDeadline::after(Duration::from_millis(900));
        assert!(direct_youtube_recovery_deadline(short).is_none());
        let long = PlaybackDeadline::after(Duration::from_secs(30));
        let capped = direct_youtube_recovery_deadline(long).unwrap();
        assert!(capped.remaining() <= Duration::from_secs(6));
        assert!(capped.instant() < long.instant());
    }

    #[test]
    fn direct_youtube_defaults_on_with_explicit_rollback() {
        assert!(direct_youtube_policy(None));
        assert!(direct_youtube_policy(Some("1")));
        for value in ["0", "false", "", "invalid"] {
            assert!(!direct_youtube_policy(Some(value)));
        }
    }

    #[test]
    fn direct_youtube_foreground_context_supports_both_engines_and_excludes_preparations() {
        assert!(direct_youtube_foreground_context(&SourceTrace::new(
            Some("native-start".into()),
            None,
            None
        )));
        assert!(!direct_youtube_foreground_context(&SourceTrace::new(
            Some("preparation:owner".into()),
            None,
            None
        )));
        assert!(direct_youtube_foreground_context(&SourceTrace::new(
            None,
            None,
            Some(1)
        )));
        assert!(direct_youtube_foreground_context(&SourceTrace::new(
            Some("native-start".into()),
            None,
            Some(1)
        )));
    }

    #[test]
    fn direct_youtube_accepts_durationless_playlist_occurrences_with_fresh_exact_metadata() {
        let track = Track {
            id: "youtube:kiy05zewUpg".into(),
            provider: "youtube".into(),
            provider_id: "kiy05zewUpg".into(),
            source_url: "https://www.youtube.com/watch?v=kiy05zewUpg".into(),
            title: "Floating Points (5 Hour Set) | Boiler Room: New York".into(),
            provenance: json!({"remotePlaylist":true,"available":true,"remoteEntryId":"fixture"}),
            ..Track::default()
        };
        let candidate = Candidate {
            id: track.id.clone(),
            provider: track.provider.clone(),
            url: track.source_url.clone(),
            title: track.title.clone(),
            ..Candidate::default()
        };
        let audio = acquisition::PreviewAudio {
            url: "https://r1---fixture.googlevideo.com/videoplayback".into(),
            mime_type: "audio/mp4".into(),
            codec: Some("mp4a.40.2".into()),
            bitrate_kbps: None,
            duration_seconds: Some(19_770.0),
            source_metadata: None,
            resolved_title: Some(track.title.clone()),
            resolved_provider_id: Some(track.provider_id.clone()),
            chapters: None,
            selected_format_id: Some("140".into()),
            selected_format_has_video: false,
            expected_content_length: None,
            provider_session: None,
            headers: vec![],
        };
        assert_eq!(
            direct_youtube_explicit_id(&track, &candidate, 2),
            Some("kiy05zewUpg")
        );
        assert!(explicit_youtube_metadata_matches(
            &track, &candidate, &audio, true
        ));
        assert!(!explicit_youtube_metadata_matches(
            &track, &candidate, &audio, false
        ));

        for altered in [
            acquisition::PreviewAudio {
                resolved_title: Some("Floating Points (different set)".into()),
                ..audio.clone()
            },
            acquisition::PreviewAudio {
                resolved_provider_id: Some("aqz-KE-bpKQ".into()),
                ..audio.clone()
            },
            acquisition::PreviewAudio {
                duration_seconds: None,
                ..audio.clone()
            },
            acquisition::PreviewAudio {
                duration_seconds: Some(f64::INFINITY),
                ..audio.clone()
            },
        ] {
            assert!(!explicit_youtube_metadata_matches(
                &track, &candidate, &altered, true
            ));
        }
        for provenance in [
            json!({"remotePlaylist":true,"available":false,"remoteEntryId":"fixture"}),
            json!({"remotePlaylist":true,"available":true}),
            json!({"remotePlaylist":true,"available":true,"remoteEntryId":"fixture","youtubeUpcoming":true}),
        ] {
            let altered = Track {
                provenance,
                ..track.clone()
            };
            assert!(direct_youtube_explicit_id(&altered, &candidate, 2).is_none());
        }
        let with_duration = Track {
            duration_seconds: Some(19_800.0),
            ..track
        };
        assert!(!explicit_youtube_metadata_matches(
            &with_duration,
            &candidate,
            &audio,
            true
        ));
    }

    #[tokio::test]
    async fn exact_youtube_music_album_video_plays_at_its_real_length() {
        let id = "kCaRsCZSlXQ";
        let track = Track {
            id: format!("youtube:{id}"),
            provider: "youtube".into(),
            provider_id: id.into(),
            source_url: format!("https://www.youtube.com/watch?v={id}"),
            artist: "Uxía, Javier Ruibal".into(),
            title: "De Tu Casa a la Mía".into(),
            duration_seconds: Some(235.0),
            provenance: json!({"catalogProvider":"youtube-music","albumBrowseId":"MPREb_fixture"}),
            ..Track::default()
        };
        let candidate = linked_candidate(&track).unwrap();
        let audio = acquisition::PreviewAudio {
            url: "https://fixture.invalid/audio".into(),
            mime_type: "audio/webm".into(),
            codec: Some("opus".into()),
            bitrate_kbps: None,
            duration_seconds: Some(274.0),
            source_metadata: Some(json!({"provider":"youtube","artist":"Uxía, Javier Ruibal"})),
            resolved_title: Some("UXÍA & JAVIER RUIBAL – De tu casa a la mÍa".into()),
            resolved_provider_id: Some(id.into()),
            chapters: None,
            selected_format_id: None,
            selected_format_has_video: false,
            expected_content_length: None,
            provider_session: None,
            headers: vec![],
        };
        assert!(explicit_youtube_metadata_matches(
            &track, &candidate, &audio, true
        ));
        assert!(!explicit_youtube_metadata_matches(
            &track, &candidate, &audio, false
        ));
        let mut ordinary = track.clone();
        ordinary.provenance = json!({});
        assert!(!explicit_youtube_metadata_matches(
            &ordinary, &candidate, &audio, true
        ));

        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(&directory.path().join("exact-album.sqlite")).unwrap());
        let settings = Settings::default();
        let aliases = crate::artist_credit_aliases::VerifiedPlaybackArtistAliases::default();
        assert!(verify_with_playback_alias_context_traced(
            &ordinary,
            &aliases,
            &mut candidate.clone(),
            &audio,
            true,
            settings.matching_level,
            &store,
            settings.flexible_matching,
            None,
        )
        .is_none());

        let counterpart_id = "rpCswezRrLs";
        for (fresh, cached, known_audio, expected_id, expected_label) in [
            (274.0, false, false, id, Some(json!(274.0))),
            (235.0, true, true, id, Some(Value::Null)),
            (237.0, true, false, counterpart_id, Some(Value::Null)),
            (237.1, true, false, id, None),
        ] {
            let mut track = track.clone();
            if cached {
                let mut row = track.clone();
                row.provenance["albumAudioVideoId"] = json!(counterpart_id);
                store
                    .set_provider_cache(
                        "youtube-music.release-tracks.v1",
                        "MPREb_fixture",
                        &json!([row]),
                        60,
                    )
                    .unwrap();
            }
            if known_audio {
                track.provenance["albumAudioVideoId"] = json!(id);
            }
            let deadline = PlaybackDeadline::after(Duration::from_secs(5));
            let fixture = Arc::new(acquisition::RecoveryAcquisitionFixture {
                audio: acquisition::PreviewAudio {
                    duration_seconds: Some(fresh),
                    resolved_provider_id: Some(expected_id.into()),
                    ..audio.clone()
                },
                roles: None,
                request: track.clone(),
                deadline: deadline.instant(),
                allow_earlier_deadline: true,
                role_reads: Default::default(),
                extractions: Default::default(),
                validations: Default::default(),
                hold_extraction: false,
                extraction_started: Default::default(),
            });
            let connections = Arc::new(crate::connections::ConnectionManager::new(store.clone()));
            let manager = AcquisitionManager::new_for_playback_test(store.clone(), connections)
                .with_recovery_fixture_for_test(fixture.clone());
            let (_tx, cancel) = watch::channel(false);
            let mut trace = SourceTrace::new(None, None, None);
            let resolved = if expected_label.is_some() {
                Box::pin(resolve_inner(
                    &store,
                    &manager,
                    &track,
                    None,
                    cancel,
                    &trace,
                    &[],
                    deadline,
                    2,
                    false,
                ))
                .await
            } else {
                trace.exact_album_audio_counterpart_attempt = true;
                let pass = AliasResolutionPass::default();
                Box::pin(resolve_serial(
                    &store,
                    &manager,
                    &track,
                    None,
                    cancel,
                    settings.clone(),
                    &trace,
                    &[],
                    deadline,
                    1,
                    &pass,
                ))
                .await
            };
            let Some(label) = expected_label else {
                assert!(resolved.is_err());
                assert_eq!(
                    fixture
                        .validations
                        .load(std::sync::atomic::Ordering::SeqCst),
                    0
                );
                continue;
            };
            let resolved = resolved.unwrap();
            assert_eq!(resolved.duration, Some(fresh));
            assert_eq!(resolved.quality["musicVideoDurationSeconds"], label);
            assert_eq!(
                resolved.candidate.unwrap().id,
                format!("youtube:{expected_id}")
            );
            assert_eq!(
                trace.attempted_sources.lock().unwrap()[0].id,
                format!("youtube:{expected_id}")
            );
        }
    }

    #[test]
    fn exact_album_prefers_only_a_unique_matching_audio_counterpart_within_two_seconds() {
        let track = Track {
            provider_id: "kCaRsCZSlXQ".into(),
            title: "De Tu Casa a la Mía".into(),
            artist: "Uxía, Javier Ruibal".into(),
            duration_seconds: Some(235.0),
            ..Track::default()
        };
        let row = |id: &str, title: &str, artist: &str, duration| Track {
            title: title.into(),
            artist: artist.into(),
            duration_seconds: Some(duration),
            provenance: json!({"albumAudioVideoId": id}),
            ..Track::default()
        };
        let audio = row("rpCswezRrLs", &track.title, "Uxía & Javier Ruibal", 237.0);
        let too_long = row("xAJxfiF_0-w", &track.title, "Uxía, Javier Ruibal", 237.1);
        let namesake = row("H35xiJcS8RY", &track.title, "Other artist", 235.0);
        let live = row(
            "QK8mJJJvaes",
            "De Tu Casa a la Mía (Live)",
            "Uxía, Javier Ruibal",
            235.0,
        );
        assert_eq!(
            exact_album_audio_counterpart(&track, &[too_long, namesake, live, audio.clone()],)
                .unwrap()
                .provider_id,
            "rpCswezRrLs"
        );
        let ambiguous = row("aqz-KE-bpKQ", &track.title, "Uxía, Javier Ruibal", 235.0);
        assert!(exact_album_audio_counterpart(&track, &[audio, ambiguous]).is_none());
    }

    #[test]
    fn only_pinned_manual_track_selection_gets_a_bounded_preload_direct_opportunity() {
        let started = tokio::time::Instant::now();
        let soft_deadline = started + Duration::from_secs(4);
        let startup_deadline = started + Duration::from_secs(20);
        let preparation = SourceTrace::new(Some("preparation:fixture".into()), None, None);
        let manual_selection =
            preparation
                .clone()
                .with_preload_resolution(PreloadResolution::ManualSelection {
                    startup_deadline,
                    soft_deadline,
                });
        let deadline = PlaybackDeadline::at(startup_deadline);
        let opportunity =
            explicit_youtube_direct_opportunity(&manual_selection, deadline, true).unwrap();
        assert_eq!(
            opportunity.instant(),
            soft_deadline - Duration::from_millis(750)
        );
        assert!(!direct_youtube_foreground_context(&manual_selection));
        assert!(explicit_youtube_direct_opportunity(&manual_selection, deadline, false).is_none());

        for mode in [
            PreloadResolution::Scheduled {
                handoff: soft_deadline,
            },
            PreloadResolution::ManualNext { startup_deadline },
        ] {
            let trace = preparation.clone().with_preload_resolution(mode);
            assert!(explicit_youtube_direct_opportunity(&trace, deadline, true).is_none());
        }
        let short_deadline = PlaybackDeadline::at(started + Duration::from_millis(10_500));
        assert_eq!(
            explicit_youtube_direct_opportunity(&manual_selection, short_deadline, true)
                .unwrap()
                .instant(),
            short_deadline.instant() - Duration::from_secs(8)
        );
        let expired_selection =
            preparation.with_preload_resolution(PreloadResolution::ManualSelection {
                startup_deadline,
                soft_deadline: started,
            });
        assert!(explicit_youtube_direct_opportunity(&expired_selection, deadline, true).is_none());
    }

    #[test]
    fn denied_recovery_needs_verified_exact_evidence_and_preserves_scope() {
        let track = Track {
            id: "spotify:fixture".into(),
            provider: "spotify".into(),
            title: "Matthew".into(),
            artist: "John Denver".into(),
            duration_seconds: Some(222.426),
            ..Track::default()
        };
        let mut candidate = Candidate {
            id: "youtube:ps9X-DXUFGY".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=ps9X-DXUFGY".into(),
            title: "JOHN DENVER - MATTHEW.".into(),
            duration_seconds: Some(225.0),
            confidence: "review".into(),
            permission: "unknown".into(),
            ..Candidate::default()
        };
        let audio = acquisition::PreviewAudio {
            url: "https://r1---fixture.googlevideo.com/videoplayback?sig=fixture".into(),
            mime_type: "audio/mp4".into(),
            codec: Some("mp4a.40.2".into()),
            bitrate_kbps: None,
            duration_seconds: Some(225.0),
            source_metadata: Some(
                json!({"provider":"youtube","channelId":"UC-cnCe5zradDZlcI8YZboBg"}),
            ),
            resolved_title: Some(candidate.title.clone()),
            resolved_provider_id: Some("ps9X-DXUFGY".into()),
            chapters: None,
            selected_format_id: Some("140".into()),
            selected_format_has_video: false,
            expected_content_length: None,
            provider_session: None,
            headers: vec![],
        };
        let proof = Some(verify_resolved_identity(&track, &mut candidate, &audio, true).unwrap());
        let trace = SourceTrace::new(None, None, Some(1));
        let settings = Settings::default();
        let allowed = |audio: &acquisition::PreviewAudio,
                       proof,
                       error,
                       pinned,
                       attempts,
                       trace: &SourceTrace,
                       settings: &Settings| {
            fresh_denied_source_recovery_anchors(
                &track, &candidate, audio, proof, error, pinned, attempts, trace, settings,
            )
        };
        let anchors = allowed(
            &audio,
            proof,
            "HTTP 403: source access denied",
            false,
            2,
            &trace,
            &settings,
        )
        .unwrap();
        assert_eq!(anchors.video_id, "ps9X-DXUFGY");
        for status in [301, 302, 303, 307, 308] {
            assert_eq!(
                recoverable_source_transport_status(&format!("HTTP {status}: redirect")),
                Some(status)
            );
            let error = format!("HTTP {status}: redirect");
            assert_eq!(
                fresh_denied_source_recovery_anchors(
                    &track, &candidate, &audio, proof, &error, false, 2, &trace, &settings,
                )
                .as_ref()
                .map(|value| value.video_id.as_str()),
                Some("ps9X-DXUFGY")
            );
        }
        for status in [300, 304, 306, 401, 429, 500] {
            assert_eq!(
                recoverable_source_transport_status(&format!("HTTP {status}")),
                None
            );
        }
        let versioned_track = Track {
            version: Some("Extended Mix".into()),
            ..track.clone()
        };
        let versioned = fresh_denied_source_recovery_anchors(
            &versioned_track,
            &candidate,
            &audio,
            proof,
            "HTTP 302: Found",
            false,
            2,
            &trace,
            &settings,
        )
        .expect("fresh identity proof should permit same-operation versioned recovery");
        assert_eq!(versioned.video_id, "ps9X-DXUFGY");
        let persisted =
            persisted_v2_youtube_recording_anchors(proof.unwrap().kind, &candidate, &audio)
                .unwrap();
        assert!(
            direct_youtube_mapped_anchors(&versioned_track, &candidate, Some(&persisted), 2,)
                .is_none()
        );
        // A runtime-only catalog label carries no version identity, so the
        // cached direct path stays available (warm Traxsource chart rows).
        let runtime_labelled_track = Track {
            version: Some("(6:01)".into()),
            ..track.clone()
        };
        assert!(direct_youtube_mapped_anchors(
            &runtime_labelled_track,
            &candidate,
            Some(&persisted),
            2
        )
        .is_some());
        let named_with_runtime = Track {
            version: Some("Louie Vega Mix (10:16)".into()),
            ..track.clone()
        };
        assert!(direct_youtube_mapped_anchors(
            &named_with_runtime,
            &candidate,
            Some(&persisted),
            2
        )
        .is_none());
        for error in [
            "HTTP 300",
            "HTTP 304",
            "HTTP 401",
            "HTTP 429",
            "HTTP 500",
            "Cancelled",
            "Playback deadline exceeded",
            "The resolved audio source identity does not match this recording",
        ] {
            assert!(allowed(&audio, proof, error, false, 2, &trace, &settings).is_none());
        }
        assert!(allowed(&audio, None, "HTTP 302", false, 2, &trace, &settings).is_none());
        assert!(allowed(&audio, proof, "HTTP 403", true, 2, &trace, &settings).is_none());
        assert!(allowed(&audio, proof, "HTTP 403", false, 1, &trace, &settings).is_none());
        assert!(allowed(
            &audio,
            proof,
            "HTTP 403",
            false,
            2,
            &SourceTrace::new(Some("preparation:fixture".into()), None, None),
            &settings
        )
        .is_none());
        let custom = Settings {
            yt_dlp_path: "/custom/helper".into(),
            ..settings.clone()
        };
        assert!(allowed(&audio, proof, "HTTP 403", false, 2, &trace, &custom).is_none());
        for changed in [
            acquisition::PreviewAudio {
                resolved_title: Some("Different title".into()),
                ..audio.clone()
            },
            acquisition::PreviewAudio {
                resolved_provider_id: Some("aqz-KE-bpKQ".into()),
                ..audio.clone()
            },
            acquisition::PreviewAudio {
                duration_seconds: Some(226.0),
                ..audio.clone()
            },
            acquisition::PreviewAudio {
                source_metadata: None,
                ..audio.clone()
            },
        ] {
            assert!(allowed(&changed, proof, "HTTP 403", false, 2, &trace, &settings).is_none());
        }
    }

    #[test]
    fn captured_playlist_transport_recovery_requires_fresh_same_video_evidence() {
        const ID: &str = "PdMxpyUIA4M";
        let track = Track {
            id: format!("youtube:{ID}"),
            provider: "youtube".into(),
            provider_id: ID.into(),
            source_url: format!("https://music.youtube.com/watch?v={ID}"),
            title: "Gipsy Kings - Djobi Djoba".into(),
            provenance: json!({
                "browserImport":true,
                "captureProvider":"youtube",
                "sourceKind":"playlist",
                "rawCaptures":[{"providerId":ID,"sourceUrl":format!("https://www.youtube.com/watch?v={ID}")}]
            }),
            ..Track::default()
        };
        let candidate = Candidate {
            id: track.id.clone(),
            provider: "youtube".into(),
            url: track.source_url.clone(),
            duration_seconds: Some(207.0),
            title: track.title.clone(),
            ..Candidate::default()
        };
        let directory = tempfile::tempdir().unwrap();
        let store =
            Arc::new(Store::open(&directory.path().join("playlist-transport.sqlite")).unwrap());
        let connections = Arc::new(crate::connections::ConnectionManager::new(store.clone()));
        let manager = AcquisitionManager::new_for_playback_test(store, connections);
        let audio = acquisition::PreviewAudio {
            url: "https://r1---fixture.googlevideo.com/videoplayback?sig=fixture".into(),
            mime_type: "audio/mp4".into(),
            codec: Some("mp4a.40.2".into()),
            bitrate_kbps: None,
            duration_seconds: candidate.duration_seconds,
            source_metadata: Some(json!({
                "provider":"youtube","sourceMetadataOrigin":"ytDlpFullInfo",
                "resolvedProviderId":ID,"channelId":"UC-cnCe5zradDZlcI8YZboBg"
            })),
            resolved_title: Some(candidate.title.clone()),
            resolved_provider_id: Some(ID.into()),
            chapters: None,
            selected_format_id: Some("140".into()),
            selected_format_has_video: false,
            expected_content_length: None,
            provider_session: Some(manager.playback_provider_stamp("youtube").unwrap()),
            headers: vec![],
        };
        let proof = Some(VerifiedRecordingProof {
            kind: RecordingProofKind::ExplicitSource,
        });
        let trace = SourceTrace::new(Some("native-playlist-link".into()), None, None);
        assert!(trace.try_spend_extraction_for("youtube"));
        let settings = Settings::default();
        let allowed = |track: &Track,
                       candidate: &Candidate,
                       audio: &acquisition::PreviewAudio,
                       proof,
                       pinned,
                       deadline| {
            fresh_explicit_youtube_transport_anchors(
                track, candidate, audio, proof, true, pinned, 2, &trace, &settings, true, deadline,
            )
        };
        let deadline = PlaybackDeadline::after(Duration::from_secs(20));
        let (anchors, scope) = allowed(&track, &candidate, &audio, proof, true, deadline).unwrap();
        assert!(scope == ExplicitYoutubeTransportScope::Playlist);
        assert_eq!(anchors.video_id, ID);
        assert_eq!(anchors.kind, RecordingProofKind::ExplicitSource);
        assert_eq!(anchors.duration_seconds, 207.0);
        assert!(proof.unwrap().persisted(&candidate, &audio).is_none());

        let muxed = acquisition::PreviewAudio {
            selected_format_id: Some("18".into()),
            selected_format_has_video: true,
            ..audio.clone()
        };
        assert!(allowed(&track, &candidate, &muxed, proof, true, deadline).is_some());
        assert!(allowed(&track, &candidate, &audio, None, true, deadline).is_none());
        assert!(allowed(&track, &candidate, &audio, proof, false, deadline).is_none());
        assert!(allowed(
            &track,
            &candidate,
            &audio,
            proof,
            true,
            PlaybackDeadline::after(Duration::from_secs(8)),
        )
        .is_none());
        let mut wrong_capture = track.clone();
        wrong_capture.provenance["rawCaptures"][0]["sourceUrl"] =
            json!("https://www.youtube.com/watch?v=aqz-KE-bpKQ");
        assert!(allowed(&wrong_capture, &candidate, &audio, proof, true, deadline).is_none());
        let old_search_metadata = acquisition::PreviewAudio {
            source_metadata: Some(json!({
                "provider":"youtube","sourceMetadataOrigin":"ytDlpFlat",
                "resolvedProviderId":ID,"channelId":"UC-cnCe5zradDZlcI8YZboBg"
            })),
            ..audio.clone()
        };
        assert!(allowed(
            &track,
            &candidate,
            &old_search_metadata,
            proof,
            true,
            deadline
        )
        .is_none());
        let wrong_fresh_title = acquisition::PreviewAudio {
            resolved_title: Some("Unrelated upload".into()),
            ..audio.clone()
        };
        assert!(allowed(
            &track,
            &candidate,
            &wrong_fresh_title,
            proof,
            true,
            deadline
        )
        .is_none());
        let no_session = acquisition::PreviewAudio {
            provider_session: None,
            ..audio.clone()
        };
        assert!(allowed(&track, &candidate, &no_session, proof, true, deadline).is_none());
        manager.invalidate_playback_provider_session("youtube");
        assert!(allowed(&track, &candidate, &audio, proof, true, deadline).is_none());
    }

    #[test]
    fn original_playlist_transport_recovery_is_bound_to_the_pinned_m3u_link() {
        const ID: &str = "IkS6rgmwwLc";
        let entry = format!("https://www.youtube.com/watch?v={ID}");
        let mut track = crate::playlist_files::unverified_url_track(&entry).unwrap();
        assert!(crate::playlist_files::attach_playlist_audio_candidate(
            &mut track, &entry
        ));
        track.provenance["importFormat"] = json!("m3u");
        track.provenance["identity"] = json!("unverified playlist audio source");
        let settings = Settings {
            override_playlist_track_urls: true,
            ..Settings::default()
        };
        let mut candidate = legacy_playlist_link_candidate(&track, &settings).unwrap();
        candidate.duration_seconds = Some(185.0);
        candidate.title = "Gillian Welch - Orphan Girl (Live at Newport)".into();
        let directory = tempfile::tempdir().unwrap();
        let store =
            Arc::new(Store::open(&directory.path().join("original-playlist.sqlite")).unwrap());
        let connections = Arc::new(crate::connections::ConnectionManager::new(store.clone()));
        let manager = AcquisitionManager::new_for_playback_test(store, connections);
        let audio = acquisition::PreviewAudio {
            url: "https://r1---fixture.googlevideo.com/videoplayback?sig=fixture".into(),
            mime_type: "audio/mp4".into(),
            codec: Some("mp4a.40.2".into()),
            bitrate_kbps: None,
            duration_seconds: candidate.duration_seconds,
            source_metadata: Some(json!({
                "provider":"youtube","sourceMetadataOrigin":"ytDlpFullInfo",
                "resolvedProviderId":ID,"channelId":"UC-cnCe5zradDZlcI8YZboBg"
            })),
            resolved_title: Some(candidate.title.clone()),
            resolved_provider_id: Some(ID.into()),
            chapters: None,
            selected_format_id: Some("140".into()),
            selected_format_has_video: false,
            expected_content_length: None,
            provider_session: Some(manager.playback_provider_stamp("youtube").unwrap()),
            headers: vec![],
        };
        let proof = Some(VerifiedRecordingProof {
            kind: RecordingProofKind::ExplicitSource,
        });
        let trace = SourceTrace::new(Some("native-original-playlist-link".into()), None, None);
        assert!(trace.try_spend_extraction_for("youtube"));
        let allowed = |track: &Track, candidate: &Candidate, trace: &SourceTrace, selected| {
            fresh_explicit_youtube_transport_anchors(
                track,
                candidate,
                &audio,
                proof,
                selected,
                true,
                2,
                trace,
                &settings,
                true,
                PlaybackDeadline::after(Duration::from_secs(11)),
            )
        };
        assert!(allowed(&track, &candidate, &trace, true).is_none());
        let mut linked_trace = trace.clone();
        linked_trace.original_playlist_youtube_link = Some(OriginalPlaylistYoutubeLink {
            track_id: track.id.clone(),
            candidate_id: candidate.id.clone(),
            source_url: candidate.url.clone(),
        });
        let (anchors, scope) = allowed(&track, &candidate, &linked_trace, true).unwrap();
        assert!(scope == ExplicitYoutubeTransportScope::Playlist);
        assert_eq!(anchors.video_id, ID);
        assert!(proof.unwrap().persisted(&candidate, &audio).is_none());
        assert!(allowed(&track, &candidate, &linked_trace, false).is_none());

        let mut other = candidate.clone();
        other.url = "https://www.youtube.com/watch?v=aqz-KE-bpKQ".into();
        assert!(allowed(&track, &other, &linked_trace, true).is_none());

        let another_track = Track {
            id: "import:another".into(),
            ..track.clone()
        };
        assert!(allowed(&another_track, &candidate, &linked_trace, true).is_none());
        assert!(linked_trace.try_spend_recovery());
        assert!(!trace.try_spend_recovery());
        assert_eq!(trace.extraction_attempts_used(), 1);
    }

    #[test]
    fn mapped_direct_gate_requires_v2_catalog_anchors_and_flat_original_track() {
        let track = Track {
            id: "spotify:track".into(),
            provider: "spotify".into(),
            title: "Matthew".into(),
            artist: "John Denver".into(),
            // The saved track's fractional duration is 5.574s shorter than
            // the accepted integer duration returned by YouTube.
            duration_seconds: Some(222.426),
            ..Track::default()
        };
        let candidate = Candidate {
            id: "youtube:uZGRATckoBM".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=uZGRATckoBM".into(),
            title: "Matthew".into(),
            ..Candidate::default()
        };
        let v2 = json!({"version":2,"kind":"youtube_music_catalog",
            "videoId":"uZGRATckoBM","channelId":"UC-cnCe5zradDZlcI8YZboBg",
            "title":"Matthew","durationSeconds":228.0});
        let anchors = direct_youtube_mapped_anchors(&track, &candidate, Some(&v2), 2).unwrap();
        assert_eq!(anchors.video_id, "uZGRATckoBM");
        assert!(direct_youtube_mapped_anchors(&track, &candidate, Some(&v2), 1).is_none());
        assert!(direct_youtube_mapped_anchors(
            &track,
            &candidate,
            Some(&json!({"version":1,"kind":"youtube_music_catalog"})),
            2
        )
        .is_none());
        let wrong_source_id = json!({"version":2,"kind":"youtube_music_catalog",
            "videoId":"aqz-KE-bpKQ","channelId":"UC-cnCe5zradDZlcI8YZboBg",
            "title":"Matthew","durationSeconds":228.0});
        assert!(
            direct_youtube_mapped_anchors(&track, &candidate, Some(&wrong_source_id), 2).is_none()
        );
        for changed in [
            Track {
                playback_range: Some(crate::models::PlaybackRange {
                    parent_track_id: "parent".into(),
                    chapter_id: "chapter".into(),
                    source_url: candidate.url.clone(),
                    start_time: 0.0,
                    end_time: 30.0,
                    parent_title: "Matthew".into(),
                    parent_duration_seconds: Some(228.0),
                }),
                ..track.clone()
            },
            Track {
                version: Some("Live".into()),
                ..track.clone()
            },
            Track {
                version: Some("Original Mix".into()),
                ..track.clone()
            },
            Track {
                local_path: Some("local.wav".into()),
                ..track.clone()
            },
            Track {
                asset_id: Some("asset".into()),
                ..track.clone()
            },
            Track {
                provenance: json!({"chapters":[{"startTime":0}]}),
                ..track.clone()
            },
        ] {
            assert!(direct_youtube_mapped_anchors(&changed, &candidate, Some(&v2), 2).is_none());
        }
    }

    #[tokio::test]
    async fn mapped_direct_path_compares_all_anchors_before_uncached_access() {
        let (_track, candidate, _) = matthew_catalog_verification_fixture();
        let anchors = VerifiedYoutubeRecordingAnchors {
            kind: RecordingProofKind::YoutubeMusicCatalog,
            video_id: "uZGRATckoBM".into(),
            channel_id: "UC-cnCe5zradDZlcI8YZboBg".into(),
            title: "Matthew".into(),
            duration_seconds: 228.0,
        };
        let directory = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(
            Store::open(&directory.path().join("mapped-direct.sqlite")).unwrap(),
        );
        let connections =
            std::sync::Arc::new(crate::connections::ConnectionManager::new(store.clone()));
        let acquisition = AcquisitionManager::new_for_playback_test(store, connections);

        for mismatch in ["channel", "id", "title", "duration"] {
            let mut audio = acquisition::PreviewAudio {
                url: "https://r1---fixture.googlevideo.com/videoplayback?sig=private".into(),
                mime_type: "audio/webm".into(),
                codec: Some("opus".into()),
                bitrate_kbps: None,
                duration_seconds: Some(228.0),
                source_metadata: None,
                resolved_title: Some("Matthew".into()),
                resolved_provider_id: Some("uZGRATckoBM".into()),
                chapters: None,
                selected_format_id: Some("251".into()),
                selected_format_has_video: false,
                expected_content_length: Some(1_000_000),
                provider_session: None,
                headers: Vec::new(),
            };
            let mut channel_id = anchors.channel_id.clone();
            match mismatch {
                "channel" => channel_id = "UC1234567890123456789012".into(),
                "id" => audio.resolved_provider_id = Some("aqz-KE-bpKQ".into()),
                "title" => audio.resolved_title = Some("Matthew (Live)".into()),
                "duration" => audio.duration_seconds = Some(240.0),
                _ => unreachable!(),
            }
            let (_stop, cancel) = watch::channel(false);
            let calls = std::sync::atomic::AtomicUsize::new(0);
            let result = try_direct_youtube_mapped_with(
                &acquisition,
                &candidate,
                &anchors,
                cancel,
                &SourceTrace::new(None, None, None),
                PlaybackDeadline::after(Duration::from_secs(20)),
                move |id, budget, _| async move {
                    assert_eq!(id, "uZGRATckoBM");
                    assert!((1..=20_000).contains(&budget));
                    Ok(crate::youtube_direct_experiment::DirectResolved {
                        audio,
                        valid_until_unix_ms: chrono::Utc::now().timestamp_millis() as f64
                            + 60_000.0,
                        source_channel_id: Some(channel_id),
                    })
                },
                |audio, _, _, _| {
                    calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    async { Ok(audio) }
                },
            )
            .await
            .unwrap();
            assert!(result.is_none(), "{mismatch}");
            assert_eq!(
                calls.load(std::sync::atomic::Ordering::SeqCst),
                0,
                "{mismatch}"
            );
        }

        let audio = acquisition::PreviewAudio {
            url: "https://r1---fixture.googlevideo.com/videoplayback?sig=private".into(),
            mime_type: "audio/webm".into(),
            codec: Some("opus".into()),
            bitrate_kbps: None,
            duration_seconds: Some(228.0),
            source_metadata: Some(json!({"forbidden":"metadata"})),
            resolved_title: Some("Matthew".into()),
            resolved_provider_id: Some("uZGRATckoBM".into()),
            chapters: Some(vec![]),
            selected_format_id: Some("251".into()),
            selected_format_has_video: false,
            expected_content_length: Some(1_000_000),
            provider_session: None,
            headers: Vec::new(),
        };
        let (_stop, cancel) = watch::channel(false);
        let success_channel_id = anchors.channel_id.clone();
        let success = try_direct_youtube_mapped_with(
            &acquisition,
            &candidate,
            &anchors,
            cancel,
            &SourceTrace::new(None, None, None),
            PlaybackDeadline::after(Duration::from_secs(20)),
            move |_, _, _| async move {
                Ok(crate::youtube_direct_experiment::DirectResolved {
                    audio,
                    valid_until_unix_ms: chrono::Utc::now().timestamp_millis() as f64 + 60_000.0,
                    source_channel_id: Some(success_channel_id),
                })
            },
            |audio, _, _, _| async { Ok(audio) },
        )
        .await
        .unwrap()
        .unwrap();
        assert!(success.source_metadata.is_none());
        assert!(success.chapters.is_none());
        assert!(success.provider_session_current());
    }

    #[tokio::test]
    async fn mapped_direct_path_preserves_access_reset_cancel_and_deadline_failures() {
        let (_track, candidate, source_audio) = matthew_catalog_verification_fixture();
        let anchors = VerifiedYoutubeRecordingAnchors {
            kind: RecordingProofKind::YoutubeMusicCatalog,
            video_id: "uZGRATckoBM".into(),
            channel_id: "UC-cnCe5zradDZlcI8YZboBg".into(),
            title: "Matthew".into(),
            duration_seconds: 228.0,
        };
        let directory = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(
            Store::open(&directory.path().join("mapped-direct-failures.sqlite")).unwrap(),
        );
        let connections =
            std::sync::Arc::new(crate::connections::ConnectionManager::new(store.clone()));
        let acquisition = AcquisitionManager::new_for_playback_test(store, connections);

        let (_stop, cancel) = watch::channel(false);
        let access_calls = std::sync::atomic::AtomicUsize::new(0);
        let access_audio = source_audio.clone();
        let access_failure = try_direct_youtube_mapped_with(
            &acquisition,
            &candidate,
            &anchors,
            cancel,
            &SourceTrace::new(None, None, None),
            PlaybackDeadline::after(Duration::from_secs(20)),
            move |_, _, _| async move {
                Ok(crate::youtube_direct_experiment::DirectResolved {
                    audio: access_audio,
                    valid_until_unix_ms: chrono::Utc::now().timestamp_millis() as f64 + 60_000.0,
                    source_channel_id: Some("UC-cnCe5zradDZlcI8YZboBg".into()),
                })
            },
            |_, _, _, _| {
                access_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                async { Err("HTTP 403: source access denied".into()) }
            },
        )
        .await
        .unwrap();
        assert!(access_failure.is_none());
        assert_eq!(access_calls.load(std::sync::atomic::Ordering::SeqCst), 1);

        let reset_manager = acquisition.clone();
        let (_stop, cancel) = watch::channel(false);
        let validation_calls = std::sync::atomic::AtomicUsize::new(0);
        let reset_audio = source_audio.clone();
        let worker_reset = try_direct_youtube_mapped_with(
            &acquisition,
            &candidate,
            &anchors,
            cancel,
            &SourceTrace::new(None, None, None),
            PlaybackDeadline::after(Duration::from_secs(20)),
            move |_, _, _| async move {
                reset_manager.invalidate_playback_provider_session("youtube");
                Ok(crate::youtube_direct_experiment::DirectResolved {
                    audio: reset_audio,
                    valid_until_unix_ms: chrono::Utc::now().timestamp_millis() as f64 + 60_000.0,
                    source_channel_id: Some("UC-cnCe5zradDZlcI8YZboBg".into()),
                })
            },
            |audio, _, _, _| {
                validation_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                async { Ok(audio) }
            },
        )
        .await;
        assert_eq!(
            worker_reset.unwrap_err(),
            "Audio source provider session changed during resolution"
        );
        assert_eq!(
            validation_calls.load(std::sync::atomic::Ordering::SeqCst),
            0
        );

        let reset_manager = acquisition.clone();
        let (_stop, cancel) = watch::channel(false);
        let validator_reset = try_direct_youtube_mapped_with(
            &acquisition,
            &candidate,
            &anchors,
            cancel,
            &SourceTrace::new(None, None, None),
            PlaybackDeadline::after(Duration::from_secs(20)),
            move |_, _, _| async move {
                Ok(crate::youtube_direct_experiment::DirectResolved {
                    audio: source_audio.clone(),
                    valid_until_unix_ms: chrono::Utc::now().timestamp_millis() as f64 + 60_000.0,
                    source_channel_id: Some("UC-cnCe5zradDZlcI8YZboBg".into()),
                })
            },
            move |audio, _, _, _| async move {
                reset_manager.invalidate_playback_provider_session("youtube");
                Ok(audio)
            },
        )
        .await;
        assert_eq!(
            validator_reset.unwrap_err(),
            "Audio source provider session changed during resolution"
        );

        let (_stop, cancel) = watch::channel(true);
        let cancelled = try_direct_youtube_mapped_with(
            &acquisition,
            &candidate,
            &anchors,
            cancel,
            &SourceTrace::new(None, None, None),
            PlaybackDeadline::after(Duration::from_secs(20)),
            |_, _, _| async { panic!("cancelled resolution must not invoke resolver") },
            |audio, _, _, _| async { Ok(audio) },
        )
        .await;
        assert_eq!(cancelled.unwrap_err(), "Cancelled");

        let (stop, cancel) = watch::channel(false);
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let trace = SourceTrace::new(None, None, None);
        let work = try_direct_youtube_mapped_with(
            &acquisition,
            &candidate,
            &anchors,
            cancel,
            &trace,
            PlaybackDeadline::after(Duration::from_secs(20)),
            move |_, _, _| async move {
                let _ = entered_tx.send(());
                std::future::pending::<
                    std::result::Result<
                        crate::youtube_direct_experiment::DirectResolved,
                        crate::youtube_direct_experiment::DirectFailure,
                    >,
                >()
                .await
            },
            |audio, _, _, _| async { Ok(audio) },
        );
        let (cancelled, ()) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(work, async {
                entered_rx.await.unwrap();
                stop.send_replace(true);
            })
        })
        .await
        .expect("cancellation did not interrupt mapped direct resolution");
        assert_eq!(cancelled.unwrap_err(), "Cancelled");
        assert_eq!(trace.extraction_attempts_used(), 1);

        let (_stop, cancel) = watch::channel(false);
        let deadline = PlaybackDeadline::after(Duration::from_millis(8_500));
        let timed_out = try_direct_youtube_mapped_with(
            &acquisition,
            &candidate,
            &anchors,
            cancel,
            &SourceTrace::new(None, None, None),
            deadline,
            |_, _, _| async {
                std::future::pending::<
                    std::result::Result<
                        crate::youtube_direct_experiment::DirectResolved,
                        crate::youtube_direct_experiment::DirectFailure,
                    >,
                >()
                .await
            },
            |audio, _, _, _| async { Ok(audio) },
        )
        .await
        .unwrap();
        assert!(timed_out.is_none());
        assert!(deadline.remaining() > Duration::from_secs(7));
    }

    #[test]
    fn direct_source_origin_keeps_unknown_chapters_on_demand() {
        assert!(ResolvedSourceOrigin::Existing.permits_automatic_chapter_inspection());
        assert!(!ResolvedSourceOrigin::DirectYoutube.permits_automatic_chapter_inspection());
        let candidate = Candidate::default();
        assert!(candidate.chapters.is_none());
    }

    use super::*;

    #[test]
    fn post_extraction_retry_failure_records_the_whole_attempt_without_granting_rescue() {
        use crate::playback_failure::{
            FailureCategory, FailureStage, PlaybackProvider, ProviderAttemptPhase,
        };
        for (reason, category, status) in [
            (
                "The resolved audio source did not retain the pinned provider recording",
                FailureCategory::Unknown,
                None,
            ),
            (
                "The resolved audio source identity does not match this recording",
                FailureCategory::RecordingIdentityMismatch,
                None,
            ),
            (
                "Audio source denied stream access (HTTP 403)",
                FailureCategory::SourceAccess,
                Some(403),
            ),
        ] {
            let trace = SourceTrace::new(None, None, None);
            assert!(trace.try_spend_extraction_for("youtube"));
            assert!(trace.try_spend_extraction_for("youtube"));
            let mut failures = SerialResolutionFailures::default();
            failures.record_retry_validation_failure(
                &trace,
                "youtube",
                reason.into(),
                Duration::from_millis(6_333),
            );
            let attempts = trace.provider_attempts.lock().unwrap();
            assert_eq!(attempts.len(), 1);
            let attempt = &attempts[0];
            assert_eq!(attempt.provider, PlaybackProvider::Youtube);
            assert_eq!(attempt.phase, ProviderAttemptPhase::Extraction);
            assert_eq!(attempt.stage, FailureStage::Extraction);
            assert_eq!(attempt.category, category);
            assert_eq!(attempt.http_status, status);
            assert_eq!(attempt.phase_elapsed_ms, Some(6_333));
            assert_eq!(failures.finish(false), reason);
            assert!(!trace.can_spend_extraction_for("soundcloud"));
        }
    }

    #[test]
    fn provider_attempt_collector_is_bounded_and_contains_no_raw_error() {
        let events = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let sink = events.clone();
        let trace = SourceTrace::new(None, None, None).with_test_sink(Arc::new(move |event| {
            sink.lock().unwrap().push(event);
        }));
        for _ in 0..36 {
            trace.note_source_failure(
                "youtube",
                "HTTP 503 https://secret.invalid/video?token=secret",
                false,
            );
        }
        let attempts = trace.provider_attempts.lock().unwrap();
        assert_eq!(attempts.len(), 32);
        assert!(attempts
            .iter()
            .all(|attempt| attempt.category == crate::playback_failure::FailureCategory::Network));
        assert!(attempts
            .iter()
            .all(|attempt| attempt.provider == crate::playback_failure::PlaybackProvider::Youtube));
        drop(attempts);
        let separate_operation = SourceTrace::new(None, None, None);
        assert!(separate_operation
            .provider_attempts
            .lock()
            .unwrap()
            .is_empty());
        let encoded = serde_json::to_string(&*events.lock().unwrap()).unwrap();
        assert!(!encoded.contains("secret.invalid") && !encoded.contains("token=secret"));
        assert!(encoded.contains("provider_attempt"));
        assert!(encoded.contains("\"providerClass\":\"youtube\""));
        assert!(encoded.contains("\"attemptPhase\":\"transport\""));
    }

    #[test]
    fn registered_local_duration_falls_back_to_measured_asset_when_catalog_is_unknown() {
        let catalog_track = Track {
            duration_seconds: Some(180.0),
            ..Track::default()
        };
        let asset_track = Track {
            duration_seconds: Some(180.0),
            provenance: json!({"automaticExcerpt":{"approximate":true}}),
            ..catalog_track.clone()
        };
        assert_eq!(
            resolved_registered_local_duration(&catalog_track, &asset_track, Some(179.4)),
            Some(179.4)
        );
        assert_eq!(catalog_track.duration_seconds, Some(180.0));

        let ordinary_asset_track = Track::default();
        assert_eq!(
            resolved_registered_local_duration(&catalog_track, &ordinary_asset_track, Some(179.4)),
            Some(180.0),
            "ordinary local assets keep existing catalog-duration behavior"
        );

        let unknown_duration_track = Track {
            duration_seconds: None,
            ..Track::default()
        };
        assert_eq!(
            resolved_registered_local_duration(
                &unknown_duration_track,
                &ordinary_asset_track,
                Some(177.0605),
            ),
            Some(177.0605),
            "a measured registered-asset duration fills a missing catalog duration"
        );
        assert_eq!(
            resolved_registered_local_duration(
                &unknown_duration_track,
                &ordinary_asset_track,
                Some(f64::NAN),
            ),
            None,
            "invalid asset duration must not invent a seek range"
        );
        let excerpt = Track {
            playback_range: Some(crate::models::PlaybackRange {
                parent_track_id: "local-duration-parent".into(),
                chapter_id: "local-duration-excerpt".into(),
                source_url: "local:duration-parent".into(),
                start_time: 12.0,
                end_time: 42.0,
                parent_title: "Local duration parent".into(),
                parent_duration_seconds: Some(177.0605),
            }),
            ..unknown_duration_track.clone()
        };
        assert_eq!(
            resolved_registered_local_duration(&excerpt, &ordinary_asset_track, Some(177.0605)),
            Some(30.0),
            "explicit source ranges remain authoritative"
        );
    }

    #[test]
    fn serial_resolution_distinguishes_no_rows_from_rejected_identity_and_keeps_failures() {
        assert_eq!(
            SerialResolutionFailures::default().finish(false),
            SOURCE_NO_RESULTS
        );
        let found = || SerialResolutionFailures {
            had_results: true,
            ..Default::default()
        };
        assert_eq!(found().finish(false), SOURCE_IDENTITY_REJECTED);
        assert_eq!(found().finish(true), SOURCE_MISSING_DURATION);
        let mut slow_other_provider = found();
        slow_other_provider
            .record("Playback candidate search timed out; soundcloud: search timed out".into());
        assert_eq!(slow_other_provider.finish(false), SOURCE_IDENTITY_REJECTED);
        let mut source = found();
        source.record("HTTP 403: source access denied".into());
        assert_eq!(source.finish(false), "HTTP 403: source access denied");
        let mut identity = found();
        identity.record("The resolved audio source identity does not match this recording".into());
        assert_eq!(
            identity.finish(false),
            "The resolved audio source identity does not match this recording"
        );
        let mut failed_search = SerialResolutionFailures::default();
        failed_search.record("Network connection unavailable".into());
        assert_eq!(
            failed_search.finish(false),
            "Network connection unavailable"
        );
        // Legacy interpolated recording names are categorized before words
        // inside arbitrary metadata can imply a cancel/deadline/network error.
        assert_eq!(
            ResolutionFailure::new(
                "No playable audio match was found for Network — Cancel Deadline".into()
            )
            .kind,
            ResolutionFailureKind::NoResults
        );
    }

    #[tokio::test]
    async fn implicit_link_deadline_signal_is_terminal_only_at_global_deadline() {
        let overall = PlaybackDeadline::after(Duration::from_secs(5));
        assert!(!implicit_link_error_is_terminal(
            PLAYBACK_DEADLINE_MESSAGE,
            overall
        ));
        assert!(implicit_link_error_is_terminal(
            PLAYBACK_DEADLINE_MESSAGE,
            PlaybackDeadline::at(tokio::time::Instant::now()),
        ));
        // A failed linked source never hides the other providers: only
        // cancellation, the exhausted shared deadline, or storage stop them.
        for error in [
            "Network connection unavailable",
            "Monochrome audio transport timeout failed",
            "Monochrome audio transport connect failed",
            "Audio extraction helper could not start",
        ] {
            assert!(!implicit_link_error_is_terminal(error, overall), "{error}");
        }
        assert!(implicit_link_error_is_terminal(
            "Audio source storage operation failed",
            overall,
        ));
        assert!(implicit_link_error_is_terminal("Cancelled", overall));
        for error in [
            "Monochrome audio returned HTTP 429 Too Many Requests",
            "ERROR: [youtube] HTTP Error 429",
            "SoundCloud transport request failed: HTTP status 429",
            "Audio source rate limit reached",
        ] {
            let fallback = prefer_primary_after_delay(
                async { Err::<(), _>(error.to_owned()) },
                || async { Ok(()) },
                None,
                |error| implicit_link_error_is_terminal(error, overall),
            )
            .await;
            assert_eq!(fallback, Ok(()), "{error}");
        }

        let fallback = prefer_primary_after_delay(
            async { Err::<(), _>(PLAYBACK_DEADLINE_MESSAGE.to_owned()) },
            || async { Ok(()) },
            Some(Duration::from_secs(1)),
            |error| implicit_link_error_is_terminal(error, overall),
        )
        .await;
        assert_eq!(fallback, Ok(()));

        let network = prefer_primary_after_delay(
            async { Err::<(), _>("Monochrome audio transport timeout failed".to_owned()) },
            || async { Ok(()) },
            Some(Duration::from_secs(1)),
            |error| implicit_link_error_is_terminal(error, overall),
        )
        .await;
        assert_eq!(network, Ok(()));
        let cancelled = prefer_primary_after_delay(
            async { Err::<(), _>("Cancelled".to_owned()) },
            || async { Ok(()) },
            Some(Duration::from_secs(1)),
            |error| implicit_link_error_is_terminal(error, overall),
        )
        .await;
        assert_eq!(cancelled, Err("Cancelled".to_owned()));
    }

    #[tokio::test]
    async fn linked_source_race_keeps_primary_alive_past_half_and_primary_wins() {
        let (fallback_started_tx, fallback_started_rx) = tokio::sync::oneshot::channel();
        let primary = async move {
            fallback_started_rx
                .await
                .expect("fallback starts at half time");
            Ok::<_, String>("linked")
        };
        let result = prefer_primary_after_delay(
            primary,
            move || {
                let _ = fallback_started_tx.send(());
                std::future::pending::<Result<&str, String>>()
            },
            Some(Duration::from_millis(20)),
            |_| false,
        )
        .await;
        assert_eq!(result, Ok("linked"));
    }

    #[tokio::test]
    async fn linked_source_race_returns_fallback_while_primary_is_pending() {
        let result = prefer_primary_after_delay(
            std::future::pending::<Result<&str, String>>(),
            || async { Ok("fallback") },
            Some(Duration::from_millis(10)),
            |_| false,
        )
        .await;
        assert_eq!(result, Ok("fallback"));
    }

    #[tokio::test]
    async fn linked_source_race_prefers_primary_when_both_are_ready() {
        let (primary_ready_tx, primary_ready_rx) = tokio::sync::oneshot::channel();
        let primary = async move {
            primary_ready_rx
                .await
                .expect("fallback makes primary ready");
            Ok::<_, String>("linked")
        };
        let result = prefer_primary_after_delay(
            primary,
            move || {
                let _ = primary_ready_tx.send(());
                async { Ok("fallback") }
            },
            Some(Duration::from_millis(10)),
            |_| false,
        )
        .await;
        assert_eq!(result, Ok("linked"));
    }

    #[tokio::test]
    async fn linked_source_race_preserves_implicit_failure_priority_and_stops_global_errors() {
        let saved_source_error = "Audio source is unavailable; choose another source";
        let result = prefer_primary_after_delay(
            async { Err::<(), _>(saved_source_error.to_owned()) },
            || async { Err(SOURCE_MISSING_DURATION.to_owned()) },
            Some(Duration::from_secs(1)),
            |_| false,
        )
        .await;
        assert_eq!(result, Err(saved_source_error.to_owned()));

        let fallback_started = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let fallback_started_in_factory = fallback_started.clone();
        let result = prefer_primary_after_delay(
            async { Err::<(), _>("Cancelled".to_owned()) },
            move || {
                fallback_started_in_factory.store(true, std::sync::atomic::Ordering::SeqCst);
                async { Ok(()) }
            },
            Some(Duration::ZERO),
            |error| error == "Cancelled",
        )
        .await;
        assert_eq!(result, Err("Cancelled".to_owned()));
        assert!(!fallback_started.load(std::sync::atomic::Ordering::SeqCst));

        let result = prefer_primary_after_delay(
            async { Err::<(), _>(PLAYBACK_DEADLINE_MESSAGE.to_owned()) },
            || async { Ok(()) },
            Some(Duration::ZERO),
            |error| error == PLAYBACK_DEADLINE_MESSAGE,
        )
        .await;
        assert_eq!(result, Err(PLAYBACK_DEADLINE_MESSAGE.to_owned()));
    }

    #[tokio::test]
    async fn linked_source_race_merges_errors_when_both_attempts_fail() {
        let (fallback_started_tx, fallback_started_rx) = tokio::sync::oneshot::channel();
        let primary = async move {
            fallback_started_rx.await.expect("fallback starts");
            Err::<(), _>("linked source failed".to_owned())
        };
        let result = prefer_primary_after_delay(
            primary,
            move || {
                let _ = fallback_started_tx.send(());
                async { Err("preferred and fallback sources failed".to_owned()) }
            },
            Some(Duration::from_millis(10)),
            |_| false,
        )
        .await;
        assert_eq!(
            result,
            Err(merge_resolution_errors(
                "linked source failed".to_owned(),
                "preferred and fallback sources failed".to_owned(),
            ))
        );
    }

    #[tokio::test]
    async fn linked_source_race_user_cancel_stops_only_its_losing_waiter() {
        struct DropNotice(std::sync::Arc<std::sync::atomic::AtomicBool>);
        impl Drop for DropNotice {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }

        let (user_cancel_tx, user_cancel) = watch::channel(false);
        let (branch_stop, branch_cancel) = watch::channel(false);
        let branch_cancel_observer = branch_cancel.clone();
        let dropped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let dropped_in_fallback = dropped.clone();
        let (fallback_started_tx, fallback_started_rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let _ = fallback_started_rx.await;
            let _ = user_cancel_tx.send(true);
        });

        let race = prefer_primary_after_delay(
            std::future::pending::<Result<(), String>>(),
            move || {
                let _ = fallback_started_tx.send(());
                async move {
                    let _drop_notice = DropNotice(dropped_in_fallback);
                    std::future::pending::<Result<(), String>>().await
                }
            },
            Some(Duration::from_millis(10)),
            |_| false,
        );
        let result = tokio::select! {
            biased;
            _ = wait_for_cancellation(user_cancel) => Err("Cancelled".into()),
            result = race => result,
        };
        branch_stop.send_replace(true);
        assert_eq!(result, Err("Cancelled".to_owned()));
        assert!(*branch_cancel_observer.borrow());
        assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn linked_source_race_obeys_global_timeout() {
        let result = tokio::time::timeout(
            Duration::from_millis(25),
            prefer_primary_after_delay(
                std::future::pending::<Result<(), String>>(),
                || std::future::pending::<Result<(), String>>(),
                Some(Duration::from_millis(5)),
                |_| false,
            ),
        )
        .await;
        assert!(result.is_err(), "global timeout drops both racing attempts");
    }

    #[test]
    fn linked_source_fallback_excludes_exact_linked_candidate_without_mutating_input() {
        let linked = Candidate {
            provider: "youtube".into(),
            id: "youtube:2HjO-7_Ap-0".into(),
            ..Candidate::default()
        };
        let prior = FailedPlaybackCandidate {
            provider: "soundcloud".into(),
            id: "soundcloud:123".into(),
        };
        let excluded = failed_with_excluded_candidate(std::slice::from_ref(&prior), &linked);
        assert_eq!(excluded.len(), 2);
        assert_eq!(excluded[0].provider, prior.provider);
        assert_eq!(excluded[0].id, prior.id);
        assert_eq!(excluded[1].provider, "youtube");
        assert_eq!(excluded[1].id, "youtube:2HjO-7_Ap-0");
        assert_eq!(failed_with_excluded_candidate(&[], &linked).len(), 1);
    }

    #[test]
    fn joined_provider_search_timeouts_keep_completed_identity_rejection() {
        let joined = "Playback candidate search timed out; soundcloud: search timed out";
        assert_eq!(
            ResolutionFailure::new(joined.into()).kind,
            ResolutionFailureKind::ProviderSearchDeadline
        );
        assert_eq!(
            ResolutionFailure::new("soundcloud: search timed out".into()).kind,
            ResolutionFailureKind::ProviderSearchDeadline
        );
        for (first, second) in [
            (SOURCE_IDENTITY_REJECTED, joined),
            (joined, SOURCE_IDENTITY_REJECTED),
        ] {
            assert_eq!(
                merge_resolution_errors(first.into(), second.into()),
                SOURCE_IDENTITY_REJECTED
            );
        }
        // Real extraction/operation timeouts keep their priority.
        assert_eq!(
            ResolutionFailure::new("Audio source extraction timed out".into()).kind,
            ResolutionFailureKind::Deadline
        );
        assert_eq!(
            ResolutionFailure::new("Video: search timed out".into()).kind,
            ResolutionFailureKind::Deadline
        );
    }

    #[test]
    fn provider_search_timeout_keeps_completed_identity_rejection() {
        let identity = "The resolved audio source identity does not match this recording";
        let search_timeout = "Playback candidate search timed out";
        for (first, second) in [(identity, search_timeout), (search_timeout, identity)] {
            let mut failures = SerialResolutionFailures {
                had_results: true,
                ..Default::default()
            };
            failures.record(first.into());
            failures.record(second.into());
            assert_eq!(failures.finish(true), identity);
        }
        let mut only_timeout = SerialResolutionFailures::default();
        only_timeout.record(search_timeout.into());
        assert_eq!(only_timeout.finish(true), search_timeout);
        assert_eq!(
            merge_resolution_errors(search_timeout.into(), SOURCE_NO_RESULTS.into()),
            search_timeout,
            "an incomplete search must not become an empty-results claim"
        );
        for terminal in [
            PLAYBACK_DEADLINE_MESSAGE,
            "Cancelled",
            "Audio source storage operation failed",
            "Audio extraction timed out",
        ] {
            assert_eq!(
                merge_resolution_errors(search_timeout.into(), terminal.into()),
                terminal
            );
            assert_eq!(
                merge_resolution_errors(terminal.into(), search_timeout.into()),
                terminal
            );
        }
        assert_eq!(
            ResolutionFailure::new("Unrecognized provider search timeout".into()).kind,
            ResolutionFailureKind::Deadline,
            "only the acquisition-owned fixed outcome receives provider-local priority"
        );
    }

    #[tokio::test]
    async fn provider_search_timeout_and_identity_use_real_parallel_failure_merging() {
        let identity = "The resolved audio source identity does not match this recording";
        for early_preferred in [true, false] {
            let deadline = PlaybackDeadline::after(Duration::from_secs(1));
            let preferred = async move {
                tokio::time::sleep(Duration::from_millis(if early_preferred { 1 } else { 4 }))
                    .await;
                Err::<u8, _>("Playback candidate search timed out".to_owned())
            };
            let fallback = async move {
                tokio::time::sleep(Duration::from_millis(if early_preferred { 4 } else { 1 }))
                    .await;
                let mut failures = SerialResolutionFailures {
                    had_results: true,
                    ..Default::default()
                };
                failures.record(identity.into());
                failures.record("Playback candidate search timed out".into());
                Err(failures.finish(true))
            };
            let result = prefer_with_grace(
                Box::pin(preferred),
                Box::pin(fallback),
                Duration::from_millis(10),
            )
            .await;
            assert!(!deadline.remaining().is_zero());
            assert_eq!(
                normalize_resolver_deadline(result, deadline, false).unwrap_err(),
                identity
            );
        }
    }

    #[test]
    fn provider_search_priority_cannot_hide_actual_deadline_or_cancellation() {
        let result = || {
            Err::<u8, _>(merge_resolution_errors(
                "Playback candidate search timed out".into(),
                "The resolved audio source identity does not match this recording".into(),
            ))
        };
        let expired = PlaybackDeadline::at(tokio::time::Instant::now() - Duration::from_secs(1));
        assert_eq!(
            normalize_resolver_deadline(result(), expired, false).unwrap_err(),
            PLAYBACK_DEADLINE_MESSAGE
        );
        assert_eq!(
            normalize_resolver_deadline(result(), expired, true).unwrap_err(),
            "Cancelled"
        );
        let live = PlaybackDeadline::after(Duration::from_secs(1));
        assert_eq!(
            normalize_resolver_deadline(result(), live, true).unwrap_err(),
            "Cancelled"
        );
    }

    #[tokio::test]
    async fn available_provider_still_wins_over_provider_search_timeout() {
        for preferred_succeeds in [true, false] {
            let preferred = async move {
                if preferred_succeeds {
                    Ok(17u8)
                } else {
                    Err("Playback candidate search timed out".into())
                }
            };
            let fallback = async move {
                if preferred_succeeds {
                    Err("Playback candidate search timed out".into())
                } else {
                    Ok(17u8)
                }
            };
            assert_eq!(
                prefer_with_grace(Box::pin(preferred), Box::pin(fallback), Duration::ZERO)
                    .await
                    .unwrap(),
                17
            );
        }
    }

    #[tokio::test]
    async fn parallel_provider_failures_keep_evidence_in_both_completion_orders() {
        for early_preferred in [true, false] {
            for (preferred_error, fallback_error, expected) in [
                (
                    "HTTP 403: source access denied",
                    SOURCE_NO_RESULTS,
                    "HTTP 403: source access denied",
                ),
                (
                    SOURCE_NO_RESULTS,
                    "HTTP 403: source access denied",
                    "HTTP 403: source access denied",
                ),
                (
                    "Network connection unavailable",
                    SOURCE_NO_RESULTS,
                    "Network connection unavailable",
                ),
                (
                    SOURCE_IDENTITY_REJECTED,
                    SOURCE_NO_RESULTS,
                    SOURCE_IDENTITY_REJECTED,
                ),
                (
                    "HTTP 403: source access denied",
                    "HTTP 404: source removed",
                    "HTTP 403: source access denied",
                ),
                (
                    PLAYBACK_DEADLINE_MESSAGE,
                    SOURCE_NO_RESULTS,
                    PLAYBACK_DEADLINE_MESSAGE,
                ),
                ("Cancelled", PLAYBACK_DEADLINE_MESSAGE, "Cancelled"),
                (
                    "Audio source storage operation failed",
                    PLAYBACK_DEADLINE_MESSAGE,
                    "Audio source storage operation failed",
                ),
                (
                    PLAYBACK_DEADLINE_MESSAGE,
                    "Audio source storage operation failed",
                    "Audio source storage operation failed",
                ),
                (
                    "Audio source storage operation failed",
                    "Cancelled",
                    "Cancelled",
                ),
                (
                    "Cancelled",
                    "Audio source storage operation failed",
                    "Cancelled",
                ),
            ] {
                let preferred = async move {
                    tokio::time::sleep(Duration::from_millis(if early_preferred { 1 } else { 4 }))
                        .await;
                    Err::<u8, _>(preferred_error.to_owned())
                };
                let fallback = async move {
                    tokio::time::sleep(Duration::from_millis(if early_preferred { 4 } else { 1 }))
                        .await;
                    Err::<u8, _>(fallback_error.to_owned())
                };
                let result = prefer_with_grace(
                    Box::pin(preferred),
                    Box::pin(fallback),
                    Duration::from_millis(10),
                )
                .await;
                assert_eq!(
                    result.unwrap_err(),
                    expected,
                    "preferred finished first: {early_preferred}"
                );
            }
        }
        let third_provider = merge_resolution_errors(
            merge_resolution_errors(
                "HTTP 403: source access denied".into(),
                SOURCE_NO_RESULTS.into(),
            ),
            SOURCE_NO_RESULTS.into(),
        );
        assert_eq!(third_provider, "HTTP 403: source access denied");
    }

    #[tokio::test]
    async fn available_source_still_wins_over_other_provider_failure() {
        for preferred_success in [true, false] {
            let preferred = async move {
                if preferred_success {
                    Ok(17u8)
                } else {
                    Err("Network connection unavailable".to_owned())
                }
            };
            let fallback = async move {
                if preferred_success {
                    Err(SOURCE_NO_RESULTS.to_owned())
                } else {
                    Ok(17u8)
                }
            };
            assert_eq!(
                prefer_with_grace(
                    Box::pin(preferred),
                    Box::pin(fallback),
                    Duration::from_millis(10)
                )
                .await
                .unwrap(),
                17
            );
        }
    }

    #[test]
    fn rank_all_collected_recordings_before_spending_two_foreground_extractions() {
        let track = Track {
            title: "Matthew".into(),
            artist: "John Denver".into(),
            duration_seconds: Some(222.426),
            ..Track::default()
        };
        let make = |id: &str, title: &str, duration: f64| Candidate {
            provider: "youtube".into(),
            id: format!("youtube:{id}"),
            title: title.into(),
            duration_seconds: Some(duration),
            confidence: "review".into(),
            permission: "unknown".into(),
            ..Candidate::default()
        };
        let mut found = vec![
            make("FRP_lYROd-I", "John Denver - Matthew", 216.0),
            make("second00000", "John Denver - Matthew", 216.0),
        ];
        found.extend(
            (0..6).map(|index| make(&format!("wrong{index:06}"), "Other Artist - Matthew", 222.0)),
        );
        found.push(make("ps9X-DXUFGY", "JOHN DENVER - MATTHEW.", 225.0));
        found.push(make("another0000", "John Denver - Matthew", 224.0));
        let mut evaluated = Vec::new();
        let mut ranked = found
            .into_iter()
            .filter_map(|candidate| {
                let path = evaluate_candidate_gate_with_proofs(&track, &[], &[], None, &candidate);
                evaluated.push(path);
                path.accepted().then_some((candidate, path))
            })
            .collect::<Vec<_>>();
        assert_eq!(evaluated.len(), 10);
        assert_eq!(evaluated[0], CandidateGatePath::ProvisionalCanonical);
        assert_eq!(evaluated[8], CandidateGatePath::RecordingCanonical);
        ranked.sort_by_key(|(_, path)| path.evidence_priority());
        let first = eligible_after_webview_failure(
            ranked.into_iter().map(|(candidate, _)| candidate),
            &[],
            None,
            2,
        );
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].id, "youtube:ps9X-DXUFGY");
        assert_eq!(first[1].id, "youtube:another0000");
        // Equally strong identities preserve provider order, rather than
        // reordering on incidental sub-second duration differences.
        assert_eq!(first[0].duration_seconds, Some(225.0));
        assert_eq!(first[1].duration_seconds, Some(224.0));
    }

    #[test]
    fn exact_music_catalog_locator_precedes_weaker_duration_provisionals() {
        let track = Track {
            title: "Matthew".into(),
            artist: "John Denver".into(),
            duration_seconds: Some(222.426),
            ..Track::default()
        };
        let catalog = Candidate {
            provider: "youtube".into(),
            id: "youtube:uZGRATckoBM".into(),
            title: "Matthew".into(),
            duration_seconds: Some(228.0),
            confidence: "review".into(),
            permission: "unknown".into(),
            source_metadata: Some(serde_json::json!({
                "provider":"youtube",
                "playbackMusicCatalogCandidate":true,
                "catalogTitle":"Matthew",
                "catalogArtist":"John Denver"
            })),
            ..Candidate::default()
        };
        let weak = Candidate {
            provider: "youtube".into(),
            id: "youtube:FRP_lYROd-I".into(),
            title: "John Denver - Matthew".into(),
            duration_seconds: Some(216.0),
            confidence: "review".into(),
            permission: "unknown".into(),
            ..Candidate::default()
        };
        let mut ranked = [weak.clone(), catalog.clone()]
            .into_iter()
            .filter_map(|candidate| {
                let path = evaluate_candidate_gate_with_proofs(&track, &[], &[], None, &candidate);
                path.accepted().then_some((candidate, path))
            })
            .collect::<Vec<_>>();
        assert_eq!(ranked[0].1, CandidateGatePath::ProvisionalCanonical);
        assert_eq!(ranked[1].1, CandidateGatePath::MusicCatalogLocator);
        ranked.sort_by_key(|(_, path)| path.evidence_priority());
        let selected = eligible_after_webview_failure(
            ranked.into_iter().map(|(candidate, _)| candidate),
            &[],
            None,
            1,
        );
        assert_eq!(selected[0].id, catalog.id);
    }

    #[test]
    fn exact_versioned_topic_is_kept_ahead_of_flat_matches_by_attempt_cap() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(&directory.path().join("topic-ranking.sqlite")).unwrap();
        let track = Track {
            artist: "Ralmm, Emil Lassaria".into(),
            title: "Baba (Extended Mix)".into(),
            version: Some("Extended Mix (4:54)".into()),
            duration_seconds: Some(294.0),
            ..Track::default()
        };
        let generic = |id: &str, title: &str| Candidate {
            provider: "youtube".into(),
            id: format!("youtube:{id}"),
            title: title.into(),
            duration_seconds: Some(294.0),
            confidence: "high".into(),
            permission: "unknown".into(),
            ..Candidate::default()
        };
        let topic = Candidate {
            provider: "youtube".into(),
            id: "youtube:CZg0jfBo8Gc".into(),
            title: "Baba (Extended Mix)".into(),
            uploader: Some("Ralmm-Topic".into()),
            duration_seconds: Some(294.0),
            confidence: "low".into(),
            permission: "unknown".into(),
            ..Candidate::default()
        };
        let batch = [
            generic("U9rBP_KXtcQ", "Ralmm, Emil Lassaria - Baba Extended Mix"),
            generic("svfOQnuEa4Y", "Ralmm, Emil Lassaria - Baba Extended Mix"),
            topic,
        ];
        let mut ranked = batch
            .into_iter()
            .filter_map(|candidate| {
                let path = policy_matching::evaluate(
                    &track,
                    &[],
                    &[],
                    None,
                    &candidate,
                    crate::recording_match::MatchLevel::Balanced,
                    &store,
                );
                path.accepted().then_some((candidate, path))
            })
            .collect::<Vec<_>>();
        // Flat title matches do not carry enough structured credit evidence
        // to inherit the Topic candidate's channel evidence. Only accepted
        // candidates participate in the bounded attempt ranking.
        assert_eq!(ranked.len(), 1);
        assert!(crate::source_fallback::is_exact_versioned_topic_candidate(
            &track,
            &ranked[0].0
        ));
        ranked.sort_by_key(|(candidate, gate)| {
            policy_matching::priority(
                &track,
                candidate,
                *gate,
                crate::recording_match::MatchLevel::Balanced,
            )
        });
        let selected = eligible_after_webview_failure(
            ranked.into_iter().map(|(candidate, _)| candidate),
            &[],
            None,
            1,
        );
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].id, "youtube:CZg0jfBo8Gc");
    }

    #[test]
    fn competing_version_guard_ignores_release_only_editions_but_holds_live_and_remix_sets() {
        let alternative_gate = CandidateGateResult {
            path: CandidateGatePath::PolicyAlternative,
            artist_alias_lookahead: false,
            shared: policy_matching::SharedEvidenceRank {
                relationship: crate::recording_match::MatchRelationship::Alternative,
                action: crate::recording_match::MatchAction::Inspect,
                proof_strength: crate::recording_match::ProofStrength::MetadataOnly,
                ambiguity_count: 0,
                alternative_category: 0,
            },
        };
        let titled = |id: &str, title: &str| Candidate {
            id: id.into(),
            title: title.into(),
            ..Candidate::default()
        };
        // Two remasters of one recording are not distinct editions.
        let mut remasters = AlternativeVersionHistory::default();
        assert!(remasters
            .observe(&[
                (
                    titled("youtube:r2009", "Song (Remastered 2009)"),
                    alternative_gate
                ),
                (
                    titled("youtube:r2019", "Song (2019 Remaster)"),
                    alternative_gate
                ),
            ])
            .is_none());
        // A live performance and a remix are; neither may be picked arbitrarily.
        let mut editions = AlternativeVersionHistory::default();
        let competition = editions
            .observe(&[
                (titled("youtube:live", "Song (Live)"), alternative_gate),
                (
                    titled("youtube:remix", "Song (Alice Remix)"),
                    alternative_gate,
                ),
                (
                    titled("youtube:remaster", "Song (Remastered 2009)"),
                    alternative_gate,
                ),
            ])
            .expect("distinct performances and mixes are held");
        assert_eq!(competition.candidate_ids.len(), 2);
    }

    #[test]
    fn competing_flexible_versions_are_inspected_but_duplicate_sources_are_not() {
        let alternative_gate = CandidateGateResult {
            path: CandidateGatePath::PolicyAlternative,
            artist_alias_lookahead: false,
            shared: policy_matching::SharedEvidenceRank {
                relationship: crate::recording_match::MatchRelationship::Alternative,
                action: crate::recording_match::MatchAction::Inspect,
                proof_strength: crate::recording_match::ProofStrength::MetadataOnly,
                ambiguity_count: 0,
                alternative_category: 0,
            },
        };
        let exact_gate = CandidateGateResult {
            path: CandidateGatePath::PolicyExact,
            artist_alias_lookahead: false,
            shared: policy_matching::SharedEvidenceRank {
                relationship: crate::recording_match::MatchRelationship::Exact,
                action: crate::recording_match::MatchAction::Accept,
                proof_strength: crate::recording_match::ProofStrength::MetadataOnly,
                ambiguity_count: 0,
                alternative_category: 0,
            },
        };
        let probable_gate = CandidateGateResult {
            path: CandidateGatePath::PolicyProbable,
            artist_alias_lookahead: false,
            shared: policy_matching::SharedEvidenceRank {
                relationship: crate::recording_match::MatchRelationship::Probable,
                action: crate::recording_match::MatchAction::Accept,
                proof_strength: crate::recording_match::ProofStrength::MetadataOnly,
                ambiguity_count: 0,
                alternative_category: 0,
            },
        };
        let rejected_conflict_gate = CandidateGateResult {
            path: CandidateGatePath::Rejected,
            artist_alias_lookahead: false,
            shared: policy_matching::SharedEvidenceRank {
                relationship: crate::recording_match::MatchRelationship::Unresolved,
                action: crate::recording_match::MatchAction::Reject,
                proof_strength: crate::recording_match::ProofStrength::MetadataOnly,
                ambiguity_count: 0,
                alternative_category: 0,
            },
        };
        let alice = Candidate {
            id: "youtube:alice".into(),
            title: "Song (Alice Remix)".into(),
            ..Candidate::default()
        };
        let bob = Candidate {
            id: "youtube:bob".into(),
            title: "Song (Bob Remix)".into(),
            ..Candidate::default()
        };
        let duplicate_alice = Candidate {
            id: "soundcloud:alice".into(),
            title: "Song (ALICE REMIX)".into(),
            source_metadata: Some(json!({"version":"ALICE REMIX"})),
            ..alice.clone()
        };

        let mut history = AlternativeVersionHistory::default();
        let competition = history
            .observe(&[
                (alice.clone(), alternative_gate),
                (bob.clone(), alternative_gate),
            ])
            .expect("distinct flexible alternatives must be held for inspection");
        assert_eq!(
            competition.version_signatures,
            vec![vec!["alice remix".to_owned()], vec!["bob remix".to_owned()]]
        );
        assert_eq!(
            competition.candidate_ids,
            vec!["youtube:alice".to_owned(), "youtube:bob".to_owned()]
        );
        let mut duplicates = AlternativeVersionHistory::default();
        assert!(duplicates
            .observe(&[(alice.clone(), alternative_gate)])
            .is_none());
        assert!(duplicates
            .observe(&[(duplicate_alice, alternative_gate)])
            .is_none());
        let compound = Candidate {
            id: "youtube:live-extended".into(),
            title: "Song (Live) (Extended Mix)".into(),
            source_metadata: Some(json!({
                "track":"Song (Live) (Extended Mix)",
                "catalogTitle":"Song (Live) (Extended Mix)",
                "mix":"Live Extended Mix"
            })),
            ..Candidate::default()
        };
        let compound_duplicate = Candidate {
            id: "soundcloud:live-extended".into(),
            ..compound.clone()
        };
        let mut compound_only_history = AlternativeVersionHistory::default();
        assert!(compound_only_history
            .observe(&[(compound.clone(), alternative_gate)])
            .is_none());
        let mut compound_history = AlternativeVersionHistory::default();
        assert!(compound_history
            .observe(&[
                (compound, alternative_gate),
                (compound_duplicate, alternative_gate),
            ])
            .is_none());
        let mut exact_priority = AlternativeVersionHistory::default();
        assert!(exact_priority
            .observe(&[
                (alice.clone(), alternative_gate),
                (bob.clone(), alternative_gate),
                (Candidate::default(), exact_gate),
            ])
            .is_none());
        let mut probable_priority = AlternativeVersionHistory::default();
        assert!(probable_priority
            .observe(&[
                (alice.clone(), alternative_gate),
                (bob.clone(), alternative_gate),
                (Candidate::default(), probable_gate),
            ])
            .is_none());
        let alice = Candidate {
            id: "youtube:alice".into(),
            title: "Song (Alice Remix)".into(),
            ..Candidate::default()
        };
        let bob = Candidate {
            id: "youtube:bob".into(),
            title: "Song (Bob Remix)".into(),
            ..Candidate::default()
        };
        let mut rejected_does_not_suppress = AlternativeVersionHistory::default();
        assert!(rejected_does_not_suppress
            .observe(&[
                (alice, alternative_gate),
                (Candidate::default(), rejected_conflict_gate),
            ])
            .is_none());
        assert!(rejected_does_not_suppress
            .observe(&[(bob, alternative_gate)])
            .is_some());
    }

    #[test]
    fn alias_research_requires_remaining_foreground_work() {
        let pass = AliasResolutionPass::default();
        let candidate = Candidate {
            provider: "youtube".into(),
            id: "youtube:example".into(),
            ..Candidate::default()
        };
        pass.remember(&candidate);
        assert!(pass.has_remaining_alias_attempt(2));
        pass.attempted("youtube");
        assert!(!pass.has_remaining_alias_attempt(1));
        assert!(pass.has_remaining_alias_attempt(2));
        pass.attempted("youtube");
        assert!(!pass.has_remaining_alias_attempt(2));
        pass.spare_queries
            .lock()
            .unwrap()
            .insert("soundcloud".into(), true);
        assert!(pass.has_remaining_alias_attempt(2));
        assert_eq!(pass.used("youtube"), 2);
        assert_eq!(pass.used("soundcloud"), 0);
    }
    #[test]
    fn alias_research_does_not_use_inaccessible_sources_as_artist_evidence() {
        let track = Track {
            artist: "Requested Artist".into(),
            title: "Song".into(),
            duration_seconds: Some(180.0),
            ..Track::default()
        };
        let inaccessible = Candidate {
            provider: "youtube".into(),
            title: "Different Artist - Song".into(),
            uploader: Some("Different Artist".into()),
            permission: "restricted".into(),
            duration_seconds: Some(180.0),
            ..Candidate::default()
        };
        assert!(!plausible_artist_alias_block(&track, &inaccessible));
    }

    #[test]
    fn fallback_candidate_attempt_limit_is_bounded_to_one_or_default_two() {
        assert_eq!(validate_candidate_attempt_limit(None), Ok(2));
        assert_eq!(validate_candidate_attempt_limit(Some(1)), Ok(1));
        assert_eq!(validate_candidate_attempt_limit(Some(2)), Ok(2));
        assert!(validate_candidate_attempt_limit(Some(0)).is_err());
        assert!(validate_candidate_attempt_limit(Some(3)).is_err());
    }

    #[test]
    fn one_attempt_fallback_budget_is_global_across_provider_mappings() {
        assert_eq!(remaining_candidate_attempts(1, 0, true, 0), 1);
        assert_eq!(remaining_candidate_attempts(1, 1, true, 0), 0);
        assert_eq!(remaining_candidate_attempts(1, 1, true, 1), 0);
        // The ordinary resolver retains its existing per-provider two-candidate cap.
        assert_eq!(remaining_candidate_attempts(2, 1, false, 1), 1);
    }

    #[test]
    fn fresh_candidate_identity_uses_canonical_monochrome_url_or_extractor_identity() {
        let url = "https://tracks.monochrome.st/track/239910648984977408";
        let track = Track {
            title: "Saved Recording".into(),
            artist: "Visible Artist".into(),
            ..Track::default()
        };
        let mono = Candidate {
            provider: "monochrome".into(),
            id: "monochrome:239910648984977408".into(),
            url: url.into(),
            ..Candidate::default()
        };
        let mono_audio = acquisition::PreviewAudio {
            url: url.into(),
            mime_type: "audio/flac".into(),
            codec: Some("flac".into()),
            bitrate_kbps: None,
            duration_seconds: Some(181.4),
            selected_format_id: None,
            selected_format_has_video: false,
            source_metadata: None,
            resolved_title: None,
            resolved_provider_id: None,
            chapters: Some(vec![]),
            expected_content_length: None,
            provider_session: None,
            headers: vec![],
        };
        assert!(fresh_candidate_audio_identity_matches(
            &track,
            &mono,
            &mono_audio
        ));
        let mut wrong_mono_audio = mono_audio.clone();
        wrong_mono_audio.url = "https://tracks.monochrome.st/track/240966681495732224".into();
        assert!(!fresh_candidate_audio_identity_matches(
            &track,
            &mono,
            &wrong_mono_audio
        ));
        let mut noncanonical_mono = mono.clone();
        noncanonical_mono.url.push_str("?source=other");
        let noncanonical_audio = acquisition::PreviewAudio {
            url: noncanonical_mono.url.clone(),
            ..mono_audio.clone()
        };
        assert!(!fresh_candidate_audio_identity_matches(
            &track,
            &noncanonical_mono,
            &noncanonical_audio
        ));

        let youtube = Candidate {
            provider: "youtube".into(),
            id: "youtube:abc123".into(),
            ..Candidate::default()
        };
        let yt_audio = acquisition::PreviewAudio {
            resolved_provider_id: Some("abc123".into()),
            resolved_title: Some("Saved Recording".into()),
            ..mono_audio
        };
        assert!(fresh_candidate_audio_identity_matches(
            &track, &youtube, &yt_audio
        ));
        let wrong_youtube = acquisition::PreviewAudio {
            resolved_provider_id: Some("other-id".into()),
            ..yt_audio.clone()
        };
        assert!(!fresh_candidate_audio_identity_matches(
            &track,
            &youtube,
            &wrong_youtube
        ));
        let titleless_youtube = acquisition::PreviewAudio {
            resolved_title: None,
            ..yt_audio
        };
        assert!(!fresh_candidate_audio_identity_matches(
            &track,
            &youtube,
            &titleless_youtube
        ));
    }

    #[test]
    fn linked_soundcloud_candidate_binds_extractor_id_only_for_same_saved_page() {
        let track = Track {
            provider: "soundcloud".into(),
            source_url: "https://soundcloud.com/itsharvit/fred-again-b2b?utm_source=share".into(),
            ..Track::default()
        };
        let mut candidate = linked_candidate(&track).unwrap();
        assert!(candidate.id.is_empty());
        assert_eq!(
            candidate.url,
            "https://soundcloud.com/itsharvit/fred-again-b2b"
        );
        let audio = acquisition::PreviewAudio {
            url: "https://cf-media.sndcdn.com/audio.mp3".into(),
            mime_type: "audio/mpeg".into(),
            codec: Some("mp3".into()),
            bitrate_kbps: None,
            duration_seconds: Some(4725.0),
            selected_format_id: None,
            selected_format_has_video: false,
            source_metadata: None,
            resolved_title: Some("Fred again b2b Thomas Bangalter of Daft".into()),
            resolved_provider_id: Some("1234567890".into()),
            chapters: None,
            expected_content_length: None,
            provider_session: None,
            headers: vec![],
        };

        assert!(fresh_candidate_audio_identity_matches(
            &track, &candidate, &audio
        ));
        bind_linked_soundcloud_provider_id(&mut candidate, &audio);
        assert_eq!(candidate.id, "soundcloud:1234567890");
        assert!(fresh_candidate_audio_identity_matches(
            &track, &candidate, &audio
        ));

        let mut wrong_page = candidate.clone();
        wrong_page.id.clear();
        wrong_page.url = "https://soundcloud.com/itsharvit/another-recording".into();
        assert!(!fresh_candidate_audio_identity_matches(
            &track,
            &wrong_page,
            &audio
        ));

        let mut missing_id = audio.clone();
        missing_id.resolved_provider_id = None;
        let mut blank_candidate = candidate;
        blank_candidate.id.clear();
        assert!(!fresh_candidate_audio_identity_matches(
            &track,
            &blank_candidate,
            &missing_id
        ));
        missing_id.resolved_provider_id = Some("not-numeric".into());
        assert!(!fresh_candidate_audio_identity_matches(
            &track,
            &blank_candidate,
            &missing_id
        ));
        missing_id.resolved_provider_id = Some("1234567890".into());
        missing_id.url = "https://attacker.invalid/audio.mp3".into();
        assert!(!fresh_candidate_audio_identity_matches(
            &track,
            &blank_candidate,
            &missing_id
        ));

        let mut mismatched_bound = blank_candidate;
        mismatched_bound.id = "soundcloud:9876543210".into();
        assert!(!fresh_candidate_audio_identity_matches(
            &track,
            &mismatched_bound,
            &audio
        ));
    }

    #[test]
    fn candidate_gate_filter_stays_lazy_at_foreground_cap_when_tracing_is_disabled() {
        let mut trace = SourceTrace::new(None, None, None);
        trace.enabled = false;
        let mut evidence = CandidateGateEvidence::new_if_trace_enabled(&trace);
        let mut evaluated = 0usize;
        let candidates = (0..8).map(|index| Candidate {
            id: format!("candidate:{index}"),
            score: if index == 1 { 0.0 } else { 1.0 },
            ..Candidate::default()
        });
        let filtered = candidates.into_iter().filter(|candidate| {
            evaluated += 1;
            let path = if candidate.score > 0.0 {
                CandidateGatePath::RecordingCanonical
            } else {
                CandidateGatePath::Rejected
            };
            if let Some(evidence) = evidence.as_mut() {
                evidence.increment(path.counter());
            }
            path.accepted()
        });
        let accepted = eligible_after_webview_failure(filtered, &[], None, 2);
        assert_eq!(accepted.len(), 2);
        assert_eq!(evaluated, 3);
        assert!(evidence.is_none());
    }

    #[test]
    fn candidate_gate_diagnostics_are_not_allocated_when_trace_is_disabled() {
        let mut disabled = SourceTrace::new(None, None, None);
        disabled.enabled = false;
        assert!(!disabled.is_enabled());
        assert!(CandidateGateEvidence::new_if_trace_enabled(&disabled).is_none());

        let sink_trace = SourceTrace::new(None, None, None).with_test_sink(Arc::new(|_| {}));
        assert!(sink_trace.is_enabled());
        assert!(CandidateGateEvidence::new_if_trace_enabled(&sink_trace).is_some());
    }

    #[test]
    fn diagnostic_gate_reports_title_version_and_safe_shared_rejection_reason() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(&directory.path().join("library.sqlite")).unwrap();
        let track = Track {
            id: "spotify:kylie-extended-fixture".into(),
            provider: "spotify".into(),
            provider_id: "kylie-extended-fixture".into(),
            artist: "Kylie Minogue".into(),
            title: "Can't Get You out of My Head - Extended Mix".into(),
            duration_seconds: Some(359.0),
            version: None,
            ..Track::default()
        };
        let candidate = Candidate {
            id: "youtube:private-fixture-id".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=abcdefghijk&token=private-fixture-token".into(),
            title: "Kylie Minogue - Can't Get You out of My Head (Radio Edit)".into(),
            duration_seconds: Some(359.0),
            source_metadata: Some(json!({
                "artists":["Kylie Minogue"],
                "version":"Radio Edit"
            })),
            ..Candidate::default()
        };
        let (gate, shared) = policy_matching::evaluate_with_diagnostics(
            &track,
            &[],
            &[],
            None,
            &candidate,
            crate::recording_match::MatchLevel::Balanced,
            &store,
        );
        let mut evidence = CandidateGateEvidence::default();
        evidence.observe_with_proofs(&track, &[], &[], &candidate, gate.path, Some(&shared));

        let row = &evidence.candidate_rows[0];
        assert_eq!(row["catalogDurationSeconds"], 359.0);
        assert_eq!(row["candidateDurationSeconds"], 359.0);
        assert_eq!(
            row["sourcePageUrl"],
            "https://www.youtube.com/watch?v=abcdefghijk"
        );
        assert_eq!(row["requestedVersionPresent"], true);
        assert_eq!(row["descriptiveVersionTextPresentOrNotRequired"], false);
        assert_eq!(row["sharedAction"], "reject");
        assert_eq!(row["sharedDimensions"]["version"], "conflict");
        assert!(row["sharedReasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason == "versionConflict"));

        let mut matching_candidate = candidate.clone();
        matching_candidate.title =
            "Kylie Minogue - Can't Get You out of My Head (Extended Mix)".into();
        matching_candidate.source_metadata = Some(json!({
            "artists":["Kylie Minogue"],
            "version":"Extended Mix"
        }));
        let (matching_gate, matching_shared) = policy_matching::evaluate_with_diagnostics(
            &track,
            &[],
            &[],
            None,
            &matching_candidate,
            crate::recording_match::MatchLevel::Balanced,
            &store,
        );
        assert_eq!(
            matching_shared.dimensions.version,
            crate::recording_match::Comparison::Agree
        );
        assert_ne!(
            matching_shared.action,
            crate::recording_match::MatchAction::Reject
        );
        assert!(matching_gate.path.accepted());

        let serialized = serde_json::to_string(&evidence.candidate_rows).unwrap();
        assert!(!serialized.contains("private-fixture-id"));
        assert!(!serialized.contains("private-fixture-token"));
        assert_eq!(
            row["sanitizedCandidateTitle"],
            "Kylie Minogue - Can't Get You out of My Head (Radio Edit)"
        );
        assert!(row.get("title").is_none());
        assert!(serialized.contains("https://www.youtube.com/watch?v=abcdefghijk"));
    }

    #[test]
    fn diagnostic_gate_evidence_preserves_existing_alias_decision_and_redacts_values() {
        let track = Track {
            artist: "Le Mystère Des Voix Bulgares".into(),
            title: "Vgradena Nevesta (Built in Bride)".into(),
            duration_seconds: Some(319.0),
            ..Track::default()
        };
        let alias = Track {
            artist: "Bulgarian State Radio & Television Female Vocal Choir".into(),
            ..track.clone()
        };
        let candidate = Candidate {
            id: "monochrome:12345678901234567".into(),
            provider: "monochrome".into(),
            url: "https://tracks.monochrome.st/track/12345678901234567".into(),
            title: "Bulgarian State Radio & Television Female Vocal Choir - Vgradena Nevesta"
                .into(),
            uploader: Some("Bulgarian State Radio & Television Female Vocal Choir".into()),
            duration_seconds: Some(319.0),
            permission: "unknown".into(),
            confidence: "review".into(),
            source_metadata: Some(json!({"catalogTitle":"Vgradena Nevesta"})),
            ..Candidate::default()
        };
        let old_decision = playback_recording_matches_with_aliases(
            &track,
            std::slice::from_ref(&alias),
            &candidate,
        ) || topic_playback_matches_with_aliases(
            &track,
            std::slice::from_ref(&alias),
            &candidate,
        ) || provisional_playback_matches_with_aliases(
            &track,
            std::slice::from_ref(&alias),
            &candidate,
        );
        let path = evaluate_candidate_gate(&track, std::slice::from_ref(&alias), &candidate);
        assert_eq!(path.accepted(), old_decision);
        assert_eq!(path, CandidateGatePath::Rejected);

        let mut evidence = CandidateGateEvidence::default();
        evidence.observe(&track, std::slice::from_ref(&alias), &candidate, path);
        assert_eq!(evidence.counts.get("rejectedAllGates"), Some(&1));
        assert_eq!(
            evidence.counts.get("uploaderMatchesVerifiedAliasCredit"),
            Some(&1)
        );
        assert_eq!(evidence.counts.get("durationDeltaLe5s"), Some(&1));
        assert_eq!(evidence.counts.get("monochromeCatalogTitleExact"), None);
        assert_eq!(
            evidence
                .counts
                .get("requestedTitlePhrasePresentInCandidateTitle"),
            None
        );
        assert_eq!(evidence.candidate_rows.len(), 1);
        let row = &evidence.candidate_rows[0];
        assert_eq!(row["gate"], "rejected");
        assert_eq!(row["accepted"], false);
        assert_eq!(row["requestedTitlePhrasePresent"], false);
        // The requested title includes the parenthetical subtitle; the catalog title does not.
        assert_eq!(row["catalogTitleExact"], false);
        assert_eq!(row["verifiedAliasArtistPhrasePresent"], true);
        assert_eq!(row["recordingCanonicalMatch"], false);
        assert_eq!(row["recordingVerifiedAliasMatch"], false);
        assert_eq!(row["topicCanonicalMatch"], false);
        assert_eq!(row["topicVerifiedAliasMatch"], false);
        assert_eq!(row["provisionalCanonicalMatch"], false);
        assert_eq!(row["provisionalVerifiedAliasMatch"], false);
        assert_eq!(row["descriptiveDurationWithinFiveSeconds"], true);
        assert_eq!(row["confidenceClass"], "review");
        let serialized = serde_json::to_string(
            &json!({"counts":evidence.counts,"rows":evidence.candidate_rows}),
        )
        .unwrap();
        assert_eq!(
            row["sanitizedCandidateTitle"],
            "Bulgarian State Radio & Television Female Vocal Choir - Vgradena Nevesta"
        );
        assert!(row.get("title").is_none());
        assert!(row.get("artist").is_none());
        assert!(!serialized.contains("tracks.monochrome"));
        assert!(!serialized.contains("12345678901234567"));

        let conflict = Candidate {
            reasons: vec!["RECORDING VERSION CONFLICTS WITH CATALOG".into()],
            ..candidate
        };
        let mut conflict_evidence = CandidateGateEvidence::default();
        conflict_evidence.observe(
            &track,
            std::slice::from_ref(&alias),
            &conflict,
            CandidateGatePath::Rejected,
        );
        assert_eq!(
            conflict_evidence
                .counts
                .get("versionConflictReasonFlagAsciiCaseInsensitive"),
            Some(&1)
        );
    }

    #[test]
    fn candidate_gate_rows_are_bounded_and_keep_predicates_on_each_row() {
        let track = Track {
            artist: "requested artist".into(),
            title: "requested title private-token".into(),
            duration_seconds: Some(100.0),
            ..Track::default()
        };
        let mut evidence = CandidateGateEvidence::default();
        for index in 0..(MAX_CANDIDATE_GATE_ROWS + 5) {
            let candidate = Candidate {
                provider: "soundcloud".into(),
                url: format!(
                    "https://soundcloud.com/{}/{}",
                    "a".repeat(200),
                    "b".repeat(200)
                ),
                confidence: if index == 0 { "high" } else { "low" }.into(),
                permission: "unknown".into(),
                title: if index == 0 {
                    "requested artist requested title private-token"
                } else {
                    "unrelated result"
                }
                .into(),
                duration_seconds: Some(if index == 0 { 100.0 } else { 500.0 }),
                ..Candidate::default()
            };
            let path = evaluate_candidate_gate(&track, &[], &candidate);
            evidence.observe(&track, &[], &candidate, path);
        }
        assert_eq!(
            evidence.counts["candidatesEvaluatedBeforeForegroundCap"],
            (MAX_CANDIDATE_GATE_ROWS + 5) as u64
        );
        assert_eq!(evidence.candidate_rows.len(), MAX_CANDIDATE_GATE_ROWS);
        for chunk in evidence
            .candidate_rows
            .chunks(MAX_CANDIDATE_GATE_ROWS_PER_EVENT)
        {
            let detail = json!({"rows":chunk,"candidateRowsLimit":MAX_CANDIDATE_GATE_ROWS,
                "candidateRowsTruncated":true,"firstOrdinal":1,"totalCandidates":MAX_CANDIDATE_GATE_ROWS+5});
            let trace =
                SourceTrace::new(Some("o".repeat(80)), Some("s".repeat(80)), Some(u64::MAX))
                    .with_shared_lookup(uuid::Uuid::new_v4());
            assert!(
                serde_json::to_vec(&trace.payload(
                    "candidate_gate_evidence_rows",
                    "soundcloud",
                    detail
                ))
                .unwrap()
                .len()
                    < 8192
            );
        }
        let first = &evidence.candidate_rows[0];
        assert_eq!(first["accepted"], true);
        assert_eq!(first["gate"], "recording_canonical");
        assert_eq!(first["recordingCanonicalMatch"], true);
        assert_eq!(first["confidenceClass"], "high");
        assert_eq!(first["descriptiveDurationWithinFiveSeconds"], true);
        assert_eq!(
            first["sanitizedCandidateTitle"],
            "requested artist requested title private-token"
        );
        assert!(first.get("title").is_none());
        assert!(first.get("url").is_none());
        let second = &evidence.candidate_rows[1];
        assert_eq!(second["accepted"], false);
        assert_eq!(second["confidenceClass"], "low");
        assert_eq!(second["descriptiveDurationWithinFiveSeconds"], false);
        assert!(second.get("title").is_none());
        assert!(second.get("url").is_none());
        assert_eq!(second["sanitizedCandidateTitle"], "unrelated result");
    }

    #[test]
    fn s3_gate_rejects_missing_song_title_video_and_accepts_official_audio_track() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(&directory.path().join("library.sqlite")).unwrap();
        let track = Track {
            id: "spotify:de-tu-casa-s3-fixture".into(),
            provider: "spotify".into(),
            provider_id: "de-tu-casa-s3-fixture".into(),
            artist: "Uxía, Javier Ruibal".into(),
            title: "De Tu Casa a la Mía".into(),
            album: Some("De Tu Casa a la Mía".into()),
            duration_seconds: Some(235.0),
            ..Track::default()
        };
        let video_without_title = Candidate {
            id: "youtube:fjceceV21SA".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=fjceceV21SA".into(),
            title: "Uxía & Javier Ruibal".into(),
            uploader: Some("Fefi Senlle".into()),
            duration_seconds: Some(234.0),
            confidence: "review".into(),
            permission: "unknown".into(),
            ..Candidate::default()
        };
        let official_audio = crate::acquisition::playback_music_catalog_candidate_for_search(
            &track,
            crate::youtube_music::YouTubeMusicItem {
                id: "BLgl1Ci6CTI".into(),
                title: "De Tu Casa a la Mía".into(),
                artist: Some("Uxía, Javier Ruibal".into()),
                album: Some("De Tu Casa a la Mía".into()),
                duration_seconds: Some(234.0),
                url: "https://music.youtube.com/watch?v=BLgl1Ci6CTI".into(),
                artwork_url: None,
                isrc: None,
                views: None,
                view_count_text: None,
                artist_credits: vec![
                    crate::youtube_music::YouTubeMusicArtist {
                        name: "Uxía".into(),
                        provider_id: Some("UCpdZwQdIB6fbZTTDRS1gRNg".into()),
                    },
                    crate::youtube_music::YouTubeMusicArtist {
                        name: "Javier Ruibal".into(),
                        provider_id: Some("UC1111111111111111111111".into()),
                    },
                ],
                album_browse_id: Some("MPREb_TU3Zvy5Gnpy".into()),
            },
            &[],
        )
        .expect("official audio catalog track builds a candidate");

        let (rejected_gate, rejected_shared) = policy_matching::evaluate_with_diagnostics(
            &track,
            &[],
            &[],
            None,
            &video_without_title,
            crate::recording_match::MatchLevel::Flexible,
            &store,
        );
        assert!(!rejected_gate.path.accepted());
        assert_eq!(
            rejected_shared.dimensions.title,
            crate::recording_match::Comparison::Conflict
        );

        let (accepted_gate, accepted_shared) = policy_matching::evaluate_with_diagnostics(
            &track,
            &[],
            &[],
            None,
            &official_audio,
            crate::recording_match::MatchLevel::Flexible,
            &store,
        );
        assert!(accepted_gate.path.accepted());

        let mut evidence = CandidateGateEvidence::default();
        evidence.observe_with_proofs(
            &track,
            &[],
            &[],
            &video_without_title,
            rejected_gate.path,
            Some(&rejected_shared),
        );
        evidence.observe_with_proofs(
            &track,
            &[],
            &[],
            &official_audio,
            accepted_gate.path,
            Some(&accepted_shared),
        );
        assert_eq!(
            evidence.candidate_rows[0]["sanitizedCandidateTitle"],
            "Uxía & Javier Ruibal"
        );
        assert_eq!(evidence.candidate_rows[0]["accepted"], false);
        assert_eq!(
            evidence.candidate_rows[1]["sanitizedCandidateTitle"],
            "De Tu Casa a la Mía"
        );
        assert_eq!(evidence.candidate_rows[1]["accepted"], true);
    }

    #[test]
    fn cached_artist_aliases_preserve_ordinary_and_topic_gates() {
        let track = Track {
            artist: "Le Mystère Des Voix Bulgares".into(),
            title: "Song".into(),
            duration_seconds: Some(200.0),
            ..Track::default()
        };
        let alias = Track {
            artist: "Bulgarian State Radio & Television Female Vocal Choir".into(),
            ..track.clone()
        };
        let candidate = Candidate {
            id: "youtube:abcdefghijk".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=abcdefghijk".into(),
            title: "Bulgarian State Radio & Television Female Vocal Choir - Song".into(),
            duration_seconds: Some(200.0),
            permission: "public".into(),
            confidence: "review".into(),
            ..Candidate::default()
        };
        assert!(!crate::source_fallback::playback_recording_matches(
            &track, &candidate
        ));
        assert!(playback_recording_matches_with_aliases(
            &track,
            std::slice::from_ref(&alias),
            &candidate
        ));
        assert_eq!(
            evaluate_candidate_gate(&track, std::slice::from_ref(&alias), &candidate),
            CandidateGatePath::RecordingVerifiedAlias
        );
        let wrong_duration = Candidate {
            duration_seconds: Some(220.0),
            ..candidate.clone()
        };
        assert!(!playback_recording_matches_with_aliases(
            &track,
            std::slice::from_ref(&alias),
            &wrong_duration
        ));
        let wrong_version_track = Track {
            version: Some("Live".into()),
            ..track.clone()
        };
        assert!(!playback_recording_matches_with_aliases(
            &wrong_version_track,
            std::slice::from_ref(&alias),
            &candidate
        ));
        let unverified_spotify_credit = Track {
            artist: "Bulgarian State Television Female Choir".into(),
            ..track.clone()
        };
        assert!(!playback_recording_matches_with_aliases(
            &track,
            std::slice::from_ref(&unverified_spotify_credit),
            &candidate
        ));
    }

    #[test]
    fn verified_artist_alias_uses_full_monochrome_catalog_credit() {
        let track = Track {
            artist: "Original Artist".into(),
            title: "Song".into(),
            duration_seconds: Some(200.0),
            ..Track::default()
        };
        let alias = Track {
            artist: "Artist feat. Guest".into(),
            ..track.clone()
        };
        let candidate = Candidate {
            id: "monochrome:155142501534011392".into(),
            provider: "monochrome".into(),
            title: "Artist, Guest - Song".into(),
            uploader: Some("Artist, Guest".into()),
            duration_seconds: Some(200.0),
            permission: "unknown".into(),
            confidence: "review".into(),
            source_metadata: Some(json!({
                "catalogTitle":"Song",
                "artistNames":["Artist", "Guest"]
            })),
            ..Candidate::default()
        };
        assert!(valid_artist_alias_variant(&track, &alias));
        assert!(!playback_recording_matches_with_aliases(
            &track,
            &[],
            &candidate
        ));
        assert!(playback_recording_matches_with_aliases(
            &track,
            std::slice::from_ref(&alias),
            &candidate
        ));
    }

    #[test]
    fn cached_crosswalk_proof_allows_only_its_artist_and_isrc_alias_in_the_resolver_gate() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(&directory.path().join("cached-crosswalk-gate.sqlite")).unwrap();
        let track_id = "bbbbbbbbbbbbbbbbbbbbbb";
        let spotify_a = "aaaaaaaaaaaaaaaaaaaaaa";
        let spotify_b = "cccccccccccccccccccccc";
        let recording_id = "00000000-0000-4000-8000-000000000001";
        let mb_a = "00000000-0000-4000-8000-000000000002";
        let mb_b = "00000000-0000-4000-8000-000000000003";
        let artists = json!([
            {"provider":"spotify","id":spotify_a,"name":"Postmodern Jukebox"},
            {"provider":"spotify","id":spotify_b,"name":"Haley Reinhart"}
        ]);
        let track = Track {
            id: format!("spotify:{track_id}"),
            provider: "spotify".into(),
            provider_id: track_id.into(),
            source_url: format!("https://open.spotify.com/track/{track_id}"),
            title: "Song".into(),
            artist: "Postmodern Jukebox, Haley Reinhart".into(),
            duration_seconds: Some(180.0),
            provenance: json!({
                "catalog":{"verified":true,"provider":"spotify","providerId":track_id,"artistCount":2,"artists":artists},
                "remoteCatalog":{"trackId":track_id,"title":"Song","artist":"Postmodern Jukebox, Haley Reinhart","durationSeconds":180.0,"artistCount":2,"artistRefs":artists}
            }),
            ..Track::default()
        };
        store.save_track(&track).unwrap();
        let recording = json!({"id":recording_id,"title":"Song","length":180000,"isrcs":["USABC2600001"],"artist-credit":[
            {"name":"Scott Bradlee’s Postmodern Jukebox","joinphrase":" starring ","artist":{"id":mb_a,"name":"Postmodern Jukebox"}},
            {"name":"Haley Reinhart","joinphrase":"","artist":{"id":mb_b,"name":"Haley Reinhart"}}
        ]});
        let profile_a = json!({"id":mb_a,"name":"Postmodern Jukebox","aliases":[{"name":"Scott Bradlee’s Postmodern Jukebox"}],"relations":[{"url":{"resource":format!("https://open.spotify.com/artist/{spotify_a}")}}]});
        let profile_b = json!({"id":mb_b,"name":"Haley Reinhart","aliases":[],"relations":[{"url":{"resource":format!("https://open.spotify.com/artist/{spotify_b}")}}]});
        store
            .set_provider_cache(
                crate::artist_credit_aliases::spotify_recording_credit_raw_cache_namespace(),
                recording_id,
                &recording,
                3600,
            )
            .unwrap();
        store
            .set_provider_cache(
                crate::artist_credit_aliases::spotify_recording_credit_profile_cache_namespace(),
                mb_a,
                &profile_a,
                3600,
            )
            .unwrap();
        store
            .set_provider_cache(
                crate::artist_credit_aliases::spotify_recording_credit_profile_cache_namespace(),
                mb_b,
                &profile_b,
                3600,
            )
            .unwrap();
        crate::artist_credit_aliases::write_verified_spotify_artist_credit_recording(
            &store,
            &track,
            recording_id,
        )
        .unwrap();
        let aliases =
            crate::artist_credit_aliases::cached_verified_playback_artist_aliases(&store, &track);
        assert!(aliases.tracks().iter().any(|alias| {
            alias.artist == "Scott Bradlee’s Postmodern Jukebox, Haley Reinhart"
        }));
        let candidate = Candidate {
            id: "monochrome:recording-1".into(),
            provider: "monochrome".into(),
            title: "Scott Bradlee’s Postmodern Jukebox, Haley Reinhart - Song".into(),
            duration_seconds: Some(180.0),
            permission: "unknown".into(),
            confidence: "review".into(),
            source_metadata: Some(
                json!({"catalogTitle":"Song","artistNames":["Scott Bradlee’s Postmodern Jukebox","Haley Reinhart"],"isrc":"USABC2600001"}),
            ),
            ..Candidate::default()
        };
        assert!(!crate::source_fallback::playback_recording_matches(
            &track, &candidate
        ));
        assert_eq!(
            evaluate_candidate_gate_with_proofs(&track, aliases.tracks(), &[], None, &candidate),
            CandidateGatePath::Rejected
        );
        assert_eq!(
            evaluate_candidate_gate_with_proofs(
                &track,
                aliases.tracks(),
                aliases.isrc_enriched(),
                aliases.verified_recording_isrc(),
                &candidate
            ),
            CandidateGatePath::RecordingVerifiedAlias
        );
        let mut bad_isrc = candidate;
        bad_isrc.source_metadata.as_mut().unwrap()["isrc"] = json!("USZZZ2600001");
        assert_eq!(
            evaluate_candidate_gate_with_proofs(
                &track,
                aliases.tracks(),
                aliases.isrc_enriched(),
                aliases.verified_recording_isrc(),
                &bad_isrc
            ),
            CandidateGatePath::Rejected
        );
        bad_isrc.source_metadata.as_mut().unwrap()["artistNames"] =
            json!(["Postmodern Jukebox", "Haley Reinhart"]);
        assert_eq!(
            evaluate_candidate_gate_with_proofs(
                &track,
                aliases.tracks(),
                aliases.isrc_enriched(),
                aliases.verified_recording_isrc(),
                &bad_isrc
            ),
            CandidateGatePath::Rejected
        );
        assert!(!playback_recording_matches_with_proofs(
            &track,
            &[],
            aliases.isrc_enriched(),
            aliases.verified_recording_isrc(),
            &bad_isrc
        ));
        let bad_audio = acquisition::PreviewAudio {
            url: "https://media.example/audio".into(),
            mime_type: "audio/mpeg".into(),
            codec: None,
            bitrate_kbps: None,
            duration_seconds: Some(180.0),
            selected_format_id: None,
            selected_format_has_video: false,
            source_metadata: Some(json!({"isrc":"USZZZ2600001"})),
            resolved_title: Some("Song".into()),
            resolved_provider_id: Some("recording-1".into()),
            chapters: None,
            expected_content_length: None,
            provider_session: None,
            headers: Vec::new(),
        };
        let mut good_catalog_candidate = Candidate {
            source_metadata: Some(
                json!({"catalogTitle":"Song","artistNames":["Scott Bradlee’s Postmodern Jukebox","Haley Reinhart"],"isrc":"USABC2600001"}),
            ),
            ..bad_isrc
        };
        assert!(!accept_resolved_identity_with_aliases_and_proofs(
            &track,
            aliases.tracks(),
            aliases.isrc_enriched(),
            aliases.verified_recording_isrc(),
            &mut good_catalog_candidate,
            &bad_audio,
            true,
        ));

        // If the saved row already has the verified ISRC, the cache still
        // carries the recording-level contradiction guard even though no
        // ISRC-enriched alias variant is necessary.
        let mut existing_isrc_track = track.clone();
        existing_isrc_track.isrc = Some("USABC2600001".into());
        existing_isrc_track.provenance["remoteCatalog"]["isrc"] = json!("USABC2600001");
        store.save_track(&existing_isrc_track).unwrap();
        crate::artist_credit_aliases::write_verified_spotify_artist_credit_recording(
            &store,
            &existing_isrc_track,
            recording_id,
        )
        .unwrap();
        let existing_isrc_aliases =
            crate::artist_credit_aliases::cached_verified_playback_artist_aliases(
                &store,
                &existing_isrc_track,
            );
        let canonical_bad_isrc = Candidate {
            provider: "monochrome".into(),
            title: "Postmodern Jukebox, Haley Reinhart - Song".into(),
            duration_seconds: Some(180.0),
            permission: "unknown".into(),
            confidence: "review".into(),
            source_metadata: Some(
                json!({"catalogTitle":"Song","artistNames":["Postmodern Jukebox","Haley Reinhart"],"isrc":"USZZZ2600001"}),
            ),
            ..Candidate::default()
        };
        assert_eq!(
            existing_isrc_aliases.verified_recording_isrc(),
            Some("USABC2600001")
        );
        assert_eq!(
            evaluate_candidate_gate_with_proofs(
                &existing_isrc_track,
                existing_isrc_aliases.tracks(),
                existing_isrc_aliases.isrc_enriched(),
                existing_isrc_aliases.verified_recording_isrc(),
                &canonical_bad_isrc,
            ),
            CandidateGatePath::Rejected
        );
    }

    #[test]
    fn exact_aliases_apply_to_topic_metadata_only_with_all_existing_identity_guards() {
        let track = Track {
            artist: "Le Mystère Des Voix Bulgares".into(),
            title: "Song".into(),
            duration_seconds: Some(200.0),
            ..Track::default()
        };
        let alias = Track {
            artist: "Bulgarian State Radio & Television Female Vocal Choir".into(),
            ..track.clone()
        };
        let metadata = json!({"provider":"youtube","channel":"Bulgarian State Radio & Television Female Vocal Choir - Topic","channelId":"UC1234567890123456789012","artist":"Bulgarian State Radio & Television Female Vocal Choir","artists":["Bulgarian State Radio & Television Female Vocal Choir"],"track":"Song","descriptionCreditLine":"Bulgarian State Radio & Television Female Vocal Choir - Song","duration":200.0});
        let topic = Candidate {
            id: "youtube:abcdefghijk".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=abcdefghijk".into(),
            title: "Song".into(),
            uploader: Some("Bulgarian State Radio & Television Female Vocal Choir - Topic".into()),
            duration_seconds: Some(200.0),
            permission: "public".into(),
            confidence: "review".into(),
            source_metadata: Some(metadata.clone()),
            ..Candidate::default()
        };
        assert!(topic_playback_matches_with_aliases(
            &track,
            std::slice::from_ref(&alias),
            &topic
        ));
        // The old acceptance expression checks recording matches first, and
        // that predicate internally includes the guarded Topic-original path.
        assert!(playback_recording_matches_with_aliases(
            &track,
            std::slice::from_ref(&alias),
            &topic
        ));
        assert_eq!(
            evaluate_candidate_gate(&track, std::slice::from_ref(&alias), &topic),
            CandidateGatePath::RecordingVerifiedAlias
        );
        assert!(!crate::source_fallback::playback_recording_matches(
            &track, &topic
        ));
        #[cfg(feature = "playback-early-candidate-experiment")]
        {
            // This is the real overlap intersection: the direct flat-batch
            // guard leaves catalog search eligible, while the independently
            // verified artist alias provides a strong recording gate.
            let path = evaluate_candidate_gate(&track, std::slice::from_ref(&alias), &topic);
            assert_eq!(path, CandidateGatePath::RecordingVerifiedAlias);
            assert!(!crate::source_fallback::playback_recording_matches(
                &track, &topic
            ));
        }
        let mut bad_metadata = metadata.clone();
        bad_metadata["channelId"] = json!("not-a-channel-id");
        let bad_topic = Candidate {
            source_metadata: Some(bad_metadata),
            ..topic.clone()
        };
        assert!(!playback_recording_matches_with_aliases(
            &track,
            std::slice::from_ref(&alias),
            &bad_topic
        ));
        let mut bad_credit = metadata;
        bad_credit["artist"] = json!("Bulgarian State Television Female Choir");
        bad_credit["artists"] = json!(["Bulgarian State Television Female Choir"]);
        bad_credit["descriptionCreditLine"] =
            json!("Bulgarian State Television Female Choir - Song");
        let unverified = Candidate {
            source_metadata: Some(bad_credit),
            ..topic
        };
        assert!(!playback_recording_matches_with_aliases(
            &track,
            std::slice::from_ref(&alias),
            &unverified
        ));
    }

    #[test]
    fn captured_i_will_remaster_row_reaches_search_inspection_without_acceptance() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../fixtures/i-will-remastered-2009-candidate.json"
        ))
        .unwrap();
        let track: Track = serde_json::from_value(fixture["request"].clone()).unwrap();
        let candidate: Candidate = serde_json::from_value(fixture["candidate"].clone()).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(&directory.path().join("i-will-search-gate.sqlite")).unwrap();
        let gate = policy_matching::evaluate_with_options(
            &track,
            &[],
            &[],
            None,
            &candidate,
            crate::recording_match::MatchLevel::Balanced,
            &store,
            crate::recording_match::FlexibleMatchingOptions::default(),
        );
        assert_eq!(gate.path, CandidateGatePath::PolicyExact);
        assert_eq!(
            gate.shared.action,
            crate::recording_match::MatchAction::Inspect
        );
        assert_eq!(
            gate.shared.relationship,
            crate::recording_match::MatchRelationship::Exact
        );
        assert_eq!(
            gate.shared.proof_strength,
            crate::recording_match::ProofStrength::MetadataOnly
        );
        assert!(
            gate.accepted(),
            "inspectable rows remain eligible for full-info retrieval"
        );
        assert_ne!(
            gate.shared.action,
            crate::recording_match::MatchAction::Accept
        );
    }

    #[test]
    fn candidate_gate_evaluator_preserves_provisional_path_and_rejection() {
        let track = Track {
            artist: "Artist".into(),
            title: "Song".into(),
            duration_seconds: Some(200.0),
            ..Track::default()
        };
        let provisional = Candidate {
            id: "youtube:abcdefghijk".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=abcdefghijk".into(),
            title: "Живой исполнитель Artist - Song".into(),
            duration_seconds: Some(206.0),
            permission: "public".into(),
            confidence: "review".into(),
            ..Candidate::default()
        };
        let old_decision = playback_recording_matches_with_aliases(&track, &[], &provisional)
            || topic_playback_matches_with_aliases(&track, &[], &provisional)
            || provisional_playback_matches_with_aliases(&track, &[], &provisional);
        let path = evaluate_candidate_gate(&track, &[], &provisional);
        assert_eq!(path, CandidateGatePath::ProvisionalCanonical);
        assert_eq!(path.accepted(), old_decision);

        let rejected = Candidate {
            confidence: "low".into(),
            ..provisional.clone()
        };
        let old_rejected = playback_recording_matches_with_aliases(&track, &[], &rejected)
            || topic_playback_matches_with_aliases(&track, &[], &rejected)
            || provisional_playback_matches_with_aliases(&track, &[], &rejected);
        let rejected_path = evaluate_candidate_gate(&track, &[], &rejected);
        assert_eq!(rejected_path, CandidateGatePath::Rejected);
        assert_eq!(rejected_path.accepted(), old_rejected);
    }

    #[cfg(feature = "playback-early-candidate-experiment")]
    #[test]
    fn early_result_requires_the_exact_final_search_row_before_reuse() {
        assert!(early_candidate_gate(
            CandidateGatePath::RecordingVerifiedAlias
        ));
        assert!(!early_candidate_gate(
            CandidateGatePath::ProvisionalCanonical
        ));
        assert!(!early_candidate_gate(CandidateGatePath::TopicCanonical));
        let searched = Candidate {
            provider: "youtube".into(),
            id: "youtube:recording".into(),
            url: "https://www.youtube.com/watch?v=recording".into(),
            title: "Artist - Recording (Live)".into(),
            uploader: Some("Artist".into()),
            duration_seconds: Some(222.0),
            ..Candidate::default()
        };
        assert!(same_candidate_search_row(&searched, &searched.clone()));

        let mut other_version = searched.clone();
        other_version.title = "Artist - Recording (Remix)".into();
        assert!(!same_candidate_search_row(&searched, &other_version));

        let mut changed_duration = searched.clone();
        changed_duration.duration_seconds = Some(225.0);
        assert!(!same_candidate_search_row(&searched, &changed_duration));

        let mut changed_locator = searched.clone();
        changed_locator.url = "https://www.youtube.com/watch?v=other".into();
        assert!(!same_candidate_search_row(&searched, &changed_locator));
    }

    #[test]
    fn verified_spotify_alias_reaches_fresh_extractor_playback_proof() {
        use crate::recording_match::MatchLevel;
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(&directory.path().join("playback-alias.sqlite")).unwrap();
        let track_id = "4tkd3bpIj6ff1PZT3nBCD2";
        let credits = [
            (
                "aaaaaaaaaaaaaaaaaaaaaa",
                "Quantic",
                "Quantic",
                "00000000-0000-4000-8000-000000000001",
            ),
            (
                "cccccccccccccccccccccc",
                "Nidia Gongora",
                "Nidia Góngora",
                "00000000-0000-4000-8000-000000000002",
            ),
        ];
        let refs = credits
            .iter()
            .map(|(id, name, _, _)| json!({"provider":"spotify","id":id,"name":name}))
            .collect::<Vec<_>>();
        let track = Track {
            id: format!("spotify:{track_id}"),
            provider: "spotify".into(),
            provider_id: track_id.into(),
            source_url: format!("https://open.spotify.com/track/{track_id}"),
            title: "Amor en Francia".into(),
            artist: "Quantic, Nidia Gongora".into(),
            duration_seconds: Some(270.293),
            provenance: json!({"catalog":{"verified":true,"provider":"spotify","providerId":track_id,"artistCount":2,"artists":refs},
                "remoteCatalog":{"trackId":track_id,"title":"Amor en Francia","artist":"Quantic, Nidia Gongora","durationSeconds":270.293,"artistCount":2,"artistRefs":refs}}),
            ..Track::default()
        };
        store.save_track(&track).unwrap();
        for (id, _, canonical, mbid) in credits {
            store.set_retained_provider_cache("artists.alias-discovery.provider-artist.v1", &format!("spotify:{id}"), &json!({"version":1,"provider":"spotify","providerArtistId":id,"musicbrainzArtistId":mbid,"canonicalLookupOnly":true,"lookup":{"resource":format!("https://open.spotify.com/artist/{id}"),"relations":[{"target-type":"artist","artist":{"id":mbid,"name":canonical}}]}})).unwrap();
        }
        let aliases =
            crate::artist_credit_aliases::cached_verified_playback_artist_aliases(&store, &track);
        assert!(aliases
            .tracks()
            .iter()
            .any(|a| a.artist == "Quantic, Nidia Góngora"));
        let candidate = Candidate {
            id: "youtube:x1aO1kcVeu4".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=x1aO1kcVeu4".into(),
            title: "Quantic, Nidia Góngora - Amor en Francia".into(),
            duration_seconds: Some(270.0),
            permission: "public".into(),
            ..Candidate::default()
        };
        let audio = acquisition::PreviewAudio {
            url: "https://example.invalid/audio".into(),
            mime_type: "audio/webm".into(),
            codec: Some("opus".into()),
            bitrate_kbps: None,
            duration_seconds: Some(270.0),
            selected_format_id: None,
            selected_format_has_video: false,
            source_metadata: None,
            resolved_title: Some(candidate.title.clone()),
            resolved_provider_id: Some("x1aO1kcVeu4".into()),
            chapters: Some(vec![]),
            expected_content_length: None,
            provider_session: None,
            headers: vec![],
        };
        let mut verified = candidate.clone();
        assert!(verify_with_playback_alias_context(
            &track,
            &aliases,
            &mut verified,
            &audio,
            true,
            MatchLevel::Balanced,
            &store,
            Default::default()
        )
        .is_some());
        assert_eq!(
            verified.source_metadata.as_ref().unwrap()["matching"]["assessment"]["action"],
            "accept"
        );
        for bad in [
            acquisition::PreviewAudio {
                resolved_title: Some("Quantic, Other Artist - Amor en Francia".into()),
                ..audio.clone()
            },
            acquisition::PreviewAudio {
                resolved_title: Some("Quantic, Nidia Góngora - Amor en Francia (Live)".into()),
                ..audio.clone()
            },
            acquisition::PreviewAudio {
                duration_seconds: Some(300.0),
                ..audio.clone()
            },
            acquisition::PreviewAudio {
                resolved_provider_id: Some("differentID".into()),
                ..audio.clone()
            },
        ] {
            let mut rejected = candidate.clone();
            assert!(
                verify_with_playback_alias_context(
                    &track,
                    &aliases,
                    &mut rejected,
                    &bad,
                    true,
                    MatchLevel::Balanced,
                    &store,
                    Default::default()
                )
                .is_none(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn alias_extractor_acceptance_keeps_provider_id_title_version_and_duration_gates() {
        let track = Track {
            artist: "Le Mystère Des Voix Bulgares".into(),
            title: "Song".into(),
            duration_seconds: Some(200.0),
            ..Track::default()
        };
        let alias = Track {
            artist: "Bulgarian State Radio & Television Female Vocal Choir".into(),
            ..track.clone()
        };
        let candidate = Candidate {
            id: "youtube:abcdefghijk".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=abcdefghijk".into(),
            title: "Bulgarian State Radio & Television Female Vocal Choir - Song".into(),
            duration_seconds: Some(200.0),
            permission: "public".into(),
            confidence: "review".into(),
            ..Candidate::default()
        };
        let audio = acquisition::PreviewAudio {
            url: "https://example.invalid/audio".into(),
            mime_type: "audio/webm".into(),
            codec: Some("opus".into()),
            bitrate_kbps: None,
            duration_seconds: Some(200.0),
            selected_format_id: None,
            selected_format_has_video: false,
            source_metadata: None,
            resolved_title: Some(
                "Bulgarian State Radio & Television Female Vocal Choir - Song".into(),
            ),
            resolved_provider_id: Some("abcdefghijk".into()),
            chapters: Some(vec![]),
            expected_content_length: None,
            provider_session: None,
            headers: vec![],
        };
        let mut accepted = candidate.clone();
        assert!(accept_resolved_identity_with_aliases(
            &track,
            std::slice::from_ref(&alias),
            &mut accepted,
            &audio,
            true
        ));
        assert_eq!(accepted.id, "youtube:abcdefghijk");
        let bad_audio = acquisition::PreviewAudio {
            duration_seconds: Some(220.0),
            ..audio.clone()
        };
        let mut rejected = candidate.clone();
        assert!(!accept_resolved_identity_with_aliases(
            &track,
            std::slice::from_ref(&alias),
            &mut rejected,
            &bad_audio,
            true
        ));
        let mut wrong_version = track.clone();
        wrong_version.version = Some("Live".into());
        let mut rejected = candidate;
        assert!(!accept_resolved_identity_with_aliases(
            &wrong_version,
            std::slice::from_ref(&alias),
            &mut rejected,
            &audio,
            true
        ));
    }

    #[tokio::test]
    async fn expired_shared_deadline_normalizes_nested_timeout_for_trace_classification() {
        let deadline = PlaybackDeadline::at(tokio::time::Instant::now());
        // This is the timeout emitted by a nested stream-access operation when
        // its cap is the shared deadline and its future wins the ready race.
        let nested = Err::<(), _>("Audio stream resolution timed out".to_string());
        let normalized = normalize_resolver_deadline(nested, deadline, false);
        assert_eq!(normalized.as_ref().unwrap_err(), PLAYBACK_DEADLINE_MESSAGE);
        assert!(is_resolver_deadline_error(&normalized));

        let cancelled = normalize_resolver_deadline(
            Err::<(), _>("Audio stream resolution timed out".to_string()),
            deadline,
            true,
        );
        assert_eq!(cancelled.as_ref().unwrap_err(), "Cancelled");
        assert!(!is_resolver_deadline_error(&cancelled));
    }

    #[test]
    fn resolution_trace_normal_finish_is_once_only_for_all_outcomes() {
        for (result, cancelled, deadline) in [
            (Ok(()), false, false),
            (Err("fixture failure".to_string()), false, false),
            (Err("Cancelled".to_string()), true, false),
            (Err(PLAYBACK_DEADLINE_MESSAGE.to_string()), false, true),
        ] {
            let events = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
            let output = events.clone();
            let trace = SourceTrace::new(Some("operation".into()), None, Some(21))
                .with_test_sink(Arc::new(move |event| output.lock().unwrap().push(event)));
            let (_stop, cancel) = watch::channel(false);
            let guard = ResolutionTraceGuard::begin(
                trace,
                "soundcloud",
                false,
                cancel,
                PlaybackDeadline::after(Duration::from_secs(1)),
            );
            guard.finish(&result);
            let events = events.lock().unwrap();
            assert_eq!(events.len(), 2);
            assert_eq!(events[1]["phase"], "resolution_end");
            assert_eq!(events[1]["resolutionId"], events[0]["resolutionId"]);
            assert_eq!(events[1]["details"]["ok"], result.is_ok());
            assert_eq!(events[1]["details"]["cancelled"], cancelled);
            assert_eq!(events[1]["details"]["deadline"], deadline);
        }
    }

    #[test]
    fn unrelated_resolution_future_drop_is_explicitly_abandoned() {
        let events = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let output = events.clone();
        let trace = SourceTrace::new(None, None, Some(22))
            .with_test_sink(Arc::new(move |event| output.lock().unwrap().push(event)));
        let (_stop, cancel) = watch::channel(false);
        drop(ResolutionTraceGuard::begin(
            trace,
            "other",
            false,
            cancel,
            PlaybackDeadline::after(Duration::from_secs(1)),
        ));
        let events = events.lock().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(
            events[1]["details"],
            json!({
                "ok":false,"cancelled":false,"deadline":false,"abandoned":true,
            })
        );
    }

    #[test]
    fn correlated_provider_spans_end_on_cancellation_or_outer_deadline_drop() {
        let events = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let output = events.clone();
        let trace = SourceTrace::new(Some("native-fruit-start".into()), None, None)
            .with_test_sink(Arc::new(move |event| output.lock().unwrap().push(event)));
        let lookup_id = uuid::Uuid::new_v4();

        TraceSpan::begin(
            trace.clone().with_shared_lookup(lookup_id),
            "monochrome",
            "monochrome_probe_start",
            "monochrome_probe_end",
        )
        .finish("cancelled");

        let deadline_trace = trace.clone().with_shared_lookup(lookup_id);
        drop(TraceSpan::begin(
            deadline_trace.clone(),
            "monochrome",
            "monochrome_probe_start",
            "monochrome_probe_end",
        ));
        deadline_trace.event(
            "resolution_end",
            "monochrome",
            json!({"deadline":true,"cancelled":false}),
        );

        let events = events.lock().unwrap();
        let phases = events
            .iter()
            .map(|event| event["phase"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            phases,
            [
                "monochrome_probe_start",
                "monochrome_probe_end",
                "monochrome_probe_start",
                "monochrome_probe_end",
                "resolution_end"
            ]
        );
        assert_eq!(events[1]["details"]["outcome"], "cancelled");
        assert_eq!(events[3]["details"]["outcome"], "abandoned");
        assert_eq!(events[4]["details"]["deadline"], true);
        for event in events.iter() {
            assert_eq!(event["nativeOperationId"], "native-fruit-start");
            assert_eq!(event["sharedLookupId"], lookup_id.to_string());
            assert_eq!(event["provider"], "monochrome");
            assert!(event.get("url").is_none());
            assert!(event.get("headers").is_none());
            assert!(event.get("title").is_none());
        }
    }
    use crate::models::LocalAsset;

    #[test]
    fn trace_payload_keeps_correlations_and_only_safe_phase_fields() {
        let trace = SourceTrace::new(Some("native-op_123".into()), None, Some(17));
        let payload = trace.payload(
            "stream_probe_response",
            "youtube",
            json!({
                "role":"head", "attempt":1, "durationMs":12, "status":206
            }),
        );
        assert_eq!(payload["nativeOperationId"], "native-op_123");
        assert_eq!(payload["webviewGeneration"], 17);
        assert_eq!(payload["nativeSeekOperationId"], Value::Null);
        let seek_trace = SourceTrace::new(None, Some("seek-op_456".into()), Some(18));
        let seek_payload = seek_trace.payload("recovery_start", "youtube", json!({}));
        assert_eq!(seek_payload["nativeOperationId"], Value::Null);
        assert_eq!(seek_payload["nativeSeekOperationId"], "seek-op_456");
        assert_eq!(payload["resolutionId"].as_str().unwrap().len(), 36);
        assert_eq!(payload["details"]["status"], 206);
        let second = SourceTrace::new(Some("native-op_456".into()), None, Some(17));
        assert_ne!(
            payload["resolutionId"],
            second.payload("resolution_start", "youtube", json!({}))["resolutionId"]
        );
        assert!(SourceTrace::new(
            Some("https://secret.example/path?token=x".into()),
            None,
            None
        )
        .native_operation_id
        .is_none());
        assert!(SourceTrace::new(Some(String::new()), None, None)
            .native_operation_id
            .is_none());
        let encoded = payload.to_string();
        assert!(!encoded.contains("https://"));
        assert!(!encoded.contains("title"));
        assert!(!encoded.contains("token"));
        assert!(!encoded.contains("arguments"));
    }

    #[test]
    fn source_trace_retains_only_safe_provider_helper_readiness_category() {
        let trace = SourceTrace::new(None, None, None);
        let payload = trace.payload(
            "provider_helper_ready_end",
            "youtube",
            json!({
                "durationMs": 6076,
                "ok": false,
                "failureCategory": "helper_exited",
                "error": "private helper path /secret/token",
                "stderr": "raw helper output"
            }),
        );
        assert_eq!(payload["phase"], "provider_helper_ready_end");
        assert_eq!(payload["details"]["failureCategory"], "helper_exited");
        assert_eq!(payload["details"]["durationMs"], 6076);
        assert_eq!(payload["details"]["ok"], false);
        let encoded = payload.to_string();
        assert!(!encoded.contains("private helper path"));
        assert!(!encoded.contains("raw helper output"));
        assert!(!encoded.contains("/secret/token"));
    }

    fn stored_asset(id: &str, track: &Track, path: &std::path::Path) -> LocalAsset {
        LocalAsset {
            id: id.into(),
            recording_id: track.id.clone(),
            path: path.to_string_lossy().into_owned(),
            hash: format!("hash-{id}"),
            source_codec: "flac".into(),
            final_codec: "flac".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: Some(48_000),
            channels: Some(2),
            bit_depth: Some(24),
            duration_seconds: Some(210.0),
            size_bytes: Some(1024),
            bitrate_origin: Some("stream".into()),
            processing: "managed copy".into(),
            track: track.clone(),
        }
    }

    #[tokio::test]
    async fn downloaded_portable_source_uses_local_asset_before_reviewed_online_binding() {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(&directory.path().join("portable-local.sqlite")).unwrap());
        let mut settings = store.settings().unwrap();
        settings.preferred_streaming_source = "youtube".into();
        settings.streaming_fallback_enabled = false;
        store.save_settings(&settings).unwrap();
        let connections = Arc::new(crate::connections::ConnectionManager::new(store.clone()));
        let acquisition = AcquisitionManager::new_for_playback_test(store.clone(), connections);
        let path = directory.path().join("download.flac");
        std::fs::write(&path, b"registered local audio").unwrap();
        let track = Track {
            id: "spotify:portable-local".into(),
            provider: "spotify".into(),
            provider_id: "portable-local".into(),
            source_url: "https://open.spotify.com/track/portable-local".into(),
            artist: "Artist".into(),
            title: "Downloaded recording".into(),
            local_path: Some(path.to_string_lossy().into_owned()),
            provenance: json!({"portablePlaybackSource": {
                "provider": "monochrome", "sourceId": "reviewed", "matchingLevel": "exact", "sourceHash": "a".repeat(64),
            }}),
            ..Track::default()
        };
        store.save_track(&track).unwrap();
        store
            .save_asset(&stored_asset("portable-local", &track, &path))
            .unwrap();
        let (_sender, cancel) = watch::channel(false);
        let local = resolve(&store, &acquisition, &track, None, cancel.clone())
            .await
            .unwrap();
        assert_eq!(local.source.input, path.to_string_lossy());
        assert!(local.candidate.is_none());
        let selected = Candidate {
            provider: "youtube".into(),
            id: "youtube:audition".into(),
            url: "not a source URL".into(),
            title: "Selected audition".into(),
            ..Candidate::default()
        };
        let saved_before_audition = store.get_track(&track.id).unwrap().unwrap();
        let request = selected_preview_track(&track, &selected);
        assert_eq!(request.id, track.id);
        assert_eq!(request.title, track.title);
        assert_eq!(request.provenance, track.provenance);
        assert!(request.local_path.is_none());
        let audition = resolve(
            &store,
            &acquisition,
            &request,
            Some(selected),
            cancel.clone(),
        )
        .await;
        assert!(
            audition.is_err(),
            "An unavailable selected audition must not play the registered download"
        );
        let saved = store.get_track(&track.id).unwrap().unwrap();
        assert_eq!(
            serde_json::to_value(saved).unwrap(),
            serde_json::to_value(saved_before_audition).unwrap()
        );
        // The reviewed provider is disabled. Local playback must still succeed,
        // but losing that file must not authorize a different online recording.
        std::fs::remove_file(&path).unwrap();
        let failure = resolve(&store, &acquisition, &track, None, cancel)
            .await
            .err()
            .unwrap();
        assert_eq!(
            failure,
            "The reviewed portable playback provider is no longer configured"
        );
    }

    #[tokio::test]
    async fn mi_gente_uses_deleted_assets_duration_in_first_identity_check() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(&directory.path().join("mi-gente.sqlite")).unwrap();
        let track = Track {
            id: "import:mi-gente".into(),
            provider: "import".into(),
            provider_id: "mi-gente".into(),
            artist: "UNIBÄL".into(),
            title: "Mi Gente (Extended Mix)".into(),
            version: Some("Extended Mix".into()),
            ..Track::default()
        };
        store.save_track(&track).unwrap();
        let missing = directory.path().join("mi-gente.flac");
        let mut asset = stored_asset("mi-gente-asset", &track, &missing);
        asset.duration_seconds = Some(306.9);
        store.save_asset(&asset).unwrap();

        let verification_store = &store;
        resolve_after_local_preflight(&store, &track, false, |prepared| async move {
            assert_eq!(prepared.duration_seconds, Some(306.9));
            assert_eq!(prepared.provenance["durationSource"], "asset");
            assert!(prepared.local_path.is_none());
            let candidate_id = "424242";
            let source_title = "Mi Gente (Extended Mix)";
            let artist_metadata = json!({"provider":"soundcloud","uploader":"UNIBÄL","track":source_title,"artist":"UNIBÄL"});
            let candidate = Candidate {
                provider: "soundcloud".into(),
                id: format!("soundcloud:{candidate_id}"),
                url: "https://soundcloud.com/cekuji/mi-gente-extended-mix".into(),
                title: source_title.into(),
                uploader: Some("UNIBÄL".into()),
                source_metadata: Some(artist_metadata.clone()),
                ..Candidate::default()
            };
            let audio = acquisition::PreviewAudio {
                url: "https://fixture.invalid/audio".into(),
                mime_type: "audio/mpeg".into(),
                codec: None, bitrate_kbps: None,
                duration_seconds: Some(306.9),
                source_metadata: Some(artist_metadata),
                resolved_title: Some(source_title.into()),
                resolved_provider_id: Some(candidate_id.into()),
                chapters: None,
                selected_format_id: None,
                selected_format_has_video: false,
                expected_content_length: None,
                provider_session: None,
                headers: vec![],
            };
            let settings = Settings::default();
            let aliases = crate::artist_credit_aliases::cached_verified_playback_artist_aliases(
                verification_store,
                &prepared,
            );
            let verify = |track: &Track, audio: &acquisition::PreviewAudio| {
                verify_with_playback_alias_context_traced(
                    track,
                    &aliases,
                    &mut candidate.clone(),
                    audio,
                    true,
                    settings.matching_level,
                    verification_store,
                    settings.flexible_matching,
                    None,
                )
            };
            let mut wrong = audio.clone();
            wrong.resolved_title = Some("Mi Gente (Radio Edit)".into());
            wrong.source_metadata.as_mut().unwrap()["track"] = json!("Mi Gente (Radio Edit)");
            assert!(verify(&prepared, &wrong).is_none());
            let mut without_duration = prepared.clone();
            without_duration.duration_seconds = None;
            assert!(verify(&without_duration, &audio).is_none());
            assert!(verify(&prepared, &audio).is_some());
            Ok(())
        }).await.unwrap();
    }

    #[tokio::test]
    async fn deleted_lamomali_download_tries_its_recorded_acquisition_before_the_link() {
        use std::sync::atomic::Ordering;

        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(&directory.path().join("lamomali.sqlite")).unwrap());
        let track = Track {
            id: "catalog:lamomali".into(),
            provider: "catalog".into(),
            provider_id: "lamomali".into(),
            title: "Il neige à Bamako".into(),
            artist: "Lamomali".into(),
            duration_seconds: Some(193.6),
            source_url: "https://www.youtube.com/watch?v=rpCswezRrLs".into(),
            ..Track::default()
        };
        store.save_track(&track).unwrap();
        let path = directory.path().join("lamomali.flac");
        std::fs::write(&path, b"download fixture").unwrap();
        let mut asset = stored_asset("lamomali-asset", &track, &path);
        asset.track.provenance = json!({"acquisition": {
            "provider": "youtube", "id": "youtube:2OY1SiTm6Kc",
            "url": "https://www.youtube.com/watch?v=2OY1SiTm6Kc"
        }});
        store.save_asset(&asset).unwrap();
        let queued = store.get_track(&track.id).unwrap().unwrap();
        assert!(recorded_acquisition_candidate(&queued, &[], true).is_none());
        std::fs::remove_file(&path).unwrap();

        let prepared = reconcile_stale_local_asset(&store, &queued, false).unwrap();
        let candidate = recorded_acquisition_candidate(&prepared, &[], true).unwrap();
        assert_eq!(candidate.id, "youtube:2OY1SiTm6Kc");
        assert_eq!(
            linked_candidate(&prepared).unwrap().id,
            "youtube:rpCswezRrLs"
        );
        let excluded = failed_with_excluded_candidate(&[], &candidate);
        assert!(recorded_acquisition_candidate(&prepared, &excluded, true).is_none());
        let mut wrong_locator = prepared.clone();
        wrong_locator.provenance["acquisition"]["url"] = json!(track.source_url);
        assert!(recorded_acquisition_candidate(&wrong_locator, &[], true).is_none());

        let deadline = PlaybackDeadline::after(Duration::from_secs(20));
        let first_deadline = recorded_acquisition_deadline(deadline);
        let mut fixture = Arc::new(acquisition::RecoveryAcquisitionFixture {
            audio: acquisition::PreviewAudio {
                url: "https://fixture.invalid/audio".into(),
                mime_type: "audio/webm".into(),
                codec: None,
                bitrate_kbps: None,
                duration_seconds: Some(193.6),
                source_metadata: Some(json!({"provider":"youtube", "artist":"Different artist"})),
                resolved_title: Some("Different recording".into()),
                resolved_provider_id: Some("2OY1SiTm6Kc".into()),
                chapters: None,
                selected_format_id: None,
                selected_format_has_video: false,
                expected_content_length: None,
                provider_session: None,
                headers: vec![],
            },
            roles: None,
            request: track,
            deadline: deadline.instant(),
            allow_earlier_deadline: true,
            role_reads: Default::default(),
            extractions: Default::default(),
            validations: Default::default(),
            hold_extraction: true,
            extraction_started: Default::default(),
        });
        let connections = Arc::new(crate::connections::ConnectionManager::new(store.clone()));
        let manager = AcquisitionManager::new_for_playback_test(store.clone(), connections)
            .with_recovery_fixture_for_test(fixture.clone());
        let (_tx, cancel) = watch::channel(false);
        let trace = SourceTrace::new(None, None, None);
        {
            let resolution = Box::pin(resolve_inner(
                &store,
                &manager,
                &queued,
                None,
                cancel.clone(),
                &trace,
                &[],
                deadline,
                2,
                false,
            ));
            tokio::select! {
                biased;
                _ = fixture.extraction_started.notified() => {},
                result = resolution => panic!("resolved before the recorded candidate was tried: {}", result.is_ok()),
            }
        }
        let attempts = trace.attempted_sources.lock().unwrap();
        assert_eq!(attempts.first().unwrap().id, candidate.id);
        drop(attempts);
        assert_eq!(fixture.extractions.load(Ordering::SeqCst), 1);
        assert_eq!(fixture.validations.load(Ordering::SeqCst), 0);

        // Let that same I/O boundary return audio with the correct provider ID
        // but contradictory recording metadata. The serial branch must reject
        // before validating transport, even though the locator is exact.
        drop(manager);
        Arc::get_mut(&mut fixture).unwrap().hold_extraction = false;
        let connections = Arc::new(crate::connections::ConnectionManager::new(store.clone()));
        let manager = AcquisitionManager::new_for_playback_test(store.clone(), connections)
            .with_recovery_fixture_for_test(fixture.clone());
        let mut trace = SourceTrace::new(None, None, None);
        trace.recorded_acquisition_attempt = true;
        let pass = AliasResolutionPass::default();
        let result = Box::pin(resolve_serial(
            &store,
            &manager,
            &prepared,
            Some(candidate),
            cancel,
            Settings::default(),
            &trace,
            &[],
            first_deadline,
            1,
            &pass,
        ))
        .await;
        assert!(result.is_err());
        assert_eq!(fixture.extractions.load(Ordering::SeqCst), 2);
        assert_eq!(fixture.validations.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn hung_recorded_source_leaves_time_for_verified_fallback() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(&directory.path().join("s4-fallback.sqlite")).unwrap();
        let track = Track {
            id: "import:mi-gente".into(),
            provider: "import".into(),
            provider_id: "mi-gente".into(),
            artist: "UNIBÄL".into(),
            title: "Mi Gente (Extended Mix)".into(),
            version: Some("Extended Mix".into()),
            duration_seconds: Some(306.9),
            ..Track::default()
        };
        let metadata = json!({"provider":"soundcloud","uploader":"UNIBÄL",
            "track":track.title,"artist":"UNIBÄL"});
        let mut candidate = Candidate {
            id: "soundcloud:424242".into(),
            provider: "soundcloud".into(),
            url: "https://soundcloud.com/cekuji/mi-gente-extended-mix".into(),
            title: track.title.clone(),
            source_metadata: Some(metadata.clone()),
            ..Candidate::default()
        };
        let audio = acquisition::PreviewAudio {
            url: "https://fixture.invalid/audio".into(),
            mime_type: "audio/mpeg".into(),
            codec: None,
            bitrate_kbps: None,
            duration_seconds: track.duration_seconds,
            source_metadata: Some(metadata),
            resolved_title: Some(track.title.clone()),
            resolved_provider_id: Some("424242".into()),
            chapters: None,
            selected_format_id: None,
            selected_format_has_video: false,
            expected_content_length: None,
            provider_session: None,
            headers: vec![],
        };
        let settings = Settings::default();
        let aliases = crate::artist_credit_aliases::VerifiedPlaybackArtistAliases::default();

        let long_start = tokio::time::Instant::now();
        let long_deadline = PlaybackDeadline::at(long_start + Duration::from_secs(30));
        let capped = recorded_acquisition_deadline(long_deadline);
        assert!(capped.instant() >= long_start + Duration::from_secs(6));
        assert!(capped.remaining() <= Duration::from_secs(6));

        let budget = Duration::from_millis(900);
        let start = tokio::time::Instant::now();
        let deadline = PlaybackDeadline::at(start + budget);
        let first_deadline = recorded_acquisition_deadline(deadline);
        assert!(first_deadline.remaining() <= budget / 3);
        let result: Result<(), String> =
            within_shared_deadline(first_deadline, Box::pin(std::future::pending())).await;
        let error = result.unwrap_err();
        assert_eq!(error, PLAYBACK_DEADLINE_MESSAGE);
        assert!(!implicit_link_error_is_terminal(&error, deadline));

        // This fallback takes longer than the recorded source's entire slot,
        // and still has time to pass the live recording policy.
        let proof = within_shared_deadline(
            deadline,
            Box::pin(async {
                tokio::time::sleep_until(start + budget * 3 / 4).await;
                verify_with_playback_alias_context_traced(
                    &track,
                    &aliases,
                    &mut candidate,
                    &audio,
                    true,
                    settings.matching_level,
                    &store,
                    settings.flexible_matching,
                    None,
                )
                .ok_or_else(|| SOURCE_IDENTITY_REJECTED.to_owned())
            }),
        )
        .await;
        assert!(proof.is_ok());
    }

    #[test]
    fn stale_queued_path_rehydrates_existing_sibling_without_replacing_metadata() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(&directory.path().join("stale-sibling.sqlite")).unwrap();
        let canonical = Track {
            id: "fixture:stale-sibling".into(),
            provider: "fixture".into(),
            provider_id: "stale-sibling".into(),
            artist: "Canonical artist".into(),
            title: "Canonical title".into(),
            duration_seconds: Some(210.0),
            ..Track::default()
        };
        store.save_track(&canonical).unwrap();
        let preferred = directory.path().join("preferred.flac");
        let sibling = directory.path().join("sibling.flac");
        std::fs::write(&preferred, b"preferred").unwrap();
        std::fs::write(&sibling, b"sibling").unwrap();
        let preferred_asset = stored_asset("preferred", &canonical, &preferred);
        let sibling_asset = stored_asset("sibling", &canonical, &sibling);
        store.save_asset(&preferred_asset).unwrap();
        store.save_asset(&sibling_asset).unwrap();
        store
            .set_preferred_track_file(&canonical.id, &preferred_asset.id)
            .unwrap();

        // Playback queued this hydrated listing, then the selected file disappeared.
        let queued = store.get_track(&canonical.id).unwrap().unwrap();
        assert_eq!(
            queued.local_path.as_deref(),
            Some(preferred.to_str().unwrap())
        );
        std::fs::remove_file(&preferred).unwrap();
        let mut incoming = queued;
        incoming.artist = "User-edited artist".into();
        incoming.title = "User-edited title".into();
        incoming.duration_seconds = Some(222.0);

        let prepared = reconcile_stale_local_asset(&store, &incoming, false).unwrap();
        assert_eq!(
            prepared.local_path.as_deref(),
            Some(sibling.to_str().unwrap())
        );
        assert_eq!(prepared.asset_id.as_deref(), Some("sibling"));
        assert_eq!(prepared.artist, "User-edited artist");
        assert_eq!(prepared.title, "User-edited title");
        assert_eq!(prepared.duration_seconds, Some(222.0));
    }

    #[tokio::test]
    async fn missing_local_only_files_never_search_from_queued_or_hydrated_tracks() {
        use std::sync::atomic::{AtomicBool, Ordering};
        for hydrate_after_removal in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let store = Store::open(&directory.path().join("local-source.sqlite")).unwrap();
            let track = Track {
                id: "local:source-audit".into(),
                provider: "local".into(),
                provider_id: "source-audit".into(),
                source_url: "local:source-audit".into(),
                artist: "Artist".into(),
                title: "Local recording".into(),
                ..Track::default()
            };
            store.save_track(&track).unwrap();
            let path = directory.path().join("recording.flac");
            std::fs::write(&path, b"saved recording").unwrap();
            store
                .save_asset(&stored_asset("local-source", &track, &path))
                .unwrap();
            let queued = store.get_track(&track.id).unwrap().unwrap();
            std::fs::remove_file(&path).unwrap();
            let hydrated = if hydrate_after_removal {
                store.get_track(&track.id).unwrap().unwrap()
            } else {
                queued
            };
            let called = std::sync::Arc::new(AtomicBool::new(false));
            let resolver_called = called.clone();
            let result =
                resolve_after_local_preflight(&store, &hydrated, false, move |_| async move {
                    resolver_called.store(true, Ordering::SeqCst);
                    Ok::<_, String>(())
                })
                .await;
            let error = result.unwrap_err();
            assert!(error.starts_with("Local file is missing or has changed"));
            assert!(!called.load(Ordering::SeqCst));
            let classified = crate::playback_failure::classify(&error);
            assert_eq!(
                classified.category,
                crate::playback_failure::FailureCategory::Storage
            );
            assert_eq!(
                classified.scope,
                crate::playback_failure::FailureScope::Global
            );
        }
        // A downloaded chapter may retain a pinned remote parent source even
        // when its local copy disappeared. Preserve that existing route.
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(&directory.path().join("remote-chapter.sqlite")).unwrap();
        let chapter = Track {
            provider: "local".into(),
            source_url: "local:chapter".into(),
            playback_range: Some(crate::models::PlaybackRange {
                parent_track_id: "parent".into(),
                chapter_id: "chapter".into(),
                source_url: "https://example.invalid/parent".into(),
                start_time: 12.0,
                end_time: 48.0,
                parent_title: "Parent".into(),
                parent_duration_seconds: Some(180.0),
            }),
            ..Track::default()
        };
        let source = resolve_after_local_preflight(&store, &chapter, true, |track| async move {
            Ok(track.playback_range.unwrap().source_url)
        })
        .await
        .unwrap();
        assert_eq!(source, "https://example.invalid/parent");
    }

    #[tokio::test]
    async fn soulseek_search_result_requires_download_and_adopts_the_exact_local_asset() {
        let directory = tempfile::tempdir().unwrap();
        let store =
            std::sync::Arc::new(Store::open(&directory.path().join("soulseek.sqlite")).unwrap());
        let connections =
            std::sync::Arc::new(crate::connections::ConnectionManager::new(store.clone()));
        let acquisition = AcquisitionManager::new_for_playback_test(store.clone(), connections);
        let track = Track {
            id: "slskd:peer-file".into(),
            provider: "slskd".into(),
            provider_id: "peer-file".into(),
            title: "Peer result".into(),
            ..Track::default()
        };
        let (_sender, cancel) = watch::channel(false);
        let failure = resolve(&store, &acquisition, &track, None, cancel.clone())
            .await
            .err();
        assert_eq!(failure.as_deref(), Some(SOULSEEK_DOWNLOAD_REQUIRED));
        store.save_track(&track).unwrap();
        let path = directory.path().join("peer.flac");
        std::fs::write(&path, b"registered peer audio").unwrap();
        store
            .save_asset(&stored_asset("peer", &track, &path))
            .unwrap();
        let source = resolve(&store, &acquisition, &track, None, cancel)
            .await
            .unwrap();
        assert_eq!(source.source.input, path.to_string_lossy());
    }

    #[tokio::test]
    async fn stale_path_with_no_remaining_asset_reaches_the_existing_resolver_and_its_error() {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(&directory.path().join("stale-no-assets.sqlite")).unwrap();
        let canonical = Track {
            id: "fixture:stale-no-assets".into(),
            provider: "fixture".into(),
            provider_id: "stale-no-assets".into(),
            artist: "Artist".into(),
            title: "Title".into(),
            ..Track::default()
        };
        store.save_track(&canonical).unwrap();
        let stale_path = directory.path().join("removed.flac");
        std::fs::write(&stale_path, b"queued asset").unwrap();
        let asset = stored_asset("removed", &canonical, &stale_path);
        store.save_asset(&asset).unwrap();
        let queued = store.get_track(&canonical.id).unwrap().unwrap();
        std::fs::remove_file(&stale_path).unwrap();
        let continued = Arc::new(AtomicBool::new(false));
        let continued_in_resolver = continued.clone();

        let result =
            resolve_after_local_preflight(&store, &queued, false, move |track| async move {
                assert_eq!(track.local_path, None);
                assert_eq!(track.asset_id, None);
                assert_eq!(track.local_availability, "missing");
                assert!(!source_resolution_is_pinned(
                    &track,
                    false,
                    &Settings::default(),
                    true
                ));
                // The ordinary configured source policy remains available after stale local
                // fields are cleared; this continuation stands in for that resolver boundary.
                assert!(!crate::source_fallback::provider_order(
                    "youtube",
                    true,
                    &["soundcloud".into()],
                    false,
                )
                .is_empty());
                continued_in_resolver.store(true, Ordering::SeqCst);
                Err::<(), String>("No playable audio match was found for Artist — Title".into())
            })
            .await;

        assert!(continued.load(Ordering::SeqCst));
        assert_eq!(
            result.unwrap_err(),
            "No playable audio match was found for Artist — Title"
        );
    }

    #[test]
    fn stale_path_reconciliation_preserves_chapter_and_explicit_source_pins() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(&directory.path().join("stale-pinned.sqlite")).unwrap();
        let stale_path = directory.path().join("chapter-removed.flac");
        std::fs::write(&stale_path, b"queued chapter source").unwrap();
        let chapter = Track {
            id: "fixture:chapter".into(),
            provider: "fixture".into(),
            provider_id: "chapter".into(),
            local_path: Some(stale_path.to_string_lossy().into_owned()),
            playback_range: Some(crate::models::PlaybackRange {
                parent_track_id: "fixture:parent".into(),
                chapter_id: "chapter-1".into(),
                source_url: "https://example.invalid/chapter".into(),
                start_time: 12.0,
                end_time: 48.0,
                parent_title: "Parent".into(),
                parent_duration_seconds: Some(180.0),
            }),
            ..Track::default()
        };
        std::fs::remove_file(&stale_path).unwrap();
        let preserved = reconcile_stale_local_asset(&store, &chapter, false).unwrap();
        assert_eq!(preserved.local_path, chapter.local_path);
        assert_eq!(preserved.playback_range, chapter.playback_range);

        let ordinary = without_stale_local_asset(&Track {
            local_path: chapter.local_path.clone(),
            ..Track::default()
        });
        let settings = Settings::default();
        assert!(!source_resolution_is_pinned(
            &ordinary, false, &settings, true
        ));
        assert!(source_resolution_is_pinned(
            &ordinary, true, &settings, true
        ));
        let direct = Track {
            provider: "youtube".into(),
            ..ordinary
        };
        assert!(!source_resolution_is_pinned(
            &direct, false, &settings, false
        ));
    }

    #[test]
    fn local_failure_bypass_is_request_scoped_and_respects_source_locks() {
        let settings = Settings::default();
        let track = Track {
            id: "spotify:track:fixture".into(),
            provider: "spotify".into(),
            source_url: "https://open.spotify.com/track/fixture".into(),
            local_path: Some("/registered/invalid.wav".into()),
            asset_id: Some("asset".into()),
            local_availability: "available".into(),
            ..Track::default()
        };
        assert!(can_bypass_failed_local(&track, false, &settings));
        let mut resolver_selected_local = track.clone();
        resolver_selected_local.local_path = None;
        resolver_selected_local.asset_id = None;
        assert!(can_bypass_failed_local(
            &resolver_selected_local,
            false,
            &settings
        ));
        resolver_selected_local.provider = "local".into();
        assert!(!can_bypass_failed_local(
            &resolver_selected_local,
            false,
            &settings
        ));
        let remote_request = without_stale_local_asset(&track);
        assert!(remote_request.local_path.is_none());
        assert!(remote_request.asset_id.is_none());
        assert_eq!(track.local_path.as_deref(), Some("/registered/invalid.wav"));
        assert_eq!(track.asset_id.as_deref(), Some("asset"));
        assert!(!can_bypass_failed_local(&track, true, &settings));
        for provider in ["local", "slsk", "upload"] {
            let mut locked = track.clone();
            locked.provider = provider.into();
            assert!(!can_bypass_failed_local(&locked, false, &settings));
        }
        let mut locked = track.clone();
        locked.provenance = json!({"explicitSourceLock":true});
        assert!(!can_bypass_failed_local(&locked, false, &settings));
        locked.provenance = json!({"portablePlaybackSource":{}});
        assert!(!can_bypass_failed_local(&locked, false, &settings));
    }

    #[tokio::test]
    async fn bypassed_bad_existing_local_file_reaches_remote_preflight_without_deleting_it() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(&directory.path().join("bad-local.sqlite")).unwrap();
        let path = directory.path().join("bad.wav");
        std::fs::write(&path, b"not an audio file").unwrap();
        let track = Track {
            id: "spotify:track:fixture".into(),
            provider: "spotify".into(),
            source_url: "https://open.spotify.com/track/fixture".into(),
            local_path: Some(path.to_string_lossy().into_owned()),
            ..Track::default()
        };
        assert!(can_bypass_failed_local(&track, false, &Settings::default()));
        let request = without_stale_local_asset(&track);
        let branch =
            resolve_after_local_preflight(&store, &request, false, |prepared| async move {
                assert!(prepared.local_path.is_none());
                Ok::<_, String>(prepared.source_url)
            })
            .await
            .unwrap();
        assert_eq!(branch, track.source_url);
        assert_eq!(std::fs::read(path).unwrap(), b"not an audio file");
    }

    #[tokio::test]
    async fn unregistered_stale_path_with_selected_source_continues_to_explicit_resolver() {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(&directory.path().join("unregistered-explicit.sqlite")).unwrap();
        let path = directory.path().join("unregistered-removed.flac");
        std::fs::write(&path, b"queued source").unwrap();
        let incoming = Track {
            id: "fixture:unregistered-explicit".into(),
            local_path: Some(path.to_string_lossy().into_owned()),
            ..Track::default()
        };
        std::fs::remove_file(path).unwrap();
        let continued = Arc::new(AtomicBool::new(false));
        let continued_in_resolver = continued.clone();
        let result =
            resolve_after_local_preflight(&store, &incoming, true, move |track| async move {
                assert_eq!(track.local_path, None);
                assert!(source_resolution_is_pinned(
                    &track,
                    true,
                    &Settings::default(),
                    true
                ));
                continued_in_resolver.store(true, Ordering::SeqCst);
                Err::<(), String>("Selected source could not be resolved".into())
            })
            .await;
        assert!(continued.load(Ordering::SeqCst));
        assert_eq!(result.unwrap_err(), "Selected source could not be resolved");
    }

    #[tokio::test]
    async fn closed_false_watch_does_not_cancel_the_actual_resolver() {
        let directory = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(
            Store::open(&directory.path().join("closed-watch.sqlite")).unwrap(),
        );
        let connections =
            std::sync::Arc::new(crate::connections::ConnectionManager::new(store.clone()));
        let acquisition = AcquisitionManager::new_for_playback_test(store.clone(), connections);
        let track = Track {
            id: "closed-watch".into(),
            local_path: Some(
                directory
                    .path()
                    .join("unregistered.wav")
                    .to_string_lossy()
                    .into(),
            ),
            ..Track::default()
        };
        let (sender, cancel) = watch::channel(false);
        drop(sender);
        let error = resolve(&store, &acquisition, &track, None, cancel)
            .await
            .err()
            .unwrap();
        assert_eq!(
            error, "Downloaded audio file is missing",
            "closure must not mask the actual source result"
        );
    }

    #[tokio::test]
    async fn closed_watch_retaining_true_still_cancels_the_actual_resolver() {
        let directory = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(
            Store::open(&directory.path().join("cancelled-watch.sqlite")).unwrap(),
        );
        let connections =
            std::sync::Arc::new(crate::connections::ConnectionManager::new(store.clone()));
        let acquisition = AcquisitionManager::new_for_playback_test(store.clone(), connections);
        let track = Track {
            local_path: Some("unregistered.wav".into()),
            ..Track::default()
        };
        let (sender, cancel) = watch::channel(false);
        sender.send_replace(true);
        drop(sender);
        assert_eq!(
            resolve(&store, &acquisition, &track, None, cancel)
                .await
                .err()
                .unwrap(),
            "Cancelled"
        );
    }

    #[tokio::test]
    async fn playback_resolution_deadline_covers_the_complete_nested_operation() {
        struct DropFlag(std::sync::Arc<std::sync::atomic::AtomicBool>);
        impl Drop for DropFlag {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let dropped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let future_dropped = dropped.clone();
        let result = within_deadline(
            Duration::from_millis(10),
            Box::pin(async {
                let _drop_flag = DropFlag(future_dropped);
                tokio::time::sleep(Duration::from_secs(60)).await;
                Ok::<_, String>(())
            }),
        )
        .await;
        assert_eq!(result.unwrap_err(), PLAYBACK_DEADLINE_MESSAGE);
        assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn actual_resolver_future_is_bounded_and_polls_on_small_stack() {
        const CHILD: &str = "BURRATA_SMALL_STACK_RESOLVER_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "playback_sources::tests::actual_resolver_future_is_bounded_and_polls_on_small_stack",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .status()
                .unwrap();
            assert!(
                status.success(),
                "resolver stack regression subprocess failed: {status}"
            );
            return;
        }

        let directory = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(
            Store::open(&directory.path().join("resolver-small-stack.sqlite")).unwrap(),
        );
        let connections =
            std::sync::Arc::new(crate::connections::ConnectionManager::new(store.clone()));
        let acquisition = crate::acquisition::AcquisitionManager::new_for_playback_test(
            store.clone(),
            connections,
        );
        let track = Track {
            id: "spotify:resolver-stack-test".into(),
            local_path: Some(
                directory
                    .path()
                    .join("not-registered.wav")
                    .to_string_lossy()
                    .into(),
            ),
            ..Track::default()
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(move || {
                runtime.block_on(async move {
                    let (_cancel_sender, cancel) = watch::channel(false);
                    let future = resolve(&store, &acquisition, &track, None, cancel);
                    let inline_size = std::mem::size_of_val(&future);
                    assert!(
                        inline_size <= 4096,
                        "top-level resolver future inline size is {inline_size} bytes"
                    );
                    match future.await {
                        Ok(_) => panic!("missing local asset unexpectedly resolved"),
                        Err(error) => assert_eq!(error, "Downloaded audio file is missing"),
                    }
                })
            })
            .unwrap()
            .join()
            .expect("actual playback resolver must fit a 512-KiB stack");
    }

    #[tokio::test]
    async fn known_empty_chapters_do_not_start_another_extractor() {
        let candidate = Candidate {
            chapters: Some(vec![]),
            ..Candidate::default()
        };
        let settings = Settings {
            yt_dlp_path: "/missing-extractor-must-not-run".into(),
            ..Settings::default()
        };
        let (_sender, cancel) = watch::channel(false);
        let result =
            enrich_candidate_chapters(&Track::default(), candidate, &settings, cancel).await;
        assert!(result.unwrap().chapters.unwrap().is_empty());
    }

    #[test]
    fn resolved_sasa_identity_accepts_exact_main_version_and_rejects_radio_edit() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/playback/sasa-metadata-shapes.json"
        ))
        .unwrap();
        let row = &fixture["shapes"][1];
        let track = Track {
            id: "import:sasa".into(),
            artist: row["artist"].as_str().unwrap().into(),
            title: row["title"].as_str().unwrap().into(),
            version: None,
            duration_seconds: None,
            provenance: json!({"sourceKind":"import"}),
            ..Track::default()
        };
        let candidate = || Candidate {
            id: "youtube:abcdefghijk".into(),
            provider: "youtube".into(),
            title: "search title is replaced by extractor".into(),
            confidence: "review".into(),
            duration_seconds: Some(281.0),
            ..Candidate::default()
        };
        let audio = |title: &str| acquisition::PreviewAudio {
            url: "https://cdn.example/audio".into(),
            mime_type: "audio/mp4".into(),
            codec: None,
            bitrate_kbps: None,
            duration_seconds: Some(281.0),
            source_metadata: None,
            resolved_title: Some(title.into()),
            resolved_provider_id: Some("abcdefghijk".into()),
            chapters: None,
            selected_format_id: None,
            selected_format_has_video: false,
            expected_content_length: None,
            provider_session: None,
            headers: vec![],
        };

        let mut exact = candidate();
        assert!(accept_resolved_identity(
            &track,
            &mut exact,
            &audio("Timmy Regisford - Sasa (Main Version)"),
            true
        ));
        let mut wrong = candidate();
        assert!(!accept_resolved_identity(
            &track,
            &mut wrong,
            &audio("Timmy Regisford - Sasa (Radio Edit)"),
            true
        ));
    }

    #[test]
    fn provisional_candidates_require_resolved_identity_and_keep_known_chapter_state() {
        let track = Track {
            title: "Make Me Sway".into(),
            artist: "Massivedrum, Bruno Rosado".into(),
            duration_seconds: Some(263.),
            ..Track::default()
        };
        let mut candidate = Candidate {
            title: "Make Me Sway".into(),
            provider: "youtube".into(),
            uploader: Some("Massivedrum - Topic".into()),
            duration_seconds: Some(263.),
            confidence: "low".into(),
            ..Candidate::default()
        };
        let audio = acquisition::PreviewAudio {
            url: String::new(),
            mime_type: "audio/mp4".into(),
            codec: None,
            bitrate_kbps: None,
            duration_seconds: Some(263.),
            source_metadata: None,
            resolved_title: None,
            resolved_provider_id: None,
            chapters: Some(vec![]),
            selected_format_id: None,
            selected_format_has_video: false,
            expected_content_length: None,
            provider_session: None,
            headers: vec![],
        };
        assert!(!accept_resolved_identity(
            &track,
            &mut candidate,
            &audio,
            true
        ));
        assert_eq!(candidate.chapters.as_ref().map(Vec::len), Some(0));
        assert!(accept_resolved_identity(
            &track,
            &mut candidate,
            &audio,
            false
        ));
    }

    #[test]
    fn duration_enrichment_preserves_radio_song_without_isrc_and_gates_discogs_locks() {
        let settings = Settings::default();
        let radio = Track {
            provider: "radio_song".into(),
            duration_seconds: None,
            isrc: None,
            ..Track::default()
        };
        assert!(should_prepare_catalog_duration(&radio, false, &settings));
        assert!(!should_prepare_catalog_duration(&radio, true, &settings));
        let mut imported = Track {
            provider: "import".into(),
            title: "How Far (Chalé)".into(),
            artist: "SOLTO (FR), BELLIL BROTHERS".into(),
            ..Track::default()
        };
        assert!(should_prepare_catalog_duration(&imported, false, &settings));
        assert!(!should_prepare_catalog_duration(&imported, true, &settings));
        imported.provenance = json!({"manualFields":{"durationSeconds":true}});
        assert!(!should_prepare_catalog_duration(
            &imported, false, &settings
        ));
        imported.provenance = json!({});
        imported.duration_seconds = Some(334.0);
        assert!(!should_prepare_catalog_duration(
            &imported, false, &settings
        ));

        let discogs = Track {
            provider: "catalog".into(),
            provenance: json!({"catalogProvider":"discogs","sourceKind":"catalog"}),
            ..Track::default()
        };
        assert!(should_prepare_catalog_duration(&discogs, false, &settings));
        let mut local = discogs.clone();
        local.local_path = Some("local.wav".into());
        assert!(!should_prepare_catalog_duration(&local, false, &settings));
        let mut range = discogs;
        range.playback_range = Some(crate::models::PlaybackRange {
            parent_track_id: "parent".into(),
            chapter_id: "chapter".into(),
            source_url: String::new(),
            start_time: 0.0,
            end_time: 1.0,
            parent_title: "parent".into(),
            parent_duration_seconds: None,
        });
        assert!(!should_prepare_catalog_duration(&range, false, &settings));
    }

    #[test]
    fn automatic_youtube_music_album_rejects_fresh_conflicting_performance() {
        let mut track = Track {
            id: "youtube:-NBS1lI3U4E".into(),
            provider: "youtube".into(),
            provider_id: "-NBS1lI3U4E".into(),
            source_url: "https://www.youtube.com/watch?v=-NBS1lI3U4E".into(),
            title: "Tres Hermanos (feat. Dan Auerbach)".into(),
            album: Some("El Bueno Y El Malo".into()),
            provenance: json!({"catalogProvider":"youtube-music", "albumBrowseId":"MPREb_test"}),
            ..Track::default()
        };
        assert!(youtube_music_automatic_version_conflict(
            &track,
            false,
            Some("Tres Hermanos (En Vivo en Los Angeles)")
        ));
        assert!(!youtube_music_automatic_version_conflict(
            &track,
            false,
            Some("Tres Hermanos (feat. Dan Auerbach)")
        ));
        assert!(!youtube_music_automatic_version_conflict(
            &track,
            true,
            Some("Tres Hermanos (En Vivo en Los Angeles)")
        ));
        track.provenance["userSelectedSource"] = json!(true);
        assert!(!youtube_music_automatic_version_conflict(
            &track,
            false,
            Some("Tres Hermanos (En Vivo en Los Angeles)")
        ));
        track.provenance["userSelectedSource"] = json!(false);
        track.album = Some("2021 THE SHOW LIVE".into());
        assert!(!youtube_music_automatic_version_conflict(
            &track,
            false,
            Some("Tres Hermanos (Live)")
        ));
        track.album = Some("Live at Wembley".into());
        track.title = "Tres Hermanos (Live at Wembley)".into();
        assert!(youtube_music_automatic_version_conflict(
            &track,
            false,
            Some("Hermanos Gutiérrez - Tres Hermanos (Live at Tokyo)")
        ));
        assert!(!youtube_music_automatic_version_conflict(
            &track,
            false,
            Some("Hermanos Gutiérrez - Tres Hermanos (Live)")
        ));
        assert!(youtube_music_fallback_error(SOURCE_IDENTITY_REJECTED));
    }

    #[test]
    fn youtube_music_policy_alternatives_require_opt_in_and_recording_proof() {
        use crate::recording_match::{
            AlternativeKind, Comparison, MatchAction, MatchAssessment, MatchDimensions,
            MatchRelationship, ProofStrength,
        };
        let mut assessment = MatchAssessment {
            relationship: MatchRelationship::Alternative,
            action: MatchAction::Accept,
            alternative_kind: Some(AlternativeKind::Performance),
            reasons: vec![],
            proof_strength: ProofStrength::RecordingIdentifier,
            evidence: None,
            dimensions: MatchDimensions {
                title: Comparison::Agree,
                artists: Comparison::Agree,
                guests: Comparison::Unknown,
                version: Comparison::Conflict,
                runtime: Comparison::Agree,
                isrc: Comparison::Unknown,
                work: Comparison::Unknown,
            },
        };
        let mut settings = Settings::default();
        settings.matching_level = crate::recording_match::MatchLevel::Flexible;
        assert!(!youtube_music_policy_assessment_allowed(
            &assessment,
            &settings
        ));
        settings.flexible_matching.allow_other_performances = true;
        assert!(youtube_music_policy_assessment_allowed(
            &assessment,
            &settings
        ));
        assessment.proof_strength = ProofStrength::MetadataOnly;
        assert!(!youtube_music_policy_assessment_allowed(
            &assessment,
            &settings
        ));
        assessment.proof_strength = ProofStrength::RecordingIdentifier;
        settings.matching_level = crate::recording_match::MatchLevel::Balanced;
        assert!(!youtube_music_policy_assessment_allowed(
            &assessment,
            &settings
        ));
    }

    #[test]
    fn lastfm_isrc_overlay_preserves_manual_and_conflicting_values() {
        let artist = "01234567-89ab-cdef-0123-456789abcdef";
        let recording = "11234567-89ab-cdef-0123-456789abcdef";
        let original = Track {
            provider: "lastfm".into(),
            provider_id: "row".into(),
            title: "Song".into(),
            artist: "Artist".into(),
            provenance: json!({"artistRef":{"provider":"musicbrainz","id":artist}}),
            ..Track::default()
        };
        let mut fresh = original.clone();
        fresh.provenance["playbackLastfmMusicBrainzProof"] = json!({"provider":"musicbrainz","verified":true,
            "artistMbid":artist,"recordingMbid":recording,"isrc":"USC4R2218190",
            "isrcAuthority":"musicbrainz-exact-recording", "album":"El Bueno Y El Malo", "durationSeconds":201.0});
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        crate::artists::cache_lastfm_recording_proof(
            &store,
            &original,
            &fresh.provenance["playbackLastfmMusicBrainzProof"],
        )
        .unwrap();
        let enriched = refreshed_request_track(&original, &fresh, Some(&store)).unwrap();
        assert_eq!(
            crate::isrc_crosswalk::request_isrc(&enriched).as_deref(),
            Some("USC4R2218190")
        );
        assert!(crosswalk_album_compatible(&enriched, "El Bueno Y El Malo"));
        assert!(!crosswalk_album_compatible(
            &enriched,
            "En Vivo en Los Angeles"
        ));
        assert_eq!(original.album, None);
        assert_eq!(original.isrc, None);
        let mut manual = original.clone();
        manual.provenance["manualFields"] = json!({"isrc":true});
        assert!(refreshed_request_track(&manual, &fresh, Some(&store))
            .unwrap()
            .isrc
            .is_none());
        let mut conflict = original.clone();
        conflict.isrc = Some("USABC1234567".into());
        assert_eq!(
            refreshed_request_track(&conflict, &fresh, Some(&store))
                .unwrap()
                .isrc
                .as_deref(),
            Some("USABC1234567")
        );
    }

    #[test]
    fn lastfm_non_musicbrainz_overlay_requires_exact_original_artist_relation() {
        let artist = "e9aed5e5-ed35-4244-872e-194862290295";
        let recording = "510eaf7a-2c68-4e06-8154-108e88ed0b17";
        let spotify_id = "0123456789012345678901";
        let original = Track {
            provider: "lastfm".into(),
            provider_id: "row".into(),
            title: "Song".into(),
            artist: "Artist".into(),
            provenance: json!({"artistRef":{"provider":"spotify","id":spotify_id}}),
            ..Track::default()
        };
        let mut fresh = original.clone();
        fresh.provenance["playbackLastfmMusicBrainzProof"] = json!({
            "provider":"musicbrainz","verified":true,"artistMbid":artist,"recordingMbid":recording,
            "isrc":"USC4R2218190","isrcAuthority":"musicbrainz-exact-recording",
            "album":"Album","durationSeconds":201.0,
            "artistCredit":[{"name":"Artist","artist":{"id":artist}}],
            "artistIdentity":{"artistRef":{"provider":"spotify","id":spotify_id},
                "relationshipUrl":"https://open.spotify.com/artist/0123456789012345678901"}
        });
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        let proof = &fresh.provenance["playbackLastfmMusicBrainzProof"];
        let forged = refreshed_request_track(&original, &fresh, Some(&store)).unwrap();
        assert!(forged.isrc.is_none());
        assert!(forged.provenance["recordingId"].is_null());
        assert!(!crate::artists::lastfm_artist_proof_matches(
            &store, &fresh, proof
        ));
        let mut incoming = fresh.clone();
        incoming.isrc = Some("US-C4R-22-18190".into());
        incoming.provenance["recordingId"] = json!(recording);
        crate::artists::strip_unverified_lastfm_recording_proof(&store, &mut incoming);
        assert!(crate::isrc_crosswalk::request_isrc(&incoming).is_none());
        assert!(incoming.provenance["recordingId"].is_null());
        crate::catalog_artist_crosswalk::cache_verified_musicbrainz(
            &store,
            &crate::artists::ArtistRef {
                provider: "spotify".into(),
                id: spotify_id.into(),
            },
            artist,
            proof["artistIdentity"]["relationshipUrl"].as_str().unwrap(),
        );
        assert!(!crate::artists::lastfm_artist_proof_matches(
            &store, &fresh, proof
        ));
        crate::artists::cache_lastfm_recording_proof(&store, &original, proof).unwrap();
        let enriched = refreshed_request_track(&original, &fresh, Some(&store)).unwrap();
        assert_eq!(enriched.isrc.as_deref(), Some("USC4R2218190"));
        assert_eq!(enriched.album.as_deref(), Some("Album"));
        assert_eq!(
            enriched.provenance["artistRef"],
            original.provenance["artistRef"]
        );

        let serialized = serde_json::to_string(&enriched).unwrap();
        assert!(serialized.contains("\"durationSeconds\":201.0"));
        let round_trip: Track = serde_json::from_str(
            &serialized.replace("\"durationSeconds\":201.0", "\"durationSeconds\":201"),
        )
        .unwrap();
        let round_trip_proof = &round_trip.provenance["playbackLastfmMusicBrainzProof"];
        assert!(crate::artists::lastfm_artist_proof_matches(
            &store,
            &round_trip,
            round_trip_proof
        ));
        let mut edit = round_trip.clone();
        edit.version = Some("Live".into());
        assert!(!crate::artists::lastfm_artist_proof_matches(
            &store,
            &edit,
            round_trip_proof
        ));
        let mut tampered = round_trip_proof.clone();
        tampered["durationSeconds"] = json!(201.001);
        assert!(!crate::artists::lastfm_artist_proof_matches(
            &store,
            &round_trip,
            &tampered
        ));

        fresh.provenance["playbackLastfmMusicBrainzProof"]["artistIdentity"]["relationshipUrl"] =
            json!("https://open.spotify.com/artist/1123456789012345678901");
        let unverified = refreshed_request_track(&original, &fresh, Some(&store)).unwrap();
        assert!(unverified.isrc.is_none());
        assert!(unverified.album.is_none());
        assert!(unverified.provenance["recordingId"].is_null());
    }

    #[test]
    fn browser_youtube_default_is_recoverable_but_manual_source_is_pinned() {
        let mut settings = Settings::default();
        let track = Track {
            provider: "youtube".into(),
            provider_id: "abcdefghijk".into(),
            source_url: "https://music.youtube.com/watch?v=abcdefghijk".into(),
            artist: "Artist".into(),
            title: "Song".into(),
            provenance: json!({"sourceKind":"playlist","browserImport":true,"captureProvider":"youtube","playbackMode":"source","identity":"unverified browser capture"}),
            ..Track::default()
        };
        assert!(!source_resolution_is_pinned(&track, false, &settings, true));
        let first = implicit_first_candidate(&track, false, &settings, &[])
            .expect("captured link is tried first");
        assert_eq!(first.id, "youtube:abcdefghijk");
        assert!(implicit_first_candidate(
            &track,
            false,
            &settings,
            &[FailedPlaybackCandidate {
                provider: first.provider,
                id: first.id
            }]
        )
        .is_none());
        settings.override_playlist_track_urls = true;
        assert!(overrides_import_url(&track, &settings));
        assert!(implicit_first_candidate(&track, false, &settings, &[]).is_none());
        let mut manual = track.clone();
        manual.provenance["manualFields"] = json!({"playbackMode":true});
        assert!(source_resolution_is_pinned(&manual, false, &settings, true));
        assert!(!overrides_import_url(&manual, &settings));
        let mut selected = track.clone();
        selected.provenance["userSelectedSource"] = json!(true);
        assert!(source_resolution_is_pinned(
            &selected, false, &settings, true
        ));
        assert!(!overrides_import_url(&selected, &settings));
        for marker in ["userSelectedSource", "explicitSourceLock"] {
            let mut locked = track.clone();
            locked.provenance[marker] = json!(true);
            assert!(source_resolution_is_pinned(&locked, false, &settings, true));
            assert!(!overrides_import_url(&locked, &settings));
            let linked = linked_candidate_for_resolution(&locked, &[], &settings, true)
                .expect("explicit link retained");
            assert_eq!(linked.id, "youtube:abcdefghijk");
            assert!(linked_candidate_for_resolution(
                &locked,
                &[FailedPlaybackCandidate {
                    provider: linked.provider,
                    id: linked.id
                }],
                &settings,
                true,
            )
            .is_some());
        }
        assert!(source_resolution_is_pinned(&track, true, &settings, true));
        let mut legacy = track;
        legacy.provenance["browserImport"] = json!(false);
        assert!(source_resolution_is_pinned(&legacy, false, &settings, true));
    }

    #[test]
    fn implicit_link_is_attempted_first_and_excluded_after_failure() {
        let settings = Settings::default();
        for (provider, id, url) in [
            (
                "youtube",
                "abcdefghijk",
                "https://www.youtube.com/watch?v=abcdefghijk",
            ),
            ("soundcloud", "12345", "https://soundcloud.com/artist/song"),
            (
                "import",
                "imported",
                "https://www.youtube.com/watch?v=abcdefghijk",
            ),
        ] {
            let track = Track {
                provider: provider.into(),
                provider_id: id.into(),
                source_url: url.into(),
                artist: "Artist".into(),
                title: "Song".into(),
                ..Track::default()
            };
            assert!(
                !source_resolution_is_pinned(&track, false, &settings, true),
                "{provider}"
            );
            let first = implicit_first_candidate(&track, false, &settings, &[])
                .expect("implicit source first");
            assert!(implicit_first_candidate(
                &track,
                false,
                &settings,
                &[FailedPlaybackCandidate {
                    provider: first.provider.clone(),
                    id: first.id.clone()
                }]
            )
            .is_none());
            assert!(implicit_first_candidate(&track, true, &settings, &[]).is_none());
            let mut explicit = track.clone();
            explicit.provenance = json!({"explicitSourceLock":true});
            assert!(source_resolution_is_pinned(
                &explicit, false, &settings, true
            ));
            assert!(implicit_first_candidate(&explicit, false, &settings, &[]).is_none());
            let mut lookup = track.clone();
            lookup.provenance = json!({"playbackMode":"lookup"});
            assert!(implicit_first_candidate(&lookup, false, &settings, &[]).is_none());
        }
    }

    #[test]
    fn failed_audio_search_candidate_recovery_requires_unlocked_lookup_mode() {
        let remembered = Candidate {
            id: "youtube:abcdefghijk".into(),
            provider: "youtube".into(),
            ..Default::default()
        };
        let track = Track {
            provenance: json!({
                "sourceKind":"audioSearch",
                "playbackMode":"lookup",
                "audioCandidate":remembered
            }),
            ..Default::default()
        };
        let failed = [FailedPlaybackCandidate {
            provider: "youtube".into(),
            id: "youtube:abcdefghijk".into(),
        }];
        assert!(failed_unlocked_audio_search_candidate(
            &track, "youtube", &failed
        ));
        assert!(!failed_unlocked_audio_search_candidate(
            &track,
            "youtube",
            &[]
        ));
        assert!(!failed_unlocked_audio_search_candidate(
            &track,
            "soundcloud",
            &failed
        ));

        let mut locked = track.clone();
        locked.provenance["explicitSourceLock"] = json!(true);
        assert!(!failed_unlocked_audio_search_candidate(
            &locked, "youtube", &failed
        ));
        let mut user_selected = track.clone();
        user_selected.provenance["userSelectedSource"] = json!({"provider":"youtube"});
        assert!(!failed_unlocked_audio_search_candidate(
            &user_selected,
            "youtube",
            &failed
        ));
        let mut chapter = track.clone();
        chapter.playback_range = Some(crate::models::PlaybackRange {
            parent_track_id: "parent".into(),
            chapter_id: "chapter-1".into(),
            source_url: "https://www.youtube.com/watch?v=abcdefghijk".into(),
            start_time: 10.0,
            end_time: 20.0,
            parent_title: "Parent song".into(),
            parent_duration_seconds: None,
        });
        assert!(!failed_unlocked_audio_search_candidate(
            &chapter, "youtube", &failed
        ));
        let mut source_mode = track;
        source_mode.provenance["playbackMode"] = json!("source");
        assert!(!failed_unlocked_audio_search_candidate(
            &source_mode,
            "youtube",
            &failed
        ));
    }

    #[test]
    fn implicit_failure_exclusion_survives_alias_retry() {
        let pass = AliasResolutionPass::default();
        let failed = FailedPlaybackCandidate {
            provider: "youtube".into(),
            id: "youtube:abcdefghijk".into(),
        };
        pass.implicit_failed.lock().unwrap().push(failed.clone());
        let candidate = Candidate {
            provider: failed.provider.clone(),
            id: failed.id.clone(),
            ..Candidate::default()
        };
        let retry_failed = pass.implicit_failed.lock().unwrap().clone();
        assert!(eligible_after_webview_failure(vec![candidate], &retry_failed, None, 2).is_empty());
    }

    #[test]
    fn lookup_mode_keeps_uploaded_sources_pinned() {
        let settings = Settings::default();
        for provider in ["youtube", "soundcloud"] {
            for kind in ["upload", "uploaded", "localUpload"] {
                let track = Track {
                    provider: provider.into(),
                    provenance: json!({"playbackMode":"lookup", "sourceKind":kind}),
                    ..Track::default()
                };
                assert!(
                    source_resolution_is_pinned(&track, false, &settings, true),
                    "{provider}: {kind}"
                );
            }
            let ordinary = Track {
                provider: provider.into(),
                provenance: json!({"playbackMode":"lookup", "sourceKind":"audioSearch"}),
                ..Track::default()
            };
            assert!(!source_resolution_is_pinned(
                &ordinary, false, &settings, true
            ));
            assert!(source_resolution_is_pinned(
                &ordinary, true, &settings, true
            ));
        }
    }

    #[test]
    fn bandcamp_browser_playlist_original_precedes_lookup_only_under_original_link_policy() {
        let url = "https://maddiemorrismusic.bandcamp.com/track/live-off-roses";
        let snapshot: crate::browser_bridge::BrowserSnapshot = serde_json::from_value(json!({
            "schemaVersion": 1, "kind": "playlist", "provider": "bandcamp",
            "title": "Album capture", "sourceUrl": "https://maddiemorrismusic.bandcamp.com/album/skin",
            "capturedAt": "2026-11-23T18:00:00Z", "complete": true, "expectedTotal": 1, "entries": [{
                "position": 1, "artist": "Maddie Morris", "title": "Live Off Roses",
                "sourceUrl": url, "durationSeconds": 299.59,
            }],
        })).unwrap();
        let capture = crate::browser_bridge::validate_snapshot(&snapshot).unwrap();
        let track = &capture.tracks[0];
        assert!(crate::bandcamp::is_original_browser_track_link(track));
        let settings = Settings::default();
        if crate::bandcamp::playback_enabled() {
            let candidate = implicit_first_candidate(track, false, &settings, &[]).unwrap();
            assert_eq!(candidate.provider, "bandcamp");
            assert_eq!(candidate.url, url);
        }

        let mut manually_changed = track.clone();
        manually_changed.provenance["manualFields"] = json!({"playbackMode":true});
        assert!(implicit_first_candidate(&manually_changed, false, &settings, &[]).is_none());
        let mut changed_url = track.clone();
        changed_url.source_url =
            "https://maddiemorrismusic.bandcamp.com/track/different-song".into();
        assert!(implicit_first_candidate(&changed_url, false, &settings, &[]).is_none());
        assert!(implicit_first_candidate(track, true, &settings, &[]).is_none());

        let lookup = Settings {
            override_playlist_track_urls: true,
            ..settings.clone()
        };
        assert!(implicit_first_candidate(track, false, &lookup, &[]).is_none());
        let no_bandcamp = Settings {
            streaming_fallback_sources: vec!["soundcloud".into()],
            ..settings
        };
        assert!(implicit_first_candidate(track, false, &no_bandcamp, &[]).is_none());
    }

    #[test]
    fn upcoming_youtube_cues_expire_and_do_not_shadow_a_local_copy() {
        let mut track = Track {
            provider: "youtube".into(),
            provenance: json!({"youtubeUpcoming":true,"youtubeUpcomingObservedAt":1000}),
            ..Track::default()
        };
        assert!(recently_observed_youtube_premiere(&track, 1059));
        assert!(!recently_observed_youtube_premiere(&track, 1060));
        assert!(!recently_observed_youtube_premiere(&track, 999));
        track.local_path = Some("/fixture/local.flac".into());
        assert!(!recently_observed_youtube_premiere(&track, 1010));
        track.local_path = None;
        track.provenance["youtubeUpcomingObservedAt"] = Value::Null;
        assert!(!recently_observed_youtube_premiere(&track, 1010));
    }

    #[test]
    fn imported_recording_playback_mode_is_explicit_and_chapters_stay_pinned() {
        let mut settings = Settings::default();
        let mut track = Track {
            provider: "youtube".into(),
            source_url: "https://music.youtube.com/watch?v=abcdefghijk".into(),
            provenance: json!({"playbackMode":"lookup"}),
            ..Track::default()
        };
        assert!(overrides_import_url(&track, &settings));
        assert!(!source_resolution_is_pinned(&track, false, &settings, true));
        assert!(source_resolution_is_pinned(&track, true, &settings, true));
        track.provenance["playbackMode"] = json!("source");
        assert!(source_resolution_is_pinned(&track, false, &settings, true));
        track.provider = "import".into();
        settings.override_playlist_track_urls = true;
        assert!(!overrides_import_url(&track, &settings));
    }

    #[test]
    fn saved_monochrome_link_respects_streaming_order_unless_explicitly_selected() {
        let mut settings = Settings::default();
        let track = Track {
            id: "monochrome:12345678901234567".into(),
            provider: "monochrome".into(),
            provider_id: "12345678901234567".into(),
            source_url: "https://tracks.monochrome.st/track/12345678901234567".into(),
            artist: "Artist".into(),
            title: "Song".into(),
            provenance: json!({"catalog":{"provider":"monochrome","providerId":"12345678901234567"},"sourceKind":"audioSearch","audioCandidate":{"provider":"monochrome","id":"monochrome:12345678901234567","url":"https://tracks.monochrome.st/track/12345678901234567"}}),
            ..Track::default()
        };
        assert!(!source_resolution_is_pinned(&track, false, &settings, true));
        assert!(implicit_first_candidate(&track, false, &settings, &[]).is_none());
        assert!(linked_candidate_for_resolution(&track, &[], &settings, false).is_none());
        settings.streaming_fallback_sources = vec!["monochrome".into()];
        assert!(implicit_first_candidate(&track, false, &settings, &[]).is_none());
        let candidate = linked_candidate_for_resolution(&track, &[], &settings, true)
            .expect("an explicit source choice is honored");
        assert_eq!(candidate.provider, "monochrome");
        settings.preferred_streaming_source = "monochrome".into();
        assert!(implicit_first_candidate(&track, false, &settings, &[]).is_some());
        assert!(linked_candidate_for_resolution(
            &track,
            &[FailedPlaybackCandidate {
                provider: candidate.provider,
                id: candidate.id,
            }],
            &settings,
            false,
        )
        .is_none());

        let explicit_youtube = Track {
            provenance: json!({"catalog":{"provider":"monochrome"},"sourceKind":"audioSearch","audioCandidate":{"provider":"youtube","id":"youtube:exact-video"}}),
            ..track.clone()
        };
        assert!(!source_resolution_is_pinned(
            &explicit_youtube,
            false,
            &settings,
            true
        ));
        let source_mode = Track {
            provider: "youtube".into(),
            provenance: json!({"playbackMode":"source"}),
            ..Track::default()
        };
        assert!(source_resolution_is_pinned(
            &source_mode,
            false,
            &settings,
            true
        ));
        let lookup_mode = Track {
            provider: "youtube".into(),
            provenance: json!({"playbackMode":"lookup","sourceKind":"audioSearch"}),
            ..Track::default()
        };
        assert!(!source_resolution_is_pinned(
            &lookup_mode,
            false,
            &settings,
            true
        ));

        let explicit = Track {
            provider: "import".into(),
            provenance: json!({"sourceKind":"audioSearch"}),
            ..Track::default()
        };
        assert!(!source_resolution_is_pinned(
            &explicit, false, &settings, true
        ));
        let chapter = Track {
            playback_range: Some(crate::models::PlaybackRange {
                parent_track_id: track.id.clone(),
                chapter_id: "chapter".into(),
                source_url: track.source_url.clone(),
                start_time: 10.0,
                end_time: 20.0,
                parent_title: "Set".into(),
                parent_duration_seconds: Some(60.0),
            }),
            ..track
        };
        assert!(source_resolution_is_pinned(
            &chapter, false, &settings, true
        ));
        assert!(!catalog_source_replaceable(&chapter));
        let catalog_video = Track {
            provider: "youtube".into(),
            provenance: json!({"catalogProvider":"spotify"}),
            ..Track::default()
        };
        assert!(catalog_source_replaceable(&catalog_video));
    }

    #[test]
    fn playlist_url_override_uses_preferred_source_but_preserves_explicit_sources() {
        let mut settings = Settings::default();
        let mut track = Track {
            provider: "import".into(),
            provenance: json!({"sourceKind":"audioSearch"}),
            ..Track::default()
        };
        assert!(!overrides_import_url(&track, &settings));
        settings.override_playlist_track_urls = true;
        assert!(overrides_import_url(&track, &settings));
        track.provenance["sourceKind"] = json!("youtubeRadio");
        assert!(!overrides_import_url(&track, &settings));
        track.provenance["sourceKind"] = json!("audioSearch");
        track.provider = "youtube".into();
        assert!(!overrides_import_url(&track, &settings));
        track.provider = "import".into();
        track.playback_range = Some(crate::models::PlaybackRange {
            parent_track_id: "set".into(),
            chapter_id: "chapter".into(),
            source_url: "https://www.youtube.com/watch?v=4-XSYttqtls".into(),
            start_time: 30.,
            end_time: 60.,
            parent_title: "Set".into(),
            parent_duration_seconds: Some(120.),
        });
        assert!(!overrides_import_url(&track, &settings));
    }

    #[test]
    fn legacy_m3u_fallback_requires_the_original_saved_link() {
        let settings = Settings {
            override_playlist_track_urls: true,
            ..Settings::default()
        };
        for (entry, expected_url, format, identity) in [
            (
                "https://www.youtube.com/watch?v=xo4jgscKgvY",
                "https://www.youtube.com/watch?v=xo4jgscKgvY",
                "m3u-url",
                "unverified playlist comment",
            ),
            (
                "https://www.youtube.com/watch?v=9bbrVLyrlm8",
                "https://www.youtube.com/watch?v=9bbrVLyrlm8",
                "m3u",
                "unverified playlist audio source",
            ),
            (
                "ytdl://https://soundcloud.com/performer/song?ref=playlist",
                "https://soundcloud.com/performer/song",
                "m3u",
                "unverified playlist audio source",
            ),
        ] {
            let mut track = crate::playlist_files::unverified_url_track(entry).unwrap();
            assert!(crate::playlist_files::attach_playlist_audio_candidate(
                &mut track, entry
            ));
            track.provenance["importFormat"] = json!(format);
            track.provenance["identity"] = json!(identity);
            let candidate = legacy_playlist_link_candidate(&track, &settings)
                .expect("the original M3U link must survive lookup failure");
            assert_eq!(candidate.url, expected_url);
            assert_eq!(candidate.permission, "unknown");
            assert!(candidate.source_metadata.is_none());
            assert!(legacy_playlist_link_candidate(&track, &Settings::default()).is_none());

            for (field, value) in [
                (
                    "playlistEntry",
                    json!("https://www.youtube.com/watch?v=abcdefghijk"),
                ),
                (
                    "candidateUrl",
                    json!("https://www.youtube.com/watch?v=abcdefghijk"),
                ),
                ("importFormat", json!("burrata-m3u-v1")),
                ("playbackMode", json!("lookup")),
                ("playbackMode", json!("source")),
                ("explicitSourceLock", json!(true)),
                ("manualFields", json!({"sourceUrl": true})),
                ("manualFields", json!({"artist": true})),
                ("userSelectedSource", json!({"provider":"youtube"})),
            ] {
                let mut changed = track.clone();
                changed.provenance[field] = value;
                assert!(
                    legacy_playlist_link_candidate(&changed, &settings).is_none(),
                    "{field}"
                );
            }
            let mut changed = track;
            changed.provenance["audioCandidate"]["id"] = json!("youtube:abcdefghijk");
            assert!(legacy_playlist_link_candidate(&changed, &settings).is_none());
            let attempted_id = if candidate.provider == "soundcloud" {
                "soundcloud:123"
            } else {
                &candidate.id
            };
            assert!(excludes_legacy_playlist_link(
                &candidate,
                &[FailedPlaybackCandidate {
                    provider: candidate.provider.clone(),
                    id: attempted_id.into(),
                }]
            ));
        }
    }

    #[test]
    fn legacy_m3u_lookup_leaves_time_for_the_link_in_the_same_budget() {
        let deadline = PlaybackDeadline::after(Duration::from_secs(45));
        let lookup = playlist_lookup_deadline(deadline);
        assert_eq!(
            deadline.instant() - lookup.instant(),
            Duration::from_secs(8)
        );
        assert!(playlist_lookup_can_try_link(
            PLAYBACK_DEADLINE_MESSAGE,
            deadline
        ));
        assert!(!playlist_lookup_can_try_link("Cancelled", deadline));
        assert!(!playlist_lookup_can_try_link(
            "Audio extraction helper could not start",
            deadline
        ));
        let expired = PlaybackDeadline::at(tokio::time::Instant::now());
        assert!(!playlist_lookup_can_try_link(SOURCE_NO_RESULTS, expired));
    }

    #[test]
    fn legacy_m3u_lookup_reserves_one_shared_extraction_for_the_exact_link() {
        let trace = SourceTrace::new(None, None, None);
        let lookup = trace.clone().with_extraction_ceiling(1);
        let parallel = lookup.clone();
        let preferred = std::thread::spawn(move || lookup.try_spend_extraction_for("youtube"));
        let fallback = std::thread::spawn(move || parallel.try_spend_extraction_for("soundcloud"));
        assert_ne!(preferred.join().unwrap(), fallback.join().unwrap());
        assert_eq!(trace.extraction_attempts_used(), 1);

        let capped = trace.clone().with_extraction_ceiling(1);
        capped.note_source_failure("soundcloud", "HTTP 403", false);
        assert!(!capped.can_spend_extraction_for("youtube"));
        assert!(!capped.try_spend_extraction_for("youtube"));

        assert!(trace.try_spend_extraction_for("youtube"));
        assert_eq!(trace.extraction_attempts_used(), 2);
        assert!(!trace.try_spend_extraction_for("youtube"));
    }

    #[test]
    fn legacy_m3u_lookup_excludes_transport_failure_but_allows_identity_and_admission_errors() {
        assert!(excludes_candidate_after_failed_attempt("HTTP 403", false));
        assert!(!excludes_candidate_after_failed_attempt(
            "The resolved audio source identity does not match this recording",
            true,
        ));
        assert!(!excludes_candidate_after_failed_attempt(
            EXTRACTION_ATTEMPTS_EXHAUSTED,
            false,
        ));
        assert!(!excludes_candidate_after_failed_attempt("Cancelled", false));
    }

    #[test]
    fn linked_monochrome_search_retains_the_selected_canonical_recording() {
        let track: Track = serde_json::from_str(include_str!(
            "../../tests/fixtures/playback/fruit-bats-monochrome-selection.json"
        ))
        .unwrap();
        let candidate =
            linked_candidate(&track).expect("pinned catalog selection needs a candidate");
        assert_eq!(candidate.id, track.id);
        assert_eq!(candidate.url, track.source_url);
        assert_eq!(candidate.duration_seconds, Some(181.4));
        assert_eq!(
            candidate.source_metadata.as_ref().unwrap()["isrc"],
            "USMRG1967001"
        );
        // Even forged/stale stored provenance cannot redirect the selected URL.
        let mut stale = track;
        stale.provenance["audioCandidate"]["id"] = json!("monochrome:240966681495732224");
        stale.provenance["audioCandidate"]["url"] =
            json!("https://tracks.monochrome.st/track/240966681495732224");
        let canonical = linked_candidate(&stale).unwrap();
        assert_eq!(canonical.id, stale.id);
        assert_eq!(canonical.url, stale.source_url);
        assert!(canonical.source_metadata.is_none());
    }

    #[test]
    fn linked_monochrome_rejects_noncanonical_source_urls() {
        for url in [
            "https://tracks.monochrome.st/track/239910648984977408?source=other",
            "https://tracks.monochrome.st/track/239910648984977408#other",
            "https://tracks.monochrome.st.attacker.test/track/239910648984977408",
            "https://tracks.monochrome.st/track/not-an-id",
        ] {
            assert!(linked_candidate(&Track {
                source_url: url.into(),
                ..Track::default()
            })
            .is_none());
        }
    }

    #[test]
    fn linked_youtube_candidate_uses_video_id_from_public_url() {
        let candidate = linked_candidate(&Track {
            source_url: "https://www.youtube.com/watch?v=4-XSYttqtls".into(),
            provider_id: "unrelated-import-hash".into(),
            title: "Afeto".into(),
            ..Track::default()
        })
        .unwrap();
        assert_eq!(candidate.id, "youtube:4-XSYttqtls");
        assert_eq!(candidate.url, "https://www.youtube.com/watch?v=4-XSYttqtls");
    }

    #[test]
    fn imported_album_only_bandcamp_row_needs_unique_full_identity_and_runtime() {
        let track = Track {
            id: "saved-import".into(),
            provider: "import".into(),
            title: "Reflecting The Prostrate Shadows".into(),
            artist: "raison d’être".into(),
            album: Some("Descending Into Abyss Approaching Inferno".into()),
            source_url:
                "https://raisondetre.bandcamp.com/album/descending-into-abyss-approaching-inferno"
                    .into(),
            ..Track::default()
        };
        let row: crate::browser_bridge::BrowserEntry = serde_json::from_value(json!({"artist":track.artist,"title":track.title,"album":track.album,"position":1,"sourceUrl":"https://raisondetre.bandcamp.com/track/reflecting-the-prostrate-shadows","durationSeconds":360.})).unwrap();
        let prepared = imported_bandcamp_album_track(&track, &[row.clone()]).unwrap();
        assert_eq!(prepared.id, track.id);
        assert_eq!(prepared.duration_seconds, Some(360.));
        assert!(prepared.source_url.contains("/track/"));
        assert!(track.duration_seconds.is_none());
        assert!(track.source_url.contains("/album/"));
        assert!(imported_bandcamp_album_track(&track, &[row.clone(), row.clone()]).is_none());
        for field in ["artist", "title", "album", "sourceUrl", "durationSeconds"] {
            let mut bad = serde_json::to_value(&row).unwrap();
            bad[field] = match field {
                "sourceUrl" => json!("https://other.bandcamp.com/track/same"),
                "durationSeconds" => Value::Null,
                _ => json!("Different identity"),
            };
            let bad = serde_json::from_value(bad).unwrap();
            assert!(
                imported_bandcamp_album_track(&track, &[bad]).is_none(),
                "{field}"
            );
        }
    }

    #[test]
    fn imported_bandcamp_source_is_pinned_only_when_experiment_is_enabled() {
        let track = Track {
            provider: "import".into(),
            provider_id: "untrusted-import-hash".into(),
            source_url: "https://cuneiformrecords.bandcamp.com/track/sorrows-of-the-moon-featuring-mary-halvorson-2".into(),
            title: "Sorrows Of The Moon (featuring Mary Halvorson)".into(),
            artist: "Ergo".into(),
            duration_seconds: Some(310.254),
            ..Track::default()
        };
        assert!(linked_candidate_with_bandcamp(&track, false).is_none());
        let candidate = linked_candidate_with_bandcamp(&track, true).unwrap();
        assert!(candidate.id.is_empty());
        assert_eq!(candidate.provider, "bandcamp");
        assert_eq!(candidate.permission, "unknown");
        assert_eq!(candidate.url, track.source_url);

        let spotify_track = Track {
            source_url: "https://open.spotify.com/track/123".into(),
            ..track
        };
        assert!(linked_candidate_with_bandcamp(&spotify_track, true).is_none());
    }

    #[test]
    fn bandcamp_experiment_preserves_other_pinned_sources() {
        for (source_url, expected_provider) in [
            ("https://www.youtube.com/watch?v=4-XSYttqtls", "youtube"),
            ("https://soundcloud.com/artist/recording", "soundcloud"),
            (
                "https://tracks.monochrome.st/track/12345678901234567",
                "monochrome",
            ),
        ] {
            let track = Track {
                source_url: source_url.into(),
                ..Track::default()
            };
            let disabled = linked_candidate_with_bandcamp(&track, false).unwrap();
            let enabled = linked_candidate_with_bandcamp(&track, true).unwrap();
            assert_eq!(enabled.provider, expected_provider);
            assert_eq!(enabled.id, disabled.id);
            assert_eq!(enabled.url, disabled.url);
        }
    }

    #[tokio::test]
    #[ignore = "Live public-provider qualification; requires network"]
    async fn live_reported_named_versions_resolve_with_fresh_identity() {
        for (id, artist, title, duration) in [
            (
                "5LciLoxa1gK70yIUeoHgRx",
                "Bomba Estéreo, Tainy",
                "To My Love - Tainy Remix",
                251.,
            ),
            (
                "47ymc88dn5leh2YhetiqDT",
                "El Búho, Gotopo",
                "Mañana Tepotzlan - Vocal Edit",
                270.,
            ),
        ] {
            let directory = tempfile::tempdir().unwrap();
            let store =
                Arc::new(Store::open(&directory.path().join("qualification.sqlite")).unwrap());
            let mut settings = store.settings().unwrap();
            settings.preferred_streaming_source = "monochrome".into();
            settings.streaming_fallback_enabled = true;
            settings.streaming_fallback_policy_version = 1;
            settings.streaming_fallback_sources =
                vec!["youtube".into(), "soundcloud".into(), "bandcamp".into()];
            settings.matching_level = crate::recording_match::MatchLevel::Flexible;
            store.save_settings(&settings).unwrap();
            let connections = Arc::new(crate::connections::ConnectionManager::new(store.clone()));
            let acquisition = AcquisitionManager::new_for_playback_test(store.clone(), connections);
            let track = Track {
                id: format!("spotify:{id}"),
                provider: "spotify".into(),
                provider_id: id.into(),
                source_url: format!("https://open.spotify.com/track/{id}"),
                artist: artist.into(),
                title: title.into(),
                duration_seconds: Some(duration),
                ..Track::default()
            };
            let (_sender, cancel) = watch::channel(false);
            let result = resolve(&store, &acquisition, &track, None, cancel).await;
            assert!(
                result.is_ok(),
                "Live {id} qualification failed: {}",
                result.err().unwrap_or_default()
            );
        }
    }

    #[tokio::test]
    #[ignore = "Live public-provider and verified-alias qualification; requires network"]
    async fn live_amor_en_francia_resolves_with_verified_artist_aliases() {
        crate::playback_diagnostics::set_enabled(true);
        crate::playback_diagnostics::clear();
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(&directory.path().join("qualification.sqlite")).unwrap());
        let mut settings = store.settings().unwrap();
        settings.preferred_streaming_source = "youtube".into();
        settings.streaming_fallback_enabled = false;
        store.save_settings(&settings).unwrap();
        let connections = Arc::new(crate::connections::ConnectionManager::new(store.clone()));
        let acquisition = AcquisitionManager::new_for_playback_test(store.clone(), connections);
        let mut track = Track {
            id: "spotify:4tkd3bpIj6ff1PZT3nBCD2".into(),
            provider: "spotify".into(),
            provider_id: "4tkd3bpIj6ff1PZT3nBCD2".into(),
            source_url: "https://open.spotify.com/track/4tkd3bpIj6ff1PZT3nBCD2".into(),
            artist: "Quantic, Nidia Gongora".into(),
            title: "Amor en Francia".into(),
            album: Some("Curao".into()),
            duration_seconds: Some(270.293),
            provenance: json!({"catalog":{"provider":"spotify", "providerId":"4tkd3bpIj6ff1PZT3nBCD2",
            "verified":true, "artistCount":2, "artists":[
                {"id":"5ZMwoAjeDtLJ0XRwRTgaK8","name":"Quantic","provider":"spotify"},
                {"id":"5Ln6VxkwRDdAH40Lel6Yj8","name":"Nidia Gongora","provider":"spotify"}
            ]}}),
            ..Track::default()
        };
        track.provenance["remoteCatalog"] = json!({
            "trackId":track.provider_id, "title":track.title, "artist":track.artist,
            "album":track.album, "durationSeconds":track.duration_seconds,
            "artistCount":2, "artistRefs":track.provenance["catalog"]["artists"]
        });
        assert!(crate::artist_credit_aliases::spotify_artist_credit_fingerprint(&track).is_some());
        store.save_track(&track).unwrap();
        let (_sender, cancel) = watch::channel(false);
        let result = resolve(&store, &acquisition, &track, None, cancel).await;
        if result.is_err() {
            eprintln!(
                "{}",
                serde_json::to_string(&crate::playback_diagnostics::export()).unwrap()
            );
        }
        crate::playback_diagnostics::set_enabled(false);
        assert!(
            result.is_ok(),
            "Live Amor qualification failed: {}",
            result.err().unwrap_or_default()
        );
    }

    #[tokio::test]
    #[ignore = "Live public-provider qualification; requires network"]
    async fn live_bandcamp_sketches_import_resolves_without_changing_identity() {
        let directory = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(
            Store::open(&directory.path().join("provider-qualification.sqlite")).unwrap(),
        );
        let connections =
            std::sync::Arc::new(crate::connections::ConnectionManager::new(store.clone()));
        let acquisition = AcquisitionManager::new_for_playback_test(store.clone(), connections);
        let track = Track {
            id: "bandcamp:import-hash".into(),
            provider: "bandcamp".into(),
            provider_id: "import-hash".into(),
            title: "Sketches Of Brunswick East III".into(),
            artist: "King Gizzard & The Lizard Wizard with Mild High Club".into(),
            duration_seconds: Some(128.573),
            source_url: "https://kinggizzard.bandcamp.com/track/sketches-of-brunswick-east-iii"
                .into(),
            provenance: json!({"browserImport":true,"captureProvider":"bandcamp","sourceKind":"album"}),
            ..Track::default()
        };
        let (_sender, cancel) = watch::channel(false);
        let source = resolve(&store, &acquisition, &track, None, cancel).await;
        assert!(
            source.is_ok(),
            "Public Bandcamp qualification failed: {}",
            source.err().unwrap_or_default()
        );
    }

    #[test]
    fn explicit_bandcamp_pages_bypass_discovery_but_keep_fresh_identity_checks() {
        assert!(!automatic_bandcamp_discovery("bandcamp", true, false));
        assert!(!automatic_bandcamp_discovery("bandcamp", false, false));
        assert!(automatic_bandcamp_discovery("bandcamp", false, true));
        assert!(!automatic_bandcamp_discovery("youtube", false, true));
    }

    #[test]
    fn bandcamp_imported_collaboration_part_three_matches_fresh_page_identity() {
        let track = Track {
            id: "bandcamp:import-hash".into(), provider: "bandcamp".into(),
            provider_id: "import-hash".into(),
            title: "Sketches Of Brunswick East III".into(),
            artist: "King Gizzard & The Lizard Wizard with Mild High Club".into(),
            album: Some("Sketches Of Brunswick East | King Gizzard & The Lizard Wizard with Mild High Club | King Gizzard & The Lizard Wizard".into()),
            source_url: "https://kinggizzard.bandcamp.com/track/sketches-of-brunswick-east-iii".into(),
            duration_seconds: Some(128.573), ..Track::default()
        };
        let mut candidate = linked_candidate_with_bandcamp(&track, true).unwrap();
        let audio = acquisition::PreviewAudio {
            url: "https://invalid.example/audio".into(),
            mime_type: "audio/mpeg".into(),
            codec: Some("mp3".into()),
            bitrate_kbps: Some(128.0),
            duration_seconds: Some(128.573),
            selected_format_id: Some("mp3-128".into()),
            selected_format_has_video: false,
            source_metadata: Some(
                json!({"provider":"bandcamp","track":track.title,"artist":track.artist,"channel":track.artist,"uploader":track.artist}),
            ),
            resolved_title: Some(format!("{} - {}", track.artist, track.title)),
            resolved_provider_id: Some("2643132897".into()),
            chapters: Some(vec![]),
            expected_content_length: None,
            provider_session: None,
            headers: vec![],
        };
        assert!(accept_resolved_identity(
            &track,
            &mut candidate,
            &audio,
            true
        ));
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("bandcamp-matching.sqlite")).unwrap();
        let mut fresh = linked_candidate_with_bandcamp(&track, true).unwrap();
        assert!(
            policy_matching::verify(
                &track,
                &[],
                &[],
                None,
                &mut fresh,
                &audio,
                true,
                crate::recording_match::MatchLevel::Balanced,
                &store
            )
            .is_some(),
            "fresh Bandcamp page fields must pass the shared evaluator"
        );
        for mut wrong in [audio.clone(), audio.clone()].into_iter().enumerate() {
            if wrong.0 == 0 {
                wrong.1.source_metadata.as_mut().unwrap()["artist"] = json!("Different Artist");
                wrong.1.source_metadata.as_mut().unwrap()["channel"] = json!("Different Artist");
            } else {
                wrong.1.resolved_provider_id = Some("999999".into());
            }
            let mut bound = fresh.clone();
            assert!(policy_matching::verify(
                &track,
                &[],
                &[],
                None,
                &mut bound,
                &wrong.1,
                true,
                crate::recording_match::MatchLevel::Balanced,
                &store
            )
            .is_none());
        }
    }

    #[test]
    fn bandcamp_resolved_identity_binds_numeric_id_and_enforces_recording_match() {
        let track = Track {
            provider: "import".into(),
            source_url: "https://cuneiformrecords.bandcamp.com/track/sorrows-of-the-moon-featuring-mary-halvorson-2".into(),
            title: "Sorrows Of The Moon (featuring Mary Halvorson)".into(),
            artist: "Ergo".into(),
            duration_seconds: Some(310.254),
            ..Track::default()
        };
        let mut candidate = linked_candidate_with_bandcamp(&track, true).unwrap();
        let audio = acquisition::PreviewAudio {
            url: "https://invalid.example/audio".into(),
            mime_type: "audio/mpeg".into(),
            codec: Some("mp3".into()),
            bitrate_kbps: Some(128.0),
            duration_seconds: Some(310.254),
            selected_format_id: Some("mp3-128".into()),
            selected_format_has_video: false,
            source_metadata: Some(json!({"channel":"Ergo","uploader":"Ergo"})),
            resolved_title: Some(format!("{} {}", track.artist, track.title)),
            resolved_provider_id: Some("292222166".into()),
            chapters: Some(vec![]),
            expected_content_length: None,
            provider_session: None,
            headers: vec![],
        };
        assert!(accept_resolved_identity(
            &track,
            &mut candidate,
            &audio,
            true
        ));
        assert_eq!(candidate.id, "bandcamp:292222166");

        let mut wrong_artist_candidate = linked_candidate_with_bandcamp(&track, true).unwrap();
        let wrong_artist_audio = acquisition::PreviewAudio {
            source_metadata: Some(
                json!({"channel":"Different Artist","uploader":"Different Artist"}),
            ),
            ..audio.clone()
        };
        assert!(!accept_resolved_identity(
            &track,
            &mut wrong_artist_candidate,
            &wrong_artist_audio,
            true
        ));

        let mut short_candidate = linked_candidate_with_bandcamp(&track, true).unwrap();
        let short_audio = acquisition::PreviewAudio {
            duration_seconds: Some(30.0),
            ..audio
        };
        assert!(!accept_resolved_identity(
            &track,
            &mut short_candidate,
            &short_audio,
            true
        ));

        let mut invalid_id_candidate = linked_candidate_with_bandcamp(&track, true).unwrap();
        let invalid_id_audio = acquisition::PreviewAudio {
            resolved_provider_id: Some("bandcamp:292222166".into()),
            ..short_audio
        };
        assert!(!accept_resolved_identity(
            &track,
            &mut invalid_id_candidate,
            &invalid_id_audio,
            true
        ));
    }

    #[test]
    fn exact_bandcamp_source_can_verify_missing_catalog_duration_without_mutation() {
        let track = Track {
            id: "bandcamp:2065435071".into(),
            provider: "bandcamp".into(),
            provider_id: "2065435071".into(),
            source_url: "https://lucassanttana.bandcamp.com/track/night-time-in-the-backyard"
                .into(),
            title: "Night-time in the backyard".into(),
            artist: "Lucas Santtana".into(),
            duration_seconds: None,
            provenance: json!({"playbackMode":"source","explicitSourceLock":true}),
            ..Track::default()
        };
        let mut candidate = linked_candidate_with_bandcamp(&track, true).unwrap();
        let audio = acquisition::PreviewAudio {
            url: "https://t4.bcbits.com/stream/0123456789abcdef0123456789abcdef/mp3-128/2065435071?token=fixture".into(),
            mime_type: "audio/mpeg".into(),
            codec: Some("mp3".into()),
            bitrate_kbps: Some(128.0),
            duration_seconds: Some(197.76),
            selected_format_id: Some("mp3-128".into()),
            selected_format_has_video: false,
            source_metadata: Some(json!({"provider":"bandcamp","track":"Night-time in the backyard","artist":"Lucas Santtana","channel":"Lucas Santtana"})),
            resolved_title: Some("Lucas Santtana - Night-time in the backyard".into()),
            resolved_provider_id: Some("2065435071".into()),
            chapters: Some(vec![]),
            expected_content_length: Some(1000000),
            provider_session: None,
            headers: vec![],
        };
        let proof = verify_resolved_identity(&track, &mut candidate, &audio, true).unwrap();
        assert_eq!(proof.kind, RecordingProofKind::VerifiedExtractor);
        assert_eq!(candidate.id, track.id);
        assert_eq!(candidate.duration_seconds, Some(197.76));
        assert_eq!(track.duration_seconds, None);

        let mut wrong_id = linked_candidate_with_bandcamp(&track, true).unwrap();
        assert!(verify_resolved_identity(
            &track,
            &mut wrong_id,
            &acquisition::PreviewAudio {
                resolved_provider_id: Some("2065435072".into()),
                ..audio.clone()
            },
            true,
        )
        .is_none());
        let mut wrong_artist = linked_candidate_with_bandcamp(&track, true).unwrap();
        assert!(verify_resolved_identity(
            &track,
            &mut wrong_artist,
            &acquisition::PreviewAudio {
                source_metadata: Some(json!({"provider":"bandcamp","track":"Night-time in the backyard","artist":"Other Artist"})),
                resolved_title: Some("Other Artist - Night-time in the backyard".into()),
                ..audio.clone()
            },
            true,
        )
        .is_none());
        let mut wrong_title = linked_candidate_with_bandcamp(&track, true).unwrap();
        assert!(verify_resolved_identity(
            &track,
            &mut wrong_title,
            &acquisition::PreviewAudio {
                source_metadata: Some(
                    json!({"provider":"bandcamp","track":"Other Track","artist":"Lucas Santtana"})
                ),
                resolved_title: Some("Lucas Santtana - Other Track".into()),
                ..audio.clone()
            },
            true,
        )
        .is_none());

        let mut versioned = track.clone();
        versioned.version = Some("Live".into());
        let mut version_candidate = linked_candidate_with_bandcamp(&versioned, true).unwrap();
        assert!(
            verify_resolved_identity(&versioned, &mut version_candidate, &audio, true).is_none()
        );
        let mut manually_edited = track.clone();
        manually_edited.provenance["manualFields"] = json!({"artist":true});
        let mut manual_candidate = linked_candidate_with_bandcamp(&manually_edited, true).unwrap();
        assert!(
            verify_resolved_identity(&manually_edited, &mut manual_candidate, &audio, true,)
                .is_none()
        );
    }

    #[test]
    fn production_bandcamp_verifier_accepts_only_exact_missing_duration_source() {
        let track = Track {
            id: "bandcamp:2065435071".into(),
            provider: "bandcamp".into(),
            provider_id: "2065435071".into(),
            source_url: "https://lucassanttana.bandcamp.com/track/night-time-in-the-backyard"
                .into(),
            title: "Night-time in the backyard".into(),
            artist: "Lucas Santtana".into(),
            duration_seconds: None,
            provenance: json!({"playbackMode":"source","explicitSourceLock":true}),
            ..Track::default()
        };
        let audio = acquisition::PreviewAudio {
            url: "https://t4.bcbits.com/stream/0123456789abcdef0123456789abcdef/mp3-128/2065435071?token=fixture".into(),
            mime_type: "audio/mpeg".into(),
            codec: Some("mp3".into()),
            bitrate_kbps: Some(128.0),
            duration_seconds: Some(197.76),
            selected_format_id: Some("mp3-128".into()),
            selected_format_has_video: false,
            source_metadata: Some(json!({
                "provider":"bandcamp",
                "track":"Night-time in the backyard",
                "artist":"Lucas Santtana",
                "channel":"Lucas Santtana",
                "pageMetadata":{"trackId":2065435071}
            })),
            resolved_title: Some("Lucas Santtana - Night-time in the backyard".into()),
            resolved_provider_id: Some("2065435071".into()),
            chapters: Some(vec![]),
            expected_content_length: Some(1_000_000),
            provider_session: None,
            headers: vec![],
        };
        let directory = tempfile::tempdir().unwrap();
        let store =
            Store::open(&directory.path().join("exact-bandcamp-production.sqlite")).unwrap();
        store.save_track(&track).unwrap();
        let saved_before = store.get_track(&track.id).unwrap().unwrap();
        let aliases = crate::artist_credit_aliases::VerifiedPlaybackArtistAliases::default();
        let verify =
            |expected: &Track, candidate: &mut Candidate, response: &acquisition::PreviewAudio| {
                verify_with_playback_alias_context_traced(
                    expected,
                    &aliases,
                    candidate,
                    response,
                    true,
                    crate::recording_match::MatchLevel::Balanced,
                    &store,
                    crate::recording_match::FlexibleMatchingOptions::default(),
                    None,
                )
            };

        let mut accepted = linked_candidate_with_bandcamp(&track, true).unwrap();
        let proof = verify(&track, &mut accepted, &audio)
            .expect("the production verifier should accept fresh exact source identity");
        assert_eq!(proof.kind, RecordingProofKind::VerifiedExtractor);
        assert_eq!(accepted.id, track.id);
        assert_eq!(accepted.duration_seconds, Some(197.76));
        assert_eq!(
            accepted.title,
            "Lucas Santtana - Night-time in the backyard"
        );
        assert_eq!(accepted.source_metadata, audio.source_metadata);
        assert_eq!(store.get_track(&track.id).unwrap().unwrap(), saved_before);

        let rejects = [
            (
                "wrong page ID",
                track.clone(),
                acquisition::PreviewAudio {
                    resolved_provider_id: Some("2065435072".into()),
                    ..audio.clone()
                },
            ),
            (
                "wrong artist",
                track.clone(),
                acquisition::PreviewAudio {
                    source_metadata: Some(json!({
                        "provider":"bandcamp",
                        "track":"Night-time in the backyard",
                        "artist":"Other Artist",
                        "channel":"Other Artist"
                    })),
                    resolved_title: Some("Other Artist - Night-time in the backyard".into()),
                    ..audio.clone()
                },
            ),
            (
                "wrong title",
                track.clone(),
                acquisition::PreviewAudio {
                    source_metadata: Some(json!({
                        "provider":"bandcamp",
                        "track":"Other Track",
                        "artist":"Lucas Santtana",
                        "channel":"Lucas Santtana"
                    })),
                    resolved_title: Some("Lucas Santtana - Other Track".into()),
                    ..audio.clone()
                },
            ),
            (
                "requested version",
                Track {
                    version: Some("Live".into()),
                    ..track.clone()
                },
                audio.clone(),
            ),
            (
                "ISRC evidence",
                Track {
                    isrc: Some("USABC2600001".into()),
                    ..track.clone()
                },
                audio.clone(),
            ),
            (
                "manual identity edit",
                Track {
                    provenance: json!({
                        "playbackMode":"source",
                        "explicitSourceLock":true,
                        "manualFields":{"artist":true}
                    }),
                    ..track.clone()
                },
                audio.clone(),
            ),
            (
                "ambiguous artist credits",
                Track {
                    provenance: json!({
                        "playbackMode":"source",
                        "explicitSourceLock":true,
                        "artistCredits":[
                            {"name":"Lucas Santtana","role":"primary"},
                            {"name":"Other Artist","role":"primary"}
                        ]
                    }),
                    ..track.clone()
                },
                audio.clone(),
            ),
        ];
        for (case, expected, response) in rejects {
            let mut candidate = linked_candidate_with_bandcamp(&expected, true).unwrap();
            let before = candidate.clone();
            assert!(
                verify(&expected, &mut candidate, &response).is_none(),
                "{case}"
            );
            assert_eq!(
                serde_json::to_value(&candidate).unwrap(),
                serde_json::to_value(&before).unwrap(),
                "failed {case} proof must not mutate candidate"
            );
            assert_eq!(store.get_track(&track.id).unwrap().unwrap(), saved_before);
        }
    }

    #[test]
    fn linked_soundcloud_candidate_does_not_use_untrusted_import_id() {
        let candidate = linked_candidate(&Track {
            provider: "soundcloud".into(),
            provider_id: "import-hash-not-soundcloud-id".into(),
            source_url: "https://soundcloud.com/artist/track?utm_source=import".into(),
            title: "Track".into(),
            ..Track::default()
        })
        .unwrap();
        assert!(candidate.id.is_empty());
        assert_eq!(candidate.url, "https://soundcloud.com/artist/track");
    }

    #[test]
    fn linked_source_identity_rejects_non_track_urls() {
        for source_url in [
            "https://youtube.com/shorts/4-XSYttqtls",
            "https://youtube.com.attacker.test/watch?v=4-XSYttqtls",
            "https://soundcloud.com/artist/sets",
            "https://soundcloud.com/search?q=track",
        ] {
            assert!(linked_candidate(&Track {
                source_url: source_url.into(),
                ..Track::default()
            })
            .is_none());
        }
    }

    #[test]
    fn verified_source_fingerprint_covers_recording_identity_and_chapter_context() {
        let base = Track {
            title: "Song".into(),
            artist: "Artist".into(),
            version: Some("Radio edit".into()),
            duration_seconds: Some(205.2),
            isrc: Some("usabc1234567".into()),
            ..Track::default()
        };
        let fingerprint = recording_identity_fingerprint(&base).unwrap();
        let mut changed = base.clone();
        changed.title = "Song (Live)".into();
        assert_ne!(
            fingerprint,
            recording_identity_fingerprint(&changed).unwrap()
        );
        changed = base.clone();
        changed.artist = "Another Artist".into();
        assert_ne!(
            fingerprint,
            recording_identity_fingerprint(&changed).unwrap()
        );
        changed = base.clone();
        changed.version = Some("Extended mix".into());
        assert_ne!(
            fingerprint,
            recording_identity_fingerprint(&changed).unwrap()
        );
        changed = base.clone();
        changed.duration_seconds = Some(206.0);
        assert_ne!(
            fingerprint,
            recording_identity_fingerprint(&changed).unwrap()
        );
        changed = base.clone();
        changed.isrc = Some("USABC7654321".into());
        assert_ne!(
            fingerprint,
            recording_identity_fingerprint(&changed).unwrap()
        );
        changed.playback_range = Some(crate::models::PlaybackRange {
            parent_track_id: "parent".into(),
            chapter_id: "chapter".into(),
            source_url: "https://www.youtube.com/watch?v=4-XSYttqtls".into(),
            start_time: 10.0,
            end_time: 40.0,
            parent_title: "Set".into(),
            parent_duration_seconds: Some(200.0),
        });
        assert_ne!(
            fingerprint,
            recording_identity_fingerprint(&changed).unwrap()
        );
    }

    #[test]
    fn remembered_topic_mapping_rehydrates_the_verified_channel() {
        let track = Track {
            title: "Song".into(),
            artist: "Artist".into(),
            duration_seconds: Some(205.0),
            ..Track::default()
        };
        let mut candidate = Candidate {
            id: "youtube:abcdefghijk".into(),
            provider: "youtube".into(),
            title: "Song".into(),
            confidence: "review".into(),
            duration_seconds: Some(205.0),
            ..Candidate::default()
        };
        let audio = acquisition::PreviewAudio {
            url: "https://cdn.example/audio".into(),
            mime_type: "audio/mp4".into(),
            codec: None,
            bitrate_kbps: None,
            duration_seconds: Some(205.0),
            resolved_title: Some("Song".into()),
            resolved_provider_id: Some("abcdefghijk".into()),
            source_metadata: Some(
                json!({"provider":"youtube","channelId":"UCOoxO3pt54tPbTMmAj16c9A",
                "channel":"Artist - Topic","artist":"Artist","artists":["Artist"],"track":"Song",
                "descriptionCreditLine":"Song · Artist","duration":205.0}),
            ),
            chapters: None,
            selected_format_id: None,
            selected_format_has_video: false,
            expected_content_length: None,
            provider_session: None,
            headers: vec![],
        };
        assert!(!crate::source_fallback::playback_recording_matches(
            &track, &candidate
        ));
        assert!(accept_resolved_identity(
            &track,
            &mut candidate,
            &audio,
            true
        ));
        assert_eq!(candidate.uploader.as_deref(), Some("Artist - Topic"));
        let mut changed = audio.clone();
        changed.source_metadata.as_mut().unwrap()["artist"] = json!("Different Artist");
        assert!(!accept_resolved_identity(
            &track,
            &mut candidate,
            &changed,
            true
        ));
    }

    #[test]
    fn resolved_identity_overrides_search_metadata_before_acceptance() {
        let track = Track {
            title: "Song".into(),
            artist: "Artist".into(),
            duration_seconds: Some(205.0),
            ..Track::default()
        };
        let mut candidate = Candidate {
            id: "youtube:abcdefghijk".into(),
            provider: "youtube".into(),
            title: "Artist - Song (Official Audio)".into(),
            duration_seconds: Some(205.0),
            confidence: "high".into(),
            ..Candidate::default()
        };
        let audio = acquisition::PreviewAudio {
            url: "https://cdn.example/audio".into(),
            mime_type: "audio/mp4".into(),
            codec: None,
            bitrate_kbps: None,
            duration_seconds: Some(205.0),
            source_metadata: None,
            resolved_title: Some("Artist Song".into()),
            resolved_provider_id: Some("abcdefghijk".into()),
            chapters: None,
            selected_format_id: None,
            selected_format_has_video: false,
            expected_content_length: None,
            provider_session: None,
            headers: vec![],
        };
        assert!(accept_resolved_identity(
            &track,
            &mut candidate,
            &audio,
            true
        ));
        assert_eq!(candidate.title, "Artist Song");

        let changed_title = acquisition::PreviewAudio {
            resolved_title: Some("Artist Live Version".into()),
            ..audio.clone()
        };
        candidate.title = "Artist Song".into();
        candidate.confidence = "high".into();
        assert!(!accept_resolved_identity(
            &track,
            &mut candidate,
            &changed_title,
            true
        ));

        let wrong_id = acquisition::PreviewAudio {
            resolved_provider_id: Some("anothervideo".into()),
            ..audio
        };
        candidate.title = "Search metadata should remain".into();
        assert!(!accept_resolved_identity(
            &track,
            &mut candidate,
            &wrong_id,
            true
        ));
        assert_eq!(candidate.title, "Search metadata should remain");
    }

    #[test]
    fn verified_youtube_integer_duration_rounding_is_ephemeral_and_bounded() {
        let track = Track {
            title: "Poso S' Agapo".into(),
            artist: "Stamatis Kraounakis".into(),
            duration_seconds: Some(245.48),
            ..Track::default()
        };
        let make_candidate = || Candidate {
            id: "youtube:hRNx674Z4QE".into(),
            provider: "youtube".into(),
            title: "Stamatis Kraounakis - Poso S' Agapo".into(),
            duration_seconds: Some(251.0),
            confidence: "review".into(),
            permission: "unknown".into(),
            ..Candidate::default()
        };
        let make_audio = |duration| acquisition::PreviewAudio {
            url: String::new(),
            mime_type: "audio/webm".into(),
            codec: Some("opus".into()),
            bitrate_kbps: Some(128.0),
            duration_seconds: Some(duration),
            source_metadata: None,
            resolved_title: Some("Stamatis Kraounakis - Poso S' Agapo".into()),
            resolved_provider_id: Some("hRNx674Z4QE".into()),
            chapters: Some(vec![]),
            selected_format_id: Some("140".into()),
            selected_format_has_video: false,
            expected_content_length: None,
            provider_session: None,
            headers: vec![],
        };

        let mut candidate = make_candidate();
        assert!(accept_resolved_identity(
            &track,
            &mut candidate,
            &make_audio(251.0),
            true
        ));
        assert!(candidate.source_metadata.is_none());

        let mut excessive = make_candidate();
        assert!(!accept_resolved_identity(
            &track,
            &mut excessive,
            &make_audio(251.001),
            true
        ));
        let mut short = make_candidate();
        assert!(!accept_resolved_identity(
            &track,
            &mut short,
            &make_audio(170.0),
            true
        ));
        let mut wrong_title = make_candidate();
        assert!(!accept_resolved_identity(
            &track,
            &mut wrong_title,
            &acquisition::PreviewAudio {
                resolved_title: Some("Stamatis Kraounakis - Poso S' Agapo Radio Edit".into()),
                ..make_audio(251.0)
            },
            true
        ));
    }

    #[test]
    fn discogs_feature_alias_requires_exact_cache_and_fresh_extractor_identity() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../fixtures/discogs-prolific-credit-identity.json"
        ))
        .unwrap();
        let track = crate::artists::parse_discogs_release_tracks(
            &fixture["release"],
            "38549214",
            "https://www.discogs.com/release/38549214",
            false,
            None,
        )
        .remove(0);
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("discogs-playback.sqlite")).unwrap();
        store
            .set_retained_provider_cache(
                crate::artist_credit_aliases::DISCOGS_ALIAS_RELEASE_CACHE,
                "38549214",
                &fixture["release"],
            )
            .unwrap();
        for profile in fixture["profiles"].as_array().unwrap() {
            store
                .set_retained_provider_cache(
                    crate::artist_credit_aliases::DISCOGS_ALIAS_PROFILE_CACHE,
                    &profile["id"].as_u64().unwrap().to_string(),
                    profile,
                )
                .unwrap();
        }
        let mut context =
            crate::artist_credit_aliases::cached_verified_playback_artist_aliases(&store, &track);
        let candidate = Candidate {
            provider: "youtube".into(),
            id: "youtube:vqDoiUMuqQA".into(),
            title: fixture["officialTitle"].as_str().unwrap().into(),
            duration_seconds: Some(180.0),
            permission: "unknown".into(),
            confidence: "review".into(),
            ..Candidate::default()
        };
        include_candidate_aliases(&mut context, &track, &candidate, None);
        assert!(provisional_playback_matches_with_proofs(
            &track,
            context.tracks(),
            context.isrc_enriched(),
            None,
            &candidate
        ));
        let audio = acquisition::PreviewAudio {
            url: String::new(),
            mime_type: "audio/mp4".into(),
            codec: Some("mp4a.40.2".into()),
            bitrate_kbps: Some(128.0),
            duration_seconds: Some(180.0),
            source_metadata: Some(
                json!({"provider":"youtube","channelId":"UC1234567890123456789012","channel":"Nipsey Hussle","channelIsVerified":true}),
            ),
            resolved_title: Some(candidate.title.clone()),
            resolved_provider_id: Some("vqDoiUMuqQA".into()),
            chapters: Some(vec![]),
            selected_format_id: Some("140".into()),
            selected_format_has_video: false,
            expected_content_length: None,
            provider_session: None,
            headers: vec![],
        };
        assert!(accept_resolved_identity_with_aliases(
            &track,
            context.tracks(),
            &mut candidate.clone(),
            &audio,
            true
        ));
        assert!(!accept_resolved_identity_with_aliases(
            &track,
            &[],
            &mut candidate.clone(),
            &audio,
            true
        ));
        let unverified = acquisition::PreviewAudio {
            source_metadata: None,
            ..audio.clone()
        };
        assert!(!accept_resolved_identity_with_aliases(
            &track,
            context.tracks(),
            &mut candidate.clone(),
            &unverified,
            true
        ));
        let changed = acquisition::PreviewAudio {
            resolved_title: Some(
                "Nipsey Hussle and Bino Rideaux (feat. James Fauntleroy) - Sacrifices (Remix)"
                    .into(),
            ),
            ..audio
        };
        assert!(!accept_resolved_identity_with_aliases(
            &track,
            context.tracks(),
            &mut candidate.clone(),
            &changed,
            true
        ));
    }

    #[test]
    fn missing_catalog_duration_accepts_only_fresh_verified_exact_visualizer_identity() {
        let track = Track {
            title: "BbY WOW".into(),
            artist: "KAROL G, Judeline & rusowsky".into(),
            duration_seconds: None,
            ..Track::default()
        };
        let candidate = || Candidate {
            provider: "youtube".into(),
            id: "youtube:fRIhCiUVaKs".into(),
            title: "KAROL G, Judeline, rusowsky - BbY WOW (Visualizer)".into(),
            duration_seconds: Some(226.0),
            confidence: "review".into(),
            permission: "unknown".into(),
            ..Candidate::default()
        };
        let audio = || acquisition::PreviewAudio {
            url: String::new(),
            mime_type: "audio/webm".into(),
            codec: Some("opus".into()),
            bitrate_kbps: Some(128.0),
            duration_seconds: Some(226.0),
            source_metadata: Some(json!({
                "provider":"youtube",
                "channelId":"UC1234567890123456789012",
                "channel":"KAROL G",
                "uploader":"KAROL G",
                "channelIsVerified":true
            })),
            resolved_title: Some("KAROL G, Judeline, rusowsky - BbY WOW (Visualizer)".into()),
            resolved_provider_id: Some("fRIhCiUVaKs".into()),
            chapters: Some(vec![]),
            selected_format_id: Some("140".into()),
            selected_format_has_video: false,
            expected_content_length: None,
            provider_session: None,
            headers: vec![],
        };

        let mut accepted = candidate();
        assert!(crate::source_fallback::is_provisional_playback_candidate(
            &track, &accepted
        ));
        assert!(accept_resolved_identity(
            &track,
            &mut accepted,
            &audio(),
            true
        ));
        assert_eq!(accepted.duration_seconds, Some(226.0));
        assert_eq!(
            accepted.source_metadata.as_ref().unwrap()["channelIsVerified"],
            true
        );

        let rejects = [
            acquisition::PreviewAudio {
                source_metadata: Some(json!({
                    "provider":"youtube","channelId":"UC1234567890123456789012",
                    "channel":"Other Official","channelIsVerified":true
                })),
                ..audio()
            },
            acquisition::PreviewAudio {
                source_metadata: Some(json!({
                    "provider":"youtube","channelId":"UC1234567890123456789012",
                    "channel":"KAROL G","channelIsVerified":false
                })),
                ..audio()
            },
            acquisition::PreviewAudio {
                resolved_title: Some("KAROL G - BbY WOW (Remix)".into()),
                ..audio()
            },
            acquisition::PreviewAudio {
                resolved_title: Some("KAROL G - BbY WOW (Live)".into()),
                ..audio()
            },
            acquisition::PreviewAudio {
                resolved_title: Some("KAROL G - BbY WOW (Preview)".into()),
                ..audio()
            },
            acquisition::PreviewAudio {
                duration_seconds: Some(30.0),
                ..audio()
            },
            acquisition::PreviewAudio {
                duration_seconds: None,
                ..audio()
            },
            acquisition::PreviewAudio {
                resolved_provider_id: Some("otherVideo123".into()),
                ..audio()
            },
        ];
        for audio in rejects {
            assert!(!accept_resolved_identity(
                &track,
                &mut candidate(),
                &audio,
                true
            ));
        }

        let mut stale_search_identity = candidate();
        stale_search_identity.source_metadata = Some(json!({
            "provider":"youtube","channelId":"UC1234567890123456789012",
            "channel":"KAROL G","channelIsVerified":true
        }));
        let no_fresh_metadata = acquisition::PreviewAudio {
            source_metadata: None,
            ..audio()
        };
        assert!(!accept_resolved_identity(
            &track,
            &mut stale_search_identity,
            &no_fresh_metadata,
            true
        ));
        assert!(stale_search_identity.source_metadata.is_none());

        let bad_times_track = Track {
            artist: "Imael Angel".into(),
            title: "BAD TIMES".into(),
            duration_seconds: None,
            ..Track::default()
        };
        let mut descriptive = Candidate {
            id: "youtube:fRIhCiUVaKs".into(),
            title: "Imael Angel - BAD TIMES (Deep Emotional Song)".into(),
            ..candidate()
        };
        let mut descriptive_audio = acquisition::PreviewAudio {
            resolved_title: Some("Imael Angel - BAD TIMES (Deep Emotional Song)".into()),
            ..audio()
        };
        descriptive_audio.source_metadata.as_mut().unwrap()["channel"] = json!("Imael Angel");
        descriptive_audio.source_metadata.as_mut().unwrap()["uploader"] = json!("Imael Angel");
        assert!(!accept_resolved_identity(
            &bad_times_track,
            &mut descriptive,
            &descriptive_audio,
            true
        ));
    }

    #[test]
    fn youtube_music_title_only_candidate_needs_fresh_full_structured_credit() {
        let track = Track {
            title: "BAD TIMES".into(),
            artist: "Imael Angel".into(),
            duration_seconds: None,
            ..Track::default()
        };
        let candidate = || Candidate {
            provider: "youtube".into(),
            id: "youtube:Hqp8vxkPrI8".into(),
            title: "BAD TIMES".into(),
            duration_seconds: Some(168.0),
            confidence: "review".into(),
            permission: "unknown".into(),
            source_metadata: Some(json!({
                "provider":"youtube",
                "playbackMusicCatalogCandidate":true,
                "catalogTitle":"BAD TIMES",
                "catalogArtist":"Imael Angel"
            })),
            ..Candidate::default()
        };
        let audio = || acquisition::PreviewAudio {
            url: String::new(),
            mime_type: "audio/webm".into(),
            codec: Some("opus".into()),
            bitrate_kbps: Some(128.0),
            duration_seconds: Some(168.0),
            source_metadata: Some(json!({
                "provider":"youtube",
                "channelId":"UC1234567890123456789012",
                "channel":"Imael Angel",
                "uploader":"Imael Angel",
                "channelIsVerified":true,
                "track":"BAD TIMES",
                "artists":["Imael Angel","Imael Angel"]
            })),
            resolved_title: Some("BAD TIMES".into()),
            resolved_provider_id: Some("Hqp8vxkPrI8".into()),
            chapters: Some(vec![]),
            selected_format_id: Some("140".into()),
            selected_format_has_video: false,
            expected_content_length: None,
            provider_session: None,
            headers: vec![],
        };

        let mut accepted = candidate();
        assert!(crate::source_fallback::is_provisional_playback_candidate(
            &track, &accepted
        ));
        assert!(accept_resolved_identity(
            &track,
            &mut accepted,
            &audio(),
            true
        ));
        assert_eq!(accepted.title, "BAD TIMES");
        assert_eq!(
            accepted.source_metadata.as_ref().unwrap()["track"],
            "BAD TIMES"
        );

        // A remembered source lacks the provisional catalog marker. Fresh,
        // fully structured extractor metadata still undergoes the same proof.
        let mut remembered = candidate();
        remembered.source_metadata = Some(json!({
            "provider":"youtube","channelId":"UC1234567890123456789012",
            "channel":"Imael Angel","channelIsVerified":true,
            "track":"BAD TIMES","artists":["Imael Angel","Imael Angel"]
        }));
        assert!(accept_resolved_identity(
            &track,
            &mut remembered,
            &audio(),
            true
        ));

        let rejects = [
            acquisition::PreviewAudio {
                source_metadata: Some(json!({
                    "provider":"youtube","channelId":"UC1234567890123456789012",
                    "channel":"Imael Angel","channelIsVerified":true,"track":"BAD TIMES",
                    "artists":["Imael Angel","Different Artist"]
                })),
                ..audio()
            },
            acquisition::PreviewAudio {
                source_metadata: Some(json!({
                    "provider":"youtube","channelId":"UC1234567890123456789012",
                    "channel":"Other Official","channelIsVerified":true,"track":"BAD TIMES",
                    "artists":["Imael Angel"]
                })),
                ..audio()
            },
            acquisition::PreviewAudio {
                source_metadata: Some(json!({
                    "provider":"youtube","channelId":"UC1234567890123456789012",
                    "channel":"Imael Angel","channelIsVerified":false,"track":"BAD TIMES",
                    "artists":["Imael Angel"]
                })),
                ..audio()
            },
            acquisition::PreviewAudio {
                source_metadata: Some(json!({
                    "provider":"youtube","channelId":"UC1234567890123456789012",
                    "channel":"Imael Angel","channelIsVerified":true,"track":"401",
                    "artists":["Imael Angel"]
                })),
                ..audio()
            },
            acquisition::PreviewAudio {
                resolved_provider_id: Some("wrongVideo123".into()),
                ..audio()
            },
            acquisition::PreviewAudio {
                source_metadata: None,
                ..audio()
            },
        ];
        for audio in rejects {
            assert!(!accept_resolved_identity(
                &track,
                &mut candidate(),
                &audio,
                true
            ));
        }
    }

    pub(super) fn matthew_catalog_verification_fixture(
    ) -> (Track, Candidate, acquisition::PreviewAudio) {
        let track = Track {
            id: "spotify:matthew-verification".into(),
            provider: "spotify".into(),
            provider_id: "matthew-verification".into(),
            title: "Matthew".into(),
            artist: "John Denver".into(),
            duration_seconds: Some(222.426),
            ..Track::default()
        };
        let candidate = Candidate {
            provider: "youtube".into(),
            id: "youtube:uZGRATckoBM".into(),
            url: "https://www.youtube.com/watch?v=uZGRATckoBM".into(),
            title: "Matthew".into(),
            duration_seconds: Some(228.0),
            confidence: "review".into(),
            permission: "unknown".into(),
            source_metadata: Some(json!({"provider":"youtube",
                "playbackMusicCatalogCandidate":true,
                "catalogTitle":"Matthew","catalogArtist":"John Denver"})),
            ..Candidate::default()
        };
        let audio = acquisition::PreviewAudio {
            url: "https://cdn.example.test/fresh-audio".into(),
            mime_type: "audio/mp4".into(),
            codec: None,
            bitrate_kbps: None,
            duration_seconds: Some(228.0),
            source_metadata: Some(json!({"provider":"youtube",
                "channelId":"UC-cnCe5zradDZlcI8YZboBg","channel":"John Denver",
                "channelIsVerified":true,"track":"Matthew","artists":["John Denver"]})),
            resolved_title: Some("Matthew".into()),
            resolved_provider_id: Some("uZGRATckoBM".into()),
            chapters: Some(vec![]),
            selected_format_id: None,
            selected_format_has_video: false,
            expected_content_length: None,
            provider_session: None,
            headers: vec![],
        };
        (track, candidate, audio)
    }

    #[test]
    fn known_duration_explicit_mix_requires_full_fresh_topic_identity() {
        let track = Track {
            id: "traxsource:15066872".into(),
            provider: "traxsource".into(),
            provider_id: "15066872".into(),
            artist: "Ralmm, Emil Lassaria".into(),
            title: "Baba".into(),
            version: Some("Extended Mix (4:54)".into()),
            duration_seconds: Some(294.0),
            ..Track::default()
        };
        let candidate = || Candidate {
            provider: "youtube".into(),
            id: "youtube:CZg0jfBo8Gc".into(),
            url: "https://www.youtube.com/watch?v=CZg0jfBo8Gc".into(),
            title: "Baba (Extended Mix)".into(),
            duration_seconds: Some(294.0),
            confidence: "review".into(),
            permission: "unknown".into(),
            ..Candidate::default()
        };
        let audio = || acquisition::PreviewAudio {
            url: "https://cdn.example.test/fresh-baba".into(),
            mime_type: "audio/mp4".into(),
            codec: None,
            bitrate_kbps: None,
            duration_seconds: Some(294.0),
            source_metadata: Some(json!({
                "provider":"youtube",
                "channelId":"UCvIxqipoA8we5fmf51HMp2Q",
                "channel":"Ralmm - Topic",
                "track":"Baba (Extended Mix)",
                "artist":"Ralmm, Emil Lassaria",
                "artists":["Ralmm","Emil Lassaria"],
                "descriptionCreditLine":"Ralmm, Emil Lassaria - Baba (Extended Mix)"
            })),
            resolved_title: Some("Baba (Extended Mix)".into()),
            resolved_provider_id: Some("CZg0jfBo8Gc".into()),
            chapters: Some(vec![]),
            selected_format_id: None,
            selected_format_has_video: false,
            expected_content_length: None,
            provider_session: None,
            headers: vec![],
        };
        let verify = |audio: &acquisition::PreviewAudio| {
            verify_resolved_identity(&track, &mut candidate(), audio, true).is_some()
        };
        let mut accepted = candidate();
        let proof = verify_resolved_identity(&track, &mut accepted, &audio(), true)
            .expect("complete fresh Topic identity should verify the exact mix");
        assert_eq!(proof.kind, RecordingProofKind::YoutubeMusicCatalog);
        assert!(verify(&audio()));

        let mut wrong_mix = audio();
        wrong_mix.resolved_title = Some("Baba (Radio Edit)".into());
        wrong_mix.source_metadata.as_mut().unwrap()["track"] = json!("Baba (Radio Edit)");
        wrong_mix.source_metadata.as_mut().unwrap()["descriptionCreditLine"] =
            json!("Ralmm, Emil Lassaria - Baba (Radio Edit)");
        assert!(!verify(&wrong_mix));

        let mut wrong_guest = audio();
        wrong_guest.source_metadata.as_mut().unwrap()["artists"] =
            json!(["Ralmm", "Emil Lassaria", "Guest Artist"]);
        wrong_guest.source_metadata.as_mut().unwrap()["descriptionCreditLine"] =
            json!("Ralmm, Emil Lassaria, Guest Artist - Baba (Extended Mix)");
        assert!(!verify(&wrong_guest));

        let mut wrong_runtime = audio();
        wrong_runtime.duration_seconds = Some(301.0);
        wrong_runtime.source_metadata.as_mut().unwrap()["duration"] = json!(301.0);
        assert!(!verify(&wrong_runtime));

        let mut wrong_channel = audio();
        wrong_channel.source_metadata.as_mut().unwrap()["channel"] = json!("Other Artist - Topic");
        wrong_channel.source_metadata.as_mut().unwrap()["channelId"] =
            json!("UC1234567890123456789012");
        assert!(!verify(&wrong_channel));

        let mut no_duration_mix = track.clone();
        no_duration_mix.duration_seconds = None;
        assert!(
            !crate::source_fallback::playback_music_catalog_recording_matches_verified_extractor(
                &no_duration_mix,
                &Candidate {
                    source_metadata: audio().source_metadata,
                    ..candidate()
                }
            )
        );
        assert!(
            verify_resolved_identity(&no_duration_mix, &mut candidate(), &audio(), true).is_none()
        );
    }

    #[test]
    fn accepted_catalog_proof_is_saved_and_cache_hit_requires_fresh_full_identity() {
        let (track, mut candidate, audio) = matthew_catalog_verification_fixture();
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(&directory.path().join("catalog-proof.sqlite")).unwrap();
        store.save_track(&track).unwrap();
        let fingerprint = recording_identity_fingerprint(&track).unwrap();
        let proof = verify_resolved_identity_with_aliases_and_proofs(
            &track,
            &[],
            &[],
            None,
            &mut candidate,
            &audio,
            true,
        )
        .unwrap();
        assert_eq!(proof.kind, RecordingProofKind::YoutubeMusicCatalog);
        assert_eq!(
            candidate.source_metadata.as_ref().unwrap()["channelIsVerified"],
            true
        );
        assert_eq!(candidate.uploader.as_deref(), Some("John Denver"));
        // The strict search matcher rejects this 5.574s difference. The exact
        // accepted result, including its integer quantization policy, is saved.
        assert!(!playback_recording_matches_with_aliases(
            &track,
            &[],
            &candidate
        ));
        remember_verified_source(
            &store,
            &track,
            &candidate,
            &audio,
            Some(&proof),
            Some(&fingerprint),
            None,
        );
        let mapping = store
            .verified_playback_source(&track.id, &fingerprint, "youtube")
            .unwrap()
            .unwrap();
        assert_eq!(
            mapping.verification_proof.as_ref().unwrap()["kind"],
            "youtube_music_catalog"
        );
        let proof_json = mapping.verification_proof.as_ref().unwrap();
        assert_eq!(proof_json["version"], 2);
        assert_eq!(proof_json["videoId"], "uZGRATckoBM");
        assert_eq!(proof_json["channelId"], "UC-cnCe5zradDZlcI8YZboBg");
        assert_eq!(proof_json["title"], "Matthew");
        assert_eq!(proof_json["durationSeconds"], 228.0);
        let anchors = parse_v2_youtube_recording_anchors(proof_json, "uZGRATckoBM").unwrap();
        assert_eq!(anchors.video_id, "uZGRATckoBM");
        assert_eq!(anchors.channel_id, "UC-cnCe5zradDZlcI8YZboBg");
        assert_eq!(anchors.title, "Matthew");
        assert_eq!(anchors.duration_seconds, 228.0);
        let remembered = remembered_candidate(&track, &mapping).unwrap();
        assert!(remembered
            .source_metadata
            .as_ref()
            .unwrap()
            .get("channel")
            .is_none());
        assert!(proof_json.get("matching").is_none());
        let mut checked = remembered.clone();
        let cache_proof = verify_resolved_identity_with_aliases_and_proofs(
            &track,
            &[],
            &[],
            None,
            &mut checked,
            &audio,
            true,
        )
        .unwrap();
        assert_eq!(cache_proof, proof);
        assert!(evaluate_candidate_gate_with_proofs(&track, &[], &[], None, &checked).accepted());

        let mut invalid_responses = Vec::new();
        for (field, value) in [
            ("artists", json!(["John Denver", "Wrong Guest"])),
            ("channel", json!("Other Official")),
            ("channelIsVerified", json!(false)),
            ("track", json!("Matthew (Live)")),
            ("track", json!("Matthew (Cover)")),
        ] {
            let mut invalid = audio.clone();
            invalid.source_metadata.as_mut().unwrap()[field] = value;
            invalid_responses.push(invalid);
        }
        let mut no_metadata = audio.clone();
        no_metadata.source_metadata = None;
        invalid_responses.push(no_metadata);
        let mut no_duration = audio.clone();
        no_duration.duration_seconds = None;
        invalid_responses.push(no_duration);
        let mut wrong_id = audio.clone();
        wrong_id.resolved_provider_id = Some("wrong000000".into());
        invalid_responses.push(wrong_id);
        for invalid in invalid_responses {
            // Even reusing a candidate with a previously verified channel must
            // not let any of that evidence stand in for the current response.
            let mut checked = candidate.clone();
            assert!(verify_resolved_identity_with_aliases_and_proofs(
                &track,
                &[],
                &[],
                None,
                &mut checked,
                &invalid,
                true,
            )
            .is_none());
            let mut checked = remembered.clone();
            assert!(verify_resolved_identity_with_aliases_and_proofs(
                &track,
                &[],
                &[],
                None,
                &mut checked,
                &invalid,
                true,
            )
            .is_none());
        }
    }

    #[test]
    fn shared_policy_topic_evidence_round_trips_for_cached_mapping_promotion() {
        let track = Track {
            id: "spotify:matthew-policy-cache".into(),
            provider: "spotify".into(),
            provider_id: "matthew-policy-cache".into(),
            title: "Matthew".into(),
            artist: "John Denver".into(),
            duration_seconds: Some(222.426),
            ..Track::default()
        };
        let mut candidate = Candidate {
            provider: "youtube".into(),
            id: "youtube:uZGRATckoBM".into(),
            url: "https://www.youtube.com/watch?v=uZGRATckoBM".into(),
            title: "John Denver - Matthew".into(),
            duration_seconds: Some(228.0),
            ..Candidate::default()
        };
        let audio = acquisition::PreviewAudio {
            url: "https://r1---fixture.googlevideo.com/videoplayback?sig=fixture".into(),
            mime_type: "audio/mp4".into(),
            codec: Some("mp4a.40.2".into()),
            bitrate_kbps: None,
            duration_seconds: Some(228.0),
            source_metadata: Some(json!({
                "provider":"youtube", "resolvedProviderId":"uZGRATckoBM",
                "sourceMetadataOrigin":"ytDlpFullInfo", "channel":"John Denver - Topic",
                "channelId":"UC-cnCe5zradDZlcI8YZboBg", "channelIsVerified":true,
                "artist":"John Denver", "artists":["John Denver"], "artistCount":1,
                "track":"Matthew", "descriptionCreditLine":"Matthew · John Denver",
                "duration":228.0
            })),
            resolved_title: Some("John Denver - Matthew".into()),
            resolved_provider_id: Some("uZGRATckoBM".into()),
            chapters: Some(vec![]),
            selected_format_id: Some("140".into()),
            selected_format_has_video: false,
            expected_content_length: None,
            provider_session: None,
            headers: vec![],
        };
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(&directory.path().join("topic-cache.sqlite")).unwrap();
        store.save_track(&track).unwrap();
        let level = crate::recording_match::MatchLevel::Balanced;
        let proof = policy_matching::verify(
            &track,
            &[],
            &[],
            None,
            &mut candidate,
            &audio,
            true,
            level,
            &store,
        )
        .expect("fresh Topic evidence should pass the shared resolved policy");
        assert!(candidate.source_metadata.as_ref().unwrap()["matching"].is_object());
        let fingerprint = recording_identity_fingerprint(&track).unwrap();
        remember_verified_source(
            &store,
            &track,
            &candidate,
            &audio,
            Some(&proof),
            Some(&fingerprint),
            None,
        );
        let mapping = store
            .verified_playback_source(&track.id, &fingerprint, "youtube")
            .unwrap()
            .unwrap();
        let proof_json = mapping.verification_proof.as_ref().unwrap();
        assert_eq!(proof_json.as_object().unwrap().len(), 6);
        let mut restored = remembered_candidate(&track, &mapping).unwrap();
        policy_matching::restore_evidence(&store, &track, &mut restored, level);
        assert_eq!(
            restored.source_metadata.as_ref().unwrap()["channel"],
            "John Denver - Topic"
        );
        assert_eq!(
            restored.source_metadata.as_ref().unwrap()["channelId"],
            "UC-cnCe5zradDZlcI8YZboBg"
        );
        assert!(policy_matching::cached_direct_allowed(
            &store,
            &track,
            &restored,
            level,
            Default::default()
        ));
        assert!(direct_youtube_mapped_anchors(&track, &restored, Some(proof_json), 2).is_some());

        let search_settings = Settings {
            matching_level: level,
            ..Settings::default()
        };
        assert_eq!(exact_search_mapping(&store, &track, &search_settings), None);
        let search_fingerprint = policy_matching::request_fingerprint(&track, level).unwrap();
        remember_verified_source(
            &store,
            &track,
            &candidate,
            &audio,
            Some(&proof),
            Some(&search_fingerprint),
            None,
        );
        let expected_video = (restored.source_metadata.as_ref().unwrap()["matching"]["assessment"]
            ["relationship"]
            == "exact")
            .then(|| "uZGRATckoBM".to_owned());
        assert_eq!(
            exact_search_mapping(&store, &track, &search_settings),
            expected_video
        );

        let mut other_level = restored.clone();
        policy_matching::restore_evidence(
            &store,
            &track,
            &mut other_level,
            crate::recording_match::MatchLevel::Flexible,
        );
        assert!(!policy_matching::cached_direct_allowed(
            &store,
            &track,
            &other_level,
            crate::recording_match::MatchLevel::Flexible,
            Default::default(),
        ));
        other_level.source_metadata.as_mut().unwrap()["matching"]["level"] = json!("flexible");
        assert!(policy_matching::cached_direct_allowed(
            &store,
            &track,
            &other_level,
            crate::recording_match::MatchLevel::Flexible,
            Default::default(),
        ));
        let strict_runtime = crate::recording_match::FlexibleMatchingOptions {
            allow_different_lengths: true,
            max_shorter_by_seconds: 0,
            max_longer_by_seconds: 0,
            ..Default::default()
        };
        // Length limits only widen Flexible, so zero limits keep a cached
        // source that matches inside the usual tolerance.
        assert!(policy_matching::cached_direct_allowed(
            &store,
            &track,
            &other_level,
            crate::recording_match::MatchLevel::Flexible,
            strict_runtime,
        ));
    }

    #[test]
    fn v2_youtube_recording_anchors_fail_closed_and_v1_catalog_remains_a_locator() {
        let valid = json!({"version":2,"kind":"youtube_music_catalog",
            "videoId":"uZGRATckoBM","channelId":"UC-cnCe5zradDZlcI8YZboBg",
            "title":"Matthew","durationSeconds":228.0});
        assert!(VerifiedRecordingProof::catalog_locator(
            Some(&valid),
            "uZGRATckoBM"
        ));
        assert!(parse_v2_youtube_recording_anchors(&valid, "aqz-KE-bpKQ").is_none());
        let invalid = [
            json!({"version":2,"kind":"youtube_music_catalog","videoId":"bad","channelId":"UC-cnCe5zradDZlcI8YZboBg","title":"Matthew","durationSeconds":228.0}),
            json!({"version":2,"kind":"youtube_music_catalog","videoId":"uZGRATckoBM","channelId":"UC-short","title":"Matthew","durationSeconds":228.0}),
            json!({"version":2,"kind":"youtube_music_catalog","videoId":"uZGRATckoBM","channelId":"UC-cnCe5zradDZlcI8YZboBg","title":"  ","durationSeconds":228.0}),
            json!({"version":2,"kind":"youtube_music_catalog","videoId":"uZGRATckoBM","channelId":"UC-cnCe5zradDZlcI8YZboBg","title":"!!!","durationSeconds":228.0}),
            json!({"version":2,"kind":"youtube_music_catalog","videoId":"uZGRATckoBM","channelId":"UC-cnCe5zradDZlcI8YZboBg","title":"Matthew","durationSeconds":null}),
            json!({"version":3,"kind":"youtube_music_catalog","videoId":"uZGRATckoBM","channelId":"UC-cnCe5zradDZlcI8YZboBg","title":"Matthew","durationSeconds":228.0}),
            json!({"version":2,"kind":"youtube_music_catalog","videoId":"uZGRATckoBM","channelId":"UC-cnCe5zradDZlcI8YZboBg","title":"Matthew","durationSeconds":228.0,"artists":["John Denver"]}),
        ];
        for proof in invalid {
            assert!(parse_v2_youtube_recording_anchors(&proof, "uZGRATckoBM").is_none());
            assert!(!VerifiedRecordingProof::catalog_locator(
                Some(&proof),
                "uZGRATckoBM"
            ));
        }
        let legacy = json!({"version":1,"kind":"youtube_music_catalog"});
        assert!(VerifiedRecordingProof::catalog_locator(
            Some(&legacy),
            "uZGRATckoBM"
        ));
    }

    #[test]
    fn v2_catalog_persistence_falls_back_to_v1_without_fresh_verified_channel_facts() {
        let (_, candidate, audio) = matthew_catalog_verification_fixture();
        let catalog_proof = VerifiedRecordingProof {
            kind: RecordingProofKind::YoutubeMusicCatalog,
        };
        assert!(catalog_proof.persisted(&candidate, &audio).is_some());
        for changed in [
            acquisition::PreviewAudio {
                source_metadata: None,
                ..audio.clone()
            },
            acquisition::PreviewAudio {
                source_metadata: Some(
                    json!({"provider":"youtube","channelId":"UC-cnCe5zradDZlcI8YZboBg","channelIsVerified":false}),
                ),
                ..audio.clone()
            },
            acquisition::PreviewAudio {
                source_metadata: Some(
                    json!({"provider":"youtube","channelId":"short","channelIsVerified":true}),
                ),
                ..audio.clone()
            },
            acquisition::PreviewAudio {
                resolved_title: Some(String::new()),
                ..audio.clone()
            },
            acquisition::PreviewAudio {
                resolved_title: Some("!!!".into()),
                ..audio.clone()
            },
            acquisition::PreviewAudio {
                duration_seconds: Some(f64::NAN),
                ..audio.clone()
            },
        ] {
            let persisted = catalog_proof.persisted(&candidate, &changed).unwrap();
            assert_eq!(persisted["version"], 1);
            assert_eq!(persisted["kind"], "youtube_music_catalog");
        }
        let mismatched_candidate = Candidate {
            id: "youtube:aqz-KE-bpKQ".into(),
            ..candidate
        };
        let persisted = catalog_proof
            .persisted(&mismatched_candidate, &audio)
            .unwrap();
        assert_eq!(persisted["version"], 1);
    }

    #[test]
    fn strong_non_catalog_proofs_keep_their_kind_and_anchor_fresh_youtube_identity() {
        let (_, candidate, audio) = matthew_catalog_verification_fixture();
        for kind in [
            RecordingProofKind::Recording,
            RecordingProofKind::VerifiedExtractor,
            RecordingProofKind::TopicCreditSuperset,
        ] {
            let proof = VerifiedRecordingProof { kind };
            let persisted = proof.persisted(&candidate, &audio).unwrap();
            assert_eq!(persisted["version"], 2);
            assert_eq!(
                persisted["kind"],
                match kind {
                    RecordingProofKind::Recording => "recording",
                    RecordingProofKind::VerifiedExtractor => "verified_extractor",
                    RecordingProofKind::TopicCreditSuperset => "topic_credit_superset",
                    _ => unreachable!(),
                }
            );
            let parsed = parse_v2_youtube_recording_anchors(&persisted, "uZGRATckoBM")
                .expect("persisted v2 proof parses cleanly");
            assert_eq!(parsed.kind, kind);
            assert!(!VerifiedRecordingProof::catalog_locator(
                Some(&persisted),
                "uZGRATckoBM"
            ));
        }

        let audio_without_badge = acquisition::PreviewAudio {
            source_metadata: Some(json!({
                "provider":"youtube",
                "channelId":"UC-cnCe5zradDZlcI8YZboBg"
            })),
            ..audio.clone()
        };
        for kind in [
            RecordingProofKind::Recording,
            RecordingProofKind::VerifiedExtractor,
        ] {
            assert_eq!(
                VerifiedRecordingProof { kind }
                    .persisted(&candidate, &audio_without_badge)
                    .unwrap()["version"],
                2
            );
        }

        for source_metadata in [
            Some(json!({"provider":"youtube","channelId":"short"})),
            None,
        ] {
            let changed = acquisition::PreviewAudio {
                source_metadata,
                ..audio.clone()
            };
            let persisted = VerifiedRecordingProof {
                kind: RecordingProofKind::Recording,
            }
            .persisted(&candidate, &changed)
            .unwrap();
            assert_eq!(persisted["version"], 1);
            assert_eq!(persisted["kind"], "recording");
        }
        assert!(VerifiedRecordingProof {
            kind: RecordingProofKind::ExplicitSource,
        }
        .persisted(&candidate, &audio)
        .is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn remembered_resolution_rejects_wrong_fresh_credit_before_any_cdn_probe() {
        use std::os::unix::fs::PermissionsExt;
        let (track, _, _) = matthew_catalog_verification_fixture();
        let mapping = crate::storage::VerifiedPlaybackSource {
            provider: "youtube".into(),
            provider_id: "uZGRATckoBM".into(),
            permanent_url: "https://www.youtube.com/watch?v=uZGRATckoBM".into(),
            verification_proof: Some(json!({"version":1,"kind":"youtube_music_catalog"})),
        };
        let candidate = remembered_candidate(&track, &mapping).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let store =
            Arc::new(Store::open(&directory.path().join("wrong-fresh-credit.sqlite")).unwrap());
        let connections = Arc::new(crate::connections::ConnectionManager::new(store.clone()));
        let acquisition = AcquisitionManager::new_for_playback_test(store.clone(), connections);
        let executable = directory.path().join("fake-yt-dlp");
        let output = json!({"id":"uZGRATckoBM","title":"Matthew","duration":228,
            "url":"https://rr1.googlevideo.com/videoplayback?fixture=wrong-guest",
            "acodec":"aac","vcodec":"none","protocol":"https","ext":"m4a",
            "channel_id":"UC-cnCe5zradDZlcI8YZboBg","channel":"John Denver",
            "channel_is_verified":true,"track":"Matthew","artists":["John Denver","Wrong Guest"]});
        std::fs::write(
            &executable,
            format!("#!/bin/sh\ncat <<'FIXTURE'\n{output}\nFIXTURE\n"),
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let settings = Settings {
            yt_dlp_path: executable.to_string_lossy().into(),
            matching_level: crate::recording_match::MatchLevel::Balanced,
            ..Settings::default()
        };
        let events = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let sink = events.clone();
        let trace = SourceTrace::new(None, None, None).with_test_sink(Arc::new(move |event| {
            sink.lock().unwrap().push(event);
        }));
        let (_sender, cancel) = watch::channel(false);
        let aliases = crate::artist_credit_aliases::VerifiedPlaybackArtistAliases::default();
        let result =
            crate::acquisition::with_playback_test_public_addresses(try_verified_candidate(
                &store,
                &acquisition,
                &track,
                &aliases,
                candidate,
                &settings,
                cancel,
                Some(&recording_identity_fingerprint(&track).unwrap()),
                &trace,
                PlaybackDeadline::after(Duration::from_secs(5)),
                2,
                None,
            ))
            .await;
        assert_eq!(
            result.err().as_deref(),
            Some("Verified source identity mismatch")
        );
        let events = events.lock().unwrap();
        assert!(events
            .iter()
            .any(|event| event["phase"] == "extraction_end"));
        assert!(events
            .iter()
            .any(|event| event["phase"] == "mapping_identity_check"
                && event["details"]["ok"] == false));
        assert!(!events.iter().any(|event| matches!(
            event["phase"].as_str(),
            Some("dns_stream_start" | "stream_probe_start")
        )));
    }

    #[test]
    fn catalog_verification_accepts_fractional_duration_only_inside_strict_window() {
        let (track, candidate, audio) = matthew_catalog_verification_fixture();
        for (duration, accepted) in [
            (226.75, true),
            (227.426, true),
            (227.75, false),
            (228.0, true),
            (229.0, false),
        ] {
            let mut candidate = candidate.clone();
            let mut audio = audio.clone();
            audio.duration_seconds = Some(duration);
            assert_eq!(
                verify_resolved_identity_with_aliases_and_proofs(
                    &track,
                    &[],
                    &[],
                    None,
                    &mut candidate,
                    &audio,
                    true,
                )
                .is_some(),
                accepted,
                "duration {duration}"
            );
        }
    }

    #[tokio::test]
    async fn parallel_provider_traces_share_two_costly_extractions_per_request() {
        let trace = SourceTrace::new(None, None, None);
        let mut attempts = Vec::new();
        for provider in ["youtube", "soundcloud", "youtube", "soundcloud"] {
            let trace = trace.clone().with_event_provider(provider);
            attempts.push(tokio::spawn(async move { trace.try_spend_extraction() }));
        }
        let mut spent = 0;
        for attempt in attempts {
            spent += usize::from(attempt.await.unwrap());
        }
        assert_eq!(spent, 2);
        assert!(!trace.try_spend_extraction());
        assert!(SourceTrace::new(None, None, None).try_spend_extraction());
    }

    #[test]
    fn remembered_sources_require_canonical_urls_and_transient_errors_do_not_invalidate() {
        let track = Track {
            title: "Song".into(),
            ..Track::default()
        };
        let mapping = crate::storage::VerifiedPlaybackSource {
            provider: "youtube".into(),
            provider_id: "4-XSYttqtls".into(),
            permanent_url: "https://www.youtube.com/watch?v=4-XSYttqtls".into(),
            verification_proof: None,
        };
        assert_eq!(
            remembered_candidate(&track, &mapping).unwrap().id,
            "youtube:4-XSYttqtls"
        );
        let signed = crate::storage::VerifiedPlaybackSource {
            permanent_url: "https://www.youtube.com/watch?v=4-XSYttqtls&sig=temporary".into(),
            ..mapping.clone()
        };
        assert!(remembered_candidate(&track, &signed).is_none());
        assert!(is_definitive_source_failure("HTTP 404: video not found"));
        assert!(is_definitive_source_failure("The video is unavailable"));
        assert!(is_definitive_source_failure(
            "Verified source identity mismatch"
        ));
        assert!(is_definitive_source_failure("Video has been removed"));
        assert!(!is_definitive_source_failure("HTTP 429: rate limited"));
        assert!(!is_definitive_source_failure("temporarily unavailable"));
        assert!(!is_definitive_source_failure("HTTP 403 unavailable"));
        assert!(!is_definitive_source_failure(
            "Audio source format is unavailable; refresh or choose another source"
        ));
        assert!(!is_definitive_source_failure(
            "Audio extraction helper not found"
        ));
        assert!(!is_definitive_source_failure(
            "Audio source recording identity could not be verified; choose another source"
        ));
        assert!(!is_definitive_source_failure(
            "network connection timed out"
        ));
    }

    #[test]
    fn same_candidate_retry_accepts_only_typed_source_format_denial_as_new_eligibility() {
        use crate::playback_failure::{classify, FailureCategory, FailureScope};
        for error in [
            "Audio source format is unavailable; refresh or choose another source",
            "Requested format is not available",
            "No suitable formats were returned",
        ] {
            let failure = classify(error);
            assert_eq!(failure.category, FailureCategory::UnsupportedAudio);
            assert_eq!(failure.scope, FailureScope::Source);
            assert!(failure.retryable);
            assert!(should_retry_same_candidate(error), "{error}");
        }
        for error in [
            "Cancelled",
            "The resolved audio source identity does not match this recording",
            "This source has no supported audio stream",
            "No playable audio match was found",
            "Audio source is private; choose another source",
            "Audio source was removed; choose another source",
            "The provider requires sign-in verification for this source. Choose another source.",
            crate::playback_failure::YOUTUBE_SUPPORT_OUTDATED,
            "Audio output device failed",
            "Audio source storage operation failed",
            "Unsupported audio format",
            "The default format was denied",
        ] {
            assert!(!should_retry_same_candidate(error), "{error}");
        }
    }

    #[test]
    fn sanitized_transient_extractor_failures_still_earn_one_same_candidate_retry() {
        for raw in [
            "ERROR: unable to download video data: HTTP Error 403: Forbidden",
            "HTTP Error 429 Too Many Requests",
            "network connection failed",
        ] {
            let safe = crate::playback_failure::safe_extractor_error(raw);
            assert!(should_retry_same_candidate(&safe), "{safe}");
        }
        for error in [
            "Audio source access was denied; refresh or choose another source",
            "Audio source network connection failed",
            "Audio source rate limit reached",
        ] {
            assert!(should_retry_same_candidate(error), "{error}");
        }
    }

    #[test]
    fn same_candidate_retry_is_limited_to_transient_stream_failures() {
        for error in [
            "Audio source denied stream access (HTTP 403)",
            "Audio source denied stream access (HTTP 410)",
            "Audio stream resolution timed out",
            "Audio stream access check failed",
        ] {
            assert!(should_retry_same_candidate(error), "{error}");
        }
        for status in [301, 302, 303, 307, 308] {
            let error = format!("Audio source denied stream access (HTTP {status})");
            assert_eq!(explicit_redirect_status(&error), Some(status));
            assert!(!should_retry_same_candidate(&error), "{error}");
        }
        for error in [
            "Cancelled",
            "Track not found: id",
            "Source URL is invalid",
            "Unsupported audio format",
        ] {
            assert!(!should_retry_same_candidate(error), "{error}");
        }
    }

    #[test]
    fn expired_provider_deadline_stops_same_candidate_retry() {
        let timeout = "Audio stream resolution timed out";
        let request_deadline = PlaybackDeadline::after(Duration::from_secs(20));
        let expired_provider = PlaybackDeadline::after(Duration::ZERO);

        assert!(!can_retry_same_candidate(timeout, expired_provider));
        assert!(can_retry_same_candidate(timeout, request_deadline));
        assert!(can_retry_same_candidate(
            "Audio source denied stream access (HTTP 403)",
            request_deadline
        ));

        let mut failures = SerialResolutionFailures::default();
        failures.record(timeout.into());
        failures.record(PLAYBACK_DEADLINE_MESSAGE.into());
        assert_eq!(failures.finish(false), timeout);
    }

    #[test]
    fn redirect_failure_is_preserved_when_later_candidate_budget_is_exhausted() {
        let redirect = "Audio source denied stream access (HTTP 302)";
        assert!(!should_retry_same_candidate(redirect));

        // The serial resolver can reach another candidate after this failure;
        // if its shared extraction budget is spent, the first concrete source
        // failure remains the reported cause rather than budget exhaustion.
        let mut failures = SerialResolutionFailures::default();
        failures.record(redirect.into());
        failures.record(EXTRACTION_ATTEMPTS_EXHAUSTED.into());
        assert_eq!(failures.finish(false), redirect);
    }

    #[tokio::test]
    async fn spotify_role_task_is_joined_before_search_gate_and_raw_candidate_is_preserved() {
        use serde::{de::DeserializeOwned, Serialize};
        fn overlay<T: Default + Serialize + DeserializeOwned>(input: &Value) -> T {
            let mut value = serde_json::to_value(T::default()).unwrap();
            value
                .as_object_mut()
                .unwrap()
                .extend(input.as_object().unwrap().clone());
            serde_json::from_value(value).unwrap()
        }
        let fixture: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/spotify-halka-role-context.json"
        ))
        .unwrap();
        let track: Track = overlay(&fixture["freshRequestProjection"]);
        let candidate: Candidate = overlay(&fixture["candidate"]);
        let raw_candidate = serde_json::to_value(&candidate).unwrap();
        let context = spotify_role_context::SpotifyTrackRoleContext::from_operation_for_track(
            &track,
            &fixture["operation"],
        )
        .unwrap();
        let trace = SourceTrace::new(None, None, None);
        let task_trace = trace.clone();
        let task_track = track.clone();
        trace.store_spotify_track_role_task(
            tokio::time::Instant::now() + Duration::from_secs(1),
            tokio::spawn(async move {
                let completion = SpotifyRoleTaskCompletion::new(task_trace.clone());
                tokio::time::sleep(Duration::from_millis(5)).await;
                let available =
                    task_trace.remember_spotify_track_role_context(&task_track, context);
                assert!(available);
                completion.finish(available);
            }),
        );

        let available = trace
            .await_spotify_track_role_context(&track)
            .await
            .expect("the candidate gate waits for its bounded role read");
        assert_eq!(
            available.performer_names(),
            ["Sunidhi Chauhan", "Divya Kumar"]
        );

        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(&directory.path().join("spotify-role-gate.sqlite")).unwrap();
        let (gate, diagnostic) = policy_matching::evaluate_with_diagnostics_trace_and_options(
            &track,
            &[],
            &[],
            None,
            &candidate,
            crate::recording_match::MatchLevel::Balanced,
            &store,
            crate::recording_match::FlexibleMatchingOptions::default(),
            &trace,
        );
        assert_eq!(
            diagnostic.dimensions.artists,
            crate::recording_match::Comparison::Agree
        );
        assert!(
            gate.accepted(),
            "role-correct metadata must reach inspection"
        );
        assert_eq!(serde_json::to_value(&candidate).unwrap(), raw_candidate);
    }

    #[tokio::test]
    async fn spotify_role_completion_is_shared_across_waiters_and_dropped_waiters_do_not_abort_it()
    {
        use serde::{de::DeserializeOwned, Serialize};
        fn overlay<T: Default + Serialize + DeserializeOwned>(input: &Value) -> T {
            let mut value = serde_json::to_value(T::default()).unwrap();
            value
                .as_object_mut()
                .unwrap()
                .extend(input.as_object().unwrap().clone());
            serde_json::from_value(value).unwrap()
        }
        let fixture: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/spotify-halka-role-context.json"
        ))
        .unwrap();
        let track: Track = overlay(&fixture["freshRequestProjection"]);
        let context = spotify_role_context::SpotifyTrackRoleContext::from_operation_for_track(
            &track,
            &fixture["operation"],
        )
        .unwrap();
        let trace = SourceTrace::new(None, None, None);
        let producer_trace = trace.clone();
        let producer_track = track.clone();
        let producer = tokio::spawn(async move {
            let completion = SpotifyRoleTaskCompletion::new(producer_trace.clone());
            tokio::time::sleep(Duration::from_millis(20)).await;
            let available =
                producer_trace.remember_spotify_track_role_context(&producer_track, context);
            completion.finish(available);
        });
        trace.store_spotify_track_role_task(
            tokio::time::Instant::now() + Duration::from_secs(1),
            producer,
        );

        let first_trace = trace.clone();
        let first_track = track.clone();
        let first = tokio::spawn(async move {
            first_trace
                .await_spotify_track_role_context(&first_track)
                .await
        });
        let second_trace = trace.clone();
        let second_track = track.clone();
        let second = tokio::spawn(async move {
            second_trace
                .await_spotify_track_role_context(&second_track)
                .await
        });
        tokio::time::sleep(Duration::from_millis(2)).await;
        first.abort();
        let available = tokio::time::timeout(Duration::from_secs(1), second)
            .await
            .expect("a dropped peer waiter must not cancel shared role work")
            .unwrap()
            .expect("the other waiter receives the exact request result");
        assert_eq!(
            available.performer_names(),
            ["Sunidhi Chauhan", "Divya Kumar"]
        );

        let failed = SourceTrace::new(None, None, None);
        let failed_producer = failed.clone();
        failed.store_spotify_track_role_task(
            tokio::time::Instant::now() + Duration::from_secs(1),
            tokio::spawn(async move {
                let completion = SpotifyRoleTaskCompletion::new(failed_producer);
                tokio::time::sleep(Duration::from_millis(2)).await;
                completion.finish(false);
            }),
        );
        assert!(failed
            .await_spotify_track_role_context(&track)
            .await
            .is_none());

        let timed = SourceTrace::new(None, None, None);
        let timed_producer = timed.clone();
        let timed_track = track.clone();
        let timed_context =
            spotify_role_context::SpotifyTrackRoleContext::from_operation_for_track(
                &track,
                &fixture["operation"],
            )
            .unwrap();
        timed.store_spotify_track_role_task(
            tokio::time::Instant::now() + Duration::from_secs(1),
            tokio::spawn(async move {
                let completion = SpotifyRoleTaskCompletion::new(timed_producer.clone());
                tokio::time::sleep(Duration::from_millis(20)).await;
                let available =
                    timed_producer.remember_spotify_track_role_context(&timed_track, timed_context);
                completion.finish(available);
            }),
        );
        assert!(tokio::time::timeout(
            Duration::from_millis(1),
            timed.await_spotify_track_role_context(&track)
        )
        .await
        .is_err());
        assert!(
            timed
                .await_spotify_track_role_context(&track)
                .await
                .is_some(),
            "a timed out waiter must not cancel the shared bounded task"
        );

        let expired = SourceTrace::new(None, None, None);
        let expired_producer = expired.clone();
        let expired_track = track.clone();
        let expired_context =
            spotify_role_context::SpotifyTrackRoleContext::from_operation_for_track(
                &track,
                &fixture["operation"],
            )
            .unwrap();
        expired.store_spotify_track_role_task(
            tokio::time::Instant::now() + Duration::from_millis(5),
            tokio::spawn(async move {
                let completion = SpotifyRoleTaskCompletion::new(expired_producer.clone());
                tokio::time::sleep(Duration::from_millis(20)).await;
                let available = expired_producer
                    .remember_spotify_track_role_context(&expired_track, expired_context);
                completion.finish(available);
            }),
        );
        assert!(
            expired
                .await_spotify_track_role_context(&track)
                .await
                .is_none(),
            "waiters stop at the shared absolute role deadline"
        );
    }
}

#[cfg(test)]
mod scheduling_tests {
    use super::*;
    #[test]
    fn playback_uses_short_fallback_grace_but_preload_uses_handoff_budget() {
        let settings = Settings::default();
        let ordinary = SourceTrace::new(None, None, None);
        assert_eq!(
            ordinary.fallback_grace(&settings),
            Duration::from_millis(1500)
        );

        let handoff = tokio::time::Instant::now() + Duration::from_secs(45);
        let prepared = SourceTrace::new(Some("preparation:test".into()), None, None)
            .with_preparation_handoff(handoff);
        let grace = prepared.fallback_grace(&settings);
        assert!(grace <= Duration::from_secs(43));

        let short_handoff = tokio::time::Instant::now() + Duration::from_secs(1);
        let late_preparation = SourceTrace::new(Some("preparation:late".into()), None, None)
            .with_preparation_handoff(short_handoff);
        assert_eq!(late_preparation.fallback_grace(&settings), Duration::ZERO);

        let expired = SourceTrace::new(Some("preparation:expired".into()), None, None)
            .with_preparation_handoff(tokio::time::Instant::now());
        assert_eq!(expired.fallback_grace(&settings), Duration::ZERO);
    }
    async fn ready(value: &str, delay: u64) -> Result<String, String> {
        tokio::time::sleep(Duration::from_millis(delay)).await;
        Ok(value.into())
    }
    #[tokio::test]
    async fn losing_attempt_is_dropped() {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };
        struct Guard(Arc<AtomicBool>);
        impl Drop for Guard {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Relaxed);
            }
        }
        let dropped = Arc::new(AtomicBool::new(false));
        let guard = Guard(dropped.clone());
        let preferred = async move {
            let _guard = guard;
            std::future::pending::<Result<String, String>>().await
        };
        assert_eq!(
            prefer_with_grace(
                Box::pin(preferred),
                Box::pin(ready("fallback", 0)),
                Duration::ZERO,
            )
            .await
            .unwrap(),
            "fallback"
        );
        assert!(dropped.load(Ordering::Relaxed));
    }
    #[test]
    fn exact_bandcamp_album_lookup_is_claimed_once_across_operation_branches() {
        let trace = SourceTrace::new(None, None, None);
        let branch = trace.clone();
        assert!(trace.claim_bandcamp_linked_album_lookup());
        assert!(!branch.claim_bandcamp_linked_album_lookup());
        assert!(!trace.claim_bandcamp_linked_album_lookup());
    }

    #[test]
    fn fallback_chain_retains_later_sources_in_configured_order() {
        let mut settings = Settings::default();
        settings.streaming_fallback_enabled = true;
        let fallbacks = vec!["youtube".into(), "soundcloud".into(), "bandcamp".into()];
        let chain = ordered_fallback_settings(&settings, &fallbacks);
        assert_eq!(chain.preferred_streaming_source, "youtube");
        assert!(chain.streaming_fallback_enabled);
        assert_eq!(
            crate::source_fallback::provider_order(
                &chain.preferred_streaming_source,
                chain.streaming_fallback_enabled,
                &chain.streaming_fallback_sources,
                false,
            ),
            vec!["soundcloud", "bandcamp"]
        );
    }

    #[test]
    fn soundcloud_search_cap_is_limited_to_verified_musicbrainz_fallbacks() {
        let recording_id = "2e9d5495-ce53-4b4f-89f6-2a24858f7307";
        let track = Track {
            provider: "musicbrainz".into(),
            provider_id: recording_id.into(),
            id: format!("musicbrainz:{recording_id}"),
            source_url: format!("https://musicbrainz.org/recording/{recording_id}"),
            duration_seconds: Some(718.226),
            provenance: json!({
                "catalog": {
                    "provider": "musicbrainz",
                    "recordingId": recording_id,
                    "verified": true,
                    "video": false,
                },
            }),
            ..Track::default()
        };
        let trace = SourceTrace::new(None, None, None);
        let sources = ["youtube".into(), "soundcloud".into(), "bandcamp".into()];
        let fallbacks = crate::source_fallback::provider_order("youtube", true, &sources, false);
        let fallback_trace = trace
            .clone()
            .with_automatic_fallback_search(&track, &fallbacks);
        assert_eq!(
            fallback_trace.provider_search_timeout("soundcloud"),
            Some(Duration::from_secs(8))
        );
        assert_eq!(fallback_trace.provider_search_timeout("youtube"), None);
        assert_eq!(trace.provider_search_timeout("soundcloud"), None);

        let soundcloud_preferred =
            crate::source_fallback::provider_order("soundcloud", true, &sources, false);
        assert_eq!(
            trace
                .clone()
                .with_automatic_fallback_search(&track, &soundcloud_preferred)
                .provider_search_timeout("soundcloud"),
            None,
        );

        let mut edited = track.clone();
        edited.provenance["manualFields"] = json!({"artistCredits": true});
        let mut wrong_recording = track.clone();
        wrong_recording.provenance["catalog"]["recordingId"] =
            json!("d878c401-949a-4187-9afa-2a7f9a122518");
        let mut unknown_duration = track.clone();
        unknown_duration.duration_seconds = None;
        let other_provider = Track {
            provider: "spotify".into(),
            ..track
        };
        for excluded in [edited, wrong_recording, unknown_duration, other_provider] {
            assert_eq!(
                trace
                    .clone()
                    .with_automatic_fallback_search(&excluded, &fallbacks)
                    .provider_search_timeout("soundcloud"),
                None,
            );
        }
    }

    #[tokio::test]
    async fn preferred_wins_inside_grace() {
        assert_eq!(
            prefer_with_grace(
                Box::pin(ready("preferred", 5)),
                Box::pin(ready("fallback", 0)),
                Duration::from_millis(50)
            )
            .await
            .unwrap(),
            "preferred"
        );
    }
    #[tokio::test]
    async fn ready_fallback_is_selected_when_preferred_arrives_after_grace() {
        assert_eq!(
            prefer_with_grace(
                Box::pin(ready("preferred", 40)),
                Box::pin(ready("fallback", 0)),
                Duration::from_millis(5)
            )
            .await
            .unwrap(),
            "fallback"
        );
    }
    #[tokio::test]
    async fn stalled_preferred_does_not_block_fallback() {
        assert_eq!(
            prefer_with_grace(
                Box::pin(std::future::pending::<Result<String, String>>()),
                Box::pin(ready("fallback", 0)),
                Duration::ZERO,
            )
            .await
            .unwrap(),
            "fallback"
        );
    }
    #[tokio::test]
    async fn definitive_failure_skips_grace() {
        assert_eq!(
            prefer_with_grace(
                Box::pin(async { Err("unavailable".into()) }),
                Box::pin(ready("fallback", 0)),
                Duration::from_secs(10)
            )
            .await
            .unwrap(),
            "fallback"
        );
    }
    #[tokio::test]
    async fn failed_fallback_preserves_preferred() {
        assert_eq!(
            prefer_with_grace(
                Box::pin(ready("preferred", 0)),
                Box::pin(async { Err("unavailable".into()) }),
                Duration::ZERO
            )
            .await
            .unwrap(),
            "preferred"
        );
    }
}

#[cfg(test)]
mod failed_candidate_request_tests {
    use super::*;
    #[test]
    fn failed_candidates_are_provider_scoped_and_do_not_poison_other_requests() {
        let first = Candidate {
            id: "youtube:abcdefghijk".into(),
            provider: "youtube".into(),
            ..Candidate::default()
        };
        let second = Candidate {
            id: "youtube:lmnopqrstuv".into(),
            provider: "youtube".into(),
            ..Candidate::default()
        };
        let failed = vec![FailedPlaybackCandidate {
            provider: first.provider.clone(),
            id: first.id.clone(),
        }];
        assert!(validate_failed_candidates(&failed).is_ok());
        assert!(candidate_failed(&first, &failed));
        assert!(!candidate_failed(&second, &failed));
        assert!(!candidate_failed(
            &Candidate {
                provider: "soundcloud".into(),
                ..first.clone()
            },
            &failed
        ));
        assert!(
            !candidate_failed(&first, &[]),
            "independent requests retain original verified candidate/cache eligibility"
        );
        let eligible =
            eligible_after_webview_failure(vec![first.clone(), second.clone()], &failed, None, 2);
        assert_eq!(eligible[0].id, second.id);
        let mapping = crate::storage::VerifiedPlaybackSource {
            provider: "youtube".into(),
            provider_id: "abcdefghijk".into(),
            permanent_url: "https://www.youtube.com/watch?v=abcdefghijk".into(),
            verification_proof: None,
        };
        let track = Track::default();
        assert!(remembered_for_request(&track, &mapping, &failed).is_none());
        assert!(remembered_for_request(&track, &mapping, &[]).is_some());

        assert!(validate_failed_candidates(&vec![failed[0].clone(); 3]).is_err());
        assert!(validate_failed_candidates(&[FailedPlaybackCandidate {
            provider: "youtube".into(),
            id: "bad\nidentity".into()
        }])
        .is_err());
    }
}

#[cfg(test)]
#[path = "playback_direct_youtube_tests.rs"]
mod direct_youtube_integration_tests;

#[cfg(test)]
#[path = "playback_mapped_direct_live_tests.rs"]
mod mapped_direct_live_tests;

#[cfg(all(test, unix))]
#[path = "playback_saved_startup_tests.rs"]
mod saved_startup_tests;

#[cfg(test)]
mod catalog_alias_priority_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[tokio::test]
    async fn verified_catalog_candidate_is_ready_before_parallel_fallback_can_spend_slots() {
        let pass = AliasResolutionPass::default();
        let trace = SourceTrace::new(None, None, None);
        let verified_credit = Arc::new(AtomicBool::new(false));
        let prepared_credit = verified_credit.clone();
        let (_stop, cancel) = watch::channel(false);
        let deadline = PlaybackDeadline::after(Duration::from_secs(5));
        assert!(pass.claim_fresh_alias_attempt());
        assert!(pass.start_alias_lookahead(async move {
            tokio::time::sleep(Duration::from_millis(5)).await;
            prepared_credit.store(true, Ordering::Release);
            Ok(())
        }));
        assert_eq!(
            pass.wait_for_alias_headstart(cancel, deadline).await,
            Some(Ok(()))
        );
        assert_eq!(trace.extraction_attempts_used(), 0);
        // Before preparation this preferred provider would spend a slot on an
        // unverified provisional row. The fallback could consume the other one
        // before the complete-credit recording became eligible.
        let preferred = async {
            assert!(trace.try_spend_extraction());
            if verified_credit.load(Ordering::Acquire) {
                Ok("verified recording")
            } else {
                Err(SOURCE_IDENTITY_REJECTED.to_owned())
            }
        };
        let fallback = async {
            assert!(trace.try_spend_extraction());
            Err("Fallback source unavailable".to_owned())
        };
        assert_eq!(
            prefer_with_grace(
                Box::pin(preferred),
                Box::pin(fallback),
                Duration::from_millis(10)
            )
            .await
            .unwrap(),
            "verified recording"
        );
        assert!(trace.extraction_attempts_used() <= 2);
    }

    #[tokio::test]
    async fn optional_alias_timeout_does_not_restart_or_exhaust_original_deadline() {
        let pass = AliasResolutionPass::default();
        let (_stop, cancel) = watch::channel(false);
        let deadline = PlaybackDeadline::after(Duration::from_secs(5));
        let original = deadline.instant();
        let (dropped_tx, mut dropped_rx) = tokio::sync::oneshot::channel();
        assert!(pass.claim_fresh_alias_attempt());
        let drop_signal = DropSignal(Some(dropped_tx));
        assert!(pass.start_alias_lookahead(async move {
            let _drop_signal = drop_signal;
            std::future::pending::<()>().await;
            Ok(())
        }));
        assert_eq!(
            pass.wait_for_alias_headstart(cancel, deadline).await,
            Some(Err("Alias lookup still pending".into()))
        );
        assert_eq!(deadline.instant(), original);
        assert!(deadline.remaining() > Duration::from_secs(2));
        assert!(
            dropped_rx.try_recv().is_err(),
            "2s head start retains lookup"
        );
        assert!(pass.has_alias_lookahead());
        drop(pass);
        assert!(
            dropped_rx.await.is_ok(),
            "dropping the resolution pass aborts lookup"
        );
    }

    #[tokio::test]
    async fn alias_preparation_cancellation_and_original_deadline_remain_terminal() {
        let pass = AliasResolutionPass::default();
        let (stop, cancel) = watch::channel(false);
        stop.send_replace(true);
        let (dropped_tx, dropped_rx) = tokio::sync::oneshot::channel();
        assert!(pass.claim_fresh_alias_attempt());
        let drop_signal = DropSignal(Some(dropped_tx));
        assert!(pass.start_alias_lookahead(async move {
            let _drop_signal = drop_signal;
            std::future::pending::<()>().await;
            Ok(())
        }));
        assert_eq!(
            pass.wait_for_alias_headstart(cancel, PlaybackDeadline::after(Duration::from_secs(5)))
                .await,
            Some(Err("Cancelled".into()))
        );
        assert!(dropped_rx.await.is_ok());

        let pass = AliasResolutionPass::default();
        let (_stop, cancel) = watch::channel(false);
        let (dropped_tx, dropped_rx) = tokio::sync::oneshot::channel();
        assert!(pass.claim_fresh_alias_attempt());
        let drop_signal = DropSignal(Some(dropped_tx));
        assert!(pass.start_alias_lookahead(async move {
            let _drop_signal = drop_signal;
            std::future::pending::<()>().await;
            Ok(())
        }));
        let deadline = PlaybackDeadline::after(Duration::from_secs(5));
        assert_eq!(
            pass.wait_for_alias_lookahead(cancel, deadline).await,
            Some(Err("Alias lookup deadline exceeded".into()))
        );
        assert!(dropped_rx.await.is_ok());
        assert!(deadline.remaining() > Duration::from_secs(2));
        assert!(deadline.remaining() < Duration::from_secs(4));
    }

    #[test]
    fn explicit_storage_failure_survives_provider_merging_and_serial_deadline() {
        use crate::playback_failure::{
            classify, safe_extractor_error, FailureCategory, FailureScope,
        };
        let storage = safe_extractor_error("Disk quota exceeded: /private/token");
        assert_eq!(storage, "Audio source storage operation failed");
        for other in [
            "Monochrome catalog connection failed",
            PLAYBACK_DEADLINE_MESSAGE,
        ] {
            for (first, second) in [(storage.as_str(), other), (other, storage.as_str())] {
                let result = merge_resolution_errors(first.into(), second.into());
                assert_eq!(result, storage);
                let failure = classify(&result);
                assert_eq!(failure.category, FailureCategory::Storage);
                assert_eq!(failure.scope, FailureScope::Global);
            }
        }
        assert_eq!(
            merge_resolution_errors(storage.clone(), "Cancelled".into()),
            "Cancelled"
        );
        assert_eq!(
            merge_resolution_errors("Cancelled".into(), storage.clone()),
            "Cancelled"
        );
        let mut failures = SerialResolutionFailures::default();
        failures.record(storage.clone());
        failures.record("Monochrome catalog connection failed".into());
        assert_eq!(failures.deadline(), storage);
        assert_eq!(failures.finish(false), storage);
        let full = crate::playback_failure::EXTRACTOR_TEMP_STORAGE_FULL;
        assert_eq!(merge_resolution_errors(storage, full.into()), full);
        let mut exhausted = SerialResolutionFailures::default();
        exhausted.record(full.into());
        exhausted.record(PLAYBACK_DEADLINE_MESSAGE.into());
        assert_eq!(exhausted.deadline(), full);
        assert_eq!(exhausted.finish(false), full);
        let mut no_storage = SerialResolutionFailures::default();
        no_storage.record(safe_extractor_error(
            "[PYI-123:ERROR] Failed to extract libpython: decompression failed",
        ));
        assert_eq!(no_storage.deadline(), PLAYBACK_DEADLINE_MESSAGE);
        assert_ne!(
            classify(&no_storage.finish(false)).category,
            FailureCategory::Storage
        );
    }

    #[tokio::test]
    async fn storage_failure_never_overrides_an_available_provider() {
        for early_preferred in [true, false] {
            for preferred_succeeds in [true, false] {
                let preferred = async move {
                    tokio::time::sleep(Duration::from_millis(if early_preferred { 1 } else { 4 }))
                        .await;
                    if preferred_succeeds {
                        Ok(17u8)
                    } else {
                        Err("Audio source storage operation failed".into())
                    }
                };
                let fallback = async move {
                    tokio::time::sleep(Duration::from_millis(if early_preferred { 4 } else { 1 }))
                        .await;
                    if preferred_succeeds {
                        Err("Audio source storage operation failed".into())
                    } else {
                        Ok(17u8)
                    }
                };
                assert_eq!(
                    prefer_with_grace(
                        Box::pin(preferred),
                        Box::pin(fallback),
                        Duration::from_millis(10)
                    )
                    .await
                    .unwrap(),
                    17
                );
            }
        }
    }

    #[test]
    fn source_rescue_is_single_distinct_provider_and_never_unpins_a_source() {
        let drm = "Audio source is DRM protected; choose another source";
        let trace = SourceTrace::new(None, None, None);
        assert!(trace.try_spend_extraction_for("soundcloud"));
        trace.note_source_failure("soundcloud", drm, false);
        assert!(trace.try_spend_extraction_for("soundcloud"));
        assert!(!trace.try_spend_extraction_for("soundcloud"));
        assert!(trace.try_spend_extraction_for("youtube"));
        assert!(!trace.try_spend_extraction_for("bandcamp"));
        assert_eq!(trace.extraction_attempts_used(), 3);
        assert!(!should_retry_same_candidate(drm));
        let pinned = SourceTrace::new(None, None, None);
        assert!(pinned.try_spend_extraction_for("soundcloud"));
        pinned.note_source_failure("soundcloud", drm, true);
        assert!(pinned.try_spend_extraction_for("soundcloud"));
        assert!(!pinned.try_spend_extraction_for("youtube"));
        let ordinary = SourceTrace::new(None, None, None);
        ordinary.note_source_failure("soundcloud", "Audio source extraction failed", false);
        assert!(ordinary.try_spend_extraction_for("soundcloud"));
        assert!(ordinary.try_spend_extraction_for("soundcloud"));
        assert!(!ordinary.try_spend_extraction_for("youtube"));
    }

    #[test]
    fn mixed_source_failures_preserve_identity_evidence_without_unpinning() {
        let drm = "Audio source is DRM protected; choose another source";
        assert_eq!(
            final_resolution_failure(drm.into(), false, true, true),
            "One source is DRM protected; other candidates failed recording identity verification."
        );
        assert_eq!(final_resolution_failure(drm.into(), true, true, true), drm);
        assert_eq!(
            final_resolution_failure(drm.into(), false, false, true),
            drm
        );
        assert_eq!(
            final_resolution_failure("Cancelled".into(), false, true, true),
            "Cancelled"
        );
    }

    #[test]
    fn configured_provider_order_keeps_one_distinct_rescue_for_source_failures() {
        let configured = vec![
            "youtube".to_owned(),
            "soundcloud".to_owned(),
            "bandcamp".to_owned(),
        ];
        for primary in ["youtube", "soundcloud"] {
            let order = std::iter::once(primary.to_owned())
                .chain(crate::source_fallback::provider_order(
                    primary,
                    true,
                    &configured,
                    false,
                ))
                .collect::<Vec<_>>();
            assert!(order.len() >= 2);
            for error in [
                "Audio source access was denied; refresh or choose another source",
                "Audio source is unavailable; choose another source",
                "Audio source is private; choose another source",
                "Audio source was removed; choose another source",
                "Audio source format is unavailable; refresh or choose another source",
                "Audio source recording identity could not be verified; choose another source",
                "No audio results were returned by the available providers. Open the catalog source or choose another source.",
                "Audio results were found, but none could be verified as the requested recording and version. Open the catalog source or choose another source.",
                "Verified source identity mismatch",
                "The resolved audio source identity does not match this recording",
            ] {
                let trace = SourceTrace::new(None, None, None);
                assert!(trace.try_spend_extraction_for(&order[0]));
                trace.note_source_failure(&order[0], error, false);
                assert!(trace.try_spend_extraction_for(&order[0]));
                assert!(!trace.try_spend_extraction_for(&order[0]));
                assert!(
                    trace.try_spend_extraction_for(&order[1]),
                    "{primary}: {error}"
                );
                assert!(!trace.try_spend_extraction_for(&order[2]));
                assert_eq!(trace.extraction_attempts_used(), 3);
            }
        }
        for error in [
            "Cancelled",
            "Audio output device failed",
            "Audio source storage operation failed",
            "Audio source extraction failed",
        ] {
            let trace = SourceTrace::new(None, None, None);
            trace.note_source_failure("youtube", error, false);
            assert!(trace.try_spend_extraction_for("youtube"));
            assert!(trace.try_spend_extraction_for("youtube"));
            assert!(!trace.try_spend_extraction_for("soundcloud"), "{error}");
        }
    }

    #[test]
    fn extraction_preflight_preserves_the_distinct_provider_rescue_without_spending_it() {
        let trace = SourceTrace::new(None, None, None);
        assert!(trace.try_spend_extraction_for("soundcloud"));
        trace.note_source_failure(
            "soundcloud",
            "Audio source is DRM protected; choose another source",
            false,
        );
        assert!(trace.try_spend_extraction_for("soundcloud"));
        assert!(!trace.can_spend_extraction_for("soundcloud"));
        assert!(trace.can_spend_extraction_for("youtube"));
        assert!(trace.can_spend_extraction_for("youtube"));
        assert_eq!(trace.extraction_attempts_used(), 2);
        assert!(trace.try_spend_extraction_for("youtube"));
        assert_eq!(trace.extraction_attempts_used(), 3);
        assert!(!trace.can_spend_extraction_for("bandcamp"));
        assert!(!trace.try_spend_extraction_for("bandcamp"));
        let pinned = SourceTrace::new(None, None, None);
        assert!(pinned.try_spend_extraction_for("soundcloud"));
        pinned.note_source_failure(
            "soundcloud",
            "Audio source is DRM protected; choose another source",
            true,
        );
        assert!(pinned.try_spend_extraction_for("soundcloud"));
        assert!(!pinned.can_spend_extraction_for("youtube"));
    }

    #[test]
    fn source_rescue_is_shared_and_bounded_across_parallel_providers() {
        let trace = SourceTrace::new(None, None, None);
        assert!(trace.try_spend_extraction_for("soundcloud"));
        trace.note_source_failure(
            "soundcloud",
            "Audio source is DRM protected; choose another source",
            false,
        );
        assert!(trace.try_spend_extraction_for("soundcloud"));
        let a = trace.clone();
        let b = trace.clone();
        let one = std::thread::spawn(move || a.try_spend_extraction_for("youtube"));
        let two = std::thread::spawn(move || b.try_spend_extraction_for("bandcamp"));
        assert_ne!(one.join().unwrap(), two.join().unwrap());
        assert_eq!(trace.extraction_attempts_used(), 3);
    }

    #[test]
    fn extraction_attempt_exhaustion_is_not_a_wall_clock_deadline() {
        assert_eq!(
            ResolutionFailure::new(SOURCE_COMPETING_VERSIONS.into()).kind,
            ResolutionFailureKind::IdentityRejected
        );
        for error in [
            EXTRACTION_ATTEMPTS_EXHAUSTED,
            "Playback extraction attempt budget exhausted",
        ] {
            assert_eq!(
                ResolutionFailure::new(error.into()).kind,
                ResolutionFailureKind::ExtractionBudget
            );
        }
        assert_eq!(
            ResolutionFailure::new(PLAYBACK_DEADLINE_MESSAGE.into()).kind,
            ResolutionFailureKind::Deadline
        );
        let trace = SourceTrace::new(None, None, None);
        assert!(trace.try_spend_extraction());
        assert!(trace.try_spend_extraction());
        assert!(!trace.try_spend_extraction());
        assert_eq!(trace.extraction_attempts_used(), 2);
    }

    #[test]
    fn explicit_source_and_non_catalog_rows_skip_optional_preparation() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("fixture.sqlite")).unwrap();
        let mut track = Track {
            provider: "catalog".into(),
            provenance: json!({"catalogProvider":"discogs"}),
            ..Track::default()
        };
        assert!(!needs_catalog_alias_preparation(
            &store,
            &track,
            &Settings::default(),
            true
        ));
        track.provider = "youtube".into();
        assert!(!needs_catalog_alias_preparation(
            &store,
            &track,
            &Settings::default(),
            false
        ));
    }

    #[test]
    fn catalog_alias_preparation_skip_reasons_and_artist_field_flags_are_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("catalog-prep-reasons.sqlite")).unwrap();
        let mut track = Track {
            provider: "catalog".into(),
            provenance: json!({"catalogProvider":"musicbrainz"}),
            ..Track::default()
        };
        assert_eq!(
            catalog_alias_preparation_context_skip_reason(
                &store,
                &track,
                &Settings::default(),
                true,
            ),
            Some("pinned_source")
        );
        track.provenance["catalogProvider"] = json!("spotify");
        assert_eq!(
            catalog_alias_preparation_context_skip_reason(
                &store,
                &track,
                &Settings::default(),
                false,
            ),
            Some("unsupported_catalog_provider")
        );

        let mut settings = Settings::default();
        settings.preferred_streaming_source = "bandcamp".into();
        assert_eq!(
            catalog_alias_preparation_skip_reason(
                &store,
                &track,
                &settings,
                false,
                false,
                None,
                &[],
                PlaybackDeadline::after(Duration::from_secs(20)),
            ),
            Some("bandcamp_preferred")
        );
        assert_eq!(
            catalog_alias_preparation_skip_reason(
                &store,
                &track,
                &Settings::default(),
                false,
                true,
                None,
                &[],
                PlaybackDeadline::after(Duration::from_secs(20)),
            ),
            Some("catalog_duration_enriched")
        );
        assert_eq!(
            catalog_alias_preparation_skip_reason(
                &store,
                &track,
                &Settings::default(),
                false,
                false,
                None,
                &[],
                PlaybackDeadline::at(tokio::time::Instant::now()),
            ),
            Some("insufficient_deadline")
        );

        assert!(!candidate_artist_metadata_present(None));
        assert!(!candidate_artist_metadata_present(Some(&json!({
            "title":"Song",
            "artist":null,
            "artists":[]
        }))));
        assert!(candidate_artist_metadata_present(Some(&json!({
            "channel":"Artist Channel",
            "artists":["Artist"]
        }))));
        assert!(!title_artist_credit_present("Minor Swing"));
        assert!(title_artist_credit_present(
            "Django Reinhardt - Minor Swing"
        ));
    }

    #[test]
    fn verified_musicbrainz_credits_do_not_suppress_optional_alias_preparation() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("musicbrainz-alias-prep.sqlite")).unwrap();
        let release_id = "4d654402-6a53-46c5-bf68-26c19e4d0fa9";
        let source_url = format!("https://musicbrainz.org/release/{release_id}");
        let django_id = "650bf385-6f6d-4992-a3b9-779d144920a4";
        let grappelli_id = "bfc03211-a3a2-4700-8fa3-00968c02c5d0";
        for (id, name, aliases) in [
            (
                django_id,
                "Django Reinhardt",
                Vec::<serde_json::Value>::new(),
            ),
            (
                grappelli_id,
                "Stéphane Grappelli",
                Vec::<serde_json::Value>::new(),
            ),
        ] {
            store
                .set_retained_provider_cache(
                    "artists.profile.musicbrainz",
                    id,
                    &json!({"id":id,"name":name,"aliases":aliases}),
                )
                .unwrap();
        }
        let track = Track {
            id: "catalog:musicbrainz:fixture".into(),
            provider: "catalog".into(),
            source_url: source_url.clone(),
            artist: "Django Reinhardt & Stéphane Grappelli".into(),
            title: "Minor Swing (Restored Edition '25)".into(),
            provenance: json!({
                "sourceKind":"catalog",
                "catalogProvider":"musicbrainz",
                "releaseId":release_id,
                "sourceUrl":source_url,
                "manualFields":{},
                "artistCredits":[
                    {"name":"Django Reinhardt","role":"artist credit","joinPhrase":" & ","sourceUrl":source_url,"artist":{"provider":"musicbrainz","id":django_id}},
                    {"name":"Stéphane Grappelli","role":"artist credit","joinPhrase":"","sourceUrl":source_url,"artist":{"provider":"musicbrainz","id":grappelli_id}}
                ]
            }),
            ..Track::default()
        };
        assert!(
            crate::artist_credit_aliases::cached_verified_playback_artist_aliases(&store, &track)
                .has_verified_credit_sets()
        );
        assert_eq!(
            catalog_alias_preparation_context_skip_reason(
                &store,
                &track,
                &Settings::default(),
                false,
            ),
            None,
            "having verified canonical credits does not prove alias discovery is complete"
        );
    }
}

#[cfg(test)]
mod native_only_recovery_tests {
    use super::*;
    include!("playback_catalog_refresh_orchestration_tests.rs");
    fn track() -> Track {
        Track {
            id: "beatport:12".into(),
            provider: "beatport".into(),
            provider_id: "12".into(),
            artist: "Stale credit".into(),
            title: "Song".into(),
            version: Some("Original Mix".into()),
            duration_seconds: Some(999.),
            isrc: Some("USABC1200001".into()),
            provenance: json!({}),
            ..Default::default()
        }
    }
    #[test]
    fn exact_catalog_refresh_is_request_scoped_and_preserves_manual_fields_and_identifiers() {
        let mut original = track();
        original.provenance = json!({"manualFields":{"artist":true},"explicitSourceLock":true});
        let saved = serde_json::to_value(&original).unwrap();
        let mut fresh = track();
        fresh.artist = "Fresh credit".into();
        fresh.title = "Fresh title".into();
        fresh.duration_seconds = Some(240.);
        let result = refreshed_request_track(&original, &fresh, None).unwrap();
        assert_eq!(result.artist, original.artist);
        assert_eq!(result.title, "Fresh title");
        assert_eq!(result.duration_seconds, Some(240.));
        assert_eq!(result.isrc, original.isrc);
        assert_eq!(result.id, original.id);
        assert_eq!(result.provenance, original.provenance);
        assert_eq!(serde_json::to_value(&original).unwrap(), saved);
    }
    #[test]
    fn exact_refresh_retains_annotation_evidence_without_replacing_browser_provenance() {
        let mut original = track();
        original.provenance = json!({"browserImport":true,"manualFields":{"album":true}});
        let mut fresh = original.clone();
        fresh.source_url = "https://www.beatport.com/track/song/12".into();
        fresh.genre = Some("Afro House".into());
        fresh.release_date = Some("2026-10-02".into());
        fresh.provenance =
            json!({"catalog":"beatport","catalogProvider":"beatport","raw":{"track_id":12}});
        let saved = original.clone();
        let refreshed = refreshed_request_track(&original, &fresh, None).unwrap();
        assert_eq!(original, saved);
        assert_eq!(refreshed.provenance["browserImport"], true);
        assert_eq!(
            refreshed.provenance["manualFields"],
            original.provenance["manualFields"]
        );
        assert_eq!(refreshed.genre, original.genre);
        let evidence: Track =
            serde_json::from_value(refreshed.provenance["playbackCatalogAnnotations"].clone())
                .unwrap();
        assert!(crate::recording_match::native_catalog_annotation_source(
            &evidence
        ));
        assert_eq!(evidence.genre, fresh.genre);
        assert_eq!(evidence.release_date, fresh.release_date);
        assert!(
            !crate::recording_identity::RecordingIdentity::from_track(&refreshed).credits_complete
        );
        fresh.source_url = "https://www.beatport.com/track/other/13".into();
        assert!(refreshed_request_track(&original, &fresh, None)
            .unwrap()
            .provenance["playbackCatalogAnnotations"]
            .is_null());
    }

    #[test]
    fn verified_chart_remix_accepts_reordered_credits_after_exact_catalog_refresh() {
        use crate::recording_match::{assess, MatchAction, MatchLevel, MatchStage};

        let id = "29216617";
        let url = "https://www.beatport.com/track/mundian-to-bach-ke/29216617";
        let title = "Mundian To Bach Ke";
        let version = "Dario Nunez & Juany Bravo Extended Remix";
        let captured_artist = "Panjabi MC, Dario Nunez, Juany Bravo";
        let original = Track {
            id: format!("beatport:{id}"),
            provider: "beatport".into(),
            provider_id: id.into(),
            source_url: url.into(),
            artist: captured_artist.into(),
            title: title.into(),
            version: Some(version.into()),
            provenance: json!({
                "browserImport": true, "sourceKind": "chart", "captureProvider": "beatport",
                "rawCaptures": [{"providerId": id, "sourceUrl": url, "title": title,
                    "artist": captured_artist, "version": version, "durationSeconds": null}]
            }),
            ..Track::default()
        };
        let mut detail = original.clone();
        detail.artist = "Dario Nunez, Panjabi MC, Juany Bravo".into();
        detail.duration_seconds = Some(277.097);
        detail.provenance =
            json!({"catalog":"beatport","catalogProvider":"beatport","raw":{"id":id}});
        let source = Candidate {
            id: "youtube:1zL_Xrw2bJM".into(),
            provider: "youtube".into(),
            title: format!("Panjabi MC - {title} ({version})"),
            duration_seconds: Some(277.0),
            source_metadata: Some(json!({
                "provider":"youtube", "sourceMetadataOrigin":"ytDlpFullInfo",
                "resolvedProviderId":"1zL_Xrw2bJM", "duration":277.0
            })),
            ..Candidate::default()
        };
        let evaluate =
            |request: &Track| assess(request, &source, MatchLevel::Balanced, MatchStage::Resolved);
        let mut refreshed = refreshed_request_track(&original, &detail, None).unwrap();
        assert_eq!(refreshed.artist, detail.artist);
        assert_eq!(
            refreshed.provenance["rawCaptures"],
            original.provenance["rawCaptures"]
        );
        let accepted = evaluate(&refreshed);
        assert_eq!(accepted.action, MatchAction::Accept, "{accepted:?}");

        let mut unbound = refreshed.clone();
        unbound.provenance["playbackCatalogAnnotations"] = Value::Null;
        assert_ne!(evaluate(&unbound).action, MatchAction::Accept);
        refreshed.provenance["playbackCatalogAnnotations"]["provenance"]["raw"]["id"] = json!("42");
        assert_ne!(evaluate(&refreshed).action, MatchAction::Accept);
        for artist in [
            "Dario Nunez, Panjabi MC",
            "Dario Nunez, Panjabi MC, Juany Bravo, Other",
            "Dario Nunez, Panjabi MC, Juany Bravo, Juany Bravo",
        ] {
            detail.artist = artist.into();
            let refreshed = refreshed_request_track(&original, &detail, None).unwrap();
            assert_ne!(evaluate(&refreshed).action, MatchAction::Accept, "{artist}");
        }
    }

    #[test]
    fn exact_catalog_refresh_canonicalizes_delimited_remaster_years() {
        let original = spotify_refresh_track("same-recording", "I Will - Remastered 2009");
        let fresh = spotify_refresh_track("same-recording", "I Will (2009 Digital Remaster)");
        let refreshed = refreshed_request_track(&original, &fresh, None).unwrap();
        assert_eq!(refreshed.title, fresh.title);

        let other_year = spotify_refresh_track("same-recording", "I Will (2010 Digital Remaster)");
        assert!(refreshed_request_track(&original, &other_year, None).is_none());
    }

    #[test]
    fn exact_catalog_refresh_shares_version_keys_and_all_annotation_components() {
        for (old_title, new_title) in [
            ("Song (Acapella)", "Song (A Cappella)"),
            ("Song [ Radio Edit ]", "Song (Radio Edit)"),
            (
                "Song (Live at Wembley) (Remastered 2009)",
                "Song (2009 Digital Remaster) (Live at Wembley)",
            ),
        ] {
            let original = spotify_refresh_track("same-recording", old_title);
            let fresh = spotify_refresh_track("same-recording", new_title);
            assert!(
                refreshed_request_track(&original, &fresh, None).is_some(),
                "{old_title} / {new_title}"
            );
        }
        let mut original = spotify_refresh_track("same-recording", "Song");
        original.version = Some("Acapella".into());
        let fresh = spotify_refresh_track("same-recording", "Song (A Cappella)");
        assert!(refreshed_request_track(&original, &fresh, None).is_some());
        let original =
            spotify_refresh_track("same-recording", "Song (Live at Wembley) (Remastered 2009)");
        for wrong_title in [
            "Song (Live at Madrid) (Remastered 2009)",
            "Song (Live at Wembley) (Remastered 2019)",
            "Song (DJ Remix) (Remastered 2009)",
        ] {
            let fresh = spotify_refresh_track("same-recording", wrong_title);
            assert!(
                refreshed_request_track(&original, &fresh, None).is_none(),
                "{wrong_title}"
            );
        }
        let fresh = spotify_refresh_track("other-recording", &original.title);
        assert!(refreshed_request_track(&original, &fresh, None).is_none());
    }

    #[test]
    fn exact_catalog_refresh_rejects_recording_version_and_provider_conflicts() {
        let original = track();
        for kind in 0..5 {
            let mut fresh = track();
            match kind {
                0 => fresh.provider_id = "13".into(),
                1 => fresh.isrc = Some("USABC1200002".into()),
                2 => fresh.version = Some("Live Remix".into()),
                3 => fresh.provider = "spotify".into(),
                _ => fresh.title = "Song (Live)".into(),
            };
            assert!(refreshed_request_track(&original, &fresh, None).is_none());
        }
    }
    fn spotify_refresh_track(provider_id: &str, title: &str) -> Track {
        Track {
            id: format!("spotify:{provider_id}"),
            provider: "spotify".into(),
            provider_id: provider_id.into(),
            source_url: format!("https://open.spotify.com/track/{provider_id}"),
            title: title.into(),
            artist: "Fixture Artist".into(),
            duration_seconds: Some(240.0),
            ..Track::default()
        }
    }
    fn spotify_alias_trace_track() -> Track {
        let track_id = "bbbbbbbbbbbbbbbbbbbbbb";
        let artists = json!([
            {"provider":"spotify","id":"aaaaaaaaaaaaaaaaaaaaaa","name":"Spotify Act"},
            {"provider":"spotify","id":"cccccccccccccccccccccc","name":"Guest"}
        ]);
        Track {
            id: format!("spotify:{track_id}"),
            provider: "spotify".into(),
            provider_id: track_id.into(),
            source_url: format!("https://open.spotify.com/track/{track_id}"),
            title: "Song".into(),
            artist: "Spotify Act, Guest".into(),
            duration_seconds: Some(180.0),
            isrc: Some("USABC2600001".into()),
            provenance: json!({
                "catalog":{"verified":true,"provider":"spotify","providerId":track_id,"artistCount":2,"artists":artists},
                "remoteCatalog":{"trackId":track_id,"title":"Song","artist":"Spotify Act, Guest","durationSeconds":180.0,"isrc":"USABC2600001","artistCount":2,"artistRefs":artists}
            }),
            ..Track::default()
        }
    }
    #[test]
    fn request_exact_refresh_slot_requires_same_exact_spotify_identity() {
        let original = spotify_refresh_track("1234567890123456789012", "Stale title");
        let fresh = spotify_refresh_track(&original.provider_id, "Fresh title");
        let trace = SourceTrace::new(None, None, None);

        // Empty slots are the behavior for alias cache hits and fallback-search
        // results: neither is an account-checked exact getTrack response.
        assert!(trace.take_fresh_exact_catalog_track(&original).is_none());
        let wrong_id = spotify_refresh_track("2234567890123456789012", "Fresh title");
        assert!(!trace.remember_fresh_exact_catalog_track(&original, wrong_id));
        assert!(trace.take_fresh_exact_catalog_track(&original).is_none());

        assert!(trace.remember_fresh_exact_catalog_track(&original, fresh.clone()));
        let other_request = spotify_refresh_track("3234567890123456789012", "Other title");
        assert!(trace
            .take_fresh_exact_catalog_track(&other_request)
            .is_none());
        let reused = trace.take_fresh_exact_catalog_track(&original).unwrap();
        assert_eq!(reused, fresh);
    }
    #[test]
    fn exact_alias_context_is_request_scoped_and_independent_of_refresh_consumption() {
        let hydrated = spotify_alias_trace_track();
        let mut original = hydrated.clone();
        original.provenance = json!({"artistCredits":[
            {"name":"Spotify Act","providerId":"aaaaaaaaaaaaaaaaaaaaaa","provenance":"remoteProviderStructuredCredits","role":null,"joinPhrase":null},
            {"name":"Guest","providerId":"cccccccccccccccccccccc","provenance":"remoteProviderStructuredCredits","role":null,"joinPhrase":null}
        ]});
        let trace = SourceTrace::new(None, None, None);
        assert!(trace.fresh_exact_alias_track(&original).is_none());

        let mut wrong_id = hydrated.clone();
        wrong_id.provider_id = "cccccccccccccccccccccc".into();
        wrong_id.id = format!("spotify:{}", wrong_id.provider_id);
        wrong_id.source_url = format!("https://open.spotify.com/track/{}", wrong_id.provider_id);
        assert!(!trace.remember_fresh_exact_alias_track(&original, wrong_id));

        let mut wrong_credits = hydrated.clone();
        wrong_credits.artist = "Spotify Act, Different Guest".into();
        wrong_credits.provenance["remoteCatalog"]["artist"] = json!(wrong_credits.artist);
        assert!(!trace.remember_fresh_exact_alias_track(&original, wrong_credits));

        let mut versioned = original.clone();
        versioned.version = Some("live".into());
        assert!(!trace.remember_fresh_exact_alias_track(&versioned, hydrated.clone()));

        assert!(trace.remember_fresh_exact_alias_track(&original, hydrated.clone()));
        assert!(trace.fresh_exact_alias_track(&original).is_some());
        let mut another_request = original.clone();
        another_request.provider_id = "dddddddddddddddddddddd".into();
        another_request.id = format!("spotify:{}", another_request.provider_id);
        another_request.source_url = format!(
            "https://open.spotify.com/track/{}",
            another_request.provider_id
        );
        assert!(trace.fresh_exact_alias_track(&another_request).is_none());

        // The refresh slot is intentionally consumed while alias evidence stays
        // available for the current request.
        assert!(trace.remember_fresh_exact_catalog_track(&original, hydrated));
        assert!(trace.take_fresh_exact_catalog_track(&original).is_some());
        assert!(trace.fresh_exact_alias_track(&original).is_some());
    }
    #[test]
    fn reused_exact_refresh_still_rejects_conflicting_provider_metadata() {
        let mut original = spotify_refresh_track("1234567890123456789012", "Stale title");
        original.isrc = Some("USABC1234567".into());
        let mut conflicting = spotify_refresh_track(&original.provider_id, "Fresh title");
        conflicting.isrc = Some("GBXYZ9876543".into());
        let trace = SourceTrace::new(None, None, None);
        assert!(trace.remember_fresh_exact_catalog_track(&original, conflicting));
        let reused = trace.take_fresh_exact_catalog_track(&original).unwrap();
        assert!(refreshed_request_track(&original, &reused, None).is_none());
    }
    #[test]
    fn refreshed_candidates_reopen_only_identity_only_rejections() {
        let candidate = |id: &str| FailedPlaybackCandidate {
            provider: "soundcloud".into(),
            id: id.into(),
        };
        let attempted = vec![candidate("111"), candidate("222"), candidate("333")];
        let identity_rejected = vec![candidate("222"), candidate("333")];
        let other_failed = vec![candidate("333")];
        let retained =
            refreshed_candidate_exclusions(&attempted, &identity_rejected, &other_failed);
        assert_eq!(
            retained
                .iter()
                .map(|source| source.id.as_str())
                .collect::<Vec<_>>(),
            vec!["111", "333"]
        );
    }
    #[test]
    fn empty_search_refresh_is_limited_to_supported_catalog_ids_and_valid_empty_results() {
        let track = |provider: &str, provider_id: &str| Track {
            provider: provider.into(),
            provider_id: provider_id.into(),
            ..Track::default()
        };
        for provider in ["spotify", "beatport", "traxsource"] {
            assert!(supports_catalog_playback_refresh(&track(provider, "123")));
        }
        assert!(!supports_catalog_playback_refresh(&track(
            "beatport",
            "not-numeric"
        )));
        assert!(!supports_catalog_playback_refresh(&track("youtube", "123")));
        assert!(!supports_catalog_playback_refresh(&track("spotify", "")));

        assert_eq!(
            ResolutionFailure::new(SOURCE_NO_RESULTS.into()).kind,
            ResolutionFailureKind::NoResults
        );
        assert_eq!(
            ResolutionFailure::new("soundcloud: incomplete search response".into()).kind,
            ResolutionFailureKind::SourceOrSearch,
            "an invalid parsed provider page must not be treated as a completed empty search"
        );
        assert_eq!(
            ResolutionFailure::new("Network connection unavailable".into()).kind,
            ResolutionFailureKind::Retryable
        );
        assert_eq!(
            ResolutionFailure::new("Playback candidate search timed out".into()).kind,
            ResolutionFailureKind::ProviderSearchDeadline
        );
    }
    #[test]
    fn provider_opportunities_leave_useful_time_under_the_same_total_deadline() {
        let budget = provider_opportunity_budget(Duration::from_secs(20), 3);
        assert_eq!(budget, Duration::from_secs(12));
        // A measured cold metadata extraction took 8.9s: the previous 6.7s
        // equal share could never finish it. Two four-second rescues still fit.
        assert!(budget >= Duration::from_secs(9));
        assert_eq!(Duration::from_secs(20) - budget, Duration::from_secs(8));
        assert_eq!(
            provider_opportunity_budget(Duration::from_secs(8), 2),
            Duration::from_secs(4)
        );
        assert_eq!(
            provider_opportunity_budget(Duration::from_secs(4), 1),
            Duration::from_secs(4)
        );
        assert_eq!(
            provider_opportunity_budget(Duration::from_secs(3), 3),
            Duration::from_secs(1)
        );
        let total = PlaybackDeadline::after(Duration::from_secs(20));
        let first =
            PlaybackDeadline::at(total.cap(provider_opportunity_budget(total.remaining(), 3)));
        assert!(first.instant() <= total.instant());
        assert!(total.instant().duration_since(first.instant()) >= Duration::from_secs(7));
    }
}

#[cfg(test)]
mod spotify_role_trace_projection_tests {
    use super::*;
    #[test]
    fn typed_role_failures_survive_source_trace_payload() {
        use spotify_role_diagnostics::RoleLookupFailure::*;
        let trace = SourceTrace::new(None, None, None);
        for failure in [
            ServiceUnavailable,
            RequestRejected,
            AccountStatus,
            SearchOperation,
            SearchResult,
            CatalogIdentity,
            SearchAccount,
            CreditsOperation,
            CreditsAccount,
            CreditsBinding,
            AccountRecheck,
            AccountChanged,
        ] {
            let payload = trace.payload("spotify_track_role_context", "spotify",
                json!({"roleStage":failure.stage(),"roleOutcome":failure.outcome(),"available":false,"durationMs":5}));
            assert_eq!(payload["phase"], "spotify_track_role_context");
            assert_eq!(payload["provider"], "spotify");
            assert_eq!(payload["details"]["roleStage"], failure.stage());
            assert_eq!(payload["details"]["roleOutcome"], failure.outcome());
            assert_eq!(payload["details"]["available"], false);
        }
    }
}

#[cfg(test)]
mod spotify_role_loader_budget_tests {
    use super::*;
    use serde::{de::DeserializeOwned, Serialize};

    fn fixture() -> (Track, spotify_role_context::SpotifyTrackRoleContext) {
        fn overlay<T: Default + Serialize + DeserializeOwned>(input: &Value) -> T {
            let mut value = serde_json::to_value(T::default()).unwrap();
            value
                .as_object_mut()
                .unwrap()
                .extend(input.as_object().unwrap().clone());
            serde_json::from_value(value).unwrap()
        }
        let value: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/spotify-halka-role-context.json"
        ))
        .unwrap();
        let track: Track = overlay(&value["freshRequestProjection"]);
        let context = spotify_role_context::SpotifyTrackRoleContext::from_operation_for_track(
            &track,
            &value["operation"],
        )
        .unwrap();
        (track, context)
    }

    #[tokio::test]
    async fn loader_can_finish_after_gate_wait_without_extending_that_wait() {
        let (track, context) = fixture();
        let trace = SourceTrace::new(None, None, None);
        let overall = PlaybackDeadline::after(Duration::from_secs(4));
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        spawn_spotify_role_lookup(&trace, &track, overall, move |loader_deadline| async move {
            started_tx.send(loader_deadline).unwrap();
            tokio::time::timeout_at(loader_deadline, release_rx)
                .await
                .map_err(|_| spotify_role_diagnostics::RoleLookupFailure::SearchOperation)?
                .map_err(|_| spotify_role_diagnostics::RoleLookupFailure::SearchOperation)?;
            Ok(Some(context))
        });
        assert_eq!(started_rx.await.unwrap(), overall.instant());
        assert!(tokio::time::timeout(
            Duration::from_secs(3),
            trace.await_spotify_track_role_context(&track)
        )
        .await
        .expect("gate keeps its two-second cap")
        .is_none());
        assert_eq!(
            *trace.spotify_track_role_finished.borrow(),
            None,
            "gate expiration must not terminate the in-budget loader"
        );
        let mut completed = trace.spotify_track_role_finished.subscribe();
        release_tx.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(1), async {
            while completed.borrow().is_none() {
                completed.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
        assert_eq!(*completed.borrow(), Some(true));
        assert!(
            tokio::time::timeout(
                Duration::from_millis(50),
                trace.await_spotify_track_role_context(&track)
            )
            .await
            .unwrap()
            .is_some(),
            "already-completed late context is immediately usable"
        );
    }

    #[tokio::test]
    async fn loader_receives_original_short_deadline_and_expired_requests_do_not_start_it() {
        let (track, _) = fixture();
        let trace = SourceTrace::new(None, None, None);
        let overall = PlaybackDeadline::after(Duration::from_millis(40));
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        spawn_spotify_role_lookup(&trace, &track, overall, move |loader_deadline| async move {
            started_tx.send(loader_deadline).unwrap();
            tokio::time::timeout_at(loader_deadline, std::future::pending::<()>())
                .await
                .map_err(|_| spotify_role_diagnostics::RoleLookupFailure::SearchOperation)?;
            Ok(None)
        });
        assert_eq!(started_rx.await.unwrap(), overall.instant());
        assert_eq!(
            *trace.spotify_track_role_deadline.lock().unwrap(),
            Some(overall.instant())
        );
        let mut completed = trace.spotify_track_role_finished.subscribe();
        tokio::time::timeout(Duration::from_secs(1), async {
            while completed.borrow().is_none() {
                completed.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
        assert_eq!(*completed.borrow(), Some(false));
        let expired = SourceTrace::new(None, None, None);
        spawn_spotify_role_lookup(
            &expired,
            &track,
            PlaybackDeadline::at(tokio::time::Instant::now() - Duration::from_millis(1)),
            |_| async { panic!("expired request must not dispatch provider work") },
        );
        assert!(!expired
            .spotify_track_role_started
            .load(std::sync::atomic::Ordering::Acquire));
    }
}

#[cfg(test)]
mod spotify_role_recovery_regression_tests {
    use super::*;
    use serde::{de::DeserializeOwned, Serialize};
    fn overlay<T: Default + Serialize + DeserializeOwned>(input: &Value) -> T {
        let mut value = serde_json::to_value(T::default()).unwrap();
        value
            .as_object_mut()
            .unwrap()
            .extend(input.as_object().unwrap().clone());
        serde_json::from_value(value).unwrap()
    }
    fn fixture_audio(candidate: &Candidate) -> acquisition::PreviewAudio {
        acquisition::PreviewAudio {
            provider_session: None,
            url: "https://example.invalid/no-fetch.m4a".into(),
            mime_type: "audio/mp4".into(),
            codec: None,
            bitrate_kbps: None,
            duration_seconds: candidate.duration_seconds,
            selected_format_id: None,
            selected_format_has_video: false,
            source_metadata: candidate.source_metadata.clone(),
            resolved_title: Some(candidate.title.clone()),
            resolved_provider_id: Some("z-wNY9Uu4E4".into()),
            chapters: Some(vec![]),
            expected_content_length: None,
            headers: vec![],
        }
    }
    #[tokio::test]
    async fn same_source_recovery_needs_fresh_roles_and_keeps_identity_guards() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/spotify-halka-role-context.json"
        ))
        .unwrap();
        let track: Track = overlay(&fixture["freshRequestProjection"]);
        let candidate: Candidate = overlay(&fixture["candidate"]);
        let raw_metadata = candidate.source_metadata.clone();
        let context = spotify_role_context::SpotifyTrackRoleContext::from_operation_for_track(
            &track,
            &fixture["operation"],
        )
        .unwrap();
        let audio = fixture_audio(&candidate);
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(&directory.path().join("role-recovery.sqlite")).unwrap();
        let aliases = crate::artist_credit_aliases::VerifiedPlaybackArtistAliases::default();
        let verify = |request: &Track, audio: &acquisition::PreviewAudio, trace: &SourceTrace| {
            let mut fresh = candidate.clone();
            let proof = verify_with_playback_alias_context_traced(
                request,
                &aliases,
                &mut fresh,
                audio,
                true,
                crate::recording_match::MatchLevel::Balanced,
                &store,
                crate::recording_match::FlexibleMatchingOptions::default(),
                Some(trace),
            );
            (proof, fresh)
        };
        let initial = SourceTrace::new(None, None, None);
        assert!(initial.remember_spotify_track_role_context(&track, context.clone()));
        assert!(verify(&track, &audio, &initial).0.is_some());
        let recovery = SourceTrace::new(None, None, None);
        assert!(
            verify(&track, &audio, &recovery).0.is_none(),
            "persisted initial matching evidence cannot replace fresh role context"
        );
        let deadline = PlaybackDeadline::after(Duration::from_secs(1));
        spawn_spotify_role_lookup(
            &recovery,
            &track,
            deadline,
            move |actual_deadline| async move {
                assert_eq!(actual_deadline, deadline.instant());
                Ok(Some(context))
            },
        );
        assert!(recovery
            .await_spotify_track_role_context(&track)
            .await
            .is_some());
        let (proof, recovered) = verify(&track, &audio, &recovery);
        assert!(
            proof.is_some(),
            "fresh roles restore strict same-source verification"
        );
        assert_eq!(recovered.id, candidate.id);
        assert_eq!(
            recovered.source_metadata.as_ref().unwrap()["artists"],
            raw_metadata.as_ref().unwrap()["artists"],
            "role projection remains comparison-only"
        );
        let mut wrong_id = audio.clone();
        wrong_id.resolved_provider_id = Some("other-video".into());
        assert!(verify(&track, &wrong_id, &recovery).0.is_none());
        let mut wrong_title = audio.clone();
        wrong_title.resolved_title = Some("Different Song".into());
        wrong_title.source_metadata.as_mut().unwrap()["track"] = json!("Different Song");
        assert!(verify(&track, &wrong_title, &recovery).0.is_none());
        let mut wrong_artist = audio.clone();
        wrong_artist.source_metadata.as_mut().unwrap()["artists"] = json!(["Different Performer"]);
        wrong_artist.source_metadata.as_mut().unwrap()["artist"] = json!("Different Performer");
        assert!(verify(&track, &wrong_artist, &recovery).0.is_none());
        let mut edited = track.clone();
        edited.provenance["manualFields"]["artist"] = json!(true);
        assert!(recovery.spotify_track_role_context(&edited).is_none());
        assert!(!spotify_role_context::request_is_unmodified_exact_spotify_track(&edited));
    }

    struct RecoveryCase {
        _directory: tempfile::TempDir,
        store: std::sync::Arc<Store>,
        manager: AcquisitionManager,
        track: Track,
        candidate: Candidate,
        io: std::sync::Arc<acquisition::RecoveryAcquisitionFixture>,
        deadline: PlaybackDeadline,
    }
    impl RecoveryCase {
        fn new(roles: bool, wrong_id: bool, hold_extraction: bool, budget: Duration) -> Self {
            let fixture: Value = serde_json::from_str(include_str!(
                "../tests/fixtures/spotify-halka-role-context.json"
            ))
            .unwrap();
            let track: Track = overlay(&fixture["freshRequestProjection"]);
            let candidate: Candidate = overlay(&fixture["candidate"]);
            let context = spotify_role_context::SpotifyTrackRoleContext::from_operation_for_track(
                &track,
                &fixture["operation"],
            )
            .unwrap();
            let mut audio = fixture_audio(&candidate);
            if wrong_id {
                audio.resolved_provider_id = Some("other-video".into());
            }
            let directory = tempfile::tempdir().unwrap();
            let store = std::sync::Arc::new(
                Store::open(&directory.path().join("recovery-path.sqlite")).unwrap(),
            );
            let settings = Settings {
                matching_level: crate::recording_match::MatchLevel::Balanced,
                ..Settings::default()
            };
            store.save_settings(&settings).unwrap();
            let deadline = PlaybackDeadline::after(budget);
            let io = std::sync::Arc::new(acquisition::RecoveryAcquisitionFixture {
                audio,
                roles: roles.then_some(context),
                request: track.clone(),
                deadline: deadline.instant(),
                allow_earlier_deadline: false,
                role_reads: Default::default(),
                extractions: Default::default(),
                validations: Default::default(),
                hold_extraction,
                extraction_started: Default::default(),
            });
            let connections =
                std::sync::Arc::new(crate::connections::ConnectionManager::new(store.clone()));
            let manager = AcquisitionManager::new_for_playback_test(store.clone(), connections)
                .with_recovery_fixture_for_test(io.clone());
            Self {
                _directory: directory,
                store,
                manager,
                track,
                candidate,
                io,
                deadline,
            }
        }
        async fn recover(&self, cancel: watch::Receiver<bool>) -> Result<ResolvedSource, String> {
            recover_with_trace_context_until(
                &self.store,
                &self.manager,
                &self.track,
                &self.candidate,
                false,
                cancel,
                None,
                None,
                None,
                self.deadline,
                true,
            )
            .await
        }
    }

    #[tokio::test]
    async fn actual_recovery_path_loads_fresh_roles_before_verification() {
        use std::sync::atomic::Ordering;
        let case = RecoveryCase::new(true, false, false, Duration::from_secs(5));
        let (_tx, cancel) = watch::channel(false);
        // No manual spawn or trace seeding: production recover_inner must start the lookup.
        let recovered = case
            .recover(cancel)
            .await
            .expect("role-dependent source must recover");
        assert_eq!(case.io.role_reads.load(Ordering::SeqCst), 1);
        assert_eq!(case.io.extractions.load(Ordering::SeqCst), 1);
        assert_eq!(case.io.validations.load(Ordering::SeqCst), 1);
        let candidate = recovered.candidate.unwrap();
        assert_eq!(candidate.id, case.candidate.id);
        assert_eq!(
            candidate.source_metadata.as_ref().unwrap()["artists"],
            case.candidate.source_metadata.as_ref().unwrap()["artists"]
        );

        let unavailable = RecoveryCase::new(false, false, false, Duration::from_secs(5));
        let (_tx, cancel) = watch::channel(false);
        assert_eq!(
            unavailable.recover(cancel).await.err().as_deref(),
            Some("The refreshed audio source identity does not match this recording")
        );
        assert_eq!(unavailable.io.role_reads.load(Ordering::SeqCst), 1);
        assert_eq!(unavailable.io.validations.load(Ordering::SeqCst), 0);

        let wrong_id = RecoveryCase::new(true, true, false, Duration::from_secs(5));
        let (_tx, cancel) = watch::channel(false);
        assert_eq!(
            wrong_id.recover(cancel).await.err().as_deref(),
            Some("The refreshed audio source did not resolve to the same provider recording")
        );
        assert_eq!(wrong_id.io.validations.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn actual_recovery_path_keeps_cancellation_and_absolute_deadline() {
        use std::sync::atomic::Ordering;
        let cancelled = RecoveryCase::new(true, false, true, Duration::from_secs(5));
        let (tx, cancel) = watch::channel(false);
        let (result, ()) = tokio::join!(cancelled.recover(cancel), async {
            cancelled.io.extraction_started.notified().await;
            tx.send(true).unwrap();
        });
        assert_eq!(result.err().as_deref(), Some("Cancelled"));
        assert_eq!(cancelled.io.extractions.load(Ordering::SeqCst), 1);
        assert_eq!(cancelled.io.validations.load(Ordering::SeqCst), 0);

        let expired = RecoveryCase::new(true, false, true, Duration::from_millis(50));
        let (_tx, cancel) = watch::channel(false);
        assert_eq!(
            expired.recover(cancel).await.err().as_deref(),
            Some(PLAYBACK_DEADLINE_MESSAGE)
        );
        assert_eq!(expired.io.validations.load(Ordering::SeqCst), 0);
    }
}

#[cfg(test)]
#[path = "playback_release_live_tests.rs"]
mod release_live_tests;
#[cfg(test)]
mod incomplete_catalog_tests {
    use super::*;

    fn request() -> Track {
        Track {
            id: "beatport:28886180".into(),
            provider: "beatport".into(),
            provider_id: "28886180".into(),
            title: "Pump up the Jam".into(),
            artist: "Lizwi, Aaron Sevilla, Brøder, SENATVS".into(),
            version: Some("Original Mix".into()),
            ..Default::default()
        }
    }

    #[test]
    fn legacy_catalog_refresh_excludes_downloads_locks_edits_and_other_mixes() {
        let settings = Settings::default();
        let track = request();
        assert!(should_refresh_incomplete_catalog(
            &track, false, &settings, None
        ));
        assert!(!should_refresh_incomplete_catalog(
            &track, true, &settings, None
        ));
        for variant in 0..6 {
            let mut changed = track.clone();
            match variant {
                0 => changed.local_path = Some("registered.opus".into()),
                1 => changed.asset_id = Some("asset".into()),
                2 => changed.duration_seconds = Some(286.),
                3 => changed.provenance = json!({"manualFields":{"durationSeconds":true}}),
                4 => changed.provenance = json!({"explicitSourceLock":true}),
                _ => changed.provider_id = "../other".into(),
            }
            assert!(
                !should_refresh_incomplete_catalog(&changed, false, &settings, None),
                "{variant}"
            );
        }
    }

    #[test]
    fn lastfm_with_duration_but_without_recording_evidence_refreshes_early() {
        let artist = "01234567-89ab-cdef-0123-456789abcdef";
        let mut track = Track {
            provider: "lastfm".into(),
            provider_id: format!("{artist}:tres hermanos"),
            title: "Tres Hermanos".into(),
            artist: "Hermanos Gutiérrez".into(),
            duration_seconds: Some(201.0),
            provenance: json!({"source":"Last.fm top tracks","provider":"lastfm","artistRef":{"provider":"musicbrainz","id":artist}}),
            ..Default::default()
        };
        let settings = Settings::default();
        assert!(should_refresh_incomplete_catalog(
            &track, false, &settings, None
        ));
        track.isrc = Some("USC4R2218190".into());
        assert!(!should_refresh_incomplete_catalog(
            &track, false, &settings, None
        ));
        track.isrc = None;
        track.provenance["manualFields"] = json!({"durationSeconds":true});
        assert!(!should_refresh_incomplete_catalog(
            &track, false, &settings, None
        ));
    }

    #[tokio::test]
    async fn exact_refresh_enriches_before_audio_attempts_without_mutating_saved_identity() {
        let track = request();
        let original = serde_json::to_value(&track).unwrap();
        let (_stop, cancel) = watch::channel(false);
        let trace = SourceTrace::new(None, None, None);
        let refreshed = refresh_incomplete_catalog(
            track.clone(),
            cancel,
            PlaybackDeadline::after(Duration::from_secs(5)),
            None,
            |mut fresh, _| async move {
                fresh.duration_seconds = Some(286.0605);
                Ok(Some(fresh))
            },
        )
        .await
        .unwrap();
        assert_eq!(refreshed.duration_seconds, Some(286.0605));
        assert_eq!(refreshed.id, track.id);
        assert_eq!(trace.extraction_attempts_used(), 0);
        assert_eq!(serde_json::to_value(&track).unwrap(), original);
    }

    #[tokio::test]
    async fn incomplete_refresh_fails_closed_on_version_identity_and_bad_duration() {
        for variant in 0..5 {
            let track = request();
            let (_stop, cancel) = watch::channel(false);
            let refreshed = refresh_incomplete_catalog(
                track.clone(),
                cancel,
                PlaybackDeadline::after(Duration::from_secs(5)),
                None,
                |mut fresh, _| async move {
                    fresh.duration_seconds = Some(286.);
                    match variant {
                        0 => fresh.provider_id = "different".into(),
                        1 => fresh.version = Some("Radio Edit".into()),
                        2 => fresh.duration_seconds = Some(f64::NAN),
                        3 => fresh.duration_seconds = Some(0.),
                        _ => fresh.duration_seconds = None,
                    }
                    Ok(Some(fresh))
                },
            )
            .await
            .unwrap();
            assert_eq!(
                serde_json::to_value(refreshed).unwrap(),
                serde_json::to_value(track).unwrap()
            );
        }
    }

    #[tokio::test]
    async fn incomplete_refresh_cancellation_and_deadline_do_not_start_more_work() {
        let (stop, cancel) = watch::channel(true);
        let result = refresh_incomplete_catalog(
            request(),
            cancel,
            PlaybackDeadline::after(Duration::from_secs(1)),
            None,
            |_, _| async { panic!("must not fetch after cancel") },
        )
        .await;
        assert_eq!(result.unwrap_err(), "Cancelled");
        stop.send_replace(false);
        let (_stop, cancel) = watch::channel(false);
        let track = request();
        let result = refresh_incomplete_catalog(
            track.clone(),
            cancel,
            PlaybackDeadline::after(Duration::ZERO),
            None,
            |_, _| async { panic!("must not fetch after deadline") },
        )
        .await
        .unwrap();
        assert_eq!(result.id, track.id);
        let (stop, cancel) = watch::channel(false);
        let result = refresh_incomplete_catalog(
            track,
            cancel,
            PlaybackDeadline::after(Duration::from_secs(1)),
            None,
            |_, _| async move {
                stop.send_replace(true);
                Ok(Some(request()))
            },
        )
        .await;
        assert_eq!(result.unwrap_err(), "Cancelled");
    }

    #[tokio::test]
    async fn incomplete_refresh_timeout_or_provider_failure_retains_original_request() {
        for timeout in [false, true] {
            let original = request();
            let (_stop, cancel) = watch::channel(false);
            let result = refresh_incomplete_catalog(
                original.clone(),
                cancel,
                PlaybackDeadline::after(Duration::from_millis(600)),
                None,
                |_, _| async move {
                    if timeout {
                        std::future::pending::<()>().await;
                    }
                    Err("Beatport denied public catalog access (403)".into())
                },
            )
            .await
            .unwrap();
            assert_eq!(
                serde_json::to_value(result).unwrap(),
                serde_json::to_value(original).unwrap()
            );
        }
    }

    #[test]
    fn deezer_recovery_keeps_one_slot_and_reserves_fingerprint_and_decode_time() {
        let deadline = PlaybackDeadline::after(Duration::from_secs(9));
        let extraction = deezer_recovery_extraction_deadline(deadline).unwrap();
        assert!(
            extraction.instant()
                <= deadline.instant()
                    - crate::acoustid_verification::TOTAL_BUDGET
                    - DEEZER_RECOVERY_DECODE_RESERVE
        );
        assert!(
            deezer_recovery_extraction_deadline(PlaybackDeadline::after(Duration::from_secs(7)))
                .is_none()
        );

        let trace = SourceTrace::new(None, None, None);
        assert!(trace.try_spend_extraction_for("soundcloud"));
        *trace.source_rescue.lock().unwrap() = (Some("soundcloud".into()), false);
        let mut recovery = trace
            .clone()
            .with_extraction_ceiling(trace.extraction_attempts_used() + 1);
        recovery.release_recovery_nomination = true;
        assert!(recovery.try_spend_extraction_for("youtube"));
        assert!(!recovery.try_spend_extraction_for("youtube"));
        assert_eq!(trace.extraction_attempts_used(), 2);
    }

    #[test]
    fn deezer_nomination_requires_a_complete_unpinned_spotify_request() {
        let settings = Settings::default();
        let mut track = Track {
            provider: "spotify".into(),
            provider_id: "6ZR3Ufqt9MXnuVwV5whB3N".into(),
            title: "Track".into(),
            artist: "Artist".into(),
            album: Some("Album".into()),
            duration_seconds: Some(310.0),
            ..Track::default()
        };
        assert!(deezer_nomination_request(&track, &settings));
        track.isrc = Some("USABC1234567".into());
        assert!(!deezer_nomination_request(&track, &settings));
        track.isrc = None;
        track.asset_id = Some("fixture-asset".into());
        assert!(!deezer_nomination_request(&track, &settings));
        track.asset_id = None;
        track.album = None;
        assert!(!deezer_nomination_request(&track, &settings));
    }

    #[test]
    fn lastfm_catalog_lead_budget_uses_only_time_left_after_normal_refresh() {
        assert!(
            lastfm_catalog_lead_deadline(PlaybackDeadline::after(Duration::from_secs(7))).is_none()
        );
        let deadline = PlaybackDeadline::after(Duration::from_secs(9));
        let until = lastfm_catalog_lead_deadline(deadline).unwrap();
        assert!(until <= deadline.instant() - Duration::from_secs(4));
        assert!(until <= tokio::time::Instant::now() + Duration::from_secs(4));
    }

    #[tokio::test]
    async fn lastfm_partial_metadata_survives_proof_timeout_and_allows_retry() {
        let artist = "01234567-89ab-cdef-0123-456789abcdef";
        let original = Track {
            provider: "lastfm".into(),
            provider_id: format!("{artist}:tres hermanos"),
            title: "Tres Hermanos".into(),
            artist: "Hermanos Gutiérrez".into(),
            provenance: json!({"source":"Last.fm top tracks","provider":"lastfm",
                "artistRef":{"provider":"musicbrainz","id":artist}}),
            ..Default::default()
        };
        let (_stop, cancel) = watch::channel(false);
        let refreshed = refresh_incomplete_catalog(
            original.clone(),
            cancel,
            PlaybackDeadline::after(Duration::from_millis(600)),
            None,
            |mut fresh, progress| async move {
                fresh.duration_seconds = Some(201.0);
                fresh.provenance["playbackLastfmCandidates"] =
                    json!({"album":"El Bueno Y El Malo","verified":false});
                progress.send_replace(Some(fresh));
                std::future::pending::<Result<Option<Track>, String>>().await
            },
        )
        .await
        .unwrap();
        assert_eq!(refreshed.duration_seconds, Some(201.0));
        assert_eq!(
            refreshed.provenance["playbackLastfmCandidates"]["album"],
            "El Bueno Y El Malo"
        );
        assert!(refreshed.isrc.is_none());
        assert!(late_catalog_refresh_allowed(true, &refreshed));
        assert!(original.duration_seconds.is_none());
        let mut proven = refreshed;
        proven.isrc = Some("USC4R2218190".into());
        assert!(!late_catalog_refresh_allowed(true, &proven));
        assert!(late_catalog_refresh_allowed(false, &proven));
    }

    #[test]
    fn extraction_budget_never_hides_identity_evidence_in_either_provider_order() {
        let identity = "The resolved audio source identity does not match this recording";
        for errors in [
            [identity, EXTRACTION_ATTEMPTS_EXHAUSTED],
            [EXTRACTION_ATTEMPTS_EXHAUSTED, identity],
        ] {
            let mut failures = SerialResolutionFailures::default();
            for error in errors {
                failures.record(error.into());
            }
            assert_eq!(failures.finish(true), identity);
        }
    }
}

#[cfg(test)]
#[path = "playback_bandcamp_exact_resolver_tests.rs"]
mod bandcamp_exact_resolver_tests;

#[cfg(test)]
#[path = "playback_split_extraction_tests.rs"]
mod split_extraction_tests;

#[cfg(test)]
#[path = "play_anyway_regression_tests.rs"]
mod play_anyway_regression_tests;

#[cfg(test)]
mod play_anyway_tests {
    use super::*;
    use crate::recording_match::{
        Comparison, MatchAction, MatchAssessment, MatchDimensions, MatchReason, MatchRelationship,
        ProofStrength,
    };

    fn uncertain(dimensions: MatchDimensions, reasons: Vec<MatchReason>) -> MatchAssessment {
        MatchAssessment {
            relationship: MatchRelationship::Unresolved,
            action: MatchAction::Enrich,
            alternative_kind: None,
            reasons,
            dimensions,
            proof_strength: ProofStrength::MetadataOnly,
            evidence: None,
        }
    }

    fn agreeing() -> MatchDimensions {
        MatchDimensions {
            title: Comparison::Agree,
            artists: Comparison::Unknown,
            guests: Comparison::Unknown,
            version: Comparison::Unknown,
            runtime: Comparison::Agree,
            isrc: Comparison::Unknown,
            work: Comparison::Unknown,
        }
    }

    fn resolved(id: &str) -> Candidate {
        Candidate {
            id: format!("youtube:{id}"),
            provider: "youtube".into(),
            url: format!("https://www.youtube.com/watch?v={id}"),
            title: "Erich Kunzel - Clair de lune (Official Audio)".into(),
            uploader: Some("Erich Kunzel".into()),
            duration_seconds: Some(332.),
            ..Candidate::default()
        }
    }

    fn request() -> Track {
        Track {
            id: "musicbrainz:3ccbf96f-4885-4e94-a2a3-70d423e4e0ec".into(),
            provider: "musicbrainz".into(),
            provider_id: "3ccbf96f-4885-4e94-a2a3-70d423e4e0ec".into(),
            title: "Clair de lune".into(),
            artist: "Erich Kunzel and the Cincinnati Pops Orchestra".into(),
            duration_seconds: Some(331.973),
            ..Track::default()
        }
    }

    #[test]
    fn deezer_recovery_requires_fingerprint_for_the_bound_recording() {
        let track = request();
        let mut assessment = uncertain(agreeing(), vec![MatchReason::TitleAgrees]);
        assessment.action = MatchAction::Accept;
        assessment.relationship = MatchRelationship::Exact;
        assessment.dimensions.artists = Comparison::Agree;
        assessment.dimensions.version = Comparison::Agree;
        let mut candidate = resolved("ELgXv4InYgE");
        candidate.source_metadata = Some(json!({
            "matching": {"assessment": assessment},
            "audioFingerprint": {"recordingId":track.provider_id},
        }));
        let mut source = ResolvedSource {
            origin: ResolvedSourceOrigin::Existing,
            source: AudioSource {
                input: String::new(),
                ffmpeg: std::path::PathBuf::new(),
                headers: vec![],
                decoder_hint: None,
                cenc: None,
            },
            candidate: Some(candidate),
            quality: Value::Null,
            station: None,
            duration: None,
        };
        assert!(!deezer_recovery_fingerprint_confirmed(
            &source,
            &track.provider_id
        ));
        let metadata = source
            .candidate
            .as_mut()
            .unwrap()
            .source_metadata
            .as_mut()
            .unwrap();
        metadata["matching"]["assessment"]["proofStrength"] =
            json!(ProofStrength::AudioFingerprint);
        assert!(!deezer_recovery_fingerprint_confirmed(
            &source,
            "00000000-0000-4000-8000-000000000021"
        ));
        assert!(deezer_recovery_fingerprint_confirmed(
            &source,
            &track.provider_id
        ));
    }

    #[test]
    fn offer_requires_metadata_only_blockers_and_an_exact_youtube_video() {
        let trace = SourceTrace::new(None, None, None);
        let mut conflict = agreeing();
        conflict.version = Comparison::Conflict;
        trace.remember_resolved_rejection(
            &resolved("AAAAAAAAAAA"),
            &uncertain(conflict, vec![MatchReason::VersionConflict]),
        );
        assert!(trace.play_anyway_candidate().is_none());
        trace.remember_resolved_rejection(
            &resolved("ELgXv4InYgE"),
            &uncertain(
                agreeing(),
                vec![MatchReason::TitleAgrees, MatchReason::RuntimeAgrees],
            ),
        );
        let offer = play_anyway_offer_from(&trace.play_anyway_candidate().unwrap()).unwrap();
        assert_eq!(offer.candidate_id, "youtube:ELgXv4InYgE");
        assert_eq!(offer.url, "https://www.youtube.com/watch?v=ELgXv4InYgE");
        assert_eq!(offer.uploader.as_deref(), Some("Erich Kunzel"));
        let mut runtime = agreeing();
        runtime.runtime = Comparison::Conflict;
        let rejected = ResolvedRejection {
            resolved: resolved("BBBBBBBBBBB"),
            assessment: uncertain(runtime, vec![MatchReason::RuntimeConflict]),
        };
        assert!(play_anyway_offer_from(&rejected).is_none());
        let soundcloud = ResolvedRejection {
            resolved: Candidate {
                id: "soundcloud:123".into(),
                provider: "soundcloud".into(),
                url: "https://soundcloud.com/a/b".into(),
                ..resolved("CCCCCCCCCCC")
            },
            assessment: uncertain(agreeing(), vec![]),
        };
        assert!(play_anyway_offer_from(&soundcloud).is_none());
    }

    #[test]
    fn identity_failure_publishes_offer_and_user_choice_becomes_an_explicit_source() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(&directory.path().join("library.db")).unwrap();
        let track = request();
        let trace = SourceTrace::new(None, None, None);
        trace.remember_resolved_rejection(
            &resolved("ELgXv4InYgE"),
            &uncertain(agreeing(), vec![MatchReason::TitleAgrees]),
        );
        // Other failure categories never offer a source.
        record_play_anyway_offer(&track, &Err(SOURCE_NO_RESULTS.into()), &trace);
        assert!(play_anyway_offer(&track.id).is_none());
        record_play_anyway_offer(&track, &Err(SOURCE_IDENTITY_REJECTED.into()), &trace);
        assert_eq!(
            play_anyway_offer(&track.id).unwrap().candidate_id,
            "youtube:ELgXv4InYgE"
        );
        assert!(choose_play_anyway_source(&store, &track.id, "youtube:otherotherx").is_err());
        assert!(user_chosen_candidate(&store, &track).is_none());
        choose_play_anyway_source(&store, &track.id, "youtube:ELgXv4InYgE").unwrap();
        let chosen = user_chosen_candidate(&store, &track).unwrap();
        assert_eq!(chosen.id, "youtube:ELgXv4InYgE");
        assert_eq!(chosen.url, "https://www.youtube.com/watch?v=ELgXv4InYgE");
        assert_eq!(
            chosen.source_metadata.as_ref().unwrap()["userChosenSource"],
            true
        );
        let stored = store
            .user_chosen_playback_source(&track.id)
            .unwrap()
            .unwrap();
        assert_eq!(stored["verified"], false);
        assert_eq!(stored["userChosen"], true);
        // The choice is per recording; other requests are unaffected.
        let other = Track {
            id: "musicbrainz:other".into(),
            ..request()
        };
        assert!(user_chosen_candidate(&store, &other).is_none());
        store.clear_user_chosen_playback_source(&track.id).unwrap();
        assert!(user_chosen_candidate(&store, &track).is_none());
        // A retry that never reached the offered candidate keeps the offer;
        // a hard conflict for that candidate or another failure withdraws it.
        let mut later = Track {
            id: "musicbrainz:later".into(),
            ..request()
        };
        later.title = "Later".into();
        record_play_anyway_offer(&later, &Err(SOURCE_IDENTITY_REJECTED.into()), &trace);
        assert!(play_anyway_offer(&later.id).is_some());
        let fresh = SourceTrace::new(None, None, None);
        record_play_anyway_offer(&later, &Err(SOURCE_IDENTITY_REJECTED.into()), &fresh);
        assert!(play_anyway_offer(&later.id).is_some());
        record_play_anyway_offer(&later, &Err("Cancelled".into()), &fresh);
        assert!(play_anyway_offer(&later.id).is_some());
        let conflicting = SourceTrace::new(None, None, None);
        let mut conflict = agreeing();
        conflict.artists = Comparison::Conflict;
        conflicting.remember_resolved_rejection(
            &resolved("ELgXv4InYgE"),
            &uncertain(conflict, vec![MatchReason::ArtistConflict]),
        );
        record_play_anyway_offer(&later, &Err(SOURCE_IDENTITY_REJECTED.into()), &conflicting);
        assert!(play_anyway_offer(&later.id).is_none());
        record_play_anyway_offer(&later, &Err(SOURCE_IDENTITY_REJECTED.into()), &trace);
        record_play_anyway_offer(&later, &Err(SOURCE_NO_RESULTS.into()), &fresh);
        assert!(play_anyway_offer(&later.id).is_none());
    }

    #[test]
    fn search_stage_near_miss_is_offered_only_when_never_extracted() {
        let track = Track {
            id: "musicbrainz:search-near-miss".into(),
            ..request()
        };
        let trace = SourceTrace::new(None, None, None);
        // Hard conflicts at the search gate are never remembered.
        let mut conflict = agreeing();
        conflict.artists = Comparison::Conflict;
        trace.remember_search_near_miss(
            &resolved("DDDDDDDDDDD"),
            &uncertain(conflict, vec![MatchReason::ArtistConflict]),
        );
        let mut unknown_runtime = agreeing();
        unknown_runtime.runtime = Comparison::Unknown;
        trace.remember_search_near_miss(
            &resolved("EEEEEEEEEEE"),
            &uncertain(unknown_runtime, vec![]),
        );
        assert!(trace.play_anyway_candidate().is_none());
        // Title and runtime agree, artists unknown: a metadata-only near-miss.
        trace.remember_search_near_miss(
            &resolved("FFFFFFFFFFF"),
            &uncertain(
                agreeing(),
                vec![MatchReason::TitleAgrees, MatchReason::RuntimeAgrees],
            ),
        );
        trace.remember_search_near_miss(
            &resolved("GGGGGGGGGGG"),
            &uncertain(
                agreeing(),
                vec![MatchReason::TitleAgrees, MatchReason::RuntimeAgrees],
            ),
        );
        record_play_anyway_offer(&track, &Err(SOURCE_IDENTITY_REJECTED.into()), &trace);
        assert_eq!(
            play_anyway_offer(&track.id).unwrap().candidate_id,
            "youtube:FFFFFFFFFFF"
        );
        // Once extracted, the Resolved verdict supersedes the search verdict.
        let mut conflict = agreeing();
        conflict.version = Comparison::Conflict;
        trace.remember_resolved_rejection(
            &resolved("FFFFFFFFFFF"),
            &uncertain(conflict, vec![MatchReason::VersionConflict]),
        );
        assert_eq!(
            trace.play_anyway_candidate().unwrap().resolved.id,
            "youtube:GGGGGGGGGGG"
        );
        if let Ok(mut failed) = trace.other_failed_sources.lock() {
            failed.push(FailedPlaybackCandidate {
                provider: "youtube".into(),
                id: "youtube:GGGGGGGGGGG".into(),
            });
        }
        assert!(trace.play_anyway_candidate().is_none());
        // A deadline after assessment may still offer the near-miss.
        let timed_out = Track {
            id: "musicbrainz:search-near-miss-deadline".into(),
            ..request()
        };
        let deadline_trace = SourceTrace::new(None, None, None);
        deadline_trace.remember_search_near_miss(
            &resolved("HHHHHHHHHHH"),
            &uncertain(agreeing(), vec![MatchReason::TitleAgrees]),
        );
        record_play_anyway_offer(
            &timed_out,
            &Err(PLAYBACK_DEADLINE_MESSAGE.into()),
            &deadline_trace,
        );
        assert_eq!(
            play_anyway_offer(&timed_out.id).unwrap().candidate_id,
            "youtube:HHHHHHHHHHH"
        );
    }

    #[test]
    fn album_position_requires_the_exact_slot_unique_video_and_runtime() {
        let item = |id: &str, duration: f64| crate::youtube_music::YouTubeMusicItem {
            id: id.into(),
            title: "Song".into(),
            artist: None,
            album: None,
            duration_seconds: Some(duration),
            url: format!("https://music.youtube.com/watch?v={id}"),
            artwork_url: None,
            isrc: None,
            views: None,
            view_count_text: None,
            artist_credits: Vec::new(),
            album_browse_id: None,
        };
        let items = vec![item("AAAAAAAAAAA", 200.), item("BBBBBBBBBBB", 241.)];
        assert!(album_position_matches(
            &items,
            "BBBBBBBBBBB",
            2,
            Some(241.5)
        ));
        assert!(!album_position_matches(
            &items,
            "BBBBBBBBBBB",
            1,
            Some(241.)
        ));
        assert!(!album_position_matches(
            &items,
            "BBBBBBBBBBB",
            3,
            Some(241.)
        ));
        assert!(!album_position_matches(
            &items,
            "BBBBBBBBBBB",
            0,
            Some(241.)
        ));
        assert!(!album_position_matches(
            &items,
            "BBBBBBBBBBB",
            2,
            Some(250.)
        ));
        assert!(!album_position_matches(&items, "BBBBBBBBBBB", 2, None));
        let duplicated = vec![item("BBBBBBBBBBB", 241.), item("BBBBBBBBBBB", 241.)];
        assert!(!album_position_matches(
            &duplicated,
            "BBBBBBBBBBB",
            2,
            Some(241.)
        ));
        let trace = SourceTrace::new(None, None, None);
        let mut track = request();
        track.album = Some("The Stokowski Sound".into());
        track.track_number = Some(4);
        assert_eq!(
            requested_album_position(&track, &trace, "the stokowski sound"),
            Some(("The Stokowski Sound".into(), 4))
        );
        assert_eq!(
            requested_album_position(&track, &trace, "Other Album"),
            None
        );
        track.disc_number = Some(2);
        assert_eq!(
            requested_album_position(&track, &trace, "The Stokowski Sound"),
            None
        );
    }

    #[tokio::test]
    async fn different_release_locator_requires_matching_performance_and_catalog_identity() {
        let recording_id = "00000000-0000-4000-8000-000000000021";
        let mut track = Track {
            id: format!("musicbrainz:{recording_id}"),
            provider: "musicbrainz".into(),
            provider_id: recording_id.into(),
            title: "Song".into(),
            artist: "Artist".into(),
            isrc: Some("USAAA2100001".into()),
            album: Some("Physical Concert Collection".into()),
            version: Some("Live 2021".into()),
            duration_seconds: Some(241.5),
            disc_number: Some(2),
            provenance: json!({"catalog":{
                "provider":"musicbrainz","verified":true,"recordingId":recording_id
            }}),
            ..Track::default()
        };
        let mut recording = crate::isrc_crosswalk::CrosswalkRecording {
            deezer_id: 123,
            isrc: "USAAA2100001".into(),
            title: "Song (Live)".into(),
            artist: "Artist".into(),
            contributors: Vec::new(),
            album: Some("2021 Concert Live".into()),
            compilation: false,
            track_position: Some(11),
            disk_number: Some(1),
            duration_seconds: 242,
        };
        let album = "2021 Concert Live";
        assert!(alternate_isrc_release_eligible(&track, &recording, album));
        track.version = None;
        assert!(!alternate_isrc_release_eligible(&track, &recording, album));
        track.version = Some("Live 2021".into());
        recording.duration_seconds = 245;
        assert!(!alternate_isrc_release_eligible(&track, &recording, album));
        recording.duration_seconds = 242;
        track.provenance["catalog"]["verified"] = json!(false);
        assert!(!alternate_isrc_release_eligible(&track, &recording, album));
        track.provenance["catalog"]["verified"] = json!(true);

        let directory = tempfile::tempdir().unwrap();
        let store =
            Arc::new(Store::open(&directory.path().join("alternate-release.sqlite")).unwrap());
        store
            .set_provider_cache(
                "playback.musicbrainz-isrc.v1",
                &recording.isrc,
                &json!({"recordings":[
                    {"id":recording_id}, {"id":"00000000-0000-4000-8000-000000000022"}
                ]}),
                60,
            )
            .unwrap();
        let (_cancel, receiver) = watch::channel(false);
        for (nomination, expected) in [(true, "edition_conflict"), (false, "recording_unconfirmed")]
        {
            let outcome = ExactYoutubeRelease::find(
                store.clone(),
                &track,
                &recording,
                nomination,
                receiver.clone(),
                PlaybackDeadline::after(Duration::from_secs(2)),
            )
            .await;
            assert_eq!(outcome.err(), Some(expected));
        }
    }

    #[test]
    fn isrc_release_lookup_does_not_replace_an_explicit_different_edition() {
        let mut track = request();
        track.album = Some("El Bueno Y El Malo".into());
        assert!(crosswalk_album_compatible(&track, "El bueno y el malo"));
        assert!(!crosswalk_album_compatible(
            &track,
            "En Vivo en Los Angeles"
        ));
        track.album = None;
        assert!(crosswalk_album_compatible(&track, "El Bueno Y El Malo"));
        track.version = Some("Live, 2021-01-31: The Show".into());
        assert!(release_supports_requested_version(
            &track,
            "The Show 2021 Live"
        ));
        assert!(!release_supports_requested_version(
            &track,
            "The Show 2019 Live"
        ));
        assert!(!release_supports_requested_version(
            &track,
            "The Show 2021 Acoustic"
        ));
        track.version = Some("Rough Trade B-side".into());
        assert!(release_supports_requested_version(
            &track,
            "Song Rough Trade B-side Album"
        ));
        assert!(!release_supports_requested_version(
            &track,
            "Song Other B-side Album"
        ));
        track.version = Some("Tiësto Remix".into());
        assert!(release_supports_requested_version(
            &track,
            "Song Tiësto Remix Album"
        ));
        assert!(!release_supports_requested_version(
            &track,
            "Song Other Remix Album"
        ));
        track.version = Some("Japanese Version".into());
        assert!(!release_supports_requested_version(
            &track,
            "The Show 2021 Live"
        ));
    }

    #[test]
    fn youtube_music_catalog_video_is_preferred_and_only_pinned_by_explicit_selection() {
        let mut track = Track {
            id: "youtube:ELgXv4InYgE".into(),
            provider: "youtube".into(),
            provider_id: "ELgXv4InYgE".into(),
            source_url: "https://www.youtube.com/watch?v=ELgXv4InYgE".into(),
            duration_seconds: Some(332.0),
            provenance: json!({"catalogProvider":"youtube-music","releaseId":"MPREb_Official"}),
            ..Track::default()
        };
        let settings = Settings {
            preferred_streaming_source: "soundcloud".into(),
            ..Settings::default()
        };
        assert!(exact_youtube_music_selection(&track));
        assert!(!source_resolution_is_pinned(
            &track, false, &settings, false
        ));
        let candidate = linked_candidate_for_resolution(&track, &[], &settings, true).unwrap();
        assert_eq!(
            direct_youtube_explicit_id(&track, &candidate, 2),
            Some("ELgXv4InYgE")
        );
        track.provenance["userSelectedSource"] = json!(true);
        assert!(source_resolution_is_pinned(&track, false, &settings, false));
        track.provenance["userSelectedSource"] = json!(false);
        track.source_url = "https://www.youtube.com/watch?v=AAAAAAAAAAA".into();
        assert!(!source_resolution_is_pinned(
            &track, false, &settings, false
        ));
    }

    #[test]
    fn musicbrainz_no_isrc_album_evidence_requires_matching_neighbor_runtimes() {
        let track = Track {
            title: "Requested".into(),
            ..Track::default()
        };
        let mut release = json!({
            "id":"release", "title":"Named release", "media":[{"position":1,"tracks":[
                {"position":1,"title":"Requested","length":177000,"recording":{"id":"requested"}},
                {"position":2,"title":"Neighbor","length":223000,"recording":{"id":"another"}},
            ]}]
        });
        let row = |id: &str, title: &str, duration| crate::youtube_music::YouTubeMusicItem {
            id: id.into(),
            title: title.into(),
            duration_seconds: Some(duration),
            url: format!("https://www.youtube.com/watch?v={id}"),
            artist: None,
            album: None,
            artwork_url: None,
            isrc: None,
            views: None,
            view_count_text: None,
            artist_credits: vec![],
            album_browse_id: None,
        };
        let mut items = vec![
            row("AAAAAAAAAAA", "Requested", 177.0),
            row("BBBBBBBBBBB", "Neighbor", 223.0),
        ];
        let matches = |release: &Value, items: &[crate::youtube_music::YouTubeMusicItem]| {
            matching_musicbrainz_album_position(
                release,
                "release",
                "requested",
                &track,
                "Named release",
                items,
                "AAAAAAAAAAA",
                Some(177.0),
            )
        };
        assert_eq!(matches(&release, &items), Some(1));
        items[1].duration_seconds = Some(254.0);
        assert!(matches(&release, &items).is_none());
        items[1].duration_seconds = Some(223.0);
        release["media"][0]["tracks"][0]["recording"]["id"] = json!("different");
        assert!(matches(&release, &items).is_none());
    }

    #[test]
    fn transient_fingerprint_acceptance_does_not_write_matching_evidence() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let track = request();
        let level = crate::recording_match::MatchLevel::Exact;
        let source_id = "ELgXv4InYgE";
        let mut candidate = resolved(source_id);
        let request_fingerprint = recording_identity_fingerprint(&track).unwrap();
        let rejection = ResolvedRejection {
            resolved: candidate.clone(),
            assessment: uncertain(agreeing(), vec![MatchReason::TitleAgrees]),
        };
        let proof = policy_matching::accept_with_audio_fingerprint(
            &track,
            &mut candidate,
            rejection,
            level,
            None,
            "3ccbf96f-4885-4e94-a2a3-70d423e4e0ec",
            0.97,
        );
        assert!(proof.is_some());
        assert!(store
            .get_matching_evidence(
                &track.id,
                &request_fingerprint,
                "youtube",
                source_id,
                policy_matching::VERSION,
                level,
            )
            .unwrap()
            .is_none());
        assert!(store
            .verified_playback_source(&track.id, &request_fingerprint, "youtube")
            .unwrap()
            .is_none());
    }

    #[test]
    fn fingerprint_acceptance_upgrades_only_the_same_uncertain_candidate() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(&directory.path().join("library.db")).unwrap();
        let track = request();
        let rejection = ResolvedRejection {
            resolved: resolved("ELgXv4InYgE"),
            assessment: uncertain(agreeing(), vec![MatchReason::TitleAgrees]),
        };
        let mut other = resolved("ZZZZZZZZZZZ");
        assert!(policy_matching::accept_with_audio_fingerprint(
            &track,
            &mut other,
            rejection.clone(),
            crate::recording_match::MatchLevel::Balanced,
            Some(&store),
            "3ccbf96f-4885-4e94-a2a3-70d423e4e0ec",
            0.97,
        )
        .is_none());
        let mut conflicted = rejection.clone();
        conflicted.assessment.dimensions.artists = Comparison::Conflict;
        let mut candidate = resolved("ELgXv4InYgE");
        assert!(policy_matching::accept_with_audio_fingerprint(
            &track,
            &mut candidate,
            rejection.clone(),
            crate::recording_match::MatchLevel::Balanced,
            Some(&store),
            "0f0f0f0f-1111-2222-3333-444444444444",
            0.99,
        )
        .is_none());
        assert!(policy_matching::accept_with_audio_fingerprint(
            &track,
            &mut candidate,
            conflicted,
            crate::recording_match::MatchLevel::Balanced,
            Some(&store),
            "3ccbf96f-4885-4e94-a2a3-70d423e4e0ec",
            0.97,
        )
        .is_none());
        let proof = policy_matching::accept_with_audio_fingerprint(
            &track,
            &mut candidate,
            rejection,
            crate::recording_match::MatchLevel::Balanced,
            Some(&store),
            "3ccbf96f-4885-4e94-a2a3-70d423e4e0ec",
            0.97,
        )
        .unwrap();
        assert_eq!(proof.kind, RecordingProofKind::VerifiedExtractor);
        let matching = &candidate.source_metadata.as_ref().unwrap()["matching"]["assessment"];
        assert_eq!(matching["proofStrength"], "audioFingerprint");
        assert_eq!(matching["action"], "accept");
        assert_eq!(
            candidate.source_metadata.as_ref().unwrap()["audioFingerprint"]["recordingId"],
            "3ccbf96f-4885-4e94-a2a3-70d423e4e0ec"
        );
    }
}

#[cfg(test)]
mod prepared_search_result_tests {
    use super::*;

    fn search_row(id: &str) -> Track {
        Track {
            id: format!("musicbrainz:{id}"),
            provider: "musicbrainz".into(),
            provider_id: id.into(),
            title: "Teardrop (Massive Attack Cover)".into(),
            artist: "Swarmcatcher".into(),
            duration_seconds: Some(293.),
            ..Track::default()
        }
    }

    fn prepared(input: &str) -> ResolvedSource {
        ResolvedSource {
            origin: ResolvedSourceOrigin::Existing,
            source: AudioSource {
                input: input.into(),
                ffmpeg: "ffmpeg".into(),
                headers: vec![],
                decoder_hint: None,
                cenc: None,
            },
            candidate: Some(Candidate {
                id: "bandcamp:2568103989".into(),
                provider: "bandcamp".into(),
                ..Candidate::default()
            }),
            quality: json!({}),
            station: None,
            duration: Some(293.),
        }
    }

    #[test]
    fn click_on_a_prepared_search_result_reuses_its_source_once() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(&directory.path().join("library.db")).unwrap();
        let settings = store_settings_blocking(&store).unwrap();
        let track = search_row("b3dee0fe-7ba2-43ad-b8a4-4d8e3703c681");
        let events = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let mut trace =
            SourceTrace::new(Some(format!("native-{}", uuid::Uuid::new_v4())), None, None);
        let sink = events.clone();
        trace.test_sink = Some(Arc::new(move |event| sink.lock().unwrap().push(event)));
        crate::search_result_preparation::remember_prepared_source(
            &track,
            &settings,
            prepared("https://example.invalid/prepared.mp3"),
        );
        // Background contexts, retries and explicit selections never consume it.
        let background = SourceTrace::new(
            Some(format!(
                "{}{}",
                crate::search_result_preparation::OPERATION_PREFIX,
                uuid::Uuid::new_v4()
            )),
            None,
            None,
        );
        assert!(prepared_search_result_source(
            &store,
            &track,
            true,
            &[],
            false,
            false,
            &background
        )
        .is_none());
        let failed = [FailedPlaybackCandidate {
            provider: "bandcamp".into(),
            id: "bandcamp:2568103989".into(),
        }];
        assert!(
            prepared_search_result_source(&store, &track, true, &failed, false, false, &trace)
                .is_none()
        );
        assert!(
            prepared_search_result_source(&store, &track, false, &[], false, false, &trace)
                .is_none()
        );
        assert!(
            prepared_search_result_source(&store, &track, true, &[], true, false, &trace).is_none()
        );
        // A changed recording identity (here its runtime) is a different request.
        let edited = Track {
            duration_seconds: Some(330.),
            ..track.clone()
        };
        assert!(
            prepared_search_result_source(&store, &edited, true, &[], false, false, &trace)
                .is_none()
        );
        let source =
            prepared_search_result_source(&store, &track, true, &[], false, false, &trace).unwrap();
        assert_eq!(source.source.input, "https://example.invalid/prepared.mp3");
        let event = events
            .lock()
            .unwrap()
            .iter()
            .find(|event| event["phase"] == "search_result_prepared_source")
            .cloned()
            .unwrap();
        assert_eq!(event["details"]["preparationKind"], "searchResult");
        assert_eq!(event["provider"], "bandcamp");
        // Consumed once: a replay resolves through the ordinary caches.
        assert!(
            prepared_search_result_source(&store, &track, true, &[], false, false, &trace)
                .is_none()
        );
    }

    #[test]
    fn background_search_result_events_are_labelled() {
        let id = format!(
            "{}{}",
            crate::search_result_preparation::OPERATION_PREFIX,
            uuid::Uuid::new_v4()
        );
        let trace = SourceTrace::new(Some(id.clone()), None, None);
        let payload = trace.payload("resolution_start", "youtube", json!({}));
        assert_eq!(payload["preparationKind"], "searchResult");
        assert_eq!(
            crate::playback_diagnostics::preparation_kind("preparation:radio-source:x"),
            Some("radioSource")
        );
        assert_eq!(
            crate::playback_diagnostics::preparation_kind(&format!(
                "preparation:{}",
                uuid::Uuid::new_v4()
            )),
            Some("queueNext")
        );
        assert_eq!(
            crate::playback_diagnostics::preparation_kind("native-1"),
            None
        );
    }
}
