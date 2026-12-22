//! Radio metadata/history worker attached to a playback session.
//!
//! Recognition prefers station-network metadata and falls back to SongRec on
//! the generation-scoped PCM that Burrata's output mixer actually consumes.

use crate::{
    pcm_tap::PcmTap,
    playback_history::{PlaybackHistory, PlaybackHistorySearchOptions},
};
use burrata_providers::radio::{self, RadioStation, RadioTrackMetadata};
use burrata_store::storage::Store;
use serde_json::{json, Value};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, watch};

const POLL_INTERVAL: Duration = Duration::from_secs(30);
const HISTORY_LIMIT: usize = 100;

pub(crate) fn station_report(
    result: Result<radio::RadioMetadata, String>,
) -> (Option<RadioTrackMetadata>, Option<u64>, bool) {
    match result {
        Ok(response) => (
            response.now_playing,
            response.seconds_remaining,
            response.station_read_failed,
        ),
        Err(_) => (None, None, true),
    }
}

pub enum RadioEvent {
    Metadata {
        generation: u64,
        station: RadioStation,
        metadata: Option<RadioTrackMetadata>,
        history: Vec<Value>,
        poll_failed: bool,
    },
}

/// Start station metadata polling for one playback generation. The caller owns
/// the audible signal and must drive it from actual output state (including
/// buffering and pause), rather than from the selected station UI state.
pub fn spawn(
    generation: u64,
    station: RadioStation,
    listening_session_id: String,
    initial_metadata: Option<RadioTrackMetadata>,
    tap: Arc<PcmTap>,
    store: Arc<Store>,
    history: Arc<PlaybackHistory>,
    mut audible: watch::Receiver<bool>,
    mut cancel: watch::Receiver<bool>,
    events: mpsc::UnboundedSender<RadioEvent>,
) {
    burrata_core::rt::spawn(async move {
        let mut transitions = MetadataTransitions::default();
        transitions.seed(initial_metadata.as_ref());
        let mut live_history: Vec<Value> = Vec::new();
        let mut audible_since: Option<Instant> = None;
        let mut validation = StationMetadataValidation::default();
        // Fetch the opening tag while the decoder fills. It describes the
        // beginning of this connection, not the end of the initial burst.
        let mut opening = tap.radio_delay.seconds(generation) > 0;

        loop {
            if cancelled(&cancel) || events.is_closed() {
                break;
            }
            if !opening && !*audible.borrow() {
                // Require a fresh three seconds of continuous output after a
                // pause/buffer gap before PCM can be sampled again.
                audible_since = None;
                tokio::select! {
                    biased;
                    changed = cancel.changed() => if changed.is_err() || *cancel.borrow() { break; },
                    changed = audible.changed() => if changed.is_err() { break; },
                }
                continue;
            }
            if !opening {
                audible_since.get_or_insert_with(Instant::now);
            }

            // Treat each newly observed title/artist pair as one occurrence.
            // The value is retained through metadata expiry so repeated poll
            // responses cannot create duplicate history entries.
            let should_recognize = store
                .get_json_preference("radioRecognitionEnabled.v1")
                .ok()
                .flatten()
                .and_then(|v| v.as_bool().map(|enabled| enabled.to_owned()))
                .unwrap_or(true);
            // Station reports come from a separate endpoint with no PCM
            // timestamps. Associate each request with the decoder edge at
            // dispatch, then release it only once that edge has played.
            let marker = if opening {
                None
            } else {
                tap.radio_delay.get(generation).map(|d| (d.id, d.edge()))
            };
            let poll = radio::poll_radio_station(station.id.clone(), false, &store);
            let result = tokio::select! {
                biased;
                changed = cancel.changed() => {
                    if changed.is_err() || *cancel.borrow() { break; }
                    continue;
                }
                changed = audible.changed(), if !opening => {
                    if changed.is_err() { break; }
                    continue;
                }
                result = poll => result,
            };
            if opening {
                opening = false;
                while !*audible.borrow_and_update() {
                    tokio::select! {
                        changed = cancel.changed() => if changed.is_err() || *cancel.borrow() { return; },
                        changed = audible.changed() => if changed.is_err() { return; },
                    }
                }
            }
            let audible_since = *audible_since.get_or_insert_with(Instant::now);
            if cancelled(&cancel) || !*audible.borrow() || events.is_closed() {
                continue;
            }

            if let Some((id, edge)) = marker {
                loop {
                    match tap.radio_delay.get(generation) {
                        Some(d) if d.id == id && !d.heard(edge) => {}
                        _ => break,
                    }
                    tokio::select! {
                        changed = cancel.changed() => if changed.is_err() || *cancel.borrow() { return; },
                        _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                    }
                }
                if !*audible.borrow()
                    || !tap.radio_delay.get(generation).is_some_and(|d| d.id == id)
                {
                    continue;
                }
            }
            let (reported, seconds_remaining, poll_failed) = station_report(result);
            let mut metadata =
                radio::reconcile_played_radio_metadata(&station.id, generation, reported.clone());
            // A countdown belongs to the reported program, not to any newer
            // audio match that has quarantined an incorrect station tag.
            let matching_report =
                reported
                    .as_ref()
                    .zip(metadata.as_ref())
                    .is_some_and(|(reported, current)| {
                        reported.artist == current.artist && reported.title == current.title
                    });
            let station_tag_needs_validation = validation.observe(
                metadata.as_ref(),
                matching_report.then_some(seconds_remaining).flatten(),
                Instant::now(),
            );
            let needs_pcm_identification = metadata
                .as_ref()
                .map_or(true, |item| item.artist.trim().is_empty())
                || station_tag_needs_validation;
            if needs_pcm_identification && should_recognize && pcm_window_ready(audible_since) {
                let station_reported = metadata.clone();
                let path = std::env::temp_dir()
                    .join(format!("burrata-played-radio-{}.wav", uuid::Uuid::new_v4()));
                let _cleanup = Arc::new(TemporaryPcmFile(path.clone()));
                let capture_tap = tap.clone();
                let capture_path = path.clone();
                let capture_cleanup = _cleanup.clone();
                let capture_cancel = cancel.clone();
                let recognition = radio::recognize_played_samples_progressively(
                    &station,
                    cancel.clone(),
                    move |seconds| {
                        let capture_path = capture_path.clone();
                        let capture_cleanup = capture_cleanup.clone();
                        let capture_tap = capture_tap.clone();
                        let mut capture_cancel = capture_cancel.clone();
                        async move {
                            let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
                            while capture_tap.available_seconds(generation) < seconds {
                                if *capture_cancel.borrow() {
                                    return Err("Audio identification was cancelled".into());
                                }
                                if tokio::time::Instant::now() >= deadline {
                                    return Err(
                                        "Not enough current audible PCM for identification".into(),
                                    );
                                }
                                tokio::select! {
                                    _ = capture_cancel.changed() => return Err("Audio identification was cancelled".into()),
                                    _ = tokio::time::sleep(Duration::from_millis(25)) => {},
                                }
                            }
                            let capture_path_for_worker = capture_path.clone();
                            tokio::task::spawn_blocking(move || {
                                // The worker clone owns cleanup if this async future
                                // is cancelled while capture_wav is still writing.
                                let _cleanup = capture_cleanup;
                                capture_tap.capture_wav(
                                    generation,
                                    &capture_path_for_worker,
                                    seconds,
                                )
                            })
                            .await
                            .map_err(|error| format!("PCM capture worker stopped: {error}"))??;
                            Ok(capture_path)
                        }
                    },
                );
                let recognized = tokio::select! {
                    biased;
                    changed = cancel.changed() => {
                        if changed.is_err() || *cancel.borrow() { break; }
                        continue;
                    }
                    changed = audible.changed() => {
                        if changed.is_err() { break; }
                        continue;
                    }
                    result = recognition => result,
                };
                if cancelled(&cancel) || !*audible.borrow() || events.is_closed() {
                    continue;
                }
                validation.attempted(Instant::now());
                let category = match &recognized {
                    Ok((Some(_), _)) => "audio_match",
                    Ok((None, _)) => "no_match_or_cooldown",
                    Err(_) => "unavailable",
                };
                eprintln!(
                    "burrata_radio_identification {}",
                    json!({"generation":generation,
                    "reason":if station_tag_needs_validation {"unchanged_station_tag"} else {"missing_or_quarantined_metadata"},
                    "category":category})
                );
                // The station tag (or an earlier match) is the established identity within one song;
                // a fingerprint that drops its mix or version qualifier does not replace it.
                let identified = radio::adopt_identification(
                    &station.id,
                    generation,
                    station_reported.as_ref(),
                    recognized.ok().and_then(|(track, _note)| track),
                );
                metadata = identified.or(station_reported);
            }
            // A manual identification may have completed while this poll was
            // in flight. Reconcile again before stale station tags reach history.
            if metadata
                .as_ref()
                .is_some_and(|track| !track.metadata_confidence.contains("SongRec"))
            {
                metadata =
                    radio::reconcile_played_radio_metadata(&station.id, generation, metadata);
            }
            if let Some(occurrence) = transitions.observe(metadata.as_ref()) {
                if let Some(item) = metadata.as_ref() {
                    // Timestamp the moment this generation observes the song
                    // while output is audible; station program timestamps may
                    // precede the listener actually hearing it.
                    let listened_at = chrono::Utc::now().to_rfc3339();
                    let occurrence_key = format!("{}:{}", generation, occurrence);
                    // Persistence is gated by the existing user preference in
                    // record_radio_occurrence, and uses the canonical radio song
                    // Track builder there.
                    let persisted = history
                        .record_radio_occurrence(
                            &store,
                            &listening_session_id,
                            &occurrence_key,
                            &listened_at,
                            &station,
                            item,
                        )
                        .unwrap_or(false);
                    if !persisted {
                        live_history.insert(
                            0,
                            json!({
                                "id": format!("radio-live:{listening_session_id}:{occurrence}"),
                                "track": crate::playback_history::radio_song_track(&station, item),
                                "playedAt": listened_at,
                                "stationName": station.name,
                            }),
                        );
                        live_history.truncate(HISTORY_LIMIT);
                    }
                }
            }

            if cancelled(&cancel) || !*audible.borrow() || events.is_closed() {
                continue;
            }
            let mut recent_history = history_for_station(&history, &store, &station);
            for entry in live_history.iter().rev() {
                if !recent_history
                    .iter()
                    .any(|saved| saved["id"] == entry["id"])
                {
                    recent_history.insert(0, entry.clone());
                }
            }
            recent_history.truncate(HISTORY_LIMIT);
            if cancelled(&cancel) || !*audible.borrow() || events.is_closed() {
                continue;
            }
            let _ = events.send(RadioEvent::Metadata {
                generation,
                station: station.clone(),
                metadata,
                history: recent_history,
                poll_failed,
            });

            tokio::select! {
                biased;
                changed = cancel.changed() => if changed.is_err() || *cancel.borrow() { break; },
                changed = audible.changed() => if changed.is_err() { break; },
                _ = tokio::time::sleep(next_poll_delay(audible_since, needs_pcm_identification && should_recognize)) => {},
            }
        }
    });
}

fn cancelled(cancel: &watch::Receiver<bool>) -> bool {
    *cancel.borrow()
}

fn pcm_window_ready(audible_since: Instant) -> bool {
    audible_since.elapsed() >= Duration::from_secs(3)
}

fn next_poll_delay(audible_since: Instant, needs_recognition: bool) -> Duration {
    let ready_after = Duration::from_secs(3);
    if needs_recognition && audible_since.elapsed() < ready_after {
        ready_after.saturating_sub(audible_since.elapsed())
    } else {
        POLL_INTERVAL
    }
}

#[derive(Default)]
struct StationMetadataValidation {
    pair: Option<(String, String)>,
    checked_at: Option<Instant>,
    attempted_once: bool,
    seconds_remaining: Option<u64>,
    countdown_advanced_at: Option<Instant>,
}
impl StationMetadataValidation {
    fn observe(
        &mut self,
        metadata: Option<&RadioTrackMetadata>,
        seconds_remaining: Option<u64>,
        now: Instant,
    ) -> bool {
        let pair = metadata.map(|track| {
            (
                track.artist.trim().to_lowercase(),
                track.title.trim().to_lowercase(),
            )
        });
        let changed = self.pair != pair;
        if changed {
            self.pair = pair;
            self.checked_at = Some(now);
            self.seconds_remaining = None;
            self.countdown_advanced_at = None;
        }
        if self.pair.is_some() {
            match seconds_remaining {
                Some(remaining) => {
                    // Radio Paradise supplies a live program countdown. A
                    // decreasing countdown is fresh evidence for the same song;
                    // validating it every 90 seconds can replace station names
                    // with SongRec's alternate credits/version and create a
                    // second history occurrence for the same audible song.
                    if self
                        .seconds_remaining
                        .map_or(remaining > 0, |previous| remaining < previous)
                    {
                        self.countdown_advanced_at = Some(now);
                    }
                    self.seconds_remaining = Some(remaining);
                }
                None => {
                    self.seconds_remaining = None;
                    self.countdown_advanced_at = None;
                }
            }
            if self
                .countdown_advanced_at
                .is_some_and(|at| now.saturating_duration_since(at) < Duration::from_secs(90))
            {
                return false;
            }
        }
        !self.attempted_once
            || (self.pair.is_some()
                && self
                    .checked_at
                    .is_some_and(|at| now.saturating_duration_since(at) >= Duration::from_secs(90)))
    }
    fn attempted(&mut self, now: Instant) {
        self.attempted_once = true;
        self.checked_at = Some(now);
    }
}

struct TemporaryPcmFile(std::path::PathBuf);

impl Drop for TemporaryPcmFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn valid_track(metadata: &RadioTrackMetadata) -> bool {
    !metadata.title.trim().is_empty()
}

#[derive(Default)]
struct MetadataTransitions {
    current: Option<(String, String)>,
    occurrence: u64,
}

impl MetadataTransitions {
    fn seed(&mut self, metadata: Option<&RadioTrackMetadata>) {
        if let Some(metadata) = metadata.filter(|item| valid_track(item)) {
            self.current = Some((
                metadata.artist.trim().to_lowercase(),
                metadata.title.trim().to_lowercase(),
            ));
            self.occurrence = 1;
        }
    }
    /// Returns the new occurrence number only on a track transition. Callers
    /// skip this while paused or buffering, so silence in the observation stream
    /// does not create an artificial expiry.
    fn observe(&mut self, metadata: Option<&RadioTrackMetadata>) -> Option<u64> {
        let Some(metadata) = metadata.filter(|item| valid_track(item)) else {
            // A metadata gap does not prove a song transition. Keep the last
            // identity so A -> gap -> A remains one occurrence.
            return None;
        };
        let identity = (
            metadata.artist.trim().to_lowercase(),
            metadata.title.trim().to_lowercase(),
        );
        if self.current.as_ref() == Some(&identity) {
            return None;
        }
        self.current = Some(identity);
        self.occurrence = self.occurrence.saturating_add(1);
        Some(self.occurrence)
    }
}

pub fn history_for_station(
    history: &PlaybackHistory,
    store: &Store,
    station: &RadioStation,
) -> Vec<Value> {
    history
        .search(
            store,
            PlaybackHistorySearchOptions {
                provider: Some("radio".into()),
                station_id: Some(station.id.clone()),
                limit: HISTORY_LIMIT as u32,
                ..PlaybackHistorySearchOptions::default()
            },
        )
        .map(|page| page.items)
        .unwrap_or_default()
        .into_iter()
        .map(|entry| {
            json!({
                "id": entry.session_id,
                "track": entry.track,
                "playedAt": entry.played_at,
                "stationName": station.name,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(artist: &str, title: &str) -> RadioTrackMetadata {
        RadioTrackMetadata {
            identifiers: None,
            station_id: "test".into(),
            artist: artist.into(),
            title: title.into(),
            album: None,
            year: None,
            artwork_url: None,
            source_url: "https://example.test/metadata".into(),
            observed_at: None,
            metadata_confidence: "station metadata".into(),
        }
    }

    #[test]
    fn metadata_gaps_keep_occurrence_but_a_real_song_return_starts_another() {
        let song = track("Artist", "Song");
        let other = track("Artist", "Other");
        let mut transitions = MetadataTransitions::default();
        assert_eq!(transitions.observe(Some(&song)), Some(1));
        assert_eq!(transitions.observe(Some(&song)), None);
        assert_eq!(transitions.observe(None), None);
        assert_eq!(transitions.observe(Some(&song)), None);
        assert_eq!(transitions.observe(Some(&other)), Some(2));
        assert_eq!(transitions.observe(Some(&song)), Some(3));
    }

    #[test]
    fn track_change_starts_new_occurrence_but_unobserved_pause_preserves_it() {
        let first = track("Artist", "First");
        let second = track("Artist", "Second");
        let mut transitions = MetadataTransitions::default();
        assert_eq!(transitions.observe(Some(&first)), Some(1));
        // While paused/buffering the worker does not call observe.
        assert_eq!(transitions.observe(Some(&first)), None);
        assert_eq!(transitions.observe(Some(&second)), Some(2));
    }

    #[test]
    fn unchanged_station_tags_get_bounded_periodic_audio_validation() {
        let now = Instant::now();
        let song = track("Cassius", "I <3 U So");
        let mut validation = StationMetadataValidation::default();
        assert!(validation.observe(Some(&song), None, now));
        assert!(validation.observe(Some(&song), None, now + Duration::from_secs(3)));
        validation.attempted(now);
        assert!(!validation.observe(Some(&song), None, now + Duration::from_secs(89)));
        assert!(validation.observe(Some(&song), None, now + Duration::from_secs(90)));
        validation.attempted(now + Duration::from_secs(91));
        assert!(!validation.observe(Some(&song), None, now + Duration::from_secs(120)));
        assert!(!validation.observe(
            Some(&track("Other", "Next")),
            None,
            now + Duration::from_secs(180)
        ));
    }

    #[test]
    fn advancing_program_countdown_avoids_duplicate_fingerprint_occurrences() {
        let now = Instant::now();
        let song = track("Robert Plant", "All The King's Horses");
        let mut validation = StationMetadataValidation::default();
        let mut transitions = MetadataTransitions::default();
        assert_eq!(transitions.observe(Some(&song)), Some(1));
        // A healthy station countdown stays fresh even on a long track. No
        // fingerprint alternate spelling replaces its reusable song identity.
        for poll in 0..12 {
            let at = now + Duration::from_secs(poll * 30);
            assert!(!validation.observe(Some(&song), Some(360 - poll * 30), at));
            assert_eq!(transitions.observe(Some(&song)), None);
        }
        let other = track("Neil Young", "Helpless");
        assert!(!validation.observe(Some(&other), Some(300), now + Duration::from_secs(360)));
        assert_eq!(transitions.observe(Some(&other)), Some(2));
        assert!(!validation.observe(Some(&song), Some(360), now + Duration::from_secs(660)));
        assert_eq!(transitions.observe(Some(&song)), Some(3));
    }

    #[test]
    fn stalled_or_missing_countdown_still_requests_bounded_audio_validation() {
        let now = Instant::now();
        let song = track("Artist", "Song");
        let mut validation = StationMetadataValidation::default();
        assert!(!validation.observe(Some(&song), Some(300), now));
        assert!(!validation.observe(Some(&song), Some(300), now + Duration::from_secs(89)));
        assert!(validation.observe(Some(&song), Some(300), now + Duration::from_secs(90)));
        validation.attempted(now + Duration::from_secs(90));
        assert!(!validation.observe(Some(&song), Some(300), now + Duration::from_secs(179)));
        assert!(validation.observe(Some(&song), Some(300), now + Duration::from_secs(180)));
        assert!(!validation.observe(Some(&song), Some(240), now + Duration::from_secs(181)));
        assert!(validation.observe(Some(&song), None, now + Duration::from_secs(182)));
        let mut fresh = StationMetadataValidation::default();
        assert!(fresh.observe(Some(&song), None, now));
        assert!(fresh.observe(Some(&song), Some(0), now));
    }

    #[test]
    fn pcm_capture_waits_for_three_seconds_of_continuous_audible_output() {
        let now = Instant::now();
        assert!(!pcm_window_ready(now));
        assert!(pcm_window_ready(now - Duration::from_secs(3)));
    }
}
