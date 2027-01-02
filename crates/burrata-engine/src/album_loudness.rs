//! Album loudness derived from per-track measurements.
//!
//! An album's gain is computed automatically once every track of the album
//! has a measurement: a local-file analysis or a passive/background stream
//! measurement of the source that plays. Until then the per-track gain applies
//! and Track info says "N of M tracks measured".
//!
//! The album level is the duration-weighted energy mean of the track levels
//! (the BS.1770 programme level of the whole album is within a few tenths of a
//! LU of this for ordinary albums), and the album peak is the loudest track
//! peak, so album gain never clips any member. Nothing here reads audio; the
//! background job fetches missing streams quietly through the same resolver
//! playback uses, at low priority, without starting playback.

use crate::{
    loudness::{
        AudioRange, GainDecision, LoudnessMeasurement, LoudnessResourceIdentity,
        MeasurementProvenance, NormalizationMode,
    },
    loudness_manager::{LoudnessSettings, LoudnessStatus, LoudnessStatusKind, MeasureOnlineSongs},
    stream_loudness::{self, StreamMeasurement},
};
use burrata_core::models::Track;
use burrata_providers::{acquisition::AcquisitionManager, playback_sources};
use burrata_store::storage::Store;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command, sync::watch};

// PlaybackService installs a shared runtime in tests. Keep the album listener
// and its jobs on the caller's runtime so paused time drives both together.
#[cfg(not(test))]
pub(crate) use burrata_core::rt::spawn as spawn_album_task;
#[cfg(test)]
pub(crate) use tokio::spawn as spawn_album_task;

/// Derived summaries are regenerable cache records, never user data.
pub const DERIVED_NAMESPACE: &str = "album-loudness-v1";
pub const MAX_ALBUM_TRACKS: usize = 200;
const MAX_RETAINED_JOBS: usize = 8;
const MEASURE_RATE: u32 = 48_000;
const PCM_READ_BYTES: usize = 64 * 1024;
const MAX_TRACK_SECONDS: f64 = 15.0 * 60.0;

/// What a client sends for each album track. It is projected onto a fresh
/// URL-free `Track`: no path, page address or tag is trusted from the caller.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlbumTrackContext {
    pub id: String,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub provider_id: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub album: Option<String>,
    #[serde(default)]
    pub album_artist: Option<String>,
    #[serde(default)]
    pub duration_seconds: Option<f64>,
    #[serde(default)]
    pub isrc: Option<String>,
    #[serde(default)]
    pub asset_id: Option<String>,
    #[serde(default)]
    pub track_number: Option<u32>,
    #[serde(default)]
    pub track_total: Option<u32>,
}

impl AlbumTrackContext {
    pub fn into_track(self, store: &Store) -> Result<Track, String> {
        let bounded =
            |value: &str, max: usize| value.len() <= max && !value.chars().any(char::is_control);
        let optional = |value: Option<String>, max: usize| -> Result<Option<String>, String> {
            match value {
                Some(value) if bounded(&value, max) => Ok(Some(value)),
                Some(_) => Err("Album track metadata exceeds its bounds".to_owned()),
                None => Ok(None),
            }
        };
        if self.id.trim().is_empty()
            || !bounded(&self.id, 512)
            || !bounded(&self.provider, 64)
            || !bounded(&self.provider_id, 512)
            || self.provider_id.contains("://")
            || self.provider == "radio"
            || !bounded(&self.artist, 512)
            || !bounded(&self.title, 512)
        {
            return Err("Album track metadata is invalid".into());
        }
        let asset_id = match self.asset_id {
            Some(id) if !id.is_empty() => {
                store
                    .get_asset_by_id(&id)
                    .map_err(|error| error.to_string())?
                    .ok_or("An album track's local file is no longer registered")?;
                Some(id)
            }
            _ => None,
        };
        Ok(Track {
            id: self.id,
            provider: self.provider,
            provider_id: self.provider_id,
            artist: self.artist,
            title: self.title,
            version: optional(self.version, 256)?,
            album: optional(self.album, 512)?,
            album_artist: optional(self.album_artist, 512)?,
            duration_seconds: self.duration_seconds.filter(|value| {
                value.is_finite() && *value > 0.0 && *value <= MAX_TRACK_SECONDS * 4.0
            }),
            isrc: optional(self.isrc, 32)?,
            track_number: self.track_number,
            track_total: self.track_total,
            asset_id,
            ..Track::default()
        })
    }
}

/// The part of a track that identifies its measurement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlbumMemberRef {
    pub track_id: String,
    #[serde(default)]
    pub asset_id: Option<String>,
    #[serde(default)]
    pub duration_seconds: Option<f64>,
    /// A queue track that plays a registered file but carries no asset id.
    #[serde(default, skip_serializing)]
    pub local_path: Option<String>,
}

impl AlbumMemberRef {
    pub fn from_track(track: &Track) -> Self {
        Self {
            track_id: track.id.clone(),
            asset_id: track.asset_id.clone(),
            duration_seconds: track.duration_seconds,
            local_path: track.local_path.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MemberSource {
    Local,
    Stream,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberMeasurement {
    pub track_id: String,
    pub source: MemberSource,
    pub integrated_lufs: f64,
    pub true_peak_dbtp: Option<f64>,
    pub weight_seconds: f64,
}

/// "N of M tracks measured", carried by the playback loudness status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlbumLoudnessProgress {
    pub measured: usize,
    pub total: usize,
    pub complete: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlbumLoudnessSummary {
    pub measured: usize,
    pub total: usize,
    pub complete: bool,
    /// Present only when `complete`.
    pub album_lufs: Option<f64>,
    pub album_true_peak_dbtp: Option<f64>,
    /// Tracks without a measurement yet (ids).
    pub missing_track_ids: Vec<String>,
}

impl AlbumLoudnessSummary {
    pub fn progress(&self) -> AlbumLoudnessProgress {
        AlbumLoudnessProgress {
            measured: self.measured,
            total: self.total,
            complete: self.complete,
        }
    }
}

/// Measurements for the members, in member order. Stream records are found by
/// recording id and checked against the currently resolved audio.
pub fn member_measurements(
    store: &Store,
    members: &[AlbumMemberRef],
) -> Vec<Option<MemberMeasurement>> {
    let asset_ids = members
        .iter()
        .map(|member| {
            member
                .asset_id
                .clone()
                .filter(|id| !id.is_empty())
                .or_else(|| {
                    let path = member.local_path.as_deref()?;
                    store
                        .get_asset_by_path(path)
                        .ok()
                        .flatten()
                        .map(|asset| asset.id)
                })
        })
        .collect::<Vec<_>>();
    let stream_ids = members
        .iter()
        .zip(&asset_ids)
        .filter(|(member, asset)| asset.is_none() && member.local_path.is_none())
        .map(|(member, _)| member.track_id.clone())
        .collect::<Vec<_>>();
    let mut streams: HashMap<String, stream_loudness::StreamLoudnessRecord> = HashMap::new();
    if let Ok(rows) = store.find_analysis_cache_records_by_field(
        stream_loudness::NAMESPACE,
        "recordingId",
        &stream_ids,
    ) {
        for row in rows {
            // Newest first: the first valid record per recording wins.
            let Ok(audio) = serde_json::from_value::<crate::stream_analysis::AnalysisResource>(
                row["exactAudio"].clone(),
            ) else {
                continue;
            };
            if !matches!(&audio, crate::stream_analysis::AnalysisResource::Stream { provider, recording_id, source_identity_sha256, .. }
                if row["provider"] == provider.as_str() && row["recordingId"] == recording_id.as_str()
                    && row["sourceIdentitySha256"] == source_identity_sha256.as_str())
                || !store.matches_bound_stream(&audio)
            {
                continue;
            }
            if let Ok(record) = serde_json::from_value::<stream_loudness::StreamLoudnessRecord>(row)
            {
                if record.validate() {
                    streams.entry(record.recording_id.clone()).or_insert(record);
                }
            }
        }
    }
    members
        .iter()
        .zip(asset_ids)
        .map(|(member, asset_id)| match asset_id.as_deref() {
            Some(asset_id) => local_measurement(store, member, asset_id),
            None if member.local_path.is_some() => None,
            None => {
                let local = streams.get(&member.track_id);
                let (integrated_lufs, peak, duration) = if let Some(level) =
                    store.bound_stream_loudness_after(&member.track_id, local)
                {
                    (
                        level["integratedLufs"].as_f64()?,
                        level["truePeakDbtp"].as_f64()?,
                        level["durationSeconds"].as_f64()?,
                    )
                } else {
                    let record = local?;
                    (
                        record.integrated_lufs,
                        record.true_peak_dbtp,
                        record.duration_seconds,
                    )
                };
                Some(MemberMeasurement {
                    track_id: member.track_id.clone(),
                    source: MemberSource::Stream,
                    integrated_lufs,
                    true_peak_dbtp: Some(peak),
                    weight_seconds: positive(member.duration_seconds)
                        .or_else(|| positive(Some(duration)))
                        .unwrap_or(1.0),
                })
            }
        })
        .collect()
}

fn positive(value: Option<f64>) -> Option<f64> {
    value.filter(|value| value.is_finite() && *value > 0.0)
}

fn local_measurement(
    store: &Store,
    member: &AlbumMemberRef,
    asset_id: &str,
) -> Option<MemberMeasurement> {
    let asset = store.get_asset_by_id(asset_id).ok()??;
    let resource = LoudnessResourceIdentity::track(
        asset.id.clone(),
        asset.hash.clone(),
        AudioRange::WHOLE_FILE,
    );
    let record = crate::loudness_manager::cached_record(store, &resource, None)
        .ok()
        .flatten()?;
    let lufs = record.playback_integrated_lufs_for_route(true)?;
    Some(MemberMeasurement {
        track_id: member.track_id.clone(),
        source: MemberSource::Local,
        integrated_lufs: lufs,
        true_peak_dbtp: record.playback_true_peak_bound_dbtp(true),
        weight_seconds: positive(member.duration_seconds)
            .or_else(|| positive(asset.duration_seconds))
            .unwrap_or(1.0),
    })
}

/// Duration-weighted energy mean of the track levels.
pub fn combine_levels(levels: &[(f64, f64)]) -> Option<f64> {
    let total: f64 = levels.iter().map(|(_, weight)| *weight).sum();
    if levels.is_empty() || !total.is_finite() || total <= 0.0 {
        return None;
    }
    let energy: f64 = levels
        .iter()
        .map(|(lufs, weight)| weight * 10f64.powf(lufs / 10.0))
        .sum::<f64>()
        / total;
    let lufs = 10.0 * energy.log10();
    lufs.is_finite().then_some(lufs)
}

/// `expected_total` is the album's track count when the caller knows it
/// (queue context, release listing). It can only raise the total, so a partial
/// list is never reported complete.
pub fn summarize(
    store: &Store,
    members: &[AlbumMemberRef],
    expected_total: usize,
) -> AlbumLoudnessSummary {
    let measurements = member_measurements(store, members);
    summarize_measurements(members, &measurements, expected_total)
}

pub fn summarize_measurements(
    members: &[AlbumMemberRef],
    measurements: &[Option<MemberMeasurement>],
    expected_total: usize,
) -> AlbumLoudnessSummary {
    let total = members.len().max(expected_total);
    let measured_members = measurements.iter().flatten().collect::<Vec<_>>();
    let measured = measured_members.len();
    let missing_track_ids = members
        .iter()
        .zip(measurements)
        .filter(|(_, measurement)| measurement.is_none())
        .map(|(member, _)| member.track_id.clone())
        .collect::<Vec<_>>();
    let complete = total >= 2 && measured == total && missing_track_ids.is_empty();
    let (album_lufs, peak) = if complete {
        let levels = measured_members
            .iter()
            .map(|m| (m.integrated_lufs, m.weight_seconds))
            .collect::<Vec<_>>();
        let peak = measured_members
            .iter()
            .map(|m| m.true_peak_dbtp)
            .collect::<Option<Vec<_>>>()
            .and_then(|peaks| peaks.into_iter().reduce(f64::max));
        (combine_levels(&levels), peak)
    } else {
        (None, None)
    };
    AlbumLoudnessSummary {
        measured,
        total,
        complete: complete && album_lufs.is_some(),
        album_lufs,
        album_true_peak_dbtp: peak,
        missing_track_ids,
    }
}

/// Keep the finished summary in the regenerable cache so a restart need not
/// recompute it. Best effort; the summary is always derivable.
pub fn remember(store: &Store, members: &[AlbumMemberRef], summary: &AlbumLoudnessSummary) {
    if !summary.complete {
        return;
    }
    let mut ids = members
        .iter()
        .map(|member| member.track_id.as_str())
        .collect::<Vec<_>>();
    ids.sort_unstable();
    let key = format!("{:x}", Sha256::digest(ids.join("\n").as_bytes()));
    if let Ok(payload) = serde_json::to_value(summary) {
        let _ = store.write_analysis_cache_record(DERIVED_NAMESPACE, &key, &payload, None);
    }
}

/// The playback status for album mode once the album is complete: the target
/// level minus the album level, limited by the loudest track peak and the
/// user's boost limit. `None` while any track lacks a measurement.
pub fn album_status(
    settings: &LoudnessSettings,
    summary: &AlbumLoudnessSummary,
    resource_key: Option<String>,
) -> Option<LoudnessStatus> {
    if settings.mode != NormalizationMode::Album || !summary.complete {
        return None;
    }
    let policy = settings.gain_policy().ok()?;
    let lufs = summary.album_lufs?;
    match (LoudnessMeasurement {
        integrated_lufs: lufs,
        true_peak_dbtp: None,
    })
    .decide_gain_with_output_peak_bound(
        summary.album_true_peak_dbtp,
        policy,
        NormalizationMode::Album,
    ) {
        GainDecision::ApplyDb(gain) => Some(LoudnessStatus {
            mode: NormalizationMode::Album,
            status: LoudnessStatusKind::Applied,
            applied_gain_db: gain,
            measurement_source: Some(MeasurementProvenance::AlbumDerived),
            reason: None,
            source_resource_key: resource_key,
            stream: None,
            album: Some(summary.progress()),
        }),
        _ => None,
    }
}

// ------------------------------------------------------------ background job

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlbumMeasureResult {
    pub track_id: String,
    /// queued | running | measured | already-measured | failed | cancelled
    pub status: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlbumMeasureJob {
    pub job_id: String,
    /// queued | running | completed | cancelled | failed
    pub state: String,
    pub total: usize,
    pub completed: usize,
    pub results: Vec<AlbumMeasureResult>,
    pub summary: Option<AlbumLoudnessSummary>,
}

struct JobEntry {
    automatic: bool,
    snapshot: AlbumMeasureJob,
    cancel: watch::Sender<bool>,
}

#[cfg(test)]
type RecordingResolver =
    tokio::sync::mpsc::UnboundedSender<(String, tokio::sync::oneshot::Sender<()>)>;

#[derive(Default)]
pub struct AlbumLoudnessJobs {
    jobs: Mutex<HashMap<String, JobEntry>>,
    pub(crate) finished: tokio::sync::Notify,
    #[cfg(test)]
    pub(crate) network: std::sync::OnceLock<watch::Sender<(bool, bool, i64)>>,
    #[cfg(test)]
    pub(crate) probes: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    pub(crate) unmetered_now: std::sync::OnceLock<fn() -> bool>,
    #[cfg(test)]
    pub(crate) record_resolutions: std::sync::OnceLock<RecordingResolver>,
}

impl AlbumLoudnessJobs {
    /// Whether a job waits for or runs in a worker of this process.
    pub fn active(&self) -> bool {
        self.jobs.lock().is_ok_and(|jobs| {
            jobs.values().any(|job| {
                matches!(
                    job.snapshot.state.as_str(),
                    "queued" | "running" | "cancelling"
                )
            })
        })
    }

    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Validate and describe what a start would do (no work).
    pub fn plan(
        store: &Store,
        tracks: &[Track],
    ) -> Result<(AlbumLoudnessSummary, Vec<String>), String> {
        validate_tracks(tracks)?;
        let members = tracks
            .iter()
            .map(AlbumMemberRef::from_track)
            .collect::<Vec<_>>();
        let summary = summarize(store, &members, 0);
        let missing = summary.missing_track_ids.clone();
        Ok((summary, missing))
    }

    pub fn start(
        self: &Arc<Self>,
        store: Arc<Store>,
        acquisition: Arc<AcquisitionManager>,
        tracks: Vec<Track>,
        local_tools: Option<(std::path::PathBuf, std::path::PathBuf)>,
    ) -> Result<AlbumMeasureJob, String> {
        validate_tracks(&tracks)?;
        self.start_batch(store, acquisition, tracks, local_tools, None)
    }

    // Automatic batches can be just one missing track. Never publish a
    // partial batch as a complete album.
    pub(crate) fn start_batch(
        self: &Arc<Self>,
        store: Arc<Store>,
        acquisition: Arc<AcquisitionManager>,
        tracks: Vec<Track>,
        local_tools: Option<(std::path::PathBuf, std::path::PathBuf)>,
        policy: Option<MeasureOnlineSongs>,
    ) -> Result<AlbumMeasureJob, String> {
        let automatic = policy.is_some();
        let job_id = uuid::Uuid::new_v4().to_string();
        let (cancel, cancel_rx) = watch::channel(false);
        let snapshot = AlbumMeasureJob {
            job_id: job_id.clone(),
            state: "queued".into(),
            total: tracks.len(),
            completed: 0,
            results: tracks
                .iter()
                .map(|track| AlbumMeasureResult {
                    track_id: track.id.clone(),
                    status: "queued".into(),
                    error: None,
                })
                .collect(),
            summary: None,
        };
        {
            let mut jobs = self
                .jobs
                .lock()
                .map_err(|_| "Album loudness jobs are unavailable")?;
            if jobs
                .values()
                .any(|entry| matches!(entry.snapshot.state.as_str(), "queued" | "running"))
            {
                return Err("Finish or cancel the album measurement already running".into());
            }
            // All jobs are finished. Keep one listener result separately from
            // the API history so a long album cannot evict unpolled results.
            let limit = if automatic { 1 } else { MAX_RETAINED_JOBS };
            let mut history = jobs
                .iter()
                .filter(|(_, entry)| entry.automatic == automatic);
            if let Some((id, _)) = history.nth(limit - 1) {
                let expired = id.clone();
                jobs.remove(&expired);
            }
            jobs.insert(
                job_id.clone(),
                JobEntry {
                    automatic,
                    snapshot: snapshot.clone(),
                    cancel,
                },
            );
        }
        let manager = self.clone();
        spawn_album_task(async move {
            manager.set_state(&job_id, "running");
            let members = tracks
                .iter()
                .map(AlbumMemberRef::from_track)
                .collect::<Vec<_>>();
            for (index, track) in tracks.iter().enumerate() {
                if *cancel_rx.borrow() {
                    break;
                }
                manager.set_item(&job_id, index, "running", None);
                let before = member_measurements(&store, std::slice::from_ref(&members[index]));
                let outcome = if before.first().is_some_and(Option::is_some) {
                    Ok("already-measured")
                } else if track.asset_id.is_none()
                    && policy == Some(MeasureOnlineSongs::Wifi)
                    && !manager.wifi_allowed()
                {
                    // The network may have changed since the listener sampled it.
                    manager.cancel(&job_id);
                    break;
                } else {
                    measure_track(
                        #[cfg(test)]
                        manager.record_resolutions.get(),
                        &store,
                        &acquisition,
                        track,
                        local_tools.as_ref(),
                        cancel_rx.clone(),
                    )
                    .await
                    .map(|_| "measured")
                };
                match outcome {
                    Ok(status) => manager.set_item(&job_id, index, status, None),
                    Err(error) if *cancel_rx.borrow() => {
                        let _ = error;
                        manager.set_item(&job_id, index, "cancelled", None)
                    }
                    Err(error) => manager.set_item(&job_id, index, "failed", Some(error)),
                }
                if automatic {
                    continue;
                }
                let summary = summarize(&store, &members, 0);
                remember(&store, &members, &summary);
                manager.set_summary(&job_id, summary);
            }
            let state = if *cancel_rx.borrow() {
                "cancelled"
            } else {
                "completed"
            };
            manager.set_state(&job_id, state);
            manager.finished.notify_one();
        });
        Ok(snapshot)
    }

    fn wifi_allowed(&self) -> bool {
        #[cfg(test)]
        if let Some(check) = self.unmetered_now.get() {
            return check();
        }
        #[cfg(target_os = "android")]
        return burrata_core::audio_quality::UNMETERED_NOW
            .get()
            .is_some_and(|check| check());
        #[cfg(not(target_os = "android"))]
        true
    }

    pub fn get(&self, job_id: &str) -> Option<AlbumMeasureJob> {
        self.jobs
            .lock()
            .ok()?
            .get(job_id)
            .map(|entry| entry.snapshot.clone())
    }

    /// True when the job exists (cancelled now or already over).
    pub fn cancel(&self, job_id: &str) -> Option<bool> {
        let jobs = self.jobs.lock().ok()?;
        let entry = jobs.get(job_id)?;
        if matches!(entry.snapshot.state.as_str(), "queued" | "running") {
            entry.cancel.send_replace(true);
            Some(true)
        } else {
            Some(false)
        }
    }

    fn set_state(&self, job_id: &str, state: &str) {
        if let Ok(mut jobs) = self.jobs.lock() {
            if let Some(entry) = jobs.get_mut(job_id) {
                entry.snapshot.state = state.into();
            }
        }
    }

    fn set_summary(&self, job_id: &str, summary: AlbumLoudnessSummary) {
        if let Ok(mut jobs) = self.jobs.lock() {
            if let Some(entry) = jobs.get_mut(job_id) {
                entry.snapshot.summary = Some(summary);
            }
        }
    }

    fn set_item(&self, job_id: &str, index: usize, status: &str, error: Option<String>) {
        if let Ok(mut jobs) = self.jobs.lock() {
            if let Some(entry) = jobs.get_mut(job_id) {
                if let Some(item) = entry.snapshot.results.get_mut(index) {
                    item.status = status.into();
                    item.error = error;
                }
                entry.snapshot.completed = entry
                    .snapshot
                    .results
                    .iter()
                    .filter(|item| !matches!(item.status.as_str(), "queued" | "running"))
                    .count();
            }
        }
    }
}

pub(crate) fn validate_tracks(tracks: &[Track]) -> Result<(), String> {
    if !(2..=MAX_ALBUM_TRACKS).contains(&tracks.len()) {
        return Err(format!("Give 2 to {MAX_ALBUM_TRACKS} tracks of one album"));
    }
    let mut seen = HashSet::new();
    for track in tracks {
        if track.id.trim().is_empty() || track.id.len() > 512 || !seen.insert(track.id.as_str()) {
            return Err("Album tracks need unique ids".into());
        }
        if track.playback_range.is_some() {
            return Err("Excerpts and chapters cannot be part of an album measurement".into());
        }
    }
    Ok(())
}

async fn measure_track(
    #[cfg(test)] record: Option<&RecordingResolver>,
    store: &Arc<Store>,
    acquisition: &AcquisitionManager,
    track: &Track,
    local_tools: Option<&(std::path::PathBuf, std::path::PathBuf)>,
    cancel: watch::Receiver<bool>,
) -> Result<(), String> {
    if let Some(asset_id) = track.asset_id.as_deref() {
        let Some((ffmpeg, ffprobe)) = local_tools else {
            return Err("Local file analysis tools are not available on this host".into());
        };
        crate::loudness_manager::analyze_selected_assets(
            store.clone(),
            vec![asset_id.to_owned()],
            ffmpeg.clone(),
            ffprobe.clone(),
            cancel,
        )
        .await
        .map(|_| ())
    } else {
        #[cfg(test)]
        if let Some(record) = record {
            let (release, waiting) = tokio::sync::oneshot::channel();
            record.send((track.id.clone(), release)).unwrap();
            let mut cancel = cancel;
            tokio::select! {
                _ = waiting => {}
                _ = cancel.wait_for(|value| *value) => {}
            }
            return Err("Test resolver stopped before download".into());
        }
        measure_stream_track(store, acquisition, track, cancel).await
    }
}

/// Fetch one stream quietly and store its loudness for the source that
/// resolves for it. No playback, one decoder at low priority.
pub async fn measure_stream_track(
    store: &Arc<Store>,
    acquisition: &AcquisitionManager,
    track: &Track,
    mut cancel: watch::Receiver<bool>,
) -> Result<(), String> {
    let mut resolver_track = track.clone();
    resolver_track.local_path = None;
    resolver_track.asset_id = None;
    let resolve = playback_sources::resolve_with_trace_context(
        store,
        acquisition,
        &resolver_track,
        None,
        cancel.clone(),
        None,
        None,
        None,
    );
    let resolved = tokio::select! {
        biased;
        _ = cancel.wait_for(|stop| *stop) => return Err("Measuring cancelled".into()),
        result = resolve => result.map_err(|_| "No playable source could be resolved".to_owned())?,
    };
    if resolved.station.is_some() || resolved.source.cenc.is_some() {
        return Err("Radio and encrypted sources cannot be measured".into());
    }
    let identity = stream_loudness::bind_resolution(
        store,
        &resolver_track,
        resolved.candidate.as_ref(),
        &resolved.quality,
    )
    .filter(|identity| identity.audio.is_some())
    .ok_or("This source has no stable identity to store a measurement for")?;
    if stream_loudness::load_record(store, &identity).is_some() {
        return Ok(());
    }
    let duration = resolved
        .duration
        .filter(|value| value.is_finite() && *value > 0.0)
        .or(track
            .duration_seconds
            .filter(|value| value.is_finite() && *value > 0.0))
        .ok_or("The track length is unknown")?;
    if !(8.0..=MAX_TRACK_SECONDS).contains(&duration) {
        return Err("Track length is outside the 8 second to 15 minute limit".into());
    }
    let input = url::Url::parse(&resolved.source.input).map_err(|_| "Stream address is invalid")?;
    if !resolved.source.transport.allows_external_reader() {
        return Err("This recording cannot be measured".into());
    }
    // Only the host's configured media server resolver may supply plain HTTP.
    let home_server =
        matches!(identity.provider.as_str(), "jellyfin" | "subsonic") && input.scheme() == "http";
    if (!home_server && input.scheme() != "https")
        || input.host_str().is_none()
        || !input.username().is_empty()
    {
        return Err("Only resolver-authenticated HTTPS streams can be measured".into());
    }
    let headers = format_headers(&resolved.source.headers)?;
    let mut command = Command::new(&resolved.source.ffmpeg);
    burrata_providers::tools::configure_no_console_tokio(&mut command);
    command
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .args([
            "-nostdin",
            "-v",
            "error",
            "-threads",
            "1",
            "-filter_threads",
            "1",
            "-max_alloc",
            "134217728",
            "-probesize",
            "2000000",
            "-analyzeduration",
            "3000000",
            "-protocol_whitelist",
            "http,https,tls,tcp,crypto,data",
            "-rw_timeout",
            "10000000",
        ]);
    if let Some(headers) = headers.as_deref() {
        command.args(["-headers", headers]);
    }
    command.arg("-i").arg(&resolved.source.input).args([
        "-map",
        "0:a:0",
        "-vn",
        "-ac",
        "2",
        "-ar",
        &MEASURE_RATE.to_string(),
        "-f",
        "f32le",
        "pipe:1",
    ]);
    lower_priority(command.as_std_mut());
    let max_frames = ((duration * 1.05 + 5.0) * MEASURE_RATE as f64) as u64;
    let measure = async {
        let mut child = command
            .spawn()
            .map_err(|_| "Could not start the audio decoder".to_owned())?;
        let mut stdout = child.stdout.take().ok_or("The decoder has no output")?;
        let mut measurement = StreamMeasurement::new();
        let mut pending: Vec<u8> = Vec::with_capacity(PCM_READ_BYTES + 8);
        let mut buffer = vec![0u8; PCM_READ_BYTES];
        let mut frames: u64 = 0;
        loop {
            let count = stdout
                .read(&mut buffer)
                .await
                .map_err(|_| "Could not read decoded audio".to_owned())?;
            if count == 0 {
                break;
            }
            pending.extend_from_slice(&buffer[..count]);
            let aligned = pending.len() / 8 * 8;
            if aligned == 0 {
                continue;
            }
            let samples = pending[..aligned]
                .chunks_exact(4)
                .map(|chunk| {
                    let value = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                    if value.is_finite() {
                        value
                    } else {
                        0.0
                    }
                })
                .collect::<Vec<_>>();
            pending.drain(..aligned);
            let start = frames as f64 / MEASURE_RATE as f64;
            frames += (samples.len() / 2) as u64;
            if frames > max_frames {
                let _ = child.kill().await;
                return Err("The stream is longer than its verified length".to_owned());
            }
            let end = frames as f64 / MEASURE_RATE as f64;
            measurement.push(MEASURE_RATE, 2, start, end, &samples, Some(1.0));
            if measurement.aborted() {
                let _ = child.kill().await;
                return Err("The audio format changed while measuring".to_owned());
            }
        }
        let status = child
            .wait()
            .await
            .map_err(|_| "Could not finish the audio decoder".to_owned())?;
        if !status.success() {
            return Err("The stream could not be decoded completely".to_owned());
        }
        Ok(measurement)
    };
    let measurement = tokio::select! {
        biased;
        _ = cancel.wait_for(|value| *value) => return Err("Measurement was cancelled".into()),
        _ = tokio::time::sleep(Duration::from_secs(duration.ceil() as u64 + 300)) =>
            return Err("Measuring took too long".into()),
        result = measure => result?,
    };
    if stream_loudness::load_record(store, &identity).is_some() {
        // Another play measured this exact source meanwhile; keep that figure.
        return Ok(());
    }
    let record = measurement
        .finish(
            &identity.provider,
            &identity.source_identity_sha256,
            &track.id,
            duration,
            chrono::Utc::now().to_rfc3339(),
        )
        .ok_or("Not enough clean audio to measure this track")?;
    stream_loudness::save_bound(store, &record, Some(&identity))
}

#[cfg(unix)]
pub(crate) fn lower_priority(command: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: only async-signal-safe setpriority runs between fork and exec.
    unsafe {
        command.pre_exec(|| {
            libc::setpriority(libc::PRIO_PROCESS, 0, 15);
            Ok(())
        });
    }
}

#[cfg(not(unix))]
pub(crate) fn lower_priority(_command: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        _command.creation_flags(0x08000000 | 0x00004000); // No console, below normal.
    }
}

fn format_headers(headers: &[(String, String)]) -> Result<Option<String>, String> {
    if headers.is_empty() {
        return Ok(None);
    }
    if headers.len() > 32 {
        return Err("The stream has too many request headers".into());
    }
    let mut out = String::new();
    for (name, value) in headers {
        if name.is_empty()
            || name.len() > 128
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
            || value.len() > 8192
            || value.contains('\r')
            || value.contains('\n')
        {
            return Err("The stream request headers are invalid".into());
        }
        out.push_str(name);
        out.push_str(": ");
        out.push_str(value);
        out.push_str("\r\n");
        if out.len() > 32 * 8192 {
            return Err("The stream request headers are too large".into());
        }
    }
    Ok(Some(out))
}

/// Members of `track`'s album among `queue`: same album title and album
/// artist (or artist), deduplicated by id, in queue order. The expected total
/// is the largest track count any of them reports.
pub fn queue_album_members(queue: &[Track], track: &Track) -> Option<(Vec<AlbumMemberRef>, usize)> {
    let key = album_key(track)?;
    let mut seen = HashSet::new();
    let mut members = Vec::new();
    let mut expected = 0usize;
    for candidate in queue {
        if candidate.playback_range.is_some()
            || candidate.id.is_empty()
            || album_key(candidate).as_ref() != Some(&key)
            || !seen.insert(candidate.id.clone())
        {
            continue;
        }
        expected = expected.max(candidate.track_total.unwrap_or(0) as usize);
        members.push(AlbumMemberRef::from_track(candidate));
    }
    if !seen.contains(&track.id) {
        expected = expected.max(track.track_total.unwrap_or(0) as usize);
        members.push(AlbumMemberRef::from_track(track));
    }
    Some((members, expected))
}

pub(crate) fn album_key(track: &Track) -> Option<(String, String)> {
    let album = normalize(track.album.as_deref()?);
    if album.is_empty() {
        return None;
    }
    let artist = normalize(
        track
            .album_artist
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or(&track.artist),
    );
    Some((album, artist))
}

fn normalize(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(id: &str) -> AlbumMemberRef {
        AlbumMemberRef {
            track_id: id.into(),
            asset_id: None,
            duration_seconds: Some(200.0),
            local_path: None,
        }
    }

    fn measurement(id: &str, lufs: f64, peak: f64) -> Option<MemberMeasurement> {
        Some(MemberMeasurement {
            track_id: id.into(),
            source: MemberSource::Stream,
            integrated_lufs: lufs,
            true_peak_dbtp: Some(peak),
            weight_seconds: 200.0,
        })
    }

    #[test]
    fn energy_mean_is_duration_weighted() {
        let level = combine_levels(&[(-10.0, 100.0), (-20.0, 100.0)]).unwrap();
        assert!((level - -12.596).abs() < 0.01, "{level}");
        let same = combine_levels(&[(-14.0, 30.0), (-14.0, 90.0)]).unwrap();
        assert!((same + 14.0).abs() < 1e-9);
        assert!(combine_levels(&[]).is_none());
    }

    #[test]
    fn partial_album_is_never_complete_and_reports_progress() {
        let members = vec![member("a"), member("b"), member("c")];
        let measurements = vec![
            measurement("a", -12.0, -1.0),
            None,
            measurement("c", -14.0, -2.0),
        ];
        let summary = summarize_measurements(&members, &measurements, 0);
        assert_eq!((summary.measured, summary.total), (2, 3));
        assert!(!summary.complete);
        assert!(summary.album_lufs.is_none());
        assert_eq!(summary.missing_track_ids, vec!["b"]);
        // The queue holding fewer tracks than the album has must not complete it.
        let two = summarize_measurements(
            &members[..2],
            &[measurement("a", -12.0, -1.0), measurement("b", -12.0, -1.0)],
            3,
        );
        assert_eq!((two.measured, two.total, two.complete), (2, 3, false));
    }

    #[test]
    fn complete_album_gain_is_limited_by_the_loudest_peak() {
        let members = vec![member("a"), member("b")];
        let measurements = vec![measurement("a", -22.0, -0.5), measurement("b", -20.0, -6.0)];
        let summary = summarize_measurements(&members, &measurements, 2);
        assert!(summary.complete);
        assert_eq!(summary.album_true_peak_dbtp, Some(-0.5));
        let settings = LoudnessSettings {
            mode: NormalizationMode::Album,
            ..LoudnessSettings::default()
        };
        let status = album_status(&settings, &summary, Some("k".into())).unwrap();
        assert_eq!(status.status, LoudnessStatusKind::Applied);
        assert_eq!(
            status.measurement_source,
            Some(MeasurementProvenance::AlbumDerived)
        );
        // Wanted about +3.4 dB; the -0.5 dBTP peak and -1 dBTP ceiling leave -0.5 dB.
        assert!(
            (status.applied_gain_db - -0.5).abs() < 1e-9,
            "{}",
            status.applied_gain_db
        );
        // Track mode and incomplete albums never use the derived value.
        let track_mode = LoudnessSettings {
            mode: NormalizationMode::Track,
            ..LoudnessSettings::default()
        };
        assert!(album_status(&track_mode, &summary, None).is_none());
        let partial = summarize_measurements(&members, &[measurement("a", -22.0, -3.0), None], 2);
        assert!(album_status(&settings, &partial, None).is_none());
    }

    #[test]
    fn queue_members_follow_album_identity_and_never_double_count() {
        let t = |id: &str, album: &str, artist: &str, total: u32| Track {
            id: id.into(),
            artist: artist.into(),
            album: Some(album.into()),
            track_total: Some(total),
            ..Track::default()
        };
        let queue = vec![
            t("1", "Album One", "Band", 3),
            t("2", " album  one ", "band", 3),
            t("x", "Other", "Band", 9),
            t("1", "Album One", "Band", 3),
        ];
        let (members, expected) = queue_album_members(&queue, &queue[0]).unwrap();
        assert_eq!(
            members
                .iter()
                .map(|m| m.track_id.as_str())
                .collect::<Vec<_>>(),
            vec!["1", "2"]
        );
        assert_eq!(expected, 3);
        assert!(queue_album_members(&queue, &Track::default()).is_none());
    }

    fn memory_store() -> Arc<Store> {
        Arc::new(
            Store::open(
                std::path::Path::new(":memory:"),
                Arc::new(burrata_store::hooks::NoopStoreHooks),
            )
            .unwrap(),
        )
    }

    fn stream_record(
        recording: &str,
        lufs: f64,
        peak: f64,
    ) -> stream_loudness::StreamLoudnessRecord {
        stream_loudness::StreamLoudnessRecord {
            schema_version: stream_loudness::SCHEMA_VERSION,
            analyzer_version: stream_loudness::ANALYZER_VERSION.to_owned(),
            provider: "youtube".into(),
            source_identity_sha256: format!("{:x}", Sha256::digest(recording.as_bytes())),
            recording_id: recording.into(),
            integrated_lufs: lufs,
            true_peak_dbtp: peak,
            sample_rate: 48_000,
            heard_seconds: 200.0,
            duration_seconds: 200.0,
            discontinuities: 0,
            measured_at: "2026-12-19T00:00:00Z".into(),
        }
    }

    fn save_stream(
        store: &Store,
        record: &stream_loudness::StreamLoudnessRecord,
        variant: char,
    ) -> crate::stream_analysis::AnalysisResource {
        let audio = crate::stream_analysis::AnalysisResource::Stream {
            provider: record.provider.clone(),
            recording_id: record.recording_id.clone(),
            source_identity_sha256: record.source_identity_sha256.clone(),
            audio_variant_sha256: Some(variant.to_string().repeat(64)),
            playback_only: false,
        };
        store.bind_stream_audio(&audio).unwrap();
        let identity = stream_loudness::StreamIdentity {
            provider: record.provider.clone(),
            source_identity_sha256: record.source_identity_sha256.clone(),
            audio: Some(audio.clone()),
        };
        stream_loudness::save_bound(store, record, Some(&identity)).unwrap();
        audio
    }

    #[test]
    fn album_uses_the_resolved_encoding_even_with_an_older_local_record() {
        let store = memory_store();
        let peer = memory_store();
        save_stream(&store, &stream_record("rec-a", -12., -1.), 'a');
        let resolved = save_stream(&peer, &stream_record("rec-a", -18., -3.), 'b');
        store
            .beat_sync_apply("peer", &peer.beat_sync_page("local", "").unwrap())
            .unwrap();
        store.bind_stream_audio(&resolved).unwrap();
        let levels = member_measurements(&store, &[member("rec-a")]);
        assert_eq!(levels[0].as_ref().unwrap().integrated_lufs, -18.);
    }

    #[tokio::test]
    async fn automatic_job_rechecks_passive_results_without_publishing_a_partial_album() {
        let store = memory_store();
        let connections = Arc::new(
            burrata_providers::connections::ConnectionManager::with_keyring(
                store.clone(),
                burrata_providers::connections::MemoryCredentialStore::new(),
            ),
        );
        let acquisition = Arc::new(AcquisitionManager::new_for_playback_test(
            store.clone(),
            connections,
        ));
        let jobs = AlbumLoudnessJobs::new();
        let track = Track {
            id: "rec-a".into(),
            ..Track::default()
        };
        save_stream(&store, &stream_record("rec-a", -12.0, -1.0), 'a');
        assert!(jobs
            .start(
                store.clone(),
                acquisition.clone(),
                vec![track.clone()],
                None
            )
            .is_err());
        save_stream(&store, &stream_record("rec-b", -16.0, -1.0), 'a');
        let other = Track {
            id: "rec-b".into(),
            ..Track::default()
        };
        let mut manual = Vec::new();
        for _ in 0..MAX_RETAINED_JOBS {
            let job = jobs
                .start(
                    store.clone(),
                    acquisition.clone(),
                    vec![track.clone(), other.clone()],
                    None,
                )
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), jobs.finished.notified())
                .await
                .unwrap();
            manual.push(job.job_id);
        }
        let job = jobs
            .start_batch(
                store,
                acquisition,
                vec![track],
                None,
                Some(MeasureOnlineSongs::Always),
            )
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), jobs.finished.notified())
            .await
            .unwrap();
        let done = jobs.get(&job.job_id).unwrap();
        assert_eq!(done.state, "completed");
        assert_eq!(done.results[0].status, "already-measured");
        assert!(done.summary.is_none());
        for id in manual {
            assert_eq!(jobs.get(&id).unwrap().state, "completed");
        }
    }

    #[test]
    fn stored_stream_measurements_complete_the_album_track_by_track() {
        let store = memory_store();
        let members = vec![member("rec-a"), member("rec-b"), member("rec-c")];
        let none = summarize(&store, &members, 0);
        assert_eq!((none.measured, none.total, none.complete), (0, 3, false));
        save_stream(&store, &stream_record("rec-a", -12.0, -1.0), 'a');
        save_stream(&store, &stream_record("rec-c", -16.0, -3.0), 'a');
        let partial = summarize(&store, &members, 0);
        assert_eq!(
            (partial.measured, partial.total, partial.complete),
            (2, 3, false)
        );
        assert_eq!(partial.missing_track_ids, vec!["rec-b"]);
        let settings = LoudnessSettings {
            mode: NormalizationMode::Album,
            ..LoudnessSettings::default()
        };
        // Until every track is measured the per-track gain applies (no album status).
        assert!(album_status(&settings, &partial, None).is_none());
        // The last measurement arrives.
        save_stream(&store, &stream_record("rec-b", -14.0, -2.0), 'a');
        let done = summarize(&store, &members, 0);
        assert_eq!((done.measured, done.total, done.complete), (3, 3, true));
        let lufs = done.album_lufs.unwrap();
        assert!(lufs > -16.0 && lufs < -12.0, "{lufs}");
        assert_eq!(done.album_true_peak_dbtp, Some(-1.0));
        let status = album_status(&settings, &done, Some("album".into())).unwrap();
        assert_eq!(status.status, LoudnessStatusKind::Applied);
        assert_eq!(
            status.album.map(|a| (a.measured, a.total, a.complete)),
            Some((3, 3, true))
        );
        // Remembered, regenerable, and never user data.
        remember(&store, &members, &done);
        let mut ids = members
            .iter()
            .map(|m| m.track_id.as_str())
            .collect::<Vec<_>>();
        ids.sort_unstable();
        let key = format!("{:x}", Sha256::digest(ids.join("\n").as_bytes()));
        assert!(store
            .read_analysis_cache_record(DERIVED_NAMESPACE, &key)
            .unwrap()
            .is_some());
        // A track the queue lacks keeps the album incomplete even if every listed track is measured.
        let short = summarize(&store, &members[..2], 3);
        assert_eq!((short.measured, short.total, short.complete), (2, 3, false));
    }

    #[test]
    fn job_validation_requires_a_real_album() {
        let track = |id: &str| Track {
            id: id.into(),
            ..Track::default()
        };
        assert!(validate_tracks(&[track("a")]).is_err());
        assert!(validate_tracks(&[track("a"), track("a")]).is_err());
        assert!(validate_tracks(&[track("a"), track("b")]).is_ok());
    }
}
