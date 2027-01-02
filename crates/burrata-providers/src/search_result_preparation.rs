//! Bounded background pre-resolution of visible MusicBrainz search results.
//!
//! When the background preparation setting is on, the top few visible
//! MusicBrainz recordings are resolved one at a time with the ordinary
//! playback resolver, so a verified source locator and a fresh stream are
//! ready when the user clicks. A new search, a play request or active
//! playback loading cancels the work. With the setting off nothing runs.
use crate::{acquisition::AcquisitionManager, models::Track, playback_util::PlaybackDeadline};
use serde_json::json;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::watch;

pub const MAX_PREPARED_RESULTS: usize = 5;
const DEBOUNCE: Duration = Duration::from_millis(1500);
const PER_TRACK_BUDGET: Duration = Duration::from_secs(20);
const CACHE: &str = "playback.search-result-preparation.v1";
const READY_TTL_SECONDS: u64 = 6 * 3600;
const FAILED_TTL_SECONDS: u64 = 3600;
/// A prepared stream is reused by the click only while its signed stream
/// URL is certainly still valid.
const PREPARED_SOURCE_TTL: Duration = Duration::from_secs(20 * 60);
const MAX_PREPARED_SOURCES: usize = 2 * MAX_PREPARED_RESULTS;
/// Diagnostic operation-ID prefix of these background resolutions; the
/// diagnostics report labels them `preparationKind: "searchResult"`.
pub const OPERATION_PREFIX: &str = "preparation:search-result:";

struct PreparedSource {
    track_id: String,
    key: String,
    prepared_at: std::time::Instant,
    source: crate::playback_sources::ResolvedSource,
}

fn prepared_sources() -> &'static Mutex<Vec<PreparedSource>> {
    static PREPARED: OnceLock<Mutex<Vec<PreparedSource>>> = OnceLock::new();
    PREPARED.get_or_init(Default::default)
}

/// Keep a verified source resolved in the background for the click.
pub fn remember_prepared_source(
    track: &Track,
    settings: &crate::models::Settings,
    source: crate::playback_sources::ResolvedSource,
) {
    let Some(key) = cache_key(track, settings) else {
        return;
    };
    if source.origin != crate::playback_sources::ResolvedSourceOrigin::Existing
        || source.station.is_some()
    {
        return;
    }
    let Ok(mut rows) = prepared_sources().lock() else {
        return;
    };
    rows.retain(|row| row.track_id != track.id && row.prepared_at.elapsed() < PREPARED_SOURCE_TTL);
    while rows.len() >= MAX_PREPARED_SOURCES {
        rows.remove(0);
    }
    rows.push(PreparedSource {
        track_id: track.id.clone(),
        key,
        prepared_at: std::time::Instant::now(),
        source,
    });
}

/// The source prepared for exactly this request (same recording identity
/// and matching level), consumed once. A later replay uses the ordinary
/// verified locator and stream caches. The caller's settings and override
/// lookup only runs for an eligible request.
pub fn take_prepared_source(
    track: &Track,
    settings: impl FnOnce() -> Option<crate::models::Settings>,
) -> Option<(crate::playback_sources::ResolvedSource, Duration)> {
    if !eligible(track) || track.asset_id.is_some() {
        return None;
    }
    let key = cache_key(track, &settings()?)?;
    let mut rows = prepared_sources().lock().ok()?;
    rows.retain(|row| row.prepared_at.elapsed() < PREPARED_SOURCE_TTL);
    let index = rows
        .iter()
        .position(|row| row.track_id == track.id && row.key == key)?;
    let row = rows.remove(index);
    Some((row.source, row.prepared_at.elapsed()))
}

fn has_prepared_source(track: &Track, settings: &crate::models::Settings) -> bool {
    let Some(key) = cache_key(track, settings) else {
        return false;
    };
    prepared_sources().lock().is_ok_and(|rows| {
        rows.iter().any(|row| {
            row.track_id == track.id
                && row.key == key
                && row.prepared_at.elapsed() < PREPARED_SOURCE_TTL
        })
    })
}

#[derive(Default)]
struct State {
    generation: u64,
    stop: Option<watch::Sender<bool>>,
    /// Foreground playback is loading; background work must wait.
    foreground_loading: bool,
}

fn state() -> &'static Mutex<State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE.get_or_init(Default::default)
}

/// Only exact MusicBrainz recordings that playback would search for.
pub fn eligible(track: &Track) -> bool {
    track.provider == "musicbrainz"
        && track.id == format!("musicbrainz:{}", track.provider_id)
        && track.provider_id.len() == 36
        && track.local_path.is_none()
        && track.playback_range.is_none()
        && !track.title.trim().is_empty()
        && !track.artist.trim().is_empty()
        && !crate::recording_identity::placeholder_title(&track.title)
}

/// The bounded, ordered subset of visible results to prepare.
pub fn select(tracks: Vec<Track>) -> Vec<Track> {
    let mut seen = std::collections::HashSet::new();
    tracks
        .into_iter()
        .filter(eligible)
        .filter(|track| seen.insert(track.id.clone()))
        .take(MAX_PREPARED_RESULTS)
        .collect()
}

/// A play request cancels any running pre-resolution immediately.
pub fn yield_to_playback() {
    if let Ok(mut state) = state().lock() {
        if let Some(stop) = state.stop.take() {
            stop.send_replace(true);
        }
        state.generation = state.generation.wrapping_add(1);
    }
}

pub fn observe_playback_status(status: &str) {
    if let Ok(mut state) = state().lock() {
        state.foreground_loading = matches!(status, "resolving" | "buffering");
    }
}

/// Foreground playback is resolving or buffering a source right now.
pub fn foreground_loading() -> bool {
    state()
        .lock()
        .map_or(true, |state| state.foreground_loading)
}

fn cache_key(track: &Track, settings: &crate::models::Settings) -> Option<String> {
    let identity = crate::playback_sources::recording_identity_fingerprint(track)?;
    Some(format!("{:?}:{identity}", settings.matching_level))
}

/// Replace any earlier batch with `tracks` (empty cancels). Returns how many
/// results were queued.
pub fn schedule(acquisition: Arc<AcquisitionManager>, tracks: Vec<Track>) -> usize {
    let store = acquisition.alias_store();
    let enabled = store.settings().is_ok_and(|settings| {
        settings.background_source_preparation && settings.streaming_fallback_enabled
    }) && !acquisition
        .playback_host()
        .background_source_preparation_paused(&store);
    let selected = if enabled { select(tracks) } else { Vec::new() };
    let (stop, cancel) = watch::channel(false);
    let generation = {
        let Ok(mut state) = state().lock() else {
            return 0;
        };
        if let Some(previous) = state.stop.take() {
            previous.send_replace(true);
        }
        state.generation = state.generation.wrapping_add(1);
        if !selected.is_empty() {
            state.stop = Some(stop);
        }
        state.generation
    };
    let queued = selected.len();
    if queued == 0 {
        return 0;
    }
    burrata_core::rt::spawn(async move {
        run(acquisition, selected, cancel, generation).await;
    });
    queued
}

fn current(generation: u64, cancel: &watch::Receiver<bool>) -> bool {
    !*cancel.borrow()
        && state()
            .lock()
            .is_ok_and(|state| state.generation == generation)
}

async fn run(
    acquisition: Arc<AcquisitionManager>,
    tracks: Vec<Track>,
    cancel: watch::Receiver<bool>,
    generation: u64,
) {
    let mut wait = cancel.clone();
    tokio::select! {
        _ = tokio::time::sleep(DEBOUNCE) => {}
        _ = crate::playback_sources::wait_for_cancellation(wait.clone()) => return,
    }
    for track in tracks {
        // Never compete with a foreground load; wait for it to settle.
        while foreground_loading() {
            if !current(generation, &cancel) {
                return;
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(500)) => {}
                _ = wait.changed() => {}
            }
        }
        if !current(generation, &cancel) {
            return;
        }
        let store = acquisition.alias_store();
        let Ok(settings) = store.settings() else {
            return;
        };
        if !settings.background_source_preparation || !settings.streaming_fallback_enabled {
            return;
        }
        let Some(key) = cache_key(&track, &settings) else {
            continue;
        };
        // A recent failure is not retried. A recent success is reused only
        // while its prepared stream is still held in memory; otherwise (for
        // example after a restart) it is resolved again for the click.
        let failed_recently = store
            .get_provider_cache(CACHE, &key)
            .ok()
            .flatten()
            .is_some_and(|value| value["ready"] == false);
        if failed_recently || has_prepared_source(&track, &settings) {
            continue;
        }
        let deadline = PlaybackDeadline::after(PER_TRACK_BUDGET);
        let started = std::time::Instant::now();
        let result = tokio::time::timeout_at(
            deadline.instant(),
            crate::playback_sources::resolve_with_trace_context(
                &store,
                &acquisition,
                &track,
                None,
                cancel.clone(),
                Some(format!("{OPERATION_PREFIX}{}", uuid::Uuid::new_v4())),
                None,
                None,
            ),
        )
        .await;
        if !current(generation, &cancel) {
            // Interrupted work is not a verdict; a later search retries it.
            return;
        }
        let ready = matches!(result, Ok(Ok(_)));
        if let Ok(Ok(source)) = result {
            remember_prepared_source(&track, &settings, source);
        }
        let _ = store.set_provider_cache(
            CACHE,
            &key,
            &json!({"ready":ready,"elapsedMs":started.elapsed().as_millis()}),
            if ready {
                READY_TTL_SECONDS
            } else {
                FAILED_TTL_SECONDS
            },
        );
    }
    if let Ok(mut state) = state().lock() {
        if state.generation == generation {
            state.stop = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recording(index: usize) -> Track {
        let id = format!("00000000-0000-0000-0000-{index:012}");
        Track {
            id: format!("musicbrainz:{id}"),
            provider: "musicbrainz".into(),
            provider_id: id,
            title: format!("Song {index}"),
            artist: "Artist".into(),
            ..Track::default()
        }
    }

    #[test]
    fn ineligible_tracks_skip_prepared_source_store_reads() {
        let station = Track {
            id: "radio:fixture".into(),
            provider: "radio".into(),
            provider_id: "fixture".into(),
            ..recording(902)
        };
        let local_recording = Track {
            asset_id: Some("fixture-asset".into()),
            ..recording(903)
        };
        for track in [station, local_recording] {
            assert!(take_prepared_source(&track, || {
                panic!("an ineligible request must not read settings or overrides")
            })
            .is_none());
        }
    }

    #[test]
    fn a_successful_preparation_is_redone_when_its_stream_is_no_longer_held() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&directory.path().join("library.db")).unwrap();
        let settings = store.settings().unwrap();
        let track = recording(901);
        assert!(
            !has_prepared_source(&track, &settings),
            "e.g. after a restart"
        );
        let source = crate::playback_sources::ResolvedSource {
            origin: crate::playback_sources::ResolvedSourceOrigin::Existing,
            source: burrata_core::audio_source::AudioSource {
                input: "https://example.invalid/a.mp3".into(),
                ffmpeg: "ffmpeg".into(),
                headers: vec![],
                decoder_hint: None,
                cenc: None,
                transport: Default::default(),
            },
            candidate: None,
            quality: json!({}),
            station: None,
            duration: None,
        };
        remember_prepared_source(&track, &settings, source);
        assert!(has_prepared_source(&track, &settings));
        assert!(take_prepared_source(&track, || Some(settings.clone())).is_some());
        assert!(!has_prepared_source(&track, &settings));
    }

    #[test]
    fn selection_is_bounded_ordered_deduplicated_and_musicbrainz_only() {
        let mut rows = vec![recording(1), recording(1)];
        rows.push(Track {
            provider: "spotify".into(),
            ..recording(2)
        });
        let mut local = recording(3);
        local.local_path = Some("/music/song.flac".into());
        rows.push(local);
        rows.extend((4..12).map(recording));
        let selected = select(rows);
        assert_eq!(selected.len(), MAX_PREPARED_RESULTS);
        assert_eq!(
            selected
                .iter()
                .map(|track| track.title.as_str())
                .collect::<Vec<_>>(),
            ["Song 1", "Song 4", "Song 5", "Song 6", "Song 7"]
        );
        let mut untitled = recording(20);
        untitled.title = " ".into();
        assert!(!eligible(&untitled));
    }

    #[test]
    fn play_request_and_new_batch_cancel_the_previous_generation() {
        let (stop, cancel) = watch::channel(false);
        let generation = {
            let mut state = state().lock().unwrap();
            state.generation = state.generation.wrapping_add(1);
            state.stop = Some(stop);
            state.generation
        };
        assert!(current(generation, &cancel));
        yield_to_playback();
        assert!(*cancel.borrow());
        assert!(!current(generation, &cancel));
        observe_playback_status("resolving");
        assert!(foreground_loading());
        observe_playback_status("playing");
        assert!(!foreground_loading());
    }
}
