//! Pure whole-track analysis model, validation and application (no runtime/IO orchestration).

use crate::models::Track;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const SCHEMA_VERSION: u32 = 1;
pub const ANALYZER_VERSION: &str =
    "burrata-whole-track-analysis-v1-bpm-v4-keyfinder-2.2.8-percussion-v1-all-frames-beat-level-v1";
/// Raise together with [`ANALYZER_VERSION`] when saved beat grids become obsolete:
/// between devices, results of a newer method replace older ones.
pub const BEAT_METHOD: u32 = 1;
pub const BPM_PCM_RATE: u32 = 8_000;
pub const KEY_PCM_RATE: u32 = 22_050;
pub const MAX_TRACK_SECONDS: f64 = 900.0;
pub const ROUNDED_DURATION_TOLERANCE_SECONDS: f64 = 1.0;
/// Number of recent records kept in memory. Durable retention is managed by
/// the SQLite analysis cache and is intentionally independent of this hot set.
pub const MAX_CACHE_RECORDS: usize = 128;
pub const STREAM_WAVEFORM_BINS: usize = 512;
pub const STREAM_WAVEFORM_ANALYZER_VERSION: &str = "stream-waveform-rms-512-v2";
pub const ASSET_ANALYSIS_VERSION: &str =
    "burrata-selected-asset-whole-track-v1-bpm-v4-keyfinder-2.2.8-percussion-v1-all-frames-beat-level-v1";
pub const MAX_ASSET_BYTES: u64 = 8 * 1024 * 1024 * 1024;

/// Resolver metadata that identifies the selected encoded audio variant.
/// Signed URLs and request headers are deliberately not representable here.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StreamAudioVariant {
    pub format_id: Option<String>,
    pub codec: Option<String>,
    pub mime_type: Option<String>,
    pub bitrate_kbps: Option<f64>,
    pub expected_content_length: Option<u64>,
    pub contains_video: Option<bool>,
}

impl StreamAudioVariant {
    /// Stable variants need the resolver's format identifier and at least one
    /// codec/container discriminator. Length, when known, distinguishes a
    /// replaced encoding; bitrate is excluded because resolver values can be
    /// rounded or estimated.
    pub fn identity_sha256(&self) -> Option<String> {
        let expected_content_length = match self.expected_content_length {
            Some(length) if length > 0 && length <= 9_007_199_254_740_991 => {
                Some(length.to_string())
            }
            Some(_) => return None,
            None => None,
        };
        let format_id = normalized_variant_token(self.format_id.as_deref()?, 96)?;
        let codec = self
            .codec
            .as_deref()
            .and_then(|value| normalized_variant_token(value, 96));
        let mime_type = self
            .mime_type
            .as_deref()
            .and_then(|value| normalized_mime_type(value));
        if codec.is_none() && mime_type.is_none() {
            return None;
        }
        let identity = format!(
            "burrata-stream-audio-variant-v1\nformat={format_id}\ncodec={}\nmime={}\nvideo={}\nlength={}",
            codec.as_deref().unwrap_or(""),
            mime_type.as_deref().unwrap_or(""),
            self.contains_video.map_or("unknown", |value| if value { "yes" } else { "no" }),
            expected_content_length.unwrap_or_default(),
        );
        Some(hex_sha256(identity.as_bytes()))
    }

    pub fn from_resolver_quality(value: &Value) -> Option<Self> {
        let variant = Self {
            format_id: value
                .get("formatId")
                .and_then(Value::as_str)
                .map(str::to_owned),
            codec: value
                .get("codec")
                .and_then(Value::as_str)
                .map(str::to_owned),
            mime_type: value
                .get("mimeType")
                .and_then(Value::as_str)
                .map(str::to_owned),
            bitrate_kbps: value.get("bitrateKbps").and_then(Value::as_f64),
            expected_content_length: value.get("expectedContentLength").and_then(Value::as_u64),
            contains_video: value.get("formatHasVideo").and_then(Value::as_bool),
        };
        variant.identity_sha256().map(|_| variant)
    }
}

pub fn normalized_variant_token(value: &str, max_len: usize) -> Option<String> {
    let normalized = value.trim().to_ascii_lowercase();
    if normalized.is_empty()
        || normalized.len() > max_len
        || !normalized
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'+'))
    {
        return None;
    }
    Some(normalized)
}

pub fn normalized_mime_type(value: &str) -> Option<String> {
    let normalized = value.trim().to_ascii_lowercase();
    if normalized.is_empty()
        || normalized.len() > 128
        || !normalized.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'.' | b'_' | b'-' | b'+')
        })
        || !normalized.contains('/')
    {
        return None;
    }
    Some(normalized)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum AnalysisResource {
    RegisteredAsset {
        #[serde(rename = "assetId", alias = "asset_id")]
        asset_id: String,
        #[serde(rename = "recordingId", alias = "recording_id")]
        recording_id: String,
        #[serde(rename = "fileHash", alias = "file_hash")]
        file_hash: String,
    },
    Stream {
        #[serde(rename = "recordingId", alias = "recording_id")]
        recording_id: String,
        provider: String,
        #[serde(rename = "sourceIdentitySha256", alias = "source_identity_sha256")]
        source_identity_sha256: String,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            rename = "audioVariantSha256",
            alias = "audio_variant_sha256"
        )]
        audio_variant_sha256: Option<String>,
        /// The audio was played by a match that proves nothing about the recording. Its measurements
        /// serve this session only: never stored, never applied to the saved song.
        #[serde(
            default,
            skip_serializing_if = "std::ops::Not::not",
            rename = "playbackOnly",
            alias = "playback_only"
        )]
        playback_only: bool,
    },
}

impl AnalysisResource {
    pub fn recording_id(&self) -> &str {
        match self {
            Self::RegisteredAsset { recording_id, .. } | Self::Stream { recording_id, .. } => {
                recording_id
            }
        }
    }

    /// Raw stream URLs and credentials are not accepted or serialized.
    pub fn cache_identity(&self) -> Result<String, AnalysisError> {
        match self {
            Self::RegisteredAsset {
                asset_id,
                recording_id,
                file_hash,
            } if asset_id.is_empty() || recording_id.is_empty() || !valid_sha256(file_hash) => {
                return Err(AnalysisError::InvalidResource)
            }
            Self::Stream {
                recording_id,
                provider,
                source_identity_sha256,
                audio_variant_sha256,
                ..
            } if recording_id.is_empty()
                || !valid_token(provider, 64)
                || !valid_sha256(source_identity_sha256)
                || audio_variant_sha256
                    .as_deref()
                    .is_some_and(|value| !valid_sha256(value)) =>
            {
                return Err(AnalysisError::InvalidResource)
            }
            _ => {}
        }
        let identity = match self {
            Self::RegisteredAsset { .. } => {
                serde_json::to_vec(self).map_err(|_| AnalysisError::InvalidResource)?
            }
            Self::Stream {
                recording_id,
                provider,
                source_identity_sha256,
                playback_only,
                ..
            } => format!(
                "burrata-stream-recording-analysis-v1\n{}\n{}\n{}{}",
                recording_id,
                provider.to_ascii_lowercase(),
                source_identity_sha256.to_ascii_lowercase(),
                if *playback_only {
                    "\nplayback-only"
                } else {
                    ""
                }
            )
            .into_bytes(),
        };
        Ok(hex_sha256(&identity))
    }

    /// The same name means the same samples: a file by its content, a media-server
    /// song (its ID names one file), any other stream only with its encoding. Two
    /// encodings of one source can start at different moments.
    pub fn names_exact_audio(&self) -> bool {
        match self {
            Self::RegisteredAsset { .. } => true,
            Self::Stream { provider, .. } => {
                !self.is_playback_only()
                    && (self.has_stable_audio_variant() || provider_names_files(provider))
            }
        }
    }

    /// Names exact audio alike on every device; None where it is not certain.
    /// No local row ID is part of it.
    pub fn shared_beat_key(&self) -> Option<String> {
        self.cache_identity().ok()?;
        if !self.names_exact_audio() {
            return None;
        }
        let identity = match self {
            Self::RegisteredAsset { file_hash, .. } => file_beat_identity(file_hash),
            Self::Stream {
                provider,
                source_identity_sha256,
                audio_variant_sha256,
                ..
            } => format!(
                "burrata-beats-v1\nstream\n{provider}\n{source_identity_sha256}\n{}",
                audio_variant_sha256
                    .as_deref()
                    .filter(|_| !provider_names_files(provider))
                    .unwrap_or("-")
            ),
        };
        Some(short_key(&identity))
    }

    pub fn has_stable_audio_variant(&self) -> bool {
        matches!(
            self,
            Self::Stream {
                audio_variant_sha256: Some(_),
                ..
            }
        )
    }

    pub fn is_playback_only(&self) -> bool {
        matches!(
            self,
            Self::Stream {
                playback_only: true,
                ..
            }
        )
    }

    /// Whether a saved, verified mapping has to connect this source to `track` before its
    /// measurements may be saved. Without one, only the recording's own upload counts, and
    /// providers that never get a mapping.
    pub fn needs_verified_mapping(&self, track: &Track) -> bool {
        let Self::Stream {
            provider,
            source_identity_sha256,
            ..
        } = self
        else {
            return false;
        };
        let own = *provider == track.provider
            && [
                track.provider_id.clone(),
                format!("{provider}:{}", track.provider_id),
            ]
            .iter()
            .any(|id| {
                stream_source_identity_digest(provider, id)
                    .is_ok_and(|digest| digest == *source_identity_sha256)
            });
        !own && matches!(provider.as_str(), "youtube" | "soundcloud")
    }

    pub fn with_stream_audio_variant(mut self, variant: Option<&StreamAudioVariant>) -> Self {
        if let Self::Stream {
            audio_variant_sha256,
            ..
        } = &mut self
        {
            *audio_variant_sha256 = variant.and_then(StreamAudioVariant::identity_sha256);
        }
        self
    }
}

/// Song IDs of these servers belong to one stored file.
pub fn provider_names_files(provider: &str) -> bool {
    matches!(provider, "jellyfin" | "subsonic")
}

fn file_beat_identity(file_hash: &str) -> String {
    format!("burrata-beats-v1\nfile\n{file_hash}")
}

fn short_key(identity: &str) -> String {
    let mut key = hex_sha256(identity.to_ascii_lowercase().as_bytes());
    key.truncate(32);
    key
}

/// [`AnalysisResource::shared_beat_key`] of a file with these bytes.
pub fn file_beat_key(file_hash: &str) -> Option<String> {
    valid_sha256(file_hash).then(|| short_key(&file_beat_identity(file_hash)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AnalysisMetric {
    Bpm,
    Key,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeasurementOrigin {
    pub synced: bool,
    pub measured_at: String,
    pub method: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BpmMeasurement {
    /// Absent for a fresh detection made at the enclosing record's date.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<MeasurementOrigin>,
    pub bpm: f64,
    /// Normalized onset autocorrelation strength; not a calibrated probability.
    pub confidence: f64,
    /// The detector's near-tied half/double-time alternative is retained.
    pub related_tempo_alternative_bpm: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyMeasurement {
    /// Absent for a fresh detection made at the enclosing record's date.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<MeasurementOrigin>,
    pub key: String,
    pub confidence: f64,
    pub whole_track_key: String,
    pub window_keys: Vec<Option<String>>,
    pub agreement_count: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WholeTrackAnalysis {
    pub schema_version: u32,
    pub analyzer_version: String,
    pub resource: AnalysisResource,
    pub duration_seconds: f64,
    pub scope: String,
    pub coverage: f64,
    pub measured_at: String,
    pub bpm: Option<BpmMeasurement>,
    pub key: Option<KeyMeasurement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waveform: Option<StreamWaveform>,
    /// Beat grid of this audio content (same compact shape as a library track's `bpmAnalysis.beatGrid`). Absent in records written before
    /// the grid existed and for audio without a confident beat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beat_grid: Option<BeatGridMeasurement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeatGridSection {
    pub start_ms: f64,
    pub bpm: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeatGridMeasurement {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    pub version: u32,
    pub first_beat_ms: f64,
    pub beats_per_bar: u8,
    pub downbeat_offset_ms: Option<f64>,
    pub downbeat_confidence: f64,
    pub beat_count: usize,
    pub sections: Vec<BeatGridSection>,
    /// Per-beat storage: whole-millisecond gaps between consecutive (cleaned) beats, starting at `first_beat_ms`. Empty in records written
    /// before per-beat storage; readers then fall back to `sections`. Follows tempo drift that constant or sectioned grids cannot.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub beat_deltas_ms: Vec<u32>,
    /// What the zoomed view draws between the lines. Part of the grid, so it is on the
    /// same clock and goes wherever the beats go, except to other devices (its size).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub levels: Option<BeatLevels>,
}

/// Loudness of a whole song with its attacks emphasised, 45 values a second, one
/// character each (about 11 KB for four minutes).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeatLevels {
    /// Where the first value starts.
    pub start_ms: f64,
    /// `#` is silence, `[` the maximum: printable, and nothing JSON has to escape.
    pub values: String,
}

impl BeatLevels {
    pub const PER_SECOND: usize = 45;
    const FIRST: u8 = b'#';
    const MAX: u8 = 56;

    /// `level` is 0 to 1.
    pub fn encode(level: f32) -> char {
        (Self::FIRST + (level.clamp(0., 1.) * f32::from(Self::MAX)).round() as u8) as char
    }

    fn is_valid(&self, duration_seconds: f64) -> bool {
        (0.0..=1000.0).contains(&self.start_ms)
            && self.values.len() as f64 <= (duration_seconds + 2.) * Self::PER_SECOND as f64
            && self
                .values
                .bytes()
                .all(|b| (Self::FIRST..=Self::FIRST + Self::MAX).contains(&b))
    }
}

impl BeatGridMeasurement {
    pub const MODEL: &'static str = "beat-this-small0";
    pub fn accurate(&self) -> bool {
        self.model_frames().is_some()
    }
    pub fn model_frames(&self) -> Option<usize> {
        if self.method.as_deref() != Some(Self::MODEL) {
            return None;
        }
        match self.version {
            2 => Some(600),
            3 => Some(1000),
            4 => Some(1500),
            _ => None,
        }
    }
    pub fn validate(&self, duration_seconds: f64) -> Result<(), AnalysisError> {
        if self
            .levels
            .as_ref()
            .is_some_and(|l| !l.is_valid(duration_seconds))
        {
            return Err(AnalysisError::InvalidMeasurement);
        }
        let ms_ok = |v: f64| v.is_finite() && v >= 0.0 && v <= duration_seconds * 1000.0 + 1000.0;
        if self.accurate() {
            // Empty is a completed analysis with no reliable pulse.
            if !ms_ok(self.first_beat_ms)
                || self.beat_deltas_ms.len() != self.beat_count.saturating_sub(1)
                || self.beat_deltas_ms.contains(&0)
                || !ms_ok(
                    self.first_beat_ms + self.beat_deltas_ms.iter().map(|&x| x as f64).sum::<f64>(),
                )
                || self.beats_per_bar != 4
                || self.downbeat_offset_ms.is_some()
                || self.downbeat_confidence != 0.
                || !self.sections.is_empty()
            {
                return Err(AnalysisError::InvalidMeasurement);
            }
            return Ok(());
        }
        if self.version != 1
            || !ms_ok(self.first_beat_ms)
            || !(2..=12).contains(&self.beats_per_bar)
            || self.downbeat_offset_ms.is_some_and(|v| !ms_ok(v))
            || !self.downbeat_confidence.is_finite()
            || !(0.0..=1.0).contains(&self.downbeat_confidence)
            || self.beat_count == 0
            || (!self.beat_deltas_ms.is_empty()
                && (self.beat_deltas_ms.len() + 1 != self.beat_count
                    || self
                        .beat_deltas_ms
                        .iter()
                        .any(|d| !(150..=3000).contains(d))))
            || self.sections.is_empty()
            || self.sections.iter().any(|s| {
                !ms_ok(s.start_ms) || !s.bpm.is_finite() || !(30.0..=300.0).contains(&s.bpm)
            })
        {
            return Err(AnalysisError::InvalidMeasurement);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamWaveformBin {
    pub min: f32,
    pub max: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rms: Option<f32>,
}

/// Bounded full-track peak envelope produced alongside BPM/key in the same
/// decode pass. It contains peak and level summaries only, never retained PCM.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamWaveform {
    pub analyzer_version: String,
    pub bin_count: usize,
    pub duration_seconds: f64,
    pub bins: Vec<StreamWaveformBin>,
    pub scope: String,
    pub complete: bool,
    pub measured_at: String,
}

impl StreamWaveform {
    pub fn validate(&self, analysis_duration_seconds: f64) -> Result<(), AnalysisError> {
        if !matches!(
            self.analyzer_version.as_str(),
            STREAM_WAVEFORM_ANALYZER_VERSION | "stream-waveform-peak-512-v1"
        ) || self.bin_count != STREAM_WAVEFORM_BINS
            || self.bins.len() != STREAM_WAVEFORM_BINS
            || !self.duration_seconds.is_finite()
            || (self.duration_seconds - analysis_duration_seconds).abs()
                > 0.05_f64.max(analysis_duration_seconds * 0.001)
            || self.scope != "wholeTrack"
            || !self.complete
            || self.measured_at.is_empty()
            || self.bins.iter().any(|bin| {
                !bin.min.is_finite()
                    || !bin.max.is_finite()
                    || bin.min < -1.0
                    || bin.max > 1.0
                    || bin.min > bin.max
                    || bin.rms.is_some_and(|r| !(0.0..=1.0).contains(&r))
                    || (self.analyzer_version == STREAM_WAVEFORM_ANALYZER_VERSION
                        && bin.rms.is_none())
            })
        {
            return Err(AnalysisError::InvalidMeasurement);
        }
        Ok(())
    }
}

impl WholeTrackAnalysis {
    pub fn validate(&self) -> Result<(), AnalysisError> {
        if self.schema_version != SCHEMA_VERSION
            || self.analyzer_version != ANALYZER_VERSION
            || self.scope != "wholeTrack"
            || !self.duration_seconds.is_finite()
            || !(8.0..=MAX_TRACK_SECONDS).contains(&self.duration_seconds)
            || !self.coverage.is_finite()
            || !(0.99..=1.001).contains(&self.coverage)
            || self.measured_at.is_empty()
            || (self.bpm.is_none()
                && self.key.is_none()
                && self.waveform.is_none()
                && self.beat_grid.is_none())
        {
            return Err(AnalysisError::InvalidMeasurement);
        }
        self.resource.cache_identity()?;
        if let Some(bpm) = &self.bpm {
            validate_bpm(bpm)?;
        }
        if let Some(key) = &self.key {
            validate_key(key)?;
        }
        if let Some(waveform) = &self.waveform {
            waveform.validate(self.duration_seconds)?;
        }
        if let Some(grid) = &self.beat_grid {
            grid.validate(self.duration_seconds)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FieldPolicy {
    FillMissing,
    Replace,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyAnalysisSelection {
    pub fields: BTreeSet<AnalysisMetric>,
    /// Replace is an explicit per-field overwrite choice shown in preview.
    pub policies: BTreeMap<AnalysisMetric, FieldPolicy>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnalysisError {
    InvalidResource,
    InvalidMeasurement,
    WrongRecording,
    IncompleteCapture,
    DiscontinuousCapture,
    UnsupportedDuration,
    UnsupportedFormat,
    CaptureNotStartedAtTrackBeginning,
    NotRegisteredAsset,
    ResourceChanged,
    FileTooLarge,
    Cancelled,
    DecodeFailed(String),
}

impl std::fmt::Display for AnalysisError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidResource => f.write_str("Analysis resource identity is invalid"),
            Self::InvalidMeasurement => f.write_str("Analysis result is invalid"),
            Self::WrongRecording => f.write_str("Analysis belongs to a different recording"),
            Self::IncompleteCapture => f.write_str("Playback did not cover the complete track"),
            Self::DiscontinuousCapture => {
                f.write_str("Playback PCM has a gap, seek, or source change")
            }
            Self::UnsupportedDuration => {
                f.write_str("Whole-track analysis supports 8 second to 15 minute tracks")
            }
            Self::UnsupportedFormat => f.write_str("PCM format is not supported"),
            Self::CaptureNotStartedAtTrackBeginning => {
                f.write_str("Start analysis from the beginning of the track")
            }
            Self::NotRegisteredAsset => {
                f.write_str("Analysis requires a selected registered local asset")
            }
            Self::ResourceChanged => {
                f.write_str("Audio changed during analysis; the result was discarded")
            }
            Self::FileTooLarge => f.write_str("Audio file exceeds the 8 GB analysis limit"),
            Self::Cancelled => f.write_str("Analysis was cancelled"),
            Self::DecodeFailed(message) => f.write_str(message),
        }
    }
}
impl std::error::Error for AnalysisError {}

/// Apply only reviewed fields. FillMissing protects all non-null imported or
/// manual values. Replace changes only the field explicitly selected by the
/// user and keeps a bounded copy of the replaced value in provenance.
pub fn apply_analysis(
    track: &Track,
    analysis: &WholeTrackAnalysis,
    selection: &ApplyAnalysisSelection,
) -> Result<Track, AnalysisError> {
    analysis.validate()?;
    if track.id != analysis.resource.recording_id() {
        return Err(AnalysisError::WrongRecording);
    }
    let mut next = track.clone();
    if !next.provenance.is_object() {
        next.provenance = json!({});
    }
    let source = match &analysis.resource {
        AnalysisResource::RegisteredAsset { .. } => "decodedFilePcm",
        AnalysisResource::Stream { .. } => "decodedPlaybackPcm",
    };
    for metric in &selection.fields {
        let policy = selection
            .policies
            .get(metric)
            .copied()
            .unwrap_or(FieldPolicy::FillMissing);
        match metric {
            AnalysisMetric::Bpm => {
                let Some(value) = &analysis.bpm else { continue };
                let current = next.bpm;
                let manual = next.provenance["manualFields"]["bpm"] == true;
                if (current.is_some() || manual) && policy != FieldPolicy::Replace {
                    continue;
                }
                if policy == FieldPolicy::Replace && (current.is_some() || manual) {
                    preserve_replaced_value(&mut next, "bpm", current.map(Value::from));
                }
                next.bpm = Some(value.bpm);
                next.provenance["bpmAnalysis"] = json!({
                    "source":if value.provenance.as_ref().is_some_and(|p| p.synced) { "device-sync" } else { source }, "resourceIdentity":analysis.resource.cache_identity().map_err(|_| AnalysisError::InvalidResource)?,
                    "scope":"wholeTrack", "durationSeconds":analysis.duration_seconds, "coverage":analysis.coverage,
                    "analyzerVersion":analysis.analyzer_version, "measuredAt":value.provenance.as_ref().map_or(&analysis.measured_at, |p| &p.measured_at),
                    "confidence":value.confidence, "confidenceMeaning":"normalized onset autocorrelation; not calibrated",
                    "relatedTempoAlternativeBpm":value.related_tempo_alternative_bpm
                });
            }
            AnalysisMetric::Key => {
                let Some(value) = &analysis.key else { continue };
                let current = next.key.clone();
                let manual = next.provenance["manualFields"]["key"] == true;
                if (current.is_some() || manual) && policy != FieldPolicy::Replace {
                    continue;
                }
                if policy == FieldPolicy::Replace && (current.is_some() || manual) {
                    preserve_replaced_value(&mut next, "key", current.map(Value::String));
                }
                next.key = Some(value.key.clone());
                next.provenance["keyAnalysis"] = json!({
                    "source":if value.provenance.as_ref().is_some_and(|p| p.synced) { "device-sync" } else { source }, "resourceIdentity":analysis.resource.cache_identity().map_err(|_| AnalysisError::InvalidResource)?,
                    "scope":"wholeTrack", "durationSeconds":analysis.duration_seconds, "coverage":analysis.coverage,
                    "analyzerVersion":analysis.analyzer_version, "measuredAt":value.provenance.as_ref().map_or(&analysis.measured_at, |p| &p.measured_at),
                    "confidence":value.confidence, "confidenceMeaning":"fraction of five windows agreeing with whole-track classifier; not calibrated",
                    "wholeTrackKey":value.whole_track_key, "windowKeys":value.window_keys, "agreementCount":value.agreement_count
                });
            }
        }
    }
    Ok(next)
}

pub fn preserve_replaced_value(track: &mut Track, field: &str, value: Option<Value>) {
    if !track.provenance["analysisReplacements"].is_array() {
        track.provenance["analysisReplacements"] = json!([]);
    }
    let replacements = track.provenance["analysisReplacements"]
        .as_array_mut()
        .unwrap();
    replacements
        .push(json!({"field":field,"previousValue":value,"source":"explicitUserOverwrite"}));
    if replacements.len() > 32 {
        replacements.remove(0);
    }
    if let Some(manual) = track
        .provenance
        .get_mut("manualFields")
        .and_then(Value::as_object_mut)
    {
        manual.remove(field);
    }
}

/// Stable source ID hash. Callers pass a durable provider recording ID, never
/// a media URL, headers, cookies, or other signed resource data.
pub fn stream_source_identity_digest(
    provider: &str,
    provider_track_id: &str,
) -> Result<String, AnalysisError> {
    if !valid_token(provider, 64)
        || provider_track_id.trim().is_empty()
        || provider_track_id.len() > 512
    {
        return Err(AnalysisError::InvalidResource);
    }
    Ok(hex_sha256(
        format!("{provider}\n{}", provider_track_id.trim()).as_bytes(),
    ))
}

pub fn validate_bpm(value: &BpmMeasurement) -> Result<(), AnalysisError> {
    if !value.bpm.is_finite()
        || !(60.0..=200.0).contains(&value.bpm)
        || !value.confidence.is_finite()
        || !(0.0..=1.0).contains(&value.confidence)
        || value
            .related_tempo_alternative_bpm
            .is_some_and(|bpm| !bpm.is_finite() || !(60.0..=200.0).contains(&bpm))
    {
        return Err(AnalysisError::InvalidMeasurement);
    }
    Ok(())
}

pub fn validate_key(value: &KeyMeasurement) -> Result<(), AnalysisError> {
    const KEYS: [&str; 24] = [
        "A", "Am", "Bb", "Bbm", "B", "Bm", "C", "Cm", "Db", "Dbm", "D", "Dm", "Eb", "Ebm", "E",
        "Em", "F", "Fm", "Gb", "Gbm", "G", "Gm", "Ab", "Abm",
    ];
    if !KEYS.contains(&value.key.as_str())
        || !KEYS.contains(&value.whole_track_key.as_str())
        || value.window_keys.len() != 5
        || value
            .window_keys
            .iter()
            .flatten()
            .any(|key| !KEYS.contains(&key.as_str()))
        || !value.confidence.is_finite()
        || !(0.4..=1.0).contains(&value.confidence)
        || !(2..=5).contains(&value.agreement_count)
        || (f64::from(value.agreement_count) / 5.0 - value.confidence).abs() > 0.001
    {
        return Err(AnalysisError::InvalidMeasurement);
    }
    Ok(())
}

pub fn valid_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}
pub fn valid_token(value: &str, limit: usize) -> bool {
    !value.is_empty()
        && value.len() <= limit
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-.:".contains(&byte))
}
pub fn hex_sha256(bytes: &[u8]) -> String {
    let mut digest = Sha256::new();
    digest.update(bytes);
    format!("{:x}", digest.finalize())
}

pub fn canonical_analysis_identity(
    track: &Track,
    resource: &AnalysisResource,
) -> Result<String, String> {
    let payload = serde_json::json!({
        "recordingId": track.id,
        "provider": track.provider,
        "providerId": track.provider_id,
        "title": track.title,
        "artist": track.artist,
        "version": track.version,
        "sourceUrl": track.source_url,
        "playbackRange": track.playback_range,
        "resourceIdentity": resource.cache_identity().map_err(|_| "Invalid source identity")?,
    });
    let bytes = serde_json::to_vec(&payload).map_err(|_| "Could not hash the selected source")?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}
