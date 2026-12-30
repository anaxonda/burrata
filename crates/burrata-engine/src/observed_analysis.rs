//! Whole-track analysis of audio already consumed by native playback.
//! No network requests, audio uploads, retagging, or library publication.
use crate::{
    pcm_tap::{PcmTap, PcmTapEvent},
    stream_analysis::{
        cache_duration_matches, AnalysisResource, PcmBatch, SessionOnlyStreamAnalysisResults,
        StreamAnalysisCache, StreamAudioVariant, WholeTrackAnalysis, WholeTrackCapture,
        KEY_PCM_RATE,
    },
};
use burrata_core::models::{Candidate, Track};
use burrata_store::storage::Store;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const CACHE_KEY: &str = "streamAnalysisCache.v1";
pub(crate) const DURABLE_CACHE_NAMESPACE: &str = "stream-analysis-v2";
const MAX_ACTIVE_CAPTURES: usize = 2;
const SUPERSEDED_END_GRACE: Duration = Duration::from_secs(10);

fn persist_stream_analysis_record(
    store: &Store,
    record: &WholeTrackAnalysis,
) -> Result<(), String> {
    // Useful while it plays, but not evidence about the recording.
    if record.resource.is_playback_only() {
        return Ok(());
    }
    let key = record
        .resource
        .cache_identity()
        .map_err(|error| error.to_string())?;
    let payload =
        serde_json::to_value(record).map_err(|_| "Could not serialize stream analysis")?;
    store.write_analysis_cache_record(
        DURABLE_CACHE_NAMESPACE,
        &key,
        &payload,
        Some(record.resource.recording_id()),
    )
}

/// A headless owner can read a completed, content-bound result without
/// initializing a native output device or an analysis manager.
pub fn server_cache(
    store: &Store,
    track: &Track,
    provider: &str,
    id: &str,
    duration: f64,
) -> Option<WholeTrackAnalysis> {
    if !matches!(provider, "jellyfin" | "subsonic")
        || !eligible_source(provider, id)
        || !(8.0..=crate::stream_analysis::MAX_TRACK_SECONDS).contains(&duration)
    {
        return None;
    }
    let candidate = Candidate {
        provider: provider.into(),
        id: id.into(),
        ..Default::default()
    };
    let resource = resource_for(track, Some(&candidate))?;
    let own = store
        .read_analysis_cache_record(DURABLE_CACHE_NAMESPACE, &resource.cache_identity().ok()?)
        .ok()
        .flatten()
        .and_then(|v| serde_json::from_value::<WholeTrackAnalysis>(v).ok())
        .filter(|r| {
            r.validate().is_ok()
                && r.resource == resource
                && cache_duration_matches(&resource, duration, r.duration_seconds)
        });
    crate::stream_analysis::with_shared(store, &resource, Some(duration), own)
}

pub struct ObservedAnalysis {
    store: Arc<Store>,
    persistence: Mutex<()>,
    cache: Mutex<StreamAnalysisCache>,
    session_only: Mutex<SessionOnlyStreamAnalysisResults>,
    captures: Mutex<HashMap<u64, ActiveCapture>>,
    webview_captures: Mutex<HashMap<String, WebviewCaptureSession>>,
    event_sink: Mutex<Option<Arc<dyn Fn(serde_json::Value) + Send + Sync>>>,
}

struct ActiveCapture {
    owner: uuid::Uuid,
    resource_identity: String,
    cancel: tokio::sync::watch::Sender<bool>,
}

struct WebviewCaptureSession {
    generation: u64,
    expires_at: Instant,
    capture: WholeTrackCapture,
}

fn prune_expired_webview_captures(
    sessions: &mut HashMap<String, WebviewCaptureSession>,
    now: Instant,
) -> usize {
    let before = sessions.len();
    sessions.retain(|_, session| session.expires_at > now);
    before - sessions.len()
}

pub(crate) fn eligible_source(provider: &str, id: &str) -> bool {
    match provider {
        "jellyfin" | "subsonic" => id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()),
        "youtube" | "soundcloud" | "bandcamp" | "monochrome" => true,
        _ => false,
    }
}

// Keep this projection private to analysis. It must never participate in playback
// fallback, resolution or downloads.
pub fn server_identity(quality: &serde_json::Value) -> Option<Candidate> {
    let provider = quality.get("provider")?.as_str()?;
    let id = quality.get("analysisSourceId")?.as_str()?;
    (matches!(provider, "jellyfin" | "subsonic") && eligible_source(provider, id)).then(|| {
        Candidate {
            provider: provider.into(),
            id: id.into(),
            ..Default::default()
        }
    })
}

pub fn resource_for(track: &Track, candidate: Option<&Candidate>) -> Option<AnalysisResource> {
    // Only a resolver-provided durable audio identity qualifies. A catalog
    // recording ID alone cannot distinguish different acquired performances.
    let candidate = candidate?;
    if track.provider == "radio"
        || track.playback_range.is_some()
        || !eligible_source(&candidate.provider, &candidate.id)
    {
        return None;
    }
    let id = candidate.id.trim();
    if id.is_empty() || id.contains("://") || id.contains('?') || id.len() > 512 {
        return None;
    }
    Some(AnalysisResource::Stream {
        recording_id: track.id.clone(),
        provider: candidate.provider.clone(),
        source_identity_sha256: crate::stream_analysis::stream_source_identity_digest(
            &candidate.provider,
            id,
        )
        .ok()?,
        audio_variant_sha256: None,
        playback_only: burrata_providers::radio_song::is_playback_only(candidate),
    })
}

pub fn resource_for_variant(
    track: &Track,
    candidate: Option<&Candidate>,
    variant: Option<&StreamAudioVariant>,
) -> Option<AnalysisResource> {
    Some(resource_for(track, candidate)?.with_stream_audio_variant(variant))
}

impl ObservedAnalysis {
    /// "Analyze streams ahead of playback" (default on). Read from the playback
    /// settings snapshot; a failed read keeps the default.
    pub(crate) fn ahead_enabled(&self) -> bool {
        self.store
            .playback_settings()
            .map_or(true, |settings| settings.analyze_streams_ahead)
    }

    /// "Beat detection" off skips whole-track beat grids. A failed read keeps
    /// the default (on).
    pub(crate) fn model_context(&self) -> Option<usize> {
        self.store
            .playback_settings()
            .ok()?
            .beat_detection_mode
            .model_context()
    }
    pub(crate) fn beat_grid_enabled(&self) -> bool {
        self.store.playback_settings().map_or(true, |settings| {
            settings.beat_detection_mode != burrata_core::models::BeatDetectionMode::Off
        })
    }

    pub fn new(store: Arc<Store>) -> Arc<Self> {
        let mut cache = StreamAnalysisCache::default();
        let legacy = store
            .get_json_preference(CACHE_KEY)
            .ok()
            .flatten()
            .and_then(|value| serde_json::from_value::<StreamAnalysisCache>(value).ok())
            .filter(|cache| cache.validate().is_ok());
        let had_legacy = legacy.is_some();
        let mut legacy_migrated = true;
        if let Some(legacy) = legacy {
            for record in legacy.records {
                if record.validate().is_err() {
                    legacy_migrated = false;
                    continue;
                }
                if cache.insert(record.clone()).is_err()
                    || persist_stream_analysis_record(&store, &record).is_err()
                {
                    legacy_migrated = false;
                }
            }
        }
        if let Ok(records) = store.list_analysis_cache_records(
            DURABLE_CACHE_NAMESPACE,
            crate::stream_analysis::MAX_CACHE_RECORDS,
        ) {
            for (_, value) in records {
                if let Ok(record) = serde_json::from_value::<WholeTrackAnalysis>(value) {
                    let _ = cache.insert(record);
                }
            }
        }
        // Keep the previous preference as an inert empty migration marker;
        // new records are stored individually in the managed DB cache.
        if had_legacy && legacy_migrated {
            let _ = store.set_json_preference(
                CACHE_KEY,
                &serde_json::json!({"schemaVersion":1,"records":[]}),
            );
        }
        Arc::new(Self {
            store,
            persistence: Mutex::new(()),
            cache: Mutex::new(cache),
            session_only: Mutex::new(SessionOnlyStreamAnalysisResults::default()),
            captures: Mutex::new(HashMap::new()),
            webview_captures: Mutex::new(HashMap::new()),
            event_sink: Mutex::new(None),
        })
    }

    pub fn set_event_sink(&self, sink: Arc<dyn Fn(serde_json::Value) + Send + Sync>) {
        if let Ok(mut current) = self.event_sink.lock() {
            *current = Some(sink);
        }
    }

    fn emit_stream_update(
        &self,
        generation: u64,
        track_id: &str,
        provider: &str,
        source_id: &str,
        resource: &AnalysisResource,
        state: &str,
        analysis: Option<&WholeTrackAnalysis>,
    ) {
        let Some(sink) = self.event_sink.lock().ok().and_then(|sink| sink.clone()) else {
            return;
        };
        let (source_identity_sha256, audio_variant_sha256) = match resource {
            AnalysisResource::Stream {
                source_identity_sha256,
                audio_variant_sha256,
                ..
            } => (
                Some(source_identity_sha256.clone()),
                audio_variant_sha256.clone(),
            ),
            AnalysisResource::RegisteredAsset { .. } => (None, None),
        };
        sink(serde_json::json!({
            "generation": generation,
            "trackId": track_id,
            "provider": provider,
            "sourceId": source_id,
            "state": state,
            "resourceIdentity": resource.cache_identity().ok(),
            "sourceIdentitySha256": source_identity_sha256,
            "audioVariantSha256": audio_variant_sha256,
            "analysis": analysis,
        }));
    }

    /// Start an explicit capture from the current WebView source. The caller
    /// supplies only a resolver candidate ID; raw URLs and request headers are
    /// never accepted or retained.
    pub fn begin_webview_capture(
        &self,
        session_id: &str,
        generation: u64,
        recording_id: &str,
        provider: &str,
        source_id: &str,
        duration_seconds: f64,
        initial_position_seconds: f64,
        audio_variant: Option<&StreamAudioVariant>,
    ) -> Result<(), String> {
        if uuid::Uuid::parse_str(session_id).is_err()
            || recording_id.trim().is_empty()
            || recording_id.len() > 512
            || !eligible_source(provider, source_id)
            || source_id.trim().is_empty()
            || source_id.len() > 512
            || source_id.chars().any(char::is_control)
            || source_id.contains("://")
            || source_id.contains('?')
            || source_id.contains('#')
            || audio_variant.is_some_and(|variant| variant.identity_sha256().is_none())
        {
            return Err("WebView stream identity is not eligible for whole-track analysis".into());
        }
        // What only the AI chose is no evidence about the recording.
        let playback_only = self
            .store
            .ai_match_record(recording_id)
            .is_ok_and(|record| {
                record["match"]["id"]
                    .as_str()
                    .is_some_and(|id| id == source_id || id == format!("{provider}:{source_id}"))
            });
        let resource = AnalysisResource::Stream {
            recording_id: recording_id.to_owned(),
            provider: provider.to_owned(),
            source_identity_sha256: crate::stream_analysis::stream_source_identity_digest(
                provider, source_id,
            )
            .map_err(|error| error.to_string())?,
            audio_variant_sha256: None,
            playback_only,
        }
        .with_stream_audio_variant(audio_variant);
        let capture = WholeTrackCapture::new(
            generation,
            resource,
            duration_seconds,
            initial_position_seconds,
        )
        .map_err(|error| error.to_string())?;
        let mut sessions = self
            .webview_captures
            .lock()
            .map_err(|_| "WebView analysis capture is unavailable")?;
        let now = Instant::now();
        prune_expired_webview_captures(&mut sessions, now);
        if sessions.contains_key(session_id) {
            return Err("WebView analysis capture ID is already active".into());
        }
        if sessions.len() >= MAX_ACTIVE_CAPTURES {
            return Err("Too many WebView analysis captures are active".into());
        }
        sessions.insert(
            session_id.to_owned(),
            WebviewCaptureSession {
                generation,
                expires_at: now
                    + Duration::from_secs((duration_seconds.ceil() as u64).saturating_add(300)),
                capture,
            },
        );
        Ok(())
    }

    /// Accept one bounded mono PCM chunk from the active WebAudio observer.
    /// Any malformed or discontinuous chunk destroys the session so it cannot
    /// later be mistaken for a complete resource.
    pub fn push_webview_capture(
        &self,
        session_id: &str,
        generation: u64,
        end_position_seconds: f64,
        sample_rate: u32,
        samples: Vec<f32>,
    ) -> Result<(), String> {
        if sample_rate != KEY_PCM_RATE
            || samples.is_empty()
            || samples.len() > KEY_PCM_RATE as usize
        {
            self.cancel_webview_capture(session_id);
            return Err("WebView analysis PCM chunk exceeds its format or size bound".into());
        }
        let mut sessions = self
            .webview_captures
            .lock()
            .map_err(|_| "WebView analysis capture is unavailable")?;
        let Some(session) = sessions.get_mut(session_id) else {
            return Err("WebView analysis capture is no longer active".into());
        };
        if session.expires_at <= Instant::now() {
            sessions.remove(session_id);
            return Err("WebView analysis capture expired before completion".into());
        }
        if session.generation != generation {
            sessions.remove(session_id);
            return Err("WebView playback generation changed during analysis".into());
        }
        let result = session.capture.push(PcmBatch {
            generation,
            sample_rate,
            channels: 1,
            end_position_seconds,
            interleaved: &samples,
        });
        if let Err(error) = result {
            sessions.remove(session_id);
            return Err(error.to_string());
        }
        Ok(())
    }

    pub fn finish_webview_capture(
        &self,
        session_id: &str,
        generation: u64,
        natural_end_position_seconds: f64,
    ) -> Result<WholeTrackAnalysis, String> {
        let session = {
            let mut sessions = self
                .webview_captures
                .lock()
                .map_err(|_| "WebView analysis capture is unavailable")?;
            let session = sessions
                .remove(session_id)
                .ok_or("WebView analysis capture is no longer active")?;
            if session.expires_at <= Instant::now() {
                return Err("WebView analysis capture expired before completion".into());
            }
            session
        };
        if session.generation != generation {
            return Err("WebView playback generation changed before analysis completed".into());
        }
        let mut capture = session.capture;
        capture.reuse(&self.store, None);
        capture.set_beat_grid(self.beat_grid_enabled());
        let record = capture
            .finish(
                natural_end_position_seconds,
                chrono::Utc::now().to_rfc3339(),
            )
            .map_err(|error| error.to_string())?;
        self.cache_record(record.clone())?;
        Ok(record)
    }

    pub fn cancel_webview_capture(&self, session_id: &str) {
        if let Ok(mut sessions) = self.webview_captures.lock() {
            sessions.remove(session_id);
        }
    }

    pub fn cached(
        &self,
        track: &Track,
        candidate: Option<&Candidate>,
    ) -> Option<WholeTrackAnalysis> {
        let resource = resource_for(track, candidate)?;
        let own = self.cache.lock().ok()?.get(&resource).cloned();
        crate::stream_analysis::with_shared(&self.store, &resource, track.duration_seconds, own)
    }

    /// Return a completed result only for the exact native playback generation.
    /// Variant-unknown records are session-only and never enter durable cache.
    pub fn session_cached(
        &self,
        generation: u64,
        track: &Track,
        candidate: Option<&Candidate>,
    ) -> Option<WholeTrackAnalysis> {
        let resource = resource_for(track, candidate)?;
        self.session_only.lock().ok()?.get(generation, &resource)
    }

    /// Return a cached combined BPM/key/waveform result for the exact current
    /// stable provider identity. The source identifier is hashed immediately
    /// and is never stored as a URL or included in the response.
    pub fn cached_stream_media(
        &self,
        track: &Track,
        provider: &str,
        source_id: &str,
        duration_seconds: f64,
        audio_variant: Option<&StreamAudioVariant>,
    ) -> Option<WholeTrackAnalysis> {
        if track.id.trim().is_empty()
            || track.playback_range.is_some()
            || track.local_path.is_some()
            || track.asset_id.is_some()
            || source_id.trim().is_empty()
            || source_id.len() > 512
            || source_id.contains("://")
            || source_id.contains('?')
            || source_id.contains('#')
            || !duration_seconds.is_finite()
            || !(8.0..=crate::stream_analysis::MAX_TRACK_SECONDS).contains(&duration_seconds)
            || !eligible_source(provider, source_id)
        {
            return None;
        }
        let resource = AnalysisResource::Stream {
            recording_id: track.id.clone(),
            provider: provider.to_owned(),
            source_identity_sha256: crate::stream_analysis::stream_source_identity_digest(
                provider, source_id,
            )
            .ok()?,
            audio_variant_sha256: None,
            playback_only: false,
        }
        .with_stream_audio_variant(audio_variant);
        let identity = resource.cache_identity().ok()?;
        let cached = self
            .cache
            .lock()
            .ok()?
            .get_for_duration(&resource, duration_seconds)
            .cloned();
        let record = match cached {
            Some(record) => record,
            None => {
                let value = self
                    .store
                    .read_analysis_cache_record(DURABLE_CACHE_NAMESPACE, &identity)
                    .ok()??;
                let record = serde_json::from_value::<WholeTrackAnalysis>(value).ok()?;
                if record.resource.cache_identity().ok().as_deref() != Some(identity.as_str())
                    || !cache_duration_matches(&resource, duration_seconds, record.duration_seconds)
                {
                    return None;
                }
                if let Ok(mut cache) = self.cache.lock() {
                    let _ = cache.insert(record.clone());
                }
                record
            }
        };
        if !cache_duration_matches(&resource, duration_seconds, record.duration_seconds) {
            return None;
        }
        let waveform = record.waveform.as_ref()?;
        waveform.validate(record.duration_seconds).ok()?;
        crate::stream_analysis::with_shared(
            &self.store,
            &resource,
            Some(duration_seconds),
            Some(record),
        )
    }

    /// Persist an explicitly reviewed whole-track stream measurement in the
    /// same versioned cache used by complete native playback captures.
    pub fn cache_record(&self, record: WholeTrackAnalysis) -> Result<(), String> {
        self.cache_with(record, None, persist_stream_analysis_record)
    }

    fn cache_with(
        &self,
        record: WholeTrackAnalysis,
        owner: Option<(u64, uuid::Uuid)>,
        persist: impl FnOnce(&Store, &WholeTrackAnalysis) -> Result<(), String>,
    ) -> Result<(), String> {
        record.validate().map_err(|error| error.to_string())?;
        // Order merged snapshots and their writes without serializing readers.
        let _order = self
            .persistence
            .lock()
            .map_err(|_| "Analysis writer unavailable")?;
        let _writer_lease = self.store.try_library_write()?;
        // Check ownership after waiting for earlier writes. Publish in
        // memory while fenced, then let playback revoke the generation.
        let captures = if let Some((generation, owner)) = owner {
            let captures = self
                .captures
                .lock()
                .map_err(|_| "Capture registry unavailable")?;
            if !captures.get(&generation).is_some_and(|capture| {
                capture.owner == owner
                    && record.resource.cache_identity().ok().as_deref()
                        == Some(capture.resource_identity.as_str())
            }) {
                return Err("Capture was superseded".into());
            }
            Some(captures)
        } else {
            None
        };
        let mut cache = self
            .cache
            .lock()
            .map_err(|_| "Stream analysis cache is unavailable")?;
        let resource = record.resource.clone();
        let duration = record.duration_seconds;
        if self.store.beat_reset_pending(&resource) {
            if resource.is_playback_only() || !self.store.finish_beat_reset(&record)? {
                return Err("No steady beat found".into());
            }
            cache.forget_audio(&resource);
            return cache.insert(record).map_err(|error| error.to_string());
        }
        cache.insert(record).map_err(|error| error.to_string())?;
        let saved = cache
            .get_for_duration(&resource, duration)
            .cloned()
            .ok_or("Analysis cache record is unavailable")?;
        drop(cache);
        drop(captures);
        persist(&self.store, &saved)
    }

    // Once the file decoder has verified the whole resource, release the
    // fallback PCM lanes and avoid a second analysis at playback EOF.
    pub(crate) fn complete_ahead(
        &self,
        generation: u64,
        source_id: &str,
        record: &WholeTrackAnalysis,
    ) {
        let Ok(identity) = record.resource.cache_identity() else {
            return;
        };
        if self.cache_record(record.clone()).is_err() {
            return;
        }
        if let Ok(mut captures) = self.captures.lock() {
            if let Some(active) = captures.get(&generation) {
                if active.resource_identity == identity {
                    active.cancel.send_replace(true);
                    captures.remove(&generation);
                }
            }
        }
        if let AnalysisResource::Stream {
            provider,
            recording_id,
            ..
        } = &record.resource
        {
            self.emit_stream_update(
                generation,
                recording_id,
                provider,
                source_id,
                &record.resource,
                "completed",
                Some(record),
            );
        }
    }

    /// Drop the fallback PCM of `resource`, or with `after` that of songs
    /// prepared to play after this generation. Look-ahead needs the memory.
    pub(crate) fn release_fallback(&self, resource: &AnalysisResource, after: Option<u64>) {
        let Ok(identity) = resource.cache_identity() else {
            return;
        };
        if let Ok(mut captures) = self.captures.lock() {
            captures.retain(|generation, capture| {
                let release = match after {
                    Some(current) => *generation > current,
                    None => capture.resource_identity == identity,
                };
                if release {
                    capture.cancel.send_replace(true);
                }
                !release
            });
        }
    }

    pub(crate) fn store(&self) -> &Store {
        &self.store
    }

    /// Beats another device of the owner found in this source at this length.
    pub(crate) fn synced_grid(
        &self,
        resource: &AnalysisResource,
        duration: f64,
    ) -> Option<burrata_core::analysis_model::BeatGridMeasurement> {
        if self.store.beat_reset_pending(resource) {
            return None;
        }
        self.store.synced_beats(resource, |found| {
            cache_duration_matches(resource, duration, found)
        })
    }

    pub(crate) fn registered_analysis(&self, hash: &str) -> Option<WholeTrackAnalysis> {
        let asset = self.store.find_asset_by_hash(hash).ok()??;
        if asset.track.playback_range.is_some() {
            return None;
        }
        crate::stream_analysis::read_asset_cache(&self.store, &asset.id, hash).ok()?
    }

    pub fn cached_resource(&self, resource: &AnalysisResource) -> Option<WholeTrackAnalysis> {
        let own = self.cache.lock().ok()?.get(resource).cloned();
        crate::stream_analysis::with_shared(&self.store, resource, None, own)
    }

    pub fn begin(
        self: &Arc<Self>,
        tap: Arc<PcmTap>,
        generation: u64,
        track: &Track,
        candidate: Option<&Candidate>,
        duration: f64,
        initial_position: f64,
    ) {
        self.begin_resolved(
            tap,
            generation,
            track,
            candidate,
            duration,
            initial_position,
            &serde_json::Value::Null,
        );
    }

    /// Tell a generation that just began which encoding plays. Its beats can only
    /// be exchanged with other devices, versions and guests when that is known.
    pub fn name_audio(
        &self,
        tap: &PcmTap,
        generation: u64,
        track: &Track,
        candidate: Option<&Candidate>,
        quality: &serde_json::Value,
    ) {
        let variant = StreamAudioVariant::from_resolver_quality(quality);
        if let Some(audio) = resource_for_variant(track, candidate, variant.as_ref())
            .filter(AnalysisResource::names_exact_audio)
        {
            tap.ahead.name_audio(generation, audio);
        }
    }

    /// Explicitly discard a generation that cannot reach verified natural end
    /// (for example, a failed or abandoned load). Supersession alone does not
    /// call this because gapless output may have ended the prior track first.
    pub fn cancel_generation(&self, generation: u64) {
        if let Ok(mut captures) = self.captures.lock() {
            if let Some(cancel) = captures.remove(&generation) {
                cancel.cancel.send_replace(true);
            }
            // Keep the owner registry locked while removing its result. A
            // concurrent finisher must either commit before this point (and
            // then be removed) or observe that its owner has been revoked.
            if let Ok(mut results) = self.session_only.lock() {
                results.remove_generation(generation);
            }
        }
    }

    fn register_capture(
        &self,
        generation: u64,
        resource_identity: String,
        cancel: tokio::sync::watch::Sender<bool>,
    ) -> Option<uuid::Uuid> {
        let mut captures = self.captures.lock().ok()?;
        if captures.contains_key(&generation) || captures.len() >= MAX_ACTIVE_CAPTURES {
            return None;
        }
        let owner = uuid::Uuid::new_v4();
        captures.insert(
            generation,
            ActiveCapture {
                owner,
                resource_identity,
                cancel,
            },
        );
        Some(owner)
    }

    fn release_capture(&self, generation: u64, owner: uuid::Uuid) {
        if let Ok(mut captures) = self.captures.lock() {
            if captures
                .get(&generation)
                .is_some_and(|capture| capture.owner == owner)
            {
                captures.remove(&generation);
            }
        }
    }

    fn commit_owned(&self, generation: u64, owner: uuid::Uuid, record: WholeTrackAnalysis) -> bool {
        self.cache_with(
            record,
            Some((generation, owner)),
            persist_stream_analysis_record,
        )
        .is_ok()
    }

    pub(crate) fn begin_resolved(
        self: &Arc<Self>,
        tap: Arc<PcmTap>,
        generation: u64,
        track: &Track,
        candidate: Option<&Candidate>,
        duration: f64,
        initial_position: f64,
        quality: &serde_json::Value,
    ) {
        let variant = StreamAudioVariant::from_resolver_quality(quality);
        let Some(resource) = resource_for_variant(track, candidate, variant.as_ref()) else {
            return;
        };
        let Ok(resource_identity) = resource.cache_identity() else {
            return;
        };
        // A generation may be reused by a resolver refresh. Revoke any prior
        // capture/result for it before binding a new source owner.
        self.cancel_generation(generation);
        let cached = self.cache.lock().ok().and_then(|cache| {
            cache
                .get_for_duration(&resource, duration)
                .filter(|r| {
                    r.waveform.as_ref().is_none_or(|w| {
                        w.analyzer_version
                            == crate::stream_analysis::STREAM_WAVEFORM_ANALYZER_VERSION
                    })
                })
                .cloned()
        });
        let cached = cached.and_then(|record| {
            crate::stream_analysis::with_shared(
                &self.store,
                &resource,
                Some(duration),
                Some(record),
            )
        });
        let cached = cached.filter(|_| !self.store.beat_reset_pending(&resource));
        tap.ahead.register(
            generation,
            candidate.map(|c| c.id.as_str()).unwrap_or_default(),
            resource.clone(),
            duration,
            Arc::downgrade(self),
            cached.as_ref(),
        );
        if let Some(record) = cached {
            if let Some(candidate) = candidate {
                self.emit_stream_update(
                    generation,
                    &track.id,
                    &candidate.provider,
                    &candidate.id,
                    &resource,
                    "completed",
                    Some(&record),
                );
            }
            return;
        }
        let event_resource = resource.clone();
        let server = matches!(&resource,AnalysisResource::Stream{provider,..} if matches!(provider.as_str(),"jellyfin"|"subsonic"));
        let capture = if server && duration.fract() == 0. {
            WholeTrackCapture::new_with_rounded_duration(
                generation,
                resource.clone(),
                duration,
                initial_position,
                true,
            )
        } else if server {
            WholeTrackCapture::new_with_waveform(
                generation,
                resource.clone(),
                duration,
                initial_position,
            )
        } else {
            WholeTrackCapture::new(generation, resource.clone(), duration, initial_position)
        };
        let Ok(mut capture) = capture else {
            return;
        };
        if capture.budget_observer().is_none() {
            return;
        }
        let capture_deadline = tokio::time::Instant::now()
            + Duration::from_secs((duration.ceil() as u64).saturating_add(300));
        let Ok(mut subscription) = tap.subscribe_until_verified_end(generation, 512) else {
            return;
        };
        let (cancel, mut cancel_rx) = tokio::sync::watch::channel(false);
        let Some(owner) = self.register_capture(generation, resource_identity, cancel) else {
            return;
        };
        if let Some(candidate) = candidate {
            self.emit_stream_update(
                generation,
                &track.id,
                &candidate.provider,
                &candidate.id,
                &resource,
                "started",
                None,
            );
        }
        let manager = self.clone();
        let event_track_id = track.id.clone();
        let event_provider = candidate
            .map(|candidate| candidate.provider.clone())
            .unwrap_or_default();
        let event_source_id = candidate
            .map(|candidate| candidate.id.clone())
            .unwrap_or_default();
        burrata_core::rt::spawn(async move {
            let mut superseded_deadline: Option<tokio::time::Instant> = None;
            loop {
                let event = tokio::select! {
                    biased;
                    _ = cancel_rx.wait_for(|cancelled| *cancelled) => break,
                    _ = async {
                        tokio::time::sleep_until(
                            superseded_deadline
                                .map_or(capture_deadline, |deadline| deadline.min(capture_deadline)),
                        )
                        .await
                    } => break,
                    event = subscription.recv() => match event {
                        Some(event) => event,
                        None => break,
                    },
                };
                match event {
                    PcmTapEvent::Samples {
                        generation,
                        sample_rate,
                        channels,
                        end_position_seconds: Some(end),
                        samples,
                        ..
                    } => {
                        if capture
                            .push(PcmBatch {
                                generation,
                                sample_rate,
                                channels,
                                end_position_seconds: end,
                                interleaved: &samples,
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                    PcmTapEvent::Superseded { generation: ended } if ended == generation => {
                        superseded_deadline.get_or_insert_with(|| {
                            tokio::time::Instant::now() + SUPERSEDED_END_GRACE
                        });
                    }
                    PcmTapEvent::VerifiedEnd {
                        generation: ended,
                        duration_seconds,
                    } if ended == generation => {
                        // Key estimation is CPU work; do not run it on the audio
                        // worker or async runtime. Cache commits remain serialized.
                        let commit_manager = manager.clone();
                        let track_id = event_track_id.clone();
                        let provider = event_provider.clone();
                        let source_id = event_source_id.clone();
                        let resource = event_resource.clone();
                        let _ = burrata_core::rt::spawn_blocking(move || {
                            capture.reuse(commit_manager.store(), None);
                            capture.set_beat_grid(commit_manager.beat_grid_enabled());
                            let Ok(record) = capture.finish_while(
                                duration_seconds,
                                chrono::Utc::now().to_rfc3339(),
                                || !*cancel_rx.borrow(),
                            ) else {
                                return;
                            };
                            let completed_record = record.clone();
                            if commit_manager.commit_owned(generation, owner, record) {
                                commit_manager.emit_stream_update(
                                    generation,
                                    &track_id,
                                    &provider,
                                    &source_id,
                                    &resource,
                                    "completed",
                                    Some(&completed_record),
                                );
                            }
                        })
                        .await;
                        break;
                    }
                    _ => break, // Gaps, unpositioned audio, or generation mismatch.
                }
            }
            manager.release_capture(generation, owner);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn stream_update_event_is_generation_scoped_and_contains_no_url() {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::open_test_store(&directory.path().join("stream-event.sqlite")).unwrap(),
        );
        let observed = ObservedAnalysis::new(store);
        let events = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
        let event_sink = events.clone();
        observed.set_event_sink(Arc::new(move |payload| {
            event_sink.lock().unwrap().push(payload);
        }));
        let resource = AnalysisResource::Stream {
            recording_id: "fixture:recording-1".into(),
            provider: "youtube".into(),
            source_identity_sha256: crate::stream_analysis::stream_source_identity_digest(
                "youtube",
                "youtube:fixture-video-1",
            )
            .unwrap(),
            audio_variant_sha256: None,
            playback_only: false,
        };

        observed.emit_stream_update(
            42,
            "fixture:recording-1",
            "youtube",
            "youtube:fixture-video-1",
            &resource,
            "started",
            None,
        );

        let events = events.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["generation"], 42);
        assert_eq!(events[0]["trackId"], "fixture:recording-1");
        assert_eq!(events[0]["provider"], "youtube");
        assert_eq!(events[0]["sourceId"], "youtube:fixture-video-1");
        assert_eq!(events[0]["state"], "started");
        assert!(events[0]["resourceIdentity"].as_str().is_some());
        assert!(events[0]["sourceIdentitySha256"].as_str().is_some());
        assert!(events[0]["analysis"].is_null());
        assert!(!events[0].to_string().contains("https://"));
    }

    #[test]
    fn rr6_pre_percussion_cache_is_obsolete() {
        use burrata_core::analysis_model::{ANALYZER_VERSION, ASSET_ANALYSIS_VERSION};
        let mut record = session_only_fixture_record();
        assert_eq!(record.analyzer_version, ANALYZER_VERSION);
        record.validate().unwrap();
        for old in ["", "-percussion-v1", "-percussion-v1-all-frames"] {
            record.analyzer_version =
                format!("burrata-whole-track-analysis-v1-bpm-v4-keyfinder-2.2.8{old}");
            assert!(record.validate().is_err());
        }
        assert_ne!(
            ASSET_ANALYSIS_VERSION,
            "burrata-selected-asset-whole-track-v1-bpm-v4-keyfinder-2.2.8"
        );
        assert_eq!(DURABLE_CACHE_NAMESPACE, "stream-analysis-v2");
        assert_ne!(
            burrata_providers::media::ANALYSIS_VERSION,
            "burrata-media-analysis-v2-chroma-key-tempo-grid"
        );
    }

    fn session_only_fixture_record() -> WholeTrackAnalysis {
        use crate::stream_analysis::{
            BpmMeasurement, KeyMeasurement, ANALYZER_VERSION, SCHEMA_VERSION,
        };

        WholeTrackAnalysis {
            schema_version: SCHEMA_VERSION,
            analyzer_version: ANALYZER_VERSION.into(),
            resource: AnalysisResource::Stream {
                recording_id: "fixture:recording-1".into(),
                provider: "youtube".into(),
                source_identity_sha256: crate::stream_analysis::stream_source_identity_digest(
                    "youtube",
                    "youtube:fixture-video-1",
                )
                .unwrap(),
                audio_variant_sha256: None,
                playback_only: false,
            },
            duration_seconds: 32.0,
            scope: "wholeTrack".into(),
            coverage: 1.0,
            measured_at: "2026-10-27T00:00:00Z".into(),
            bpm: Some(BpmMeasurement {
                provenance: None,
                bpm: 120.0,
                confidence: 0.8,
                related_tempo_alternative_bpm: Some(60.0),
            }),
            key: Some(KeyMeasurement {
                provenance: None,
                key: "Am".into(),
                confidence: 0.8,
                whole_track_key: "Am".into(),
                window_keys: vec![
                    Some("Am".into()),
                    Some("Am".into()),
                    Some("Am".into()),
                    Some("Am".into()),
                    None,
                ],
                agreement_count: 4,
            }),
            waveform: None,
            beat_grid: None,
        }
    }

    #[test]
    fn a_reset_replaces_the_in_memory_model_only_after_a_new_grid_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        let observed = ObservedAnalysis::new(Arc::new(
            crate::open_test_store(&dir.path().join("beats.db")).unwrap(),
        ));
        let mut record = session_only_fixture_record();
        if let AnalysisResource::Stream {
            audio_variant_sha256,
            ..
        } = &mut record.resource
        {
            *audio_variant_sha256 = Some("a".repeat(64));
        }
        let mut grid = crate::stream_analysis::fixture_model_grid();
        grid.version = 4;
        grid.beat_count = 61;
        grid.beat_deltas_ms = vec![500; 60];
        record.beat_grid = Some(grid.clone());
        observed.cache_record(record.clone()).unwrap();
        observed
            .store
            .request_beat_reset(&record.resource, "tap", false)
            .unwrap();
        record.beat_grid = None;
        assert!(observed.cache_record(record.clone()).is_err());
        assert_eq!(
            observed
                .cached_resource(&record.resource)
                .unwrap()
                .beat_grid,
            Some(grid.clone())
        );
        grid.version = 2;
        record.beat_grid = Some(grid.clone());
        observed.cache_record(record.clone()).unwrap();
        assert_eq!(
            observed
                .cached_resource(&record.resource)
                .unwrap()
                .beat_grid,
            Some(grid)
        );
    }

    #[test]
    fn unresolved_encoding_cannot_reuse_tempo_or_key_from_the_same_source() {
        let dir = tempfile::tempdir().unwrap();
        let observed = ObservedAnalysis::new(Arc::new(
            crate::open_test_store(&dir.path().join("library.sqlite")).unwrap(),
        ));
        let first = session_only_fixture_record();
        let unresolved = first.resource.clone();
        observed.cache_record(first).unwrap();
        assert!(observed.cached_resource(&unresolved).is_none());
    }

    #[tokio::test]
    async fn native_replay_of_another_unresolved_encoding_keeps_only_the_waveform() {
        use crate::stream_analysis::{
            StreamWaveform, StreamWaveformBin, STREAM_WAVEFORM_ANALYZER_VERSION,
            STREAM_WAVEFORM_BINS,
        };
        let dir = tempfile::tempdir().unwrap();
        let observed = ObservedAnalysis::new(Arc::new(
            crate::open_test_store(&dir.path().join("library.sqlite")).unwrap(),
        ));
        let track = Track {
            id: "fixture:recording-1".into(),
            ..Default::default()
        };
        let candidate = session_fixture_candidate();
        let mut first = session_only_fixture_record();
        first.beat_grid = Some(crate::stream_analysis::fixture_model_grid());
        first.waveform = Some(StreamWaveform {
            analyzer_version: STREAM_WAVEFORM_ANALYZER_VERSION.into(),
            bin_count: STREAM_WAVEFORM_BINS,
            duration_seconds: first.duration_seconds,
            bins: vec![
                StreamWaveformBin {
                    min: -0.5,
                    max: 0.5,
                    rms: Some(0.3)
                };
                STREAM_WAVEFORM_BINS
            ],
            scope: "wholeTrack".into(),
            complete: true,
            measured_at: first.measured_at.clone(),
        });
        observed.cache_record(first).unwrap();
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        observed.set_event_sink(Arc::new(move |event| sink.lock().unwrap().push(event)));
        let tap = PcmTap::new();
        for (generation, codec) in [(1, "opus"), (2, "aac")] {
            observed.begin_resolved(
                tap.clone(),
                generation,
                &track,
                Some(&candidate),
                32.,
                0.,
                &serde_json::json!({"codec":codec}),
            );
            let preview =
                serde_json::to_value(tap.ahead.preview(generation, 32.).unwrap()).unwrap();
            assert!(preview["beatGrid"].is_null());
            let events = events.lock().unwrap();
            let event = events.last().unwrap();
            assert_eq!(event["generation"], generation);
            assert_eq!(event["state"], "completed");
            assert!(event["analysis"]["waveform"].is_object());
            for field in ["bpm", "key", "beatGrid"] {
                assert!(event["analysis"][field].is_null());
            }
        }
    }

    #[test]
    fn playback_cache_available_during_persistence() {
        let dir = tempfile::tempdir().unwrap();
        let observed = ObservedAnalysis::new(Arc::new(
            crate::open_test_store(&dir.path().join("library.sqlite")).unwrap(),
        ));
        let record = session_only_fixture_record();
        let owner = observed
            .register_capture(
                7,
                record.resource.cache_identity().unwrap(),
                tokio::sync::watch::channel(false).0,
            )
            .unwrap();
        observed
            .cache_with(record, Some((7, owner)), |_, _| {
                assert!(observed.captures.try_lock().is_ok());
                assert!(observed.cache.try_lock().is_ok());
                assert!(observed.persistence.try_lock().is_err());
                Ok(())
            })
            .unwrap();
    }

    fn session_fixture_candidate() -> Candidate {
        serde_json::from_value(serde_json::json!({
            "id":"youtube:fixture-video-1",
            "provider":"youtube",
            "url":"",
            "title":"Fixture Recording",
            "uploader":null,
            "durationSeconds":32.0,
            "artworkUrl":null,
            "formats":[],
            "permission":"",
            "confidence":"",
            "score":0,
            "reasons":[],
            "official":false
        }))
        .unwrap()
    }

    #[test]
    fn catalog_identity_or_signed_url_cannot_authorize_stream_cache() {
        let track = Track {
            id: "recording".into(),
            ..Default::default()
        };
        assert!(resource_for(&track, None).is_none());
        let mut candidate: Candidate = serde_json::from_value(serde_json::json!({"id":"https://example.com/audio?token=secret","provider":"youtube","url":"","title":"","uploader":null,"durationSeconds":null,"artworkUrl":null,"formats":[],"permission":"","confidence":"","score":0,"reasons":[],"official":false})).unwrap();
        assert!(resource_for(&track, Some(&candidate)).is_none());
        candidate.id = "verified-video-id".into();
        assert!(resource_for(&track, Some(&candidate)).is_some());
    }

    #[test]
    fn native_result_is_generation_fenced_and_persisted_by_exact_source_identity() {
        let directory = tempfile::tempdir().unwrap();
        let store =
            Arc::new(crate::open_test_store(&directory.path().join("library.sqlite")).unwrap());
        let observed = ObservedAnalysis::new(store.clone());
        let track = Track {
            id: "fixture:recording-1".into(),
            provider: "musicbrainz".into(),
            provider_id: "recording-1".into(),
            ..Track::default()
        };
        let candidate = session_fixture_candidate();
        let record = session_only_fixture_record();
        let mut replacement_candidate = candidate.clone();
        // A content-bound source can be reused after restart.
        replacement_candidate.provider = "jellyfin".into();
        replacement_candidate.id = "2".repeat(64);
        let mut replacement_record = record.clone();
        replacement_record.resource = resource_for(&track, Some(&replacement_candidate)).unwrap();

        let (old_cancel, _old_cancel_rx) = tokio::sync::watch::channel(false);
        let old_owner = observed
            .register_capture(73, record.resource.cache_identity().unwrap(), old_cancel)
            .unwrap();
        observed.cancel_generation(73);

        // A replacement may reuse a generation while finishing work from the
        // previous owner. That old work must never publish into the new owner.
        let (new_cancel, _new_cancel_rx) = tokio::sync::watch::channel(false);
        let new_owner = observed
            .register_capture(
                73,
                replacement_record.resource.cache_identity().unwrap(),
                new_cancel,
            )
            .unwrap();
        assert!(!observed.commit_owned(73, old_owner, record.clone()));
        assert!(!observed.commit_owned(73, new_owner, record.clone()));
        assert!(observed.commit_owned(73, new_owner, replacement_record.clone()));
        observed.release_capture(73, new_owner);
        assert_eq!(
            observed.cached(&track, Some(&replacement_candidate)),
            Some(replacement_record.clone())
        );
        let restored = ObservedAnalysis::new(store.clone());
        assert_eq!(
            restored.cached(&track, Some(&replacement_candidate)),
            Some(replacement_record)
        );
        assert!(observed
            .session_cached(73, &track, Some(&replacement_candidate))
            .is_none());
        assert!(observed
            .session_cached(74, &track, Some(&candidate))
            .is_none());

        let mut different_candidate = candidate.clone();
        different_candidate.id = "youtube:other-video".into();
        assert!(observed
            .session_cached(73, &track, Some(&different_candidate))
            .is_none());
        assert!(observed.cached(&track, Some(&candidate)).is_none());

        let excerpt = Track {
            playback_range: Some(burrata_core::models::PlaybackRange {
                parent_track_id: track.id.clone(),
                chapter_id: "chapter-1".into(),
                source_url: "https://example.invalid/ignored".into(),
                start_time: 4.0,
                end_time: 12.0,
                parent_title: "Fixture Recording".into(),
                parent_duration_seconds: Some(32.0),
            }),
            ..track.clone()
        };
        assert!(observed
            .session_cached(73, &excerpt, Some(&candidate))
            .is_none());

        let mut radio_candidate = candidate.clone();
        radio_candidate.provider = "radio".into();
        assert!(observed
            .session_cached(73, &track, Some(&radio_candidate))
            .is_none());

        assert!(store.get_json_preference(CACHE_KEY).unwrap().is_none());
        observed.cancel_generation(73);
        assert!(observed.cached(&track, Some(&candidate)).is_none());
        assert!(observed
            .cached(&track, Some(&replacement_candidate))
            .is_some());
        assert!(store.get_json_preference(CACHE_KEY).unwrap().is_none());
    }

    #[test]
    fn explicit_webview_capture_rejects_urls_and_drops_discontinuous_pcm() {
        let directory = tempfile::tempdir().unwrap();
        let store =
            Arc::new(crate::open_test_store(&directory.path().join("library.sqlite")).unwrap());
        let observed = ObservedAnalysis::new(store);
        let session = uuid::Uuid::new_v4().to_string();
        assert!(observed
            .begin_webview_capture(
                &session,
                7,
                "recording",
                "youtube",
                "https://example.test/audio?token=secret",
                8.0,
                0.0,
                None,
            )
            .is_err());

        observed
            .begin_webview_capture(
                &session,
                7,
                "recording",
                "youtube",
                "durable-video-id",
                8.0,
                0.0,
                None,
            )
            .unwrap();
        let first = vec![0.0; KEY_PCM_RATE as usize / 4];
        observed
            .push_webview_capture(&session, 7, 0.25, KEY_PCM_RATE, first)
            .unwrap();
        let skipped = vec![0.0; KEY_PCM_RATE as usize / 4];
        assert!(observed
            .push_webview_capture(&session, 7, 0.75, KEY_PCM_RATE, skipped)
            .is_err());
        assert!(observed.finish_webview_capture(&session, 7, 8.0).is_err());
    }

    #[test]
    fn expired_webview_sessions_are_pruned_before_capacity_check() {
        let directory = tempfile::tempdir().unwrap();
        let store =
            Arc::new(crate::open_test_store(&directory.path().join("library.sqlite")).unwrap());
        let observed = ObservedAnalysis::new(store);
        let expired_id = uuid::Uuid::new_v4().to_string();
        observed
            .begin_webview_capture(
                &expired_id,
                1,
                "recording-old",
                "youtube",
                "durable-old-id",
                8.0,
                0.0,
                None,
            )
            .unwrap();
        {
            let mut sessions = observed.webview_captures.lock().unwrap();
            sessions.get_mut(&expired_id).unwrap().expires_at =
                Instant::now().checked_sub(Duration::from_secs(1)).unwrap();
        }

        let replacement_id = uuid::Uuid::new_v4().to_string();
        observed
            .begin_webview_capture(
                &replacement_id,
                2,
                "recording-new",
                "youtube",
                "durable-new-id",
                8.0,
                0.0,
                None,
            )
            .unwrap();
        let sessions = observed.webview_captures.lock().unwrap();
        assert!(!sessions.contains_key(&expired_id));
        assert!(sessions.contains_key(&replacement_id));
    }

    #[test]
    fn full_stream_media_cache_is_available_only_for_exact_provider_resource() {
        use crate::stream_analysis::{
            AnalysisResource, BpmMeasurement, KeyMeasurement, StreamAudioVariant,
            StreamDurationPrecision, StreamWaveform, StreamWaveformBin, WholeTrackAnalysis,
            ANALYZER_VERSION, SCHEMA_VERSION, STREAM_WAVEFORM_ANALYZER_VERSION,
            STREAM_WAVEFORM_BINS,
        };

        let directory = tempfile::tempdir().unwrap();
        let store =
            Arc::new(crate::open_test_store(&directory.path().join("library.sqlite")).unwrap());
        let observed = ObservedAnalysis::new(store.clone());
        let track = Track {
            id: "fixture:recording-1".into(),
            provider: "musicbrainz".into(),
            provider_id: "recording-1".into(),
            title: "Fixture Recording".into(),
            artist: "Fixture Artist".into(),
            ..Track::default()
        };
        let variant = StreamAudioVariant {
            format_id: Some("140".into()),
            codec: Some("aac".into()),
            mime_type: Some("audio/mp4".into()),
            expected_content_length: Some(4_096),
            contains_video: Some(false),
            ..StreamAudioVariant::default()
        };
        let resource = AnalysisResource::Stream {
            recording_id: "fixture:recording-1".into(),
            provider: "youtube".into(),
            source_identity_sha256: crate::stream_analysis::stream_source_identity_digest(
                "youtube",
                "youtube:video-1",
            )
            .unwrap(),
            audio_variant_sha256: variant.identity_sha256(),
            playback_only: false,
        };
        observed
            .cache_record(WholeTrackAnalysis {
                schema_version: SCHEMA_VERSION,
                analyzer_version: ANALYZER_VERSION.into(),
                resource,
                duration_seconds: 32.3647,
                scope: "wholeTrack".into(),
                coverage: 1.0,
                measured_at: "2026-10-25T12:00:00Z".into(),
                bpm: Some(BpmMeasurement {
                    provenance: None,
                    bpm: 120.0,
                    confidence: 0.9,
                    related_tempo_alternative_bpm: Some(60.0),
                }),
                key: Some(KeyMeasurement {
                    provenance: None,
                    key: "Am".into(),
                    confidence: 0.8,
                    whole_track_key: "Am".into(),
                    window_keys: vec![
                        Some("Am".into()),
                        Some("Am".into()),
                        Some("Am".into()),
                        Some("Am".into()),
                        None,
                    ],
                    agreement_count: 4,
                }),
                waveform: Some(StreamWaveform {
                    analyzer_version: STREAM_WAVEFORM_ANALYZER_VERSION.into(),
                    bin_count: STREAM_WAVEFORM_BINS,
                    duration_seconds: 32.3647,
                    bins: vec![
                        StreamWaveformBin {
                            min: -0.25,
                            max: 0.25,
                            rms: Some(0.2)
                        };
                        STREAM_WAVEFORM_BINS
                    ],
                    scope: "wholeTrack".into(),
                    complete: true,
                    measured_at: "2026-10-25T12:00:00Z".into(),
                }),
                beat_grid: None,
            })
            .unwrap();

        // The same cache is readable without native playback. Rounded catalog
        // durations work only within a single verified rendition.
        for provider in ["jellyfin", "subsonic"] {
            let id = "1".repeat(64);
            let candidate = server_identity(&serde_json::json!({
                "provider": provider, "analysisSourceId": id, "token": "secret-token"
            }))
            .unwrap();
            let mut record = observed
                .cached_stream_media(&track, "youtube", "youtube:video-1", 32.3647, None)
                .unwrap();
            record.resource = resource_for(&track, Some(&candidate)).unwrap();
            observed.cache_record(record.clone()).unwrap();
            let hit = server_cache(&store, &track, provider, &id, 32.).unwrap();
            assert_eq!(hit, record);
            assert!(!serde_json::to_string(&hit)
                .unwrap()
                .contains("secret-token"));
            assert!(server_cache(&store, &track, provider, &"2".repeat(64), 32.).is_none());
            assert!(server_cache(&store, &track, provider, &id, 34.).is_none());
            assert!(observed
                .cached_stream_media(&track, provider, &id, 32., None)
                .is_some());
        }

        assert!(observed
            .cached_stream_media(
                &track,
                "youtube",
                "youtube:video-1",
                32.3647,
                Some(&variant)
            )
            .is_some());
        assert!(observed
            .cached_stream_media(&track, "youtube", "youtube:video-1", 32.0, Some(&variant))
            .is_none());
        assert!(observed
            .cached_stream_media(
                &track,
                "youtube",
                "youtube:video-2",
                32.3647,
                Some(&variant)
            )
            .is_none());
        assert!(observed
            .cached_stream_media(
                &track,
                "soundcloud",
                "youtube:video-1",
                32.3647,
                Some(&variant)
            )
            .is_none());
        let other_track = Track {
            id: "fixture:recording-2".into(),
            ..track.clone()
        };
        assert!(observed
            .cached_stream_media(
                &other_track,
                "youtube",
                "youtube:video-1",
                32.3647,
                Some(&variant)
            )
            .is_none());
        assert!(observed
            .cached_stream_media(&track, "youtube", "youtube:video-1", 33.0, Some(&variant))
            .is_none());
        let changed_variant = StreamAudioVariant {
            format_id: Some("251".into()),
            codec: Some("opus".into()),
            mime_type: Some("audio/webm".into()),
            ..StreamAudioVariant::default()
        };
        assert!(observed
            .cached_stream_media(
                &track,
                "youtube",
                "youtube:video-1",
                32.3647,
                Some(&changed_variant),
            )
            .is_some());
        let changed_length = StreamAudioVariant {
            expected_content_length: Some(4_097),
            ..variant.clone()
        };
        assert!(observed
            .cached_stream_media(
                &track,
                "youtube",
                "youtube:video-1",
                32.3647,
                Some(&changed_length),
            )
            .is_some());
        let refreshed_same_variant = StreamAudioVariant {
            bitrate_kbps: Some(128.5),
            ..variant.clone()
        };
        assert!(observed
            .cached_stream_media(
                &track,
                "youtube",
                "youtube:video-1",
                32.3647,
                Some(&refreshed_same_variant),
            )
            .is_some());
        assert!(observed
            .cached_stream_media(&track, "youtube", "youtube:video-1", 32.3647, None)
            .is_some());

        let candidate = Candidate {
            id: "youtube:video-1".into(),
            provider: "youtube".into(),
            ..Candidate::default()
        };
        let rounded_metadata_cache = observed
            .cached_stream_media(&track, "youtube", &candidate.id, 32.3647, Some(&variant))
            .unwrap();
        assert!(StreamDurationPrecision::RoundedToSecond
            .accepts(32.0, rounded_metadata_cache.duration_seconds));
        assert!(
            !StreamDurationPrecision::Exact.accepts(32.0, rounded_metadata_cache.duration_seconds)
        );

        let other_candidate = Candidate {
            id: "youtube:video-2".into(),
            provider: "youtube".into(),
            ..Candidate::default()
        };
        assert!(observed.cached(&track, Some(&other_candidate)).is_none());
        let wrong_provider_candidate = Candidate {
            id: "youtube:video-1".into(),
            provider: "soundcloud".into(),
            ..Candidate::default()
        };
        assert!(observed
            .cached(&track, Some(&wrong_provider_candidate))
            .is_none());
    }

    #[cfg(target_os = "linux")]
    fn cpu_ms() -> f64 {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: clock_gettime fills the provided timespec.
        unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut ts) };
        ts.tv_sec as f64 * 1000. + ts.tv_nsec as f64 / 1e6
    }
    #[cfg(target_os = "linux")]
    fn status_kb(key: &str) -> i64 {
        std::fs::read_to_string("/proc/self/status")
            .unwrap()
            .lines()
            .find_map(|l| l.strip_prefix(key)?.split_whitespace().next()?.parse().ok())
            .unwrap()
    }

    // Receipt only: `cargo test -p burrata-engine --lib observer_cost -- --ignored --nocapture --test-threads=1`.
    // Stereo 44.1 kHz through the always-on playback tap (writer -> worker -> subscriber)
    // and the whole-track observer capture it feeds, then the end-of-track analysis.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore]
    fn observer_cost_report() {
        use crate::pcm_tap::{PcmTap, PcmTapEvent};
        for minutes in [3u64, 5, 15] {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let rate = 44_100u32;
            let seconds = minutes * 60;
            let resource = AnalysisResource::Stream {
                recording_id: format!("cost{minutes}"),
                provider: "youtube".into(),
                source_identity_sha256: crate::stream_analysis::stream_source_identity_digest(
                    "youtube",
                    &format!("cost{minutes}"),
                )
                .unwrap(),
                audio_variant_sha256: None,
                playback_only: false,
            };
            let (rss0, cpu0) = (status_kb("VmRSS:"), cpu_ms());
            let (tap_cpu, push_cpu, finish_cpu, lease_mb, rss_peak_kb, ok) = rt.block_on(async {
                let tap = PcmTap::new();
                let mut sub = tap.subscribe_until_verified_end(1, 512).unwrap();
                let mut capture =
                    WholeTrackCapture::new_with_waveform(1, resource, seconds as f64, 0.0).unwrap();
                capture.budget_observer().unwrap();
                let lease_mb = crate::stream_analysis::pcm_used_bytes() as f64 / 1048576.;
                let mut writer = tap.writer(1, rate, 2);
                let producer = std::thread::spawn(move || {
                    let beat = rate as usize / 2; // 120 BPM kick plus a tone, one second looped
                    let second: Vec<f32> = (0..rate as usize)
                        .map(|frame| {
                            let t = (frame % beat) as f32 / rate as f32;
                            0.6 * (std::f32::consts::TAU * 70. * t).sin() * (-t / 0.05).exp()
                                + 0.1
                                    * (std::f32::consts::TAU * 440. * frame as f32 / rate as f32)
                                        .sin()
                        })
                        .collect();
                    for frame in 0..(seconds as usize * rate as usize) {
                        let v = second[frame % rate as usize];
                        let end = (frame + 1) as f64 / rate as f64;
                        writer.push_with_position(v, Some(end));
                        writer.push_with_position(v, Some(end));
                        if frame % 4410 == 4409 {
                            std::thread::sleep(std::time::Duration::from_millis(8));
                        }
                    }
                    let mut ts = libc::timespec {
                        tv_sec: 0,
                        tv_nsec: 0,
                    };
                    // SAFETY: clock_gettime fills the provided timespec.
                    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
                    (writer, ts.tv_sec as f64 * 1000. + ts.tv_nsec as f64 / 1e6)
                });
                let before = cpu_ms();
                let mut push_cpu = 0.;
                let mut received = 0usize;
                let mut writer_done = None;
                let mut producer_cpu = 0.;
                let mut producer = Some(producer);
                loop {
                    let wait =
                        tokio::time::timeout(std::time::Duration::from_millis(500), sub.recv())
                            .await;
                    let Ok(Some(event)) = wait else {
                        if producer.as_ref().is_some_and(|p| p.is_finished()) {
                            let (w, cpu) = producer.take().unwrap().join().unwrap();
                            writer_done = Some(w);
                            producer_cpu = cpu;
                        }
                        if writer_done.is_some() {
                            break;
                        } else {
                            continue;
                        }
                    };
                    if let PcmTapEvent::Samples {
                        generation,
                        sample_rate,
                        channels,
                        end_position_seconds: Some(end),
                        samples,
                        ..
                    } = event
                    {
                        received += samples.len();
                        let c = cpu_ms();
                        let _ = capture.push(PcmBatch {
                            generation,
                            sample_rate,
                            channels,
                            end_position_seconds: end,
                            interleaved: &samples,
                        });
                        push_cpu += cpu_ms() - c;
                    }
                }
                let tap_cpu = cpu_ms() - before - push_cpu - producer_cpu;
                let rss_peak_kb = status_kb("VmHWM:");
                let c = cpu_ms();
                let result = capture.finish(seconds as f64, "now".into());
                let finish_cpu = cpu_ms() - c;
                eprintln!(
                    "  received {:.1}% of samples",
                    100. * received as f64 / (seconds as f64 * rate as f64 * 2.)
                );
                (
                    tap_cpu,
                    push_cpu,
                    finish_cpu,
                    lease_mb,
                    rss_peak_kb,
                    result.is_ok(),
                )
            });
            eprintln!(
                "{minutes} min: tap worker (excl. synthetic producer) {:.0} ms, capture push {:.0} ms, finish {:.0} ms, observer lanes {:.1} MB, RSS {} -> peak {} MB, ok={}",
                tap_cpu, push_cpu, finish_cpu, lease_mb, rss0 / 1024, rss_peak_kb / 1024, ok
            );
            let _ = cpu0;
        }
    }
}

#[test]
fn server_identity_projects_only_the_digest() {
    for provider in ["jellyfin", "subsonic"] {
        let mut q = serde_json::json!({"provider":provider,"analysisSourceId":"b".repeat(64),"url":"https://secret.example?password=secret","token":"secret-token"});
        let c = server_identity(&q).unwrap();
        assert!(!serde_json::to_string(&c).unwrap().contains("secret"));
        q["analysisSourceId"] = q["url"].clone();
        assert!(server_identity(&q).is_none());
    }
}
