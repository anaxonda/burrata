//! Automatic loudness for streams: measure what actually played, reuse it later.
//!
//! * A passive observer subscribes to the PCM tap for the generation that is
//!   playing a stream, undoes the normalization gain the voice applied, and
//!   feeds an EBU R128 meter. No extra download or decode happens.
//! * A measurement is kept only when enough of the track was heard
//!   (>= 60 % or >= 3 minutes, and enough audio above the BS.1770 gates).
//!   Seeks are discontinuities the meter never bridges, and audio heard twice
//!   is counted once.
//! * The result is stored per source identity (provider + durable source id,
//!   never a URL) in the regenerable analysis cache and consulted when the
//!   next play builds its gain plan. The gain is chosen at track start only;
//!   a measurement that finishes mid-song updates the displayed status, never
//!   the audible level.
//! * Before the first measurement a provider hint (YouTube's `loudnessDb`)
//!   serves as an attenuation-only estimate.

use crate::{
    loudness::{
        AudioRange, LoudnessRecord, LoudnessResourceIdentity, MeasurementProvenance,
        LOUDNESS_SCHEMA_VERSION,
    },
    loudness_manager::{decide_for_measurements, LoudnessSettings, LoudnessStatus},
    pcm_tap::{PcmTap, PcmTapEvent},
    r128::R128Meter,
};
use burrata_core::models::{Candidate, Track};
use burrata_store::storage::Store;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

pub const NAMESPACE: &str = "stream-loudness-v1";
pub const ANALYZER_VERSION: &str = "r128-observed-v1";
pub const SCHEMA_VERSION: u32 = 1;
/// Fraction of the track that must have been heard...
pub const ACCEPT_FRACTION: f64 = 0.6;
/// ...or this many seconds, whichever is reached first.
pub const ACCEPT_SECONDS: f64 = 180.0;
/// Never store a measurement from less than this much audio.
pub const MIN_HEARD_SECONDS: f64 = 30.0;
/// Audio that survives both BS.1770 gates; below this the figure is not trusted.
pub const MIN_GATED_SECONDS: f64 = 20.0;
/// A seek-heavy play is only stored when nearly all of the track was heard.
pub const MAX_DISCONTINUITIES: u32 = 8;
pub const NEAR_COMPLETE_FRACTION: f64 = 0.9;
/// YouTube normalizes towards -14 LUFS; its `loudnessDb` is the track's level
/// above that reference.
pub const YOUTUBE_REFERENCE_LUFS: f64 = -14.0;
const MAX_ACTIVE_CAPTURES: usize = 3;
const SUPERSEDED_GRACE: Duration = Duration::from_secs(10);
const BIN_SECONDS: f64 = 0.1;
const MAX_BINS: usize = 144_000;
const MIN_GAIN: f32 = 0.05;
const MAX_GAIN: f32 = 4.0;

const OBSERVED_PROVIDERS: [&str; 4] = ["youtube", "soundcloud", "bandcamp", "monochrome"];
const MEDIA_SERVER_PROVIDERS: [&str; 2] = ["jellyfin", "subsonic"];

/// Durable identity of a streamed source. Never contains a URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamIdentity {
    pub provider: String,
    pub source_identity_sha256: String,
    pub(crate) audio: Option<crate::stream_analysis::AnalysisResource>,
}

pub fn identity_for(track: &Track, candidate: Option<&Candidate>) -> Option<StreamIdentity> {
    resolved_identity(track, candidate, &serde_json::Value::Null)
}

pub(crate) fn resolved_identity(
    track: &Track,
    candidate: Option<&Candidate>,
    quality: &serde_json::Value,
) -> Option<StreamIdentity> {
    if track.playback_range.is_some()
        || track.local_path.is_some()
        || track.asset_id.is_some()
        || track.id.trim().is_empty()
    {
        return None;
    }
    let (provider, id) = match candidate {
        Some(candidate) if OBSERVED_PROVIDERS.contains(&candidate.provider.as_str()) => {
            (candidate.provider.as_str(), candidate.id.as_str())
        }
        Some(_) => return None,
        None if MEDIA_SERVER_PROVIDERS.contains(&track.provider.as_str()) => {
            (track.provider.as_str(), track.provider_id.as_str())
        }
        None => return None,
    };
    let id = id.trim();
    if id.is_empty() || id.contains("://") || id.contains('?') || id.len() > 512 {
        return None;
    }
    let server = crate::observed_analysis::server_identity(quality);
    let variant = crate::stream_analysis::StreamAudioVariant::from_resolver_quality(quality);
    let audio = crate::observed_analysis::resource_for_variant(
        track,
        candidate.or(server.as_ref()),
        variant.as_ref(),
    )
    .filter(crate::stream_analysis::AnalysisResource::names_exact_audio);
    Some(StreamIdentity {
        audio,
        provider: provider.to_owned(),
        source_identity_sha256: crate::stream_analysis::stream_source_identity_digest(provider, id)
            .ok()?,
    })
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamLoudnessRecord {
    pub schema_version: u32,
    pub analyzer_version: String,
    pub provider: String,
    pub source_identity_sha256: String,
    pub recording_id: String,
    pub integrated_lufs: f64,
    pub true_peak_dbtp: f64,
    pub sample_rate: u32,
    pub heard_seconds: f64,
    pub duration_seconds: f64,
    pub discontinuities: u32,
    pub measured_at: String,
}

impl StreamLoudnessRecord {
    pub fn validate(&self) -> bool {
        self.schema_version == SCHEMA_VERSION
            && self.analyzer_version == ANALYZER_VERSION
            && self.integrated_lufs.is_finite()
            && (-70.0..=0.0).contains(&self.integrated_lufs)
            && self.true_peak_dbtp.is_finite()
            && (-30.0..=12.0).contains(&self.true_peak_dbtp)
            && self.heard_seconds.is_finite()
            && self.heard_seconds >= MIN_HEARD_SECONDS
            && self.duration_seconds.is_finite()
            && self.duration_seconds >= 0.0
            && self.provider.len() <= 64
            && self.source_identity_sha256.len() == 64
    }
}

/// A provider's own loudness figure, converted to LUFS. It carries no peak.
#[derive(Debug, Clone, PartialEq)]
pub struct StreamLoudnessHint {
    pub lufs: f64,
    /// Human label such as "YouTube".
    pub origin: String,
}

/// Read the hint a resolver left in `Candidate::source_metadata`.
/// `loudnessDb` is YouTube's level relative to its -14 LUFS reference;
/// `perceptualLoudnessDb` is accepted only as an absolute LUFS-like value.
pub fn hint_from_candidate(candidate: &Candidate) -> Option<StreamLoudnessHint> {
    let metadata = candidate.source_metadata.as_ref()?;
    let (lufs, origin) = if let Some(db) = metadata.get("loudnessDb").and_then(|v| v.as_f64()) {
        (YOUTUBE_REFERENCE_LUFS + db, "YouTube")
    } else if let Some(lufs) = metadata
        .get("perceptualLoudnessDb")
        .and_then(|v| v.as_f64())
    {
        (lufs, "YouTube")
    } else {
        return None;
    };
    (lufs.is_finite() && (-40.0..=0.0).contains(&lufs)).then(|| StreamLoudnessHint {
        lufs,
        origin: origin.to_owned(),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StreamLoudnessState {
    Measured,
    Estimated,
    NotYetMeasured,
}

/// What Track info shows for a streamed source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamLoudnessInfo {
    pub state: StreamLoudnessState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lufs: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub true_peak_dbtp: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimate_origin: Option<String>,
}

impl StreamLoudnessInfo {
    pub fn not_yet_measured() -> Self {
        Self {
            state: StreamLoudnessState::NotYetMeasured,
            lufs: None,
            true_peak_dbtp: None,
            estimate_origin: None,
        }
    }
    pub fn measured(record: &StreamLoudnessRecord) -> Self {
        Self {
            state: StreamLoudnessState::Measured,
            lufs: Some(record.integrated_lufs),
            true_peak_dbtp: Some(record.true_peak_dbtp),
            estimate_origin: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum StreamLoudnessSource {
    Measured(StreamLoudnessRecord),
    Estimated(StreamLoudnessHint),
}

#[derive(Debug, Clone, PartialEq)]
pub struct StreamLookup {
    pub identity: StreamIdentity,
    pub source: Option<StreamLoudnessSource>,
}

pub fn load_record(store: &Store, identity: &StreamIdentity) -> Option<StreamLoudnessRecord> {
    let audio = identity.audio.as_ref()?;
    let local = local_record(store, identity, audio);
    let Some(value) = audio
        .shared_beat_key()
        .and_then(|key| store.synced_loudness_after(&key, true, local.as_ref()))
    else {
        return local;
    };
    let record = StreamLoudnessRecord {
        schema_version: SCHEMA_VERSION,
        analyzer_version: ANALYZER_VERSION.into(),
        provider: identity.provider.clone(),
        source_identity_sha256: identity.source_identity_sha256.clone(),
        recording_id: audio.recording_id().into(),
        measured_at: "device-sync".into(),
        integrated_lufs: value["integratedLufs"].as_f64()?,
        true_peak_dbtp: value["truePeakDbtp"].as_f64()?,
        sample_rate: u32::try_from(value["sampleRate"].as_u64()?).ok()?,
        heard_seconds: value["heardSeconds"].as_f64()?,
        duration_seconds: value["durationSeconds"].as_f64()?,
        discontinuities: 0,
    };
    if !record.validate() {
        return local;
    }
    Some(record)
}

fn local_record(
    store: &Store,
    identity: &StreamIdentity,
    expected: &crate::stream_analysis::AnalysisResource,
) -> Option<StreamLoudnessRecord> {
    let value = store
        .read_analysis_cache_record(NAMESPACE, &identity.source_identity_sha256)
        .ok()??;
    let saved: crate::stream_analysis::AnalysisResource =
        serde_json::from_value(value.get("exactAudio")?.clone()).ok()?;
    if saved.shared_beat_key()? != expected.shared_beat_key()? {
        return None;
    }
    let record = serde_json::from_value::<StreamLoudnessRecord>(value).ok()?;
    (record.validate()
        && record.provider == identity.provider
        && record.source_identity_sha256 == identity.source_identity_sha256)
        .then_some(record)
}

pub fn save_record(store: &Store, record: &StreamLoudnessRecord) -> Result<(), String> {
    save_bound(store, record, None)
}

pub(crate) fn save_bound(
    store: &Store,
    record: &StreamLoudnessRecord,
    identity: Option<&StreamIdentity>,
) -> Result<(), String> {
    if !record.validate() {
        return Err("Stream loudness measurement is invalid".into());
    }
    let mut payload = serde_json::to_value(record).map_err(|error| error.to_string())?;
    if let Some(audio) = identity.and_then(|i| i.audio.as_ref()) {
        payload["exactAudio"] = serde_json::json!(audio);
    }
    let _lease = store.try_library_write()?;
    store.write_analysis_cache_record(
        NAMESPACE,
        &record.source_identity_sha256,
        &payload,
        Some(&record.recording_id),
    )
}

/// A measurement beats a provider hint; neither means "not yet measured".
pub fn lookup(store: &Store, track: &Track, candidate: Option<&Candidate>) -> Option<StreamLookup> {
    resolved_lookup(store, track, candidate, &serde_json::Value::Null)
}

pub(crate) fn bind_resolution(
    store: &Store,
    track: &Track,
    candidate: Option<&Candidate>,
    quality: &serde_json::Value,
) -> Option<StreamIdentity> {
    let identity = resolved_identity(track, candidate, quality);
    if let Some(audio) = identity.as_ref().and_then(|i| i.audio.as_ref()) {
        let _ = store.bind_stream_audio(audio);
    } else if track.local_path.is_none() && track.asset_id.is_none() {
        let _ = store.clear_stream_audio(&track.id);
    }
    identity
}

pub(crate) fn resolved_lookup(
    store: &Store,
    track: &Track,
    candidate: Option<&Candidate>,
    quality: &serde_json::Value,
) -> Option<StreamLookup> {
    let identity = bind_resolution(store, track, candidate, quality)?;
    let source = load_record(store, &identity)
        .map(StreamLoudnessSource::Measured)
        .or_else(|| {
            candidate
                .and_then(hint_from_candidate)
                .map(StreamLoudnessSource::Estimated)
        });
    Some(StreamLookup { identity, source })
}

impl StreamLookup {
    pub fn info(&self) -> StreamLoudnessInfo {
        match &self.source {
            Some(StreamLoudnessSource::Measured(record)) => StreamLoudnessInfo::measured(record),
            Some(StreamLoudnessSource::Estimated(hint)) => StreamLoudnessInfo {
                state: StreamLoudnessState::Estimated,
                lufs: Some(hint.lufs),
                true_peak_dbtp: None,
                estimate_origin: Some(hint.origin.clone()),
            },
            None => StreamLoudnessInfo::not_yet_measured(),
        }
    }

    /// The record the shared gain policy consumes. Measured records are
    /// stereo-equivalent (the meter folds mono to dual mono); a hint has no
    /// peak, so the policy can only attenuate with it.
    pub fn loudness_record(&self) -> Option<LoudnessRecord> {
        let (provenance, lufs, peak, rate, measured_at) = match self.source.as_ref()? {
            StreamLoudnessSource::Measured(record) => (
                MeasurementProvenance::StreamObserved,
                record.integrated_lufs,
                Some(record.true_peak_dbtp),
                Some(record.sample_rate),
                record.measured_at.clone(),
            ),
            StreamLoudnessSource::Estimated(hint) => (
                MeasurementProvenance::StreamProviderHint,
                hint.lufs,
                None,
                None,
                chrono::Utc::now().to_rfc3339(),
            ),
        };
        let resource = LoudnessResourceIdentity::track(
            format!(
                "stream:{}:{}",
                self.identity.provider,
                &self.identity.source_identity_sha256[..16]
            ),
            self.identity.source_identity_sha256.clone(),
            AudioRange::WHOLE_FILE,
        );
        let stereo = peak.is_some();
        Some(LoudnessRecord {
            schema_version: LOUDNESS_SCHEMA_VERSION,
            resource,
            analyzer_version: ANALYZER_VERSION.to_owned(),
            provenance,
            integrated_lufs: Some(lufs),
            true_peak_dbtp: peak,
            sample_rate: rate,
            channels: 2,
            measured_at,
            stereo_mix_true_peak_dbtp: peak,
            stereo_mix_integrated_lufs: stereo.then_some(lufs),
            stereo_mix_matrix: stereo.then(|| "web-audio-stereo-identity-v1".to_owned()),
            stereo_mix_layout: stereo.then(|| "stereo".to_owned()),
            maximum_member_safe_true_peak_dbtp: None,
            maximum_member_native_safe_true_peak_dbtp: None,
            conservative_channel_sum_bound: false,
            local_file_seals: Vec::new(),
            opus_decoder_proofs: Vec::new(),
        })
    }

    /// The status the output and Track info use for this source under the
    /// user's existing normalization mode.
    pub fn status(&self, settings: &LoudnessSettings) -> LoudnessStatus {
        let info = self.info();
        let key = Some(format!(
            "stream:{}:{}",
            self.identity.provider, self.identity.source_identity_sha256
        ));
        let mut status = match self.loudness_record() {
            _ if settings.mode == crate::loudness::NormalizationMode::Off => LoudnessStatus::off(),
            Some(record) => decide_for_measurements(settings, Some(&record), None, key),
            None => LoudnessStatus::unavailable(
                settings.mode,
                "Not measured yet. This stream plays at its original level until it has been heard.",
                key,
            ),
        };
        status.stream = Some(info);
        status
    }
}

/// Gain in dB for a plain browser player (no engine): only a stored
/// measurement or provider hint, applied as Track mode like local files.
pub fn browser_gain_db(store: &Store, track: &Track, candidate: Option<&Candidate>) -> Option<f64> {
    resolved_browser_gain_db(store, track, candidate, &serde_json::Value::Null)
}

pub fn resolved_browser_gain_db(
    store: &Store,
    track: &Track,
    candidate: Option<&Candidate>,
    quality: &serde_json::Value,
) -> Option<f64> {
    let lookup = resolved_lookup(store, track, candidate, quality)?;
    let mut settings = crate::loudness_manager::load_settings(store).unwrap_or_default();
    settings.mode = crate::loudness::NormalizationMode::Track;
    let status = lookup.status(&settings);
    (status.status == crate::loudness_manager::LoudnessStatusKind::Applied
        && status.applied_gain_db.is_finite())
    .then_some(status.applied_gain_db)
}

// ---------------------------------------------------------------- observer

/// Pure decision: is what was heard enough to store?
pub fn accept(
    heard_seconds: f64,
    duration_seconds: f64,
    gated_seconds: f64,
    discontinuities: u32,
) -> bool {
    let known = duration_seconds.is_finite() && duration_seconds > 0.0;
    let enough = heard_seconds >= MIN_HEARD_SECONDS
        && (heard_seconds >= ACCEPT_SECONDS
            || (known && heard_seconds >= ACCEPT_FRACTION * duration_seconds));
    let steady = discontinuities <= MAX_DISCONTINUITIES
        || (known && heard_seconds >= NEAR_COMPLETE_FRACTION * duration_seconds);
    enough && steady && gated_seconds >= MIN_GATED_SECONDS
}

/// One generation's measurement in progress.
pub struct StreamMeasurement {
    meter: Option<R128Meter>,
    heard: Vec<u64>,
    heard_bins: usize,
    skipping_repeat: bool,
    /// End position of the last batch seen, to tell continuous playback from a jump.
    last_end: Option<f64>,
    aborted: bool,
}

impl Default for StreamMeasurement {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamMeasurement {
    pub fn new() -> Self {
        Self {
            meter: None,
            heard: Vec::new(),
            heard_bins: 0,
            skipping_repeat: false,
            last_end: None,
            aborted: false,
        }
    }

    pub fn aborted(&self) -> bool {
        self.aborted
    }

    pub fn heard_seconds(&self) -> f64 {
        self.heard_bins as f64 * BIN_SECONDS
    }

    pub fn discontinuity(&mut self) {
        self.skipping_repeat = false;
        self.last_end = None;
        if let Some(meter) = self.meter.as_mut() {
            meter.discontinuity();
        }
    }

    /// Feed one tap batch. `applied_gain` is the linear gain the voice had
    /// already applied; `None` or an implausible value makes the batch a gap.
    pub fn push(
        &mut self,
        sample_rate: u32,
        channels: u16,
        start: f64,
        end: f64,
        samples: &[f32],
        applied_gain: Option<f32>,
    ) {
        if self.aborted {
            return;
        }
        if !(1..=2).contains(&channels) || !start.is_finite() || !end.is_finite() || start < 0.0 {
            self.aborted = true;
            return;
        }
        if self.meter.is_none() {
            match R128Meter::new(sample_rate, channels) {
                Ok(meter) => self.meter = Some(meter),
                Err(_) => {
                    self.aborted = true;
                    return;
                }
            }
        }
        let Some(meter) = self.meter.as_mut() else {
            return;
        };
        if meter.sample_rate() != sample_rate || meter.channels() != channels {
            // The output device changed under us: do not mix two formats.
            self.aborted = true;
            return;
        }
        let Some(gain) =
            applied_gain.filter(|g| g.is_finite() && (MIN_GAIN..=MAX_GAIN).contains(g))
        else {
            meter.discontinuity();
            self.skipping_repeat = false;
            self.last_end = None;
            return;
        };
        let first = (start / BIN_SECONDS).floor() as usize;
        let last = (((end - 1e-6).max(start)) / BIN_SECONDS).floor() as usize;
        if last >= MAX_BINS {
            return;
        }
        if self.heard.len() * 64 <= last {
            self.heard.resize(last / 64 + 1, 0);
        }
        let had_previous = self.last_end.is_some();
        let continuous = self
            .last_end
            .is_some_and(|previous| (start - previous).abs() <= 2.0 / f64::from(sample_rate));
        self.last_end = Some(end);
        // Continuous playback is always fed. After a jump (a seek) into audio
        // that was already measured, skip until fresh audio is reached: count
        // it once and do not fuse the surrounding audio into one block.
        let revisit = (first..=last).all(|bin| self.heard[bin / 64] & (1 << (bin % 64)) != 0);
        if (!continuous && revisit) || (self.skipping_repeat && revisit) {
            if !self.skipping_repeat {
                meter.discontinuity();
                self.last_end = Some(end);
                self.skipping_repeat = true;
            }
            return;
        }
        if !continuous && !self.skipping_repeat && had_previous {
            // A jump to unheard audio: never bridge blocks across it.
            meter.discontinuity();
            self.last_end = Some(end);
        }
        self.skipping_repeat = false;
        for bin in first..=last {
            let word = &mut self.heard[bin / 64];
            let bit = 1u64 << (bin % 64);
            if *word & bit == 0 {
                *word |= bit;
                self.heard_bins += 1;
            }
        }
        meter.push_interleaved(samples, 1.0 / gain);
    }

    /// Build the record to store, or `None` when too little was heard.
    pub fn finish(
        &self,
        provider: &str,
        source_identity_sha256: &str,
        recording_id: &str,
        duration_seconds: f64,
        measured_at: String,
    ) -> Option<StreamLoudnessRecord> {
        if self.aborted {
            return None;
        }
        let meter = self.meter.as_ref()?;
        let heard = self.heard_seconds();
        if !accept(
            heard,
            duration_seconds,
            meter.gated_seconds(),
            meter.discontinuities(),
        ) {
            return None;
        }
        let record = StreamLoudnessRecord {
            schema_version: SCHEMA_VERSION,
            analyzer_version: ANALYZER_VERSION.to_owned(),
            provider: provider.to_owned(),
            source_identity_sha256: source_identity_sha256.to_owned(),
            recording_id: recording_id.to_owned(),
            integrated_lufs: meter.integrated_lufs()?,
            true_peak_dbtp: meter.true_peak_dbtp()?,
            sample_rate: meter.sample_rate(),
            heard_seconds: heard,
            duration_seconds: duration_seconds.max(0.0),
            discontinuities: meter.discontinuities(),
            measured_at,
        };
        record.validate().then_some(record)
    }
}

type MeasuredListener = Arc<dyn Fn(u64, StreamLoudnessInfo) + Send + Sync>;

struct ActiveCapture {
    owner: uuid::Uuid,
    cancel: tokio::sync::watch::Sender<bool>,
}

pub struct StreamLoudnessObserver {
    store: Arc<Store>,
    captures: Mutex<HashMap<u64, ActiveCapture>>,
    listener: Mutex<Option<MeasuredListener>>,
}

impl StreamLoudnessObserver {
    pub fn new(store: Arc<Store>) -> Arc<Self> {
        Arc::new(Self {
            store,
            captures: Mutex::new(HashMap::new()),
            listener: Mutex::new(None),
        })
    }

    /// Called with (generation, info) after a measurement is stored. The
    /// listener must update displayed status only, never the applied gain.
    pub fn set_listener(&self, listener: MeasuredListener) {
        if let Ok(mut current) = self.listener.lock() {
            *current = Some(listener);
        }
    }

    /// Discard an abandoned generation (a canceled preload) without storing.
    pub fn cancel_generation(&self, generation: u64) {
        if let Ok(mut captures) = self.captures.lock() {
            if let Some(capture) = captures.remove(&generation) {
                capture.cancel.send_replace(true);
            }
        }
    }

    fn register(
        &self,
        generation: u64,
        cancel: tokio::sync::watch::Sender<bool>,
    ) -> Option<uuid::Uuid> {
        let mut captures = self.captures.lock().ok()?;
        if captures.contains_key(&generation) || captures.len() >= MAX_ACTIVE_CAPTURES {
            return None;
        }
        let owner = uuid::Uuid::new_v4();
        captures.insert(generation, ActiveCapture { owner, cancel });
        Some(owner)
    }

    fn release(&self, generation: u64, owner: uuid::Uuid) {
        if let Ok(mut captures) = self.captures.lock() {
            if captures.get(&generation).is_some_and(|c| c.owner == owner) {
                captures.remove(&generation);
            }
        }
    }

    fn still_owned(&self, generation: u64, owner: uuid::Uuid) -> bool {
        self.captures
            .lock()
            .ok()
            .is_some_and(|c| c.get(&generation).is_some_and(|c| c.owner == owner))
    }

    /// Start observing `generation`. Does nothing for local files, stations,
    /// ranges, or a source that already has a stored measurement (a repeat
    /// play costs nothing).
    pub(crate) fn begin_resolved(
        self: &Arc<Self>,
        tap: Arc<PcmTap>,
        generation: u64,
        track: &Track,
        candidate: Option<&Candidate>,
        duration: f64,
        quality: &serde_json::Value,
    ) {
        let Some(identity) =
            resolved_identity(track, candidate, quality).filter(|i| i.audio.is_some())
        else {
            return;
        };
        self.cancel_generation(generation);
        let Ok(mut subscription) = tap.subscribe_until_verified_end(generation, 512) else {
            return;
        };
        let (cancel, mut cancel_rx) = tokio::sync::watch::channel(false);
        let Some(owner) = self.register(generation, cancel) else {
            return;
        };
        let known_duration = if duration.is_finite() && duration > 0.0 {
            duration
        } else {
            0.0
        };
        let deadline = tokio::time::Instant::now()
            + Duration::from_secs(if known_duration > 0.0 {
                (known_duration.ceil() as u64).saturating_add(300)
            } else {
                3600
            });
        let observer = self.clone();
        let recording_id = track.id.clone();
        burrata_core::rt::spawn(async move {
            // The caller may hold playback state locks, so the stored-record
            // check happens here. A repeat play of a measured source stops now.
            let store = observer.store.clone();
            let probe = identity.clone();
            let known = burrata_core::rt::spawn_blocking(move || load_record(&store, &probe))
                .await
                .ok()
                .flatten()
                .is_some();
            if known {
                drop(subscription);
                observer.release(generation, owner);
                return;
            }
            let mut measurement = StreamMeasurement::new();
            let mut superseded_deadline: Option<tokio::time::Instant> = None;
            let mut verified_duration: Option<f64> = None;
            let mut cancelled = false;
            loop {
                let event = tokio::select! {
                    biased;
                    _ = cancel_rx.wait_for(|cancelled| *cancelled) => { cancelled = true; break },
                    _ = tokio::time::sleep_until(
                        superseded_deadline.map_or(deadline, |d| d.min(deadline))
                    ) => break,
                    event = subscription.recv() => match event {
                        Some(event) => event,
                        None => break,
                    },
                };
                match event {
                    PcmTapEvent::Samples {
                        generation: g,
                        sample_rate,
                        channels,
                        start_position_seconds: Some(start),
                        end_position_seconds: Some(end),
                        samples,
                        applied_gain,
                    } if g == generation => {
                        measurement.push(sample_rate, channels, start, end, &samples, applied_gain);
                        if measurement.aborted() {
                            cancelled = true;
                            break;
                        }
                    }
                    PcmTapEvent::Samples { .. } => measurement.discontinuity(),
                    PcmTapEvent::Gap { generation: g, .. } if g == generation => {
                        measurement.discontinuity()
                    }
                    PcmTapEvent::Superseded { generation: ended } if ended == generation => {
                        superseded_deadline
                            .get_or_insert_with(|| tokio::time::Instant::now() + SUPERSEDED_GRACE);
                    }
                    PcmTapEvent::VerifiedEnd {
                        generation: ended,
                        duration_seconds,
                    } if ended == generation => {
                        verified_duration = Some(duration_seconds);
                        break;
                    }
                    _ => {}
                }
            }
            // Dropping the subscription releases its queue before the (small)
            // blocking finish below.
            drop(subscription);
            if !cancelled && observer.still_owned(generation, owner) {
                let duration = verified_duration.unwrap_or(known_duration);
                let worker = observer.clone();
                let _ = burrata_core::rt::spawn_blocking(move || {
                    let Some(record) = measurement.finish(
                        &identity.provider,
                        &identity.source_identity_sha256,
                        &recording_id,
                        duration,
                        chrono::Utc::now().to_rfc3339(),
                    ) else {
                        return;
                    };
                    if worker.still_owned(generation, owner)
                        && save_bound(&worker.store, &record, Some(&identity)).is_ok()
                    {
                        let listener = worker.listener.lock().ok().and_then(|l| l.clone());
                        if let Some(listener) = listener {
                            listener(generation, StreamLoudnessInfo::measured(&record));
                        }
                    }
                })
                .await;
            }
            observer.release(generation, owner);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use burrata_core::models::Track;

    fn track(provider: &str, provider_id: &str) -> Track {
        Track {
            id: format!("rec:{provider_id}"),
            provider: provider.into(),
            provider_id: provider_id.into(),
            artist: "A".into(),
            title: "T".into(),
            ..Track::default()
        }
    }

    fn candidate(provider: &str, id: &str, metadata: Option<serde_json::Value>) -> Candidate {
        Candidate {
            id: id.into(),
            provider: provider.into(),
            source_metadata: metadata,
            ..Candidate::default()
        }
    }

    fn store() -> Arc<Store> {
        Arc::new(
            Store::open(
                std::path::Path::new(":memory:"),
                Arc::new(burrata_store::hooks::NoopStoreHooks),
            )
            .unwrap(),
        )
    }

    fn tone(rate: u32, seconds: f64, amplitude: f32, gain: f32) -> Vec<f32> {
        let frames = (f64::from(rate) * seconds) as usize;
        let mut out = Vec::with_capacity(frames * 2);
        for n in 0..frames {
            let v = amplitude
                * gain
                * (2.0 * std::f64::consts::PI * 997.0 * n as f64 / f64::from(rate)).sin() as f32;
            out.push(v);
            out.push(v);
        }
        out
    }

    /// Feed `seconds` of a -20 LUFS tone starting at `position`, in 256-frame
    /// batches like the output callback.
    fn play(m: &mut StreamMeasurement, position: f64, seconds: f64, gain: f32) {
        let rate = 48_000u32;
        let samples = tone(rate, seconds, 0.1, gain);
        let mut frame = 0usize;
        for chunk in samples.chunks(256 * 2) {
            let frames = chunk.len() / 2;
            let start = position + frame as f64 / f64::from(rate);
            let end = start + frames as f64 / f64::from(rate);
            m.push(rate, 2, start, end, chunk, Some(gain));
            frame += frames;
        }
    }

    fn finish(m: &StreamMeasurement, duration: f64) -> Option<StreamLoudnessRecord> {
        m.finish(
            "youtube",
            &"a".repeat(64),
            "rec:x",
            duration,
            "2026-12-13T00:00:00Z".into(),
        )
    }

    #[test]
    fn full_play_is_measured_through_a_normalization_gain() {
        let mut m = StreamMeasurement::new();
        play(&mut m, 0.0, 60.0, 0.5);
        let record = finish(&m, 60.0).expect("fully heard track is stored");
        assert!(
            (record.integrated_lufs + 20.0).abs() < 0.2,
            "{}",
            record.integrated_lufs
        );
        assert!((record.heard_seconds - 60.0).abs() < 0.2);
        assert_eq!(record.discontinuities, 0);
    }

    #[test]
    fn too_little_of_the_track_is_not_stored() {
        let mut m = StreamMeasurement::new();
        play(&mut m, 0.0, 50.0, 1.0);
        // 50 s of a 300 s track is 17 % and under 3 minutes.
        assert!(finish(&m, 300.0).is_none());
        // The same 50 s of a 70 s track is 71 %.
        assert!(finish(&m, 70.0).is_some());
        // Under 30 s is never stored, even when it is the whole track.
        let mut short = StreamMeasurement::new();
        play(&mut short, 0.0, 25.0, 1.0);
        assert!(finish(&short, 25.0).is_none());
    }

    #[test]
    fn three_minutes_of_a_long_track_is_enough() {
        let mut m = StreamMeasurement::new();
        play(&mut m, 0.0, 181.0, 1.0);
        assert!(finish(&m, 1200.0).is_some());
        assert!(accept(181.0, 0.0, 181.0, 0));
        assert!(!accept(100.0, 0.0, 100.0, 0));
    }

    #[test]
    fn a_rewind_counts_audio_once_and_never_bridges_blocks() {
        let mut m = StreamMeasurement::new();
        play(&mut m, 0.0, 40.0, 1.0);
        play(&mut m, 10.0, 20.0, 1.0); // seek back and hear 10..30 again
        play(&mut m, 40.0, 20.0, 1.0);
        assert!(
            (m.heard_seconds() - 60.0).abs() < 0.3,
            "{}",
            m.heard_seconds()
        );
        let record = finish(&m, 60.0).unwrap();
        assert!(record.discontinuities >= 1);
        assert!((record.integrated_lufs + 20.0).abs() < 0.2);
    }

    #[test]
    fn seek_heavy_plays_are_discarded_unless_nearly_complete() {
        // 20 forward jumps through a 200 s track leave audio heard in 3 s pieces.
        let mut m = StreamMeasurement::new();
        for i in 0..20 {
            play(&mut m, f64::from(i) * 10.0, 6.0, 1.0);
            m.discontinuity();
        }
        assert!(m.heard_seconds() >= 120.0);
        assert!(finish(&m, 200.0).is_none(), "seek-heavy partial play");
        assert!(
            accept(190.0, 200.0, 190.0, 30),
            "near-complete play with many seeks"
        );
        assert!(!accept(130.0, 200.0, 130.0, 30));
    }

    #[test]
    fn a_gain_ramp_or_unknown_gain_is_never_trusted() {
        let mut m = StreamMeasurement::new();
        let rate = 48_000u32;
        let samples = tone(rate, 40.0, 0.1, 1.0);
        for (index, chunk) in samples.chunks(512).enumerate() {
            let start = index as f64 * 256.0 / f64::from(rate);
            let end = start + 256.0 / f64::from(rate);
            // The first 10 s were a ramp: the sample level is unknown.
            let gain = if start < 10.0 { None } else { Some(1.0) };
            m.push(rate, 2, start, end, chunk, gain);
        }
        let record = finish(&m, 40.0);
        // 30 usable seconds of 40 is 75 %; the ramp seconds are not counted
        // as measured, and the result is still the true level.
        let record = record.expect("30 trusted seconds of a 40 s track");
        assert!((record.integrated_lufs + 20.0).abs() < 0.2);
    }

    #[test]
    fn format_change_or_surround_aborts_instead_of_mixing() {
        let mut m = StreamMeasurement::new();
        m.push(48_000, 2, 0.0, 0.0053, &[0.0; 512], Some(1.0));
        m.push(44_100, 2, 0.0053, 0.0106, &[0.0; 512], Some(1.0));
        assert!(m.aborted());
        let mut surround = StreamMeasurement::new();
        surround.push(48_000, 6, 0.0, 0.0053, &[0.0; 1536], Some(1.0));
        assert!(surround.aborted());
        assert!(finish(&surround, 100.0).is_none());
    }

    #[test]
    fn digital_silence_is_never_stored() {
        let mut m = StreamMeasurement::new();
        let silence = vec![0.0f32; 256 * 2];
        for index in 0..(60 * 48_000 / 256) {
            let start = index as f64 * 256.0 / 48_000.0;
            m.push(
                48_000,
                2,
                start,
                start + 256.0 / 48_000.0,
                &silence,
                Some(1.0),
            );
        }
        assert!(finish(&m, 60.0).is_none());
    }

    #[test]
    fn identity_is_per_provider_source_and_excludes_urls_and_local_files() {
        let t = track("spotify", "sp1");
        let a = identity_for(&t, Some(&candidate("youtube", "vid1", None))).unwrap();
        let b = identity_for(&t, Some(&candidate("youtube", "vid2", None))).unwrap();
        let c = identity_for(&t, Some(&candidate("soundcloud", "vid1", None))).unwrap();
        assert_ne!(a, b);
        assert_ne!(a, c);
        assert_eq!(
            a,
            identity_for(&t, Some(&candidate("youtube", "vid1", None))).unwrap()
        );
        assert!(identity_for(&t, Some(&candidate("youtube", "https://x/y", None))).is_none());
        assert!(identity_for(&t, Some(&candidate("youtube", "a?b", None))).is_none());
        assert!(identity_for(&t, Some(&candidate("soulseek", "x", None))).is_none());
        assert!(identity_for(&t, None).is_none());
        let mut local = track("youtube", "v");
        local.local_path = Some("/music/a.flac".into());
        assert!(identity_for(&local, Some(&candidate("youtube", "v", None))).is_none());
        let server = identity_for(&track("jellyfin", "item-9"), None).unwrap();
        assert_eq!(server.provider, "jellyfin");
    }

    fn full_level(identity: &StreamIdentity) -> StreamLoudnessRecord {
        StreamLoudnessRecord {
            schema_version: SCHEMA_VERSION,
            analyzer_version: ANALYZER_VERSION.into(),
            provider: identity.provider.clone(),
            source_identity_sha256: identity.source_identity_sha256.clone(),
            recording_id: identity.audio.as_ref().unwrap().recording_id().into(),
            integrated_lufs: -21.,
            true_peak_dbtp: -3.,
            sample_rate: 48000,
            heard_seconds: 200.,
            duration_seconds: 200.,
            discontinuities: 0,
            measured_at: "2026-10-25T00:00:00Z".into(),
        }
    }

    #[test]
    fn equal_date_levels_converge_for_stream_and_album_playback() {
        let (a, b) = (store(), store());
        let t = track("spotify", "fixture");
        let c = candidate("youtube", "source", None);
        let quality = serde_json::json!({"formatId":"251","codec":"opus"});
        let identity = resolved_identity(&t, Some(&c), &quality).unwrap();
        let mut level = full_level(&identity);
        save_bound(&a, &level, Some(&identity)).unwrap();
        level.integrated_lufs = -15.;
        save_bound(&b, &level, Some(&identity)).unwrap();
        let from_a = a.beat_sync_page("b", "").unwrap();
        let from_b = b.beat_sync_page("a", "").unwrap();
        a.beat_sync_apply("b", &from_b).unwrap();
        b.beat_sync_apply("a", &from_a).unwrap();
        let refs = [crate::album_loudness::AlbumMemberRef::from_track(&t)];
        for device in [&a, &b] {
            let hit = resolved_lookup(device, &t, Some(&c), &quality).unwrap();
            let winner = device.bound_stream_loudness(&t.id).unwrap();
            assert_eq!(winner["integratedLufs"].as_f64(), Some(-21.));
            assert_eq!(hit.info().lufs, Some(-21.));
            assert_eq!(
                crate::album_loudness::member_measurements(device, &refs)[0]
                    .as_ref()
                    .unwrap()
                    .integrated_lufs,
                -21.
            );
        }
    }

    #[test]
    fn shared_stream_level_requires_full_coverage_and_the_resolved_encoding() {
        let (a, b) = (store(), store());
        let t = track("spotify", "fixture");
        let c = candidate("youtube", "source", None);
        let quality = serde_json::json!({"formatId":"251","codec":"opus"});
        let identity = resolved_identity(&t, Some(&c), &quality).unwrap();
        let mut record = full_level(&identity);
        record.heard_seconds = 120.;
        save_bound(&a, &record, Some(&identity)).unwrap();
        assert_eq!(
            b.beat_sync_apply("a", &a.beat_sync_page("b", "").unwrap())
                .unwrap(),
            0
        );
        record.heard_seconds = 200.;
        save_bound(&a, &record, Some(&identity)).unwrap();
        let mut page = a.beat_sync_page("b", "").unwrap();
        assert_eq!(b.beat_sync_apply("a", &page).unwrap(), 1);
        assert_eq!(
            resolved_lookup(&b, &t, Some(&c), &quality)
                .unwrap()
                .info()
                .lufs,
            Some(-21.)
        );
        assert!(resolved_browser_gain_db(&b, &t, Some(&c), &quality).is_some());
        let refs = [crate::album_loudness::AlbumMemberRef::from_track(&t)];
        assert_eq!(
            crate::album_loudness::member_measurements(&b, &refs)[0]
                .as_ref()
                .unwrap()
                .true_peak_dbtp,
            Some(-3.)
        );
        assert!(lookup(&b, &t, Some(&c)).unwrap().source.is_none());
        let other = serde_json::json!({"formatId":"250","codec":"opus"});
        assert!(resolved_lookup(&b, &t, Some(&c), &other)
            .unwrap()
            .source
            .is_none());
        assert!(crate::album_loudness::member_measurements(&b, &refs)[0].is_none());
        page["items"][0][4] = serde_json::json!("AAAA");
        assert_eq!(b.beat_sync_apply("bad", &page).unwrap(), 0);
    }

    #[test]
    fn storage_is_per_source_and_a_measurement_replaces_the_estimate() {
        let store = store();
        let t = track("spotify", "sp1");
        let hinted = candidate(
            "youtube",
            "vid1",
            Some(serde_json::json!({"loudnessDb": 4.0})),
        );
        let other = candidate("youtube", "vid2", None);

        let quality = serde_json::json!({"formatId":"251","codec":"opus"});
        let first = resolved_lookup(&store, &t, Some(&hinted), &quality).unwrap();
        assert_eq!(first.info().state, StreamLoudnessState::Estimated);
        assert_eq!(first.info().lufs, Some(-10.0));
        assert_eq!(first.info().estimate_origin.as_deref(), Some("YouTube"));
        assert_eq!(
            resolved_lookup(&store, &t, Some(&other), &quality)
                .unwrap()
                .info()
                .state,
            StreamLoudnessState::NotYetMeasured
        );

        let record = StreamLoudnessRecord {
            schema_version: SCHEMA_VERSION,
            analyzer_version: ANALYZER_VERSION.into(),
            provider: "youtube".into(),
            source_identity_sha256: first.identity.source_identity_sha256.clone(),
            recording_id: t.id.clone(),
            integrated_lufs: -9.8,
            true_peak_dbtp: -0.4,
            sample_rate: 48_000,
            heard_seconds: 200.0,
            duration_seconds: 210.0,
            discontinuities: 0,
            measured_at: "2026-12-13T00:00:00Z".into(),
        };
        save_record(&store, &record).unwrap();
        assert_eq!(
            lookup(&store, &t, Some(&hinted)).unwrap().info().state,
            StreamLoudnessState::Estimated
        );
        save_bound(&store, &record, Some(&first.identity)).unwrap();
        let second = resolved_lookup(&store, &t, Some(&hinted), &quality).unwrap();
        assert_eq!(second.info().state, StreamLoudnessState::Measured);
        assert_eq!(second.info().lufs, Some(-9.8));
        // The sibling source is unaffected.
        assert_eq!(
            resolved_lookup(&store, &t, Some(&other), &quality)
                .unwrap()
                .info()
                .state,
            StreamLoudnessState::NotYetMeasured
        );
        // A corrupt or foreign payload is ignored rather than trusted.
        store
            .write_analysis_cache_record(
                NAMESPACE,
                &resolved_lookup(&store, &t, Some(&other), &quality)
                    .unwrap()
                    .identity
                    .source_identity_sha256,
                &serde_json::json!({"integratedLufs": -3}),
                None,
            )
            .unwrap();
        assert_eq!(
            resolved_lookup(&store, &t, Some(&other), &quality)
                .unwrap()
                .info()
                .state,
            StreamLoudnessState::NotYetMeasured
        );
    }

    #[test]
    fn first_play_uses_the_hint_for_attenuation_only() {
        use crate::loudness::NormalizationMode;
        let store = store();
        let t = track("spotify", "sp1");
        let mut settings = LoudnessSettings::default();
        settings.mode = NormalizationMode::Track; // target -18 LUFS
                                                  // Loud master: -14 + 6 = -8 LUFS -> attenuate by 10 dB.
        let loud = candidate(
            "youtube",
            "loud",
            Some(serde_json::json!({"loudnessDb": 6.0})),
        );
        let status = lookup(&store, &t, Some(&loud)).unwrap().status(&settings);
        assert_eq!(
            status.status,
            crate::loudness_manager::LoudnessStatusKind::Applied
        );
        assert!((status.applied_gain_db + 10.0).abs() < 1e-9);
        assert_eq!(
            status.measurement_source,
            Some(MeasurementProvenance::StreamProviderHint)
        );
        assert_eq!(status.stream.unwrap().state, StreamLoudnessState::Estimated);
        // Quiet source: -14 - 8 = -22 LUFS. No peak is known, so never boost.
        let quiet = candidate(
            "youtube",
            "quiet",
            Some(serde_json::json!({"loudnessDb": -8.0})),
        );
        let status = lookup(&store, &t, Some(&quiet)).unwrap().status(&settings);
        assert_eq!(status.applied_gain_db, 0.0);
        // No hint and no measurement: unity, explained, and still reported.
        let none = candidate("youtube", "none", None);
        let status = lookup(&store, &t, Some(&none)).unwrap().status(&settings);
        assert_eq!(
            status.status,
            crate::loudness_manager::LoudnessStatusKind::Unavailable
        );
        assert_eq!(status.applied_gain_db, 0.0);
        assert_eq!(
            status.stream.unwrap().state,
            StreamLoudnessState::NotYetMeasured
        );
        // Mode Off changes nothing audible but Track info still has the state.
        settings.mode = NormalizationMode::Off;
        let status = lookup(&store, &t, Some(&loud)).unwrap().status(&settings);
        assert_eq!(status.applied_gain_db, 0.0);
        assert_eq!(status.stream.unwrap().state, StreamLoudnessState::Estimated);
    }

    #[test]
    fn a_stored_measurement_applies_with_its_true_peak_limit() {
        use crate::loudness::NormalizationMode;
        let store = store();
        let t = track("spotify", "sp1");
        let c = candidate("youtube", "quietish", None);
        let quality = serde_json::json!({"formatId":"251","codec":"opus"});
        let identity = resolved_identity(&t, Some(&c), &quality).unwrap();
        let record = |lufs: f64, peak: f64| StreamLoudnessRecord {
            schema_version: SCHEMA_VERSION,
            analyzer_version: ANALYZER_VERSION.into(),
            provider: identity.provider.clone(),
            source_identity_sha256: identity.source_identity_sha256.clone(),
            recording_id: t.id.clone(),
            integrated_lufs: lufs,
            true_peak_dbtp: peak,
            sample_rate: 48_000,
            heard_seconds: 200.0,
            duration_seconds: 200.0,
            discontinuities: 0,
            measured_at: "2026-12-13T00:00:00Z".into(),
        };
        let mut settings = LoudnessSettings::default();
        settings.mode = NormalizationMode::Track;
        save_bound(&store, &record(-22.0, -6.0), Some(&identity)).unwrap();
        let status = resolved_lookup(&store, &t, Some(&c), &quality)
            .unwrap()
            .status(&settings);
        assert!(
            (status.applied_gain_db - 4.0).abs() < 1e-9,
            "{}",
            status.applied_gain_db
        );
        assert_eq!(
            status.measurement_source,
            Some(MeasurementProvenance::StreamObserved)
        );
        // Close to full scale: headroom (-1 dBTP ceiling) caps the boost.
        save_bound(&store, &record(-24.0, -3.5), Some(&identity)).unwrap();
        let status = resolved_lookup(&store, &t, Some(&c), &quality)
            .unwrap()
            .status(&settings);
        assert!(
            (status.applied_gain_db - 2.5).abs() < 1e-9,
            "{}",
            status.applied_gain_db
        );
    }

    #[test]
    fn browser_gain_uses_stored_values_only_and_ignores_the_mode_switch() {
        let store = store();
        let t = track("spotify", "sp1");
        let hinted = candidate(
            "youtube",
            "vid1",
            Some(serde_json::json!({"loudnessDb": 6.0})),
        );
        // Settings default to Off; the browser still gets the stored/hinted gain.
        let gain = browser_gain_db(&store, &t, Some(&hinted)).unwrap();
        assert!((gain + 10.0).abs() < 1e-9);
        assert_eq!(
            browser_gain_db(&store, &t, Some(&candidate("youtube", "x", None))),
            None
        );
    }

    #[test]
    fn the_gain_plan_carries_the_stream_state_to_the_output_unchanged() {
        use crate::loudness::NormalizationMode;
        use crate::loudness_manager::NativeNormalizationGainPlan;
        let store = store();
        let t = track("spotify", "sp1");
        let loud = candidate(
            "youtube",
            "loud",
            Some(serde_json::json!({"loudnessDb": 6.0})),
        );
        let mut settings = LoudnessSettings::default();
        settings.mode = NormalizationMode::Track;
        let status = lookup(&store, &t, Some(&loud)).unwrap().status(&settings);
        let plan = NativeNormalizationGainPlan::fixed(status.clone());
        assert_eq!(plan.select(2), status);
        assert_eq!(plan.pending_status().stream, status.stream);
        // The stored measurement arrives after the plan was made: the plan the
        // output holds is a value, so the level it applies cannot move.
        let quality = serde_json::json!({"formatId":"251","codec":"opus"});
        let identity = resolved_identity(&t, Some(&loud), &quality).unwrap();
        save_bound(
            &store,
            &StreamLoudnessRecord {
                schema_version: SCHEMA_VERSION,
                analyzer_version: ANALYZER_VERSION.into(),
                provider: identity.provider.clone(),
                source_identity_sha256: identity.source_identity_sha256.clone(),
                recording_id: t.id.clone(),
                integrated_lufs: -12.0,
                true_peak_dbtp: -1.0,
                sample_rate: 48_000,
                heard_seconds: 200.0,
                duration_seconds: 200.0,
                discontinuities: 0,
                measured_at: "2026-12-13T00:00:00Z".into(),
            },
            Some(&identity),
        )
        .unwrap();
        assert_eq!(plan.select(2).applied_gain_db, -10.0);
        let next = resolved_lookup(&store, &t, Some(&loud), &quality)
            .unwrap()
            .status(&settings);
        assert!(
            (next.applied_gain_db + 6.0).abs() < 1e-9,
            "{}",
            next.applied_gain_db
        );
    }

    #[test]
    fn hints_are_validated() {
        let ok = candidate(
            "youtube",
            "a",
            Some(serde_json::json!({"loudnessDb": -3.5})),
        );
        assert_eq!(hint_from_candidate(&ok).unwrap().lufs, -17.5);
        let absolute = candidate(
            "youtube",
            "a",
            Some(serde_json::json!({"perceptualLoudnessDb": -9.0})),
        );
        assert_eq!(hint_from_candidate(&absolute).unwrap().lufs, -9.0);
        for bad in [
            serde_json::json!({"loudnessDb": 40.0}),
            serde_json::json!({"loudnessDb": "x"}),
            serde_json::json!({}),
        ] {
            assert!(hint_from_candidate(&candidate("youtube", "a", Some(bad))).is_none());
        }
    }
}
