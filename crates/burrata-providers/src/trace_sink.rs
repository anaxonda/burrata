//! Narrow diagnostics seam for provider code that records playback-source
//! trace events. The app's `SourceTrace` implements it; providers never see
//! the playback resolver's state.

use burrata_core::models::{Candidate, Track};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration, time::Instant};

pub trait SourceTraceSink: Send + Sync {
    fn remember_bandcamp_result(&self, _candidate: Option<Candidate>) {}
    fn event(&self, phase: &'static str, provider: &str, details: Value);
    fn remember_fresh_exact_catalog_track(&self, original: &Track, fresh: Track) -> bool;
    fn remember_fresh_exact_alias_track(&self, original: &Track, hydrated: Track) -> bool;

    /// Event attributed to the provider scope set by `with_event_provider`.
    fn event_scoped(&self, phase: &'static str, details: Value);
    fn is_enabled(&self) -> bool;
    fn exact_release_projection(&self) -> bool;
    fn alternate_youtube_client(&self) -> bool;
    fn skip_youtube_forbidden_retry(&self) -> bool;
    fn elapsed_ms(&self) -> u128;
    fn can_spend_extraction_for(&self, provider: &str) -> bool;
    fn try_spend_extraction_for(&self, provider: &str) -> bool;
    fn isrc_crosswalk_query(&self, track: &Track) -> Option<String>;
    fn lastfm_catalog_retrieval_query(&self) -> Option<String>;
    fn playback_release_retrieval_query(&self, track: &Track) -> Option<String>;
    fn provider_search_timeout(&self, provider: &str) -> Option<Duration>;
    fn remember_lastfm_catalog_leads(&self, track: &Track, candidates: &[Candidate]);
    fn verified_search_titles(&self) -> Vec<String>;
    fn record_resolved_assessment(
        &self,
        provider: &str,
        assessment: &crate::recording_match::MatchAssessment,
    );
    fn with_event_provider(&self, provider: &str) -> TraceHandle;
    fn with_shared_lookup(&self, id: uuid::Uuid) -> TraceHandle;
    /// Identity of the playback resolution this trace belongs to.
    fn resolution_id(&self) -> uuid::Uuid;
    /// The exact request-local artist-credit result, only while it still
    /// matches `original`.
    fn fresh_exact_alias_track(&self, original: &Track) -> Option<Track>;
    /// A shared handle onto this same trace (clones share request state).
    fn to_handle(&self) -> TraceHandle;
}

/// Shared handle to one playback request's trace; cloning shares its state.
pub type TraceHandle = Arc<dyn SourceTraceSink>;

/// Emits a start event now and an end event (or "abandoned") when dropped.
pub struct TraceSpan {
    trace: TraceHandle,
    provider: &'static str,
    start_phase: &'static str,
    end_phase: &'static str,
    started: Instant,
    finished: bool,
}

impl TraceSpan {
    pub fn begin(
        trace: TraceHandle,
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

    pub fn finish(mut self, outcome: &'static str) {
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
