//! Shared, demand-only alias work. No scheduler and no automatic playback.
use crate::{
    acquisition::AcquisitionManager,
    models::Track,
    playback_util::{wait_for_cancellation, PlaybackDeadline},
    storage::Store,
    trace_sink::{SourceTraceSink, TraceHandle},
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};
use tokio::sync::watch;

// v10 invalidates prior negatives because request-scoped lexical discovery now
// falls back to bounded release search when an exact Spotify album URL has no
// MusicBrainz URL entity.
const NEGATIVE_CACHE_NAMESPACE: &str = "artists.alias-discovery.negative.v10";

struct Flight {
    id: uuid::Uuid,
    users: AtomicUsize,
    stop: watch::Sender<bool>,
    result: watch::Sender<Option<Result<(), String>>>,
}
struct Lease(Arc<Flight>);
impl Drop for Lease {
    fn drop(&mut self) {
        if self.0.users.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.0.stop.send_replace(true);
        }
    }
}
fn flights() -> &'static Mutex<HashMap<String, Arc<Flight>>> {
    static FLIGHTS: OnceLock<Mutex<HashMap<String, Arc<Flight>>>> = OnceLock::new();
    FLIGHTS.get_or_init(Default::default)
}
fn fingerprint(track: &Track) -> String {
    crate::remote_playlists::alias_hydration_key(track)
        .unwrap_or_else(|_| format!("{:x}", Sha256::digest(track.id.as_bytes())))
}

fn lookup_flight_key(
    store: &Arc<burrata_store::storage::Store>,
    track: &Track,
    hash: &str,
    trace: &dyn SourceTraceSink,
) -> String {
    let needs_request_local_context = track.provider == "spotify"
        && crate::artist_credit_aliases::has_verified_spotify_request_credits(track)
        && store.get_library_track(&track.id).ok().flatten().is_none();
    if needs_request_local_context {
        format!("{:p}:{hash}:{}", Arc::as_ptr(store), trace.resolution_id())
    } else {
        format!("{:p}:{hash}", Arc::as_ptr(store))
    }
}

fn negative_cache_key(original: &Track, hydrated: &Track) -> Option<String> {
    if original.provider == "spotify" {
        // A Spotify no-match is meaningful only for a complete, verified
        // catalog identity. Bind it to the hydrated track fingerprint so a
        // later artist-ID/ISRC enrichment cannot inherit an older negative.
        let identity = crate::artist_credit_aliases::spotify_artist_credit_fingerprint(hydrated)?;
        let bytes = serde_json::to_vec(&identity).ok()?;
        // Prior misses may have skipped recording-title discovery after all
        // artist IDs mapped. Leave no-ISRC keys on their existing version.
        let scope = if identity.isrc.is_some() {
            "spotify-isrc-v2"
        } else {
            "spotify"
        };
        Some(format!("{scope}:{:x}", Sha256::digest(bytes)))
    } else {
        Some(fingerprint(original))
    }
}

// A saved, complete identity can reuse its semantic negative before another
// cold lexical lookup. Unsaved requests still obtain fresh exact provenance
// through their existing request-local route before consulting negatives.
fn saved_spotify_negative_key(
    store: &burrata_store::storage::Store,
    track: &Track,
) -> Option<String> {
    if track.provider != "spotify" || store.get_library_track(&track.id).ok().flatten().is_none() {
        return None;
    }
    if let Some(key) = negative_cache_key(track, track) {
        return Some(key);
    }
    let hydrated = crate::remote_playlists::read_alias_hydrated_track(store, track)?;
    negative_cache_key(track, &hydrated)
}

fn can_cache_no_verified_evidence(
    track: &Track,
    has_saved_row: bool,
    has_fresh_exact: bool,
) -> bool {
    track.provider != "spotify" || has_saved_row || has_fresh_exact
}

pub fn enabled() -> bool {
    std::env::var("BURRATA_ARTIST_ALIAS_DISCOVERY").as_deref() != Ok("0")
}

fn has_known_names(store: &Store, track: &Track, trace: &TraceHandle) -> bool {
    let known = crate::artist_credit_aliases::cached_verified_playback_artist_aliases_with_fresh_exact_track(
        store,
        track,
        trace.fresh_exact_alias_track(track).as_ref(),
    );
    crate::artist_alias_discovery::has_cached_request_scoped_discogs_lexical_alias(store, track)
        || known.has_verified_credit_sets()
        || !known.tracks().is_empty()
}

/// A verified artist name says nothing about the title, which may still be a translation.
fn names_complete(store: &Store, track: &Track, known: bool) -> bool {
    known && !crate::native_names::title_unknown(store, track)
}

/// `last_resort` starts only when the alias lookup is over and left nothing to use, and it ends at
/// `until`. Without a time it never starts.
async fn unless_known(
    lookup: impl std::future::Future<Output = Result<(), String>>,
    found: impl FnOnce() -> bool,
    until: Option<tokio::time::Instant>,
    last_resort: impl std::future::Future<Output = ()>,
) -> Result<(), String> {
    let result = lookup.await;
    if let Some(until) = until.filter(|until| *until > tokio::time::Instant::now()) {
        if !found() {
            let _ = tokio::time::timeout_at(until, last_resort).await;
        }
    }
    result
}

/// When the original names have to be known: within the 20 seconds a playback started with, also
/// when a slow device got more time for its extraction.
fn original_names_until(deadline: PlaybackDeadline, elapsed: Duration) -> tokio::time::Instant {
    deadline.cap(crate::playback_sources::PLAYBACK_RESOLUTION_DEADLINE.saturating_sub(elapsed))
}

/// An earlier "no other names" is about verified names only. It must not end a lookup that could
/// still ask for the original ones, for example because their source was busy at the time.
fn original_names_missing(
    store: &Store,
    track: &Track,
    until: Option<tokio::time::Instant>,
) -> bool {
    until.is_some() && crate::native_names::unknown(store, track)
}

/// Find the other names of a track that is about to be played.
pub async fn lookup(
    acquisition: &AcquisitionManager,
    track: &Track,
    cancel: watch::Receiver<bool>,
    deadline: PlaybackDeadline,
    trace: &dyn SourceTraceSink,
) -> Result<(), String> {
    #[cfg(test)]
    if let Some(fixture) = acquisition.app_service::<crate::acquisition::NativeRetryFixture>() {
        fixture.lookup(&acquisition.alias_store(), track).await;
        return Ok(());
    }
    let elapsed = Duration::from_millis(trace.elapsed_ms().min(u64::MAX as u128) as u64);
    let until = original_names_until(deadline, elapsed);
    lookup_names(acquisition, track, cancel, deadline, trace, Some(until)).await
}

/// `original_names_until` is `None` when the result cannot use original names: they only play a
/// song, they never prove a file.
async fn lookup_names(
    acquisition: &AcquisitionManager,
    track: &Track,
    cancel: watch::Receiver<bool>,
    deadline: PlaybackDeadline,
    trace: &dyn SourceTraceSink,
    original_names_until: Option<tokio::time::Instant>,
) -> Result<(), String> {
    let store = acquisition.alias_store();
    let hash = fingerprint(track);
    // Non-Spotify sources already have complete source identity at this point.
    // Spotify must hydrate before consulting a negative cache entry.
    if track.provider != "spotify"
        && !original_names_missing(&store, track, original_names_until)
        && store
            .get_provider_cache(NEGATIVE_CACHE_NAMESPACE, &hash)?
            .is_some()
    {
        trace.event(
            "alias_lookup_skipped",
            &track.provider,
            json!({"reason":"negative_cache"}),
        );
        return Ok(());
    }
    let mut key = lookup_flight_key(&store, track, &hash, trace);
    // A lookup without the host's sign-ins finds less; the owner never waits for that one.
    if acquisition.withholds_host_accounts() {
        key.push_str(":guest");
    }
    // A playback must not join a download's lookup, which leaves the original names out.
    if original_names_until.is_none() {
        key.push_str(":download");
    }
    let acquisition = acquisition.clone();
    let track = track.clone();
    let worker_trace = trace.to_handle();
    shared(key,cancel,deadline,trace,move |stop, shared_id| async move {
        let worker_trace=worker_trace.with_shared_lookup(shared_id);
        let started=Instant::now();
        let worker_deadline=PlaybackDeadline::after(Duration::from_secs(20));
        worker_trace.event("alias_discovery_start",&track.provider,json!({}));
        let result=tokio::select! {
            biased;
            _=wait_for_cancellation(stop.clone())=>Err("Cancelled".into()),
            _=tokio::time::sleep_until(worker_deadline.instant())=>Err("Alias discovery deadline exceeded".into()),
            result=async {
                // Both discovery routes consume one public-metadata budget.
                // A failed lexical lookup must not reset the 24-request cap
                // when the existing hydration/recording route runs afterward.
                let (result, stats): (Result<(), String>, _) = crate::artist_alias_discovery::with_discovery_budget(async {
                let known_names = async {
                if track.provider == "spotify" {
                    if crate::artist_alias_discovery::has_cached_request_scoped_discogs_lexical_alias(&store, &track) {
                        return Ok(());
                    }
                    if let Some(key) = saved_spotify_negative_key(&store, &track) {
                        if store.get_provider_cache(NEGATIVE_CACHE_NAMESPACE, &key)?.is_some() {
                            worker_trace.event("alias_lookup_skipped", &track.provider, json!({"reason":"negative_cache","identity":"saved_complete"}));
                            return Ok(());
                        }
                    }
                    // This path accepts only the original structured album
                    // request. A provider failure leaves the established exact
                    // hydration route available under the same outer deadline.
                    let _lexical_report = crate::artist_alias_discovery::discover_request_scoped_discogs_lexical_aliases_traced(
                        &store, &track, worker_trace.clone(),
                    ).await;
                    if crate::artist_alias_discovery::has_cached_request_scoped_discogs_lexical_alias(&store, &track) {
                        return Ok(());
                    }
                }
                let hydrated = if track.provider == "spotify" {
                    if crate::artist_credit_aliases::has_verified_spotify_request_credits(&track)
                        && store.get_library_track(&track.id).ok().flatten().is_none()
                    {
                        if let Some(fresh) = worker_trace.fresh_exact_alias_track(&track) {
                            fresh
                        } else {
                            acquisition.prepare_alias_track(
                                &track,
                                stop.clone(),
                                worker_deadline.instant(),
                                &worker_trace.clone(),
                            ).await?
                        }
                    } else if crate::artist_credit_aliases::spotify_artist_credit_fingerprint(&track).is_some() {
                        track.clone()
                    } else if let Some(cached) = crate::remote_playlists::read_alias_hydrated_track(&store, &track) {
                        cached
                    } else {
                        acquisition.prepare_alias_track(&track,stop.clone(),worker_deadline.instant(),&worker_trace.clone()).await?
                    }
                } else {
                    track.clone()
                };
                let negative_key = negative_cache_key(&track, &hydrated);
                if let Some(key) = negative_key.as_deref() {
                    if store.get_provider_cache(NEGATIVE_CACHE_NAMESPACE, key)?.is_some() {
                        worker_trace.event("alias_lookup_skipped", &track.provider, json!({"reason":"negative_cache","identity":"complete"}));
                        return Ok(());
                    }
                }
                let report=crate::artist_alias_discovery::discover_verified_artist_aliases_traced(&store,&hydrated,worker_trace.clone()).await;
                report.result?;
                let has_fresh_exact = worker_trace.fresh_exact_alias_track(&track).is_some();
                let has_saved_row = store.get_library_track(&track.id).ok().flatten().is_some();
                if crate::artist_credit_aliases::cached_verified_playback_artist_aliases_with_fresh_exact_track(
                    &store,
                    &track,
                    worker_trace.fresh_exact_alias_track(&track).as_ref(),
                ).has_verified_credit_sets() == false {
                    if can_cache_no_verified_evidence(&track, has_saved_row, has_fresh_exact) {
                        if let Some(key) = negative_key {
                            store.set_provider_cache(NEGATIVE_CACHE_NAMESPACE,&key,&json!({"outcome":"no_verified_evidence","identity":"complete"}),24*60*60)?;
                        }
                    }
                }
                Ok(())
                };
                let original_names = async {
                    let native = crate::native_names::discover(&store, &track).await;
                    worker_trace.event("native_names_end",&track.provider,json!({"ok":native.is_ok()}));
                };
                unless_known(known_names, || names_complete(&store, &track, has_known_names(&store, &track, &worker_trace)), original_names_until, original_names).await
                }).await;
                worker_trace.event("alias_discovery_work",&track.provider,json!({"metadataRequests":stats.requests,"bytes":stats.bytes,"queueMs":stats.queue_ms,"httpMs":stats.http_ms,"lastStatus":stats.last_status,"ok":result.is_ok()}));
                result
            }=>result,
        };
        worker_trace.event("alias_discovery_end",&track.provider,json!({"durationMs":started.elapsed().as_secs_f64()*1000.0,"ok":result.is_ok(),"cancelled":result.as_ref().err().is_some_and(|e|e=="Cancelled")}));
        result
    }).await
}

async fn shared<F, Fut>(
    key: String,
    cancel: watch::Receiver<bool>,
    deadline: PlaybackDeadline,
    trace: &dyn SourceTraceSink,
    work: F,
) -> Result<(), String>
where
    F: FnOnce(watch::Receiver<bool>, uuid::Uuid) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<(), String>> + Send + 'static,
{
    if *cancel.borrow() {
        return Err("Cancelled".into());
    }
    if deadline.remaining().is_zero() {
        return Err("Alias lookup deadline exceeded".into());
    }
    let (flight, joined) = {
        let mut map = flights()
            .lock()
            .map_err(|_| "Alias lookup state unavailable")?;
        if let Some(flight) = map.get(&key).filter(|f| !*f.stop.borrow()) {
            flight.users.fetch_add(1, Ordering::AcqRel);
            (flight.clone(), true)
        } else {
            let (stop, _) = watch::channel(false);
            let (result, _) = watch::channel(None);
            let flight = Arc::new(Flight {
                id: uuid::Uuid::new_v4(),
                users: AtomicUsize::new(1),
                stop,
                result,
            });
            map.insert(key.clone(), flight.clone());
            (flight, false)
        }
    };
    let _lease = Lease(flight.clone());
    let trace = trace.with_shared_lookup(flight.id);
    trace.event("alias_lookup_start", "other", json!({"joined":joined}));
    if !joined {
        let task = flight.clone();
        tokio::spawn(async move {
            let result = work(task.stop.subscribe(), task.id).await;
            task.result.send_replace(Some(result));
            if let Ok(mut map) = flights().lock() {
                if map
                    .get(&key)
                    .is_some_and(|current| Arc::ptr_eq(current, &task))
                {
                    map.remove(&key);
                }
            }
        });
    }
    let started = Instant::now();
    let mut receiver = flight.result.subscribe();
    let result = tokio::select! {
        biased;
        _=wait_for_cancellation(cancel)=>Err("Cancelled".into()),
        _=tokio::time::sleep_until(deadline.instant())=>Err("Alias lookup deadline exceeded".into()),
        result=async { loop { if let Some(result)=receiver.borrow().clone(){return result;} if receiver.changed().await.is_err(){return Err("Alias lookup stopped".into());} } }=>result,
    };
    trace.event("alias_lookup_end","other",json!({"durationMs":started.elapsed().as_secs_f64()*1000.0,"ok":result.is_ok(),"outcome":if result.is_ok(){"completed"}else if result.as_ref().err().is_some_and(|e|e=="Cancelled"){"cancelled"}else{"failed"}}));
    result
}

/// Whether a download's recording match can use artist aliases for this
/// track: its credits come from a catalog that carries identity (Spotify,
/// MusicBrainz or Discogs) or it has an ISRC from a store or local file.
pub fn download_identity_eligible(track: &Track) -> bool {
    track.provider == "spotify"
        || track.provider == "catalog"
            && matches!(
                track.provenance["catalogProvider"].as_str(),
                Some("musicbrainz" | "discogs")
            )
        || matches!(
            track.provider.as_str(),
            "beatport" | "traxsource" | "local" | "radio_song"
        ) && track.isrc.is_some()
}

/// Warm the alias cache for a download so the match policy can use artist
/// aliases (the app's `prepare_download_match_identity`). Does nothing for
/// tracks that are not eligible or when alias discovery is turned off.
pub async fn prepare_download_match_identity(
    acquisition: &AcquisitionManager,
    track: &Track,
    cancel: watch::Receiver<bool>,
    trace: &dyn SourceTraceSink,
) -> Result<(), String> {
    if !enabled() || !download_identity_eligible(track) {
        return Ok(());
    }
    let deadline = PlaybackDeadline::after(Duration::from_secs(8));
    let _ = lookup_names(acquisition, track, cancel.clone(), deadline, trace, None).await;
    if *cancel.borrow() {
        return Err("Download identity preparation cancelled".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test double for the app's `SourceTrace`: clones keep one resolution id.
    #[derive(Clone)]
    struct IdTrace(uuid::Uuid);
    impl IdTrace {
        fn new() -> Self {
            Self(uuid::Uuid::new_v4())
        }
    }
    impl crate::trace_sink::SourceTraceSink for IdTrace {
        fn event_scoped(&self, _: &'static str, _: serde_json::Value) {}
        fn is_enabled(&self) -> bool {
            false
        }
        fn elapsed_ms(&self) -> u128 {
            0
        }
        fn exact_release_projection(&self) -> bool {
            false
        }
        fn alternate_youtube_client(&self) -> bool {
            false
        }
        fn skip_youtube_forbidden_retry(&self) -> bool {
            false
        }
        fn can_spend_extraction_for(&self, _: &str) -> bool {
            true
        }
        fn try_spend_extraction_for(&self, _: &str) -> bool {
            true
        }
        fn isrc_crosswalk_query(&self, _: &crate::models::Track) -> Option<String> {
            None
        }
        fn lastfm_catalog_retrieval_query(&self) -> Option<String> {
            None
        }
        fn playback_release_retrieval_query(&self, _: &crate::models::Track) -> Option<String> {
            None
        }
        fn provider_search_timeout(&self, _: &str) -> Option<std::time::Duration> {
            None
        }
        fn remember_lastfm_catalog_leads(
            &self,
            _: &crate::models::Track,
            _: &[crate::models::Candidate],
        ) {
        }
        fn verified_search_titles(&self) -> Vec<String> {
            Vec::new()
        }
        fn record_resolved_assessment(&self, _: &str, _: &crate::recording_match::MatchAssessment) {
        }
        fn with_event_provider(&self, _: &str) -> crate::trace_sink::TraceHandle {
            std::sync::Arc::new(IdTrace(self.0))
        }
        fn with_shared_lookup(&self, _: uuid::Uuid) -> crate::trace_sink::TraceHandle {
            std::sync::Arc::new(IdTrace(self.0))
        }
        fn resolution_id(&self) -> uuid::Uuid {
            self.0
        }
        fn fresh_exact_alias_track(
            &self,
            _: &crate::models::Track,
        ) -> Option<crate::models::Track> {
            None
        }
        fn to_handle(&self) -> crate::trace_sink::TraceHandle {
            std::sync::Arc::new(IdTrace(self.0))
        }
        fn event(&self, _: &'static str, _: &str, _: serde_json::Value) {}
        fn remember_fresh_exact_catalog_track(
            &self,
            _: &crate::models::Track,
            _: crate::models::Track,
        ) -> bool {
            false
        }
        fn remember_fresh_exact_alias_track(
            &self,
            _: &crate::models::Track,
            _: crate::models::Track,
        ) -> bool {
            false
        }
    }

    fn spotify_track_with_artist_identity() -> Track {
        let track_id = "0123456789012345678901";
        let artist_id = "abcdefghijklmnopqrstuv";
        let mut track = Track {
            id: format!("spotify:{track_id}"),
            provider: "spotify".into(),
            provider_id: track_id.into(),
            source_url: format!("https://open.spotify.com/track/{track_id}"),
            title: "Example song".into(),
            artist: "Example artist".into(),
            duration_seconds: Some(180.0),
            ..Track::default()
        };
        track.provenance = json!({
            "catalog":{"verified":true,"provider":"spotify","providerId":track_id,
                "artistCount":1,"artists":[{"provider":"spotify","id":artist_id,"name":"Example artist"}]},
            "remoteCatalog":{"trackId":track_id,"title":"Example song","artist":"Example artist",
                "durationSeconds":180.0,"artistCount":1,
                "artistRefs":[{"provider":"spotify","id":artist_id,"name":"Example artist"}]}
        });
        track
    }

    #[tokio::test]
    async fn original_names_are_only_looked_up_when_nothing_else_was_found() {
        // A stalled lookup never holds back an alias that is already known.
        let soon = Some(tokio::time::Instant::now() + Duration::from_secs(5));
        let known = unless_known(async { Ok(()) }, || true, soon, std::future::pending());
        let known = tokio::time::timeout(Duration::from_secs(1), known).await;
        assert_eq!(known, Ok(Ok(())));
        for result in [Ok(()), Err("offline".to_owned())] {
            let started = std::cell::Cell::new(false);
            let last_resort = async { started.set(true) };
            let answer = result.clone();
            let lookup = async { answer };
            assert_eq!(
                unless_known(lookup, || false, soon, last_resort).await,
                result
            );
            assert!(started.get());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn original_names_never_hold_up_a_download_or_pass_the_first_20_seconds() {
        // Preparing a download: a stalled page is not even asked for.
        let started = tokio::time::Instant::now();
        let stalled = std::future::pending;
        let prepared = unless_known(async { Ok(()) }, || false, None, stalled());
        assert_eq!(prepared.await, Ok(()));
        assert!(started.elapsed().is_zero());
        // A slow device has 30 seconds. The lookup starts after 15 of them.
        let deadline = PlaybackDeadline::after(Duration::from_secs(30));
        tokio::time::advance(Duration::from_secs(15)).await;
        let until = original_names_until(deadline, started.elapsed());
        let late = unless_known(async { Ok(()) }, || false, Some(until), stalled());
        assert_eq!(late.await, Ok(()));
        let ended = started.elapsed();
        assert!(ended >= Duration::from_secs(20) && ended < Duration::from_secs(21));
        // Too late to begin, and never past a shorter deadline.
        let until = original_names_until(deadline, started.elapsed());
        let over = unless_known(async { Ok(()) }, || false, Some(until), stalled());
        assert_eq!(over.await, Ok(()));
        assert!(started.elapsed() < Duration::from_secs(21));
        let short = PlaybackDeadline::after(Duration::from_secs(2));
        assert_eq!(original_names_until(short, Duration::ZERO), short.instant());
    }

    #[test]
    fn unsaved_spotify_lookup_flight_is_owned_by_its_resolution_trace() {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&directory.path().join("flights.sqlite")).unwrap(),
        );
        let track = spotify_track_with_artist_identity();
        let first = IdTrace::new();
        let first_clone = first.clone();
        let second = IdTrace::new();
        let key = fingerprint(&track);

        let first_key = lookup_flight_key(&store, &track, &key, &first);
        assert_eq!(
            first_key,
            lookup_flight_key(&store, &track, &key, &first_clone),
            "clones in one resolution can still share work"
        );
        assert_ne!(
            first_key,
            lookup_flight_key(&store, &track, &key, &second),
            "a different resolution must receive its own exact evidence slot"
        );

        store.save_track(&track).unwrap();
        assert_eq!(
            lookup_flight_key(&store, &track, &key, &first),
            lookup_flight_key(&store, &track, &key, &second),
            "saved-track alias discovery keeps its existing cross-request sharing"
        );
    }

    #[tokio::test]
    async fn aborting_one_shared_alias_consumer_keeps_the_other_flight_user_alive() {
        let key = format!("shared-flight-test:{}", uuid::Uuid::new_v4());
        let calls = Arc::new(AtomicUsize::new(0));
        let worker_calls = calls.clone();
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let (first_cancel_tx, first_cancel_rx) = watch::channel(false);
        let (_second_cancel_tx, second_cancel_rx) = watch::channel(false);
        let first_trace = IdTrace::new();
        let first_key = key.clone();
        let first = tokio::spawn(async move {
            shared(
                first_key,
                first_cancel_rx,
                PlaybackDeadline::after(Duration::from_secs(5)),
                &first_trace,
                move |mut stop, _| async move {
                    worker_calls.fetch_add(1, Ordering::SeqCst);
                    let _ = started_tx.send(());
                    tokio::select! {
                        changed = stop.changed() => {
                            let _ = changed;
                            Err("shared worker was stopped".to_owned())
                        }
                        _ = release_rx => Ok(()),
                    }
                },
            )
            .await
        });
        started_rx.await.unwrap();

        let second_calls = calls.clone();
        let second_trace = IdTrace::new();
        let second_key = key.clone();
        let second = tokio::spawn(async move {
            shared(
                second_key,
                second_cancel_rx,
                PlaybackDeadline::after(Duration::from_secs(5)),
                &second_trace,
                move |_, _| async move {
                    second_calls.fetch_add(1, Ordering::SeqCst);
                    Err("joined consumer must not start a second worker".to_owned())
                },
            )
            .await
        });
        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                let joined = {
                    flights()
                        .lock()
                        .unwrap()
                        .get(&key)
                        .is_some_and(|flight| flight.users.load(Ordering::Acquire) == 2)
                };
                if joined {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("second caller joins the existing flight");
        assert_eq!(
            flights()
                .lock()
                .unwrap()
                .get(&key)
                .unwrap()
                .users
                .load(Ordering::Acquire),
            2
        );

        first_cancel_tx.send(true).unwrap();
        assert_eq!(first.await.unwrap(), Err("Cancelled".to_owned()));
        assert!(!*flights().lock().unwrap().get(&key).unwrap().stop.borrow());
        release_tx.send(()).unwrap();
        assert_eq!(second.await.unwrap(), Ok(()));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn saved_complete_negative_is_available_before_cold_lexical_discovery() {
        let directory = tempfile::tempdir().unwrap();
        let store =
            crate::test_support::open_store(&directory.path().join("negative.sqlite")).unwrap();
        let track = spotify_track_with_artist_identity();
        let key = negative_cache_key(&track, &track).unwrap();
        store
            .set_provider_cache(
                NEGATIVE_CACHE_NAMESPACE,
                &key,
                &json!({"outcome":"no_verified_evidence"}),
                3600,
            )
            .unwrap();
        assert!(
            saved_spotify_negative_key(&store, &track).is_none(),
            "an unsaved request must not skip its fresh exact identity route"
        );
        store.save_track(&track).unwrap();
        assert_eq!(
            saved_spotify_negative_key(&store, &track).as_deref(),
            Some(key.as_str())
        );
        let mut changed = track.clone();
        changed.title = "Corrected title".into();
        changed.provenance["remoteCatalog"]["title"] = json!(changed.title);
        let changed_key = saved_spotify_negative_key(&store, &changed).unwrap();
        assert_ne!(
            changed_key, key,
            "a corrected request must not inherit the negative"
        );
        assert!(store
            .get_provider_cache(NEGATIVE_CACHE_NAMESPACE, &changed_key)
            .unwrap()
            .is_none());
    }

    #[test]
    fn spotify_negative_cache_requires_complete_hydrated_identity() {
        let mut incomplete = spotify_track_with_artist_identity();
        incomplete.provenance = json!({});
        assert!(negative_cache_key(&incomplete, &incomplete).is_none());

        let complete = spotify_track_with_artist_identity();
        assert!(negative_cache_key(&complete, &complete).is_some());
    }

    #[test]
    fn album_url_404_fallback_does_not_reuse_pre_v10_negative_cache() {
        assert_eq!(
            NEGATIVE_CACHE_NAMESPACE,
            "artists.alias-discovery.negative.v10"
        );
        assert_ne!(
            NEGATIVE_CACHE_NAMESPACE,
            "artists.alias-discovery.negative.v9"
        );
        assert_ne!(
            NEGATIVE_CACHE_NAMESPACE,
            "artists.alias-discovery.negative.v8"
        );
        assert_ne!(
            NEGATIVE_CACHE_NAMESPACE,
            "artists.alias-discovery.negative.v6"
        );
        assert_ne!(
            NEGATIVE_CACHE_NAMESPACE,
            "artists.alias-discovery.negative.v5"
        );
    }

    #[test]
    fn unsaved_spotify_missing_fresh_exact_evidence_does_not_cache_a_semantic_miss() {
        let unsaved = spotify_track_with_artist_identity();
        assert!(!can_cache_no_verified_evidence(&unsaved, false, false));
        assert!(can_cache_no_verified_evidence(&unsaved, false, true));
        assert!(can_cache_no_verified_evidence(&unsaved, true, false));
        let non_spotify = Track {
            provider: "youtube".into(),
            ..Track::default()
        };
        assert!(can_cache_no_verified_evidence(&non_spotify, false, false));
    }

    #[test]
    fn spotify_negative_cache_is_bound_to_ordered_artist_identity() {
        let original = spotify_track_with_artist_identity();
        let mut changed = original.clone();
        changed.provenance["catalog"]["artists"][0]["id"] = json!("zyxwvutsrqponmlkjihgfe");
        changed.provenance["remoteCatalog"]["artistRefs"][0]["id"] =
            json!("zyxwvutsrqponmlkjihgfe");

        assert_ne!(
            negative_cache_key(&original, &original),
            negative_cache_key(&original, &changed)
        );
    }

    #[tokio::test]
    async fn a_known_artist_does_not_keep_a_song_from_its_original_title() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&directory.path().join("n.sqlite")).unwrap();
        for provider in ["spotify", "deezer", "itunes"] {
            let song = Track {
                id: format!("{provider}:2956451511"),
                provider: provider.into(),
                provider_id: "2956451511".into(),
                title: "Red Dragonfly".into(),
                artist: "Cho Yong Pil".into(),
                duration_seconds: Some(327.0),
                ..Track::default()
            };
            let asks = |song: Track| {
                let store = &store;
                async move {
                    let started = std::cell::Cell::new(false);
                    let soon = Some(tokio::time::Instant::now() + Duration::from_secs(5));
                    let known = || names_complete(store, &song, true);
                    let titles = async { started.set(true) };
                    unless_known(async { Ok(()) }, known, soon, titles)
                        .await
                        .unwrap();
                    started.get()
                }
            };
            assert!(asks(song.clone()).await, "{provider}");
            // Its title is an original one, or the user's own.
            let mut native = song.clone();
            native.title = "고추잠자리".into();
            assert!(!asks(native).await);
            let mut edited = song.clone();
            edited.provenance = json!({"manualFields":{"title":true}});
            assert!(!asks(edited).await);
            // Asked for once, found or not.
            crate::native_names::remember_for_test(&store, &song, &[], &[]);
            assert!(!asks(song).await);
        }
    }

    #[test]
    fn an_earlier_miss_does_not_keep_a_deezer_song_from_its_original_names() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&directory.path().join("n.sqlite")).unwrap();
        let song = Track {
            id: "deezer:2956451511".into(),
            provider: "deezer".into(),
            provider_id: "2956451511".into(),
            title: "Red Dragonfly".into(),
            artist: "CHO YONG PIL".into(),
            duration_seconds: Some(327.0),
            ..Track::default()
        };
        let until = Some(tokio::time::Instant::now());
        assert!(original_names_missing(&store, &song, until));
        // A download cannot use them, so the earlier answer stands.
        assert!(!original_names_missing(&store, &song, None));
        // Once they were asked for, it stands for a playback as well.
        crate::native_names::remember_for_test(&store, &song, &[], &[]);
        assert!(!original_names_missing(&store, &song, until));
    }

    #[test]
    fn non_spotify_negative_cache_keeps_source_identity_key() {
        let original = Track {
            id: "radio_song:123".into(),
            provider: "radio_song".into(),
            title: "Example song".into(),
            artist: "Example artist".into(),
            ..Track::default()
        };
        assert_eq!(
            negative_cache_key(&original, &original),
            Some(fingerprint(&original))
        );
    }

    #[tokio::test]
    async fn shared_callers_cancel_independently_and_execute_once() {
        let key = uuid::Uuid::new_v4().to_string();
        let trace = IdTrace::new();
        let (a, ca) = watch::channel(false);
        let (_b, cb) = watch::channel(false);
        let calls = Arc::new(AtomicUsize::new(0));
        let one = calls.clone();
        let first = shared(
            key.clone(),
            ca,
            PlaybackDeadline::after(Duration::from_secs(2)),
            &trace,
            move |_, _| async move {
                one.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(50)).await;
                Ok(())
            },
        );
        let two = calls.clone();
        let second = shared(
            key,
            cb,
            PlaybackDeadline::after(Duration::from_secs(2)),
            &trace,
            move |_, _| async move {
                two.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        );
        let cancellation = async {
            tokio::time::sleep(Duration::from_millis(10)).await;
            a.send_replace(true);
        };
        let (r1, r2, _) = tokio::join!(first, second, cancellation);
        assert_eq!(r1, Err("Cancelled".into()));
        assert!(r2.is_ok());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
    #[tokio::test]
    async fn expired_caller_starts_no_work() {
        let (_tx, cancel) = watch::channel(false);
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let result = shared(
            uuid::Uuid::new_v4().to_string(),
            cancel,
            PlaybackDeadline::after(Duration::ZERO),
            &IdTrace::new(),
            move |_, _| async move {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        )
        .await;
        assert!(result.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
}

#[cfg(test)]
mod download_identity_tests {
    use super::*;

    fn track(provider: &str, isrc: Option<&str>) -> Track {
        let mut track = Track::default();
        track.provider = provider.into();
        track.isrc = isrc.map(str::to_owned);
        track
    }

    #[test]
    fn download_identity_is_for_catalog_backed_tracks() {
        assert!(download_identity_eligible(&track("spotify", None)));
        assert!(!download_identity_eligible(&track("youtube", None)));
        assert!(!download_identity_eligible(&track("local", None)));
        assert!(download_identity_eligible(&track("local", Some("USX"))));
        let mut catalog = track("catalog", None);
        assert!(!download_identity_eligible(&catalog));
        catalog.provenance = json!({"catalogProvider": "musicbrainz"});
        assert!(download_identity_eligible(&catalog));
    }
}
