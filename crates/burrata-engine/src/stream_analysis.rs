//! Local-only whole-track BPM/key analysis for consumed playback PCM.
//! This module never fetches streams, writes audio tags, or mutates saved tracks.

use burrata_core::models::Track;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
};

pub(crate) use crate::stream_levels::LevelStats;
pub use burrata_core::analysis_model::*;

/// Analyze one explicitly selected registered local asset. This writes only a
/// hash/version-bound analysis cache record; it never edits audio tags or Track
/// metadata. The cancellation watch drops FFmpeg children through kill-on-drop.
pub async fn analyze_registered_asset(
    store: std::sync::Arc<burrata_store::storage::Store>,
    asset_id: &str,
    fields: &BTreeSet<AnalysisMetric>,
    cancel: &mut tokio::sync::watch::Receiver<bool>,
) -> Result<WholeTrackAnalysis, AnalysisError> {
    if fields.is_empty() {
        return Err(AnalysisError::InvalidMeasurement);
    }
    if *cancel.borrow() {
        return Err(AnalysisError::Cancelled);
    }
    let asset = store
        .get_asset_by_id(asset_id)
        .map_err(|e| AnalysisError::DecodeFailed(e.to_string()))?
        .ok_or(AnalysisError::NotRegisteredAsset)?;
    if asset.track.id != asset.recording_id || asset.track.playback_range.is_some() {
        return Err(AnalysisError::InvalidResource);
    }
    let path = verified_asset_path(&asset.path)?;
    if std::fs::metadata(&path)
        .map_err(|_| AnalysisError::NotRegisteredAsset)?
        .len()
        > MAX_ASSET_BYTES
    {
        return Err(AnalysisError::FileTooLarge);
    }
    let duration = asset
        .duration_seconds
        .filter(|value| value.is_finite())
        .ok_or(AnalysisError::UnsupportedDuration)?;
    if !(8.0..=MAX_TRACK_SECONDS).contains(&duration) {
        return Err(AnalysisError::UnsupportedDuration);
    }
    let before = hash_file_cancellable(&path, cancel).await?;
    if before != asset.hash {
        return Err(AnalysisError::ResourceChanged);
    }
    let clock = store
        .file_beat_clock(&asset.hash)
        .map_err(AnalysisError::DecodeFailed)?;
    let cached = read_asset_cache(&store, &asset.id, &asset.hash)?;
    let cached_has_requested = cached.as_ref().is_some_and(|record| {
        (!fields.contains(&AnalysisMetric::Bpm) || record.bpm.is_some())
            && (!fields.contains(&AnalysisMetric::Key) || record.key.is_some())
    });
    if cached_has_requested {
        return Ok(cached.expect("checked cached asset analysis"));
    }

    let settings = store
        .settings()
        .map_err(|e| AnalysisError::DecodeFailed(e.to_string()))?;
    let bpm = if fields.contains(&AnalysisMetric::Bpm)
        && cached.as_ref().is_none_or(|record| record.bpm.is_none())
    {
        Some(
            detect_with_cancel(
                cancel,
                burrata_providers::media::detect_bpm(&path, &settings),
            )
            .await?,
        )
    } else {
        None
    };
    let key = if fields.contains(&AnalysisMetric::Key)
        && cached.as_ref().is_none_or(|record| record.key.is_none())
    {
        Some(
            detect_with_cancel(
                cancel,
                burrata_providers::media::detect_key(
                    &path,
                    &settings,
                    crate::key_analyzer::native(),
                ),
            )
            .await?,
        )
    } else {
        None
    };
    if *cancel.borrow() {
        return Err(AnalysisError::Cancelled);
    }
    let after = hash_file_cancellable(&path, cancel).await?;
    if after != asset.hash || after != before {
        return Err(AnalysisError::ResourceChanged);
    }

    let mut cached = cached;
    if let Some(old) = &mut cached {
        let origin = MeasurementOrigin {
            synced: false,
            measured_at: old.measured_at.clone(),
            method: 1,
        };
        if let Some(b) = &mut old.bpm {
            b.provenance.get_or_insert(origin.clone());
        }
        if let Some(k) = &mut old.key {
            k.provenance.get_or_insert(origin);
        }
    }
    let record = WholeTrackAnalysis {
        schema_version: SCHEMA_VERSION,
        analyzer_version: ANALYZER_VERSION.into(),
        resource: AnalysisResource::RegisteredAsset {
            asset_id: asset.id.clone(),
            recording_id: asset.recording_id.clone(),
            file_hash: asset.hash.clone(),
        },
        duration_seconds: duration,
        scope: "wholeTrack".into(),
        coverage: 1.0,
        measured_at: chrono::Utc::now().to_rfc3339(),
        bpm: bpm
            .flatten()
            .map(|value| BpmMeasurement {
                provenance: None,
                bpm: value.bpm,
                confidence: value.confidence,
                related_tempo_alternative_bpm: value.related_tempo_bpm,
            })
            .or_else(|| cached.as_ref().and_then(|record| record.bpm.clone())),
        key: key
            .flatten()
            .map(|value| KeyMeasurement {
                provenance: None,
                key: value.key,
                confidence: value.confidence,
                whole_track_key: value.whole_track_key,
                agreement_count: (value.confidence * 5.0).round() as u8,
                window_keys: value.window_keys,
            })
            .or_else(|| cached.as_ref().and_then(|record| record.key.clone())),
        waveform: None,
        beat_grid: cached.and_then(|r| r.beat_grid),
    };
    record.validate()?;
    store
        .publish_file_analysis(&record, clock, None)
        .map_err(|e| AnalysisError::DecodeFailed(e.to_string()))?;
    Ok(record)
}

fn verified_asset_path(path: &str) -> Result<PathBuf, AnalysisError> {
    let supplied = Path::new(path);
    if !supplied.is_absolute()
        || std::fs::symlink_metadata(supplied)
            .map_err(|_| AnalysisError::NotRegisteredAsset)?
            .file_type()
            .is_symlink()
    {
        return Err(AnalysisError::NotRegisteredAsset);
    }
    let canonical =
        std::fs::canonicalize(supplied).map_err(|_| AnalysisError::NotRegisteredAsset)?;
    if canonical != supplied || !canonical.is_file() {
        return Err(AnalysisError::NotRegisteredAsset);
    }
    Ok(canonical)
}

pub(crate) fn read_asset_cache(
    store: &burrata_store::storage::Store,
    asset_id: &str,
    file_hash: &str,
) -> Result<Option<WholeTrackAnalysis>, AnalysisError> {
    let rows = store
        .list_analysis_records_for_assets(&[asset_id.to_owned()])
        .map_err(|e| AnalysisError::DecodeFailed(e.to_string()))?;
    for row in rows {
        if row["inputHash"] != file_hash
            || row["version"] != ASSET_ANALYSIS_VERSION
            || row["status"] != "completed"
        {
            continue;
        }
        let Ok(mut record) =
            serde_json::from_value::<WholeTrackAnalysis>(row["payload"]["analysis"].clone())
        else {
            continue;
        };
        if let Some(grid) = &mut record.beat_grid {
            grid.levels = store.beat_levels(file_hash).ok().flatten();
        }
        if record.validate().is_err()
            || !matches!(
                &record.resource,
                AnalysisResource::RegisteredAsset {
                    asset_id: cached_id,
                    file_hash: cached_hash,
                    ..
                } if cached_id == asset_id && cached_hash == file_hash
            )
        {
            continue;
        }
        let resource = record.resource.clone();
        let duration = record.duration_seconds;
        return Ok(with_shared(store, &resource, Some(duration), Some(record)));
    }
    let Some(asset) = store
        .get_asset_by_id(asset_id)
        .map_err(|e| AnalysisError::DecodeFailed(e.to_string()))?
    else {
        return Ok(None);
    };
    if asset.hash != file_hash || asset.track.playback_range.is_some() {
        return Ok(None);
    }
    let resource = AnalysisResource::RegisteredAsset {
        asset_id: asset.id,
        recording_id: asset.recording_id,
        file_hash: asset.hash,
    };
    Ok(with_shared(store, &resource, asset.duration_seconds, None))
}

fn same_audio(a: &AnalysisResource, b: &AnalysisResource) -> bool {
    a.shared_beat_key()
        .zip(b.shared_beat_key())
        .is_some_and(|(a, b)| a == b)
}

pub(crate) fn with_shared(
    store: &burrata_store::storage::Store,
    resource: &AnalysisResource,
    duration: Option<f64>,
    local: Option<WholeTrackAnalysis>,
) -> Option<WholeTrackAnalysis> {
    // The waveform cache is indexed by recording. A matching recording
    // alone cannot carry measurements across a change of encoding.
    let local = local.and_then(|mut record| {
        if !same_audio(&record.resource, resource) {
            record.waveform.as_ref()?;
            record.resource = resource.clone();
            record.bpm = None;
            record.key = None;
            record.beat_grid = None;
        }
        Some(record)
    });
    let mut record = store.merge_measurements(
        resource,
        |d| duration.is_none_or(|expected| cache_duration_matches(resource, expected, d)),
        local,
    )?;
    if store.beat_clock(resource).is_some() && resource.names_exact_audio() {
        let Some(mut grid) = store.synced_beats(resource, |d| {
            cache_duration_matches(resource, record.duration_seconds, d)
        }) else {
            return None;
        };
        if let Some(mut previous) = record.beat_grid.take() {
            let levels = previous.levels.take();
            if previous == grid {
                grid.levels = levels;
            }
        }
        record.beat_grid = Some(grid);
    }
    Some(record)
}

async fn detect_with_cancel<T>(
    cancel: &mut tokio::sync::watch::Receiver<bool>,
    future: impl std::future::Future<Output = Result<Option<T>, String>>,
) -> Result<Option<T>, AnalysisError> {
    if *cancel.borrow() {
        return Err(AnalysisError::Cancelled);
    }
    tokio::select! {
        result = future => result.map_err(AnalysisError::DecodeFailed),
        _ = cancel.changed() => Err(AnalysisError::Cancelled),
    }
}

async fn hash_file_cancellable(
    path: &Path,
    cancel: &mut tokio::sync::watch::Receiver<bool>,
) -> Result<String, AnalysisError> {
    let path = path.to_path_buf();
    let cancelled = Arc::new(AtomicBool::new(false));
    let worker_cancelled = cancelled.clone();
    tokio::select! {
        result = tokio::task::spawn_blocking(move || hash_file(&path, &worker_cancelled)) => {
            result.map_err(|error| AnalysisError::DecodeFailed(error.to_string()))?
        }
        _ = cancel.changed() => {
            cancelled.store(true, Ordering::Release);
            Err(AnalysisError::Cancelled)
        },
    }
}

fn hash_file(path: &Path, cancelled: &AtomicBool) -> Result<String, AnalysisError> {
    let mut file = File::open(path).map_err(|_| AnalysisError::NotRegisteredAsset)?;
    let mut digest = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        if cancelled.load(Ordering::Acquire) {
            return Err(AnalysisError::Cancelled);
        }
        let read = file
            .read(&mut buffer)
            .map_err(|_| AnalysisError::NotRegisteredAsset)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    Ok(format!("{:x}", digest.finalize()))
}

/// Resampling by temporal area averaging. This bounds a 15-minute stereo stream
/// to at most 27 million mono float samples across the 8 kHz and 22.05 kHz lanes.
#[derive(Debug, Clone)]
pub struct MonoDownsampler {
    source_rate: u32,
    target_rate: u32,
    channels: u16,
    output_time_units: u64,
    weighted_sum: f64,
    output: Vec<f32>,
}

impl MonoDownsampler {
    pub fn new(source_rate: u32, target_rate: u32, channels: u16) -> Result<Self, AnalysisError> {
        if source_rate == 0 || target_rate == 0 || channels == 0 || channels > 32 {
            return Err(AnalysisError::UnsupportedFormat);
        }
        Ok(Self {
            source_rate,
            target_rate,
            channels,
            output_time_units: 0,
            weighted_sum: 0.0,
            output: Vec::new(),
        })
    }

    pub fn push_interleaved(&mut self, samples: &[f32]) -> Result<(), AnalysisError> {
        let channels = usize::from(self.channels);
        if samples.len() % channels != 0 {
            return Err(AnalysisError::UnsupportedFormat);
        }
        for frame in samples.chunks_exact(channels) {
            let mono = frame
                .iter()
                .map(|sample| {
                    if sample.is_finite() {
                        f64::from(*sample).clamp(-1.0, 1.0)
                    } else {
                        0.0
                    }
                })
                .sum::<f64>()
                / channels as f64;
            let mut input_remaining = u64::from(self.target_rate);
            while input_remaining > 0 {
                let output_remaining = u64::from(self.source_rate) - self.output_time_units;
                let overlap = input_remaining.min(output_remaining);
                self.weighted_sum += mono * overlap as f64;
                self.output_time_units += overlap;
                input_remaining -= overlap;
                if self.output_time_units == u64::from(self.source_rate) {
                    self.output
                        .push((self.weighted_sum / f64::from(self.source_rate)) as f32);
                    self.output_time_units = 0;
                    self.weighted_sum = 0.0;
                }
            }
        }
        Ok(())
    }

    pub fn output(&self) -> &[f32] {
        &self.output
    }
}

#[derive(Debug, Clone)]
pub struct PcmBatch<'a> {
    pub generation: u64,
    pub sample_rate: u32,
    pub channels: u16,
    pub end_position_seconds: f64,
    pub interleaved: &'a [f32],
}

/// Playback observations are explicitly window-scoped until natural end proves
/// continuous full-track coverage. They are progress evidence only and never a
/// cacheable BPM/key measurement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackWindowProgress {
    pub scope: String,
    pub generation: u64,
    pub start_seconds: Option<f64>,
    pub end_seconds: Option<f64>,
    pub expected_duration_seconds: f64,
    pub continuous_so_far: bool,
    pub cacheable: bool,
}

// Charge both mono lanes for their lifetime, including final analysis. A
// single maximum-length observer fits even when optional work is declined.
const MIB: usize = 1024 * 1024;
const PCM_LIMIT: usize = 128 * MIB;
static PCM_USED: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug)]
struct PcmLease {
    bytes: usize,
    used: &'static AtomicUsize,
}

impl Drop for PcmLease {
    fn drop(&mut self) {
        self.used.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

#[cfg(test)]
pub(crate) fn pcm_used_bytes() -> usize {
    PCM_USED.load(Ordering::Relaxed)
}

fn ahead_limit(available_mib: Option<usize>) -> usize {
    // Keep at least 256 MiB free and spend at most 1/8 of remaining
    // headroom. Unknown hosts use the conservative mobile ceiling.
    let ceiling = if cfg!(target_os = "android") || available_mib.is_none() {
        64
    } else {
        128
    };
    available_mib.map_or(ceiling, |mb| ceiling.min(mb.saturating_sub(256) / 8)) * MIB
}

pub(crate) fn ahead_pcm_limit() -> usize {
    ahead_limit(available_mib())
}
pub fn available_mib() -> Option<usize> {
    #[cfg(any(target_os = "android", target_os = "linux"))]
    let available = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|info| {
            info.lines().find_map(|line| {
                line.strip_prefix("MemAvailable:")?
                    .split_whitespace()
                    .next()?
                    .parse::<usize>()
                    .ok()
                    .map(|kb| kb / 1024)
            })
        });
    #[cfg(windows)]
    let available = unsafe {
        // MEMORYSTATUSEX consists of two DWORDs followed by seven DWORDLONGs.
        #[repr(C)]
        struct Status {
            length: u32,
            load: u32,
            total: u64,
            available: u64,
            rest: [u64; 5],
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GlobalMemoryStatusEx(info: *mut Status) -> i32;
        }
        let mut info: Status = std::mem::zeroed();
        info.length = std::mem::size_of::<Status>() as u32;
        (GlobalMemoryStatusEx(&mut info) != 0).then_some((info.available >> 20) as usize)
    };
    #[cfg(target_os = "macos")]
    let available = unsafe {
        // Not in the libc crate.
        extern "C" {
            fn mach_port_deallocate(
                task: libc::mach_port_t,
                name: libc::mach_port_t,
            ) -> libc::c_int;
        }
        let mut stats: libc::vm_statistics64 = std::mem::zeroed();
        let mut n = libc::HOST_VM_INFO64_COUNT;
        let host = libc::mach_host_self();
        let ok = libc::host_statistics64(
            host,
            libc::HOST_VM_INFO64,
            (&mut stats as *mut libc::vm_statistics64).cast(),
            &mut n,
        );
        mach_port_deallocate(libc::mach_task_self(), host);
        let page = libc::sysconf(libc::_SC_PAGESIZE);
        (ok == 0 && page > 0).then(|| {
            (stats.free_count as usize + stats.inactive_count as usize) * page as usize / MIB
        })
    };
    #[cfg(not(any(
        windows,
        target_os = "macos",
        target_os = "android",
        target_os = "linux"
    )))]
    let available = None;
    available
}

/// Captures only audio already consumed by playback. The caller invokes finish
/// only at natural end-of-track; seeks, queue changes, and dropped batches fail
/// continuity checks and cannot produce a whole-track result.
#[derive(Debug)]
pub struct WholeTrackCapture {
    generation: u64,
    resource: AnalysisResource,
    expected_duration: f64,
    duration_precision: StreamDurationPrecision,
    first_position: Option<f64>,
    last_position: Option<f64>,
    format: Option<(u32, u16)>,
    key_pcm: Option<MonoDownsampler>,
    bpm_pcm: Option<MonoDownsampler>,
    waveform_bins: Option<Vec<Option<LevelStats>>>,
    invalid: Option<AnalysisError>,
    lease: Option<PcmLease>,
    /// False when "Beat detection" is off: key, BPM and waveform only.
    beat_grid: bool,
    pub(crate) model_context: Option<usize>,
    shared: Option<WholeTrackAnalysis>,
}

/// Duration provenance used only by resolver-backed whole-recording analysis.
/// Exact active-media durations stay strict; integer-second source metadata may
/// differ from decoded EOF by less than one second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamDurationPrecision {
    Exact,
    RoundedToSecond,
}

impl StreamDurationPrecision {
    pub fn accepts(self, expected: f64, actual: f64) -> bool {
        if !expected.is_finite() || !actual.is_finite() {
            return false;
        }
        match self {
            Self::Exact => (actual - expected).abs() <= 0.05,
            Self::RoundedToSecond => {
                is_whole_second(expected)
                    && (actual - expected).abs() < ROUNDED_DURATION_TOLERANCE_SECONDS
            }
        }
    }

    pub fn maximum_duration(self, expected: f64) -> f64 {
        let tolerance = match self {
            Self::Exact => 0.05_f64,
            Self::RoundedToSecond if is_whole_second(expected) => {
                ROUNDED_DURATION_TOLERANCE_SECONDS
            }
            Self::RoundedToSecond => 0.0,
        };
        (expected + tolerance).min(MAX_TRACK_SECONDS)
    }
}

fn is_whole_second(value: f64) -> bool {
    value.is_finite() && (value - value.round()).abs() < 1e-6
}

impl WholeTrackCapture {
    pub fn new(
        generation: u64,
        resource: AnalysisResource,
        duration: f64,
        initial_position: f64,
    ) -> Result<Self, AnalysisError> {
        Self::new_inner(
            generation,
            resource,
            duration,
            initial_position,
            false,
            StreamDurationPrecision::Exact,
        )
    }

    /// Create a full-track capture that also summarizes a fixed-size waveform
    /// while PCM is already flowing through BPM/key analysis.
    pub fn new_with_waveform(
        generation: u64,
        resource: AnalysisResource,
        duration: f64,
        initial_position: f64,
    ) -> Result<Self, AnalysisError> {
        Self::new_inner(
            generation,
            resource,
            duration,
            initial_position,
            true,
            StreamDurationPrecision::Exact,
        )
    }

    pub fn new_with_rounded_duration(
        generation: u64,
        resource: AnalysisResource,
        duration: f64,
        initial_position: f64,
        include_waveform: bool,
    ) -> Result<Self, AnalysisError> {
        Self::new_inner(
            generation,
            resource,
            duration,
            initial_position,
            include_waveform,
            StreamDurationPrecision::RoundedToSecond,
        )
    }

    fn new_inner(
        generation: u64,
        resource: AnalysisResource,
        duration: f64,
        initial_position: f64,
        include_waveform: bool,
        duration_precision: StreamDurationPrecision,
    ) -> Result<Self, AnalysisError> {
        resource.cache_identity()?;
        if !duration.is_finite() || !(8.0..=MAX_TRACK_SECONDS).contains(&duration) {
            return Err(AnalysisError::UnsupportedDuration);
        }
        if duration_precision == StreamDurationPrecision::RoundedToSecond
            && !is_whole_second(duration)
        {
            return Err(AnalysisError::UnsupportedDuration);
        }
        if !initial_position.is_finite() || initial_position > 0.05 {
            return Err(AnalysisError::CaptureNotStartedAtTrackBeginning);
        }
        Ok(Self {
            generation,
            resource,
            expected_duration: duration,
            duration_precision,
            first_position: None,
            last_position: None,
            format: None,
            key_pcm: None,
            bpm_pcm: None,
            waveform_bins: include_waveform.then(|| vec![None; STREAM_WAVEFORM_BINS]),
            invalid: None,
            lease: None,
            beat_grid: true,
            model_context: None,
            shared: None,
        })
    }

    pub fn push(&mut self, batch: PcmBatch<'_>) -> Result<(), AnalysisError> {
        if let Some(error) = &self.invalid {
            return Err(error.clone());
        }
        if batch.generation != self.generation
            || batch.sample_rate == 0
            || batch.channels == 0
            || batch.channels > 32
            || batch.interleaved.len() % usize::from(batch.channels) != 0
            || !batch.end_position_seconds.is_finite()
        {
            self.invalid = Some(AnalysisError::UnsupportedFormat);
            return Err(AnalysisError::UnsupportedFormat);
        }
        if self
            .format
            .is_some_and(|format| format != (batch.sample_rate, batch.channels))
        {
            self.invalid = Some(AnalysisError::DiscontinuousCapture);
            return Err(AnalysisError::DiscontinuousCapture);
        }
        let frames = batch.interleaved.len() / usize::from(batch.channels);
        let seconds = frames as f64 / f64::from(batch.sample_rate);
        let start = batch.end_position_seconds - seconds;
        let allowed_end = self
            .duration_precision
            .maximum_duration(self.expected_duration);
        if start < -0.05 || start > allowed_end + 0.05 {
            self.invalid = Some(AnalysisError::DiscontinuousCapture);
            return Err(AnalysisError::DiscontinuousCapture);
        }
        if let Some(previous) = self.last_position {
            if (start - previous).abs() > (2.0 / f64::from(batch.sample_rate)).max(0.004) {
                self.invalid = Some(AnalysisError::DiscontinuousCapture);
                return Err(AnalysisError::DiscontinuousCapture);
            }
        } else if start > 0.05 {
            self.invalid = Some(AnalysisError::CaptureNotStartedAtTrackBeginning);
            return Err(AnalysisError::CaptureNotStartedAtTrackBeginning);
        }
        if self.format.is_none() {
            self.format = Some((batch.sample_rate, batch.channels));
            self.key_pcm = Some(MonoDownsampler::new(
                batch.sample_rate,
                KEY_PCM_RATE,
                batch.channels,
            )?);
            self.bpm_pcm = Some(MonoDownsampler::new(
                batch.sample_rate,
                BPM_PCM_RATE,
                batch.channels,
            )?);
            if self.lease.is_some() {
                let counts = [
                    self.lane_samples(KEY_PCM_RATE),
                    self.lane_samples(BPM_PCM_RATE),
                ];
                for (lane, count) in [&mut self.key_pcm, &mut self.bpm_pcm]
                    .into_iter()
                    .flatten()
                    .zip(counts)
                {
                    lane.output
                        .try_reserve_exact(count)
                        .map_err(|_| AnalysisError::Cancelled)?;
                }
            }
        }
        // Timestamp tolerances must not allow repeated overlaps to grow a
        // budgeted lane past its reservation.
        if self.lease.is_some() {
            for lane in [&self.key_pcm, &self.bpm_pcm].into_iter().flatten() {
                let added = (lane.output_time_units + frames as u64 * u64::from(lane.target_rate))
                    / u64::from(lane.source_rate);
                if added > (lane.output.capacity() - lane.output.len()) as u64 {
                    self.invalid = Some(AnalysisError::IncompleteCapture);
                    return Err(AnalysisError::IncompleteCapture);
                }
            }
        }
        self.key_pcm
            .as_mut()
            .unwrap()
            .push_interleaved(batch.interleaved)?;
        self.bpm_pcm
            .as_mut()
            .unwrap()
            .push_interleaved(batch.interleaved)?;
        if let Some(bins) = self.waveform_bins.as_mut() {
            accumulate_waveform(
                bins,
                self.expected_duration,
                start,
                batch.sample_rate,
                batch.channels,
                batch.interleaved,
            );
        }
        self.first_position.get_or_insert(start.max(0.0));
        self.last_position = Some(batch.end_position_seconds);
        Ok(())
    }

    fn lane_samples(&self, rate: u32) -> usize {
        let seconds = self
            .duration_precision
            .maximum_duration(self.expected_duration);
        // Observer timestamps allow 0.1% endpoint drift.
        ((seconds + self.expected_duration * 0.001) * f64::from(rate)).ceil() as usize
    }

    pub(crate) fn pcm_bytes(&self) -> usize {
        (self.lane_samples(KEY_PCM_RATE) + self.lane_samples(BPM_PCM_RATE)) * size_of::<f32>()
    }

    pub(crate) fn budget_pcm(&mut self, limit: usize) -> Option<()> {
        self.claim_pcm(&PCM_USED, limit)
    }

    fn claim_pcm(&mut self, used: &'static AtomicUsize, limit: usize) -> Option<()> {
        if self.format.is_some() || self.lease.is_some() {
            return None;
        }
        let bytes = self.pcm_bytes();
        used.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            n.checked_add(bytes)
                .filter(|sum| *sum <= limit.min(PCM_LIMIT))
        })
        .ok()?;
        self.lease = Some(PcmLease { bytes, used });
        Some(())
    }

    pub(crate) fn budget_observer(&mut self) -> Option<()> {
        self.budget_pcm(PCM_LIMIT)
    }

    pub(crate) fn preview_bins(&self) -> Option<Vec<Option<StreamWaveformBin>>> {
        Some(
            self.waveform_bins
                .as_ref()?
                .iter()
                .map(|b| b.map(LevelStats::finish))
                .collect(),
        )
    }

    pub(crate) fn reuse(
        &mut self,
        store: &burrata_store::storage::Store,
        audio: Option<&AnalysisResource>,
    ) {
        self.shared = with_shared(
            store,
            audio.unwrap_or(&self.resource),
            Some(self.expected_duration),
            None,
        );
    }

    pub(crate) fn set_beat_grid(&mut self, enabled: bool) {
        self.beat_grid = enabled;
    }

    pub(crate) fn beat_levels(&self) -> Option<burrata_core::analysis_model::BeatLevels> {
        crate::beat_levels::curve(self.key_pcm.as_ref()?.output())
    }

    /// What a whole-song beat model would run on.
    pub(crate) fn model_input(&self) -> Option<(usize, &[f32])> {
        Some((self.model_context?, self.key_pcm.as_ref()?.output()))
    }

    pub(crate) fn preview_grid(&self, active: &dyn Fn() -> bool) -> Option<BeatGridMeasurement> {
        if !self.beat_grid {
            return None;
        }
        burrata_providers::media::beat_grid_while(self.key_pcm.as_ref()?.output(), active)
            .filter(|grid| grid.validate(self.expected_duration).is_ok())
    }

    /// Mark any tap-reported gap, overload, seek, or generation discontinuity.
    pub fn invalidate(&mut self) {
        self.invalid = Some(AnalysisError::DiscontinuousCapture);
    }

    pub fn progress(&self) -> PlaybackWindowProgress {
        PlaybackWindowProgress {
            scope: "playbackWindow".into(),
            generation: self.generation,
            start_seconds: self.first_position,
            end_seconds: self.last_position,
            expected_duration_seconds: self.expected_duration,
            continuous_so_far: self.invalid.is_none(),
            cacheable: false,
        }
    }

    pub fn finish(
        self,
        natural_end_position: f64,
        measured_at: String,
    ) -> Result<WholeTrackAnalysis, AnalysisError> {
        if self.duration_precision != StreamDurationPrecision::Exact {
            return Err(AnalysisError::UnsupportedDuration);
        }
        self.finish_inner(natural_end_position, measured_at, false, || true, &|| true)
    }

    pub fn finish_with_rounded_duration(
        self,
        natural_end_position: f64,
        measured_at: String,
    ) -> Result<WholeTrackAnalysis, AnalysisError> {
        if self.duration_precision != StreamDurationPrecision::RoundedToSecond {
            return Err(AnalysisError::UnsupportedDuration);
        }
        self.finish_inner(natural_end_position, measured_at, true, || true, &|| true)
    }

    pub(crate) fn finish_while(
        self,
        end: f64,
        now: String,
        active: impl Fn() -> bool + Sync,
    ) -> Result<WholeTrackAnalysis, AnalysisError> {
        self.finish_with_view(end, now, active, &|| true)
    }

    /// `view` says whether a beat view that uses the model is still open.
    pub(crate) fn finish_with_view(
        self,
        end: f64,
        now: String,
        active: impl Fn() -> bool + Sync,
        view: &dyn Fn() -> bool,
    ) -> Result<WholeTrackAnalysis, AnalysisError> {
        let rounded = self.duration_precision == StreamDurationPrecision::RoundedToSecond;
        self.finish_inner(end, now, rounded, active, view)
    }

    fn finish_inner(
        self,
        natural_end_position: f64,
        measured_at: String,
        use_measured_duration: bool,
        active: impl Fn() -> bool + Sync,
        view: &dyn Fn() -> bool,
    ) -> Result<WholeTrackAnalysis, AnalysisError> {
        if let Some(error) = self.invalid {
            return Err(error);
        }
        let start = self
            .first_position
            .ok_or(AnalysisError::IncompleteCapture)?;
        let end = self.last_position.ok_or(AnalysisError::IncompleteCapture)?;
        let endpoint_is_valid = if use_measured_duration {
            self.duration_precision
                .accepts(self.expected_duration, natural_end_position)
                && (end - natural_end_position).abs() <= 0.05_f64.max(natural_end_position * 0.001)
        } else {
            let tolerance = 0.05_f64.max(self.expected_duration * 0.001);
            (natural_end_position - self.expected_duration).abs() <= tolerance
                && (end - self.expected_duration).abs() <= tolerance
        };
        if !natural_end_position.is_finite() || !endpoint_is_valid || start > 0.05 {
            return Err(AnalysisError::IncompleteCapture);
        }
        let key_pcm = self.key_pcm.ok_or(AnalysisError::IncompleteCapture)?;
        let bpm_pcm = self.bpm_pcm.ok_or(AnalysisError::IncompleteCapture)?.output;
        let analysis_duration = if use_measured_duration {
            natural_end_position
        } else {
            self.expected_duration
        };
        // The 22.05 kHz mono key stream is burrata-tempo's native input: derive the beat grid of this audio content from it.
        let beat_grid = (self.beat_grid || self.model_context.is_some())
            .then(|| {
                let _slot = crate::beat_detection::song_slot(&active)?;
                if let Some(limit) = self.model_context {
                    crate::beat_detection::whole_grid(&key_pcm.output, limit, &|| {
                        view() && active()
                    })
                } else {
                    burrata_providers::media::beat_grid_while(&key_pcm.output, &active)
                }
            })
            .flatten()
            .filter(|grid| grid.validate(analysis_duration).is_ok());
        if !active() {
            return Err(AnalysisError::Cancelled);
        }
        let (known_bpm, known_key) = self.shared.map(|r| (r.bpm, r.key)).unwrap_or_default();
        let (bpm, key) = if known_bpm.is_some() && known_key.is_some() {
            (None, None)
        } else {
            burrata_providers::media::analyze_pcm_while(
                &crate::key_analyzer::CancellableKey(&active),
                if known_bpm.is_some() { &[] } else { &bpm_pcm },
                if known_key.is_some() {
                    &[]
                } else {
                    &key_pcm.output
                },
                &active,
            )
        };
        if !active() {
            return Err(AnalysisError::Cancelled);
        }
        let waveform = self
            .waveform_bins
            .map(|bins| -> Result<StreamWaveform, AnalysisError> {
                let bins = if use_measured_duration {
                    waveform_bins_from_mono_pcm(&key_pcm.output, analysis_duration)?
                } else {
                    bins.into_iter()
                        .map(|bin| bin.map(LevelStats::finish))
                        .collect::<Option<Vec<_>>>()
                        .ok_or(AnalysisError::IncompleteCapture)?
                };
                Ok(StreamWaveform {
                    analyzer_version: STREAM_WAVEFORM_ANALYZER_VERSION.into(),
                    bin_count: STREAM_WAVEFORM_BINS,
                    duration_seconds: analysis_duration,
                    bins,
                    scope: "wholeTrack".into(),
                    complete: true,
                    measured_at: measured_at.clone(),
                })
            })
            .transpose()?;
        let record = WholeTrackAnalysis {
            schema_version: SCHEMA_VERSION,
            analyzer_version: ANALYZER_VERSION.into(),
            resource: self.resource,
            duration_seconds: analysis_duration,
            scope: "wholeTrack".into(),
            coverage: (end - start) / analysis_duration,
            measured_at,
            bpm: known_bpm.or_else(|| {
                bpm.map(|value| BpmMeasurement {
                    provenance: None,
                    bpm: value.bpm,
                    confidence: value.confidence,
                    related_tempo_alternative_bpm: value.related_tempo_bpm,
                })
            }),
            key: known_key.or_else(|| {
                key.map(|value| KeyMeasurement {
                    provenance: None,
                    key: value.key,
                    confidence: value.confidence,
                    whole_track_key: value.whole_track_key,
                    agreement_count: (value.confidence * 5.0).round() as u8,
                    window_keys: value.window_keys,
                })
            }),
            waveform,
            beat_grid,
        };
        record.validate()?;
        Ok(record)
    }
}

pub(crate) fn accumulate_waveform(
    bins: &mut [Option<LevelStats>],
    duration: f64,
    start: f64,
    sample_rate: u32,
    channels: u16,
    interleaved: &[f32],
) {
    let channels = usize::from(channels);
    for (frame_index, frame) in interleaved.chunks_exact(channels).enumerate() {
        let position = (start.max(0.0) + frame_index as f64 / f64::from(sample_rate)).min(duration);
        let bin_index = ((position / duration) * STREAM_WAVEFORM_BINS as f64).floor() as usize;
        let bin = &mut bins[bin_index.min(STREAM_WAVEFORM_BINS - 1)];
        for sample in frame {
            LevelStats::push(bin, *sample);
        }
    }
}

fn waveform_bins_from_mono_pcm(
    samples: &[f32],
    duration_seconds: f64,
) -> Result<Vec<StreamWaveformBin>, AnalysisError> {
    if samples.is_empty()
        || !duration_seconds.is_finite()
        || !(8.0..=MAX_TRACK_SECONDS).contains(&duration_seconds)
    {
        return Err(AnalysisError::IncompleteCapture);
    }
    let mut bins: Vec<Option<LevelStats>> = vec![None; STREAM_WAVEFORM_BINS];
    for (sample_index, sample) in samples.iter().copied().enumerate() {
        let position = (sample_index as f64 / f64::from(KEY_PCM_RATE)).min(duration_seconds);
        let bin_index =
            ((position / duration_seconds) * STREAM_WAVEFORM_BINS as f64).floor() as usize;
        let slot = &mut bins[bin_index.min(STREAM_WAVEFORM_BINS - 1)];
        LevelStats::push(slot, sample);
    }
    bins.into_iter()
        .map(|bin| bin.map(LevelStats::finish))
        .collect::<Option<Vec<_>>>()
        .ok_or(AnalysisError::IncompleteCapture)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StreamAnalysisCache {
    pub schema_version: u32,
    pub records: Vec<WholeTrackAnalysis>,
}

/// Completed stream results whose encoded variant is unknown may be shown to
/// the current playback session, but must never enter the persistent cache.
/// This deliberately has no serde implementation and is keyed by both the
/// playback generation and the exact URL-free stream resource identity.
pub const MAX_SESSION_ONLY_STREAM_ANALYSES: usize = 8;

#[derive(Debug, Default)]
pub struct SessionOnlyStreamAnalysisResults {
    entries: VecDeque<SessionOnlyStreamAnalysisEntry>,
}

#[derive(Debug, Clone)]
struct SessionOnlyStreamAnalysisEntry {
    generation: u64,
    resource_identity: String,
    analysis: WholeTrackAnalysis,
}

impl SessionOnlyStreamAnalysisResults {
    /// Retain one completed full-recording result in memory for its owning
    /// playback generation. Stable-variant results belong in
    /// `StreamAnalysisCache`; excerpts, live/radio resources, and partial
    /// observations are rejected here.
    pub fn insert(
        &mut self,
        generation: u64,
        analysis: WholeTrackAnalysis,
    ) -> Result<(), AnalysisError> {
        if generation == 0 {
            return Err(AnalysisError::InvalidResource);
        }
        analysis.validate()?;
        let AnalysisResource::Stream {
            provider,
            audio_variant_sha256: None,
            ..
        } = &analysis.resource
        else {
            return Err(AnalysisError::InvalidResource);
        };
        if !matches!(
            provider.as_str(),
            "youtube" | "soundcloud" | "bandcamp" | "monochrome" | "jellyfin" | "subsonic"
        ) {
            return Err(AnalysisError::InvalidResource);
        }
        let resource_identity = analysis.resource.cache_identity()?;
        self.entries.retain(|entry| {
            entry.generation != generation || entry.resource_identity != resource_identity
        });
        while self.entries.len() >= MAX_SESSION_ONLY_STREAM_ANALYSES {
            self.entries.pop_front();
        }
        self.entries.push_back(SessionOnlyStreamAnalysisEntry {
            generation,
            resource_identity,
            analysis,
        });
        Ok(())
    }

    /// Read a result only for the exact current generation and source resource.
    /// The caller must still compare the generation with its active playback
    /// owner before returning this cloned DTO to the UI.
    pub fn get(&self, generation: u64, resource: &AnalysisResource) -> Option<WholeTrackAnalysis> {
        if generation == 0 || resource.has_stable_audio_variant() {
            return None;
        }
        let resource_identity = resource.cache_identity().ok()?;
        self.entries
            .iter()
            .rev()
            .find(|entry| {
                entry.generation == generation && entry.resource_identity == resource_identity
            })
            .map(|entry| entry.analysis.clone())
    }

    /// Drop one generation when playback is cancelled or its source is retired.
    pub fn remove_generation(&mut self, generation: u64) {
        self.entries.retain(|entry| entry.generation != generation);
    }

    /// Bound lifetime across monotonic playback generations. Callers may keep
    /// a just-ended gapless generation while it is still the published owner;
    /// otherwise this removes every older session result.
    pub fn remove_older_than(&mut self, generation: u64) {
        self.entries.retain(|entry| entry.generation >= generation);
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl StreamAnalysisCache {
    pub(crate) fn forget_audio(&mut self, audio: &AnalysisResource) {
        self.records
            .retain(|record| !same_audio(&record.resource, audio));
    }

    pub fn insert(&mut self, mut record: WholeTrackAnalysis) -> Result<(), AnalysisError> {
        record.validate()?;
        let identity = record.resource.cache_identity()?;
        // A later observer or BPM/key job must not downgrade the grid.
        let incoming = record
            .beat_grid
            .as_ref()
            .and_then(|g| g.model_frames())
            .unwrap_or(0);
        if incoming < 1500 {
            if let Some(previous) = self
                .get_for_duration(&record.resource, record.duration_seconds)
                .filter(|r| same_audio(&r.resource, &record.resource))
                .and_then(|r| r.beat_grid.as_ref())
                .filter(|g| g.model_frames().is_some_and(|n| n > incoming))
            {
                record.beat_grid = Some(previous.clone());
            }
        }
        if record.waveform.is_none() {
            let tolerance = 0.05_f64.max(record.duration_seconds * 0.001);
            if let Some(existing) = self.records.iter().find(|existing| {
                existing.analyzer_version == record.analyzer_version
                    && existing.resource.cache_identity().ok().as_deref() == Some(identity.as_str())
                    && (existing.duration_seconds - record.duration_seconds).abs() <= tolerance
                    && existing.waveform.as_ref().is_some_and(|waveform| {
                        waveform.validate(existing.duration_seconds).is_ok()
                    })
            }) {
                record.waveform = existing.waveform.clone();
            }
        }
        record.validate()?;
        self.records.retain(|existing| {
            existing.resource.cache_identity().ok().as_deref() != Some(identity.as_str())
                || existing.analyzer_version != record.analyzer_version
                || (existing.duration_seconds - record.duration_seconds).abs()
                    > 0.05_f64.max(record.duration_seconds * 0.001)
        });
        let position = self
            .records
            .partition_point(|existing| existing.measured_at >= record.measured_at);
        self.records.insert(position, record);
        self.records.truncate(MAX_CACHE_RECORDS);
        self.schema_version = SCHEMA_VERSION;
        Ok(())
    }

    pub fn get(&self, resource: &AnalysisResource) -> Option<&WholeTrackAnalysis> {
        let identity = resource.cache_identity().ok()?;
        self.records.iter().find(|record| {
            record.analyzer_version == ANALYZER_VERSION
                && record.resource.cache_identity().ok().as_deref() == Some(identity.as_str())
                && record.validate().is_ok()
        })
    }

    pub fn get_for_duration(
        &self,
        resource: &AnalysisResource,
        duration_seconds: f64,
    ) -> Option<&WholeTrackAnalysis> {
        if !duration_seconds.is_finite() || duration_seconds <= 0.0 {
            return None;
        }
        let identity = resource.cache_identity().ok()?;

        self.records.iter().find(|record| {
            record.analyzer_version == ANALYZER_VERSION
                && record.resource.cache_identity().ok().as_deref() == Some(identity.as_str())
                && cache_duration_matches(resource, duration_seconds, record.duration_seconds)
                && record.validate().is_ok()
        })
    }

    pub fn validate(&self) -> Result<(), AnalysisError> {
        if self.schema_version != SCHEMA_VERSION || self.records.len() > MAX_CACHE_RECORDS {
            return Err(AnalysisError::InvalidMeasurement);
        }
        for record in &self.records {
            record.validate()?;
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) fn fixture_model_grid() -> BeatGridMeasurement {
    BeatGridMeasurement {
        method: Some(BeatGridMeasurement::MODEL.into()),
        version: 2,
        first_beat_ms: 0.,
        beat_count: 0,
        beats_per_bar: 4,
        downbeat_offset_ms: None,
        downbeat_confidence: 0.,
        sections: vec![],
        beat_deltas_ms: vec![],
        levels: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn combined_capture_capacity() {
        static USED: AtomicUsize = AtomicUsize::new(0);
        for duration in [180., 300., 900.] {
            let mut observer = WholeTrackCapture::new(1, resource(), duration, 0.).unwrap();
            let mut ahead =
                WholeTrackCapture::new_with_rounded_duration(1, resource(), duration, 0., true)
                    .unwrap();
            observer.claim_pcm(&USED, PCM_LIMIT).unwrap();
            assert!(ahead.claim_pcm(&USED, ahead_limit(Some(300))).is_none());
            let mobile = ahead.claim_pcm(&USED, ahead_limit(None)).is_some();
            assert_eq!(mobile, duration == 180.);
            let desktop = mobile || ahead.claim_pcm(&USED, PCM_LIMIT).is_some();
            assert_eq!(desktop, duration != 900.);
            let mut total = 0;
            for capture in [&mut observer, &mut ahead] {
                if capture.lease.is_none() {
                    continue;
                }
                capture
                    .push(PcmBatch {
                        generation: 1,
                        sample_rate: 44100,
                        channels: 1,
                        end_position_seconds: 4096. / 44100.,
                        interleaved: &[0.; 4096],
                    })
                    .unwrap();
                let bytes = (capture.key_pcm.as_ref().unwrap().output.capacity()
                    + capture.bpm_pcm.as_ref().unwrap().output.capacity())
                    * 4;
                total += bytes;
                eprintln!("{}s lane pair {} bytes", duration, bytes);
            }
            assert_eq!(total, USED.load(Ordering::Relaxed));
        }
        assert_eq!(USED.load(Ordering::Relaxed), 0);
    }

    fn resource() -> AnalysisResource {
        AnalysisResource::Stream {
            recording_id: "catalog:recording-1".into(),
            provider: "youtube".into(),
            source_identity_sha256: "a".repeat(64),
            audio_variant_sha256: Some("c".repeat(64)),
            playback_only: false,
        }
    }

    fn result() -> WholeTrackAnalysis {
        WholeTrackAnalysis {
            schema_version: SCHEMA_VERSION,
            analyzer_version: ANALYZER_VERSION.into(),
            resource: resource(),
            duration_seconds: 180.0,
            scope: "wholeTrack".into(),
            coverage: 1.0,
            measured_at: "2026-10-25T12:00:00Z".into(),
            bpm: Some(BpmMeasurement {
                provenance: None,
                bpm: 120.0,
                confidence: 0.85,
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
    fn unproven_resolution_clears_listing_and_album_after_restart() {
        use crate::{album_loudness, stream_loudness as level};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.sqlite");
        let store = crate::open_test_store(&path).unwrap();
        let peer = crate::open_test_store(&dir.path().join("peer.sqlite")).unwrap();
        let track = Track {
            id: "youtube:one".into(),
            provider: "youtube".into(),
            provider_id: "one".into(),
            artist: "Artist".into(),
            title: "One".into(),
            ..Default::default()
        };
        store.save_track(&track).unwrap();
        let candidate = burrata_core::models::Candidate {
            provider: "youtube".into(),
            id: "one".into(),
            ..Default::default()
        };
        let quality = json!({"formatId":"251","codec":"opus"});
        let identity = level::resolved_lookup(&store, &track, Some(&candidate), &quality)
            .unwrap()
            .identity;
        let mut known = result();
        known.resource = identity.audio.clone().unwrap();
        peer.offer_measurements(&known.resource, &known).unwrap();
        level::save_bound(
            &peer,
            &level::StreamLoudnessRecord {
                schema_version: level::SCHEMA_VERSION,
                analyzer_version: level::ANALYZER_VERSION.into(),
                provider: identity.provider.clone(),
                source_identity_sha256: identity.source_identity_sha256.clone(),
                recording_id: track.id.clone(),
                integrated_lufs: -18.,
                true_peak_dbtp: -2.,
                sample_rate: 48000,
                heard_seconds: 180.,
                duration_seconds: 180.,
                discontinuities: 0,
                measured_at: known.measured_at,
            },
            Some(&identity),
        )
        .unwrap();
        store
            .beat_sync_apply("peer", &peer.beat_sync_page("local", "").unwrap())
            .unwrap();
        let members = [album_loudness::AlbumMemberRef::from_track(&track)];
        let before = store.get_track(&track.id).unwrap().unwrap();
        assert_eq!(
            (before.bpm, before.key.as_deref()),
            (Some(120.), Some("Am"))
        );
        assert!(album_loudness::member_measurements(&store, &members)[0].is_some());
        store.save_track(&before).unwrap();
        while store.backfill_sort_availability_batch(10).unwrap() != 0 {}
        level::resolved_lookup(&store, &track, Some(&candidate), &Value::Null).unwrap();
        drop(store);
        let store = crate::open_test_store(&path).unwrap();
        let after = store.get_track(&track.id).unwrap().unwrap();
        assert_eq!((after.bpm, after.key), (None, None));
        assert!(album_loudness::member_measurements(&store, &members)[0].is_none());
    }

    #[test]
    fn newer_peer_measurement_wins_in_list_and_track_info() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::open_test_store(&dir.path().join("library.sqlite")).unwrap();
        let peer = crate::open_test_store(&dir.path().join("peer.sqlite")).unwrap();
        let path = dir.path().join("fixture.flac");
        std::fs::write(&path, b"fixture").unwrap();
        let track = Track {
            id: "fixture:one".into(),
            provider: "fixture".into(),
            provider_id: "one".into(),
            artist: "Artist".into(),
            title: "One".into(),
            ..Default::default()
        };
        store.save_track(&track).unwrap();
        let hash = burrata_core::file_identity::hash_file(&path).unwrap();
        store
            .save_asset(&burrata_core::models::LocalAsset {
                id: "asset".into(),
                recording_id: track.id.clone(),
                path: path.to_string_lossy().into_owned(),
                hash: hash.clone(),
                source_codec: "flac".into(),
                final_codec: "flac".into(),
                source_bitrate: None,
                final_bitrate: None,
                sample_rate: Some(48000),
                channels: Some(2),
                bit_depth: None,
                duration_seconds: Some(180.),
                size_bytes: Some(7),
                bitrate_origin: None,
                processing: "ready".into(),
                track: track.clone(),
            })
            .unwrap();
        let mut old = result();
        old.resource = AnalysisResource::RegisteredAsset {
            asset_id: "asset".into(),
            recording_id: track.id.clone(),
            file_hash: hash.clone(),
        };
        store
            .save_analysis_record(
                "asset",
                &hash,
                ASSET_ANALYSIS_VERSION,
                "completed",
                &json!({"bpm":120.,"key":"Am","analysis":old}),
            )
            .unwrap();
        let mut new = old.clone();
        new.measured_at = "2026-10-26T00:00:00Z".into();
        new.bpm.as_mut().unwrap().bpm = 105.;
        new.bpm.as_mut().unwrap().confidence = 0.7;
        new.key = None;
        peer.offer_measurements(&new.resource, &new).unwrap();
        store
            .beat_sync_apply("peer", &peer.beat_sync_page("local", "").unwrap())
            .unwrap();
        peer.beat_sync_apply("local", &store.beat_sync_page("peer", "").unwrap())
            .unwrap();
        for got in [
            store.list_tracks("library", None).unwrap().remove(0),
            store.get_track(&track.id).unwrap().unwrap(),
        ] {
            assert_eq!(got.bpm, Some(105.));
            assert_eq!(got.key.as_deref(), Some("Am"));
            assert_eq!(got.provenance["bpmAnalysis"]["source"], "device-sync");
        }
        let cached = read_asset_cache(&store, "asset", &hash).unwrap().unwrap();
        assert_eq!(cached.bpm.unwrap().bpm, 105.);
        assert_eq!(
            peer.synced_measurements(&new.resource, |_| true)
                .unwrap()
                .bpm
                .unwrap()
                .bpm,
            105.
        );
    }

    #[test]
    fn synced_values_complete_a_capture_without_running_detectors_on_silence() {
        let dir = tempfile::tempdir().unwrap();
        let a = crate::open_test_store(&dir.path().join("a.sqlite")).unwrap();
        let b = crate::open_test_store(&dir.path().join("b.sqlite")).unwrap();
        let mut known = result();
        known.duration_seconds = 12.;
        a.offer_measurements(&resource(), &known).unwrap();
        b.beat_sync_apply("a", &a.beat_sync_page("b", "").unwrap())
            .unwrap();
        let mut capture = WholeTrackCapture::new(1, resource(), 12., 0.).unwrap();
        capture.reuse(&b, None);
        capture.set_beat_grid(false);
        let samples = vec![0.; 4410];
        for i in 1..=120 {
            capture
                .push(PcmBatch {
                    generation: 1,
                    sample_rate: 44100,
                    channels: 1,
                    end_position_seconds: f64::from(i) / 10.,
                    interleaved: &samples,
                })
                .unwrap();
        }
        let mut got = capture.finish(12., "fixture".into()).unwrap();
        for origin in [
            got.bpm.as_mut().unwrap().provenance.take().unwrap(),
            got.key.as_mut().unwrap().provenance.take().unwrap(),
        ] {
            assert!(origin.synced);
            assert_eq!(origin.measured_at, known.measured_at);
        }
        assert_eq!(got.bpm, known.bpm);
        assert_eq!(got.key, known.key);
        assert!(with_shared(&b, &resource(), Some(125.), None).is_none());
    }

    #[test]
    fn gridless_update_cannot_adopt_an_unresolved_model_grid() {
        let mut previous = result();
        if let AnalysisResource::Stream {
            audio_variant_sha256,
            ..
        } = &mut previous.resource
        {
            *audio_variant_sha256 = None;
        }
        previous.beat_grid = Some(fixture_model_grid());
        for resource in [previous.resource.clone(), resource()] {
            let mut cache = StreamAnalysisCache::default();
            cache.insert(previous.clone()).unwrap();
            let mut later = result();
            later.resource = resource.clone();
            later.measured_at = "2026-10-25T12:01:00Z".into();
            cache.insert(later).unwrap();
            assert!(cache.get(&resource).unwrap().beat_grid.is_none());
        }
    }

    #[test]
    fn model_cache_survives_observer_updates() {
        let mut cache = StreamAnalysisCache::default();
        let mut r = result();
        cache.insert(r.clone()).unwrap();
        r.beat_grid = Some(fixture_model_grid());
        cache.insert(r.clone()).unwrap();
        cache.insert(result()).unwrap();
        assert_eq!(cache.get(&r.resource).unwrap().beat_grid, r.beat_grid);
        for (version, expected) in [(3, 1000), (4, 1500), (2, 1500), (3, 1500)] {
            r.beat_grid.as_mut().unwrap().version = version;
            cache.insert(r.clone()).unwrap();
            assert_eq!(
                cache
                    .get(&r.resource)
                    .unwrap()
                    .beat_grid
                    .as_ref()
                    .unwrap()
                    .model_frames(),
                Some(expected)
            );
        }
    }

    #[test]
    fn resampler_preserves_duration_and_constant_signal_across_chunks() {
        let mut resampler = MonoDownsampler::new(48_000, 22_050, 2).unwrap();
        for _ in 0..10 {
            resampler.push_interleaved(&vec![0.25; 9_600]).unwrap();
        }
        assert_eq!(resampler.output().len(), 22_050);
        assert!(resampler
            .output()
            .iter()
            .all(|value| (*value - 0.25).abs() < 1e-6));
    }

    #[test]
    fn stream_ahead_bpm_cancels_inside_envelope_blocks() {
        let checks = std::cell::Cell::new(0);
        let active = || {
            checks.set(checks.get() + 1);
            checks.get() < 4
        };
        let (bpm, key) = burrata_providers::media::analyze_pcm_while(
            &crate::key_analyzer::NativeKeyAnalyzer,
            &vec![0.5; BPM_PCM_RATE as usize * 32],
            &[],
            &active,
        );
        assert!(bpm.is_none() && key.is_none());
        assert_eq!(checks.get(), 4);
    }

    /// The native decoder has no Opus, so these downloads never got beats.
    #[test]
    fn a_downloaded_opus_song_gets_a_whole_song_grid() {
        let dir = tempfile::tempdir().unwrap();
        // Imports store the canonical path, and analysis accepts no other.
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let store = crate::open_test_store(&dir.path().join("t.sqlite")).unwrap();
        let clicks = r"aevalsrc=if(lt(mod(t+0.25\,0.5)\,0.02)\,sin(2*PI*1000*t)\,0):s=48000:d=30";
        for (id, codec) in [("flac", "flac"), ("opus", "libopus")] {
            let path = root.join(format!("{id}.{id}"));
            assert!(std::process::Command::new("ffmpeg")
                .args(["-nostdin", "-v", "error", "-f", "lavfi", "-i", clicks])
                .args(["-c:a", codec])
                .arg(&path)
                .status()
                .unwrap()
                .success());
            let track = Track {
                id: format!("fixture:{id}"),
                provider: "fixture".into(),
                provider_id: id.into(),
                artist: "Synthetic fixture".into(),
                title: "Clicks".into(),
                ..Track::default()
            };
            store.save_track(&track).unwrap();
            let save = |id: &str, path: &Path| {
                let asset = burrata_core::models::LocalAsset {
                    id: id.into(),
                    // A downloaded catalog song: the file's recording is not the track that plays.
                    recording_id: "catalog:fixture".into(),
                    path: path.to_string_lossy().into_owned(),
                    hash: burrata_core::file_identity::hash_file(path).unwrap(),
                    source_codec: id.into(),
                    final_codec: id.into(),
                    source_bitrate: None,
                    final_bitrate: None,
                    sample_rate: Some(48_000),
                    channels: Some(1),
                    bit_depth: None,
                    duration_seconds: Some(30.),
                    size_bytes: Some(std::fs::metadata(path).unwrap().len()),
                    bitrate_origin: None,
                    processing: "ready".into(),
                    track: track.clone(),
                };
                store.save_asset(&asset).unwrap();
            };
            save(id, &path);
            let grid = |id| registered_grid(&store, id, None, &|| true);
            let found = grid(id).unwrap_or_else(|| panic!("{id} has no grid"));
            assert!((55..=62).contains(&found.beat_count), "{id}: {found:?}");
            assert!(found.levels.is_some());
            assert_eq!(grid(id), Some(found), "the second play reads the cache");
            let rows = store
                .list_analysis_records_for_assets(&[id.to_owned()])
                .unwrap();
            // Library lists carry this payload.
            assert!(rows[0]["payload"]["analysis"]["beatGrid"]["levels"].is_null());

            let asset = store.get_asset_by_id(id).unwrap().unwrap();
            let resource = AnalysisResource::RegisteredAsset {
                asset_id: id.to_string(),
                recording_id: asset.recording_id,
                file_hash: asset.hash.clone(),
            };
            // Pause at the publication boundary with a copy of the old
            // synced grid. A reset must invalidate every outgoing write.
            let clock = store.file_beat_clock(&asset.hash).unwrap();
            let mut pending = read_asset_cache(&store, id, &asset.hash).unwrap().unwrap();
            let mut synced = store.synced_beats(&resource, |_| true).unwrap();
            synced.levels = pending.beat_grid.take().unwrap().levels;
            pending.beat_grid = Some(synced);
            store.reset_beats(&resource, "fixture", true).unwrap();
            assert!(store
                .publish_file_analysis(&pending, clock, Some(&[1, 2, 3]))
                .is_err());
            assert!(store.synced_beats(&resource, |_| true).is_none());
            assert!(store
                .list_analysis_records_for_assets(&[id.to_owned()])
                .unwrap()
                .is_empty());
            assert!(store.beat_levels(&asset.hash).unwrap().is_none());
            let newer = burrata_store::storage::beat_corrections::BeatCorrection {
                reference_ms: 215.,
                period_ms: 500.,
            };
            store.set_beat_correction("fixture", Some(newer)).unwrap();
            assert!(grid(id).is_some());
            assert_eq!(store.beat_correction("fixture").unwrap(), Some(newer));
            assert!(store.synced_beats(&resource, |_| true).is_some());
            assert!(grid(id).unwrap().levels.is_some());

            // Half a file is not the whole song.
            let cut = root.join(format!("cut.{id}"));
            let bytes = std::fs::read(&path).unwrap();
            std::fs::write(&cut, &bytes[..bytes.len() / 2]).unwrap();
            let cut_id = format!("cut-{id}");
            save(&cut_id, &cut);
            assert_eq!(grid(&cut_id), None);
        }
    }

    #[test]
    fn an_unchanged_file_is_read_once_and_reading_can_be_ended() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("song");
        std::fs::write(&path, vec![7; 200_000]).unwrap();
        let hash = format!("{:x}", Sha256::digest(vec![7; 200_000]));
        let check = |go: bool| checked_file(&path, &hash, &|| go);
        assert_eq!(check(false), None, "ended before it was read");
        assert_eq!(check(true), Some(()));
        assert_eq!(check(false), Some(()), "not read again");
        std::fs::write(&path, vec![8; 200_001]).unwrap();
        assert_eq!(check(false), None);
        assert_eq!(check(true), None, "other content");
    }

    #[test]
    fn a_grid_without_levels_does_not_hide_those_of_this_device() {
        let grid = |version, levels: Option<&str>| BeatGridMeasurement {
            method: Some(BeatGridMeasurement::MODEL.into()),
            version,
            first_beat_ms: 140.,
            beats_per_bar: 4,
            downbeat_offset_ms: None,
            downbeat_confidence: 0.,
            beat_count: 2,
            sections: vec![],
            beat_deltas_ms: vec![500],
            levels: levels.map(|values| burrata_core::analysis_model::BeatLevels {
                start_ms: 0.,
                values: values.into(),
            }),
        };
        let own = grid(3, Some("#[#"));
        for grids in [
            [own.clone(), grid(3, None)],
            [grid(3, None), own.clone()],
            [own.clone(), grid(2, None)],
        ] {
            assert_eq!(best_saved_grid(grids), Some(own.clone()));
        }
        let better = grid(4, Some("#[#"));
        assert_eq!(best_saved_grid([own, grid(4, None)]), Some(better));
        assert_eq!(best_saved_grid([]), None);
    }

    #[test]
    fn stream_ahead_cancelled_grid_cannot_publish_a_record() {
        let samples = vec![0.25; BPM_PCM_RATE as usize * 32];
        let mut capture = WholeTrackCapture::new_with_waveform(4, resource(), 32., 0.).unwrap();
        capture
            .push(PcmBatch {
                generation: 4,
                sample_rate: BPM_PCM_RATE,
                channels: 1,
                end_position_seconds: 32.,
                interleaved: &samples,
            })
            .unwrap();
        let checks = AtomicUsize::new(0);
        let result = capture.finish_while(32., "2026-10-25T12:00:00Z".into(), || {
            checks.fetch_add(1, Ordering::Relaxed) < 32
        });
        assert!(matches!(result, Err(AnalysisError::Cancelled)));
    }

    #[test]
    fn real_existing_bpm_estimator_runs_on_bounded_pcm_lane() {
        let sample_rate = BPM_PCM_RATE as usize;
        let period = sample_rate / 2;
        let pulse_samples = (0..sample_rate * 32)
            .map(|index| {
                let within_beat = index % period;
                if within_beat < sample_rate / 12 {
                    let time = index as f64 / sample_rate as f64;
                    ((2.0 * std::f64::consts::PI * 80.0 * time).sin()
                        * (-(within_beat as f64) / (sample_rate as f64 * 0.04)).exp())
                        as f32
                } else {
                    0.0
                }
            })
            .collect::<Vec<_>>();
        let (bpm, _) = burrata_providers::media::analyze_resampled_mono_pcm(
            crate::key_analyzer::native().as_ref(),
            &pulse_samples,
            &[],
        );
        let bpm = bpm.expect("regular pulse PCM should produce a whole-track estimate");
        assert!((bpm.bpm - 120.0).abs() <= 1.0, "{bpm:?}");
        assert!(bpm.confidence >= 0.9, "{bpm:?}");
        assert!((bpm.related_tempo_bpm.unwrap_or_default() - 60.0).abs() <= 1.0);
    }

    #[test]
    fn single_capture_produces_a_complete_bounded_waveform_with_bpm_key_record() {
        let sample_rate = BPM_PCM_RATE as usize;
        let period = sample_rate / 2;
        let samples = (0..sample_rate * 32)
            .map(|index| {
                let within_beat = index % period;
                if within_beat < sample_rate / 12 {
                    let time = index as f64 / sample_rate as f64;
                    ((2.0 * std::f64::consts::PI * 80.0 * time).sin()
                        * (-(within_beat as f64) / (sample_rate as f64 * 0.04)).exp())
                        as f32
                } else {
                    0.0
                }
            })
            .collect::<Vec<_>>();
        let mut capture = WholeTrackCapture::new_with_waveform(4, resource(), 32.0, 0.0).unwrap();
        capture
            .push(PcmBatch {
                generation: 4,
                sample_rate: BPM_PCM_RATE,
                channels: 1,
                end_position_seconds: 32.0,
                interleaved: &samples,
            })
            .unwrap();
        let record = capture.finish(32.0, "2026-10-25T12:00:00Z".into()).unwrap();
        let bpm = record
            .bpm
            .as_ref()
            .expect("known 120 BPM pulse should survive the stream capture pipeline");
        assert!((bpm.bpm - 120.0).abs() <= 1.0, "{bpm:?}");
        let waveform = record
            .waveform
            .as_ref()
            .expect("full-media capture has a waveform");
        assert_eq!(waveform.bin_count, STREAM_WAVEFORM_BINS);
        assert_eq!(waveform.bins.len(), STREAM_WAVEFORM_BINS);
        assert!(waveform.bins.iter().all(|bin| bin.min <= bin.max));
        record.validate().unwrap();
    }

    fn push_a_minor(capture: &mut WholeTrackCapture) {
        let sample_rate = 48_000_usize;
        let channels = 2_usize;
        let chunk_frames = sample_rate * 2;
        let chord_frequencies = [220.0, 261.6256, 329.6276];
        for chunk in 0..10 {
            let chunk_start_frame = chunk * chunk_frames;
            let mut interleaved = Vec::with_capacity(chunk_frames * channels);
            for frame in 0..chunk_frames {
                let absolute_frame = chunk_start_frame + frame;
                let time = absolute_frame as f64 / sample_rate as f64;
                let sample = (chord_frequencies
                    .iter()
                    .map(|frequency| (std::f64::consts::TAU * frequency * time).sin())
                    .sum::<f64>()
                    / chord_frequencies.len() as f64) as f32;
                interleaved.extend_from_slice(&[sample, sample]);
            }
            let end_position_seconds = (chunk + 1) as f64 * 2.0;
            capture
                .push(PcmBatch {
                    generation: 5,
                    sample_rate: sample_rate as u32,
                    channels: channels as u16,
                    end_position_seconds,
                    interleaved: &interleaved,
                })
                .unwrap();
        }
    }

    #[test]
    fn received_tempo_keeps_its_origin_when_only_key_is_detected() {
        use crate::observed_analysis::ObservedAnalysis;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.sqlite");
        let peer = crate::open_test_store(&dir.path().join("peer.sqlite")).unwrap();
        let mut tempo = result();
        tempo.duration_seconds = 20.;
        tempo.key = None;
        peer.offer_measurements(&resource(), &tempo).unwrap();
        let local_date = "2026-10-27T00:00:00Z";
        {
            let store = Arc::new(crate::open_test_store(&path).unwrap());
            store
                .beat_sync_apply("peer", &peer.beat_sync_page("local", "").unwrap())
                .unwrap();
            let mut capture = WholeTrackCapture::new(5, resource(), 20., 0.).unwrap();
            capture.set_beat_grid(false);
            capture.reuse(&store, None);
            push_a_minor(&mut capture);
            let record = capture.finish(20., local_date.into()).unwrap();
            ObservedAnalysis::new(store).cache_record(record).unwrap();
        }
        let store = Arc::new(crate::open_test_store(&path).unwrap());
        let record = ObservedAnalysis::new(store)
            .cached_resource(&resource())
            .unwrap();
        let applied = apply_analysis(
            &Track {
                id: resource().recording_id().into(),
                ..Default::default()
            },
            &record,
            &ApplyAnalysisSelection {
                fields: [AnalysisMetric::Bpm, AnalysisMetric::Key]
                    .into_iter()
                    .collect(),
                policies: BTreeMap::new(),
            },
        )
        .unwrap();
        assert_eq!(applied.bpm, Some(120.));
        assert_eq!(applied.key.as_deref(), Some("Am"));
        assert_eq!(applied.provenance["bpmAnalysis"]["source"], "device-sync");
        assert_eq!(
            applied.provenance["bpmAnalysis"]["measuredAt"],
            tempo.measured_at
        );
        assert_eq!(
            applied.provenance["keyAnalysis"]["source"],
            "decodedPlaybackPcm"
        );
        assert_eq!(applied.provenance["keyAnalysis"]["measuredAt"], local_date);
    }

    #[test]
    fn chunked_stereo_capture_recovers_known_a_minor_and_complete_waveform() {
        let mut capture = WholeTrackCapture::new_with_waveform(5, resource(), 20.0, 0.0).unwrap();

        push_a_minor(&mut capture);
        let record = capture.finish(20.0, "2026-10-27T00:00:00Z".into()).unwrap();
        let key = record
            .key
            .as_ref()
            .expect("known sustained A-minor chord should survive stereo chunked capture");
        assert_eq!(key.key, "Am", "{key:?}");
        assert_eq!(key.whole_track_key, "Am", "{key:?}");
        assert!(
            key.window_keys
                .iter()
                .flatten()
                .filter(|value| value.as_str() == "Am")
                .count()
                >= 3,
            "key consensus requires at least three matching windows: {key:?}"
        );
        let waveform = record.waveform.as_ref().expect("full capture has waveform");
        assert!(waveform.complete);
        assert_eq!(waveform.bin_count, STREAM_WAVEFORM_BINS);
        assert!(waveform.bins.iter().all(|bin| bin.min <= bin.max));
        record.validate().unwrap();
    }

    #[test]
    fn complete_waveform_survives_when_audio_has_no_confident_bpm_or_key() {
        let samples = vec![0.0; KEY_PCM_RATE as usize * 8];
        let mut capture = WholeTrackCapture::new_with_waveform(4, resource(), 8.0, 0.0).unwrap();
        capture
            .push(PcmBatch {
                generation: 4,
                sample_rate: KEY_PCM_RATE,
                channels: 1,
                end_position_seconds: 8.0,
                interleaved: &samples,
            })
            .unwrap();
        let record = capture.finish(8.0, "2026-10-26T00:00:00Z".into()).unwrap();
        assert!(record.bpm.is_none());
        assert!(record.key.is_none());
        assert!(record.waveform.as_ref().unwrap().complete);
        record.validate().unwrap();
        let mut no_measurements = record;
        no_measurements.waveform = None;
        assert_eq!(
            no_measurements.validate(),
            Err(AnalysisError::InvalidMeasurement)
        );
    }

    #[test]
    fn source_identity_digest_is_stable_and_does_not_take_a_url() {
        let one = stream_source_identity_digest("youtube", "video-1").unwrap();
        let two = stream_source_identity_digest("youtube", "video-2").unwrap();
        assert_ne!(one, two);
        assert_eq!(one.len(), 64);
        assert!(stream_source_identity_digest("youtube", " ").is_err());
    }

    #[test]
    fn stream_audio_variant_digest_is_stable_across_signed_refresh_metadata() {
        let first = StreamAudioVariant {
            format_id: Some("251".into()),
            codec: Some("OPUS".into()),
            mime_type: Some("Audio/WebM".into()),
            bitrate_kbps: Some(128.0),
            expected_content_length: Some(12_000_000),
            contains_video: Some(false),
        };
        let refreshed = StreamAudioVariant {
            bitrate_kbps: Some(127.5),
            expected_content_length: Some(12_000_000),
            ..first.clone()
        };
        assert_eq!(first.identity_sha256(), refreshed.identity_sha256());
        let changed_length = StreamAudioVariant {
            expected_content_length: Some(11_999_200),
            ..first.clone()
        };
        assert_ne!(first.identity_sha256(), changed_length.identity_sha256());

        let changed_format = StreamAudioVariant {
            format_id: Some("140".into()),
            codec: Some("aac".into()),
            mime_type: Some("audio/mp4".into()),
            ..first.clone()
        };
        assert_ne!(first.identity_sha256(), changed_format.identity_sha256());
        assert!(StreamAudioVariant::default().identity_sha256().is_none());
        assert!(StreamAudioVariant {
            format_id: Some("140".into()),
            codec: Some("aac".into()),
            expected_content_length: Some(0),
            ..StreamAudioVariant::default()
        }
        .identity_sha256()
        .is_none());
        assert!(StreamAudioVariant {
            format_id: Some("bad/id".into()),
            codec: Some("opus".into()),
            ..StreamAudioVariant::default()
        }
        .identity_sha256()
        .is_none());
    }

    #[test]
    fn stream_audio_variant_digest_matches_frontend_golden_value() {
        let variant = StreamAudioVariant {
            format_id: Some("140".into()),
            codec: Some("mp4a.40.2".into()),
            mime_type: Some("audio/mp4".into()),
            expected_content_length: Some(123_456),
            contains_video: Some(false),
            ..StreamAudioVariant::default()
        };
        assert_eq!(
            variant.identity_sha256().as_deref(),
            Some("d39cf402ad2591ff335487243ebe454a6972fc1ef87a43e72d1dad74392e60be")
        );
    }

    #[test]
    fn stream_audio_variant_uses_only_allowlisted_resolver_fields() {
        let variant = StreamAudioVariant::from_resolver_quality(&serde_json::json!({
            "formatId": "251",
            "codec": "Opus",
            "mimeType": "Audio/WebM",
            "bitrateKbps": 128,
            "expectedContentLength": 12000,
            "formatHasVideo": false,
            "url": "https://media.example.invalid/audio?token=secret",
            "headers": {"Authorization": "secret"}
        }))
        .unwrap();
        assert_eq!(variant.format_id.as_deref(), Some("251"));
        assert_eq!(variant.expected_content_length, Some(12_000));
        assert!(variant.identity_sha256().is_some());
        assert!(
            StreamAudioVariant::from_resolver_quality(&serde_json::json!({
                "formatId": "251",
                "codec": "Opus",
                "mimeType": "Audio/WebM",
                "expectedContentLength": "12000"
            }))
            .is_some()
        );
    }

    #[test]
    fn cache_is_version_and_source_bound_and_bounded() {
        let mut cache = StreamAnalysisCache::default();
        let first = result();
        first.validate().unwrap();
        cache.insert(first.clone()).unwrap();
        assert!(cache.get(&first.resource).is_some());
        let different = AnalysisResource::Stream {
            recording_id: first.resource.recording_id().into(),
            provider: "youtube".into(),
            source_identity_sha256: "b".repeat(64),
            audio_variant_sha256: Some("c".repeat(64)),
            playback_only: false,
        };
        assert!(cache.get(&different).is_none());
        for index in 0..MAX_CACHE_RECORDS + 4 {
            let mut row = result();
            row.resource = AnalysisResource::Stream {
                recording_id: format!("recording-{index}"),
                provider: "youtube".into(),
                source_identity_sha256: format!("{:064x}", index + 1),
                audio_variant_sha256: Some("c".repeat(64)),
                playback_only: false,
            };
            row.measured_at = format!("2026-10-25T12:{:02}:00Z", index % 60);
            cache.insert(row).unwrap();
        }
        assert_eq!(cache.records.len(), MAX_CACHE_RECORDS);
        cache.validate().unwrap();
    }

    #[test]
    fn durable_stream_cache_reuses_recording_across_variants_but_requires_duration_match() {
        let mut cache = StreamAnalysisCache::default();
        let first = result();
        cache.insert(first.clone()).unwrap();
        let changed_variant =
            first
                .resource
                .clone()
                .with_stream_audio_variant(Some(&StreamAudioVariant {
                    format_id: Some("251".into()),
                    codec: Some("opus".into()),
                    mime_type: Some("audio/webm".into()),
                    expected_content_length: Some(55_555),
                    ..Default::default()
                }));
        assert_eq!(
            first.resource.cache_identity().unwrap(),
            changed_variant.cache_identity().unwrap()
        );
        assert!(cache
            .get_for_duration(&changed_variant, first.duration_seconds)
            .is_some());
        assert!(cache
            .get_for_duration(&changed_variant, first.duration_seconds + 3.0)
            .is_none());

        let mut longer = first.clone();
        longer.duration_seconds += 3.0;
        longer.measured_at = "2026-10-28T00:00:00Z".into();
        cache.insert(longer).unwrap();
        assert!(cache
            .get_for_duration(&first.resource, first.duration_seconds)
            .is_some());
        assert!(cache
            .get_for_duration(&first.resource, first.duration_seconds + 3.0)
            .is_some());
    }

    #[test]
    fn variant_unknown_legacy_stream_rows_migrate_to_recording_identity() {
        let mut legacy = result();
        legacy.resource = AnalysisResource::Stream {
            recording_id: "catalog:recording-1".into(),
            provider: "youtube".into(),
            source_identity_sha256: "a".repeat(64),
            audio_variant_sha256: None,
            playback_only: false,
        };
        let persisted = serde_json::json!({
            "schemaVersion": SCHEMA_VERSION,
            "records": [legacy],
        });
        let cache: StreamAnalysisCache = serde_json::from_value(persisted).unwrap();
        cache.validate().unwrap();
        assert!(cache.get(&cache.records[0].resource).is_some());
        let mut new_cache = StreamAnalysisCache::default();
        new_cache.insert(cache.records[0].clone()).unwrap();
        let with_variant = cache.records[0]
            .resource
            .clone()
            .with_stream_audio_variant(Some(&StreamAudioVariant {
                format_id: Some("140".into()),
                codec: Some("aac".into()),
                mime_type: Some("audio/mp4".into()),
                ..Default::default()
            }));
        assert!(new_cache.get(&with_variant).is_some());
    }

    fn variant_unknown_result() -> WholeTrackAnalysis {
        let mut record = result();
        if let AnalysisResource::Stream {
            audio_variant_sha256,
            ..
        } = &mut record.resource
        {
            *audio_variant_sha256 = None;
        }
        record
    }

    #[test]
    fn session_only_stream_results_are_generation_and_resource_bound() {
        let mut sessions = SessionOnlyStreamAnalysisResults::default();
        let record = variant_unknown_result();
        let owner_generation = 41;
        let source = record.resource.clone();
        sessions.insert(owner_generation, record.clone()).unwrap();

        assert_eq!(
            sessions.get(owner_generation, &source),
            Some(record.clone())
        );
        assert!(sessions.get(owner_generation + 1, &source).is_none());
        assert!(sessions.get(0, &source).is_none());

        let other_source = AnalysisResource::Stream {
            recording_id: record.resource.recording_id().into(),
            provider: "youtube".into(),
            source_identity_sha256: "b".repeat(64),
            audio_variant_sha256: None,
            playback_only: false,
        };
        assert!(sessions.get(owner_generation, &other_source).is_none());

        let stable_variant =
            record
                .resource
                .clone()
                .with_stream_audio_variant(Some(&StreamAudioVariant {
                    format_id: Some("140".into()),
                    codec: Some("aac".into()),
                    mime_type: Some("audio/mp4".into()),
                    ..StreamAudioVariant::default()
                }));
        assert!(stable_variant.has_stable_audio_variant());
        assert!(sessions.get(owner_generation, &stable_variant).is_none());

        // Variant-unknown results with a stable provider/source identity are
        // valid durable records; callers can look them up across re-encoding.
        let mut persistent = StreamAnalysisCache::default();
        persistent.insert(record.clone()).unwrap();
        let reencoded =
            record
                .resource
                .clone()
                .with_stream_audio_variant(Some(&StreamAudioVariant {
                    format_id: Some("251".into()),
                    codec: Some("opus".into()),
                    ..StreamAudioVariant::default()
                }));
        assert!(persistent.get(&reencoded).is_some());

        sessions.remove_generation(owner_generation);
        assert!(sessions.is_empty());
    }

    #[test]
    fn session_only_results_reject_invalid_scope_radio_and_stable_variants() {
        let mut sessions = SessionOnlyStreamAnalysisResults::default();
        let valid = variant_unknown_result();
        assert_eq!(
            sessions.insert(0, valid.clone()),
            Err(AnalysisError::InvalidResource)
        );

        let mut radio = valid.clone();
        if let AnalysisResource::Stream { provider, .. } = &mut radio.resource {
            *provider = "radio".into();
        }
        assert_eq!(
            sessions.insert(42, radio),
            Err(AnalysisError::InvalidResource)
        );

        assert_eq!(
            sessions.insert(42, result()),
            Err(AnalysisError::InvalidResource)
        );

        let mut partial = valid;
        partial.coverage = 0.75;
        assert_eq!(
            sessions.insert(42, partial),
            Err(AnalysisError::InvalidMeasurement)
        );
        assert!(sessions.is_empty());
    }

    #[test]
    fn session_only_results_have_a_fixed_capacity_and_generation_pruning() {
        let mut sessions = SessionOnlyStreamAnalysisResults::default();
        let mut first_resource = None;
        for index in 1..=(MAX_SESSION_ONLY_STREAM_ANALYSES as u64 + 1) {
            let mut record = variant_unknown_result();
            record.resource = AnalysisResource::Stream {
                recording_id: format!("catalog:recording-{index}"),
                provider: "youtube".into(),
                source_identity_sha256: format!("{index:064x}"),
                audio_variant_sha256: None,
                playback_only: false,
            };
            if index == 1 {
                first_resource = Some(record.resource.clone());
            }
            sessions.insert(index, record).unwrap();
        }
        assert_eq!(sessions.len(), MAX_SESSION_ONLY_STREAM_ANALYSES);
        assert!(sessions.get(1, first_resource.as_ref().unwrap()).is_none());

        sessions.remove_older_than(MAX_SESSION_ONLY_STREAM_ANALYSES as u64);
        assert_eq!(sessions.len(), 2);
    }

    #[test]
    fn partial_playback_measurement_does_not_erase_valid_stream_waveform() {
        let mut cache = StreamAnalysisCache::default();
        let mut full = result();
        full.waveform = Some(StreamWaveform {
            analyzer_version: STREAM_WAVEFORM_ANALYZER_VERSION.into(),
            bin_count: STREAM_WAVEFORM_BINS,
            duration_seconds: full.duration_seconds,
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
            measured_at: full.measured_at.clone(),
        });
        cache.insert(full).unwrap();

        let mut playback_only = result();
        playback_only.waveform = None;
        playback_only.measured_at = "2026-10-25T12:01:00Z".into();
        cache.insert(playback_only).unwrap();
        assert!(cache.records[0].waveform.is_some());

        let mut different_duration = result();
        different_duration.duration_seconds = 181.0;
        different_duration.waveform = None;
        cache.insert(different_duration).unwrap();
        assert!(cache
            .get_for_duration(&result().resource, 181.0)
            .is_some_and(|record| record.waveform.is_none()));
        assert!(cache
            .get_for_duration(&result().resource, 180.0)
            .is_some_and(|record| record.waveform.is_some()));
    }

    #[test]
    fn analysis_resource_serializes_camel_case_and_reads_legacy_snake_case_fields() {
        let stream = resource();
        let serialized = serde_json::to_value(&stream).unwrap();
        assert_eq!(serialized["recordingId"], "catalog:recording-1");
        assert_eq!(serialized["sourceIdentitySha256"], "a".repeat(64));
        assert!(serialized.get("recording_id").is_none());
        assert!(serialized.get("source_identity_sha256").is_none());
        assert_eq!(
            serde_json::from_value::<AnalysisResource>(serde_json::json!({
                "kind":"stream",
                "recording_id":"catalog:recording-1",
                "provider":"youtube",
                "source_identity_sha256":"a".repeat(64)
            }))
            .unwrap(),
            stream.clone().with_stream_audio_variant(None)
        );
        assert_eq!(serialized["audioVariantSha256"], "c".repeat(64));
        assert!(!stream
            .clone()
            .with_stream_audio_variant(None)
            .has_stable_audio_variant());

        let asset = AnalysisResource::RegisteredAsset {
            asset_id: "asset-1".into(),
            recording_id: "catalog:recording-1".into(),
            file_hash: "b".repeat(64),
        };
        let serialized = serde_json::to_value(&asset).unwrap();
        assert_eq!(serialized["assetId"], "asset-1");
        assert_eq!(serialized["recordingId"], "catalog:recording-1");
        assert_eq!(serialized["fileHash"], "b".repeat(64));
        assert!(serialized.get("asset_id").is_none());
        assert!(serialized.get("recording_id").is_none());
        assert!(serialized.get("file_hash").is_none());
        assert_eq!(
            serde_json::from_value::<AnalysisResource>(serde_json::json!({
                "kind":"registeredAsset",
                "asset_id":"asset-1",
                "recording_id":"catalog:recording-1",
                "file_hash":"b".repeat(64)
            }))
            .unwrap(),
            asset
        );
    }

    #[test]
    fn legacy_snake_case_cache_vector_recomputes_identity_and_roundtrips_as_camel_case() {
        let mut row = result();
        row.resource = row.resource.with_stream_audio_variant(None);
        let legacy = serde_json::json!({
            "schemaVersion": SCHEMA_VERSION,
            "records": [{
                "schemaVersion": row.schema_version,
                "analyzerVersion": row.analyzer_version.clone(),
                "resource": {
                    "kind": "stream",
                    "recording_id": "catalog:recording-1",
                    "provider": "youtube",
                    "source_identity_sha256": "a".repeat(64)
                },
                "durationSeconds": row.duration_seconds,
                "scope": row.scope.clone(),
                "coverage": row.coverage,
                "measuredAt": row.measured_at.clone(),
                "bpm": row.bpm.clone(),
                "key": row.key.clone()
            }]
        });
        let mut cache: StreamAnalysisCache = serde_json::from_value(legacy).unwrap();
        cache.validate().unwrap();
        assert_eq!(cache.records.len(), 1);
        assert_eq!(cache.records[0].resource, row.resource);
        let identity_before_roundtrip = cache.records[0].resource.cache_identity().unwrap();
        assert!(cache.get(&row.resource).is_some());

        let reserialized = serde_json::to_value(&cache).unwrap();
        let serialized_resource = &reserialized["records"][0]["resource"];
        assert_eq!(serialized_resource["recordingId"], "catalog:recording-1");
        assert_eq!(serialized_resource["sourceIdentitySha256"], "a".repeat(64));
        assert!(serialized_resource.get("recording_id").is_none());
        assert!(serialized_resource.get("source_identity_sha256").is_none());

        let restored: StreamAnalysisCache = serde_json::from_value(reserialized).unwrap();
        restored.validate().unwrap();
        assert_eq!(restored.records.len(), 1);
        assert_eq!(
            restored.records[0].resource.cache_identity().unwrap(),
            identity_before_roundtrip
        );
        assert!(restored.get(&row.resource).is_some());
    }

    #[test]
    fn imported_and_manual_fields_are_preserved_without_explicit_replace() {
        let analysis = result();
        let track = Track {
            id: analysis.resource.recording_id().into(),
            bpm: Some(126.0),
            key: Some("C".into()),
            provenance: json!({"manualFields":{"key":true},"bpmSource":"catalog"}),
            ..Track::default()
        };
        let selection = ApplyAnalysisSelection {
            fields: [AnalysisMetric::Bpm, AnalysisMetric::Key]
                .into_iter()
                .collect(),
            policies: BTreeMap::new(),
        };
        let applied = apply_analysis(&track, &analysis, &selection).unwrap();
        assert_eq!(applied.bpm, Some(126.0));
        assert_eq!(applied.key.as_deref(), Some("C"));
        assert_eq!(applied.provenance["manualFields"]["key"], true);
    }

    #[test]
    fn even_a_blank_non_null_imported_key_is_preserved() {
        let analysis = result();
        let track = Track {
            id: analysis.resource.recording_id().into(),
            key: Some(String::new()),
            provenance: json!({"keySource":"catalog"}),
            ..Track::default()
        };
        let selection = ApplyAnalysisSelection {
            fields: [AnalysisMetric::Key].into_iter().collect(),
            policies: BTreeMap::new(),
        };
        let applied = apply_analysis(&track, &analysis, &selection).unwrap();
        assert_eq!(applied.key.as_deref(), Some(""));
        assert_eq!(applied.provenance["keySource"], "catalog");
    }

    #[test]
    fn explicit_replace_only_changes_selected_field_and_retains_previous_value() {
        let analysis = result();
        let track = Track {
            id: analysis.resource.recording_id().into(),
            bpm: Some(126.0),
            key: Some("C".into()),
            provenance: json!({"manualFields":{"key":true}}),
            ..Track::default()
        };
        let selection = ApplyAnalysisSelection {
            fields: [AnalysisMetric::Bpm, AnalysisMetric::Key]
                .into_iter()
                .collect(),
            policies: [(AnalysisMetric::Key, FieldPolicy::Replace)]
                .into_iter()
                .collect(),
        };
        let applied = apply_analysis(&track, &analysis, &selection).unwrap();
        assert_eq!(applied.bpm, Some(126.0));
        assert_eq!(applied.key.as_deref(), Some("Am"));
        assert!(applied.provenance["manualFields"].get("key").is_none());
        assert_eq!(
            applied.provenance["analysisReplacements"][0]["previousValue"],
            "C"
        );
    }

    #[test]
    fn capture_must_start_at_zero_and_reach_natural_end() {
        assert_eq!(
            WholeTrackCapture::new(1, resource(), 180.0, 12.0).unwrap_err(),
            AnalysisError::CaptureNotStartedAtTrackBeginning
        );
        let capture = WholeTrackCapture::new(1, resource(), 180.0, 0.0).unwrap();
        assert_eq!(
            capture
                .finish(0.0, "2026-10-25T12:00:00Z".into())
                .unwrap_err(),
            AnalysisError::IncompleteCapture
        );
    }

    #[test]
    fn capture_rejects_pcm_position_gap() {
        let mut capture = WholeTrackCapture::new(1, resource(), 180.0, 0.0).unwrap();
        let samples = vec![0.0_f32; 48_000 * 2];
        capture
            .push(PcmBatch {
                generation: 1,
                sample_rate: 48_000,
                channels: 2,
                end_position_seconds: 1.0,
                interleaved: &samples,
            })
            .unwrap();
        assert_eq!(
            capture
                .push(PcmBatch {
                    generation: 1,
                    sample_rate: 48_000,
                    channels: 2,
                    end_position_seconds: 3.0,
                    interleaved: &samples
                })
                .unwrap_err(),
            AnalysisError::DiscontinuousCapture
        );
    }

    #[test]
    fn progress_is_window_scoped_and_never_cacheable_before_verified_end() {
        let mut capture = WholeTrackCapture::new(2, resource(), 180.0, 0.0).unwrap();
        let samples = vec![0.0_f32; 48_000 * 2];
        capture
            .push(PcmBatch {
                generation: 2,
                sample_rate: 48_000,
                channels: 2,
                end_position_seconds: 1.0,
                interleaved: &samples,
            })
            .unwrap();
        let progress = capture.progress();
        assert_eq!(progress.scope, "playbackWindow");
        assert_eq!(progress.start_seconds, Some(0.0));
        assert_eq!(progress.end_seconds, Some(1.0));
        assert!(progress.continuous_so_far);
        assert!(!progress.cacheable);
        capture.invalidate();
        assert!(!capture.progress().continuous_so_far);
    }
}

/// Read blocks of interleaved samples until one is empty.
fn collect_mono(
    rate: u32,
    channels: u16,
    duration: Option<f64>,
    active: &dyn Fn() -> bool,
    mut read: impl FnMut(&mut Vec<f32>, usize) -> Option<()>,
) -> Option<MonoDownsampler> {
    let mut mono = MonoDownsampler::new(rate, KEY_PCM_RATE, channels).ok()?;
    // Avoid a capacity doubling near EOF for long tracks.
    if let Some(d) = duration {
        mono.output
            .try_reserve_exact(((d + 1.) * f64::from(KEY_PCM_RATE)) as usize)
            .ok()?;
    }
    let mut block = Vec::with_capacity(4096);
    let size = 1024 * usize::from(channels);
    loop {
        if !active() || mono.output.len() > KEY_PCM_RATE as usize * MAX_TRACK_SECONDS as usize {
            return None;
        }
        block.clear();
        read(&mut block, size)?;
        if block.is_empty() {
            return Some(mono);
        }
        mono.push_interleaved(&block).ok()?;
    }
}

/// Decode a local file with the configured FFmpeg. The open file is its stdin,
/// so this also works for Android documents that have no path.
fn ffmpeg_mono(
    store: &burrata_store::storage::Store,
    path: &Path,
    duration: Option<f64>,
    active: &dyn Fn() -> bool,
) -> Option<MonoDownsampler> {
    use std::process::{Command, Stdio};
    let settings = store.playback_settings().ok()?;
    let mut command = Command::new(burrata_providers::tools::executable(
        &settings.ffmpeg_path,
        "ffmpeg",
    ));
    burrata_providers::tools::configure_no_console(&mut command);
    let rate = KEY_PCM_RATE.to_string();
    command
        .args(["-nostdin", "-v", "error", "-threads", "1"])
        .args(["-filter_threads", "1", "-protocol_whitelist", "pipe"])
        .args(["-i", "pipe:0", "-map", "0:a:0", "-vn", "-ac", "1"])
        .args(["-ar", &rate, "-f", "f32le", "pipe:1"])
        .stdin(Stdio::from(burrata_core::local_source::open(path).ok()?))
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    decoded_mono(command, duration, FFMPEG_IDLE, active)
}

/// A decoder that gives nothing for this long is stuck.
const FFMPEG_IDLE: std::time::Duration = std::time::Duration::from_secs(30);

/// Collect the mono PCM a decoder process writes. Its pipe is read on a thread
/// of its own, so that a stuck process or file can neither outlast `active` nor
/// hold the song slot for more than `idle`.
fn decoded_mono(
    mut command: std::process::Command,
    duration: Option<f64>,
    idle: std::time::Duration,
    active: &dyn Fn() -> bool,
) -> Option<MonoDownsampler> {
    use std::sync::mpsc::{sync_channel, RecvTimeoutError};
    use std::time::{Duration, Instant};
    const STEP: Duration = Duration::from_millis(100);
    struct Reaped(Option<std::process::Child>);
    impl Drop for Reaped {
        fn drop(&mut self) {
            let Some(mut child) = self.0.take() else {
                return;
            };
            let _ = child.kill();
            // A process stuck in a read of a dead file dies only when that read ends.
            if !matches!(child.try_wait(), Ok(Some(_))) {
                let _ = std::thread::Builder::new()
                    .name("song-decoder-reap".into())
                    .spawn(move || child.wait());
            }
        }
    }
    let mut child = Reaped(Some(command.spawn().ok()?));
    let mut pcm = std::io::BufReader::new(child.0.as_mut()?.stdout.take()?);
    let (tx, rx) = sync_channel::<Option<Vec<f32>>>(4);
    const BLOCK: u64 = 1024 * 4;
    std::thread::Builder::new()
        .name("song-decoder-read".into())
        .spawn(move || loop {
            let mut bytes = Vec::with_capacity(BLOCK as usize);
            let block = pcm.by_ref().take(BLOCK).read_to_end(&mut bytes).ok();
            let block = block.map(|_| {
                bytes
                    .chunks_exact(4)
                    .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                    .collect::<Vec<_>>()
            });
            let last = block.as_ref().is_none_or(Vec::is_empty);
            if tx.send(block).is_err() || last {
                return;
            }
        })
        .ok()?;
    let mono = collect_mono(KEY_PCM_RATE, 1, duration, active, |block, _| {
        let since = Instant::now();
        loop {
            match rx.recv_timeout(STEP) {
                Ok(pcm) => {
                    block.extend(pcm?);
                    return Some(());
                }
                Err(RecvTimeoutError::Timeout) if active() && since.elapsed() < idle => {}
                Err(_) => return None,
            }
        }
    })?;
    let since = Instant::now();
    loop {
        if let Some(status) = child.0.as_mut()?.try_wait().ok()? {
            return status.success().then_some(mono);
        }
        if !active() || since.elapsed() >= idle {
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(all(test, unix))]
mod decoder_process_tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    fn shell(script: &str) -> Command {
        let mut command = Command::new("sh");
        command
            .args(["-c", script])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        command
    }

    #[test]
    fn a_stuck_decoder_ends_with_its_song_or_after_the_idle_time() {
        // Part of a block, then nothing more.
        let stuck = || shell("head -c 6000 /dev/zero; exec sleep 8");
        let start = Instant::now();
        let active = || start.elapsed() < Duration::from_millis(300);
        assert!(decoded_mono(stuck(), None, Duration::from_secs(60), &active).is_none());
        assert!(start.elapsed() < Duration::from_secs(4), "song change");
        let start = Instant::now();
        assert!(decoded_mono(stuck(), None, Duration::from_millis(300), &|| true).is_none());
        assert!(start.elapsed() < Duration::from_secs(4), "idle time");
        // It closed its output but does not exit.
        let start = Instant::now();
        let lingering = shell("exec >&-; exec sleep 8");
        assert!(decoded_mono(lingering, None, Duration::from_millis(300), &|| true).is_none());
        assert!(start.elapsed() < Duration::from_secs(4), "exit");
    }

    #[test]
    fn a_working_decoder_gives_every_sample_and_a_failed_one_none() {
        let idle = Duration::from_secs(30);
        let whole = shell("head -c 88200 /dev/zero");
        let mono = decoded_mono(whole, Some(1.), idle, &|| true).unwrap();
        assert_eq!(mono.output.len(), 22050);
        let failed = shell("head -c 88200 /dev/zero; exit 1");
        assert!(decoded_mono(failed, None, idle, &|| true).is_none());
    }
}

fn file_matches(path: &Path, hash: &str, active: &dyn Fn() -> bool) -> Option<()> {
    let mut f = burrata_core::local_source::open(path).ok()?;
    if f.metadata().ok()?.len() > MAX_ASSET_BYTES {
        return None;
    }
    let mut digest = Sha256::new();
    let mut buf = [0; 65536];
    while active() {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            return (format!("{:x}", digest.finalize()) == hash).then_some(());
        }
        digest.update(&buf[..n]);
    }
    None
}

/// Files whose content was checked, with what the file system said of them then.
type FileState = (u64, std::time::SystemTime, i64, i64);
static CHECKED_FILES: std::sync::Mutex<std::collections::VecDeque<(PathBuf, String, FileState)>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());

fn file_state(path: &Path) -> Option<FileState> {
    let meta = burrata_core::local_source::open(path)
        .ok()?
        .metadata()
        .ok()?;
    #[cfg(unix)]
    let changed = {
        use std::os::unix::fs::MetadataExt;
        (meta.ctime(), meta.ctime_nsec())
    };
    #[cfg(not(unix))]
    let changed = (0, 0);
    Some((meta.len(), meta.modified().ok()?, changed.0, changed.1))
}

/// As `file_matches`, but an unchanged file is read once.
fn checked_file(path: &Path, hash: &str, active: &dyn Fn() -> bool) -> Option<()> {
    let state = file_state(path)?;
    let known = |(p, h, s): &(PathBuf, String, FileState)| p == path && h == hash && *s == state;
    if CHECKED_FILES.lock().ok()?.iter().any(known) {
        return Some(());
    }
    file_matches(path, hash, active)?;
    // Changed while it was read: this check says nothing about it now.
    if file_state(path)? != state {
        return None;
    }
    let mut files = CHECKED_FILES.lock().ok()?;
    files.retain(|(p, _, _)| p != path);
    files.push_back((path.into(), hash.into(), state));
    if files.len() > 256 {
        files.pop_front();
    }
    Some(())
}

/// The grid with the longest context. The levels belong to the same audio, so they
/// are kept whichever grid has them: beats of another device come without.
pub fn best_saved_grid(
    grids: impl IntoIterator<Item = BeatGridMeasurement>,
) -> Option<BeatGridMeasurement> {
    let mut levels = None;
    let mut best: Option<BeatGridMeasurement> = None;
    for mut grid in grids {
        levels = levels.or(grid.levels.take());
        if best
            .as_ref()
            .is_none_or(|b| grid.model_frames() > b.model_frames())
        {
            best = Some(grid);
        }
    }
    best.map(|grid| BeatGridMeasurement { levels, ..grid })
}

/// Beats another device of the owner found in a file with these bytes.
fn synced_file_grid(
    store: &burrata_store::storage::Store,
    asset: &burrata_core::models::LocalAsset,
) -> Option<BeatGridMeasurement> {
    let resource = AnalysisResource::RegisteredAsset {
        asset_id: asset.id.clone(),
        recording_id: asset.recording_id.clone(),
        file_hash: asset.hash.clone(),
    };
    store.synced_beats(&resource, |found| {
        asset
            .duration_seconds
            .is_none_or(|d| (d - found).abs() <= 1.)
    })
}

/// The saved beats of a registered file that still holds those bytes. Never analyses.
/// Reading the file ends when `active` does.
pub fn saved_registered_grid(
    store: &burrata_store::storage::Store,
    asset_id: &str,
    file_hash: &str,
    active: &dyn Fn() -> bool,
) -> Option<BeatGridMeasurement> {
    let asset = store.get_asset_by_id(asset_id).ok()??;
    if asset.hash != file_hash || asset.track.playback_range.is_some() {
        return None;
    }
    let clock = store.file_beat_clock(file_hash).ok()?;
    let own = read_asset_cache(store, asset_id, file_hash)
        .ok()?
        .and_then(|r| r.beat_grid);
    let grid = best_saved_grid(own.into_iter().chain(synced_file_grid(store, &asset)))?;
    let path = Path::new(&asset.path);
    if !burrata_core::local_source::is_saf(path) {
        verified_asset_path(&asset.path).ok()?;
    }
    checked_file(path, file_hash, active)?;
    (store.file_beat_clock(file_hash).ok()? == clock).then_some(grid)
}

/// Analyze the registered content without changing library metadata. The
/// caller owns the worker, visibility lease and playback generation fence.
/// The playing track can carry another ID than the file's recording (a Spotify
/// row played from its download), so the asset alone names the audio.
pub fn registered_grid(
    store: &burrata_store::storage::Store,
    asset_id: &str,
    model_context: Option<usize>,
    active: &dyn Fn() -> bool,
) -> Option<BeatGridMeasurement> {
    use rodio::Source;
    use std::io::BufReader;
    let _slot = crate::beat_detection::song_slot(active)?;
    let asset = store.get_asset_by_id(asset_id).ok()??;
    if asset.track.playback_range.is_some() || !active() {
        return None;
    }
    if asset
        .duration_seconds
        .is_some_and(|d| !(8.0..=MAX_TRACK_SECONDS).contains(&d))
    {
        return None;
    }
    let path = Path::new(&asset.path);
    if !burrata_core::local_source::is_saf(path) {
        verified_asset_path(&asset.path).ok()?;
    }
    let matches = || file_matches(path, &asset.hash, active);
    matches()?;
    let clock = store.file_beat_clock(&asset.hash).ok()?;
    let current = || store.file_beat_clock(&asset.hash).ok() == Some(clock);
    let read = || read_asset_cache(store, asset_id, &asset.hash).ok();
    let enough = |g: &BeatGridMeasurement| {
        model_context.is_none_or(|n| crate::beat_detection::sufficient(g, n))
    };
    if let Some(grid) = read()?.and_then(|r| r.beat_grid).filter(enough) {
        return current().then_some(grid);
    }
    // Another device's beats come without levels: the file is read once for them.
    let synced = synced_file_grid(store, &asset).filter(enough);
    let file = burrata_core::local_source::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let mono =
        match crate::native_output::build_native_decoder(BufReader::new(Box::new(file)), Some(len))
        {
            Ok(mut decoder) => {
                let (rate, channels) = (decoder.sample_rate().get(), decoder.channels().get());
                let mono = collect_mono(
                    rate,
                    channels,
                    asset.duration_seconds,
                    active,
                    |block, size| {
                        block.extend(decoder.by_ref().take(size));
                        Some(())
                    },
                )?;
                if decoder
                    .failure_handle()
                    .is_some_and(|f| f.lock().map_or(true, |v| v.is_some()))
                {
                    return None;
                }
                mono
            }
            // The native decoder has no Opus. Playback uses FFmpeg for these
            // files, so the grid does too.
            Err(_) => ffmpeg_mono(store, path, asset.duration_seconds, active)?,
        };
    let duration = mono.output.len() as f64 / 22050.;
    if !(8.0..=MAX_TRACK_SECONDS).contains(&duration)
        || asset
            .duration_seconds
            .is_some_and(|d| (d - duration).abs() > 1.)
    {
        return None;
    }
    let resource = AnalysisResource::RegisteredAsset {
        asset_id: asset_id.into(),
        recording_id: asset.recording_id.clone(),
        file_hash: asset.hash.clone(),
    };
    let mut print = None;
    let mut grid = if let Some(grid) = synced {
        Some(grid)
    } else if let Some(limit) = model_context {
        let versions = crate::beat_reuse::Versions::new(store, &resource, mono.output());
        versions.beats(mono.output(), limit, active).or_else(|| {
            let grid = crate::beat_detection::whole_grid(mono.output(), limit, active)?;
            print = versions.print_for(&grid);
            Some(grid)
        })
    } else {
        burrata_providers::media::beat_grid_while(mono.output(), active)
    }?;
    grid.levels = crate::beat_levels::curve(mono.output());
    drop(mono);
    matches()?;
    let mut record = read()?.unwrap_or_else(|| WholeTrackAnalysis {
        schema_version: SCHEMA_VERSION,
        analyzer_version: ANALYZER_VERSION.into(),
        resource,
        duration_seconds: duration,
        scope: "wholeTrack".into(),
        coverage: 1.,
        measured_at: chrono::Utc::now().to_rfc3339(),
        bpm: None,
        key: None,
        waveform: None,
        beat_grid: None,
    });
    if let Some(saved) = record
        .beat_grid
        .filter(|g| g.model_frames() > grid.model_frames())
    {
        return current().then_some(saved);
    }
    record.beat_grid = Some(grid.clone());
    record.validate().ok()?;
    if !active() {
        return None;
    }
    store
        .publish_file_analysis(&record, clock, print.as_deref())
        .ok()?;
    Some(grid)
}

/// Server rendition IDs already include the catalog duration. Some servers
/// round that duration to whole seconds, while the decoder reports exact EOF.
pub(crate) fn cache_duration_matches(
    resource: &AnalysisResource,
    expected: f64,
    actual: f64,
) -> bool {
    (actual - expected).abs() <= 0.05_f64.max(expected * 0.001)
        || (matches!(resource,AnalysisResource::Stream{provider,..} if matches!(provider.as_str(),"subsonic"|"jellyfin"))
            && StreamDurationPrecision::RoundedToSecond.accepts(expected, actual))
}
