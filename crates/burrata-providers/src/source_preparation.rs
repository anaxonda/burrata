//! Bounded preparation for saved radio songs. No queue, history, tags or account writes.
use crate::{
    acquisition::AcquisitionManager,
    models::Track,
    playback_sources::{PlaybackDeadline, SourceTrace},
    storage::{LibraryWritePermit, Store},
};
use serde_json::json;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::{watch, Semaphore};

const FOREGROUND_QUIET_PERIOD: Duration = crate::background_work_policy::QUIET_PERIOD;
const MAX_QUIET_WAIT: Duration = Duration::from_secs(30);

#[derive(Default)]
struct PreparationGate {
    active: Option<(u64, watch::Sender<bool>)>,
    policy: crate::background_work_policy::BackgroundWorkPolicy,
    next_job_id: u64,
}

impl PreparationGate {
    fn foreground(&mut self, now: Instant) {
        self.policy.foreground(now);
        if let Some((_, stop)) = &self.active {
            stop.send_replace(true);
        }
    }

    fn quiet_remaining(&self, now: Instant) -> Duration {
        self.policy.quiet_remaining(now)
    }

    fn observe_playback(&mut self, status: &str, now: Instant) {
        if self.policy.observe_playback(status, now) {
            if let Some((_, stop)) = &self.active {
                stop.send_replace(true);
            }
        }
    }

    /// Called while holding the same gate lock as `foreground`, so a play
    /// request cannot land between the quiet check and active-job publication.
    fn register_if_quiet(&mut self, now: Instant, stop: watch::Sender<bool>) -> Option<u64> {
        if !self.quiet_remaining(now).is_zero() {
            return None;
        }
        self.next_job_id = self.next_job_id.wrapping_add(1).max(1);
        let id = self.next_job_id;
        self.active = Some((id, stop));
        Some(id)
    }

    fn clear_active(&mut self, id: u64) {
        if self
            .active
            .as_ref()
            .is_some_and(|(active_id, _)| *active_id == id)
        {
            self.active = None;
        }
    }
}

fn gate() -> &'static Mutex<PreparationGate> {
    static GATE: OnceLock<Mutex<PreparationGate>> = OnceLock::new();
    GATE.get_or_init(Default::default)
}
pub fn yield_to_playback() {
    crate::recording_verification::foreground();
    crate::search_result_preparation::yield_to_playback();
    crate::compilation_excerpt::yield_to_playback();
    if let Ok(mut state) = gate().lock() {
        state.foreground(Instant::now());
    }
}

pub fn observe_playback_status(status: &str) {
    crate::recording_verification::observe_playback(status);
    crate::search_result_preparation::observe_playback_status(status);
    let now = Instant::now();
    if let Ok(mut state) = gate().lock() {
        state.observe_playback(status, now);
    }
    crate::compilation_excerpt::observe_playback_status(status, now);
}

async fn wait_for_quiet_and_register(stop: watch::Sender<bool>) -> Option<u64> {
    loop {
        let remaining = gate()
            .lock()
            .map(|state| state.quiet_remaining(Instant::now()))
            .unwrap_or(FOREGROUND_QUIET_PERIOD);
        if !remaining.is_zero() {
            tokio::time::sleep(remaining.min(MAX_QUIET_WAIT)).await;
            continue;
        }
        let mut state = gate().lock().ok()?;
        if let Some(id) = state.register_if_quiet(Instant::now(), stop.clone()) {
            return Some(id);
        }
    }
}
const CACHE: &str = "playback.background-preparation.v2";
/// Consecutive identity refusals per song; outlives the refusal so the next one waits longer.
const REFUSALS: &str = "playback.background-preparation.refusals.v1";
const DAY_SECONDS: u64 = 86_400;

/// New matching rules give a refused song a new key, so it is tried again at once.
fn cache_key(level: crate::recording_match::MatchLevel, identity: &str) -> String {
    format!(
        "matching-v{}-{}:{level:?}:{identity}",
        crate::recording_match::EVALUATOR_VERSION,
        crate::radio_song::LEAD_RULES_VERSION,
    )
}

/// The same uploads are refused again an hour later; an outage may be over by then.
fn is_identity_refusal(error: &str) -> bool {
    use crate::playback_failure::{classify, FailureCategory, UNCONFIRMED_YOUTUBE};
    // "YouTube recording unconfirmed. … SoundCloud audio is DRM protected." is a refusal too.
    error.starts_with(UNCONFIRMED_YOUTUBE)
        || classify(error).category == FailureCategory::RecordingIdentityMismatch
}

fn refusal_ttl(refusals: u64) -> u64 {
    match refusals {
        0 | 1 => DAY_SECONDS,
        2 => 3 * DAY_SECONDS,
        _ => 7 * DAY_SECONDS,
    }
}

/// How long the outcome holds back the next background attempt. Playing the song never asks this.
fn remember_outcome(store: &Store, key: &str, ready: bool, refused: bool, elapsed_ms: u64) {
    let ttl = if ready {
        7 * DAY_SECONDS
    } else if refused {
        let refusals = store
            .get_provider_cache(REFUSALS, key)
            .ok()
            .flatten()
            .and_then(|count| count.as_u64())
            .unwrap_or(0)
            .saturating_add(1);
        let _ = store.set_provider_cache(REFUSALS, key, &json!(refusals), 30 * DAY_SECONDS);
        refusal_ttl(refusals)
    } else {
        3600
    };
    let payload = json!({"ready":ready,"elapsedMs":elapsed_ms});
    let _ = store.set_provider_cache(CACHE, key, &payload, ttl);
}

fn eligible(track: &Track) -> bool {
    track.provider == "radio_song"
        && track.local_path.is_none()
        && track.asset_id.is_none()
        && track.playback_range.is_none()
        && !track.artist.trim().is_empty()
        && !track.title.trim().is_empty()
        && !crate::recording_identity::placeholder_title(&track.title)
}

fn acquire_worker_write(
    host: &dyn crate::playback_sources_host::PlaybackSourcesHost,
    store: &Store,
) -> Option<LibraryWritePermit> {
    if host.background_source_preparation_paused(store) {
        return None;
    }
    store.try_library_write().ok()
}
/// At most 100 queued jobs, one provider operation at a time. A play click
/// cancels the active job. Queued work waits until playback has been inactive
/// for 30 seconds; an interrupted job is retried rather than discarded.
pub fn schedule(acquisition: Arc<AcquisitionManager>, tracks: Vec<Track>) {
    let store = acquisition.alias_store();
    if acquisition
        .playback_host()
        .background_source_preparation_paused(&store)
    {
        return;
    }
    static SLOTS: OnceLock<Arc<Semaphore>> = OnceLock::new();
    static QUEUED: OnceLock<Arc<Semaphore>> = OnceLock::new();
    let slots = SLOTS.get_or_init(|| Arc::new(Semaphore::new(1))).clone();
    let queue = QUEUED.get_or_init(|| Arc::new(Semaphore::new(100))).clone();
    for track in tracks.into_iter().filter(eligible).take(100) {
        let Ok(queued) = queue.clone().try_acquire_owned() else {
            break;
        };
        let acquisition = acquisition.clone();
        let slots = slots.clone();
        burrata_core::rt::spawn(async move {
            let _queued = queued;
            // Keep launch/UI work ahead of background metadata reads.
            tokio::time::sleep(Duration::from_secs(15)).await;
            let Ok(_permit) = slots.acquire_owned().await else {
                return;
            };
            loop {
                let (stop, cancel) = watch::channel(false);
                let Some(active_id) = wait_for_quiet_and_register(stop).await else {
                    return;
                };
                // Re-read after the quiet period, since the player/library/settings
                // may have changed while this queued task was waiting.
                let store = acquisition.alias_store();
                // Restore staging must exclude the whole provider-backed worker,
                // not just its final cache write. Acquire only after the foreground
                // quiet wait so ordinary playback keeps restore responsive.
                let Some(_library_write) =
                    acquire_worker_write(acquisition.playback_host().as_ref(), &store)
                else {
                    if let Ok(mut state) = gate().lock() {
                        state.clear_active(active_id);
                    }
                    return;
                };
                let Ok(Some(saved)) = store.get_library_track(&track.id) else {
                    if let Ok(mut state) = gate().lock() {
                        state.clear_active(active_id);
                    }
                    return;
                };
                if !eligible(&saved) {
                    if let Ok(mut state) = gate().lock() {
                        state.clear_active(active_id);
                    }
                    return;
                }
                let Ok(settings) = store.settings() else {
                    if let Ok(mut state) = gate().lock() {
                        state.clear_active(active_id);
                    }
                    return;
                };
                if !settings.background_source_preparation || !settings.streaming_fallback_enabled {
                    if let Ok(mut state) = gate().lock() {
                        state.clear_active(active_id);
                    }
                    return;
                }
                let Ok(key) = crate::remote_playlists::alias_hydration_key(&saved) else {
                    if let Ok(mut state) = gate().lock() {
                        state.clear_active(active_id);
                    }
                    return;
                };
                let key = cache_key(settings.matching_level, &key);
                if store
                    .get_provider_cache(CACHE, &key)
                    .ok()
                    .flatten()
                    .is_some()
                {
                    if let Ok(mut state) = gate().lock() {
                        state.clear_active(active_id);
                    }
                    return;
                }
                let started = std::time::Instant::now();
                let deadline = PlaybackDeadline::after(Duration::from_secs(20));
                let result = tokio::time::timeout_at(
                    deadline.instant(),
                    crate::playback_sources::resolve_with_trace_context(
                        &store,
                        &acquisition,
                        &saved,
                        None,
                        cancel.clone(),
                        Some(format!("preparation:radio-source:{}", uuid::Uuid::new_v4())),
                        None,
                        None,
                    ),
                )
                .await;
                let mut provider = result
                    .as_ref()
                    .ok()
                    .and_then(|r| r.as_ref().ok())
                    .and_then(|s| s.candidate.as_ref())
                    .map(|c| c.provider.clone())
                    .unwrap_or_else(|| "catalog".into());
                let mut ready = matches!(result, Ok(Ok(_)));
                let refused = matches!(&result, Ok(Err(error)) if is_identity_refusal(error));
                if !ready
                    && !*cancel.borrow()
                    && crate::bandcamp_fallback::eligible(&saved, &settings, false, 2)
                {
                    let deadline = PlaybackDeadline::after(Duration::from_secs(45));
                    provider = "bandcamp".into();
                    ready = matches!(
                        tokio::time::timeout_at(
                            deadline.instant(),
                            crate::bandcamp_fallback::resolve(
                                &store,
                                &acquisition,
                                &saved,
                                &settings,
                                cancel.clone(),
                                SourceTrace::new(None, None, None).into(),
                                deadline,
                                &[],
                                true
                            )
                        )
                        .await,
                        Ok(Ok(_))
                    );
                }
                if !*cancel.borrow() {
                    // Fingerprint includes identity/manual edits; failures expire sooner.
                    let unchanged = store
                        .get_library_track(&saved.id)
                        .ok()
                        .flatten()
                        .and_then(|t| crate::remote_playlists::alias_hydration_key(&t).ok())
                        == Some(key.rsplit(':').next().unwrap_or_default().to_owned());
                    if unchanged {
                        let elapsed_ms = started.elapsed().as_millis() as u64;
                        remember_outcome(&store, &key, ready, refused, elapsed_ms);
                        if ready {
                            acquisition.notify_source_ready(&saved, &provider);
                        }
                    }
                }
                if let Ok(mut current) = gate().lock() {
                    current.clear_active(active_id);
                }
                if !*cancel.borrow() {
                    break;
                }
            }
        });
    }
}

pub fn schedule_saved(acquisition: Arc<AcquisitionManager>) {
    let store = acquisition.alias_store();
    if acquisition
        .playback_host()
        .background_source_preparation_paused(&store)
        || !store
            .settings()
            .is_ok_and(|s| s.background_source_preparation)
    {
        return;
    }
    let offset = store
        .get_json_preference("sourcePreparation.scanOffset.v1")
        .ok()
        .flatten()
        .and_then(|v| v.as_u64())
        .unwrap_or(0)
        .min(1_000_000) as usize;
    if let Ok((tracks, total, _, _)) = store.list_tracks_page_with_sort_state_and_origin(
        "library",
        None,
        100,
        offset,
        None,
        Some("dateAdded"),
        Some("desc"),
        None,
        None,
        None,
        None,
        Some("radio_song"),
    ) {
        let next = if offset.saturating_add(100) >= total {
            0
        } else {
            offset + 100
        };
        let _ = store.set_json_preference("sourcePreparation.scanOffset.v1", &json!(next));
        schedule(acquisition, tracks);
    }
}

/// Number of saved radio recordings that can still be queued for source
/// preparation. This follows the scheduler's settings, identity, eligibility,
/// and cache checks so restore review reports actionable work only.
pub fn pending_count(store: &Store) -> Result<usize, String> {
    let settings = store.settings().map_err(|error| error.to_string())?;
    if !settings.background_source_preparation || !settings.streaming_fallback_enabled {
        return Ok(0);
    }
    // Only saved radio songs are eligible; don't load the whole library to find them.
    let tracks = store
        .list_library_tracks_from_provider("radio_song")
        .map_err(|error| error.to_string())?;
    let mut pending = 0usize;
    for track in tracks.into_iter().filter(eligible) {
        let Ok(identity) = crate::remote_playlists::alias_hydration_key(&track) else {
            continue;
        };
        let key = cache_key(settings.matching_level, &identity);
        let cached = store
            .get_provider_cache(CACHE, &key)
            .map_err(|error| error.to_string())?;
        if cached.is_none() {
            pending += 1;
        }
    }
    Ok(pending)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preparation_only_accepts_reusable_radio_recordings() {
        let mut track = Track {
            provider: "radio_song".into(),
            title: "Nighttime in the Backyard".into(),
            artist: "Lucas Santtana & Arto Lindsay".into(),
            ..Default::default()
        };
        assert!(eligible(&track));
        track.title = "[data track]".into();
        assert!(!eligible(&track));
        track.title = "Matthew".into();
        track.provider = "spotify".into();
        assert!(!eligible(&track));
    }

    #[test]
    fn identity_refusals_back_off_and_outages_do_not() {
        use crate::playback_sources::{SOURCE_IDENTITY_REJECTED, SOURCE_MISSING_DURATION};
        for refused in [
            SOURCE_MISSING_DURATION,
            SOURCE_IDENTITY_REJECTED,
            "YouTube recording unconfirmed. Missing complete performer credits. SoundCloud audio is DRM protected.",
        ] {
            assert!(is_identity_refusal(refused), "{refused}");
        }
        for outage in [
            "Monochrome audio returned HTTP 401 Unauthorized",
            "Monochrome search returned HTTP 502 Bad Gateway",
            "Audio source extraction timed out",
        ] {
            assert!(!is_identity_refusal(outage), "{outage}");
        }
        let days = [1, 2, 3, 4].map(|n| refusal_ttl(n) / DAY_SECONDS);
        assert_eq!(days, [1, 3, 7, 7]);

        let dir = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&dir.path().join("db.sqlite")).unwrap();
        let refusals = || store.get_provider_cache(REFUSALS, "k").unwrap();
        remember_outcome(&store, "k", false, false, 1);
        assert_eq!(refusals(), None);
        remember_outcome(&store, "k", false, true, 1);
        remember_outcome(&store, "k", false, true, 1);
        assert_eq!(refusals(), Some(json!(2)));
        assert!(store.get_provider_cache(CACHE, "k").unwrap().is_some());
    }

    #[test]
    fn source_preparation_worker_cannot_start_during_restore_staging() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&dir.path().join("db.sqlite")).unwrap();
        let _restore = store.try_restore_permit().unwrap();

        assert!(
            acquire_worker_write(&crate::test_support::StubPlaybackSourcesHost, &store).is_none()
        );
    }

    #[test]
    fn foreground_before_registration_defers_background_work() {
        let now = Instant::now();
        let mut state = PreparationGate::default();
        state.foreground(now);
        let (stop, _) = watch::channel(false);

        assert!(state.register_if_quiet(now, stop.clone()).is_none());
        assert_eq!(state.quiet_remaining(now), FOREGROUND_QUIET_PERIOD);
        assert!(state
            .register_if_quiet(now + FOREGROUND_QUIET_PERIOD, stop)
            .is_some());
    }

    #[test]
    fn foreground_after_registration_cancels_the_active_job() {
        let now = Instant::now();
        let mut state = PreparationGate::default();
        let (stop, mut cancel) = watch::channel(false);

        assert!(state.register_if_quiet(now, stop).is_some());
        assert!(!*cancel.borrow());
        state.foreground(now + Duration::from_secs(1));

        assert!(*cancel.borrow());
    }

    #[test]
    fn playback_cancels_registered_work_and_blocks_replacement_until_idle() {
        let now = Instant::now();
        let mut state = PreparationGate::default();
        let (stop, cancel) = watch::channel(false);
        let first = state.register_if_quiet(now, stop).unwrap();
        state.observe_playback("playing", now);
        assert!(*cancel.borrow());
        state.clear_active(first);

        let (next, _) = watch::channel(false);
        assert!(state
            .register_if_quiet(now + Duration::from_secs(300), next.clone())
            .is_none());
        state.observe_playback("paused", now + Duration::from_secs(301));
        assert!(state
            .register_if_quiet(now + Duration::from_secs(330), next.clone())
            .is_none());
        let second = state
            .register_if_quiet(now + Duration::from_secs(331), next.clone())
            .unwrap();
        // Late cleanup from the cancelled job cannot unregister a replacement.
        state.clear_active(first);
        assert_eq!(state.active.as_ref().map(|(id, _)| *id), Some(second));
        state.observe_playback("resolving", now + Duration::from_secs(332));
        assert!(*next.borrow());
    }

    #[test]
    fn next_queued_job_waits_for_quiet_period_after_foreground_yield() {
        let now = Instant::now();
        let mut state = PreparationGate::default();
        let (first_stop, mut first_cancel) = watch::channel(false);
        let first_id = state.register_if_quiet(now, first_stop).unwrap();

        state.foreground(now + Duration::from_secs(5));
        assert!(*first_cancel.borrow());
        state.clear_active(first_id);
        let (next_stop, _) = watch::channel(false);
        assert!(state
            .register_if_quiet(now + Duration::from_secs(34), next_stop.clone())
            .is_none());
        assert_eq!(
            state.quiet_remaining(now + Duration::from_secs(34)),
            Duration::from_secs(1)
        );
        assert!(state
            .register_if_quiet(now + Duration::from_secs(35), next_stop.clone())
            .is_some());
    }
}
