//! Rolling evidence that the installed yt-dlp may be out of date.
//!
//! A single failing video says little. Several distinct videos failing with
//! extraction-class errors inside a short window, while non-YouTube sources
//! still play, points at the extractor rather than the network or the
//! recordings. No stderr, URLs or titles are kept, only opaque track keys.
use crate::playback_failure::{needs_ytdlp_update, FailureCategory};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, OnceLock},
};

pub const WINDOW_MS: i64 = 15 * 60 * 1000;
pub const MIN_DISTINCT_VIDEOS: usize = 3;
/// Suspicion lapses by itself after this long without new evidence.
pub const SUSPECT_DECAY_MS: i64 = 60 * 60 * 1000;

/// Failures that can come from an extractor that no longer understands YouTube.
pub fn is_extraction_class(category: FailureCategory, reason: &str) -> bool {
    needs_ytdlp_update(reason)
        || matches!(
            category,
            FailureCategory::SourceAccess
                | FailureCategory::UnsupportedAudio
                | FailureCategory::Parser
        )
}

/// Coarse, text-free label stored on failure-log entries.
pub fn signature_label(category: FailureCategory, reason: &str) -> Option<&'static str> {
    if needs_ytdlp_update(reason) {
        Some("extractor_outdated_signature")
    } else if is_extraction_class(category, reason) {
        Some("extraction_class")
    } else {
        None
    }
}

#[derive(Debug, Default)]
pub struct OutdatedDetector {
    failures: VecDeque<(i64, String)>,
    non_youtube_success_at: Option<i64>,
    suspect_since: Option<i64>,
}

impl OutdatedDetector {
    /// Returns true when this failure newly raised the suspicion.
    pub fn note_failure(&mut self, now: i64, key: &str) -> bool {
        self.failures.retain(|(at, _)| now - at <= WINDOW_MS);
        self.failures.push_back((now, key.to_owned()));
        if self.suspect(now) {
            return false;
        }
        let mut keys: Vec<&str> = self.failures.iter().map(|(_, key)| key.as_str()).collect();
        keys.sort_unstable();
        keys.dedup();
        let other_sources_work = self
            .non_youtube_success_at
            .is_some_and(|at| now - at <= WINDOW_MS);
        if keys.len() >= MIN_DISTINCT_VIDEOS && other_sources_work {
            self.suspect_since = Some(now);
            return true;
        }
        false
    }

    pub fn note_success(&mut self, now: i64, youtube: bool) {
        if youtube {
            // The extractor demonstrably works again.
            self.failures.clear();
            self.suspect_since = None;
        } else {
            self.non_youtube_success_at = Some(now);
        }
    }

    pub fn suspect(&self, now: i64) -> bool {
        self.suspect_since
            .is_some_and(|since| now - since <= SUSPECT_DECAY_MS)
    }

    pub fn clear(&mut self) {
        self.failures.clear();
        self.suspect_since = None;
    }
}

type Listener = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct Health {
    detector: OutdatedDetector,
    version: Option<String>,
    listener: Option<Listener>,
}

static HEALTH: OnceLock<Mutex<Health>> = OnceLock::new();

fn health() -> &'static Mutex<Health> {
    HEALTH.get_or_init(|| Mutex::new(Health::default()))
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Record a terminal resolver failure; cheap and safe to call for any category.
pub fn note_resolution_failure(track_id: &str, category: FailureCategory, reason: &str) {
    if !is_extraction_class(category, reason) {
        return;
    }
    let listener = {
        let Ok(mut state) = health().lock() else {
            return;
        };
        if state.detector.note_failure(now_ms(), track_id) {
            state.listener.clone()
        } else {
            None
        }
    };
    if let Some(listener) = listener {
        listener();
    }
}

pub fn note_resolution_success(youtube: bool) {
    if let Ok(mut state) = health().lock() {
        state.detector.note_success(now_ms(), youtube);
    }
}

pub fn suspect_outdated() -> bool {
    health()
        .lock()
        .map(|state| state.detector.suspect(now_ms()))
        .unwrap_or(false)
}

/// Called after a successful update so old failures do not re-trigger it.
pub fn clear_suspicion() {
    if let Ok(mut state) = health().lock() {
        state.detector.clear();
    }
}

pub fn set_active_version(version: Option<String>) {
    if let Ok(mut state) = health().lock() {
        state.version = version.filter(|value| !value.trim().is_empty());
    }
}

pub fn active_version() -> Option<String> {
    health().lock().ok().and_then(|state| state.version.clone())
}

/// Invoked (outside the lock) when suspicion is newly raised.
pub fn set_suspect_listener(listener: Listener) {
    if let Ok(mut state) = health().lock() {
        state.listener = Some(listener);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const MIN: i64 = 60_000;

    #[test]
    fn three_distinct_videos_with_working_other_source_raise_suspicion() {
        let mut detector = OutdatedDetector::default();
        detector.note_success(0, false);
        assert!(!detector.note_failure(MIN, "a"));
        assert!(!detector.note_failure(2 * MIN, "a"));
        assert!(!detector.note_failure(3 * MIN, "b"));
        assert!(!detector.suspect(3 * MIN));
        assert!(detector.note_failure(4 * MIN, "c"));
        assert!(detector.suspect(5 * MIN));
        // Already raised: no repeated trigger.
        assert!(!detector.note_failure(6 * MIN, "d"));
    }

    #[test]
    fn needs_non_youtube_success_and_a_short_window() {
        let mut detector = OutdatedDetector::default();
        for (index, key) in ["a", "b", "c"].iter().enumerate() {
            assert!(!detector.note_failure(index as i64 * MIN, key));
        }
        let mut spread = OutdatedDetector::default();
        spread.note_success(0, false);
        assert!(!spread.note_failure(MIN, "a"));
        assert!(!spread.note_failure(10 * MIN, "b"));
        assert!(!spread.note_failure(20 * MIN, "c"));
    }

    #[test]
    fn youtube_success_and_decay_clear_suspicion() {
        let mut detector = OutdatedDetector::default();
        detector.note_success(0, false);
        for (index, key) in ["a", "b", "c"].iter().enumerate() {
            detector.note_failure((index as i64 + 1) * MIN, key);
        }
        assert!(detector.suspect(4 * MIN));
        assert!(!detector.suspect(3 * MIN + SUSPECT_DECAY_MS + 1));
        detector.note_success(5 * MIN, true);
        assert!(!detector.suspect(5 * MIN));
    }

    #[test]
    fn extraction_class_and_labels() {
        use crate::playback_failure::YOUTUBE_SUPPORT_OUTDATED;
        assert!(is_extraction_class(FailureCategory::SourceAccess, "x"));
        assert!(!is_extraction_class(FailureCategory::Network, "x"));
        assert!(!is_extraction_class(FailureCategory::SourcePrivate, "x"));
        assert_eq!(
            signature_label(FailureCategory::SourceAccess, YOUTUBE_SUPPORT_OUTDATED),
            Some("extractor_outdated_signature")
        );
        assert_eq!(signature_label(FailureCategory::Network, "x"), None);
    }
}
