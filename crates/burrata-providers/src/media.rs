//! Media validation, selected metadata tagging and collision-safe library publication.
use crate::models::{
    AudioFacts, Candidate, Chapter, DownloadLayout, DownloadPlaylistContext, LocalAsset, Settings,
    Track,
};
use lofty::{
    config::WriteOptions,
    file::{AudioFile, FileType, TaggedFileExt},
    picture::{MimeType, Picture, PictureType},
    prelude::Accessor,
    probe::Probe,
    tag::{ItemKey, ItemValue, Tag, TagItem, TagType},
};
#[cfg(test)]
use sha2::{Digest, Sha256};
#[cfg(test)]
use std::io::Read;
use std::{
    collections::HashMap,
    fs::{self, File},
    io::Write,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex as StdMutex, OnceLock},
    time::Duration,
};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::OwnedMutexGuard;

#[path = "media_organize.rs"]
pub mod organize;

const BPM_SAMPLE_RATE: u32 = 8_000;
const BPM_FRAME_SAMPLES: usize = 80;
const BPM_HIGHPASS_ALPHA: f64 = 0.5334880910911033; // exp(-2π * 800 Hz / 8 kHz)
pub const KEY_SAMPLE_RATE: u32 = 22_050;
const KEY_MAX_SECONDS: usize = 15 * 60;
const KEY_WINDOW_SECONDS: usize = 30;
const KEY_MIN_WINDOW_SECONDS: usize = 8;
const KEY_MIN_TRACK_SECONDS: usize = 20;
// LibKeyFinder's cosine fit is typically around .25-.4 for ordinary music.
// A high fit threshold rejects clean tonal fixtures; the runner-up margin and
// cross-section agreement provide the useful ambiguity guards.
const KEY_MIN_PROFILE_FIT: f64 = 0.20;
const KEY_MIN_PROFILE_MARGIN: f64 = 0.01;
const BURRATA_DATE_KIND_PREFIX: &str = "BURRATA_DATE_KIND=";

fn append_date_kind_marker(tag: &mut Tag, marker: &str) {
    let existing = tag.get_string(&ItemKey::Comment).unwrap_or_default();
    if existing
        .lines()
        .any(|line| line.trim() == format!("{BURRATA_DATE_KIND_PREFIX}{marker}"))
    {
        return;
    }
    let mut comment = existing.to_owned();
    if !comment.is_empty() {
        comment.push('\n');
    }
    comment.push_str(BURRATA_DATE_KIND_PREFIX);
    comment.push_str(marker);
    tag.insert_text(ItemKey::Comment, comment);
}

fn date_kind_marker(comment: Option<String>) -> Option<String> {
    comment?.lines().find_map(|line| {
        line.trim()
            .strip_prefix(BURRATA_DATE_KIND_PREFIX)
            .map(str::to_owned)
    })
}

static RETAG_LOCKS: OnceLock<StdMutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
    OnceLock::new();

pub fn asset_retag_mutex(asset_id: &str) -> Arc<tokio::sync::Mutex<()>> {
    let locks = RETAG_LOCKS.get_or_init(|| StdMutex::new(HashMap::new()));
    let mut locks = locks
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    locks
        .entry(asset_id.to_owned())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

pub async fn lock_asset_retag(asset_id: &str) -> OwnedMutexGuard<()> {
    asset_retag_mutex(asset_id).lock_owned().await
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BpmAnalysis {
    pub bpm: f64,
    /// Normalized onset autocorrelation strength, from 0 to 1.
    pub confidence: f64,
    /// A near-tied half/double-time candidate, retained as uncertainty rather than applied.
    pub related_tempo_bpm: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct KeyAnalysis {
    pub key: String,
    pub confidence: f64,
    pub whole_track_key: String,
    pub window_keys: Vec<Option<String>>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct BpmPeakDiagnostic {
    lag_frames: usize,
    bpm: f64,
    normalized_autocorrelation: f64,
    period_ratio_to_selected: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct BpmDiagnostics {
    envelope_frames: usize,
    min_lag_frames: usize,
    max_lag_frames: usize,
    required_observations: usize,
    strongest_autocorrelation: Option<f64>,
    selected_lag_frames: Option<usize>,
    candidate_peaks: Vec<BpmPeakDiagnostic>,
    rejection_reason: Option<&'static str>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyProfileDiagnostic {
    pub key: Option<String>,
    pub profile_fit: Option<f64>,
    pub profile_margin: Option<f64>,
    pub qualified: bool,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyWindowDiagnostic {
    pub index: usize,
    pub start_seconds: f64,
    pub profile: KeyProfileDiagnostic,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyDiagnostics {
    pub duration_seconds: f64,
    pub whole_track: Option<KeyProfileDiagnostic>,
    pub windows: Vec<KeyWindowDiagnostic>,
    pub consensus_key: Option<String>,
    pub consensus_votes: usize,
    pub rejection_reason: Option<&'static str>,
}

/// The native key classifier. Providers never link LibKeyFinder; the app
/// implements this over `burrata_keyfinder_analyze` and hands it to every
/// caller that can reach key analysis.
pub trait KeyAnalyzer: Send + Sync {
    /// Classify mono `f32` samples. Returns LibKeyFinder's key enum value
    /// (24 major/minor identities, 24 for SILENCE, -1 for failure) together
    /// with the profile fit and runner-up margin.
    fn analyze(&self, samples: &[f32], sample_rate: u32) -> (i32, f64, f64);
}

/// Estimate a tempo from decoded audio. Returns no estimate when the signal does
/// not contain a sufficiently regular beat pattern.
pub async fn detect_bpm(path: &Path, settings: &Settings) -> Result<Option<BpmAnalysis>, String> {
    Ok(detect_tempo(path, settings).await?.map(|t| BpmAnalysis {
        bpm: t.bpm,
        confidence: t.confidence,
        related_tempo_bpm: t.octave_alternative_bpm,
    }))
}

/// Minimum tempo confidence to store a BPM. Measured: below 0.6 fewer than half
/// of estimates were within 4% of the reference (docs/bpm-key-detection.md).
pub const TEMPO_MIN_CONFIDENCE: f64 = 0.55;

/// Tempo, beat grid and downbeat from decoded audio (burrata-tempo).
pub async fn detect_tempo(
    path: &Path,
    settings: &Settings,
) -> Result<Option<burrata_tempo::TempoAnalysis>, String> {
    let decoded = decode_analysis_pcm(path, settings, true).await?;
    tokio::task::spawn_blocking(move || tempo_from_pcm(&decoded))
        .await
        .map_err(|e| format!("BPM analysis worker failed: {e}"))
}

/// Compact beat grid (first beat, tempo sections, downbeat) from 22.05 kHz mono PCM; None below the tempo confidence floor.
pub fn beat_grid_from_pcm(
    samples: &[f32],
) -> Option<burrata_core::analysis_model::BeatGridMeasurement> {
    beat_grid_while(samples, &|| true)
}

pub fn beat_grid_while(
    samples: &[f32],
    active: &dyn Fn() -> bool,
) -> Option<burrata_core::analysis_model::BeatGridMeasurement> {
    use burrata_core::analysis_model::{BeatGridMeasurement, BeatGridSection};
    let t = burrata_tempo::tempo::analyze_tempo_while(samples, &Default::default(), active)
        .filter(|t| t.confidence >= TEMPO_MIN_CONFIDENCE)?;
    let ms = |s: f64| (s * 1000.0).round();
    let beats = t.beat_deltas_ms();
    Some(BeatGridMeasurement {
        method: None,
        version: 1,
        beat_count: beats.as_ref().map_or(t.beats.len(), |(_, d)| d.len() + 1),
        beat_deltas_ms: beats
            .as_ref()
            .map(|(_, d)| d.iter().copied().map(u32::from).collect())
            .unwrap_or_default(),
        first_beat_ms: beats.as_ref().map_or_else(
            || ms(t.first_beat_seconds().unwrap_or(0.0)),
            |(f, _)| f64::from(*f),
        ),
        beats_per_bar: t.beats_per_bar,
        downbeat_offset_ms: t.first_downbeat_seconds().map(ms),
        downbeat_confidence: (t.downbeat_confidence * 100.0).round() / 100.0,
        sections: t
            .sections
            .iter()
            .map(|s| BeatGridSection {
                start_ms: ms(s.start_seconds),
                bpm: (s.bpm * 100.0).round() / 100.0,
            })
            .collect(),
        levels: None,
    })
}

fn tempo_from_pcm(samples: &[f32]) -> Option<burrata_tempo::TempoAnalysis> {
    burrata_tempo::analyze_tempo(samples).filter(|t| t.confidence >= TEMPO_MIN_CONFIDENCE)
}

#[allow(dead_code)]
async fn detect_bpm_with_diagnostics(
    path: &Path,
    settings: &Settings,
) -> Result<(Option<BpmAnalysis>, BpmDiagnostics), String> {
    let mut command = Command::new(crate::tools::executable(&settings.ffmpeg_path, "ffmpeg"));
    crate::tools::configure_no_console_tokio(&mut command);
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
            "-protocol_whitelist",
            "file,pipe",
            "-i",
        ])
        .arg(path)
        .args([
            "-map",
            "0:a:0",
            "-vn",
            "-ac",
            "1",
            "-ar",
            &BPM_SAMPLE_RATE.to_string(),
            "-f",
            "s16le",
            "pipe:1",
        ]);
    let mut child = command
        .spawn()
        .map_err(|e| format!("Cannot run FFmpeg for BPM analysis: {e}"))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or("FFmpeg BPM analysis has no audio output")?;
    let decoded = tokio::time::timeout(Duration::from_secs(600), async {
        let mut envelope = BpmEnvelopeAccumulator::default();
        let mut bytes = [0u8; 8192];
        let mut pending_byte = None;
        loop {
            let count = stdout
                .read(&mut bytes)
                .await
                .map_err(|e| format!("Cannot read FFmpeg BPM audio: {e}"))?;
            if count == 0 {
                break;
            }
            let mut offset = 0;
            if let Some(first) = pending_byte.take() {
                let sample = i16::from_le_bytes([first, bytes[0]]);
                envelope.push(f64::from(sample) / f64::from(i16::MAX));
                offset = 1;
            }
            while offset + 1 < count {
                let sample = i16::from_le_bytes([bytes[offset], bytes[offset + 1]]);
                envelope.push(f64::from(sample) / f64::from(i16::MAX));
                offset += 2;
            }
            if offset < count {
                pending_byte = Some(bytes[offset]);
            }
        }
        envelope.finish_frame();
        let status = child
            .wait()
            .await
            .map_err(|e| format!("Cannot finish FFmpeg BPM analysis: {e}"))?;
        if !status.success() {
            return Err("FFmpeg could not decode audio for BPM analysis".into());
        }
        Ok::<_, String>(envelope.into_envelopes())
    })
    .await
    .map_err(|_| "BPM analysis timed out after 10 minutes".to_string())??;
    tokio::task::spawn_blocking(move || {
        estimate_bpm_envelopes_with_diagnostics(&decoded.0, &decoded.1)
    })
    .await
    .map_err(|e| format!("BPM analysis worker failed: {e}"))
}

/// Estimate a global key only when the full-track classifier agrees with at
/// least three of five evenly distributed excerpts. LibKeyFinder reports
/// SILENCE for non-tonal input; disagreement, short audio and silence remain
/// unknown instead of being written as a guessed key.
pub async fn detect_key(
    path: &Path,
    settings: &Settings,
    analyzer: Arc<dyn KeyAnalyzer>,
) -> Result<Option<KeyAnalysis>, String> {
    Ok(detect_key_with_diagnostics(path, settings, analyzer)
        .await?
        .0)
}

/// Decode up to 15 minutes of mono 22.05 kHz f32 PCM. One decode feeds both
/// the tempo/beat-grid and key detectors.
async fn decode_analysis_pcm(
    path: &Path,
    settings: &Settings,
    truncate_long: bool,
) -> Result<Vec<f32>, String> {
    let mut command = Command::new(crate::tools::executable(&settings.ffmpeg_path, "ffmpeg"));
    crate::tools::configure_no_console_tokio(&mut command);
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
            "-protocol_whitelist",
            "file,pipe",
            "-i",
        ])
        .arg(path)
        .args([
            "-map",
            "0:a:0",
            "-vn",
            "-ac",
            "1",
            "-ar",
            &KEY_SAMPLE_RATE.to_string(),
            "-f",
            "f32le",
            "pipe:1",
        ]);
    let mut child = command
        .spawn()
        .map_err(|e| format!("Cannot run FFmpeg for key analysis: {e}"))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or("FFmpeg key analysis has no audio output")?;
    tokio::time::timeout(Duration::from_secs(600), async {
        let max_bytes = KEY_SAMPLE_RATE as usize * KEY_MAX_SECONDS * 4;
        let mut bytes = Vec::with_capacity((KEY_SAMPLE_RATE as usize * 60).min(max_bytes));
        let mut chunk = [0u8; 64 * 1024];
        loop {
            let count = stdout
                .read(&mut chunk)
                .await
                .map_err(|e| format!("Cannot read decoded audio for key analysis: {e}"))?;
            if count == 0 {
                break;
            }
            if bytes.len().saturating_add(count) > max_bytes {
                let _ = child.kill().await;
                let _ = child.wait().await;
                if truncate_long {
                    // Tempo/beat analysis of a long mix uses its first 15 minutes.
                    return Ok(bytes
                        .chunks_exact(4)
                        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                        .collect::<Vec<_>>());
                }
                return Err("Key analysis is limited to audio up to 15 minutes".to_string());
            }
            bytes.extend_from_slice(&chunk[..count]);
        }
        let status = child
            .wait()
            .await
            .map_err(|e| format!("Cannot finish FFmpeg key analysis: {e}"))?;
        if !status.success() {
            return Err("FFmpeg could not decode audio for key analysis".into());
        }
        let samples = bytes
            .chunks_exact(4)
            .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
            .collect::<Vec<_>>();
        Ok::<_, String>(samples)
    })
    .await
    .map_err(|_| "Audio analysis decode timed out after 10 minutes".to_string())?
}

async fn detect_key_with_diagnostics(
    path: &Path,
    settings: &Settings,
    analyzer: Arc<dyn KeyAnalyzer>,
) -> Result<(Option<KeyAnalysis>, KeyDiagnostics), String> {
    let decoded = decode_analysis_pcm(path, settings, false).await?;
    tokio::task::spawn_blocking(move || estimate_key_with_diagnostics(analyzer.as_ref(), &decoded))
        .await
        .map_err(|e| format!("Key analysis worker failed: {e}"))
}

fn key_name(key: i32) -> Option<&'static str> {
    const KEYS: [&str; 24] = [
        "A", "Am", "Bb", "Bbm", "B", "Bm", "C", "Cm", "Db", "Dbm", "D", "Dm", "Eb", "Ebm", "E",
        "Em", "F", "Fm", "Gb", "Gbm", "G", "Gm", "Ab", "Abm",
    ];
    usize::try_from(key)
        .ok()
        .and_then(|key| KEYS.get(key).copied())
}

fn keyfinder_analyze(
    analyzer: &dyn KeyAnalyzer,
    samples: &[f32],
) -> Option<(&'static str, f64, f64)> {
    if samples.is_empty()
        || samples
            .iter()
            .all(|sample| !sample.is_finite() || sample.abs() < 1e-7)
    {
        return None;
    }
    // LibKeyFinder's enum uses 24 major/minor identities followed by SILENCE.
    // Its wrapper returns SILENCE as 24 and failures as -1.
    let (value, profile_fit, profile_margin) = analyzer.analyze(samples, KEY_SAMPLE_RATE);
    key_name(value).map(|name| (name, profile_fit, profile_margin))
}

pub fn estimate_key(analyzer: &dyn KeyAnalyzer, samples: &[f32]) -> Option<KeyAnalysis> {
    estimate_key_with_diagnostics(analyzer, samples).0
}

/// One qualified LibKeyFinder profile for a short recent playback window.
/// Unlike `estimate_key`, this does not claim full-recording consensus.
pub fn classify_live_key_window(
    analyzer: &dyn KeyAnalyzer,
    samples: &[f32],
) -> Option<(String, f64, f64)> {
    let minimum_samples = KEY_SAMPLE_RATE as usize * KEY_MIN_WINDOW_SECONDS;
    let maximum_samples = KEY_SAMPLE_RATE as usize * 12;
    if samples.len() < minimum_samples || samples.len() > maximum_samples {
        return None;
    }
    let (key, profile_fit, profile_margin) = keyfinder_analyze(analyzer, samples)?;
    (profile_fit.is_finite()
        && profile_margin.is_finite()
        && profile_fit >= KEY_MIN_PROFILE_FIT
        && profile_margin >= KEY_MIN_PROFILE_MARGIN)
        .then(|| (key.to_owned(), profile_fit, profile_margin))
}

/// Run the existing full-track estimators over mono PCM that has already been
/// bounded and resampled by the caller. BPM input is 8 kHz; key input is
/// 22.05 kHz. This helper does not persist or retag either result.
pub fn analyze_resampled_mono_pcm(
    analyzer: &dyn KeyAnalyzer,
    bpm_samples: &[f32],
    key_samples: &[f32],
) -> (Option<BpmAnalysis>, Option<KeyAnalysis>) {
    analyze_pcm_while(analyzer, bpm_samples, key_samples, &|| true)
}

pub fn analyze_pcm_while(
    analyzer: &dyn KeyAnalyzer,
    bpm_samples: &[f32],
    key_samples: &[f32],
    active: &dyn Fn() -> bool,
) -> (Option<BpmAnalysis>, Option<KeyAnalysis>) {
    let mut accumulator = BpmEnvelopeAccumulator::default();
    for (i, sample) in bpm_samples.iter().enumerate() {
        if i % 16384 == 0 && !active() {
            return (None, None);
        }
        let bounded = if sample.is_finite() {
            sample.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        accumulator.push(f64::from(bounded));
    }
    accumulator.finish_frame();
    let envelopes = accumulator.into_envelopes();
    (
        bpm_envelopes_while(&envelopes.0, &envelopes.1, active).0,
        if active() {
            estimate_key(analyzer, key_samples)
        } else {
            None
        },
    )
}

fn key_profile_diagnostic(result: Option<(&str, f64, f64)>) -> KeyProfileDiagnostic {
    match result {
        Some((key, fit, margin)) => KeyProfileDiagnostic {
            key: Some(key.to_owned()),
            profile_fit: Some(fit),
            profile_margin: Some(margin),
            qualified: fit >= KEY_MIN_PROFILE_FIT && margin >= KEY_MIN_PROFILE_MARGIN,
        },
        None => KeyProfileDiagnostic {
            key: None,
            profile_fit: None,
            profile_margin: None,
            qualified: false,
        },
    }
}

pub fn estimate_key_with_diagnostics(
    analyzer: &dyn KeyAnalyzer,
    samples: &[f32],
) -> (Option<KeyAnalysis>, KeyDiagnostics) {
    let minimum_window = KEY_SAMPLE_RATE as usize * KEY_MIN_WINDOW_SECONDS;
    let minimum_track = KEY_SAMPLE_RATE as usize * KEY_MIN_TRACK_SECONDS;
    let mut diagnostics = KeyDiagnostics {
        duration_seconds: samples.len() as f64 / KEY_SAMPLE_RATE as f64,
        whole_track: None,
        windows: Vec::new(),
        consensus_key: None,
        consensus_votes: 0,
        rejection_reason: None,
    };
    if samples.len() < minimum_track {
        diagnostics.rejection_reason = Some("minimum_duration");
        return (None, diagnostics);
    }
    let whole = keyfinder_analyze(analyzer, samples);
    diagnostics.whole_track = Some(key_profile_diagnostic(whole));
    let whole_track_key = whole.map(|(key, _, _)| key.to_string());
    // Preserve five evenly distributed votes for short-but-usable tracks by
    // allowing the windows to overlap. A 20s song supplies five 8s excerpts;
    // the previous non-overlapping split made each excerpt 4s and rejected the
    // entire track despite meeting the documented minimum duration.
    let window_len = (samples.len() / 5)
        .max(minimum_window)
        .min(KEY_SAMPLE_RATE as usize * KEY_WINDOW_SECONDS)
        .min(samples.len());
    if window_len < minimum_window {
        diagnostics.rejection_reason = if whole.is_none() {
            Some("whole_classifier_no_key")
        } else if whole.is_some_and(|(_, fit, _)| fit < KEY_MIN_PROFILE_FIT) {
            Some("whole_profile_fit")
        } else if whole.is_some_and(|(_, _, margin)| margin < KEY_MIN_PROFILE_MARGIN) {
            Some("whole_profile_margin")
        } else {
            Some("window_length")
        };
        return (None, diagnostics);
    }
    let mut window_keys = Vec::with_capacity(5);
    for part in 0..5 {
        let center = samples.len() * (part * 2 + 1) / 10;
        let start = center
            .saturating_sub(window_len / 2)
            .min(samples.len() - window_len);
        let raw = keyfinder_analyze(analyzer, &samples[start..start + window_len]);
        let profile = key_profile_diagnostic(raw);
        let key = if profile.qualified {
            profile.key.clone()
        } else {
            None
        };
        window_keys.push(key);
        diagnostics.windows.push(KeyWindowDiagnostic {
            index: part + 1,
            start_seconds: start as f64 / KEY_SAMPLE_RATE as f64,
            profile,
        });
    }
    let mut counts = std::collections::BTreeMap::<String, usize>::new();
    for key in window_keys.iter().flatten() {
        *counts.entry(key.clone()).or_default() += 1;
    }
    if let Some((key, votes)) = counts.iter().max_by_key(|(_, votes)| *votes) {
        diagnostics.consensus_key = Some(key.clone());
        diagnostics.consensus_votes = *votes;
    }
    // Keep the detector's original first-failure ordering while retaining the
    // window evidence that explains borderline whole-track decisions.
    let Some((whole_track_key, whole_fit, whole_margin)) = whole else {
        diagnostics.rejection_reason = Some("whole_classifier_no_key");
        return (None, diagnostics);
    };
    if whole_fit < KEY_MIN_PROFILE_FIT {
        diagnostics.rejection_reason = Some("whole_profile_fit");
        return (None, diagnostics);
    }
    if whole_margin < KEY_MIN_PROFILE_MARGIN {
        diagnostics.rejection_reason = Some("whole_profile_margin");
        return (None, diagnostics);
    }
    let whole_track_key = whole_track_key.to_string();
    let Some((key, votes)) = counts.into_iter().max_by_key(|(_, votes)| *votes) else {
        diagnostics.rejection_reason = Some("window_consensus_no_qualified_keys");
        return (None, diagnostics);
    };
    // Measured on a mixed-genre reference set: requiring 3 of 5 rejected 90% of
    // tracks that the detector classifies correctly; 2 of 5 plus agreement with
    // the whole-track key keeps accuracy while answering far more tracks.
    if votes < 2 {
        diagnostics.rejection_reason = Some("window_consensus_under_2_of_5");
        return (None, diagnostics);
    }
    if key != whole_track_key {
        diagnostics.rejection_reason = Some("whole_vs_window_consensus_disagree");
        return (None, diagnostics);
    }
    diagnostics.rejection_reason = None;
    (
        Some(KeyAnalysis {
            key,
            confidence: votes as f64 / 5.0,
            whole_track_key,
            window_keys,
        }),
        diagnostics,
    )
}

/// Streaming onset accumulator. The ordinary RMS rise catches bass/percussive
/// beats; the high-passed lane emphasizes short broadband attacks when sustained
/// chord beating aliases into the ordinary onset envelope. Both lanes stay at
/// 100 frames/second and require no full decoded PCM buffer.
#[derive(Default)]
struct BpmEnvelopeAccumulator {
    frame_energy: f64,
    high_pass_frame_energy: f64,
    frame_samples: usize,
    previous_level: f64,
    previous_high_pass_level: f64,
    previous_sample: f64,
    high_pass_state: f64,
    envelope: Vec<f64>,
    high_pass_envelope: Vec<f64>,
}

impl BpmEnvelopeAccumulator {
    fn push(&mut self, sample: f64) {
        let sample = if sample.is_finite() {
            sample.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let high_pass = BPM_HIGHPASS_ALPHA * (self.high_pass_state + sample - self.previous_sample);
        self.previous_sample = sample;
        self.high_pass_state = high_pass;
        self.frame_energy += sample * sample;
        self.high_pass_frame_energy += high_pass * high_pass;
        self.frame_samples += 1;
        if self.frame_samples == BPM_FRAME_SAMPLES {
            self.finish_frame();
        }
    }

    fn finish_frame(&mut self) {
        if self.frame_samples == 0 {
            return;
        }
        let level = (self.frame_energy / self.frame_samples as f64).sqrt();
        let high_pass_level = (self.high_pass_frame_energy / self.frame_samples as f64).sqrt();
        self.envelope.push((level - self.previous_level).max(0.0));
        self.high_pass_envelope
            .push((high_pass_level - self.previous_high_pass_level).max(0.0));
        self.previous_level = level;
        self.previous_high_pass_level = high_pass_level;
        self.frame_energy = 0.0;
        self.high_pass_frame_energy = 0.0;
        self.frame_samples = 0;
    }

    fn into_envelopes(self) -> (Vec<f64>, Vec<f64>) {
        (self.envelope, self.high_pass_envelope)
    }
}

fn estimate_bpm_envelopes_with_diagnostics(
    envelope: &[f64],
    high_pass_envelope: &[f64],
) -> (Option<BpmAnalysis>, BpmDiagnostics) {
    bpm_envelopes_while(envelope, high_pass_envelope, &|| true)
}

fn bpm_envelopes_while(
    envelope: &[f64],
    high_pass_envelope: &[f64],
    active: &dyn Fn() -> bool,
) -> (Option<BpmAnalysis>, BpmDiagnostics) {
    let (standard, standard_diagnostics) = bpm_while(envelope, active);
    if !active() {
        return (None, standard_diagnostics);
    }
    let (high_pass, high_pass_diagnostics) = bpm_while(high_pass_envelope, active);
    let standard_kurtosis = onset_kurtosis(envelope);
    let high_pass_kurtosis = onset_kurtosis(high_pass_envelope);

    // Broadband or impulsive beats can be more reliable in the high-pass lane
    // than the RMS lane. Do not allow steady tonal beating or unstructured noise
    // to create a BPM by themselves: at least one lane must contain attack-like
    // energy, and a high-pass result must pass both periodicity and attack tests.
    if high_pass_kurtosis >= 8.0
        && high_pass
            .as_ref()
            .is_some_and(|analysis| analysis.confidence >= 0.45)
    {
        return (high_pass, high_pass_diagnostics);
    }
    if standard_kurtosis >= 5.0 {
        return (standard, standard_diagnostics);
    }
    let mut diagnostics = standard_diagnostics;
    diagnostics.rejection_reason = Some("no_confident_transient_pattern");
    (None, diagnostics)
}

fn onset_kurtosis(envelope: &[f64]) -> f64 {
    if envelope.len() < 16 {
        return 0.0;
    }
    let mean = envelope.iter().sum::<f64>() / envelope.len() as f64;
    let variance = envelope
        .iter()
        .map(|value| (value - mean).powi(2))
        .sum::<f64>()
        / envelope.len() as f64;
    if variance <= f64::EPSILON {
        return 0.0;
    }
    envelope
        .iter()
        .map(|value| (value - mean).powi(4))
        .sum::<f64>()
        / envelope.len() as f64
        / variance.powi(2)
}

pub fn estimate_bpm(envelope: &[f64]) -> Option<BpmAnalysis> {
    estimate_bpm_with_diagnostics(envelope).0
}

fn estimate_bpm_with_diagnostics(envelope: &[f64]) -> (Option<BpmAnalysis>, BpmDiagnostics) {
    bpm_while(envelope, &|| true)
}

fn bpm_while(envelope: &[f64], active: &dyn Fn() -> bool) -> (Option<BpmAnalysis>, BpmDiagnostics) {
    let frame_seconds = BPM_FRAME_SAMPLES as f64 / f64::from(BPM_SAMPLE_RATE);
    let min_lag = (60.0 / (200.0 * frame_seconds)).round() as usize;
    let max_lag = (60.0 / (60.0 * frame_seconds)).round() as usize;
    let mut diagnostics = BpmDiagnostics {
        envelope_frames: envelope.len(),
        min_lag_frames: min_lag,
        max_lag_frames: max_lag,
        required_observations: 8,
        strongest_autocorrelation: None,
        selected_lag_frames: None,
        candidate_peaks: Vec::new(),
        rejection_reason: None,
    };
    if envelope.len() <= max_lag + min_lag * 8 {
        diagnostics.rejection_reason = Some("insufficient_period_coverage");
        return (None, diagnostics);
    }
    let energy: f64 = envelope.iter().map(|v| v * v).sum();
    if energy <= f64::EPSILON {
        diagnostics.rejection_reason = Some("no_onset_energy");
        return (None, diagnostics);
    }
    let mut correlations = vec![0.0; max_lag + 1];
    for lag in min_lag..=max_lag {
        if !active() {
            return (None, diagnostics);
        }
        if envelope.len() / lag < 8 {
            continue;
        }
        let (mut dot, mut left_energy, mut right_energy) = (0.0, 0.0, 0.0);
        for index in lag..envelope.len() {
            let left = envelope[index];
            let right = envelope[index - lag];
            dot += left * right;
            left_energy += left * left;
            right_energy += right * right;
        }
        let denominator = (left_energy * right_energy).sqrt();
        if denominator > f64::EPSILON {
            correlations[lag] = dot / denominator;
        }
    }
    let Some((strongest_offset, strongest_value)) = correlations[min_lag..=max_lag]
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.total_cmp(b))
    else {
        diagnostics.rejection_reason = Some("no_period_candidates");
        return (None, diagnostics);
    };
    let strongest_lag = min_lag + strongest_offset;
    let strongest = *strongest_value;
    diagnostics.strongest_autocorrelation = Some(strongest);
    let mut peak_lags = (min_lag..=max_lag)
        .filter(|&lag| {
            let value = correlations[lag];
            value > 0.0
                && value >= correlations[lag.saturating_sub(1)]
                && value > correlations.get(lag + 1).copied().unwrap_or(0.0)
        })
        .collect::<Vec<_>>();
    if !peak_lags.contains(&strongest_lag) {
        peak_lags.push(strongest_lag);
    }
    peak_lags.sort_by(|left, right| correlations[*right].total_cmp(&correlations[*left]));
    peak_lags.dedup();
    peak_lags.truncate(5);
    if !strongest.is_finite() || strongest < 0.35 {
        diagnostics.candidate_peaks =
            bpm_candidate_peaks(&correlations, &peak_lags, frame_seconds, None);
        diagnostics.rejection_reason = Some("weak_periodicity");
        return (None, diagnostics);
    }
    // Preserve the previous conservative pick when two octave-related
    // periods are nearly tied. Otherwise, consider supported local peaks
    // before a longer global peak: exact high tempos can have a stronger peak
    // at a three-beat multiple and would otherwise collapse to 60-70 BPM.
    let Some(conventional_lag) =
        (min_lag..=max_lag).find(|&lag| correlations[lag] >= strongest * 0.97)
    else {
        diagnostics.candidate_peaks =
            bpm_candidate_peaks(&correlations, &peak_lags, frame_seconds, None);
        diagnostics.rejection_reason = Some("no_conventional_peak");
        return (None, diagnostics);
    };
    let candidate_lag = (min_lag..conventional_lag)
        .find(|&lag| {
            let value = correlations[lag];
            // A faster peak can explain a longer period only when that period
            // spans a whole number of its beats. Independent rhythms (for
            // example 32 and 43 frames) must not replace the stronger peak.
            // Rounding each measured period to a frame permits at most
            // (multiple + 1) / 2 frames of disagreement.
            let multiple = (conventional_lag + lag / 2) / lag;
            let subperiod = (2..=3).contains(&multiple)
                && conventional_lag.abs_diff(lag * multiple) * 2 <= multiple + 1;
            subperiod
                && value >= 0.35
                && value >= strongest * 0.65
                && value >= correlations[lag.saturating_sub(1)]
                && value >= correlations.get(lag + 1).copied().unwrap_or(0.0)
                && onset_occupancy_per_period(envelope, lag) >= 0.70
        })
        .unwrap_or(conventional_lag);
    let octave_ambiguous = candidate_lag < conventional_lag
        && conventional_lag.abs_diff(candidate_lag.saturating_mul(2)) <= 1
        && correlations[candidate_lag] >= correlations[conventional_lag] * 0.90;
    let lag = if octave_ambiguous {
        conventional_lag
    } else {
        candidate_lag
    };
    diagnostics.selected_lag_frames = Some(lag);
    if !peak_lags.contains(&lag) {
        peak_lags.push(lag);
    }
    diagnostics.candidate_peaks =
        bpm_candidate_peaks(&correlations, &peak_lags, frame_seconds, Some(lag));
    let selected_score = correlations[lag];
    let related_lag = [lag / 2, lag.saturating_mul(2)]
        .into_iter()
        .filter(|related| *related >= min_lag && *related <= max_lag && *related != lag)
        .max_by(|left, right| correlations[*left].total_cmp(&correlations[*right]));
    let related_tempo_bpm = related_lag
        .filter(|related| {
            let related_score = correlations[*related];
            related_score.min(selected_score) >= related_score.max(selected_score) * 0.90
        })
        .map(|lag| bpm_for_lag(&correlations, lag, frame_seconds))
        .filter(|bpm| (60.0..=200.0).contains(bpm));
    let bpm = bpm_for_lag(&correlations, lag, frame_seconds);
    if !(60.0..=200.0).contains(&bpm) {
        diagnostics.rejection_reason = Some("outside_supported_tempo_range");
        return (None, diagnostics);
    }
    (
        Some(BpmAnalysis {
            bpm,
            confidence: correlations[lag].clamp(0.0, 1.0),
            related_tempo_bpm,
        }),
        diagnostics,
    )
}

fn bpm_candidate_peaks(
    correlations: &[f64],
    lags: &[usize],
    frame_seconds: f64,
    selected_lag: Option<usize>,
) -> Vec<BpmPeakDiagnostic> {
    lags.iter()
        .copied()
        .map(|lag| BpmPeakDiagnostic {
            lag_frames: lag,
            bpm: bpm_for_lag(correlations, lag, frame_seconds),
            normalized_autocorrelation: correlations[lag].clamp(0.0, 1.0),
            period_ratio_to_selected: selected_lag.map(|selected| lag as f64 / selected as f64),
        })
        .collect()
}

fn bpm_for_lag(correlations: &[f64], lag: usize, frame_seconds: f64) -> f64 {
    let left = correlations
        .get(lag.wrapping_sub(1))
        .copied()
        .unwrap_or(0.0);
    let right = correlations.get(lag + 1).copied().unwrap_or(0.0);
    let curvature = left - 2.0 * correlations[lag] + right;
    let shift = if curvature.abs() > 1e-12 {
        (0.5 * (left - right) / curvature).clamp(-0.5, 0.5)
    } else {
        0.0
    };
    (60.0 / ((lag as f64 + shift) * frame_seconds) * 10.0).round() / 10.0
}

/// Require a shorter-lag candidate to contain high-energy onset peaks in most
/// lag-sized bins. This is a coverage gate, not independent beat-phase
/// detection; autocorrelation still provides the periodic alignment.
fn onset_occupancy_per_period(envelope: &[f64], lag: usize) -> f64 {
    if lag == 0 || envelope.is_empty() {
        return 0.0;
    }
    let threshold = envelope.iter().copied().fold(0.0_f64, f64::max) * 0.30;
    if threshold <= f64::EPSILON {
        return 0.0;
    }
    let full_cycles = envelope.len() / lag;
    if full_cycles == 0 {
        return 0.0;
    }
    let peaks = (0..envelope.len())
        .filter(|index| {
            let value = envelope[*index];
            let previous = (*index).checked_sub(1).map_or(0.0, |at| envelope[at]);
            let next = envelope.get(*index + 1).copied().unwrap_or(0.0);
            value >= threshold && value >= previous && value > next
        })
        .collect::<Vec<_>>();
    let mut best = 0.0_f64;
    for phase in 0..lag {
        let mut occupied_cycles = vec![false; full_cycles];
        for peak in peaks.iter().copied().filter(|peak| *peak >= phase) {
            let cycle = (peak - phase) / lag;
            if let Some(occupied) = occupied_cycles.get_mut(cycle) {
                *occupied = true;
            }
        }
        let occupied = occupied_cycles.into_iter().filter(|value| *value).count();
        best = best.max(occupied as f64 / full_cycles as f64);
    }
    best
}

fn add_bpm_analysis(
    track: &Track,
    analysis: Option<BpmAnalysis>,
    diagnostics: Option<BpmDiagnostics>,
    error: Option<&str>,
) -> Track {
    if track.bpm.is_some() {
        return track.clone();
    }
    let mut track = track.clone();
    if !track.provenance.is_object() {
        track.provenance = serde_json::json!({});
    }
    if let Some(analysis) = analysis {
        track.bpm = Some(analysis.bpm);
        track.provenance["bpmAnalysis"] = serde_json::json!({
            "source": "decoded audio",
            "method": "10ms onset autocorrelation",
            "confidence": analysis.confidence,
            "confidenceMeaning": "normalized onset-autocorrelation strength, not a calibrated probability",
            "diagnosticsMeaning": "candidate peak scores and period ratios describe this signal; they are not calibrated probabilities",
            "relatedTempoAlternativeBpm": analysis.related_tempo_bpm,
            "tempoAmbiguity": analysis.related_tempo_bpm.is_some(),
            "bpm": analysis.bpm,
            "diagnostics": diagnostics
        });
    } else if let Some(error) = error {
        track.provenance["bpmAnalysis"] = serde_json::json!({
            "source": "decoded audio",
            "method": "10ms onset autocorrelation",
            "status": "unavailable",
            "reason": error
        });
    } else {
        track.provenance["bpmAnalysis"] = serde_json::json!({
            "source": "decoded audio",
            "method": "10ms onset autocorrelation",
            "status": "no confident estimate",
            "diagnostics": diagnostics
        });
    }
    track
}

/// Store a tempo/beat-grid result in `provenance.bpmAnalysis` (no schema change).
/// The compact grid keeps the first beat, tempo sections and downbeat anchor;
/// per-beat jitter is not persisted (see docs/bpm-key-detection.md).
pub fn add_tempo_analysis(
    track: &Track,
    analysis: Option<&burrata_tempo::TempoAnalysis>,
    error: Option<&str>,
) -> Track {
    if track.bpm.is_some() {
        return track.clone();
    }
    let mut track = track.clone();
    if !track.provenance.is_object() {
        track.provenance = serde_json::json!({});
    }
    let method = "burrata-tempo-v1: multi-band log spectral flux, comb tempogram, DP beat tracking";
    if let Some(t) = analysis {
        let round2 = |v: f64| (v * 100.0).round() / 100.0;
        let ms = |s: f64| (s * 1000.0).round();
        track.bpm = Some(round2(t.bpm));
        let beats = t.beat_deltas_ms();
        let first = beats.as_ref().map_or_else(
            || t.first_beat_seconds().unwrap_or(0.0),
            |(f, _)| f64::from(*f) / 1000.0,
        );
        track.provenance["bpmAnalysis"] = serde_json::json!({
            "source": "decoded audio",
            "method": method,
            "status": "complete",
            "bpm": round2(t.bpm),
            "confidence": round2(t.confidence),
            "confidenceMeaning": "agreement of tempogram peak and beat-grid regularity; below 0.6 fewer than half of measured tracks were within 4% of reference",
            "relatedTempoAlternativeBpm": t.octave_alternative_bpm.map(round2),
            "tempoAmbiguity": t.octave_alternative_bpm.is_some() && t.octave_confidence < 0.5,
            "octaveConfidence": round2(t.octave_confidence),
            "beatGrid": {
                "version": 1,
                "firstBeatMs": ms(first),
                "beatsPerBar": t.beats_per_bar,
                "downbeatOffsetMs": t.first_downbeat_seconds().map(ms),
                "downbeatConfidence": round2(t.downbeat_confidence),
                "beatCount": beats.as_ref().map_or(t.beats.len(), |(_, d)| d.len() + 1),
                "sections": t.sections.iter().map(|s| serde_json::json!({
                    "startMs": ms(s.start_seconds), "bpm": round2(s.bpm)
                })).collect::<Vec<_>>(),
                "beatDeltasMs": beats.as_ref().map(|(_, d)| d.clone()).unwrap_or_default(),
            },
        });
    } else if let Some(error) = error {
        track.provenance["bpmAnalysis"] = serde_json::json!({
            "source": "decoded audio", "method": method, "status": "unavailable", "reason": error
        });
    } else {
        track.provenance["bpmAnalysis"] = serde_json::json!({
            "source": "decoded audio", "method": method, "status": "no confident estimate"
        });
    }
    track
}

pub fn add_key_analysis(
    track: &Track,
    analysis: Option<KeyAnalysis>,
    diagnostics: Option<KeyDiagnostics>,
    error: Option<&str>,
) -> Track {
    if track
        .key
        .as_deref()
        .is_some_and(|key| !key.trim().is_empty())
    {
        return track.clone();
    }
    let mut track = track.clone();
    if !track.provenance.is_object() {
        track.provenance = serde_json::json!({});
    }
    let method = "burrata-chroma-v1: tuning-corrected harmonic chroma, key-profile blend; whole track and five distributed excerpts";
    if let Some(analysis) = analysis {
        track.key = Some(analysis.key.clone());
        let agreement_count = (analysis.confidence * 5.0).round() as usize;
        track.provenance["keyAnalysis"] = serde_json::json!({
            "source": "decoded audio",
            "method": method,
            "version": "burrata-chroma-v1",
            "status": "complete",
            "confidence": analysis.confidence,
            "confidenceMeaning": "fraction of five windows agreeing with the accepted key; not a calibrated probability",
            "diagnosticsMeaning": "profile fit is cosine similarity and margin is the winner-minus-runner-up difference; neither is a calibrated probability",
            "agreementCount": agreement_count,
            "camelot": burrata_tempo::key::camelot_for_name(&analysis.key),
            "wholeTrackKey": analysis.whole_track_key,
            "windowKeys": analysis.window_keys,
            "diagnostics": diagnostics
        });
    } else if let Some(error) = error {
        track.provenance["keyAnalysis"] = serde_json::json!({
            "source": "decoded audio",
            "method": method,
            "version": "burrata-chroma-v1",
            "status": "unavailable",
            "reason": error
        });
    } else {
        track.provenance["keyAnalysis"] = serde_json::json!({
            "source": "decoded audio",
            "method": method,
            "version": "burrata-chroma-v1",
            "status": "no_confident_estimate",
            "diagnostics": diagnostics
        });
    }
    track
}

fn is_manual_field(track: &Track, field: &str) -> bool {
    track.provenance["manualFields"][field] == true
}

async fn analyze_missing_fields(
    path: &Path,
    track: &Track,
    settings: &Settings,
    force: bool,
    analyzer: &Arc<dyn KeyAnalyzer>,
) -> Track {
    let manual_bpm = is_manual_field(track, "bpm");
    let manual_key = is_manual_field(track, "key");
    let mut analyzed = track.clone();
    if force && !manual_bpm {
        analyzed.bpm = None;
        if let Some(provenance) = analyzed.provenance.as_object_mut() {
            provenance.remove("bpmAnalysis");
        }
    }
    if force && !manual_key {
        analyzed.key = None;
        if let Some(provenance) = analyzed.provenance.as_object_mut() {
            provenance.remove("keyAnalysis");
        }
    }
    let need_bpm = !manual_bpm && analyzed.bpm.is_none();
    let need_key = !manual_key
        && analyzed
            .key
            .as_deref()
            .is_none_or(|key| key.trim().is_empty());
    if need_bpm || need_key {
        // One decode feeds both detectors.
        match decode_analysis_pcm(path, settings, need_bpm && !need_key).await {
            Ok(decoded) => {
                let decoded = Arc::new(decoded);
                if need_bpm {
                    let pcm = Arc::clone(&decoded);
                    match tokio::task::spawn_blocking(move || tempo_from_pcm(&pcm)).await {
                        Ok(tempo) => analyzed = add_tempo_analysis(&analyzed, tempo.as_ref(), None),
                        Err(e) => {
                            let error = format!("BPM analysis worker failed: {e}");
                            analyzed = add_tempo_analysis(&analyzed, None, Some(&error));
                        }
                    }
                }
                if need_key {
                    let (pcm, analyzer) = (Arc::clone(&decoded), Arc::clone(analyzer));
                    match tokio::task::spawn_blocking(move || {
                        estimate_key_with_diagnostics(analyzer.as_ref(), &pcm)
                    })
                    .await
                    {
                        Ok((analysis, diagnostics)) => {
                            analyzed =
                                add_key_analysis(&analyzed, analysis, Some(diagnostics), None)
                        }
                        Err(e) => {
                            let error = format!("Key analysis worker failed: {e}");
                            analyzed = add_key_analysis(&analyzed, None, None, Some(&error));
                        }
                    }
                }
            }
            Err(error) => {
                if need_bpm {
                    analyzed = add_tempo_analysis(&analyzed, None, Some(&error));
                }
                if need_key {
                    analyzed = add_key_analysis(&analyzed, None, None, Some(&error));
                }
            }
        }
    }
    analyzed
}

fn tag_version(version: &str) -> String {
    let version = version.trim();
    if let Some((prefix, duration)) = version
        .strip_suffix(')')
        .and_then(|value| value.rsplit_once(" ("))
    {
        let segments = duration.split(':').collect::<Vec<_>>();
        let is_clock = (2..=3).contains(&segments.len())
            && segments
                .iter()
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
            && segments
                .last()
                .and_then(|v| v.parse::<u8>().ok())
                .is_some_and(|v| v < 60)
            && (segments.len() == 2 || segments[1].parse::<u8>().ok().is_some_and(|v| v < 60));
        if is_clock && !prefix.trim().is_empty() {
            return prefix.trim_end().to_string();
        }
    }
    version.to_string()
}

fn tag_title(track: &Track) -> String {
    let version = track
        .version
        .as_deref()
        .map(tag_version)
        .unwrap_or_default();
    match track.version.as_deref().filter(|v| !v.trim().is_empty()) {
        Some(_) if !track.title.to_lowercase().contains(&version.to_lowercase()) => {
            format!("{} ({version})", track.title)
        }
        _ => track.title.clone(),
    }
}

#[derive(Debug)]
struct MediaInfo {
    format_name: Option<String>,
    codec: String,
    bitrate: Option<f64>,
    bitrate_origin: Option<String>,
    sample_rate: Option<u32>,
    channels: Option<u32>,
    bit_depth: Option<u32>,
    duration: f64,
    size_bytes: Option<u64>,
}

pub async fn inspect_quality_facts(path: &Path, settings: &Settings) -> Result<AudioFacts, String> {
    let info = probe(path, settings).await?;
    Ok(AudioFacts {
        codec: info.codec,
        bitrate_kbps: info.bitrate,
        bitrate_origin: info.bitrate_origin,
        sample_rate: info.sample_rate,
        channels: info.channels,
        bit_depth: info.bit_depth,
        duration_seconds: Some(info.duration),
        size_bytes: info.size_bytes,
    })
}

pub async fn verify_bandcamp_stream_download(
    path: &Path,
    settings: &Settings,
    expected_seconds: f64,
) -> Result<f64, String> {
    let info = probe(path, settings)
        .await
        .map_err(|_| "Downloaded Bandcamp stream could not be inspected".to_owned())?;
    validate_bandcamp_stream_media(&info, expected_seconds)
}

fn validate_bandcamp_stream_media(info: &MediaInfo, expected_seconds: f64) -> Result<f64, String> {
    if info.codec != "mp3"
        || info.format_name.as_deref() != Some("mp3")
        || !matches!(info.sample_rate, Some(44_100 | 48_000))
    {
        return Err("Downloaded Bandcamp stream is not MPEG audio".into());
    }
    if !expected_seconds.is_finite() || (info.duration - expected_seconds).abs() > 2.0 {
        return Err("Downloaded Bandcamp stream duration does not match the track".into());
    }
    info.bitrate
        .filter(|rate| rate.is_finite() && *rate > 0.0)
        .ok_or_else(|| "Downloaded Bandcamp stream bitrate could not be verified".into())
}

fn resolve_bitrate(
    stream_bitrate_kbps: Option<f64>,
    format_bitrate_kbps: Option<f64>,
    size_bytes: Option<u64>,
    duration_seconds: f64,
) -> (Option<f64>, Option<String>) {
    if let Some(value) = stream_bitrate_kbps.filter(|value| value.is_finite() && *value > 0.0) {
        (Some(value), Some("stream".into()))
    } else if let Some(value) =
        format_bitrate_kbps.filter(|value| value.is_finite() && *value > 0.0)
    {
        (Some(value), Some("format-average".into()))
    } else if let (Some(size), duration) = (size_bytes, duration_seconds) {
        (
            Some(size as f64 * 8.0 / duration / 1000.0),
            Some("file-size-estimate".into()),
        )
    } else {
        (None, None)
    }
}

pub async fn verify_lossless_fallback(path: &Path, settings: &Settings) -> Result<(), String> {
    let info = probe(path, settings).await?;
    if matches!(
        info.codec.as_str(),
        "flac" | "alac" | "wavpack" | "ape" | "tta"
    ) || info.codec.starts_with("pcm_")
    {
        Ok(())
    } else {
        Err(format!(
            "Fallback audio is {}, but lossless audio is required",
            info.codec
        ))
    }
}

// FFmpeg streamhash v2 reports the stream type in a header and adds a byte
// count to the data row. Older builds put the type and algorithm in the row.
fn audio_packet_digest(text: &str) -> Option<&str> {
    let mut rows = text.lines().filter(|line| !line.starts_with('#'));
    let row = rows.next()?.trim();
    if rows.next().is_some() {
        return None;
    }
    let digest = if let Some(digest) = row.strip_prefix("0,a,SHA256=") {
        digest
    } else {
        for required in ["#version: 2", "#hash: SHA256", "#media_type 0: audio"] {
            if !text.lines().any(|line| line.trim() == required) {
                return None;
            }
        }
        let (size, digest) = row.strip_prefix("0,")?.split_once(',')?;
        if size.trim().parse::<u64>().ok()? == 0 {
            return None;
        }
        digest.trim()
    };
    (digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit())).then_some(digest)
}

/// Stream-copy hashing compares every encoded audio packet without decoding,
/// resampling or retaining media in memory. Accept exactly one audio stream.
pub(crate) async fn same_audio(a: &Path, b: &Path, settings: &Settings) -> Result<(), String> {
    async fn packets(path: &Path, settings: &Settings) -> Result<String, String> {
        let mut command = Command::new(crate::tools::executable(&settings.ffmpeg_path, "ffmpeg"));
        crate::tools::configure_no_console_tokio(&mut command);
        let output = tokio::time::timeout(
            Duration::from_secs(600),
            command
                .kill_on_drop(true)
                .args(["-nostdin", "-v", "error", "-xerror", "-i"])
                .arg(path)
                .args([
                    "-map",
                    "0:a",
                    "-c:a",
                    "copy",
                    "-f",
                    "streamhash",
                    "-hash",
                    "sha256",
                    "-",
                ])
                .output(),
        )
        .await
        .map_err(|_| "Audio verification timed out")?
        .map_err(|_| "Could not verify audio")?;
        let text = std::str::from_utf8(&output.stdout).map_err(|_| "Invalid audio hash")?;
        if !output.status.success() || !output.stderr.is_empty() {
            return Err("Cannot prove audio preservation".into());
        }
        audio_packet_digest(text)
            .map(str::to_owned)
            .ok_or_else(|| "Cannot prove audio preservation".into())
    }
    // A packet hash cannot account for embedded artwork, custom text,
    // lyrics or other non-audio fields. Retain the original on any loss.
    let original = a.to_path_buf();
    let published = b.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let read = |p: &Path| {
            Probe::open(p)
                .and_then(|p| Ok(p.guess_file_type()?))
                .and_then(|p| p.read())
                .map_err(|_| "Cannot verify source metadata")
        };
        let before = read(&original)?;
        let after = read(&published)?;
        for tag in before.tags() {
            for item in tag.items() {
                if !after.tags().iter().any(|t| t.items().any(|i| i == item)) {
                    return Err("Source metadata differs. Original retained for review.");
                }
            }
            for picture in tag.pictures() {
                if !after.tags().iter().any(|t| t.pictures().contains(picture)) {
                    return Err("Source artwork differs. Original retained for review.");
                }
            }
        }
        Ok(())
    })
    .await
    .map_err(|_| "Metadata verification stopped")??;
    let left = probe(a, settings).await?;
    let right = probe(b, settings).await?;
    if left.codec != right.codec
        || left.sample_rate.is_none()
        || left.sample_rate != right.sample_rate
        || left.channels.is_none()
        || left.channels != right.channels
        || left.bit_depth != right.bit_depth
        || packets(a, settings).await? != packets(b, settings).await?
    {
        return Err("Audio stream differs from original".into());
    }
    Ok(())
}

async fn probe(path: &Path, settings: &Settings) -> Result<MediaInfo, String> {
    let run = |legacy_fd: bool, proc_fd: bool| {
        let mut command = Command::new(crate::tools::executable(&settings.ffprobe_path, "ffprobe"));
        crate::tools::configure_no_console_tokio(&mut command);
        command
            .kill_on_drop(true)
            .args([
                "-v",
                "error",
                "-protocol_whitelist",
                burrata_core::local_source::local_input_protocols(path),
                "-format_whitelist",
                crate::tools::INPUT_FORMATS,
                "-select_streams",
                "a:0",
                "-show_entries",
                "stream=codec_name,bit_rate,duration,sample_rate,channels,bits_per_sample,bits_per_raw_sample:format=duration,bit_rate,format_name",
                "-of",
                "json",
            ]);
        match burrata_core::local_source::fd_input(path) {
            // ffmpeg 5.1+ wants the descriptor as an option; older builds only know the `fd:N` URL.
            Some(_) if legacy_fd => {
                command.arg(path);
            }
            // An ffmpeg with no `fd:` protocol at all (Ubuntu 22.04's 4.4): off Android the inherited
            // descriptor can be reopened through /proc (an Android picker document cannot).
            Some(fd) if proc_fd => {
                command.arg(format!("/proc/self/fd/{fd}"));
            }
            _ => {
                let mut input = Vec::new();
                burrata_core::local_source::push_child_input(&mut input, None, path);
                command.args(input);
            }
        }
        async move {
            tokio::time::timeout(Duration::from_secs(30), command.output())
                .await
                .map_err(|_| "Media inspection timed out".to_string())?
                .map_err(|e| format!("Cannot run ffprobe: {e}"))
        }
    };
    let mut output = run(false, false).await?;
    if !output.status.success() && burrata_core::local_source::is_fd_input(path) {
        if String::from_utf8_lossy(&output.stderr).contains("Option not found") {
            output = run(true, false).await?;
        }
        if !output.status.success()
            && !cfg!(target_os = "android")
            && String::from_utf8_lossy(&output.stderr).contains("Protocol not found")
        {
            output = run(false, true).await?;
        }
    }
    if !output.status.success() {
        return Err(format!(
            "Invalid media: {}",
            String::from_utf8_lossy(&output.stderr)
                .chars()
                .take(1000)
                .collect::<String>()
        ));
    }
    let value: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("Invalid ffprobe output: {e}"))?;
    let stream = value["streams"]
        .as_array()
        .and_then(|v| v.first())
        .ok_or("File contains no audio stream")?;
    let number = |v: &serde_json::Value| {
        v.as_f64()
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
    };
    let duration = number(&stream["duration"])
        .or_else(|| number(&value["format"]["duration"]))
        .filter(|n| n.is_finite() && *n > 0.0)
        .ok_or("Audio duration is missing or invalid")?;
    let codec = stream["codec_name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("Audio codec is missing")?
        .to_owned();
    let stream_bitrate = number(&stream["bit_rate"])
        .filter(|n| n.is_finite() && *n > 0.0)
        .map(|n| n / 1000.0);
    let format_bitrate = number(&value["format"]["bit_rate"])
        .filter(|n| n.is_finite() && *n > 0.0)
        .map(|n| n / 1000.0);
    let size_bytes = std::fs::metadata(path).ok().map(|metadata| metadata.len());
    let (bitrate, bitrate_origin) =
        resolve_bitrate(stream_bitrate, format_bitrate, size_bytes, duration);
    let parse_u32 = |value: &serde_json::Value| {
        value
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .or_else(|| value.as_str()?.parse().ok())
    };
    let sample_rate =
        parse_u32(&stream["sample_rate"]).or_else(|| (codec == "opus").then_some(48_000));
    let channels = parse_u32(&stream["channels"]).or_else(|| (codec == "opus").then_some(2));
    let bit_depth = parse_u32(&stream["bits_per_raw_sample"])
        .filter(|value| *value > 0)
        .or_else(|| parse_u32(&stream["bits_per_sample"]).filter(|value| *value > 0));
    Ok(MediaInfo {
        format_name: value["format"]["format_name"].as_str().map(str::to_owned),
        codec,
        bitrate,
        bitrate_origin,
        sample_rate,
        channels,
        bit_depth,
        duration,
        size_bytes,
    })
}

pub use burrata_core::file_identity::published_audio_extension;

fn safe_component(value: &str) -> String {
    let mut result: String = value
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .take(100)
        .collect();
    // Keep the complete filename below common 255-byte filesystem limits,
    // including multibyte artist names and collision suffixes.
    while result.len() > 90 {
        result.pop();
    }
    result = result.trim().trim_end_matches(['.', ' ']).to_string();
    if result.is_empty() {
        result = "Unknown".into();
    }
    let first = result.split('.').next().unwrap_or("").to_ascii_uppercase();
    if matches!(
        first.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    ) {
        result.insert(0, '_');
    }
    result
}
fn publication_title(track: &Track) -> String {
    match track.version.as_deref().filter(|v| !v.trim().is_empty()) {
        Some(v) if !track.title.to_lowercase().contains(&v.to_lowercase()) => {
            format!("{} ({})", track.title, v)
        }
        _ => track.title.clone(),
    }
}

fn file_stem(track: &Track) -> String {
    format!(
        "{} - {}",
        safe_component(&track.artist),
        safe_component(&publication_title(track))
    )
}

fn album_publication_artist(track: &Track) -> &str {
    if compilation_credit(track) {
        return "Various Artists";
    }
    track
        .album_artist
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(&track.artist)
}

fn compilation_credit(track: &Track) -> bool {
    track.album_artist.as_deref().is_some_and(|artist| {
        let name = artist.trim();
        name.eq_ignore_ascii_case("various artists") || name.eq_ignore_ascii_case("various")
    })
}

fn release_year(track: &Track) -> Option<&str> {
    let date = track.release_date.as_deref()?.trim();
    let year = date.split('-').next()?;
    (year.len() == 4 && year.bytes().all(|byte| byte.is_ascii_digit()) && year != "0000")
        .then_some(year)
}

fn musicbrainz_publication_id<'a>(track: &'a Track, field: &str) -> Option<&'a str> {
    (track.provenance["catalogProvider"] == "musicbrainz")
        .then(|| track.provenance[field].as_str())
        .flatten()
        .filter(|id| crate::spotify_mb_crosswalk::valid_mbid(id))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditionKind {
    Mbid,
    Ytm,
    Spotify,
}

fn release_edition_identity(track: &Track) -> Option<(EditionKind, String)> {
    if let Some(id) = musicbrainz_publication_id(track, "releaseId")
        .or_else(|| musicbrainz_publication_id(track, "musicbrainzReleaseId"))
        .or_else(|| {
            track.provenance["embeddedIdentifiers"]["musicbrainzReleaseId"]
                .as_str()
                .filter(|id| crate::spotify_mb_crosswalk::valid_mbid(id))
        })
    {
        return Some((EditionKind::Mbid, id.to_ascii_lowercase()));
    }
    if track.provenance["catalogProvider"] == "youtube-music" {
        if let Some(id) = track.provenance["albumBrowseId"]
            .as_str()
            .filter(|id| crate::youtube_music::valid_playback_album_id(id))
        {
            return Some((EditionKind::Ytm, format!("ytm:{id}")));
        }
    }
    if track.provider == "spotify" {
        if let Some(id) = track.provenance["recordingContext"]["albumId"]
            .as_str()
            .filter(|id| crate::spotify_mb_crosswalk::valid_spotify_id(id))
        {
            return Some((EditionKind::Spotify, format!("spotify:{id}")));
        }
    }
    None
}

fn release_disambiguation(track: &Track) -> Option<&str> {
    track.provenance["releaseDisambiguation"]
        .as_str()
        .or_else(|| track.provenance["albumDisambiguation"].as_str())
        .or_else(|| track.provenance["disambiguation"].as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn edition_short_tag(kind: EditionKind, id: &str, prefix_chars: usize) -> String {
    let raw = match kind {
        EditionKind::Mbid => id,
        EditionKind::Ytm => id.strip_prefix("ytm:").unwrap_or(id),
        EditionKind::Spotify => id.strip_prefix("spotify:").unwrap_or(id),
    };
    let short: String = raw.chars().take(prefix_chars).collect();
    match kind {
        EditionKind::Mbid => safe_component(&short),
        EditionKind::Ytm => format!("ytm-{}", safe_component(&short)),
        EditionKind::Spotify => format!("spotify-{}", safe_component(&short)),
    }
}

fn audio_file_release_mbid(path: &Path) -> Option<String> {
    let tagged = Probe::open(path)
        .ok()?
        .guess_file_type()
        .ok()?
        .read()
        .ok()?;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag())?;
    tag.get_string(&ItemKey::MusicBrainzReleaseId)
        .map(str::trim)
        .filter(|id| crate::spotify_mb_crosswalk::valid_mbid(id))
        .map(str::to_ascii_lowercase)
}

fn folder_collides_with_edition(
    folder: &Path,
    my_kind: EditionKind,
    my_id: &str,
    planned_editions: Option<&std::collections::HashMap<PathBuf, String>>,
) -> bool {
    if let Some(planned) = planned_editions.and_then(|map| map.get(folder)) {
        if !planned.eq_ignore_ascii_case(my_id) {
            return true;
        }
    }
    if !folder.is_dir() || my_kind != EditionKind::Mbid {
        return false;
    }
    let Ok(entries) = fs::read_dir(folder) else {
        return false;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() || !burrata_core::file_identity::is_supported_import_audio(&path) {
            continue;
        }
        if let Some(existing_mbid) = audio_file_release_mbid(&path) {
            if !existing_mbid.eq_ignore_ascii_case(my_id) {
                return true;
            }
        }
    }
    false
}

fn base_release_folder(track: &Track) -> String {
    let title = track
        .album
        .as_deref()
        .filter(|title| !title.trim().is_empty())
        .unwrap_or(&track.title);
    let mut folder = safe_component(title);
    if let Some(year) = release_year(track) {
        folder.push_str(&format!(" ({year})"));
    }
    folder
}

fn resolve_release_folder(
    artist_directory: &Path,
    track: &Track,
    mut planned_editions: Option<&mut std::collections::HashMap<PathBuf, String>>,
) -> String {
    let base = base_release_folder(track);
    let Some((kind, edition_id)) = release_edition_identity(track) else {
        return base;
    };
    let plain_path = artist_directory.join(&base);
    if !folder_collides_with_edition(&plain_path, kind, &edition_id, planned_editions.as_deref()) {
        if let Some(map) = planned_editions.as_deref_mut() {
            map.insert(plain_path, edition_id);
        }
        return base;
    }
    if let Some(disambig) = release_disambiguation(track) {
        let candidate_name = safe_component(&format!("{base} ({disambig})"));
        let candidate_path = artist_directory.join(&candidate_name);
        if !folder_collides_with_edition(
            &candidate_path,
            kind,
            &edition_id,
            planned_editions.as_deref(),
        ) {
            if let Some(map) = planned_editions.as_deref_mut() {
                map.insert(candidate_path, edition_id);
            }
            return candidate_name;
        }
    }
    for prefix_len in [8usize, 12, edition_id.len()] {
        let suffix = edition_short_tag(kind, &edition_id, prefix_len);
        let candidate_name = safe_component(&format!("{base} [{suffix}]"));
        let candidate_path = artist_directory.join(&candidate_name);
        if !folder_collides_with_edition(
            &candidate_path,
            kind,
            &edition_id,
            planned_editions.as_deref(),
        ) {
            if let Some(map) = planned_editions.as_deref_mut() {
                map.insert(candidate_path, edition_id);
            }
            return candidate_name;
        }
    }
    let suffix = edition_short_tag(kind, &edition_id, edition_id.len());
    safe_component(&format!("{base} [{suffix}]"))
}

fn verified_release_cover(track: &Track) -> bool {
    let Some(id) = musicbrainz_publication_id(track, "releaseId") else {
        return false;
    };
    let Some(url) = track
        .artwork_url
        .as_deref()
        .and_then(|url| url::Url::parse(url).ok())
    else {
        return false;
    };
    url.scheme() == "https"
        && url.host_str() == Some("coverartarchive.org")
        && url.path().split('/').eq(["", "release", id, "front-250"])
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
}

fn publish_release_cover(stage: &Path, audio_path: &Path, cover: &[u8]) -> std::io::Result<()> {
    let Some(directory) = audio_path.parent() else {
        return Ok(());
    };
    let mut temp = tempfile::NamedTempFile::new_in(stage)?;
    temp.write_all(cover)?;
    temp.as_file().sync_all()?;
    let linked = {
        #[cfg(target_os = "android")]
        {
            // No hard links in app storage on Android: take the name by moving the temp file.
            temp.persist_noclobber(directory.join("cover.jpg"))
                .map(|_| ())
                .map_err(|e| e.error)
        }
        #[cfg(not(target_os = "android"))]
        {
            fs::hard_link(temp.path(), directory.join("cover.jpg"))
        }
    };
    match linked {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

pub fn direct_library_publication_stem(track: &Track) -> String {
    if track.track_number.is_some_and(|number| number > 0) {
        numbered_publication_stem(track)
    } else {
        safe_component(&publication_title(track))
    }
}

fn numbered_publication_stem(track: &Track) -> String {
    let number = track.track_number.filter(|number| *number > 0).unwrap_or(1);
    let disc = if track.disc_total.is_some_and(|total| total > 1)
        || track.disc_number.is_some_and(|number| number > 1)
    {
        format!(
            "{:02}-",
            track.disc_number.filter(|number| *number > 0).unwrap_or(1)
        )
    } else {
        String::new()
    };
    let artist = if compilation_credit(track) {
        format!("{} - ", safe_component(&track.artist))
    } else {
        String::new()
    };
    let prefix = format!("{disc}{number:02} - {artist}");
    let mut title = safe_component(&publication_title(track));
    while prefix.len() + title.len() + " [take 999].flac".len() > 255 && !title.is_empty() {
        title.pop();
    }
    format!("{prefix}{title}")
}

#[cfg(test)]
mod compatible_download_layout_tests {
    use super::*;

    #[test]
    fn album_paths_preserve_disc_order_and_disambiguate_only_on_real_mbid_collision() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mbid_1 = "00000000-0000-4000-8000-000000000001";
        let mbid_2 = "11111111-0000-4000-8000-000000000002";
        let mbid_3 = "22222222-0000-4000-8000-000000000003";

        let mut track = Track {
            artist: "Band".into(),
            title: "Song".into(),
            album: Some("Album".into()),
            release_date: Some("2000-02".into()),
            track_number: Some(5),
            disc_number: Some(1),
            disc_total: Some(2),
            provenance: serde_json::json!({
                "catalogProvider": "musicbrainz", "releaseId": mbid_1,
            }),
            ..Track::default()
        };
        // Plain Album (Year) when there is no collision on disk.
        let first_dir = publication_directory(root, &track, DownloadLayout::LidarrJellyfin, None);
        assert_eq!(first_dir, root.join("Band").join("Album (2000)"));
        assert_eq!(numbered_publication_stem(&track), "01-05 - Song");
        track.disc_number = Some(2);
        assert_eq!(numbered_publication_stem(&track), "02-05 - Song");

        // Write a real audio file for mbid_1 into Band/Album (2000) on disk.
        fs::create_dir_all(&first_dir).unwrap();
        let existing_file = first_dir.join("01-05 - Song.flac");
        let generated = std::process::Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=1",
                "-c:a",
                "flac",
                "-metadata",
                &format!("MUSICBRAINZ_ALBUMID={mbid_1}"),
                "-y",
            ])
            .arg(&existing_file)
            .output()
            .unwrap();
        assert!(generated.status.success());

        // Same release MBID stays in the plain Album (2000) folder.
        assert_eq!(
            publication_directory(root, &track, DownloadLayout::LidarrJellyfin, None),
            first_dir
        );

        // Different release MBID WITH MusicBrainz disambiguation uses disambiguation first.
        track.provenance["releaseId"] = serde_json::json!(mbid_2);
        track.provenance["releaseDisambiguation"] = serde_json::json!("Deluxe Edition");
        assert_eq!(
            publication_directory(root, &track, DownloadLayout::LidarrJellyfin, None),
            root.join("Band").join("Album (2000) (Deluxe Edition)")
        );

        // Different release MBID WITHOUT disambiguation falls back to short ID.
        track
            .provenance
            .as_object_mut()
            .unwrap()
            .remove("releaseDisambiguation");
        track.provenance["releaseId"] = serde_json::json!(mbid_3);
        assert_eq!(
            publication_directory(root, &track, DownloadLayout::LidarrJellyfin, None),
            root.join("Band").join("Album (2000) [22222222]")
        );
    }

    #[test]
    fn singles_compilations_and_unsafe_labels_use_safe_fallbacks() {
        let mut track = Track {
            title: "NUL".into(),
            artist: "CON".into(),
            ..Track::default()
        };
        let root = Path::new("Music");
        assert_eq!(
            publication_directory(root, &track, DownloadLayout::LidarrJellyfin, None),
            root.join("_CON").join("_NUL")
        );
        // Singles without track numbers use 01 - Title.
        assert_eq!(numbered_publication_stem(&track), "01 - _NUL");
        track.title = "é".repeat(255);
        track.artist = "é".repeat(255);
        track.album_artist = Some("various".into());
        track.album = Some("Album".into());
        track.release_date = Some("2022".into());
        track.track_number = Some(3);
        let stem = numbered_publication_stem(&track);
        assert!(stem.starts_with("03 - "));
        assert!(stem.contains(" - "));
        assert!(stem.len() + " [take 999].flac".len() <= 255);
        assert_eq!(
            publication_directory(root, &track, DownloadLayout::LidarrJellyfin, None),
            root.join("Various Artists").join("Album (2022)")
        );
    }

    #[test]
    fn f5_tag_media_writes_originaldate_only_for_true_first_release_and_preserves_existing() {
        let dir = tempfile::tempdir().unwrap();
        let make_flac = |name: &str| {
            let file = dir.path().join(name);
            let generated = std::process::Command::new("ffmpeg")
                .args([
                    "-nostdin",
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:duration=1",
                    "-c:a",
                    "flac",
                    "-y",
                ])
                .arg(&file)
                .output()
                .unwrap();
            assert!(generated.status.success());
            file
        };

        let first_release_file = make_flac("originaldate.flac");
        let track = Track {
            artist: "Band".into(),
            title: "Song".into(),
            release_date: Some("2020-05-01".into()),
            provenance: serde_json::json!({
                "originalDate": "1998-03-14"
            }),
            ..Track::default()
        };
        tag_media(&first_release_file, &track, None).unwrap();
        let tagged = Probe::open(&first_release_file)
            .unwrap()
            .guess_file_type()
            .unwrap()
            .read()
            .unwrap();
        let tag = tagged.primary_tag().unwrap();
        assert_eq!(tag.get_string(&ItemKey::ReleaseDate), Some("2020-05-01"));
        assert_eq!(
            tag.get_string(&ItemKey::OriginalReleaseDate),
            Some("1998-03-14")
        );

        let reissue_file = make_flac("reissue-no-originaldate.flac");
        let reissue = Track {
            artist: "Band".into(),
            title: "Song".into(),
            release_date: Some("2021-01-01".into()),
            recording_date: Some("2020-02-02".into()),
            ..Track::default()
        };
        tag_media(&reissue_file, &reissue, None).unwrap();
        let reissue_tagged = Probe::open(&reissue_file)
            .unwrap()
            .guess_file_type()
            .unwrap()
            .read()
            .unwrap();
        let reissue_tag = reissue_tagged.primary_tag().unwrap();
        assert_eq!(
            reissue_tag.get_string(&ItemKey::ReleaseDate),
            Some("2021-01-01")
        );
        assert_eq!(reissue_tag.get_string(&ItemKey::OriginalReleaseDate), None);

        // Pre-existing ORIGINALDATE must never be cleared when a later tag write has none.
        let mut preserve_tagged = Probe::open(&reissue_file)
            .unwrap()
            .guess_file_type()
            .unwrap()
            .read()
            .unwrap();
        preserve_tagged
            .primary_tag_mut()
            .unwrap()
            .insert_text(ItemKey::OriginalReleaseDate, "1977-01-01".to_string());
        preserve_tagged
            .save_to_path(&reissue_file, lofty::config::WriteOptions::default())
            .unwrap();
        tag_media(&reissue_file, &reissue, None).unwrap();
        let after_preserve = Probe::open(&reissue_file)
            .unwrap()
            .guess_file_type()
            .unwrap()
            .read()
            .unwrap();
        assert_eq!(
            after_preserve
                .primary_tag()
                .unwrap()
                .get_string(&ItemKey::OriginalReleaseDate),
            Some("1977-01-01")
        );
    }

    #[test]
    fn reorganization_previews_only_registered_downloads_without_creating_folders() {
        let directory = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(directory.path()).unwrap();
        let settings = Settings {
            music_directory: root.to_str().unwrap().into(),
            ..Settings::default()
        };
        let asset = |name: &str, downloaded: bool| -> LocalAsset {
            let path = root.join(format!("{name}.flac"));
            fs::write(&path, name).unwrap();
            serde_json::from_value(serde_json::json!({
                "id": name, "recordingId": name, "path": path, "hash": name,
                "sourceCodec": "flac", "finalCodec": "flac", "processing": "fixture",
                "track": Track {
                    artist: "Band".into(), album: Some("Album".into()),
                    title: name.into(), track_number: Some(2),
                    provenance: if downloaded { serde_json::json!({"publicationJobId":name}) } else { serde_json::Value::Null },
                    ..Track::default()
                }
            })).unwrap()
        };
        let first = asset("Track", true);
        let ignored = asset("Imported", false);
        let previews = preview_download_moves(&settings, &[first, ignored]).unwrap();
        assert_eq!(previews.len(), 1);
        assert_eq!(previews[0].status, DownloadMoveStatus::Ready);
        assert_eq!(
            previews[0].destination_path.as_deref(),
            root.join("Band")
                .join("Album")
                .join("02 - Track.flac")
                .to_str()
        );
        assert!(!root.join("Band").exists());

        let mut colliding = asset("Another file", true);
        colliding.track.title = "Track".into();
        let first = asset("Track", true);
        let previews = preview_download_moves(&settings, &[first, colliding]).unwrap();
        assert!(previews
            .iter()
            .all(|row| row.status == DownloadMoveStatus::DestinationOccupied));
        assert!(!root.join("Band").exists());
    }

    fn move_fixture(store: &crate::Store, root: &Path) -> LocalAsset {
        let source = root.join("Band - Song.flac");
        fs::write(&source, b"registered audio fixture").unwrap();
        let asset: LocalAsset = serde_json::from_value(serde_json::json!({
            "id": "registered", "recordingId": "catalog:track", "path": source, "hash": hash_file(&source).unwrap(),
            "sourceCodec": "flac", "finalCodec": "flac", "processing": "fixture",
            "track": Track {
                id: "catalog:track".into(), provider: "catalog".into(), provider_id: "track".into(),
                title: "Song".into(), artist: "Band".into(), album: Some("Album".into()),
                track_number: Some(2), asset_id: Some("registered".into()),
                local_path: Some(source.to_string_lossy().into_owned()),
                provenance: serde_json::json!({"publicationJobId":"job"}),
                ..Track::default()
            },
        })).unwrap();
        store.save_asset(&asset).unwrap();
        let job: crate::models::DownloadJob = serde_json::from_value(serde_json::json!({
            "id": "job", "track": asset.track, "candidate": Candidate::default(),
            "state": "completed", "progress": 100.0, "error": null, "outputPath": asset.path,
            "createdAt": "", "outputProfile": "source",
        }))
        .unwrap();
        store.save_job(&job).unwrap();
        asset
    }

    #[test]
    fn reorganization_recovers_linked_download_and_updates_bookmark_snapshot() {
        let directory = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(directory.path()).unwrap();
        let store = crate::test_support::open_store(&root.join("library.sqlite")).unwrap();
        let settings = Settings {
            music_directory: root.to_str().unwrap().into(),
            ..Settings::default()
        };
        let asset = move_fixture(&store, &root);
        let bookmark = store
            .create_track_bookmark(
                "fixture-source",
                Some("catalog:track"),
                &asset.track,
                1.0,
                Some("Cue"),
            )
            .unwrap();
        let preview = preview_download_moves(&settings, &[asset.clone()])
            .unwrap()
            .pop()
            .unwrap();
        let request = DownloadMoveRequest {
            asset_id: asset.id.clone(),
            source_path: asset.path.clone(),
            destination_path: preview.destination_path.unwrap(),
        };
        let journal = DownloadMoveJournal {
            request,
            hash: asset.hash.clone(),
        };
        let (source, target) = verify_download_move_paths(&root, &journal).unwrap();
        let stage = move_journal_root(&root).join(uuid::Uuid::new_v4().to_string());
        create_confined_directory(&root, &stage).unwrap();
        create_confined_directory(&root, target.parent().unwrap()).unwrap();
        write_download_move_journal(&stage, &journal).unwrap();
        fs::hard_link(&source, stage.join("audio")).unwrap();
        fs::hard_link(stage.join("audio"), &target).unwrap();

        assert!(recover_download_moves(&store, &settings)
            .unwrap()
            .is_empty());
        assert!(!source.exists());
        assert!(target.exists());
        assert!(!stage.exists());
        let moved = store.get_asset_by_id(&asset.id).unwrap().unwrap();
        assert_eq!(moved.path, journal.request.destination_path);
        assert_eq!(moved.hash, asset.hash);
        assert_eq!(
            store.get_job("job").unwrap().output_path.as_deref(),
            target.to_str()
        );
        let saved = store.get_track_bookmark(&bookmark.id).unwrap().unwrap();
        assert_eq!(saved.source_key, bookmark.source_key);
        assert_eq!(saved.track.local_path.as_deref(), target.to_str());
    }
    #[test]
    fn download_move_refuses_reserved_paths_active_jobs_and_changed_files_before_linking() {
        let directory = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(directory.path()).unwrap();
        let store = crate::test_support::open_store(&root.join("library.sqlite")).unwrap();
        let settings = Settings {
            music_directory: root.to_str().unwrap().into(),
            ..Settings::default()
        };
        let asset = move_fixture(&store, &root);
        let target = root.join("Band").join("Album").join("02 - Song.flac");
        let request = || DownloadMoveRequest {
            asset_id: asset.id.clone(),
            source_path: asset.path.clone(),
            destination_path: target.to_str().unwrap().into(),
        };
        let mut job = store.get_job("job").unwrap();
        job.state = "downloading".into();
        store.save_job(&job).unwrap();
        assert_eq!(
            preview_registered_download_moves(&store, &settings).unwrap()[0].status,
            DownloadMoveStatus::DownloadActive
        );
        assert!(apply_download_move(&store, &settings, request()).is_err());
        job.state = "completed".into();
        store.save_job(&job).unwrap();
        assert_eq!(
            preview_registered_download_moves(&store, &settings).unwrap()[0].status,
            DownloadMoveStatus::Ready
        );
        fs::write(&asset.path, b"updated outside Burrata").unwrap();
        assert!(apply_download_move(&store, &settings, request())
            .unwrap_err()
            .contains("changed"));
        fs::write(&asset.path, b"registered audio fixture").unwrap();
        let mut reserved = asset.clone();
        reserved.id = "missing-destination".into();
        reserved.path = target.to_str().unwrap().into();
        reserved.track.provenance = serde_json::Value::Null;
        store.save_asset(&reserved).unwrap();
        assert_eq!(
            preview_registered_download_moves(&store, &settings).unwrap()[0].status,
            DownloadMoveStatus::DestinationRegistered
        );
        assert!(apply_download_move(&store, &settings, request()).is_err());
        assert!(!target.exists());
        assert!(!move_journal_root(&root).exists());
        assert!(Path::new(&asset.path).exists());
    }

    #[test]
    fn recovery_rolls_back_owned_destination_after_a_database_refusal() {
        let directory = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(directory.path()).unwrap();
        let store = crate::test_support::open_store(&root.join("library.sqlite")).unwrap();
        let settings = Settings {
            music_directory: root.to_str().unwrap().into(),
            ..Settings::default()
        };
        let asset = move_fixture(&store, &root);
        let preview = preview_registered_download_moves(&store, &settings)
            .unwrap()
            .pop()
            .unwrap();
        let journal = DownloadMoveJournal {
            request: DownloadMoveRequest {
                asset_id: asset.id.clone(),
                source_path: asset.path.clone(),
                destination_path: preview.destination_path.unwrap(),
            },
            hash: asset.hash,
        };
        let (source, target) = verify_download_move_paths(&root, &journal).unwrap();
        let stage = move_journal_root(&root).join(uuid::Uuid::new_v4().to_string());
        create_confined_directory(&root, &stage).unwrap();
        create_confined_directory(&root, target.parent().unwrap()).unwrap();
        write_download_move_journal(&stage, &journal).unwrap();
        fs::hard_link(&source, stage.join("audio")).unwrap();
        fs::hard_link(stage.join("audio"), &target).unwrap();
        let mut job = store.get_job("job").unwrap();
        job.state = "downloading".into();
        store.save_job(&job).unwrap();

        let errors = recover_download_moves(&store, &settings).unwrap();
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("job still owns"));
        assert!(source.exists());
        assert!(!target.exists());
        assert!(!stage.exists());
        assert_eq!(
            store.get_asset_by_id(&asset.id).unwrap().unwrap().path,
            asset.path
        );
        assert!(recover_download_moves(&store, &settings)
            .unwrap()
            .is_empty());
    }
}

pub fn publication_directory(
    library: &Path,
    track: &Track,
    layout: DownloadLayout,
    playlist: Option<&DownloadPlaylistContext>,
) -> PathBuf {
    publication_directory_with_editions(library, track, layout, playlist, None)
}

pub fn publication_directory_with_editions(
    library: &Path,
    track: &Track,
    layout: DownloadLayout,
    playlist: Option<&DownloadPlaylistContext>,
    planned_editions: Option<&mut std::collections::HashMap<PathBuf, String>>,
) -> PathBuf {
    let artist_directory = || {
        library
            .join(safe_component(
                track
                    .album_artist
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&track.artist),
            ))
            .join(safe_component(
                track
                    .album
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("Singles"),
            ))
    };
    match layout {
        DownloadLayout::Flat => library.to_path_buf(),
        DownloadLayout::LidarrJellyfin => {
            let artist_dir = library.join(safe_component(album_publication_artist(track)));
            let folder = resolve_release_folder(&artist_dir, track, planned_editions);
            artist_dir.join(folder)
        }
        DownloadLayout::ArtistAlbum => artist_directory(),
        DownloadLayout::Playlist => match playlist.filter(|p| {
            !p.id.trim().is_empty()
                && !p.name.trim().is_empty()
                && p.id.len() <= 300
                && p.name.chars().count() <= 160
                && !p.id.chars().any(char::is_control)
                && !p.name.chars().any(char::is_control)
        }) {
            Some(playlist) => library
                .join("Playlists")
                .join(safe_component(&playlist.name)),
            None => artist_directory(),
        },
    }
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadMovePreview {
    pub asset_id: String,
    pub source_path: String,
    pub destination_path: Option<String>,
    pub status: DownloadMoveStatus,
}

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DownloadMoveStatus {
    Ready,
    AlreadyOrganized,
    MissingOrUnsafeSource,
    MissingSource,
    Playing,
    FileSizeChanged,
    UnsupportedAudio,
    UnsafeDestination,
    DestinationOccupied,
    DestinationRegistered,
    DownloadActive,
}

/// Plan moves only for Burrata publications registered in the configured music
/// root. The layout is inferred from saved track metadata; no filesystem
/// operation is performed and occupied targets are surfaced for review.
pub fn preview_download_moves(
    settings: &Settings,
    assets: &[LocalAsset],
) -> Result<Vec<DownloadMovePreview>, String> {
    preview_download_moves_for_layout(
        settings,
        assets,
        DownloadLayout::LidarrJellyfin,
        &HashMap::new(),
        false,
    )
}

pub fn preview_download_moves_for_layout(
    settings: &Settings,
    assets: &[LocalAsset],
    layout: DownloadLayout,
    playlists: &HashMap<String, DownloadPlaylistContext>,
    root_only: bool,
) -> Result<Vec<DownloadMovePreview>, String> {
    if settings.music_directory.trim().is_empty() {
        return Err("Choose a music directory before organizing downloads".into());
    }
    let root = fs::canonicalize(&settings.music_directory).map_err(|e| e.to_string())?;
    if !root.is_dir() {
        return Err("The configured music directory is not a directory".into());
    }
    let mut previews = Vec::new();
    let mut destinations = std::collections::HashMap::<PathBuf, Vec<usize>>::new();
    let mut planned_editions = std::collections::HashMap::<PathBuf, String>::new();
    let mut registered_paths = std::collections::HashMap::<&Path, Vec<&str>>::new();
    for asset in assets {
        registered_paths
            .entry(Path::new(&asset.path))
            .or_default()
            .push(&asset.id);
    }
    for asset in assets {
        if asset.track.provenance["publicationJobId"]
            .as_str()
            .is_none()
        {
            continue;
        }
        let path = Path::new(&asset.path);
        if root_only
            && (!path.starts_with(&root) || path.starts_with(root.join(".burrata-staging")))
        {
            continue;
        }
        let metadata = fs::symlink_metadata(path);
        let missing = root_only
            && metadata
                .as_ref()
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
        let source = metadata.ok().filter(|metadata| {
            path.starts_with(&root)
                && metadata.is_file()
                && fs::canonicalize(path).is_ok_and(|canonical| canonical == path)
        });
        let mut preview = DownloadMovePreview {
            asset_id: asset.id.clone(),
            source_path: asset.path.clone(),
            destination_path: None,
            status: if missing {
                DownloadMoveStatus::MissingSource
            } else {
                DownloadMoveStatus::MissingOrUnsafeSource
            },
        };
        if let Some(source) = source {
            if asset.size_bytes.is_some_and(|size| source.len() != size) {
                preview.status = DownloadMoveStatus::FileSizeChanged;
                previews.push(preview);
                continue;
            }
            match published_audio_extension(&asset.final_codec, path) {
                Ok(extension)
                    if path
                        .extension()
                        .and_then(|value| value.to_str())
                        .is_some_and(|current| current.eq_ignore_ascii_case(extension)) =>
                {
                    let directory = publication_directory_with_editions(
                        &root,
                        &asset.track,
                        layout,
                        asset.track.provenance["publicationJobId"]
                            .as_str()
                            .and_then(|id| playlists.get(id)),
                        Some(&mut planned_editions),
                    );
                    let stem = if layout == DownloadLayout::LidarrJellyfin {
                        numbered_publication_stem(&asset.track)
                    } else {
                        safe_component(&format!("{} - {}", asset.track.artist, asset.track.title))
                    };
                    let target = directory.join(format!("{stem}.{extension}"));
                    preview.destination_path = Some(target.to_string_lossy().into_owned());
                    preview.status = if target == path {
                        DownloadMoveStatus::AlreadyOrganized
                    } else if registered_paths
                        .get(target.as_path())
                        .is_some_and(|ids| ids.iter().any(|id| *id != asset.id.as_str()))
                    {
                        DownloadMoveStatus::DestinationRegistered
                    } else if !download_move_parent_is_safe(&root, &directory) {
                        DownloadMoveStatus::UnsafeDestination
                    } else {
                        match fs::symlink_metadata(&target) {
                            Ok(_) => DownloadMoveStatus::DestinationOccupied,
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                                destinations.entry(target).or_default().push(previews.len());
                                DownloadMoveStatus::Ready
                            }
                            Err(_) => DownloadMoveStatus::UnsafeDestination,
                        }
                    };
                }
                _ => preview.status = DownloadMoveStatus::UnsupportedAudio,
            }
        }
        previews.push(preview);
    }
    // A dry run cannot arbitrarily pick a winner between two moves with the
    // same final path. Report the collision on every affected row.
    for rows in destinations.values().filter(|rows| rows.len() > 1) {
        for &index in rows {
            previews[index].status = DownloadMoveStatus::DestinationOccupied;
        }
    }
    Ok(previews)
}

pub fn preview_registered_download_moves(
    store: &crate::Store,
    settings: &Settings,
) -> Result<Vec<DownloadMovePreview>, String> {
    let assets = store.list_assets()?;
    let active = store
        .list_jobs()?
        .into_iter()
        .filter(|job| crate::storage::download_move_job_is_active(&job.state))
        .map(|job| job.id)
        .collect::<std::collections::HashSet<_>>();
    let blocked = assets
        .iter()
        .filter_map(|asset| {
            let job_id = asset.track.provenance["publicationJobId"].as_str()?;
            active.contains(job_id).then_some(asset.id.as_str())
        })
        .collect::<std::collections::HashSet<_>>();
    let mut previews = preview_download_moves(settings, &assets)?;
    for row in &mut previews {
        if row.status == DownloadMoveStatus::Ready && blocked.contains(row.asset_id.as_str()) {
            row.status = DownloadMoveStatus::DownloadActive;
        }
    }
    Ok(previews)
}

pub fn download_move_parent_is_safe(root: &Path, directory: &Path) -> bool {
    let Ok(relative) = directory.strip_prefix(root) else {
        return false;
    };
    let mut current = root.to_path_buf();
    for component in relative.components() {
        let std::path::Component::Normal(name) = component else {
            return false;
        };
        current.push(name);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.is_dir() => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return false,
        }
    }
    true
}

pub use burrata_core::download_organize::DownloadMoveRequest;

#[derive(serde::Deserialize, serde::Serialize)]
pub struct DownloadMoveJournal {
    pub request: DownloadMoveRequest,
    pub hash: String,
}

pub static DOWNLOAD_MOVE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn move_journal_root(root: &Path) -> PathBuf {
    root.join(".burrata-staging").join("download-moves")
}

pub fn regular_confined_file(root: &Path, path: &Path) -> bool {
    path.starts_with(root)
        && fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file())
        && fs::canonicalize(path).is_ok_and(|canonical| canonical == path)
}

pub fn sync_move_directory(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(|e| e.to_string())?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

pub fn sync_move_ancestors(path: &Path, root: &Path) -> Result<(), String> {
    for parent in path.ancestors().take_while(|path| path.starts_with(root)) {
        sync_move_directory(parent)?;
    }
    Ok(())
}

fn write_download_move_journal(path: &Path, journal: &DownloadMoveJournal) -> Result<(), String> {
    let bytes = serde_json::to_vec(journal).map_err(|e| e.to_string())?;
    let mut temp = tempfile::NamedTempFile::new_in(path).map_err(|e| e.to_string())?;
    temp.write_all(&bytes)
        .and_then(|_| temp.as_file().sync_all())
        .map_err(|e| e.to_string())?;
    temp.persist_noclobber(path.join("move.json"))
        .map_err(|e| e.to_string())?;
    sync_move_directory(path)
}

pub fn verify_download_move_paths(
    root: &Path,
    journal: &DownloadMoveJournal,
) -> Result<(PathBuf, PathBuf), String> {
    let source = PathBuf::from(&journal.request.source_path);
    let target = PathBuf::from(&journal.request.destination_path);
    let stage = root.join(".burrata-staging");
    if source == target
        || ![&source, &target].iter().all(|path| {
            path.starts_with(root)
                && !path.starts_with(&stage)
                && path
                    .parent()
                    .is_some_and(|parent| download_move_parent_is_safe(root, parent))
                && path.strip_prefix(root).is_ok_and(|relative| {
                    relative
                        .components()
                        .all(|component| matches!(component, std::path::Component::Normal(_)))
                })
        })
    {
        return Err("Download move paths are outside the configured music layout".into());
    }
    if journal.hash.len() != 64 || !journal.hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("Invalid download move file fingerprint".into());
    }
    Ok((source, target))
}

/// Finish only a fully linked move. The staged hard link provides proof that a
/// destination present during recovery belongs to this operation.
fn finish_download_move(
    store: &crate::Store,
    root: &Path,
    stage: &Path,
    journal: &DownloadMoveJournal,
) -> Result<(), String> {
    let (source, target) = verify_download_move_paths(root, journal)?;
    let owned = stage.join("audio");
    if !regular_confined_file(root, &target) || hash_file(&target)? != journal.hash {
        return Err("The download destination no longer matches this move".into());
    }
    let request = &journal.request;
    if !regular_confined_file(root, &owned) {
        // Interruption after the move committed and removed the staged link.
        // There is no original left to remove in this recovery branch.
        let complete = store
            .get_asset_by_id(&request.asset_id)?
            .is_some_and(|asset| {
                asset.path == request.destination_path && asset.hash == journal.hash
            })
            && fs::symlink_metadata(&source)
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
        return if complete {
            remove_download_move_journal(stage)
        } else {
            Err("The download move is missing its staged file".into())
        };
    }
    if !same_file::is_same_file(&owned, &target).map_err(|e| e.to_string())? {
        return Err("The download destination is owned by another file".into());
    }
    sync_move_ancestors(target.parent().unwrap(), root)?;
    match store.commit_download_move(
        &request.asset_id,
        &journal.hash,
        &request.source_path,
        &request.destination_path,
    ) {
        Ok(()) => {}
        Err(crate::storage::DownloadMoveCommitError::Uncertain(error)) => {
            return Err(format!("Download move needs recovery: {error}"));
        }
        Err(crate::storage::DownloadMoveCommitError::Rejected(error)) => {
            if let Err(rollback) =
                rollback_download_move(store, root, stage, journal, &source, &target)
            {
                return Err(format!("{error}; download move needs recovery: {rollback}"));
            }
            return Err(error);
        }
    }
    match fs::symlink_metadata(&source) {
        Ok(metadata) if metadata.is_file() && regular_confined_file(root, &source)
            && same_file::is_same_file(&owned, &source).unwrap_or(false) =>
        {
            fs::remove_file(&source).map_err(|e| format!("New path saved, but the old link could not be removed: {e}"))?;
            sync_move_directory(source.parent().unwrap())?;
        }
        Ok(_) => return Err("New path saved. The original path now contains a different file and was left in place.".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.to_string()),
    }
    remove_download_move_journal(stage)
}

fn rollback_download_move(
    store: &crate::Store,
    root: &Path,
    stage: &Path,
    journal: &DownloadMoveJournal,
    source: &Path,
    target: &Path,
) -> Result<(), String> {
    let request = &journal.request;
    let owned = stage.join("audio");
    if !regular_confined_file(root, source)
        || !regular_confined_file(root, target)
        || !regular_confined_file(root, &owned)
        || !same_file::is_same_file(&owned, source).map_err(|e| e.to_string())?
        || !same_file::is_same_file(&owned, target).map_err(|e| e.to_string())?
        || hash_file(source)? != journal.hash
    {
        return Err("Source or destination changed during the move".into());
    }
    if store
        .get_asset_by_id(&request.asset_id)?
        .is_some_and(|asset| asset.path == request.destination_path)
    {
        return Err("The library already references the destination".into());
    }
    fs::remove_file(target).map_err(|e| e.to_string())?;
    sync_move_directory(target.parent().unwrap())?;
    remove_download_move_journal(stage)
}

fn remove_download_move_journal(stage: &Path) -> Result<(), String> {
    match fs::remove_file(stage.join("audio")) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.to_string()),
    }
    sync_move_directory(stage)?;
    fs::remove_file(stage.join("move.json")).map_err(|e| e.to_string())?;
    fs::remove_dir(stage).map_err(|e| e.to_string())?;
    sync_move_directory(stage.parent().unwrap())
}

pub fn apply_download_move(
    store: &crate::Store,
    settings: &Settings,
    request: DownloadMoveRequest,
) -> Result<(), String> {
    let _guard = DOWNLOAD_MOVE_LOCK.lock().map_err(|e| e.to_string())?;
    let _permit = store.try_library_write()?;
    let asset = store
        .get_asset_by_id(&request.asset_id)?
        .ok_or("Download is no longer registered")?;
    let preview = preview_registered_download_moves(store, settings)?;
    if !preview
        .iter()
        .find(|row| row.asset_id == request.asset_id)
        .is_some_and(|row| {
            row.status == DownloadMoveStatus::Ready
                && row.source_path == request.source_path
                && row.destination_path.as_deref() == Some(request.destination_path.as_str())
        })
    {
        return Err("This download or destination changed. Refresh the preview.".into());
    }
    let journal = DownloadMoveJournal {
        request,
        hash: asset.hash,
    };
    let request = &journal.request;
    store.preflight_download_move(
        &request.asset_id,
        &journal.hash,
        &request.source_path,
        &request.destination_path,
    )?;
    let root = fs::canonicalize(&settings.music_directory).map_err(|e| e.to_string())?;
    let (source, target) = verify_download_move_paths(&root, &journal)?;
    if !regular_confined_file(&root, &source) || hash_file(&source)? != journal.hash {
        return Err("The download file changed after registration. Review or re-register it before moving it.".into());
    }
    let directory = create_confined_directory(&root, target.parent().unwrap())?;
    let staging = move_journal_root(&root).join(uuid::Uuid::new_v4().to_string());
    let staging = create_confined_directory(&root, &staging)?;
    write_download_move_journal(&staging, &journal)?;
    sync_move_ancestors(staging.parent().unwrap(), &root)?;
    let owned = staging.join("audio");
    if let Err(error) = fs::hard_link(&source, &owned).and_then(|_| fs::hard_link(&owned, &target))
    {
        remove_download_move_journal(&staging)?;
        return Err(format!(
            "Cannot link the download into its new folder: {error}"
        ));
    }
    sync_move_directory(&staging)?;
    sync_move_ancestors(&directory, &root)?;
    finish_download_move(store, &root, &staging, &journal)
}

pub fn recover_download_moves(
    store: &crate::Store,
    settings: &Settings,
) -> Result<Vec<String>, String> {
    if settings.music_directory.trim().is_empty() {
        return Ok(Vec::new());
    }
    let root = match fs::canonicalize(&settings.music_directory) {
        Ok(path) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.to_string()),
    };
    let stages = move_journal_root(&root);
    if !download_move_parent_is_safe(&root, &stages) {
        return Err("Download move journal directory is unsafe".into());
    }
    let entries = match fs::read_dir(&stages) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.to_string()),
    };
    let mut errors = Vec::new();
    for entry in entries {
        let result = (|| -> Result<(), String> {
            let entry = entry.map_err(|e| e.to_string())?;
            let stage = entry.path();
            if !entry.file_type().map_err(|e| e.to_string())?.is_dir()
                || uuid::Uuid::parse_str(&entry.file_name().to_string_lossy()).is_err()
            {
                return Ok(());
            }
            let path = stage.join("move.json");
            let metadata = match fs::symlink_metadata(&path) {
                Ok(value) => value,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(error.to_string()),
            };
            if !metadata.is_file() || metadata.len() > 16 * 1024 {
                return Err("Invalid download move journal".into());
            }
            let raw = fs::read(&path).map_err(|e| e.to_string())?;
            let journal: DownloadMoveJournal =
                serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
            let (source, target) = verify_download_move_paths(&root, &journal)?;
            match fs::symlink_metadata(&target) {
                Err(error)
                    if error.kind() == std::io::ErrorKind::NotFound
                        && regular_confined_file(&root, &source)
                        && store
                            .get_asset_by_id(&journal.request.asset_id)?
                            .is_some_and(|asset| {
                                asset.path == journal.request.source_path
                                    && asset.hash == journal.hash
                            }) =>
                {
                    remove_download_move_journal(&stage)
                }
                _ => finish_download_move(store, &root, &stage, &journal),
            }
        })();
        if let Err(error) = result {
            errors.push(error);
        }
    }
    Ok(errors)
}

pub fn create_confined_directory(library: &Path, directory: &Path) -> Result<PathBuf, String> {
    let relative = directory
        .strip_prefix(library)
        .map_err(|_| "Download folder resolves outside the configured music directory")?;
    let mut current = library.to_path_buf();
    for component in relative.components() {
        let std::path::Component::Normal(name) = component else {
            return Err("Download folder contains an unsafe path component".into());
        };
        current.push(name);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
                return Err("Download folder contains a symlink or non-directory component".into());
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                match fs::create_dir(&current) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(error) => return Err(format!("Cannot create library folder: {error}")),
                }
                let metadata = fs::symlink_metadata(&current).map_err(|e| e.to_string())?;
                if metadata.file_type().is_symlink() || !metadata.is_dir() {
                    return Err(
                        "Download folder contains a symlink or non-directory component".into(),
                    );
                }
            }
            Err(error) => return Err(format!("Cannot inspect library folder: {error}")),
        }
        let canonical = fs::canonicalize(&current).map_err(|e| e.to_string())?;
        if canonical != current || !canonical.starts_with(library) {
            return Err("Download folder resolves outside the configured music directory".into());
        }
    }
    Ok(current)
}
fn staging(settings: &Settings, id: &str) -> Result<PathBuf, String> {
    if settings.music_directory.trim().is_empty() {
        return Err("Choose a music directory in Settings first".into());
    }
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err("Invalid staging job identifier".into());
    }
    let directory = Path::new(&settings.music_directory)
        .join(".burrata-staging")
        .join(id);
    burrata_core::safe_copy::directory(&directory, true)?;
    Ok(directory)
}
fn public_address(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => {
            let octets = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_multicast()
                || ip.is_broadcast()
                || ip.is_unspecified()
                || octets[0] == 0
                || octets[0] >= 240
                || (octets[0] == 100 && (64..=127).contains(&octets[1]))
                || (octets[0] == 198 && matches!(octets[1], 18 | 19))
                || (octets[0] == 192 && octets[1] == 0 && octets[2] == 0)
                || ip.is_documentation())
        }
        IpAddr::V6(ip) => {
            if let Some(mapped) = ip.to_ipv4_mapped() {
                return public_address(IpAddr::V4(mapped));
            }
            let segments = ip.segments();
            !(ip.is_loopback()
                || (segments[0] & 0xe000) != 0x2000
                || ip.is_unspecified()
                || ip.is_multicast()
                || (segments[0] & 0xfe00) == 0xfc00
                || (segments[0] & 0xffc0) == 0xfe80
                || (segments[0] == 0x2001 && segments[1] == 0xdb8))
        }
    }
}
pub async fn artwork(track: &Track) -> Result<Option<Vec<u8>>, String> {
    let Some(url) = track.artwork_url.as_deref() else {
        return Ok(None);
    };
    let mut parsed = url::Url::parse(url).map_err(|_| "Invalid artwork URL")?;
    let mut response = None;
    for _ in 0..=5 {
        if !matches!(parsed.scheme(), "http" | "https")
            || !parsed.username().is_empty()
            || parsed.password().is_some()
        {
            return Err("Artwork must use public HTTP or HTTPS without credentials".into());
        }
        let host = parsed
            .host_str()
            .ok_or("Artwork URL has no host")?
            .to_owned();
        let port = parsed
            .port_or_known_default()
            .ok_or("Artwork URL has no port")?;
        // Pin vetted DNS results per request, including redirected URLs. This
        // prevents artwork metadata from reaching local network services.
        let addresses: Vec<SocketAddr> = tokio::time::timeout(
            Duration::from_secs(5),
            tokio::net::lookup_host((host.as_str(), port)),
        )
        .await
        .map_err(|_| "Artwork DNS lookup timed out")?
        .map_err(|e| format!("Artwork DNS lookup failed: {e}"))?
        .collect();
        if addresses.is_empty()
            || addresses
                .iter()
                .any(|address| !public_address(address.ip()))
        {
            return Err("Artwork host must resolve exclusively to public network addresses".into());
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .resolve_to_addrs(&host, &addresses)
            .build()
            .map_err(|e| e.to_string())?;
        let fetched = client
            .get(parsed.clone())
            .send()
            .await
            .map_err(|e| format!("Artwork download failed: {e}"))?;
        if fetched.status().is_redirection() {
            let location = fetched
                .headers()
                .get(reqwest::header::LOCATION)
                .ok_or("Artwork redirect has no location")?
                .to_str()
                .map_err(|_| "Invalid artwork redirect")?;
            parsed = parsed
                .join(location)
                .map_err(|_| "Invalid artwork redirect URL")?;
            continue;
        }
        response = Some(fetched.error_for_status().map_err(|e| e.to_string())?);
        break;
    }
    let mut response = response.ok_or("Artwork exceeded redirect limit")?;
    const MAX: usize = 8 * 1024 * 1024;
    if response.content_length().is_some_and(|n| n > MAX as u64) {
        return Err("Artwork exceeds 8 MB".into());
    }
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        if data.len() + chunk.len() > MAX {
            return Err("Artwork exceeds 8 MB".into());
        }
        data.extend_from_slice(&chunk);
    }
    artwork_extension(&data)?;
    Ok(Some(data))
}

/// Artwork enriches a download but must not block publishing its audio or
/// selected text tags. Keep a valid cover already embedded in the staged
/// source when the optional remote lookup is absent or fails.
fn optional_artwork_or_embedded(
    fetched: Result<Option<Vec<u8>>, String>,
    staged_audio: &Path,
) -> Option<Vec<u8>> {
    optional_artwork_or_embedded_with_source(fetched, staged_audio, None)
}

fn optional_artwork_or_embedded_with_source(
    fetched: Result<Option<Vec<u8>>, String>,
    staged_audio: &Path,
    source_audio: Option<&Path>,
) -> Option<Vec<u8>> {
    fn valid(bytes: Vec<u8>) -> Option<Vec<u8>> {
        const MAX_EMBEDDED_ARTWORK: usize = 8 * 1024 * 1024;
        (bytes.len() <= MAX_EMBEDDED_ARTWORK && artwork_extension(&bytes).is_ok()).then_some(bytes)
    }
    fetched
        .ok()
        .flatten()
        .and_then(valid)
        .or_else(|| embedded_artwork(staged_audio).and_then(valid))
        .or_else(|| {
            source_audio
                .filter(|source| *source != staged_audio)
                .and_then(embedded_artwork)
                .and_then(valid)
        })
}

pub fn artwork_extension(data: &[u8]) -> Result<&'static str, String> {
    if data.starts_with(&[0xff, 0xd8, 0xff]) {
        Ok("jpg")
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Ok("png")
    } else if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        Ok("webp")
    } else {
        Err("Artwork is not a supported JPEG, PNG or WebP image".into())
    }
}
/// Peer-file tags describe the explicitly selected file; they are not proof of
/// catalog identity. Never use them to overwrite catalog tracks or manual edits.
fn merge_soulseek_file_tags(track: &Track, tag: &Tag) -> Track {
    if track.provider != "slskd" || track.provenance["sourceKind"] != "soulseekFolder" {
        return track.clone();
    }
    merge_embedded_tags_missing_only(track, tag, None)
}

fn is_manual_or_override(
    track: &Track,
    manual_overrides: Option<&serde_json::Map<String, serde_json::Value>>,
    field: &str,
) -> bool {
    is_manual_field(track, field) || manual_overrides.is_some_and(|map| map.contains_key(field))
}

/// Fill only missing fields on `target` from `source`, respecting `manualFields`
/// and `manual_overrides` while preserving `target`'s source identity (`id`, `provider`, `provider_id`, `source_url`, `catalogProvider`).
pub fn merge_missing_track_fields_with_overrides(
    target: &mut Track,
    source: &Track,
    manual_overrides: Option<&serde_json::Map<String, serde_json::Value>>,
) -> bool {
    let mut changed = false;
    if !is_manual_or_override(target, manual_overrides, "artist")
        && target.artist.trim().is_empty()
        && !source.artist.trim().is_empty()
    {
        target.artist = source.artist.trim().to_owned();
        changed = true;
    }
    macro_rules! fill_opt_text {
        ($field:ident, $name:literal) => {
            if !is_manual_or_override(target, manual_overrides, $name)
                && target
                    .$field
                    .as_deref()
                    .is_none_or(|value| value.trim().is_empty())
            {
                if let Some(value) = source
                    .$field
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                {
                    target.$field = Some(value.to_owned());
                    changed = true;
                }
            }
        };
    }
    fill_opt_text!(album, "album");
    fill_opt_text!(album_artist, "albumArtist");
    fill_opt_text!(release_date, "releaseDate");
    fill_opt_text!(genre, "genre");
    fill_opt_text!(label, "label");
    fill_opt_text!(catalog_number, "catalogNumber");
    fill_opt_text!(key, "key");
    fill_opt_text!(isrc, "isrc");
    macro_rules! fill_opt_num {
        ($field:ident, $name:literal) => {
            if !is_manual_or_override(target, manual_overrides, $name) && target.$field.is_none() {
                if let Some(value) = source.$field.filter(|v| *v > 0 && *v <= 10_000) {
                    target.$field = Some(value);
                    changed = true;
                }
            }
        };
    }
    fill_opt_num!(track_number, "trackNumber");
    fill_opt_num!(track_total, "trackTotal");
    fill_opt_num!(disc_number, "discNumber");
    fill_opt_num!(disc_total, "discTotal");
    if !is_manual_or_override(target, manual_overrides, "durationSeconds")
        && target
            .duration_seconds
            .is_none_or(|d| !d.is_finite() || d <= 0.0)
    {
        if let Some(duration) = source
            .duration_seconds
            .filter(|d| d.is_finite() && *d > 0.0)
        {
            target.duration_seconds = Some(duration);
            changed = true;
        }
    }
    for key in [
        "releaseId",
        "releaseGroupId",
        "recordingId",
        "trackGuid",
        "musicbrainzReleaseId",
        "musicbrainzReleaseGroupId",
        "musicbrainzRecordingId",
        "musicbrainzReleaseArtistId",
        "musicbrainzArtistId",
    ] {
        if is_manual_or_override(target, manual_overrides, key) {
            continue;
        }
        let target_missing = target.provenance[key]
            .as_str()
            .is_none_or(|v| !crate::spotify_mb_crosswalk::valid_mbid(v));
        if target_missing {
            if let Some(id) = source.provenance[key]
                .as_str()
                .filter(|v| crate::spotify_mb_crosswalk::valid_mbid(v))
            {
                if !target.provenance.is_object() {
                    target.provenance = serde_json::json!({});
                }
                target.provenance[key] = serde_json::Value::String(id.to_ascii_lowercase());
                changed = true;
            }
        }
    }
    if let Some(source_ids) = source.provenance["embeddedIdentifiers"].as_object() {
        if !target.provenance.is_object() {
            target.provenance = serde_json::json!({});
        }
        let mut target_ids = target.provenance["embeddedIdentifiers"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        let mut inserted = false;
        for (key, value) in source_ids {
            let missing = target_ids
                .get(key)
                .and_then(|v| v.as_str())
                .is_none_or(|v| !crate::spotify_mb_crosswalk::valid_mbid(v));
            if missing {
                if let Some(id) = value
                    .as_str()
                    .filter(|v| crate::spotify_mb_crosswalk::valid_mbid(v))
                {
                    target_ids.insert(
                        key.clone(),
                        serde_json::Value::String(id.to_ascii_lowercase()),
                    );
                    inserted = true;
                }
            }
        }
        if inserted {
            target.provenance["embeddedIdentifiers"] = serde_json::Value::Object(target_ids);
            changed = true;
        }
    }
    changed
}

pub fn merge_embedded_tags_missing_only(
    track: &Track,
    tag: &Tag,
    probed_duration: Option<f64>,
) -> Track {
    let mut merged = track.clone();
    let text = |key| {
        tag.get_string(&key)
            .map(str::trim)
            .filter(|value| {
                !value.is_empty() && value.len() <= 1024 && !value.chars().any(char::is_control)
            })
            .map(str::to_owned)
    };
    let manual = |field: &str| is_manual_field(track, field);
    let mut fields = Vec::new();
    if !manual("title")
        && track.provenance["sourceKind"] == "soulseekFolder"
        && track.provenance["identity"] == "unverified peer filename"
    {
        if let Some(title) = text(ItemKey::TrackTitle) {
            merged.title = title;
            // The embedded title includes its own version text. Do not append
            // a second filename-derived version to it during tagging.
            if !manual("version") {
                merged.version = None;
            }
            fields.push("title");
        }
    }
    if !manual("artist") && merged.artist.trim().is_empty() {
        if let Some(artist) = text(ItemKey::TrackArtist) {
            merged.artist = artist;
            fields.push("artist");
        }
    }
    macro_rules! fill_text {
        ($field:ident, $name:literal, $key:expr) => {
            if !manual($name)
                && merged
                    .$field
                    .as_deref()
                    .is_none_or(|value| value.trim().is_empty())
            {
                if let Some(value) = text($key) {
                    merged.$field = Some(value);
                    fields.push($name);
                }
            }
        };
    }
    fill_text!(album, "album", ItemKey::AlbumTitle);
    fill_text!(album_artist, "albumArtist", ItemKey::AlbumArtist);
    fill_text!(genre, "genre", ItemKey::Genre);
    fill_text!(label, "label", ItemKey::Label);
    fill_text!(catalog_number, "catalogNumber", ItemKey::CatalogNumber);
    fill_text!(key, "key", ItemKey::InitialKey);
    if !manual("isrc") && merged.isrc.is_none() {
        if let Some(value) =
            text(ItemKey::Isrc).and_then(|value| crate::recording_identity::normalize_isrc(&value))
        {
            merged.isrc = Some(value);
            fields.push("isrc");
        }
    }
    if !manual("releaseDate") && merged.release_date.is_none() {
        let (release, _) = local_date_fields(
            text(ItemKey::ReleaseDate),
            text(ItemKey::RecordingDate).or_else(|| text(ItemKey::OriginalReleaseDate)),
            None,
        );
        if release.is_some() {
            merged.release_date = release;
            fields.push("releaseDate");
        }
    }
    let fill_u32 = |field: &mut Option<u32>,
                    name: &'static str,
                    tag_value: Option<u32>,
                    key: ItemKey,
                    fields: &mut Vec<&'static str>| {
        if !manual(name) && field.is_none() {
            if let Some(value) = tag_value
                .or_else(|| text(key).and_then(|value| value.parse::<u32>().ok()))
                .filter(|value| *value > 0 && *value <= 10_000)
            {
                *field = Some(value);
                fields.push(name);
            }
        }
    };
    fill_u32(
        &mut merged.track_number,
        "trackNumber",
        tag.track(),
        ItemKey::TrackNumber,
        &mut fields,
    );
    fill_u32(
        &mut merged.track_total,
        "trackTotal",
        tag.track_total(),
        ItemKey::TrackTotal,
        &mut fields,
    );
    fill_u32(
        &mut merged.disc_number,
        "discNumber",
        tag.disk(),
        ItemKey::DiscNumber,
        &mut fields,
    );
    fill_u32(
        &mut merged.disc_total,
        "discTotal",
        tag.disk_total(),
        ItemKey::DiscTotal,
        &mut fields,
    );
    if !manual("durationSeconds")
        && merged
            .duration_seconds
            .is_none_or(|duration| !duration.is_finite() || duration <= 0.0)
    {
        if let Some(duration) = probed_duration.filter(|d| d.is_finite() && *d > 0.0) {
            merged.duration_seconds = Some(duration);
            fields.push("durationSeconds");
        }
    }
    let mut embedded_ids = merged.provenance["embeddedIdentifiers"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    let mut mbids_added = false;
    for (embed_key, direct_key, item_key, field_label) in [
        (
            "musicbrainzReleaseId",
            "releaseId",
            ItemKey::MusicBrainzReleaseId,
            "releaseId",
        ),
        (
            "musicbrainzReleaseGroupId",
            "releaseGroupId",
            ItemKey::MusicBrainzReleaseGroupId,
            "releaseGroupId",
        ),
        (
            "musicbrainzRecordingId",
            "recordingId",
            ItemKey::MusicBrainzRecordingId,
            "recordingId",
        ),
        (
            "musicbrainzTrackId",
            "trackGuid",
            ItemKey::MusicBrainzTrackId,
            "trackGuid",
        ),
        (
            "musicbrainzReleaseArtistId",
            "musicbrainzReleaseArtistId",
            ItemKey::MusicBrainzReleaseArtistId,
            "musicbrainzReleaseArtistId",
        ),
        (
            "musicbrainzArtistId",
            "musicbrainzArtistId",
            ItemKey::MusicBrainzArtistId,
            "musicbrainzArtistId",
        ),
    ] {
        let values: Vec<String> = tag
            .get_strings(&item_key)
            .map(str::trim)
            .filter(|v| crate::spotify_mb_crosswalk::valid_mbid(v))
            .map(str::to_ascii_lowercase)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        if values.len() != 1 {
            continue;
        }
        let mbid = values.into_iter().next().unwrap();
        if !merged.provenance.is_object() {
            merged.provenance = serde_json::json!({});
        }
        if embedded_ids
            .get(embed_key)
            .and_then(|v| v.as_str())
            .is_none_or(|v| !crate::spotify_mb_crosswalk::valid_mbid(v))
        {
            embedded_ids.insert(embed_key.into(), serde_json::Value::String(mbid.clone()));
            mbids_added = true;
        }
        if !manual(direct_key)
            && merged.provenance[direct_key]
                .as_str()
                .is_none_or(|v| !crate::spotify_mb_crosswalk::valid_mbid(v))
        {
            merged.provenance[direct_key] = serde_json::Value::String(mbid);
            fields.push(field_label);
        }
    }
    if mbids_added {
        if !merged.provenance.is_object() {
            merged.provenance = serde_json::json!({});
        }
        merged.provenance["embeddedIdentifiers"] = serde_json::Value::Object(embedded_ids);
    }
    if !fields.is_empty() {
        if !merged.provenance.is_object() {
            merged.provenance = serde_json::json!({});
        }
        merged.provenance["embeddedSourceTags"] = serde_json::json!({
            "fields":fields, "identity":"unverified source file tags"
        });
    }
    merged
}

pub fn merge_embedded_tags_from_path(
    track: &Track,
    path: &Path,
    probed_duration: Option<f64>,
) -> Track {
    let Ok(file) = Probe::open(path)
        .map_err(|error| error.to_string())
        .and_then(|probe| probe.guess_file_type().map_err(|error| error.to_string()))
        .and_then(|probe| probe.read().map_err(|error| error.to_string()))
    else {
        return match probed_duration.filter(|d| d.is_finite() && *d > 0.0) {
            Some(duration)
                if !is_manual_field(track, "durationSeconds")
                    && track
                        .duration_seconds
                        .is_none_or(|d| !d.is_finite() || d <= 0.0) =>
            {
                let mut merged = track.clone();
                merged.duration_seconds = Some(duration);
                merged
            }
            _ => track.clone(),
        };
    };
    let duration = probed_duration.or_else(|| {
        let secs = file.properties().duration().as_secs_f64();
        (secs.is_finite() && secs > 0.0).then_some(secs)
    });
    if let Some(tag) = file.primary_tag().or_else(|| file.first_tag()) {
        merge_embedded_tags_missing_only(track, tag, duration)
    } else if let Some(d) = duration.filter(|d| *d > 0.0) {
        if !is_manual_field(track, "durationSeconds")
            && track
                .duration_seconds
                .is_none_or(|existing| !existing.is_finite() || existing <= 0.0)
        {
            let mut merged = track.clone();
            merged.duration_seconds = Some(d);
            merged
        } else {
            track.clone()
        }
    } else {
        track.clone()
    }
}

fn tag_media(path: &Path, track: &Track, cover: Option<Vec<u8>>) -> Result<(), String> {
    if track
        .bpm
        .is_some_and(|bpm| !bpm.is_finite() || bpm <= 0.0 || bpm > 1000.0)
    {
        return Err("BPM must be a finite value between 0 and 1000".into());
    }
    let mut tagged = Probe::open(path)
        .map_err(|e| e.to_string())?
        .guess_file_type()
        .map_err(|e| e.to_string())?
        .read()
        .map_err(|e| format!("Cannot read audio tags: {e}"))?;
    let tag_type = match tagged.file_type() {
        // RIFF INFO and AIFF text chunks cannot carry the full DJ metadata and
        // artwork; these containers support embedded ID3v2 instead.
        FileType::Wav | FileType::Aiff => TagType::Id3v2,
        _ => tagged.primary_tag_type(),
    };
    // A directly selected peer file keeps custom tags (including peer-reported
    // catalog IDs) as file metadata only. Known fields are rebuilt below so
    // manual deletions and selected values remain authoritative.
    let source_tag = (track.provider == "slskd"
        && track.provenance["sourceKind"] == "soulseekFolder")
        .then(|| tagged.tag(tag_type).cloned())
        .flatten();
    let saved_original_date = tagged
        .tag(tag_type)
        .and_then(|tag| tag.get_string(&ItemKey::OriginalReleaseDate))
        .or_else(|| {
            tagged
                .tags()
                .iter()
                .find_map(|tag| tag.get_string(&ItemKey::OriginalReleaseDate))
        })
        .map(str::to_owned);
    // Remove stale upload metadata for other source kinds. Recording identity
    // and mix review belong to source selection, not this writer.
    let types: Vec<_> = tagged.tags().iter().map(|t| t.tag_type()).collect();
    for kind in types {
        if kind != tag_type {
            kind.remove_from_path(path)
                .map_err(|e| format!("Cannot remove stale secondary tags: {e}"))?;
        }
        tagged.remove(kind);
    }
    let had_cover = cover.is_some();
    let mut tag = source_tag.unwrap_or_else(|| Tag::new(tag_type));
    for key in [
        ItemKey::TrackArtist,
        ItemKey::TrackTitle,
        ItemKey::AlbumTitle,
        ItemKey::Genre,
        ItemKey::AlbumArtist,
        ItemKey::TrackNumber,
        ItemKey::TrackTotal,
        ItemKey::DiscNumber,
        ItemKey::DiscTotal,
        ItemKey::Label,
        ItemKey::Bpm,
        ItemKey::IntegerBpm,
        ItemKey::InitialKey,
        ItemKey::Isrc,
        ItemKey::CatalogNumber,
        ItemKey::ReleaseDate,
        ItemKey::RecordingDate,
    ] {
        tag.remove_key(&key);
    }
    if !track.artist.is_empty() {
        tag.set_artist(track.artist.clone());
    }
    let title = tag_title(track);
    if !title.is_empty() {
        tag.set_title(title.clone());
    }
    if let Some(album) = &track.album {
        tag.set_album(album.clone());
    }
    if let Some(genre) = &track.genre {
        tag.set_genre(genre.clone());
    }
    if let Some(value) = &track.album_artist {
        tag.insert_text(ItemKey::AlbumArtist, value.clone());
    }
    for (key, value) in [
        (ItemKey::TrackNumber, track.track_number),
        (ItemKey::TrackTotal, track.track_total),
        (ItemKey::DiscNumber, track.disc_number),
        (ItemKey::DiscTotal, track.disc_total),
    ] {
        if let Some(value) = value {
            tag.insert_text(key, value.to_string());
        }
    }
    for (key, field) in [
        (ItemKey::MusicBrainzReleaseId, "releaseId"),
        (ItemKey::MusicBrainzReleaseGroupId, "releaseGroupId"),
        (ItemKey::MusicBrainzRecordingId, "recordingId"),
        (ItemKey::MusicBrainzTrackId, "trackGuid"),
        (
            ItemKey::MusicBrainzReleaseArtistId,
            "musicbrainzReleaseArtistId",
        ),
    ] {
        if let Some(id) = musicbrainz_publication_id(track, field) {
            tag.insert_text(key, id.to_owned());
        }
    }
    // Keep live-source evidence in the exported file as well as Burrata's DB.
    // This is an inferred performance identity, not a verified catalog match.
    if track.provenance["titleInference"]["type"] == "livePerformance" {
        let mut details = vec![
            "Live performance; inferred from source title, catalog identity unverified.".to_owned(),
        ];
        if let Some(title) = track.provenance["sourceTitle"].as_str() {
            details.push(format!("Source title: {title}"));
        }
        if let Some(url) = track.provenance["sourceURL"].as_str() {
            details.push(format!("Source URL: {url}"));
        }
        tag.insert_text(ItemKey::Comment, details.join("\n"));
    }
    if track.provider == crate::relisten::PROVIDER {
        // Where the recording is from, and who taped it when the tape says.
        let tape = track.provenance["concert"]["tape"]
            .as_str()
            .unwrap_or_default();
        let comment = format!("{}\n{tape}", track.source_url);
        tag.insert_text(ItemKey::Comment, comment.trim().to_owned());
    }
    for (key, value) in [
        (ItemKey::Label, track.label.clone()),
        (ItemKey::Bpm, track.bpm.map(|n| n.to_string())),
        (
            ItemKey::IntegerBpm,
            track.bpm.map(|n| n.round().to_string()),
        ),
        (ItemKey::InitialKey, track.key.clone()),
        (ItemKey::Isrc, track.isrc.clone()),
        (ItemKey::CatalogNumber, track.catalog_number.clone()),
    ] {
        if let Some(value) = value.filter(|v| !v.trim().is_empty()) {
            tag.insert_text(key, value);
        }
    }
    if tag_type == TagType::Id3v2 {
        if let Some(bpm) = track.bpm {
            // ID3v2's standard TBPM frame only stores integers. Keep that
            // interoperable rounded value above and preserve the exact BPM in
            // a user-text TXXX:BPM frame for readers that support decimals.
            tag.push_unchecked(TagItem::new(
                ItemKey::Unknown("BPM".into()),
                ItemValue::Text(bpm.to_string()),
            ));
        }
    }
    if let Some(release_date) = track.release_date.as_deref() {
        if !release_date.trim().is_empty() {
            tag.insert_text(ItemKey::ReleaseDate, release_date.to_string());
        }
    }
    if let Some(recording_date) = track.recording_date.as_deref() {
        if !recording_date.trim().is_empty() {
            tag.insert_text(ItemKey::RecordingDate, recording_date.to_string());
            append_date_kind_marker(&mut tag, "recording");
        }
    }
    if let Some(original_date) = ["originalDate", "originalReleaseDate", "firstReleaseDate"]
        .iter()
        .filter_map(|key| track.provenance[*key].as_str())
        .map(str::trim)
        .find(|value| !value.is_empty())
        .or(saved_original_date.as_deref())
    {
        tag.insert_text(ItemKey::OriginalReleaseDate, original_date.to_string());
    }
    if let Some(bytes) = cover {
        let mut picture = if artwork_extension(&bytes)? == "webp" {
            Picture::new_unchecked(
                PictureType::CoverFront,
                Some(MimeType::Unknown("image/webp".into())),
                Some(String::new()),
                bytes,
            )
        } else {
            let mut reader = std::io::Cursor::new(bytes);
            Picture::from_reader(&mut reader).map_err(|e| format!("Invalid artwork: {e}"))?
        };
        picture.set_pic_type(PictureType::CoverFront);
        // Give APIC an explicit empty description so the image frame is
        // encoded consistently and can be reopened by Lofty.
        picture.set_description(Some(String::new()));
        tag.push_picture(picture);
    }
    tagged.insert_tag(tag);
    tagged
        // ID3v2.4 keeps full ISO recording dates in TDRC. Lofty's public
        // high-level Tag API cannot represent the decomposed TYER/TDAT/TIME
        // frames required to preserve full dates in ID3v2.3.
        .save_to_path(path, WriteOptions::default())
        .map_err(|e| format!("Cannot write audio tags: {e}"))?;
    let verified = Probe::open(path)
        .map_err(|e| e.to_string())?
        .guess_file_type()
        .map_err(|e| e.to_string())?
        .read()
        .map_err(|e| format!("Cannot reopen tagged media: {e}"))?;
    let tag = verified
        .tag(tag_type)
        .ok_or("Written tags could not be reopened")?;
    if !track.artist.is_empty() && tag.artist().as_deref() != Some(track.artist.as_str()) {
        return Err("Artist tag did not round-trip".into());
    }
    if !title.is_empty() && tag.title().as_deref() != Some(title.as_str()) {
        return Err("Title tag did not round-trip".into());
    }
    if let Some(album) = &track.album {
        if tag.album().as_deref() != Some(album.as_str()) {
            return Err("Album tag did not round-trip".into());
        }
    }
    if let Some(bpm) = track.bpm {
        let persisted_bpm = tag
            .get_string(&ItemKey::Bpm)
            .or_else(|| tag.get_string(&ItemKey::Unknown("BPM".into())))
            .or_else(|| tag.get_string(&ItemKey::IntegerBpm))
            .and_then(|value| value.parse::<f64>().ok());
        if persisted_bpm.is_none_or(|value| (value - bpm).abs() > 0.000_001) {
            return Err(format!(
                "BPM tag did not round-trip at its stored precision for {tag_type:?}: expected {bpm}, got {persisted_bpm:?}"
            ));
        }
    }
    if let Some(genre) = &track.genre {
        if tag.genre().as_deref() != Some(genre.as_str()) {
            return Err("Genre tag did not round-trip".into());
        }
    }
    if had_cover && tag.pictures().is_empty() {
        return Err("Artwork did not round-trip".into());
    }
    Ok(())
}

/// Merge only catalog identity fields into an existing managed audio file.
/// Existing tags, custom DJ frames, comments, and artwork remain intact.
/// Callers must pass a track containing only fields that have passed the
/// autotag confidence and provenance checks.
fn merge_autotag_tags(path: &Path, track: &Track) -> Result<(), String> {
    let mut tagged = Probe::open(path)
        .map_err(|e| e.to_string())?
        .guess_file_type()
        .map_err(|e| e.to_string())?
        .read()
        .map_err(|e| format!("Cannot read audio tags: {e}"))?;
    let tag_type = match tagged.file_type() {
        FileType::Wav | FileType::Aiff => TagType::Id3v2,
        _ => tagged.primary_tag_type(),
    };
    if tagged.tag(tag_type).is_none() {
        tagged.insert_tag(Tag::new(tag_type));
    }
    let tag = tagged
        .tag_mut(tag_type)
        .ok_or("Cannot open primary audio tag")?;
    if !track.artist.trim().is_empty() {
        tag.set_artist(track.artist.clone());
    }
    if !track.title.trim().is_empty() {
        tag.set_title(tag_title(track));
    }
    if let Some(value) = &track.album {
        tag.set_album(value.clone());
    }
    if let Some(value) = &track.genre {
        tag.set_genre(value.clone());
    }
    if let Some(value) = &track.label {
        tag.insert_text(ItemKey::Label, value.clone());
    }
    if let Some(value) = &track.album_artist {
        tag.insert_text(ItemKey::AlbumArtist, value.clone());
    }
    if let Some(value) = &track.isrc {
        tag.insert_text(ItemKey::Isrc, value.clone());
    }
    if let Some(value) = &track.catalog_number {
        tag.insert_text(ItemKey::CatalogNumber, value.clone());
    }
    if let Some(value) = &track.release_date {
        tag.insert_text(ItemKey::ReleaseDate, value.clone());
    }
    if let Some(value) = &track.recording_date {
        tag.insert_text(ItemKey::RecordingDate, value.clone());
        append_date_kind_marker(tag, "recording");
    } else if track.release_date.is_some() && tag.get_string(&ItemKey::RecordingDate).is_some() {
        // Old Burrata versions wrote releaseDate to generic DATE/RecordingDate.
        // Preserve that raw frame without reinterpreting it as performance date.
        append_date_kind_marker(tag, "legacy");
    }
    if let Some(value) = &track.track_number {
        tag.insert_text(ItemKey::TrackNumber, value.to_string());
    }
    if let Some(value) = &track.track_total {
        tag.insert_text(ItemKey::TrackTotal, value.to_string());
    }
    if let Some(value) = &track.disc_number {
        tag.insert_text(ItemKey::DiscNumber, value.to_string());
    }
    if let Some(value) = &track.disc_total {
        tag.insert_text(ItemKey::DiscTotal, value.to_string());
    }
    if let Some(value) = &track.remixers {
        if !value.is_empty() {
            tag.insert_text(ItemKey::Remixer, value.join(", "));
        }
    }
    tagged
        .save_to_path(path, WriteOptions::default())
        .map_err(|e| format!("Cannot merge catalog tags: {e}"))
}

fn autotag_field_approved(metadata: &Track, key: &str) -> bool {
    let contains = |name: &str| {
        metadata.provenance[name]
            .as_array()
            .is_some_and(|fields| fields.iter().any(|field| field.as_str() == Some(key)))
    };
    contains("userApprovedFields")
        || (metadata.provenance["source"] == "exact_source_reported_metadata"
            && metadata.provenance["identityStatus"] == "source_reported_unverified"
            && ["artist", "title", "album", "albumArtist", "genre", "isrc"].contains(&key)
            && contains("sourceReportedFields"))
}

fn source_reported_metadata_provenance(
    asset_track: &Track,
    metadata: &Track,
) -> Option<serde_json::Value> {
    const FIELDS: &[&str] = &[
        "artist",
        "title",
        "album",
        "albumArtist",
        "version",
        "genre",
        "isrc",
    ];
    let provenance = &metadata.provenance;
    let reported = provenance.get("sourceReportedMetadata")?;
    let provider = reported.get("provider")?.as_str()?;
    let provider_id = reported.get("providerId")?.as_str()?;
    let source_url = reported.get("sourceUrl")?.as_str()?;
    let origin = reported.get("origin")?.as_str()?;
    let fields = reported.get("fields")?.as_array()?;
    let repaired_fields = provenance.get("sourceReportedFields")?.as_array()?;
    let valid_fields = |values: &[serde_json::Value]| {
        !values.is_empty()
            && values.len() <= FIELDS.len()
            && values
                .iter()
                .all(|value| value.as_str().is_some_and(|field| FIELDS.contains(&field)))
    };
    if provenance.get("source").and_then(serde_json::Value::as_str)
        != Some("exact_source_reported_metadata")
        || provenance
            .get("identityStatus")
            .and_then(serde_json::Value::as_str)
            != Some("source_reported_unverified")
        || reported
            .get("identityStatus")
            .and_then(serde_json::Value::as_str)
            != Some("source_reported_unverified")
        || provider.is_empty()
        || provider_id.is_empty()
        || source_url.is_empty()
        || !origin.starts_with("ytDlp")
        || asset_track.id != format!("{provider}:{provider_id}")
        || asset_track.provider != provider
        || asset_track.provider_id != provider_id
        || asset_track.source_url != source_url
        || !valid_fields(fields)
        || !valid_fields(repaired_fields)
        || repaired_fields.iter().any(|field| !fields.contains(field))
    {
        return None;
    }
    Some(reported.clone())
}

/// Apply vetted catalog identity fields to a registered managed asset. The
/// returned asset has its updated content hash; callers must persist it through
/// Store before considering the job complete.
pub async fn autotag_asset(
    asset: &LocalAsset,
    metadata: &Track,
    settings: &Settings,
) -> Result<LocalAsset, String> {
    let _retag_guard = lock_asset_retag(&asset.id).await;
    if asset.processing == "external-readonly" {
        return Err(
            "External audio is indexed read-only; autotagging requires a managed download".into(),
        );
    }
    let target = PathBuf::from(&asset.path);
    if !target.is_absolute()
        || fs::symlink_metadata(&target)
            .map_err(|e| e.to_string())?
            .file_type()
            .is_symlink()
    {
        return Err("Autotagging requires an existing, non-symlink audio file".into());
    }
    let library = fs::canonicalize(&settings.music_directory).map_err(|e| e.to_string())?;
    let canonical = fs::canonicalize(&target).map_err(|e| e.to_string())?;
    if canonical != target || !canonical.starts_with(&library) {
        return Err(
            "Autotagging requires an audio file inside the configured music directory".into(),
        );
    }
    if hash_file(&target)? != asset.hash {
        return Err("Audio changed after autotag job was queued".into());
    }
    let extension = target
        .extension()
        .and_then(|v| v.to_str())
        .filter(|v| !v.is_empty())
        .ok_or("Audio file needs an extension")?;
    let temporary = target
        .parent()
        .ok_or("Audio file has no parent directory")?
        .join(format!(
            ".burrata-autotag-{}.{}",
            uuid::Uuid::new_v4(),
            extension
        ));
    tokio::fs::copy(&target, &temporary)
        .await
        .map_err(|e| e.to_string())?;
    let result = async {
        if hash_file(&temporary)? != asset.hash || hash_file(&target)? != asset.hash {
            return Err("Audio changed while autotagging was starting".to_string());
        }
        let mut merged = asset.track.clone();
        if merged.artist.trim().is_empty()
            && asset.track.provenance["manualFields"]["artist"] != true
        {
            merged.artist = metadata.artist.clone();
        }
        if merged.title.trim().is_empty() && asset.track.provenance["manualFields"]["title"] != true
        {
            merged.title = metadata.title.clone();
        }
        // Source identity is retained unless its field was marked weak during
        // acquisition. Missing values are always safe to fill.
        for field in ["artist", "title"] {
            if asset.track.provenance["manualFields"][field] == true
                || (asset.track.provenance["weakFields"][field] != true
                    && !autotag_field_approved(metadata, field))
            {
                continue;
            }
            match field {
                "artist" if !metadata.artist.trim().is_empty() => {
                    merged.artist = metadata.artist.clone()
                }
                "title" if !metadata.title.trim().is_empty() => {
                    merged.title = metadata.title.clone()
                }
                _ => {}
            }
        }
        if (merged.album.is_none() || autotag_field_approved(metadata, "album"))
            && asset.track.provenance["manualFields"]["album"] != true
        {
            merged.album = metadata.album.clone();
        }
        if (merged.release_date.is_none() || autotag_field_approved(metadata, "releaseDate"))
            && asset.track.provenance["manualFields"]["releaseDate"] != true
        {
            merged.release_date = metadata.release_date.clone();
        }
        if (merged.genre.is_none() || autotag_field_approved(metadata, "genre"))
            && asset.track.provenance["manualFields"]["genre"] != true
        {
            merged.genre = metadata.genre.clone();
        }
        if (merged.album_artist.is_none() || autotag_field_approved(metadata, "albumArtist"))
            && asset.track.provenance["manualFields"]["albumArtist"] != true
        {
            merged.album_artist = metadata.album_artist.clone();
        }
        if (merged.isrc.is_none() || autotag_field_approved(metadata, "isrc"))
            && asset.track.provenance["manualFields"]["isrc"] != true
        {
            merged.isrc = metadata.isrc.clone();
        }
        if (merged.label.is_none() || autotag_field_approved(metadata, "label"))
            && asset.track.provenance["manualFields"]["label"] != true
        {
            merged.label = metadata.label.clone();
        }
        if (merged.catalog_number.is_none() || autotag_field_approved(metadata, "catalogNumber"))
            && asset.track.provenance["manualFields"]["catalogNumber"] != true
        {
            merged.catalog_number = metadata.catalog_number.clone();
        }
        if (merged.track_number.is_none() || autotag_field_approved(metadata, "trackNumber"))
            && asset.track.provenance["manualFields"]["trackNumber"] != true
        {
            merged.track_number = metadata.track_number;
        }
        if (merged.track_total.is_none() || autotag_field_approved(metadata, "trackTotal"))
            && asset.track.provenance["manualFields"]["trackTotal"] != true
        {
            merged.track_total = metadata.track_total;
        }
        if (merged.disc_number.is_none() || autotag_field_approved(metadata, "discNumber"))
            && asset.track.provenance["manualFields"]["discNumber"] != true
        {
            merged.disc_number = metadata.disc_number;
        }
        if (merged.disc_total.is_none() || autotag_field_approved(metadata, "discTotal"))
            && asset.track.provenance["manualFields"]["discTotal"] != true
        {
            merged.disc_total = metadata.disc_total;
        }
        let stage = temporary.clone();
        tokio::task::spawn_blocking(move || merge_autotag_tags(&stage, &merged))
            .await
            .map_err(|e| e.to_string())??;
        let (before, after) =
            tokio::try_join!(probe(&target, settings), probe(&temporary, settings))?;
        if before.codec != after.codec || (before.duration - after.duration).abs() > 0.05 {
            return Err("Autotagging unexpectedly changed the audio codec or duration".into());
        }
        if hash_file(&target)? != asset.hash {
            return Err("Audio changed during autotagging; replacement refused".to_string());
        }
        let mut updated = asset.clone();
        updated.hash = hash_file(&temporary)?;
        // Store the catalog provenance without replacing download lineage.
        updated.track = asset.track.clone();
        if !updated.track.provenance.is_object() {
            updated.track.provenance = serde_json::json!({});
        }
        updated.track.provenance["autotag"] = metadata.provenance.clone();
        if let Some(reported) = source_reported_metadata_provenance(&asset.track, metadata) {
            updated.track.provenance["sourceReportedMetadata"] = reported;
        }
        if (updated.track.album.is_none() || autotag_field_approved(metadata, "album"))
            && asset.track.provenance["manualFields"]["album"] != true
        {
            updated.track.album = metadata.album.clone();
        }
        if (updated.track.album_artist.is_none() || autotag_field_approved(metadata, "albumArtist"))
            && asset.track.provenance["manualFields"]["albumArtist"] != true
        {
            updated.track.album_artist = metadata.album_artist.clone();
        }
        if (updated.track.isrc.is_none() || autotag_field_approved(metadata, "isrc"))
            && asset.track.provenance["manualFields"]["isrc"] != true
        {
            updated.track.isrc = metadata.isrc.clone();
        }
        if (updated.track.label.is_none() || autotag_field_approved(metadata, "label"))
            && asset.track.provenance["manualFields"]["label"] != true
        {
            updated.track.label = metadata.label.clone();
        }
        if (updated.track.catalog_number.is_none()
            || autotag_field_approved(metadata, "catalogNumber"))
            && asset.track.provenance["manualFields"]["catalogNumber"] != true
        {
            updated.track.catalog_number = metadata.catalog_number.clone();
        }
        if (updated.track.track_number.is_none() || autotag_field_approved(metadata, "trackNumber"))
            && asset.track.provenance["manualFields"]["trackNumber"] != true
        {
            updated.track.track_number = metadata.track_number;
        }
        if (updated.track.track_total.is_none() || autotag_field_approved(metadata, "trackTotal"))
            && asset.track.provenance["manualFields"]["trackTotal"] != true
        {
            updated.track.track_total = metadata.track_total;
        }
        if (updated.track.disc_number.is_none() || autotag_field_approved(metadata, "discNumber"))
            && asset.track.provenance["manualFields"]["discNumber"] != true
        {
            updated.track.disc_number = metadata.disc_number;
        }
        if (updated.track.disc_total.is_none() || autotag_field_approved(metadata, "discTotal"))
            && asset.track.provenance["manualFields"]["discTotal"] != true
        {
            updated.track.disc_total = metadata.disc_total;
        }
        if (updated.track.release_date.is_none() || autotag_field_approved(metadata, "releaseDate"))
            && asset.track.provenance["manualFields"]["releaseDate"] != true
        {
            updated.track.release_date = metadata.release_date.clone();
        }
        if (updated.track.genre.is_none() || autotag_field_approved(metadata, "genre"))
            && asset.track.provenance["manualFields"]["genre"] != true
        {
            updated.track.genre = metadata.genre.clone();
        }
        if (updated.track.artist.trim().is_empty()
            || autotag_field_approved(metadata, "artist")
            || asset.track.provenance["weakFields"]["artist"] == true)
            && asset.track.provenance["manualFields"]["artist"] != true
            && !metadata.artist.is_empty()
        {
            updated.track.artist = metadata.artist.clone();
        }
        if (updated.track.title.trim().is_empty()
            || autotag_field_approved(metadata, "title")
            || asset.track.provenance["weakFields"]["title"] == true)
            && asset.track.provenance["manualFields"]["title"] != true
            && !metadata.title.is_empty()
        {
            updated.track.title = metadata.title.clone();
        }
        if !updated.track.provenance.is_object() {
            updated.track.provenance = serde_json::json!({});
        }
        updated.track.provenance["retagKind"] = serde_json::Value::String("autotag".into());
        let id = uuid::Uuid::new_v4().to_string();
        updated.track.provenance["retagJournalId"] = serde_json::Value::String(id.clone());
        let journal_directory = Path::new(&settings.music_directory)
            .join(".burrata-staging")
            .join("analysis");
        write_retag_journal(
            &journal_directory,
            &RetagJournal {
                id,
                previous_hash: asset.hash.clone(),
                temporary_path: temporary.to_string_lossy().into_owned(),
                asset: updated.clone(),
            },
        )?;
        fs::rename(&temporary, &target)
            .map_err(|e| format!("Cannot publish autotagged audio: {e}"))?;
        Ok(updated)
    }
    .await;
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}
#[cfg(test)]
mod lyric_tag_tests {
    use super::*;
    #[tokio::test]
    async fn automatic_embedding_setting_uses_remembered_choice_before_publication() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let path = root.join("input.flac");
        assert!(std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-nostdin",
                "-f",
                "lavfi",
                "-i",
                "anullsrc=r=44100:cl=mono",
                "-t",
                "1"
            ])
            .arg(&path)
            .status()
            .unwrap()
            .success());
        let library = root.join("music");
        fs::create_dir(&library).unwrap();
        let mut settings = Settings::default();
        settings.music_directory = library.to_string_lossy().into_owned();
        settings.download_layout = DownloadLayout::Flat;
        let track = Track {
            id: "local:auto-lyric-fixture".into(),
            provider: "local".into(),
            provider_id: "auto-lyric-fixture".into(),
            source_url: path.to_string_lossy().into_owned(),
            title: "Synthetic Song".into(),
            artist: "Synthetic Artist".into(),
            duration_seconds: Some(1.0),
            bpm: Some(120.0),
            key: Some("C".into()),
            ..Track::default()
        };
        let store = crate::test_support::open_store(&root.join("store.sqlite")).unwrap();
        let snapshot = serde_json::json!({"engine":"native","status":"paused","track":track});
        let (scope, _, _) = crate::lyrics_discovery::context(&snapshot, None).unwrap();
        store.set_json_preference(&format!("lyrics.choice.v1.{scope}"),&serde_json::json!({"candidate":{"id":"1","trackName":"Synthetic Song","artistName":"Related artist","durationSeconds":1.0,"hasSynced":false,"automaticMatch":false,"explanation":"User choice","sourceUrl":"https://lrclib.net/api/get/1"},"record":{"trackName":"Synthetic Song","artistName":"Related artist","duration":1.0,"instrumental":false,"plainLyrics":"Synthetic saved lyrics"}})).unwrap();
        let candidate = Candidate {
            provider: "local".into(),
            duration_seconds: Some(1.0),
            ..Candidate::default()
        };
        let plain = finalize_download_with_lyrics(
            &path,
            &track,
            &candidate,
            &settings,
            "source",
            "auto-off",
            DownloadLayout::Flat,
            None,
            &store,
            &crate::test_support::stub_key_analyzer(),
        )
        .await
        .unwrap();
        assert!(crate::local_lyrics::read(&plain).await.is_none());
        settings.embed_lyrics_on_download = true;
        let embedded = finalize_download_with_lyrics(
            &path,
            &track,
            &candidate,
            &settings,
            "source",
            "auto-on",
            DownloadLayout::Flat,
            None,
            &store,
            &crate::test_support::stub_key_analyzer(),
        )
        .await
        .unwrap();
        assert_eq!(
            crate::local_lyrics::read(&embedded).await.unwrap().text,
            "Synthetic saved lyrics"
        );
        assert_eq!(store.count_assets().unwrap(), 0);
        let mp3 = export_mp3(&embedded, &settings).await.unwrap();
        assert_eq!(
            crate::local_lyrics::read(&mp3).await.unwrap().text,
            "Synthetic saved lyrics"
        );

        // A different song has no remembered choice. Its exact text must
        // survive a stalled optional search inside the six-second budget.
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let endpoints = (
            url::Url::parse(&format!("http://{address}/get")).unwrap(),
            url::Url::parse(&format!("http://{address}/search")).unwrap(),
        );
        let server = tokio::spawn(async move {
            let (mut exact, _) = listener.accept().await.unwrap();
            let mut bytes = [0; 4096];
            let n = exact.read(&mut bytes).await.unwrap();
            assert!(bytes[..n].starts_with(b"GET /get"));
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            let body = r#"{"trackName":"Slow fixture","artistName":"Synthetic Artist","duration":1,"instrumental":false,"plainLyrics":"Exact text"}"#;
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            exact.write_all(reply.as_bytes()).await.unwrap();
            let (mut search, _) = listener.accept().await.unwrap();
            let n = search.read(&mut bytes).await.unwrap();
            assert!(bytes[..n].starts_with(b"GET /search"));
            // No reply until the client cancels the upgrade.
            let _ = tokio::time::timeout(
                std::time::Duration::from_millis(3500),
                search.read_to_end(&mut Vec::new()),
            )
            .await
            .expect("upgrade exceeded the remaining download budget");
        });
        let slow = Track {
            id: "local:slow-lyrics".into(),
            provider_id: "slow-lyrics".into(),
            title: "Slow fixture".into(),
            ..track
        };
        let downloaded = crate::lyrics::TEST_ENDPOINTS
            .scope(
                endpoints,
                finalize_download_with_lyrics(
                    &path,
                    &slow,
                    &candidate,
                    &settings,
                    "source",
                    "auto-slow",
                    DownloadLayout::Flat,
                    None,
                    &store,
                    &crate::test_support::stub_key_analyzer(),
                ),
            )
            .await
            .unwrap();
        assert_eq!(
            crate::local_lyrics::read(&downloaded).await.unwrap().text,
            "Exact text"
        );
        tokio::time::timeout(std::time::Duration::from_secs(2), server)
            .await
            .unwrap()
            .unwrap();
    }
    #[tokio::test]
    async fn managed_lyric_write_updates_hash_and_recovers_without_changing_recording_metadata() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let path = root.join("managed.flac");
        assert!(std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-nostdin",
                "-f",
                "lavfi",
                "-i",
                "anullsrc=r=44100:cl=mono",
                "-t",
                "0.15"
            ])
            .arg(&path)
            .status()
            .unwrap()
            .success());
        let mut track = Track::default();
        track.id = "local:lyric-fixture".into();
        track.provider = "local".into();
        track.provider_id = "lyric-fixture".into();
        track.source_url = path.to_string_lossy().into_owned();
        track.title = "Preserved title".into();
        track.artist = "Preserved artist".into();
        track.local_path = Some(path.to_string_lossy().into_owned());
        track.duration_seconds = Some(0.15);
        let asset = LocalAsset {
            id: "lyric-fixture".into(),
            recording_id: track.id.clone(),
            path: path.to_string_lossy().into_owned(),
            hash: hash_file(&path).unwrap(),
            source_codec: "flac".into(),
            final_codec: "flac".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: Some(44100),
            channels: Some(1),
            bit_depth: Some(16),
            duration_seconds: Some(0.15),
            size_bytes: None,
            bitrate_origin: None,
            processing: "preserved".into(),
            track,
        };
        let mut settings = Settings::default();
        settings.music_directory = root.to_string_lossy().into_owned();
        let store = crate::test_support::open_store(&root.join("library.sqlite")).unwrap();
        store.save_asset(&asset).unwrap();
        let mut readonly = asset.clone();
        readonly.processing = "external-readonly".into();
        assert!(
            embed_lyrics(&readonly, &settings, "Do not write", serde_json::json!({}))
                .await
                .is_err()
        );
        assert_eq!(hash_file(&path).unwrap(), asset.hash);
        let mut stale = asset.clone();
        stale.hash = "0".repeat(64);
        assert!(
            embed_lyrics(&stale, &settings, "Do not write", serde_json::json!({}))
                .await
                .is_err()
        );
        let text = "[00:00.10]Synthetic lyric";
        let updated = embed_lyrics(
            &asset,
            &settings,
            text,
            serde_json::json!({"provider":"synthetic"}),
        )
        .await
        .unwrap();
        assert_ne!(updated.hash, asset.hash);
        assert_eq!(updated.track.title, asset.track.title);
        assert_eq!(updated.track.artist, asset.track.artist);
        assert!(crate::local_lyrics::read(&asset).await.is_none());
        assert_eq!(
            crate::local_lyrics::read(&updated).await.unwrap().text,
            text
        );
        let recovered = recover_retag_journals(&settings).unwrap();
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].1.hash, updated.hash);
        assert!(store.save_lyric_asset(&updated, &"0".repeat(64)).is_err());
        store.save_lyric_asset(&updated, &asset.hash).unwrap();
        acknowledge_retag_journal(&settings, &recovered[0].0).unwrap();
        assert!(recover_retag_journals(&settings).unwrap().is_empty());
        assert_eq!(
            store.get_asset_by_id(&asset.id).unwrap().unwrap().hash,
            updated.hash
        );
        assert_eq!(
            store.get_track(&asset.track.id).unwrap().unwrap().title,
            asset.track.title
        );
    }
    #[tokio::test]
    async fn lyric_tags_round_trip_without_losing_existing_metadata_in_supported_formats() {
        let dir = tempfile::tempdir().unwrap();
        for (extension, encoder, muxer, expected_codec, expected_format) in [
            ("flac", "flac", "flac", "flac", "flac"),
            ("mp3", "libmp3lame", "mp3", "mp3", "mp3"),
            ("m4a", "aac", "mp4", "aac", "mp4"),
            ("ogg", "vorbis", "ogg", "vorbis", "ogg"),
            ("opus", "libopus", "opus", "opus", "ogg"),
            ("wav", "pcm_s16le", "wav", "pcm_s16le", "wav"),
        ] {
            let path = dir.path().join(format!("fixture.{extension}"));
            let mut ffmpeg = std::process::Command::new("ffmpeg");
            ffmpeg.args([
                "-v",
                "error",
                "-nostdin",
                "-f",
                "lavfi",
                "-i",
                "anullsrc=r=44100:cl=mono",
                "-t",
                // Leave room for encoder priming and padding so each
                // platform FFmpeg build emits complete audio packets.
                "1.0",
                "-metadata",
                "title=Keep original title",
                "-metadata",
                "comment=Keep comment",
            ]);
            if extension == "ogg" {
                // Homebrew's core FFmpeg intentionally omits libvorbis; its
                // built-in experimental Vorbis encoder remains available.
                ffmpeg.args(["-ac", "2", "-strict", "-2"]);
            }
            let generated = ffmpeg
                .args(["-c:a", encoder, "-f", muxer])
                .arg(&path)
                .output()
                .unwrap();
            assert!(
                generated.status.success(),
                "{extension}: FFmpeg could not generate {expected_codec} in {expected_format}: {}",
                String::from_utf8_lossy(&generated.stderr)
            );
            let ffprobe = std::process::Command::new("ffprobe")
                .args([
                    "-v",
                    "error",
                    "-select_streams",
                    "a:0",
                    "-show_entries",
                    "stream=codec_name:format=format_name",
                    "-of",
                    "json",
                ])
                .arg(&path)
                .output()
                .unwrap();
            assert!(
                ffprobe.status.success(),
                "{extension}: ffprobe failed: {}",
                String::from_utf8_lossy(&ffprobe.stderr)
            );
            let probe: serde_json::Value = serde_json::from_slice(&ffprobe.stdout).unwrap();
            let actual_codec = probe["streams"][0]["codec_name"].as_str().unwrap_or("");
            let actual_format = probe["format"]["format_name"].as_str().unwrap_or("");
            assert_eq!(
                actual_codec,
                expected_codec,
                "{extension}: expected FFmpeg fixture codec {expected_codec}; ffprobe={}",
                String::from_utf8_lossy(&ffprobe.stdout)
            );
            assert!(
                actual_format
                    .split(',')
                    .any(|format| format == expected_format),
                "{extension}: expected FFmpeg fixture container {expected_format}; ffprobe={}",
                String::from_utf8_lossy(&ffprobe.stdout)
            );
            let fixture_bytes = std::fs::read(&path).unwrap();
            let has_expected_magic = match extension {
                "flac" => fixture_bytes.starts_with(b"fLaC"),
                "mp3" => {
                    fixture_bytes.starts_with(b"ID3")
                        || (fixture_bytes.first() == Some(&0xff)
                            && fixture_bytes
                                .get(1)
                                .is_some_and(|byte| *byte & 0xe0 == 0xe0))
                }
                "m4a" => fixture_bytes
                    .get(4..8)
                    .is_some_and(|value| value == b"ftyp"),
                "ogg" | "opus" => fixture_bytes.starts_with(b"OggS"),
                "wav" => fixture_bytes.starts_with(b"RIFF"),
                _ => false,
            };
            assert!(
                has_expected_magic,
                "{extension}: fixture header does not match the expected container; ffprobe={}",
                String::from_utf8_lossy(&ffprobe.stdout)
            );
            let pcm_before = std::process::Command::new("ffmpeg")
                .args(["-v", "error", "-nostdin", "-i"])
                .arg(&path)
                .args(["-map", "0:a:0", "-f", "hash", "-hash", "md5", "-"])
                .output()
                .unwrap();
            assert!(pcm_before.status.success());
            let prior = Probe::open(&path)
                .unwrap()
                .guess_file_type()
                .unwrap()
                .read()
                .unwrap_or_else(|error| panic!("{extension}: {error}"));
            let retained = prior
                .tags()
                .iter()
                .flat_map(|tag| tag.items().cloned())
                .collect::<Vec<_>>();
            let text = "[00:01.25]Synthetic Cyrillic текст\n[00:03.50]Second line";
            merge_lyric_tag(&path, text).unwrap_or_else(|e| panic!("{extension}: {e}"));
            let tagged = Probe::open(&path)
                .unwrap()
                .guess_file_type()
                .unwrap()
                .read()
                .unwrap();
            assert!(
                tagged
                    .tags()
                    .iter()
                    .any(|tag| tag.title().as_deref() == Some("Keep original title")),
                "{extension}"
            );
            for item in retained {
                assert!(
                    tagged
                        .tags()
                        .iter()
                        .any(|tag| tag.items().any(|stored| stored == &item)),
                    "Existing tag lost for {extension}: {item:?}"
                );
            }
            assert!(
                tagged
                    .tags()
                    .iter()
                    .any(|tag| tag.get_string(&ItemKey::Lyrics) == Some(text)),
                "{extension}"
            );
            assert!(merge_lyric_tag(&path, "invalid\0text").is_err());
            let pcm_after = std::process::Command::new("ffmpeg")
                .args(["-v", "error", "-nostdin", "-i"])
                .arg(&path)
                .args(["-map", "0:a:0", "-f", "hash", "-hash", "md5", "-"])
                .output()
                .unwrap();
            assert!(pcm_after.status.success());
            assert_eq!(
                pcm_before.stdout, pcm_after.stdout,
                "Audio changed for {extension}"
            );
        }
    }
}

/// Merge only a format-native lyrics tag into a registered managed audio file.
fn merge_lyric_tag(path: &Path, text: &str) -> Result<(), String> {
    if text.trim().is_empty() || text.len() > 65536 || text.contains('\0') {
        return Err("Lyrics must contain at most 64 KB of text".into());
    }
    let mut tagged = Probe::open(path)
        .map_err(|e| e.to_string())?
        .guess_file_type()
        .map_err(|e| e.to_string())?
        .read()
        .map_err(|e| e.to_string())?;
    let tag_type = match tagged.file_type() {
        FileType::Wav | FileType::Aiff => TagType::Id3v2,
        _ => tagged.primary_tag_type(),
    };
    if !matches!(
        tag_type,
        TagType::Id3v2 | TagType::VorbisComments | TagType::Mp4Ilst | TagType::Ape
    ) {
        return Err("This audio format does not support embedded lyrics".into());
    }
    if tagged.file_type() == FileType::Mpeg {
        use lofty::{
            config::ParseOptions,
            id3::v2::{Frame, FrameId, Id3v2Version, UnsynchronizedTextFrame},
            mpeg::MpegFile,
            tag::TagExt,
            TextEncoding,
        };
        // Update only the native v2 frame. Rewriting the generic tag set can
        // change existing comment frames or touch the independent ID3v1 tag.
        let mut file = File::open(path).map_err(|error| error.to_string())?;
        let mpeg = MpegFile::read_from(&mut file, ParseOptions::new())
            .map_err(|error| error.to_string())?;
        drop(file);
        let mut id3 = mpeg.id3v2().cloned().unwrap_or_default();
        drop(id3.remove(&FrameId::new("USLT").map_err(|error| error.to_string())?));
        id3.insert(Frame::UnsynchronizedText(UnsynchronizedTextFrame::new(
            TextEncoding::UTF8,
            *b"und",
            String::new(),
            text.to_owned(),
        )));
        let options =
            WriteOptions::default().use_id3v23(id3.original_version() == Id3v2Version::V3);
        id3.save_to_path(path, options)
            .map_err(|error| error.to_string())?;
    } else {
        if tagged.tag(tag_type).is_none() {
            tagged.insert_tag(Tag::new(tag_type));
        }
        let tag = tagged.tag_mut(tag_type).ok_or("Audio tag unavailable")?;
        tag.insert_text(ItemKey::Lyrics, text.to_owned());
        tagged
            .save_to_path(path, WriteOptions::default())
            .map_err(|error| error.to_string())?;
    }
    let checked = Probe::open(path)
        .map_err(|e| e.to_string())?
        .guess_file_type()
        .map_err(|e| e.to_string())?
        .read()
        .map_err(|e| e.to_string())?;
    for tag in tagged.tags() {
        if !checked.tags().iter().any(|stored| {
            stored.tag_type() == tag.tag_type()
                && tag
                    .items()
                    .filter(|item| item.key() != &ItemKey::Lyrics)
                    .all(|item| stored.items().any(|saved| saved == item))
                && tag
                    .pictures()
                    .iter()
                    .all(|picture| stored.pictures().contains(picture))
        }) {
            return Err("Embedding lyrics would change existing audio metadata".into());
        }
    }
    if !checked
        .tags()
        .iter()
        .any(|tag| tag.get_string(&ItemKey::Lyrics) == Some(text))
    {
        return Err("Embedded lyrics did not round-trip".into());
    }
    Ok(())
}
pub async fn embed_lyrics(
    asset: &LocalAsset,
    settings: &Settings,
    text: &str,
    source: serde_json::Value,
) -> Result<LocalAsset, String> {
    let _guard = lock_asset_retag(&asset.id).await;
    if asset.processing == "external-readonly" {
        return Err(
            "External files are read-only; download a managed copy before saving lyrics".into(),
        );
    }
    let target = PathBuf::from(&asset.path);
    let root = fs::canonicalize(&settings.music_directory).map_err(|e| e.to_string())?;
    if !target.is_absolute()
        || fs::symlink_metadata(&target)
            .map_err(|e| e.to_string())?
            .file_type()
            .is_symlink()
        || fs::canonicalize(&target).map_err(|e| e.to_string())? != target
        || !target.starts_with(root)
        || asset.track.id != asset.recording_id
    {
        return Err("Lyrics require a registered managed audio file".into());
    }
    if hash_file(&target)? != asset.hash {
        return Err("Audio changed; reload it before saving lyrics".into());
    }
    let temporary = target.with_file_name(format!(
        ".burrata-retag-{}.{}",
        uuid::Uuid::new_v4(),
        target
            .extension()
            .and_then(|v| v.to_str())
            .ok_or("Audio extension missing")?
    ));
    tokio::fs::copy(&target, &temporary)
        .await
        .map_err(|e| e.to_string())?;
    let result = async {
        if hash_file(&temporary)? != asset.hash {
            return Err("Audio changed while saving lyrics".into());
        }
        let stage = temporary.clone();
        let text = text.to_owned();
        tokio::task::spawn_blocking(move || merge_lyric_tag(&stage, &text))
            .await
            .map_err(|e| e.to_string())??;
        let (before, after) =
            tokio::try_join!(probe(&target, settings), probe(&temporary, settings))?;
        if before.codec != after.codec || (before.duration - after.duration).abs() > 0.05 {
            return Err("Lyrics write changed audio properties".into());
        }
        if hash_file(&target)? != asset.hash {
            return Err("Audio changed before lyrics could be saved".into());
        }
        let mut updated = asset.clone();
        updated.hash = hash_file(&temporary)?;
        updated.size_bytes = Some(fs::metadata(&temporary).map_err(|e| e.to_string())?.len());
        updated.track.local_path = Some(asset.path.clone());
        if !updated.track.provenance.is_object() {
            updated.track.provenance = serde_json::json!({});
        }
        updated.track.provenance["embeddedLyrics"] = source;
        updated.track.provenance["retagKind"] = serde_json::json!("lyrics");
        let id = uuid::Uuid::new_v4().to_string();
        updated.track.provenance["retagJournalId"] = serde_json::json!(id);
        write_retag_journal(
            &Path::new(&settings.music_directory)
                .join(".burrata-staging")
                .join("analysis"),
            &RetagJournal {
                id,
                previous_hash: asset.hash.clone(),
                temporary_path: temporary.to_string_lossy().into_owned(),
                asset: updated.clone(),
            },
        )?;
        commit_staged_replacement(&temporary, &target, |from, to| fs::rename(from, to))?;
        #[cfg(unix)]
        File::open(target.parent().ok_or("Audio parent missing")?)
            .and_then(|f| f.sync_all())
            .map_err(|e| e.to_string())?;
        Ok(updated)
    }
    .await;
    // After a successful rename the temporary no longer exists; on any failure
    // only the scratch copy is removed and the original is untouched.
    let _ = fs::remove_file(&temporary);
    result
}

/// Make the staged copy durable, then replace `target` with one atomic rename.
/// The original is never removed first: if the rename fails, `target` is exactly
/// as it was and the caller deletes only the staged copy.
fn commit_staged_replacement(
    staged: &Path,
    target: &Path,
    rename: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), String> {
    flush_staged_audio(staged).map_err(|e| format!("Cannot flush retagged audio: {e}"))?;
    rename(staged, target).map_err(|e| format!("Cannot atomically replace retagged audio: {e}"))
}

pub use burrata_core::file_identity::hash_file;
fn flush_staged_audio(path: &Path) -> std::io::Result<()> {
    // Windows requires a write-capable handle for FlushFileBuffers, which is
    // what File::sync_all uses. Staged audio is owned by this process, so open
    // it read/write before linking it into the library.
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)?
        .sync_all()
}
/// Give a staged file its library name. Hard links are used where allowed; Android's SELinux policy denies
/// them in app storage, so there the staged file is renamed into place (the caller has checked that the name
/// is free). Returns true when the staged name no longer exists.
fn link_into_library(staged: &Path, target: &Path) -> std::io::Result<bool> {
    #[cfg(target_os = "android")]
    {
        if fs::symlink_metadata(target).is_ok() {
            return Err(std::io::ErrorKind::AlreadyExists.into());
        }
        fs::rename(staged, target)?;
        Ok(true)
    }
    #[cfg(not(target_os = "android"))]
    {
        fs::hard_link(staged, target).map(|()| false)
    }
}

#[cfg(test)]
fn publish(
    path: &Path,
    directory: &Path,
    stem: &str,
    extension: &str,
    hash: &str,
) -> Result<PathBuf, String> {
    flush_staged_audio(path).map_err(|e| format!("Cannot flush staged audio: {e}"))?;
    for index in 0..1000 {
        let suffix = if index == 0 {
            String::new()
        } else if index == 1 {
            format!(" [{}]", &hash[..12])
        } else {
            format!(" [{}-{index}]", &hash[..12])
        };
        let target = directory.join(format!("{stem}{suffix}.{extension}"));
        match fs::hard_link(path, &target) {
            Ok(()) => {
                let _ = fs::remove_file(path);
                return Ok(target);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Cannot atomically publish audio: {e}")),
        }
    }
    Err("Too many filename collisions".into())
}
#[derive(serde::Serialize, serde::Deserialize)]
struct PublicationJournal {
    #[serde(default)]
    staged: Option<PathBuf>,
    #[serde(default)]
    seal: Option<burrata_core::safe_copy::Seal>,
    job_id: String,
    asset: LocalAsset,
    candidate: Option<Candidate>,
}

// Persist the intent before linking the final file. Recovery checks its checksum,
// so a crash between filesystem publication and the SQLite commit is recoverable.
pub fn journaled_publish(
    path: &Path,
    settings: &Settings,
    job_id: &str,
    stem: &str,
    extension: &str,
    asset: &mut LocalAsset,
    candidate: Option<&Candidate>,
) -> Result<(), String> {
    journaled_publish_with_layout(
        path,
        settings,
        job_id,
        stem,
        extension,
        asset,
        candidate,
        settings.download_layout,
        None,
    )
}

pub fn journaled_publish_with_layout(
    path: &Path,
    settings: &Settings,
    job_id: &str,
    stem: &str,
    extension: &str,
    asset: &mut LocalAsset,
    candidate: Option<&Candidate>,
    layout: DownloadLayout,
    playlist: Option<&DownloadPlaylistContext>,
) -> Result<(), String> {
    let stage = staging(settings, job_id)?;
    let library = fs::canonicalize(&settings.music_directory).map_err(|e| e.to_string())?;
    let requested_directory = publication_directory(&library, &asset.track, layout, playlist);
    let directory = create_confined_directory(&library, &requested_directory)?;
    let direct = asset.track.provenance["directLibraryPublication"] == true;
    // Serialize direct filename checks across source formats inside this host.
    static DIRECT_PUBLICATION: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _direct_lock = direct
        .then(|| {
            DIRECT_PUBLICATION
                .lock()
                .map_err(|_| "Direct publication is unavailable")
        })
        .transpose()?;
    let compatible_stem;
    let stem = if direct {
        compatible_stem = direct_library_publication_stem(&asset.track);
        compatible_stem.as_str()
    } else if layout == DownloadLayout::LidarrJellyfin {
        compatible_stem = numbered_publication_stem(&asset.track);
        compatible_stem.as_str()
    } else {
        stem
    };
    flush_staged_audio(path).map_err(|e| format!("Cannot flush staged audio: {e}"))?;
    if direct {
        for entry in fs::read_dir(&directory).map_err(|e| e.to_string())? {
            let path = entry.map_err(|e| e.to_string())?.path();
            if path
                .file_stem()
                .is_some_and(|name| name == std::ffi::OsStr::new(stem))
            {
                return Err("This track already has a filename in the music library".into());
            }
        }
    }
    for index in 0..if direct { 1 } else { 1000 } {
        let suffix = if index == 0 {
            String::new()
        } else if layout == DownloadLayout::LidarrJellyfin {
            format!(" [take {index}]")
        } else if index == 1 {
            format!(" [{}]", &asset.hash[..12])
        } else {
            format!(" [{}-{index}]", &asset.hash[..12])
        };
        let target = directory.join(format!("{stem}{suffix}.{extension}"));
        if target.exists() {
            continue;
        }
        asset.path = target.to_string_lossy().into();
        asset.track.local_path = Some(asset.path.clone());
        if !asset.track.provenance.is_object() {
            asset.track.provenance = serde_json::json!({});
        }
        asset.track.provenance["publicationJobId"] = serde_json::json!(job_id);
        let seal = burrata_core::safe_copy::seal(path).ok();
        let expected = seal
            .as_ref()
            .map(|s| s.linked_into(&directory))
            .transpose()?;
        asset.track.provenance["publicationSeal"] = serde_json::json!(expected);
        let journal = PublicationJournal {
            staged: Some(path.to_owned()),
            seal,
            job_id: job_id.into(),
            asset: asset.clone(),
            candidate: candidate.cloned(),
        };
        let journal_path = stage.join("publication.json");
        let bytes = serde_json::to_vec(&journal).map_err(|e| e.to_string())?;
        use sha2::Digest;
        let digest = format!("{:x}", sha2::Sha256::digest(&bytes));
        if !burrata_core::safe_copy::publish(bytes.as_slice(), &journal_path, &digest)? {
            return Err("Unacknowledged publication exists; recover it before retrying".into());
        }
        burrata_core::safe_copy::sync_tree(&stage)?;
        match link_into_library(path, &target) {
            Ok(moved) => {
                #[cfg(unix)]
                File::open(&directory)
                    .and_then(|directory| directory.sync_all())
                    .map_err(|e| {
                        format!(
                            "Audio was published but directory flush failed; recovery required: {e}"
                        )
                    })?;
                burrata_core::safe_copy::durable(&target, &asset.hash)?;
                if let Some(expected) = &expected {
                    if &burrata_core::safe_copy::seal(&target)? != expected
                        || (!moved && burrata_core::safe_copy::seal(path).ok() != journal.seal)
                    {
                        return Err("Publication changed during link".into());
                    }
                }
                if moved {
                    return Ok(());
                }
                if same_file::is_same_file(path, &target).unwrap_or(false) {
                    burrata_core::safe_copy::remove_staging_entry(
                        path,
                        journal.seal.as_ref(),
                        &asset.hash,
                    )?;
                }
                return Ok(());
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let seal = burrata_core::safe_copy::seal(&journal_path).ok();
                burrata_core::safe_copy::remove_staging_entry(
                    &journal_path,
                    seal.as_ref(),
                    &digest,
                )?;
            }
            Err(e) => {
                return Err(format!("Cannot atomically publish audio: {e}"));
            }
        }
    }
    Err("Too many filename collisions".into())
}

/// Reconcile these assets into SQLite and acknowledge each journal only after
/// the asset and corresponding download job have been committed successfully.
pub fn recover_publications(settings: &Settings) -> Result<Vec<(String, LocalAsset)>, String> {
    if settings.music_directory.trim().is_empty() {
        return Ok(Vec::new());
    }
    let library = match fs::canonicalize(&settings.music_directory) {
        Ok(path) => path,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };
    let stage = library.join(".burrata-staging");
    if !stage.exists() {
        return Ok(Vec::new());
    }
    burrata_core::safe_copy::directory(&stage, false)?;
    let mut recovered = Vec::new();
    for entry in fs::read_dir(stage).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        if !entry.file_type().map_err(|e| e.to_string())?.is_dir() {
            continue;
        }
        let path = entry.path().join("publication.json");
        if burrata_core::safe_copy::regular(&path)?.is_none() {
            continue;
        }
        let bytes = fs::read(&path).map_err(|e| e.to_string())?;
        if bytes.len() > 1024 * 1024 {
            return Err("Publication journal exceeds allowed size".into());
        }
        let journal: PublicationJournal = serde_json::from_slice(&bytes)
            .map_err(|e| format!("Invalid publication journal {}: {e}", path.display()))?;
        if entry.file_name().to_string_lossy() != journal.job_id
            || !journal
                .job_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return Err("Publication journal has invalid job identity".into());
        }
        let target = Path::new(&journal.asset.path);
        if !target.starts_with(&library) || target.starts_with(library.join(".burrata-staging")) {
            return Err("Publication outside library".into());
        }
        burrata_core::safe_copy::directory(
            target.parent().ok_or("Missing publication parent")?,
            false,
        )?;
        if let Some(staged) = journal
            .staged
            .as_deref()
            .filter(|p| p.parent() == Some(entry.path().as_path()))
        {
            if journal.seal.is_some()
                && burrata_core::safe_copy::seal(staged).ok() == journal.seal
                && burrata_core::safe_copy::digest(staged)? == journal.asset.hash
            {
                let mut moved = false;
                if burrata_core::safe_copy::regular(target)?.is_none() {
                    moved = link_into_library(staged, target).map_err(|e| e.to_string())?;
                }
                if moved {
                    // Renamed into place (Android): the staged name is already gone.
                    burrata_core::safe_copy::durable(target, &journal.asset.hash)?;
                } else if same_file::is_same_file(staged, target).unwrap_or(false) {
                    burrata_core::safe_copy::durable(target, &journal.asset.hash)?;
                    burrata_core::safe_copy::remove_staging_entry(
                        staged,
                        journal.seal.as_ref(),
                        &journal.asset.hash,
                    )?;
                }
            }
        }
        let metadata = match fs::symlink_metadata(target) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // The crash happened before the atomic link. There is no asset to
                // recover; clear the intent so an explicit retry can publish again.
                if journal
                    .staged
                    .as_ref()
                    .is_some_and(|p| p.try_exists().unwrap_or(true))
                {
                    return Err("Unverified staged publication retained for review".into());
                }
                acknowledge_publication(settings, &journal.job_id)?;
                continue;
            }
            Err(error) => return Err(error.to_string()),
        };
        // Canonicalization prevents journal paths escaping the music directory,
        // including symlink replacements of a previously published file.
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err("Publication journal target is not a regular audio file".into());
        }
        let canonical = fs::canonicalize(target).map_err(|e| e.to_string())?;
        if !target.is_absolute() || !target.starts_with(&library) || canonical != target {
            return Err("Publication journal points outside the music directory".into());
        }
        if journal
            .seal
            .as_ref()
            .is_some_and(|seal| !seal.same_inode(&canonical))
        {
            return Err("Published file identity changed; review required".into());
        }
        let binding = &journal.asset.track.provenance["publicationSeal"];
        if !binding.is_null()
            && *binding != serde_json::json!(burrata_core::safe_copy::seal(&canonical)?)
        {
            return Err("Publication directory changed".into());
        }
        if hash_file(&canonical)? != journal.asset.hash {
            return Err(format!(
                "Published file changed; recovery requires review: {}",
                canonical.display()
            ));
        }
        recovered.push((journal.job_id, journal.asset));
    }
    Ok(recovered)
}

/// Both hosts run this under the profile lease before admitting retries.
pub fn recover_download_publications(
    store: &crate::Store,
    settings: &Settings,
) -> Result<(), String> {
    let mut journals = recover_publications(settings)?;
    // Recover preserved sources first, regardless of directory enumeration order.
    journals.sort_by_key(|(_, a)| a.track.provenance["exportJobId"].is_string());
    let mut chapters = std::collections::BTreeSet::new();
    for (id, asset) in journals {
        burrata_core::safe_copy::durable(Path::new(&asset.path), &asset.hash)?;
        let export = asset.track.provenance["exportJobId"]
            .as_str()
            .map(str::to_owned);
        let owner = export.as_deref().unwrap_or(&id);
        if let Some(parent) = asset.track.provenance["chapter"]["jobId"].as_str() {
            store.save_asset(&asset)?;
            store.add_asset_to_downloads(&asset)?;
            chapters.insert(parent.to_owned());
        } else if let Some(mut job) = store.get_job_if_exists(owner)? {
            let registered = store.get_asset_by_path(&asset.path)?;
            let asset = match registered {
                Some(current)
                    if current.hash == asset.hash
                        && current.track.provenance["publicationJobId"] == id =>
                {
                    current
                }
                Some(_) => return Err("Publication conflicts with an existing asset".into()),
                None => asset,
            };
            if job.state != "completed" {
                job.output_path = Some(asset.path.clone());
                job.track = asset.track.clone();
                job.progress = 100.0;
                if job.output_profile == "mp3" && export.is_none() {
                    store.save_asset(&asset)?;
                    store.add_asset_to_downloads(&asset)?;
                    job.state = "failed".into();
                    job.error = Some("Source recovered. Create an MP3 export from Library.".into());
                    store.save_job(&job)?;
                } else {
                    job.state = "completed".into();
                    job.error = None;
                    if matches!(&job.disposition,crate::models::ReplacementDisposition::Replace{target_asset_id,..} if target_asset_id==&asset.id)
                    {
                        store.complete_download(&job, &asset)?;
                    } else {
                        store.finish_download(&job, &asset)?;
                    }
                }
            }
        } else {
            store.save_asset(&asset)?;
        }
        acknowledge_publication(settings, &id)?;
    }
    // A crash may follow the last individual chapter acknowledgement.
    for job in store.list_retryable_jobs()? {
        if job.state == "interrupted" && job.chapter_ids.as_ref().is_some_and(|ids| !ids.is_empty())
        {
            chapters.insert(job.id);
        }
    }
    if !chapters.is_empty() {
        let assets = store.list_assets()?;
        for id in chapters {
            let Some(mut job) = store.get_job_if_exists(&id)? else {
                continue;
            };
            if job.state == "completed" {
                continue;
            }
            let Some(ids) = job.chapter_ids.as_ref().filter(|ids| !ids.is_empty()) else {
                continue;
            };
            let selected: Option<Vec<_>> = ids
                .iter()
                .map(|chapter| {
                    let mut matches = assets.iter().filter(|asset| {
                        let p = &asset.track.provenance;
                        p["chapter"]["jobId"] == id
                            && p["chapter"]["id"] == *chapter
                            && p["derivedFromAssetId"].is_string() == (job.output_profile == "mp3")
                    });
                    let first = matches.next()?;
                    matches.next().is_none().then_some(first)
                })
                .collect();
            let Some(selected) = selected else { continue };
            for asset in &selected {
                burrata_core::safe_copy::durable(Path::new(&asset.path), &asset.hash)?;
                store.add_asset_to_downloads(asset)?;
            }
            job.output_path = Some(selected[0].path.clone());
            job.state = "completed".into();
            job.progress = 100.0;
            job.error = None;
            store.finish_download(&job, selected[0])?;
        }
    }
    Ok(())
}

pub fn acknowledge_publication(settings: &Settings, job_id: &str) -> Result<(), String> {
    if job_id.is_empty()
        || !job_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Err("Invalid publication job identifier".into());
    }
    let directory = Path::new(&settings.music_directory)
        .join(".burrata-staging")
        .join(job_id);
    if !directory.try_exists().map_err(|e| e.to_string())? {
        return Ok(());
    }
    let path = directory.join("publication.json");
    if burrata_core::safe_copy::regular(&path)?.is_none() {
        return Ok(());
    }
    let seal = burrata_core::safe_copy::seal(&path).ok();
    let bytes = fs::read(&path).map_err(|e| e.to_string())?;
    let record: PublicationJournal =
        serde_json::from_slice(&bytes).map_err(|_| "Invalid publication journal")?;
    if record.job_id != job_id {
        return Err("Publication identity changed".into());
    }
    let digest = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(&bytes));
    burrata_core::safe_copy::remove_staging_entry(&path, seal.as_ref(), &digest)?;
    let _ = fs::remove_dir(&directory);
    Ok(())
}

async fn transcode(
    input: &Path,
    output: &Path,
    settings: &Settings,
    mp3: bool,
) -> Result<(), String> {
    let mut command = Command::new(crate::tools::executable(&settings.ffmpeg_path, "ffmpeg"));
    crate::tools::configure_no_console_tokio(&mut command);
    command
        .kill_on_drop(true)
        .args([
            "-nostdin",
            "-v",
            "error",
            "-n",
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            crate::tools::INPUT_FORMATS,
            "-i",
        ])
        .arg(input)
        .args(["-map", "0:a:0", "-vn", "-map_metadata", "-1"]);
    if mp3 {
        command.args(["-c:a", "libmp3lame", "-b:a", "320k"]);
    } else {
        command.args(["-c:a", "copy"]);
    }
    let output = tokio::time::timeout(Duration::from_secs(600), command.arg(output).output())
        .await
        .map_err(|_| "Audio processing timed out".to_string())?
        .map_err(|e| format!("Cannot run FFmpeg: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "Audio processing failed: {}",
            String::from_utf8_lossy(&output.stderr)
                .chars()
                .take(1000)
                .collect::<String>()
        ));
    }
    Ok(())
}

pub async fn finalize_download(
    path: &Path,
    track: &Track,
    candidate: &Candidate,
    settings: &Settings,
    profile: &str,
    job_id: &str,
    analyzer: &Arc<dyn KeyAnalyzer>,
) -> Result<LocalAsset, String> {
    finalize_download_with_layout(
        path,
        track,
        candidate,
        settings,
        profile,
        job_id,
        settings.download_layout,
        None,
        analyzer,
    )
    .await
}

pub async fn finalize_download_with_layout(
    path: &Path,
    track: &Track,
    candidate: &Candidate,
    settings: &Settings,
    profile: &str,
    job_id: &str,
    layout: DownloadLayout,
    playlist: Option<&DownloadPlaylistContext>,
    analyzer: &Arc<dyn KeyAnalyzer>,
) -> Result<LocalAsset, String> {
    finalize_download_inner(
        path, track, candidate, settings, profile, job_id, None, layout, playlist, None, analyzer,
    )
    .await
}

pub async fn finalize_download_with_diagnostic(
    path: &Path,
    track: &Track,
    candidate: &Candidate,
    settings: &Settings,
    profile: &str,
    job_id: &str,
    failure_stage: &mut &'static str,
    analyzer: &Arc<dyn KeyAnalyzer>,
) -> Result<LocalAsset, String> {
    finalize_download_inner(
        path,
        track,
        candidate,
        settings,
        profile,
        job_id,
        Some(failure_stage),
        settings.download_layout,
        None,
        None,
        analyzer,
    )
    .await
}

fn set_finalize_diagnostic_stage(
    failure_stage: &mut Option<&mut &'static str>,
    stage: &'static str,
) {
    if let Some(failure_stage) = failure_stage.as_mut() {
        **failure_stage = stage;
    }
}

pub async fn finalize_download_with_lyrics(
    path: &Path,
    track: &Track,
    candidate: &Candidate,
    settings: &Settings,
    profile: &str,
    job_id: &str,
    layout: DownloadLayout,
    playlist: Option<&DownloadPlaylistContext>,
    store: &crate::Store,
    analyzer: &Arc<dyn KeyAnalyzer>,
) -> Result<LocalAsset, String> {
    store.pin_download_policy(job_id)?;
    let lyrics = if settings.embed_lyrics_on_download {
        Box::pin(crate::lyrics_discovery::for_download(store, track)).await
    } else {
        None
    };
    finalize_download_inner(
        path,
        track,
        candidate,
        settings,
        profile,
        job_id,
        None,
        layout,
        playlist,
        lyrics.as_ref(),
        analyzer,
    )
    .await
}

async fn finalize_download_inner(
    path: &Path,
    track: &Track,
    candidate: &Candidate,
    settings: &Settings,
    profile: &str,
    job_id: &str,
    mut failure_stage: Option<&mut &'static str>,
    layout: DownloadLayout,
    playlist: Option<&DownloadPlaylistContext>,
    lyrics: Option<&crate::lyrics::LyricsResponse>,
    analyzer: &Arc<dyn KeyAnalyzer>,
) -> Result<LocalAsset, String> {
    set_finalize_diagnostic_stage(&mut failure_stage, "finalize_validate_profile");
    if !matches!(profile, "source" | "mp3") {
        return Err("Unknown output profile".into());
    }
    set_finalize_diagnostic_stage(&mut failure_stage, "finalize_probe_source");
    let original = probe(path, settings).await?;
    set_finalize_diagnostic_stage(&mut failure_stage, "finalize_duration_gate");
    if let Some(expected) = candidate.duration_seconds {
        if expected.is_finite()
            && expected > 0.0
            && (original.duration - expected).abs() > (expected * 0.03).max(10.0)
        {
            return Err(
                "Downloaded duration differs from the inspected source; review before publishing"
                    .into(),
            );
        }
    }
    let mut source_track = track.clone();
    if (track.provider == "slskd" || candidate.provider == "slskd")
        && track.provenance["aiMatched"] != true
    {
        let source_path = path.to_path_buf();
        let original_track = source_track.clone();
        let duration = Some(original.duration);
        source_track = tokio::task::spawn_blocking(move || {
            merge_embedded_tags_from_path(&original_track, &source_path, duration)
        })
        .await
        .map_err(|error| format!("Source tag worker failed: {error}"))?;
    }
    if source_track.artwork_url.is_none() {
        source_track.artwork_url = candidate.artwork_url.clone();
        if source_track.artwork_url.is_some() {
            source_track.provenance["artworkSource"] = serde_json::json!("audio source thumbnail");
        }
    }
    if layout == DownloadLayout::LidarrJellyfin {
        if compilation_credit(&source_track) {
            source_track.album_artist = Some("Various Artists".into());
        } else if source_track
            .album_artist
            .as_deref()
            .is_none_or(|artist| artist.trim().is_empty())
            && !source_track.artist.trim().is_empty()
        {
            source_track.album_artist =
                crate::recording_identity::declared_credit_names(&source_track)
                    .and_then(|names| names.into_iter().next())
                    .or_else(|| Some(source_track.artist.clone()));
        }
    }
    set_finalize_diagnostic_stage(&mut failure_stage, "finalize_analysis");
    let tagged_track = analyze_missing_fields(path, &source_track, settings, false, analyzer).await;
    set_finalize_diagnostic_stage(&mut failure_stage, "finalize_staging_directory");
    let stage = staging(settings, job_id)?;
    set_finalize_diagnostic_stage(&mut failure_stage, "finalize_output_extension");
    let extension = published_audio_extension(&original.codec, path)?;
    let staged = stage.join(format!("tagged-{}.{}", uuid::Uuid::new_v4(), extension));
    let remux = path
        .extension()
        .and_then(|e| e.to_str())
        .is_none_or(|e| !e.eq_ignore_ascii_case(extension));
    let mut in_place = false;
    let result: Result<LocalAsset, String> = async {
        set_finalize_diagnostic_stage(&mut failure_stage, "finalize_remux");
        if remux {
            transcode(path, &staged, settings, false).await?;
        } else if path.starts_with(Path::new(&settings.music_directory).join(".burrata-staging"))
            // Soulseek sources are ticketed scratch/recovery copies: the purge proves the
            // published file is a different inode before retiring them, so they are copied.
            && track.provider != "slskd"
            && candidate.provider != "slskd"
            && !path.starts_with(crate::slskd::transfer_root(&settings.music_directory))
            && fs::rename(path, &staged).is_ok()
        {
            // The source already sits in staging on the library's filesystem and
            // nothing else needs it: tag it in place instead of keeping two copies.
            // A crash here costs only a staging file that is downloaded again.
            in_place = true;
        } else {
            tokio::fs::copy(path, &staged)
                .await
                .map_err(|e| format!("Cannot stage audio: {e}"))?;
        }
        set_finalize_diagnostic_stage(&mut failure_stage, "finalize_artwork");
        let fetched_cover = artwork(&source_track).await;
        let release_cover =
            if layout == DownloadLayout::LidarrJellyfin && verified_release_cover(&source_track) {
                fetched_cover
                    .as_ref()
                    .ok()
                    .and_then(Option::as_ref)
                    .filter(|bytes| artwork_extension(bytes).ok() == Some("jpg"))
                    .cloned()
            } else {
                None
            };
        let cover = optional_artwork_or_embedded_with_source(
            fetched_cover,
            &staged,
            Some(if in_place { staged.as_path() } else { path }),
        );
        let p = staged.clone();
        let t = tagged_track.clone();
        set_finalize_diagnostic_stage(&mut failure_stage, "finalize_tag");
        tokio::task::spawn_blocking(move || tag_media(&p, &t, cover))
            .await
            .map_err(|e| e.to_string())??;
        if let Some(document) = lyrics {
            if let Some(text) = crate::lyrics::embedding_text(document) {
                let path = staged.clone();
                tokio::task::spawn_blocking(move || merge_lyric_tag(&path, &text))
                    .await
                    .map_err(|e| e.to_string())??;
            }
        }
        set_finalize_diagnostic_stage(&mut failure_stage, "finalize_probe_output");
        let final_info = probe(&staged, settings).await?;
        if final_info.codec != original.codec
            || (final_info.duration - original.duration).abs() > 1.0
        {
            return Err("Tagging or remux unexpectedly changed audio".into());
        }
        let p = staged.clone();
        set_finalize_diagnostic_stage(&mut failure_stage, "finalize_hash");
        let hash = tokio::task::spawn_blocking(move || hash_file(&p))
            .await
            .map_err(|e| e.to_string())??;
        let mut tagged_track = tagged_track.clone();
        if let Some(provenance) = tagged_track.provenance.as_object_mut() {
            provenance.remove("derivedFromAssetId");
        }
        tagged_track.duration_seconds = Some(final_info.duration);
        let mut asset = LocalAsset {
            id: uuid::Uuid::new_v4().to_string(),
            recording_id: track.id.clone(),
            path: String::new(),
            hash,
            source_codec: original.codec,
            final_codec: final_info.codec,
            source_bitrate: original.bitrate,
            final_bitrate: final_info.bitrate,
            sample_rate: final_info.sample_rate,
            channels: final_info.channels,
            bit_depth: final_info.bit_depth,
            duration_seconds: Some(final_info.duration),
            size_bytes: final_info.size_bytes,
            bitrate_origin: final_info.bitrate_origin.clone(),
            processing: if remux {
                "remuxed; original audio codec preserved".into()
            } else {
                "original audio codec preserved".into()
            },
            track: tagged_track,
        };
        set_finalize_diagnostic_stage(&mut failure_stage, "finalize_publish");
        journaled_publish_with_layout(
            &staged,
            settings,
            job_id,
            &file_stem(&asset.track),
            extension,
            &mut asset,
            Some(candidate),
            layout,
            playlist,
        )?;
        if let Some(cover) = release_cover {
            let _ = publish_release_cover(&stage, Path::new(&asset.path), &cover);
        }
        Ok(asset)
    }
    .await;
    if result.is_err() && !stage.join("publication.json").try_exists().unwrap_or(true) {
        let _ = fs::remove_file(&staged);
    }
    let asset = result?;
    discard_published_source_copy(path, settings, job_id, &asset);
    if profile == "mp3" {
        set_finalize_diagnostic_stage(&mut failure_stage, "finalize_mp3_export");
        export_mp3(&asset, settings).await
    } else {
        Ok(asset)
    }
}

/// A transferred `source.<ext>` staged under `.burrata-staging/<job>/` is only an
/// input of finalize. Once the published copy exists with the recorded hash it is
/// a pure duplicate, so remove it (best effort) instead of leaving two copies.
fn discard_published_source_copy(
    source: &Path,
    settings: &Settings,
    job_id: &str,
    asset: &LocalAsset,
) {
    let Some(dir) = source.parent() else { return };
    let owned = Path::new(&settings.music_directory)
        .join(".burrata-staging")
        .join(job_id);
    let is_staged_source = dir == owned
        && source
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("source."));
    if !is_staged_source || Path::new(&asset.path) == source {
        return;
    }
    if !hash_file(Path::new(&asset.path)).is_ok_and(|h| h == asset.hash) {
        return;
    }
    // The source may already be gone (tagged in place); then only the folder is left.
    let _ = fs::remove_file(source);
    let _ = fs::remove_dir(dir);
}

/// Extract one selected chapter into a temporary audio file. The input is the
/// single acquired parent recording; this function never publishes the parent.
pub async fn split_chapter(
    path: &Path,
    chapter: &Chapter,
    settings: &Settings,
    _job_id: &str,
    index: usize,
) -> Result<PathBuf, String> {
    if !chapter.start_seconds.is_finite()
        || !chapter.end_seconds.is_finite()
        || chapter.start_seconds < 0.0
        || chapter.end_seconds <= chapter.start_seconds
    {
        return Err("Invalid chapter time range".into());
    }
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("m4a");
    let directory = path.parent().ok_or("Missing attempt directory")?;
    let target = directory.join(format!("chapter-{index}.{extension}"));
    if burrata_core::safe_copy::regular(&target)?.is_some() {
        return Err("Occupied chapter staging file".into());
    }
    let duration = chapter.end_seconds - chapter.start_seconds;
    let mut command = Command::new(crate::tools::executable(&settings.ffmpeg_path, "ffmpeg"));
    crate::tools::configure_no_console_tokio(&mut command);
    let output = command
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .args([
            "-nostdin",
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            crate::tools::INPUT_FORMATS,
            "-ss",
        ])
        .arg(chapter.start_seconds.to_string())
        .arg("-i")
        .arg(path)
        .args(["-t"])
        .arg(duration.to_string())
        .args(["-map", "0:a:0", "-vn", "-c:a", "copy", "-n"])
        .arg(&target)
        .output()
        .await
        .map_err(|e| format!("Cannot split chapter: {e}"))?;
    if !output.status.success() || !target.is_file() {
        return Err(format!(
            "FFmpeg could not split chapter: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(target)
}

/// Verify an archived asset before reuse; externally changed files require review.
pub async fn verify_asset(asset: &LocalAsset) -> Result<(), String> {
    let path = PathBuf::from(&asset.path);
    let expected = asset.hash.clone();
    tokio::task::spawn_blocking(move || {
        let actual = hash_file(&path).map_err(|e| format!("Archived audio is unavailable: {e}"))?;
        if actual != expected {
            return Err(
                "Archived audio changed outside Burrata; review or reimport it before reuse".into(),
            );
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

pub const ANALYSIS_VERSION: &str = "burrata-media-analysis-v3-percussion-suppressed-key-tempo-grid";

#[derive(serde::Serialize, serde::Deserialize)]
struct RetagJournal {
    id: String,
    previous_hash: String,
    temporary_path: String,
    asset: LocalAsset,
}

pub fn embedded_artwork(path: &Path) -> Option<Vec<u8>> {
    let tagged = Probe::open(path)
        .ok()?
        .guess_file_type()
        .ok()?
        .read()
        .ok()?;
    first_picture(&tagged)
}

/// The same from an already open document (an Android granted-folder file has no path, only a descriptor).
pub fn embedded_artwork_from_reader<R: std::io::Read + std::io::Seek>(
    reader: R,
) -> Option<Vec<u8>> {
    let tagged = Probe::new(std::io::BufReader::new(reader))
        .guess_file_type()
        .ok()?
        .read()
        .ok()?;
    first_picture(&tagged)
}

fn first_picture(tagged: &lofty::file::TaggedFile) -> Option<Vec<u8>> {
    tagged
        .tags()
        .iter()
        .flat_map(|tag| tag.pictures())
        .find(|picture| picture.pic_type() == PictureType::CoverFront)
        .or_else(|| tagged.tags().iter().flat_map(|tag| tag.pictures()).next())
        .map(|picture| picture.data().to_vec())
}

/// Return cover bytes only for a registered asset whose stored file still
/// matches its recorded hash and is a regular, non-symlink file.
pub async fn embedded_artwork_for_asset(asset: &LocalAsset) -> Result<Option<Vec<u8>>, String> {
    let path = PathBuf::from(&asset.path);
    if !path.is_absolute()
        || fs::symlink_metadata(&path)
            .map_err(|e| format!("Cannot inspect registered audio path: {e}"))?
            .file_type()
            .is_symlink()
    {
        return Err("Registered audio path must be an absolute non-symlink file".into());
    }
    let canonical = fs::canonicalize(&path).map_err(|e| e.to_string())?;
    if canonical != path || !canonical.is_file() {
        return Err("Registered audio path is not a regular canonical file".into());
    }
    verify_asset(asset).await?;
    let Some(bytes) = embedded_artwork(&canonical) else {
        return Ok(None);
    };
    if bytes.len() > 8 * 1024 * 1024 {
        return Err("Embedded artwork exceeds 8 MB".into());
    }
    artwork_extension(&bytes)?;
    Ok(Some(bytes))
}

fn write_retag_journal(directory: &Path, journal: &RetagJournal) -> Result<PathBuf, String> {
    fs::create_dir_all(directory).map_err(|e| format!("Cannot create analysis journal: {e}"))?;
    let temporary = directory.join(format!("{}.json.tmp", journal.id));
    let path = directory.join(format!("{}.json", journal.id));
    let bytes = serde_json::to_vec(journal).map_err(|e| e.to_string())?;
    let mut file =
        File::create(&temporary).map_err(|e| format!("Cannot create analysis journal: {e}"))?;
    file.write_all(&bytes)
        .and_then(|_| file.sync_all())
        .map_err(|e| format!("Cannot flush analysis journal: {e}"))?;
    drop(file);
    fs::rename(&temporary, &path).map_err(|e| format!("Cannot publish analysis journal: {e}"))?;
    #[cfg(unix)]
    File::open(directory)
        .and_then(|directory| directory.sync_all())
        .map_err(|e| format!("Cannot flush analysis journal directory: {e}"))?;
    Ok(path)
}

/// Analyze missing tempo/key fields and atomically retag a registered asset in
/// place. The path remains unchanged. A committed journal lets startup finish
/// the operation if the process exits after file replacement but before SQLite
/// records the new content hash.
pub async fn analyze_and_retag_asset(
    asset: &LocalAsset,
    settings: &Settings,
    analyzer: &Arc<dyn KeyAnalyzer>,
) -> Result<LocalAsset, String> {
    analyze_and_retag_asset_with_force(asset, settings, false, analyzer).await
}

pub async fn analyze_and_retag_asset_with_force(
    asset: &LocalAsset,
    settings: &Settings,
    force: bool,
    analyzer: &Arc<dyn KeyAnalyzer>,
) -> Result<LocalAsset, String> {
    let guard = lock_asset_retag(&asset.id).await;
    analyze_locked_asset(&guard, asset, settings, force, analyzer).await
}

pub async fn analyze_locked_asset(
    _guard: &OwnedMutexGuard<()>,
    asset: &LocalAsset,
    settings: &Settings,
    force: bool,
    analyzer: &Arc<dyn KeyAnalyzer>,
) -> Result<LocalAsset, String> {
    if asset.processing == "external-readonly" {
        return Err("External audio is indexed read-only; copy it into the managed library before retagging".into());
    }
    if asset.track.id != asset.recording_id {
        return Err("Asset recording identity does not match its selected metadata".into());
    }
    if settings.music_directory.trim().is_empty() {
        return Err("Choose a music directory before analyzing library audio".into());
    }
    let target = PathBuf::from(&asset.path);
    if !target.is_absolute()
        || fs::symlink_metadata(&target)
            .map_err(|e| e.to_string())?
            .file_type()
            .is_symlink()
    {
        return Err("Analysis requires an existing, non-symlink audio file".into());
    }
    let library = fs::canonicalize(&settings.music_directory).map_err(|e| e.to_string())?;
    let canonical_target = fs::canonicalize(&target).map_err(|e| e.to_string())?;
    if canonical_target != target || !canonical_target.starts_with(&library) {
        return Err("Analysis requires an audio file inside the configured music directory".into());
    }
    if hash_file(&target)? != asset.hash {
        return Err(
            "Archived audio changed outside Burrata; analysis and retagging were refused".into(),
        );
    }
    let parent = target
        .parent()
        .ok_or("Audio file has no parent directory")?;
    let extension = target
        .extension()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .ok_or("Audio file needs a supported extension to retag")?;
    let temporary = parent.join(format!(
        ".burrata-retag-{}.{}",
        uuid::Uuid::new_v4(),
        extension
    ));
    let result = async {
        if hash_file(&target)? != asset.hash {
            return Err("Archived audio changed while analysis was starting".into());
        }
        // Analysis reads the original; the scratch copy only exists for the
        // short tagging step, not for the whole (slow) analysis.
        let track = analyze_missing_fields(&target, &asset.track, settings, force, analyzer).await;
        let cover = embedded_artwork(&target);
        let cover = match cover {
            Some(bytes) => Some(bytes),
            None => artwork(&track).await?,
        };
        tokio::fs::copy(&target, &temporary)
            .await
            .map_err(|e| format!("Cannot stage audio for analysis: {e}"))?;
        if hash_file(&temporary)? != asset.hash || hash_file(&target)? != asset.hash {
            return Err("Archived audio changed while analysis was starting".into());
        }
        let path_for_tagging = temporary.clone();
        let track_for_tagging = track.clone();
        tokio::task::spawn_blocking(move || {
            tag_media(&path_for_tagging, &track_for_tagging, cover)
        })
        .await
        .map_err(|e| e.to_string())??;

        let original_info = probe(&target, settings).await?;
        let tagged_info = probe(&temporary, settings).await?;
        if original_info.codec != tagged_info.codec
            || (original_info.duration - tagged_info.duration).abs() > 0.05
        {
            return Err("Retagging unexpectedly changed the audio codec or duration".into());
        }
        let new_hash = hash_file(&temporary)?;
        if new_hash == asset.hash {
            let mut updated = asset.clone();
            updated.track = track;
            if !updated.track.provenance.is_object() {
                updated.track.provenance = serde_json::json!({});
            }
            updated
                .track
                .provenance
                .as_object_mut()
                .expect("object was initialized")
                .remove("retagJournalId");
            updated.track.local_path = Some(asset.path.clone());
            let _ = fs::remove_file(&temporary);
            return Ok(updated);
        }
        if hash_file(&target)? != asset.hash {
            return Err("Archived audio changed during analysis; replacement was refused".into());
        }
        let mut updated = asset.clone();
        updated.hash = new_hash;
        updated.track = track;
        updated.track.local_path = Some(asset.path.clone());
        updated.final_codec = tagged_info.codec;
        updated.final_bitrate = tagged_info.bitrate;

        let id = uuid::Uuid::new_v4().to_string();
        if !updated.track.provenance.is_object() {
            updated.track.provenance = serde_json::json!({});
        }
        updated.track.provenance["retagJournalId"] = serde_json::Value::String(id.clone());
        let journal_directory = Path::new(&settings.music_directory)
            .join(".burrata-staging")
            .join("analysis");
        let journal = RetagJournal {
            id,
            previous_hash: asset.hash.clone(),
            temporary_path: temporary.to_string_lossy().into_owned(),
            asset: updated.clone(),
        };
        write_retag_journal(&journal_directory, &journal)?;
        commit_staged_replacement(&temporary, &target, |from, to| fs::rename(from, to))?;
        #[cfg(unix)]
        File::open(parent)
            .and_then(|directory| directory.sync_all())
            .map_err(|e| {
                format!("Audio was retagged but directory flush failed; recovery required: {e}")
            })?;
        Ok(updated)
    }
    .await;
    // On success the temporary was renamed over the target (or removed), so
    // this only ever removes a scratch copy left by a failure.
    let _ = fs::remove_file(&temporary);
    result
}

/// Complete durable retags after a crash. Returned journal ids must be
/// acknowledged only after the storage transaction records the new asset hash.
pub fn recover_retag_journals(settings: &Settings) -> Result<Vec<(String, LocalAsset)>, String> {
    if settings.music_directory.trim().is_empty() {
        return Ok(Vec::new());
    }
    let directory = Path::new(&settings.music_directory)
        .join(".burrata-staging")
        .join("analysis");
    if !directory.exists() {
        return Ok(Vec::new());
    }
    let mut recovered = Vec::new();
    for entry in fs::read_dir(&directory).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        if !entry.file_type().map_err(|e| e.to_string())?.is_file()
            || entry.path().extension().and_then(|value| value.to_str()) != Some("json")
        {
            continue;
        }
        let bytes = fs::read(entry.path()).map_err(|e| e.to_string())?;
        if bytes.len() > 2 * 1024 * 1024 {
            return Err("Analysis journal exceeds allowed size".into());
        }
        let journal: RetagJournal = serde_json::from_slice(&bytes)
            .map_err(|e| format!("Invalid analysis journal {}: {e}", entry.path().display()))?;
        if !journal
            .id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
            || entry.file_name().to_string_lossy() != format!("{}.json", journal.id)
            || journal.asset.path.is_empty()
            || !Path::new(&journal.asset.path).is_absolute()
            || journal.asset.track.local_path.as_deref() != Some(journal.asset.path.as_str())
        {
            return Err("Analysis journal has invalid asset identity".into());
        }
        let target = Path::new(&journal.asset.path);
        let temporary = Path::new(&journal.temporary_path);
        let temporary_name = temporary
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if temporary.parent() != target.parent()
            || temporary.extension() != target.extension()
            || !(temporary_name.starts_with(".burrata-retag-")
                || temporary_name.starts_with(".burrata-autotag-"))
            || journal.asset.track.id != journal.asset.recording_id
            || journal.asset.hash.len() != 64
            || !journal
                .asset
                .hash
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
            || journal.previous_hash.len() != 64
            || !journal
                .previous_hash
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
        {
            return Err("Analysis journal has an invalid temporary path".into());
        }
        let library = fs::canonicalize(&settings.music_directory).map_err(|e| e.to_string())?;
        let target_parent = target
            .parent()
            .ok_or("Analysis journal target has no parent")?;
        let canonical_parent = fs::canonicalize(target_parent).map_err(|e| e.to_string())?;
        if !canonical_parent.starts_with(&library)
            || (target.exists()
                && fs::symlink_metadata(target)
                    .map_err(|e| e.to_string())?
                    .file_type()
                    .is_symlink())
        {
            return Err(
                "Analysis journal points outside the music directory or to a symlink".into(),
            );
        }
        let target_hash = if target.exists() {
            Some(hash_file(target)?)
        } else {
            None
        };
        if target.exists()
            && fs::symlink_metadata(target)
                .map_err(|e| e.to_string())?
                .file_type()
                .is_symlink()
        {
            return Err("Analysis journal target became a symlink; review required".into());
        }
        if temporary.exists()
            && fs::symlink_metadata(temporary)
                .map_err(|e| e.to_string())?
                .file_type()
                .is_symlink()
        {
            return Err("Analysis journal temporary file became a symlink; review required".into());
        }
        let temporary_hash = if temporary.exists() {
            Some(hash_file(temporary)?)
        } else {
            None
        };
        if target_hash.as_deref() == Some(journal.asset.hash.as_str()) {
            recovered.push((journal.id, journal.asset));
        } else if temporary_hash.as_deref() == Some(journal.asset.hash.as_str())
            && (target_hash.as_deref() == Some(journal.previous_hash.as_str())
                || target_hash.is_none())
        {
            fs::rename(temporary, target)
                .map_err(|e| format!("Cannot recover atomic retag: {e}"))?;
            recovered.push((journal.id, journal.asset));
        } else if target_hash.as_deref() == Some(journal.previous_hash.as_str()) {
            // Crash before the rename: the original is intact. Drop the partial
            // scratch copy (if any) and the journal instead of leaving both.
            if temporary_hash.is_some() {
                fs::remove_file(temporary).map_err(|e| e.to_string())?;
            }
            fs::remove_file(entry.path()).map_err(|e| e.to_string())?;
        } else {
            return Err(format!(
                "Retag recovery found externally changed or missing audio; review required: {}",
                target.display()
            ));
        }
    }
    Ok(recovered)
}

pub fn acknowledge_retag_journal(settings: &Settings, journal_id: &str) -> Result<(), String> {
    if journal_id.is_empty()
        || !journal_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Err("Invalid analysis journal identifier".into());
    }
    let path = Path::new(&settings.music_directory)
        .join(".burrata-staging")
        .join("analysis")
        .join(format!("{journal_id}.json"));
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("Cannot acknowledge analysis journal: {error}")),
    }
}

fn export_processing(codec: &str, source: &str) -> String {
    if codec == "mp3" {
        format!(
            "MP3 compatibility copy; original encoding and bitrate preserved without re-encoding; source preserved at {source}"
        )
    } else if matches!(codec, "flac" | "alac") || codec.starts_with("pcm_") {
        format!(
            "MP3 320 kbps CBR derivative encoded from {codec} for compatibility; source preserved at {source}"
        )
    } else {
        format!(
            "Lossy {codec} source transcoded to MP3 320 kbps CBR for compatibility; audio quality is not upgraded; source preserved at {source}"
        )
    }
}

pub async fn export_mp3(asset: &LocalAsset, settings: &Settings) -> Result<LocalAsset, String> {
    export_mp3_with_layout(asset, settings, settings.download_layout, None).await
}

pub async fn export_mp3_with_layout(
    asset: &LocalAsset,
    settings: &Settings,
    layout: DownloadLayout,
    playlist: Option<&DownloadPlaylistContext>,
) -> Result<LocalAsset, String> {
    export_for_download(asset, settings, layout, playlist, None).await
}

pub(crate) async fn export_for_download(
    asset: &LocalAsset,
    settings: &Settings,
    layout: DownloadLayout,
    playlist: Option<&DownloadPlaylistContext>,
    job: Option<&str>,
) -> Result<LocalAsset, String> {
    verify_asset(asset).await?;
    let original = probe(Path::new(&asset.path), settings).await?;
    let id = uuid::Uuid::new_v4().to_string();
    let stage = staging(settings, &id)?;
    let output = stage.join("export.mp3");
    let result: Result<LocalAsset, String> = async {
        if original.codec == "mp3" {
            tokio::fs::copy(&asset.path, &output)
                .await
                .map_err(|e| format!("Cannot stage MP3 compatibility copy: {e}"))?;
        } else {
            transcode(Path::new(&asset.path), &output, settings, true).await?;
        }
        let cover = optional_artwork_or_embedded_with_source(
            artwork(&asset.track).await,
            &output,
            Some(Path::new(&asset.path)),
        );
        let p = output.clone();
        let t = asset.track.clone();
        let source = asset.path.clone();
        tokio::task::spawn_blocking(move || {
            tag_media(&p, &t, cover)?;
            if let Ok(tagged) = Probe::open(source)
                .and_then(|p| Ok(p.guess_file_type()?))
                .and_then(|p| p.read())
            {
                if let Some(text) = tagged
                    .tags()
                    .iter()
                    .find_map(|tag| tag.get_string(&ItemKey::Lyrics))
                {
                    merge_lyric_tag(&p, text)?;
                }
            }
            Ok::<(), String>(())
        })
        .await
        .map_err(|e| e.to_string())??;
        let info = probe(&output, settings).await?;
        if info.codec != "mp3" {
            return Err("Compatibility export is not MP3".into());
        }
        if let Some(duration) = asset.track.duration_seconds {
            if (info.duration - duration).abs() > 1.0 {
                return Err("MP3 export unexpectedly changed audio duration".into());
            }
        }
        let p = output.clone();
        let hash = tokio::task::spawn_blocking(move || hash_file(&p))
            .await
            .map_err(|e| e.to_string())??;
        let mut track = asset.track.clone();
        if !track.provenance.is_object() {
            track.provenance = serde_json::json!({});
        }
        track.provenance["derivedFromAssetId"] = serde_json::json!(asset.id);
        track.provenance["exportJobId"] = serde_json::json!(job);
        let mut exported = LocalAsset {
            id: id.clone(),
            recording_id: asset.recording_id.clone(),
            path: String::new(),
            hash,
            source_codec: original.codec.clone(),
            final_codec: info.codec,
            source_bitrate: original.bitrate,
            final_bitrate: info.bitrate,
            sample_rate: info.sample_rate,
            channels: info.channels,
            bit_depth: info.bit_depth,
            duration_seconds: Some(info.duration),
            size_bytes: info.size_bytes,
            bitrate_origin: info.bitrate_origin.clone(),
            processing: export_processing(&original.codec, &asset.path),
            track,
        };
        journaled_publish_with_layout(
            &output,
            settings,
            &id,
            &format!("{} [MP3 export]", file_stem(&asset.track)),
            "mp3",
            &mut exported,
            None,
            layout,
            playlist,
        )?;
        Ok(exported)
    }
    .await;
    if result.is_err() && !stage.join("publication.json").try_exists().unwrap_or(true) {
        let _ = fs::remove_file(output);
    }
    result
}

fn apply_local_library_tags(track: &mut Track, tag: Option<&Tag>) {
    let Some(tag) = tag else {
        return;
    };
    track.album_artist = tag
        .get_string(&ItemKey::AlbumArtist)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned);
    track.track_number = tag.track().filter(|v| *v > 0);
    track.track_total = tag.track_total().filter(|v| *v > 0);
    track.disc_number = tag.disk().filter(|v| *v > 0);
    track.disc_total = tag.disk_total().filter(|v| *v > 0);
    let mut ids = serde_json::Map::new();
    for (name, key) in [
        ("musicbrainzReleaseId", ItemKey::MusicBrainzReleaseId),
        (
            "musicbrainzReleaseGroupId",
            ItemKey::MusicBrainzReleaseGroupId,
        ),
        ("musicbrainzArtistId", ItemKey::MusicBrainzArtistId),
        (
            "musicbrainzReleaseArtistId",
            ItemKey::MusicBrainzReleaseArtistId,
        ),
        ("musicbrainzRecordingId", ItemKey::MusicBrainzRecordingId),
    ] {
        let values = tag.get_strings(&key).map(str::trim).collect::<Vec<_>>();
        if !values.is_empty()
            && values
                .iter()
                .all(|v| crate::spotify_mb_crosswalk::valid_mbid(v))
        {
            let unique = values
                .into_iter()
                .map(str::to_ascii_lowercase)
                .collect::<std::collections::BTreeSet<_>>();
            if unique.len() == 1 {
                ids.insert(
                    name.into(),
                    serde_json::Value::String(unique.first().unwrap().clone()),
                );
            }
        }
    }
    if !ids.is_empty() {
        if !track.provenance.is_object() {
            track.provenance = serde_json::json!({});
        }
        track.provenance["embeddedIdentifiers"] = serde_json::Value::Object(ids);
    }
    if let Some(work) = local_classical_tags(tag) {
        if !track.provenance.is_object() {
            track.provenance = serde_json::json!({});
        }
        track.provenance["embeddedClassical"] = work;
    }
}

/// These are display tags supplied by the owner of the file. They never
/// establish a MusicBrainz identity or replace recording-level metadata.
fn local_classical_tags(tag: &Tag) -> Option<serde_json::Value> {
    let bounded = |value: &str| {
        let value = value.trim();
        (!value.is_empty() && value.len() <= 512 && !value.chars().any(char::is_control))
            .then(|| value.to_owned())
    };
    let unique = |keys: &[ItemKey]| {
        let mut values = keys
            .iter()
            .flat_map(|key| tag.get_strings(key))
            .filter_map(bounded);
        let first = values.next()?;
        values.all(|value| value == first).then_some(first)
    };
    let work = unique(&[ItemKey::Work, ItemKey::Unknown("WORK".into())])?;
    let movement = unique(&[ItemKey::Movement, ItemKey::Unknown("MOVEMENTNAME".into())]);
    let ordinal = |value: &str| {
        value
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|number| (1..=512).contains(number))
    };
    let number = unique(&[
        ItemKey::MovementNumber,
        ItemKey::Unknown("MOVEMENTNUMBER".into()),
    ]);
    let (movement_number, inline_total) = match number.as_deref() {
        Some(value) if value.contains('/') => {
            let (index, total) = value.split_once('/')?;
            (ordinal(index), ordinal(total))
        }
        Some(value) => (ordinal(value), None),
        None => (None, None),
    };
    let explicit_total = unique(&[
        ItemKey::MovementTotal,
        ItemKey::Unknown("MOVEMENTTOTAL".into()),
    ])
    .as_deref()
    .and_then(ordinal);
    let movement_total = match (explicit_total, inline_total) {
        (Some(explicit), Some(inline)) if explicit != inline => None,
        (explicit, inline) => explicit.or(inline),
    };
    let (movement_number, movement_total) = if movement_number
        .zip(movement_total)
        .is_some_and(|(number, total)| number > total)
    {
        (None, None)
    } else {
        (movement_number, movement_total)
    };
    let mut composers = Vec::new();
    for name in tag
        .get_strings(&ItemKey::Composer)
        .filter_map(bounded)
        .take(16)
    {
        if !composers.contains(&name) {
            composers.push(name);
        }
    }
    let work_id = unique(&[ItemKey::MusicBrainzWorkId])
        .filter(|id| crate::spotify_mb_crosswalk::valid_mbid(id))
        .map(|id| id.to_ascii_lowercase());
    Some(serde_json::json!({
        "version": 1, "work": work, "workId": work_id, "movement": movement,
        "movementNumber": movement_number, "movementTotal": movement_total, "composers": composers,
    }))
}

pub async fn inspect_local_file(path: &Path, settings: &Settings) -> Result<Track, String> {
    inspect_local_file_with_hash(path, settings, None).await
}

/// Reuse the digest when the caller has already hashed the sealed input.
pub async fn inspect_local_file_with_hash(
    path: &Path,
    settings: &Settings,
    hash: Option<String>,
) -> Result<Track, String> {
    let info = probe(path, settings).await?;
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let file = Probe::open(&path)
            .map_err(|e| e.to_string())?
            .guess_file_type()
            .map_err(|e| e.to_string())?
            .read()
            .map_err(|e| e.to_string())?;
        let hash = match hash {
            Some(hash) => hash,
            None => hash_file(&path)?,
        };
        Ok(local_track(&path, hash, info, &file))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Inspect an open document that has no readable path (a file of a granted Android folder). `child_input` is
/// the `fd:N` input the already-inherited descriptor has in ffprobe; tags are read from a duplicate of the
/// descriptor, so nothing re-opens the document by path.
pub async fn inspect_local_document(
    document: &std::fs::File,
    child_input: &Path,
    hash: String,
    settings: &Settings,
) -> Result<Track, String> {
    use std::io::{BufReader, Seek, SeekFrom};
    let mut reader = document.try_clone().map_err(|e| e.to_string())?;
    // Duplicates share one file offset (and so does the child): every reader starts from the beginning.
    reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let info = probe(child_input, settings).await?;
    reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let name = child_input.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let file = Probe::new(BufReader::new(reader))
            .guess_file_type()
            .map_err(|e| e.to_string())?
            .read()
            .map_err(|e| e.to_string())?;
        Ok(local_track(&name, hash, info, &file))
    })
    .await
    .map_err(|e| e.to_string())?
}

fn local_track(
    path: &Path,
    hash: String,
    info: MediaInfo,
    file: &lofty::file::TaggedFile,
) -> Track {
    let tag = file.primary_tag().or_else(|| file.first_tag());
    let text = |key: ItemKey| tag.and_then(|t| t.get_string(&key)).map(str::to_owned);
    let (release_date, recording_date) = local_date_fields(
        text(ItemKey::ReleaseDate),
        text(ItemKey::RecordingDate),
        date_kind_marker(text(ItemKey::Comment)).as_deref(),
    );
    let mut track = Track {
        id: format!("local:{hash}"),
        provider: "local".into(),
        provider_id: path.to_string_lossy().into(),
        source_url: String::new(),
        artist: tag
            .and_then(|t| t.artist())
            .map(|s| s.into_owned())
            .unwrap_or_default(),
        title: tag
            .and_then(|t| t.title())
            .map(|s| s.into_owned())
            .unwrap_or_else(|| {
                path.file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into()
            }),
        album: tag.and_then(|t| t.album()).map(|s| s.into_owned()),
        genre: tag.and_then(|t| t.genre()).map(|s| s.into_owned()),
        label: text(ItemKey::Label),
        bpm: text(ItemKey::Bpm)
            .or_else(|| text(ItemKey::Unknown("BPM".into())))
            .or_else(|| text(ItemKey::IntegerBpm))
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|bpm| bpm.is_finite() && *bpm > 0.0 && *bpm <= 1000.0),
        key: text(ItemKey::InitialKey),
        release_date,
        recording_date,
        isrc: text(ItemKey::Isrc),
        catalog_number: text(ItemKey::CatalogNumber),
        duration_seconds: Some(info.duration),
        local_path: Some(path.to_string_lossy().into()),
        provenance: serde_json::json!({"source":"local file tags", "codec":info.codec, "bitrateKbps":info.bitrate}),
        ..Track::default()
    };
    apply_local_library_tags(&mut track, tag);
    track
}

fn local_date_fields(
    explicit_release_date: Option<String>,
    generic_date: Option<String>,
    burrata_date_kind: Option<&str>,
) -> (Option<String>, Option<String>) {
    match burrata_date_kind {
        Some("recording") => (explicit_release_date, generic_date),
        Some("legacy") => (explicit_release_date.or(generic_date), None),
        _ => match explicit_release_date {
            Some(release) => (Some(release), generic_date),
            None => (generic_date, None),
        },
    }
}

pub async fn open_in_file_manager(path: &Path) -> Result<(), String> {
    let target = if path.is_dir() {
        path
    } else {
        path.parent().ok_or("File has no parent directory")?
    };
    #[cfg(target_os = "linux")]
    let mut command = Command::new("xdg-open");
    #[cfg(target_os = "macos")]
    let mut command = Command::new("open");
    #[cfg(target_os = "windows")]
    let mut command = Command::new("explorer.exe");
    // Android has no file-manager launcher reachable from here.
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = target;
        return Err("Opening a file manager is not supported on this platform".into());
    }
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    {
        command
            .arg(target)
            .spawn()
            .map_err(|e| format!("Cannot open file manager: {e}"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn failed_rename_keeps_original_and_staged_copy_is_removable() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("a.mp3");
        let staged = dir.path().join(".burrata-retag-x.mp3");
        fs::write(&target, b"original").unwrap();
        fs::write(&staged, b"retagged").unwrap();
        let error = commit_staged_replacement(&staged, &target, |_, _| {
            Err(std::io::Error::other("injected rename failure"))
        })
        .unwrap_err();
        assert!(error.contains("injected"));
        assert_eq!(fs::read(&target).unwrap(), b"original");
        fs::remove_file(&staged).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"original");
    }

    #[test]
    fn missing_staged_copy_fails_before_touching_original() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("a.mp3");
        fs::write(&target, b"original").unwrap();
        let mut renamed = false;
        let result = commit_staged_replacement(&dir.path().join("gone.mp3"), &target, |_, _| {
            renamed = true;
            Ok(())
        });
        assert!(result.is_err() && !renamed);
        assert_eq!(fs::read(&target).unwrap(), b"original");
    }

    #[test]
    fn successful_commit_replaces_target_and_leaves_no_staged_copy() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("a.mp3");
        let staged = dir.path().join(".burrata-retag-x.mp3");
        fs::write(&target, b"original").unwrap();
        fs::write(&staged, b"retagged").unwrap();
        commit_staged_replacement(&staged, &target, |f, t| fs::rename(f, t)).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"retagged");
        assert!(!staged.exists());
    }

    #[test]
    fn streamhash_requires_one_sha256_audio_stream_in_both_formats() {
        let digest = "ad".repeat(32);
        let old = format!("0,a,SHA256={digest}\n");
        let new = format!("#version: 2\n#hash: SHA256\n#media_type 0: audio\n#stream#, size, hash\n0,  8820, {digest}\n");
        for valid in [&old, &new] {
            assert_eq!(super::audio_packet_digest(valid), Some(digest.as_str()));
            assert_eq!(super::audio_packet_digest(&valid.repeat(2)), None);
            assert_eq!(
                super::audio_packet_digest(&valid.replace("SHA256", "MD5")),
                None
            );
            assert_eq!(
                super::audio_packet_digest(&valid.replace(&digest, "ab")),
                None
            );
        }
        assert_eq!(
            super::audio_packet_digest(&new.replace("audio", "video")),
            None
        );
        assert_eq!(super::audio_packet_digest(&new.replace("8820", "0")), None);
    }

    #[test]
    fn bandcamp_download_quality_requires_mp3_container_and_complete_runtime() {
        let mut info = MediaInfo {
            format_name: Some("mp3".into()),
            codec: "mp3".into(),
            bitrate: Some(128.0),
            bitrate_origin: Some("stream".into()),
            sample_rate: Some(44_100),
            channels: Some(2),
            bit_depth: None,
            duration: 120.0,
            size_bytes: Some(1_920_000),
        };
        assert_eq!(validate_bandcamp_stream_media(&info, 119.0).unwrap(), 128.0);
        assert!(validate_bandcamp_stream_media(&info, 123.0).is_err());
        info.format_name = Some("matroska,webm".into());
        assert!(validate_bandcamp_stream_media(&info, 120.0).is_err());
        info.format_name = Some("mp3".into());
        info.codec = "aac".into();
        assert!(validate_bandcamp_stream_media(&info, 120.0).is_err());
    }

    #[test]
    fn local_classical_tags_keep_work_and_movement_separate_from_recording_identity() {
        use super::*;
        let mut tag = Tag::new(TagType::VorbisComments);
        tag.insert_text(ItemKey::Work, "Violin Concerto, Op. 61".into());
        tag.insert_text(ItemKey::Movement, "II. Larghetto".into());
        tag.insert_text(ItemKey::MovementNumber, "2/3".into());
        tag.insert_text(ItemKey::Composer, "Ludwig van Beethoven".into());
        tag.insert_text(
            ItemKey::MusicBrainzWorkId,
            "AAAAAAAA-AAAA-4AAA-8AAA-AAAAAAAAAAAA".into(),
        );
        let mut track = Track {
            title: "File title".into(),
            ..Track::default()
        };
        apply_local_library_tags(&mut track, Some(&tag));
        assert_eq!(track.title, "File title");
        assert_eq!(
            track.provenance["embeddedClassical"]["work"],
            "Violin Concerto, Op. 61"
        );
        assert_eq!(
            track.provenance["embeddedClassical"]["movement"],
            "II. Larghetto"
        );
        assert_eq!(track.provenance["embeddedClassical"]["movementNumber"], 2);
        assert_eq!(track.provenance["embeddedClassical"]["movementTotal"], 3);
        assert_eq!(
            track.provenance["embeddedClassical"]["workId"],
            "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"
        );
        assert!(
            crate::recording_identity::RecordingIdentity::from_track(&track)
                .work_ids
                .is_empty()
        );

        tag.insert_text(ItemKey::MovementTotal, "4".into());
        assert!(local_classical_tags(&tag).unwrap()["movementTotal"].is_null());
        tag.push_unchecked(lofty::tag::TagItem::new(
            ItemKey::Work,
            lofty::tag::ItemValue::Text("Another work".into()),
        ));
        assert!(local_classical_tags(&tag).is_none());
    }

    #[test]
    fn local_library_tags_preserve_album_order_and_only_unambiguous_release_ids() {
        use super::*;
        let mut tag = Tag::new(TagType::VorbisComments);
        tag.insert_text(ItemKey::AlbumArtist, "Album Artist".into());
        tag.set_track(2);
        tag.set_track_total(12);
        tag.set_disk(1);
        tag.set_disk_total(2);
        tag.insert_text(
            ItemKey::MusicBrainzReleaseId,
            "AAAAAAAA-AAAA-4AAA-8AAA-AAAAAAAAAAAA".into(),
        );
        tag.insert_text(ItemKey::MusicBrainzRecordingId, "not-a-release-id".into());
        let mut track = Track::default();
        apply_local_library_tags(&mut track, Some(&tag));
        assert_eq!(track.album_artist.as_deref(), Some("Album Artist"));
        assert_eq!(
            (
                track.track_number,
                track.track_total,
                track.disc_number,
                track.disc_total
            ),
            (Some(2), Some(12), Some(1), Some(2))
        );
        assert_eq!(
            track.provenance["embeddedIdentifiers"]["musicbrainzReleaseId"],
            "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"
        );
        assert!(track.provenance["embeddedIdentifiers"]
            .get("musicbrainzRecordingId")
            .is_none());
        tag.push_unchecked(lofty::tag::TagItem::new(
            ItemKey::MusicBrainzReleaseId,
            lofty::tag::ItemValue::Text("bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb".into()),
        ));
        let mut multiple = Track::default();
        apply_local_library_tags(&mut multiple, Some(&tag));
        assert!(multiple.provenance.get("embeddedIdentifiers").is_none());
    }
    #[test]
    fn folder_file_tags_enrich_only_the_actual_source_and_preserve_manual_fields() {
        use super::*;
        let mut tag = Tag::new(TagType::VorbisComments);
        tag.set_title("Agitations tropicales (version acoustique)".into());
        tag.set_artist("L’Impératrice".into());
        tag.set_album("Odyssée (version acoustique)".into());
        tag.insert_text(ItemKey::AlbumArtist, "L’Impératrice".into());
        tag.insert_text(ItemKey::TrackNumber, "2".into());
        tag.insert_text(ItemKey::TrackTotal, "6".into());
        let track = Track {
            provider: "slskd".into(),
            title: "L’Impératrice - Agitations tropicales 02".into(),
            provenance: serde_json::json!({"sourceKind":"soulseekFolder","identity":"unverified peer filename"}),
            ..Track::default()
        };
        let merged = merge_soulseek_file_tags(&track, &tag);
        assert_eq!(merged.title, "Agitations tropicales (version acoustique)");
        assert_eq!(merged.artist, "L’Impératrice");
        assert_eq!(
            merged.album.as_deref(),
            Some("Odyssée (version acoustique)")
        );
        assert_eq!(merged.track_number, Some(2));
        assert_eq!(merged.track_total, Some(6));
        assert_eq!(merged.provenance["identity"], "unverified peer filename");
        assert_eq!(
            merged.provenance["embeddedSourceTags"]["identity"],
            "unverified source file tags"
        );
        let mut manual = track.clone();
        manual.provenance["manualFields"] =
            serde_json::json!({"title":true,"artist":true,"album":true,"trackNumber":true});
        let protected = merge_soulseek_file_tags(&manual, &tag);
        assert_eq!(protected.title, manual.title);
        assert!(protected.artist.is_empty());
        assert!(protected.album.is_none());
        assert!(protected.track_number.is_none());
        let catalog = Track {
            provider: "catalog".into(),
            ..track.clone()
        };
        assert_eq!(
            merge_soulseek_file_tags(&catalog, &tag).title,
            catalog.title
        );
        let search = Track {
            provenance: serde_json::json!({"sourceKind":"audioSearch"}),
            ..track
        };
        assert!(merge_soulseek_file_tags(&search, &tag).artist.is_empty());
    }

    #[tokio::test]
    async fn selected_folder_file_publication_retains_tags_in_each_download_layout() {
        use super::*;
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.flac");
        let generated = Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=1",
                "-c:a",
                "flac",
                "-metadata",
                "title=Source title",
                "-metadata",
                "artist=Source artist",
                "-metadata",
                "album=Source album",
                "-metadata",
                "album_artist=Source artist",
                "-metadata",
                "track=2",
                "-metadata",
                "tracktotal=6",
                "-y",
            ])
            .arg(&source)
            .output()
            .await
            .unwrap();
        assert!(generated.status.success());
        let settings = Settings {
            music_directory: dir.path().join("library").to_string_lossy().into_owned(),
            ..Settings::default()
        };
        let track = Track {
            id: "slskd:fixture".into(),
            provider: "slskd".into(),
            provider_id: "fixture".into(),
            title: "Filename 02".into(),
            provenance: serde_json::json!({"sourceKind":"soulseekFolder","identity":"unverified peer filename"}),
            ..Track::default()
        };
        let candidate = Candidate {
            provider: "slskd".into(),
            duration_seconds: Some(1.0),
            ..Candidate::default()
        };
        let original_audio = fs::read(&source).unwrap();
        let library = Path::new(&settings.music_directory);
        let artist_album = library.join("Source artist").join("Source album");
        let playlist = DownloadPlaylistContext {
            id: "local-layout-fixture".into(),
            name: "Road/Trip".into(),
        };
        let mut published = Vec::new();
        for (index, (layout, context, expected_directory)) in [
            (DownloadLayout::Flat, None, library.to_path_buf()),
            (DownloadLayout::ArtistAlbum, None, artist_album.clone()),
            (
                DownloadLayout::Playlist,
                Some(&playlist),
                library.join("Playlists").join("Road_Trip"),
            ),
            (DownloadLayout::Playlist, None, artist_album),
        ]
        .into_iter()
        .enumerate()
        {
            fs::write(&source, &original_audio).unwrap();
            let asset = finalize_download_with_layout(
                &source,
                &track,
                &candidate,
                &settings,
                "source",
                &format!("folder-tags-fixture-{index}"),
                layout,
                context,
                &crate::test_support::stub_key_analyzer(),
            )
            .await
            .unwrap();
            assert_eq!(
                Path::new(&asset.path)
                    .parent()
                    .unwrap()
                    .canonicalize()
                    .unwrap(),
                expected_directory.canonicalize().unwrap(),
            );
            assert_eq!(asset.track.artist, "Source artist");
            assert_eq!(asset.track.title, "Source title");
            assert_eq!(asset.track.album.as_deref(), Some("Source album"));
            assert_eq!(asset.track.track_number, Some(2));
            let tagged = Probe::open(&asset.path).unwrap().read().unwrap();
            let tag = tagged.primary_tag().unwrap();
            assert_eq!(tag.artist().as_deref(), Some("Source artist"));
            assert_eq!(tag.title().as_deref(), Some("Source title"));
            assert_eq!(tag.album().as_deref(), Some("Source album"));
            assert_eq!(tag.get_string(&ItemKey::TrackNumber), Some("2"));
            assert_eq!(tag.get_string(&ItemKey::TrackTotal), Some("6"));
            published.push((asset.path.clone(), fs::read(&asset.path).unwrap()));
        }
        // The fallback shares an artist/album folder with an earlier output:
        // publishing it must preserve every already-published file byte for byte.
        assert_eq!(
            published
                .iter()
                .map(|(path, _)| path)
                .collect::<std::collections::HashSet<_>>()
                .len(),
            4
        );
        for (path, bytes) in published {
            assert_eq!(fs::read(path).unwrap(), bytes);
        }
    }

    #[test]
    fn missing_opus_stream_bitrate_is_reported_as_estimated_when_available() {
        let (bitrate, origin) = super::resolve_bitrate(None, None, Some(1_200_000), 60.0);
        assert_eq!(bitrate, Some(160.0));
        assert_eq!(origin.as_deref(), Some("file-size-estimate"));

        let (bitrate, origin) = super::resolve_bitrate(None, Some(128.0), Some(1_200_000), 60.0);
        assert_eq!(bitrate, Some(128.0));
        assert_eq!(origin.as_deref(), Some("format-average"));
    }

    #[tokio::test]
    async fn release_and_recording_dates_round_trip_without_legacy_date_confusion() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::default();
        let make_audio = |path: &Path| {
            std::process::Command::new("ffmpeg")
                .args([
                    "-nostdin",
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:duration=0.1",
                    "-c:a",
                    "flac",
                ])
                .arg(path)
                .output()
                .unwrap()
        };

        let dated_path = dir.path().join("dated.flac");
        let output = make_audio(&dated_path);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let dated = Track {
            artist: "Artist".into(),
            title: "Song".into(),
            release_date: Some("2024-06-12".into()),
            recording_date: Some("1968-02-03".into()),
            ..Track::default()
        };
        tag_media(&dated_path, &dated, None).unwrap();
        let read = inspect_local_file(&dated_path, &settings).await.unwrap();
        assert_eq!(read.release_date.as_deref(), Some("2024-06-12"));
        assert_eq!(read.recording_date.as_deref(), Some("1968-02-03"));

        let recording_only_path = dir.path().join("recording-only.flac");
        let output = make_audio(&recording_only_path);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let recording_only = Track {
            artist: "Artist".into(),
            title: "Performance".into(),
            recording_date: Some("1968-02-03".into()),
            ..Track::default()
        };
        tag_media(&recording_only_path, &recording_only, None).unwrap();
        let tagged = Probe::open(&recording_only_path)
            .unwrap()
            .guess_file_type()
            .unwrap()
            .read()
            .unwrap();
        let tag = tagged.primary_tag().or_else(|| tagged.first_tag()).unwrap();
        assert!(
            date_kind_marker(
                tag.get_string(&ItemKey::Comment)
                    .map(|value| value.to_owned())
            )
            .as_deref()
                == Some("recording")
        );
        let read = inspect_local_file(&recording_only_path, &settings)
            .await
            .unwrap();
        assert_eq!(read.release_date, None);
        assert_eq!(read.recording_date.as_deref(), Some("1968-02-03"));

        let legacy_path = dir.path().join("legacy-date.flac");
        let output = make_audio(&legacy_path);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let mut tagged = Probe::open(&legacy_path)
            .unwrap()
            .guess_file_type()
            .unwrap()
            .read()
            .unwrap();
        let tag_type = tagged.primary_tag_type();
        if tagged.tag(tag_type).is_none() {
            tagged.insert_tag(Tag::new(tag_type));
        }
        tagged
            .tag_mut(tag_type)
            .unwrap()
            .insert_text(ItemKey::RecordingDate, "1991-07-08".to_string());
        tagged
            .save_to_path(&legacy_path, WriteOptions::default())
            .unwrap();
        let read = inspect_local_file(&legacy_path, &settings).await.unwrap();
        assert_eq!(read.release_date.as_deref(), Some("1991-07-08"));
        assert_eq!(read.recording_date, None);
    }

    #[tokio::test]
    async fn inferred_live_tags_preserve_source_without_studio_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let source_title = "Big Thief - Mary (Live at Pitchfork Music Festival 2018)";
        let source_url = "https://www.youtube.com/watch?v=hcPiH6u8wmg";
        let mut track = Track {
            id: "spotify:studio-mary".into(),
            provider: "spotify".into(),
            provider_id: "studio-mary".into(),
            artist: "Big Thief".into(),
            title: "Mary".into(),
            album: Some("Capacity".into()),
            release_date: Some("2017-06-09".into()),
            isrc: Some("studio-isrc".into()),
            ..Track::default()
        };
        crate::metadata_normalization::normalize_catalog_live_download(
            &mut track,
            source_title,
            source_url,
            "hcPiH6u8wmg",
            None,
            None,
        )
        .unwrap();
        for (extension, codec) in [("mp3", "libmp3lame"), ("flac", "flac")] {
            let path = dir.path().join(format!("live.{extension}"));
            let output = Command::new("ffmpeg")
                .args([
                    "-nostdin",
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:duration=0.1",
                    "-c:a",
                    codec,
                ])
                .arg(&path)
                .output()
                .await
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            tag_media(&path, &track, None).unwrap();
            let tagged = Probe::open(&path)
                .unwrap()
                .guess_file_type()
                .unwrap()
                .read()
                .unwrap();
            let tag = tagged.primary_tag().or_else(|| tagged.first_tag()).unwrap();
            assert_eq!(tag.artist().as_deref(), Some("Big Thief"));
            assert_eq!(
                tag.title().as_deref(),
                Some("Mary (Live at Pitchfork Music Festival 2018)")
            );
            assert!(tag.album().is_none());
            assert!(tag.get_string(&ItemKey::RecordingDate).is_none());
            assert!(tag.get_string(&ItemKey::Isrc).is_none());
            let comment = tag.get_string(&ItemKey::Comment).unwrap();
            assert!(comment.contains(source_title));
            assert!(comment.contains(source_url));
            assert!(comment.contains("unverified"));
        }
    }
    use super::*;

    #[tokio::test]
    #[ignore = "requires root-provided scratch AAC excerpt and catalog fixture; never touches app library"]
    async fn scratch_pengus_excerpt_finalization_diagnostic() {
        let track_path = std::env::var("BURRATA_EXCERPT_REPRO_TRACK_JSON")
            .expect("set path to the sanitized catalog track JSON fixture");
        let excerpt_path = std::env::var("BURRATA_EXCERPT_REPRO_AUDIO")
            .expect("set path to the local AAC excerpt scratch file");
        let track: Track = serde_json::from_slice(&fs::read(track_path).unwrap()).unwrap();
        let mut track = track;
        // Keep this diagnostic focused on finalization, not optional key/BPM
        // analysis; these values are outside the recording identity gate.
        track.bpm = Some(120.0);
        track.key = Some("C".into());
        let directory = tempfile::tempdir().unwrap();
        let settings = Settings {
            music_directory: directory.path().to_string_lossy().into_owned(),
            ..Settings::default()
        };
        let candidate = Candidate {
            id: "youtube:U6bGnc68PSM".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=U6bGnc68PSM".into(),
            title: "Neon Drive - Full Original Soundtrack by Pengus".into(),
            duration_seconds: Some(97.714),
            ..Candidate::default()
        };
        let mut stage = "scratch_start";
        match finalize_download_with_diagnostic(
            Path::new(&excerpt_path),
            &track,
            &candidate,
            &settings,
            "source",
            "scratch-pengus-excerpt",
            &mut stage,
            &crate::test_support::stub_key_analyzer(),
        )
        .await
        {
            Ok(asset) => eprintln!(
                "SCRATCH_EXCERPT_FINALIZE_OK stage={stage} codec={} duration={:?}",
                asset.final_codec, asset.duration_seconds
            ),
            Err(error) => {
                let bounded_error = error.chars().take(240).collect::<String>();
                eprintln!("SCRATCH_EXCERPT_FINALIZE_FAILED stage={stage} error={bounded_error}");
                panic!("scratch excerpt finalization failed at {stage}");
            }
        }
    }

    #[test]
    fn sanitizes_portable_names() {
        assert_eq!(safe_component("../CON: /?"), ".._CON_ __");
        assert_eq!(safe_component("CON"), "_CON");
        assert_eq!(safe_component("..."), "Unknown");
        assert_eq!(safe_component("label\nartist"), "label_artist");
    }
    #[test]
    fn rejects_private_artwork_networks() {
        for address in [
            "127.0.0.1",
            "192.168.1.1",
            "10.0.0.1",
            "169.254.169.254",
            "100.64.0.1",
            "::1",
            "fc00::1",
            "fe80::1",
            "::ffff:192.168.1.1",
        ] {
            assert!(!public_address(address.parse().unwrap()), "{address}");
        }
        assert!(public_address("8.8.8.8".parse().unwrap()));
        assert!(public_address("2606:4700:4700::1111".parse().unwrap()));
    }
    #[test]
    fn detects_supported_artwork_extensions_from_content() {
        assert_eq!(artwork_extension(&[0xff, 0xd8, 0xff, 0]).unwrap(), "jpg");
        assert_eq!(artwork_extension(b"\x89PNG\r\n\x1a\n").unwrap(), "png");
        assert_eq!(artwork_extension(b"RIFF0000WEBP").unwrap(), "webp");
        assert!(artwork_extension(b"not an image").is_err());
    }
    #[tokio::test]
    async fn optional_artwork_failure_keeps_existing_cover_and_does_not_block_text_tags() {
        if Command::new("ffmpeg")
            .arg("-version")
            .output()
            .await
            .is_err()
        {
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let cover_path = directory.path().join("cover.png");
        let cover_result = Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=blue:s=16x16",
                "-frames:v",
                "1",
            ])
            .arg(&cover_path)
            .output()
            .await
            .unwrap();
        assert!(cover_result.status.success());
        let cover = fs::read(&cover_path).unwrap();
        let with_cover = directory.path().join("with-cover.flac");
        let without_cover = directory.path().join("without-cover.flac");
        for path in [&with_cover, &without_cover] {
            let result = Command::new("ffmpeg")
                .args([
                    "-nostdin",
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:duration=1",
                    "-c:a",
                    "flac",
                ])
                .arg(path)
                .output()
                .await
                .unwrap();
            assert!(result.status.success());
        }

        let old_track = Track {
            artist: "Old Artist".into(),
            title: "Old Title".into(),
            album: Some("Old Album".into()),
            ..Track::default()
        };
        tag_media(&with_cover, &old_track, Some(cover.clone())).unwrap();
        // The same picture through an open document (no path), as an Android granted-folder file is read.
        assert_eq!(
            embedded_artwork_from_reader(File::open(&with_cover).unwrap()).as_deref(),
            Some(cover.as_slice())
        );
        let selected = Track {
            artist: "Bulgarian Choir".into(),
            title: "Svatba".into(),
            album: Some("Le Mystère des voix bulgares".into()),
            ..Track::default()
        };

        // This simulates an optional artwork request returning HTTP 500.
        let fallback =
            optional_artwork_or_embedded(Err("HTTP 500 from artwork service".into()), &with_cover);
        assert_eq!(fallback.as_deref(), Some(cover.as_slice()));
        // A missing remote URL/result is also optional and retains the local cover.
        assert_eq!(
            optional_artwork_or_embedded(Ok(None), &with_cover).as_deref(),
            Some(cover.as_slice())
        );
        tag_media(&with_cover, &selected, fallback).unwrap();
        let read = inspect_local_file(&with_cover, &Settings::default())
            .await
            .unwrap();
        assert_eq!(read.artist, selected.artist);
        assert_eq!(read.title, selected.title);
        assert_eq!(read.album, selected.album);
        assert_eq!(
            embedded_artwork(&with_cover).as_deref(),
            Some(cover.as_slice())
        );

        // With neither remote nor embedded artwork, text tagging still succeeds.
        let no_cover = optional_artwork_or_embedded(
            Err("HTTP 500 from artwork service".into()),
            &without_cover,
        );
        assert!(no_cover.is_none());
        tag_media(&without_cover, &selected, no_cover).unwrap();
        let read = inspect_local_file(&without_cover, &Settings::default())
            .await
            .unwrap();
        assert_eq!(read.artist, selected.artist);
        assert_eq!(read.title, selected.title);
        let tagged = Probe::open(&without_cover)
            .unwrap()
            .guess_file_type()
            .unwrap()
            .read()
            .unwrap();
        assert!(tagged
            .tags()
            .iter()
            .flat_map(|tag| tag.pictures())
            .next()
            .is_none());

        // Remuxing can strip a source picture before the staged output is
        // inspected. The original source remains the final fallback, while a
        // failed optional art lookup still leaves text tagging successful.
        let remux_cover = optional_artwork_or_embedded_with_source(
            Err("HTTP 500 from artwork service".into()),
            &without_cover,
            Some(&with_cover),
        );
        assert_eq!(remux_cover.as_deref(), Some(cover.as_slice()));
        tag_media(&without_cover, &selected, remux_cover).unwrap();
        assert_eq!(
            embedded_artwork(&without_cover).as_deref(),
            Some(cover.as_slice())
        );

        // MP3 export must treat an unusable remote artwork URL as optional and
        // retain artwork embedded in the verified source asset.
        let mut export_track = selected.clone();
        export_track.artwork_url = Some("not a valid URL".into());
        let source_path = fs::canonicalize(&with_cover).unwrap();
        let asset = LocalAsset {
            id: "cover-export-source".into(),
            recording_id: export_track.id.clone(),
            path: source_path.to_string_lossy().into_owned(),
            hash: hash_file(&source_path).unwrap(),
            source_codec: "flac".into(),
            final_codec: "flac".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: None,
            channels: None,
            bit_depth: None,
            duration_seconds: Some(1.0),
            size_bytes: None,
            bitrate_origin: None,
            processing: "fixture".into(),
            track: export_track,
        };
        let settings = Settings {
            music_directory: directory.path().to_string_lossy().into_owned(),
            ..Settings::default()
        };
        let exported = export_mp3(&asset, &settings).await.unwrap();
        assert_eq!(exported.final_codec, "mp3");
        assert_eq!(
            embedded_artwork(Path::new(&exported.path)).as_deref(),
            Some(cover.as_slice())
        );
    }
    #[test]
    fn unicode_filenames_fit_filesystem_limits() {
        assert!(safe_component(&"🎵".repeat(100)).len() <= 90);
    }

    #[test]
    fn layouts_use_safe_components_and_playlist_context_falls_back_cleanly() {
        let root = Path::new("/music");
        let track = Track {
            artist: "Performer/../Name".into(),
            album_artist: Some("Album Artist".into()),
            album: Some("Record: One".into()),
            ..Track::default()
        };
        assert_eq!(
            publication_directory(root, &track, DownloadLayout::Flat, None),
            root
        );
        assert_eq!(
            publication_directory(root, &track, DownloadLayout::ArtistAlbum, None),
            root.join("Album Artist").join("Record_ One")
        );
        assert_eq!(
            publication_directory(root, &track, DownloadLayout::Playlist, None),
            root.join("Album Artist").join("Record_ One")
        );
        let playlist = DownloadPlaylistContext {
            id: "local-1".into(),
            name: "Road/Trip".into(),
        };
        assert_eq!(
            publication_directory(root, &track, DownloadLayout::Playlist, Some(&playlist)),
            root.join("Playlists").join("Road_Trip")
        );
        let invalid = DownloadPlaylistContext {
            id: "".into(),
            name: "ignored".into(),
        };
        assert_eq!(
            publication_directory(root, &track, DownloadLayout::Playlist, Some(&invalid)),
            root.join("Album Artist").join("Record_ One")
        );
        assert_eq!(safe_component(".."), "Unknown");
    }

    #[test]
    #[cfg(unix)]
    fn linked_publication_parent_cannot_redirect_creation_or_ack() {
        let root = tempfile::tempdir().unwrap();
        let settings = Settings {
            music_directory: root.path().display().to_string(),
            ..Default::default()
        };
        let stage = root.path().join(".burrata-staging");
        fs::create_dir(&stage).unwrap();
        let outside = tempfile::tempdir().unwrap();
        let journal = outside.path().join("publication.json");
        fs::write(&journal, b"foreign").unwrap();
        std::os::unix::fs::symlink(outside.path(), stage.join("job")).unwrap();
        assert!(staging(&settings, "job").is_err());
        assert!(acknowledge_publication(&settings, "job").is_err());
        assert_eq!(fs::read(journal).unwrap(), b"foreign");
    }
    #[test]
    fn publication_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let staged = dir.path().join("staged");
        fs::write(&staged, b"new").unwrap();
        let existing = dir.path().join("Artist - Title.mp3");
        fs::write(&existing, b"old").unwrap();
        let target = publish(
            &staged,
            dir.path(),
            "Artist - Title",
            "mp3",
            "123456789012abcdef",
        )
        .unwrap();
        assert_ne!(target, existing);
        assert_eq!(fs::read(existing).unwrap(), b"old");
        assert_eq!(fs::read(target).unwrap(), b"new");
    }
    #[test]
    fn publication_recovers_after_database_commit_gap() {
        let directory = tempfile::tempdir().unwrap();
        let settings = Settings {
            music_directory: directory.path().to_string_lossy().into(),
            ..Settings::default()
        };
        let job = "test-recovery";
        let stage = staging(&settings, job).unwrap();
        let sentinel = stage.join("sentinel");
        fs::write(&sentinel, b"original").unwrap();
        fs::hard_link(&sentinel, stage.join("publication.json.tmp")).unwrap();
        let audio = stage.join("audio.mp3");
        fs::write(&audio, b"fixture audio").unwrap();
        let mut asset = LocalAsset {
            id: "asset".into(),
            recording_id: "recording".into(),
            path: String::new(),
            hash: hash_file(&audio).unwrap(),
            source_codec: "mp3".into(),
            final_codec: "mp3".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: None,
            channels: None,
            bit_depth: None,
            duration_seconds: None,
            size_bytes: None,
            bitrate_origin: None,
            processing: "preserved".into(),
            track: Track {
                id: "fixture:published".into(),
                provider: "fixture".into(),
                provider_id: "published".into(),
                title: "Title".into(),
                artist: "Artist".into(),
                ..Track::default()
            },
        };
        let db = directory.path().join("fixture.sqlite");
        let store = crate::test_support::open_store(&db).unwrap();
        store.enable_download_imports().unwrap();
        let row:crate::models::DownloadJob=serde_json::from_value(serde_json::json!({"id":job,"state":"interrupted","progress":92.0,"createdAt":"","outputProfile":"source","track":asset.track,"candidate":Candidate::default()})).unwrap();
        store.save_job(&row).unwrap();
        journaled_publish(
            &audio,
            &settings,
            job,
            "Artist - Title",
            "mp3",
            &mut asset,
            None,
        )
        .unwrap();
        #[cfg(unix)]
        {
            // Crash on either side of the hard link, before scratch removal.
            fs::rename(&asset.path, &audio).unwrap();
            assert_eq!(recover_publications(&settings).unwrap().len(), 1);
            assert!(!audio.exists());
            fs::hard_link(&asset.path, &audio).unwrap();
            assert_eq!(recover_publications(&settings).unwrap().len(), 1);
            assert!(!audio.exists());
            let original = stage.join("original");
            fs::rename(&asset.path, &original).unwrap();
            fs::copy(&original, &asset.path).unwrap();
            let mut completed = row.clone();
            completed.state = "completed".into();
            completed.output_path = Some(asset.path.clone());
            assert!(store.complete_download(&completed, &asset).is_err());
            assert!(recover_publications(&settings).is_err());
            assert!(store.pending_download_imports().unwrap().is_empty());
            fs::remove_file(&asset.path).unwrap();
            fs::rename(original, &asset.path).unwrap();
        }
        #[cfg(unix)]
        {
            let tmp = stage.join("publication.json.tmp");
            fs::remove_file(&tmp).unwrap();
            std::os::unix::fs::symlink(&sentinel, &tmp).unwrap();
            let retry = stage.join("retry.mp3");
            fs::write(&retry, b"fixture audio").unwrap();
            assert!(journaled_publish(
                &retry,
                &settings,
                job,
                "Other",
                "mp3",
                &mut asset.clone(),
                None
            )
            .is_err());
            assert!(tmp.is_symlink());
        }
        let recovered = recover_publications(&settings).unwrap();
        assert_eq!(recovered.len(), 1);
        assert_eq!(fs::read(sentinel).unwrap(), b"original");
        assert_eq!(recovered[0].0, job);
        assert_eq!(recovered[0].1.path, asset.path);
        assert_eq!(recovered[0].1.hash, asset.hash);
        store.lock_connection().unwrap().execute_batch("CREATE TEMP TRIGGER fail_completion BEFORE UPDATE ON download_jobs WHEN NEW.state='completed' BEGIN SELECT RAISE(ABORT,'disk full'); END;").unwrap();
        assert!(recover_download_publications(&store, &settings).is_err());
        assert!(stage.join("publication.json").exists());
        assert!(store.get_asset_by_path(&asset.path).unwrap().is_none());
        assert!(store.pending_download_imports().unwrap().is_empty());
        drop(store);
        for _ in 0..2 {
            let store = crate::test_support::open_store(&db).unwrap();
            store.enable_download_imports().unwrap();
            recover_download_publications(&store, &settings).unwrap();
            assert_eq!(store.get_job(job).unwrap().state, "completed");
            assert_eq!(store.pending_download_imports().unwrap(), [job]);
            assert_eq!(
                store.get_asset_by_id("asset").unwrap().unwrap().path,
                asset.path
            );
        }
        assert!(recover_publications(&settings).unwrap().is_empty());
        assert!(Path::new(&asset.path).exists());
    }

    #[test]
    fn nested_publication_recovers_without_following_symlinked_targets() {
        let directory = tempfile::tempdir().unwrap();
        let settings = Settings {
            music_directory: directory.path().to_string_lossy().into(),
            download_layout: DownloadLayout::ArtistAlbum,
            ..Settings::default()
        };
        let job = "nested-recovery";
        let stage = staging(&settings, job).unwrap();
        let audio = stage.join("audio.mp3");
        fs::write(&audio, b"nested fixture").unwrap();
        let track = Track {
            artist: "Artist".into(),
            album: Some("Album".into()),
            title: "Song".into(),
            ..Track::default()
        };
        let mut asset = LocalAsset {
            id: "asset".into(),
            recording_id: "recording".into(),
            path: String::new(),
            hash: hash_file(&audio).unwrap(),
            source_codec: "mp3".into(),
            final_codec: "mp3".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: None,
            channels: None,
            bit_depth: None,
            duration_seconds: None,
            size_bytes: None,
            bitrate_origin: None,
            processing: "preserved".into(),
            track,
        };
        journaled_publish(
            &audio,
            &settings,
            job,
            "Artist - Song",
            "mp3",
            &mut asset,
            None,
        )
        .unwrap();
        assert_eq!(
            Path::new(&asset.path).parent().unwrap(),
            fs::canonicalize(directory.path().join("Artist").join("Album")).unwrap()
        );
        assert_eq!(recover_publications(&settings).unwrap().len(), 1);
        acknowledge_publication(&settings, job).unwrap();

        #[cfg(unix)]
        {
            let target = Path::new(&asset.path);
            let real = target.with_extension("real");
            fs::rename(target, &real).unwrap();
            std::os::unix::fs::symlink(&real, target).unwrap();
            let stage = staging(&settings, "nested-symlink").unwrap();
            let fake_audio = stage.join("audio.mp3");
            fs::write(&fake_audio, b"other").unwrap();
            let mut forged = asset.clone();
            forged.path = String::new();
            forged.hash = hash_file(&fake_audio).unwrap();
            let result = journaled_publish(
                &fake_audio,
                &settings,
                "nested-symlink",
                "Other",
                "mp3",
                &mut forged,
                None,
            );
            assert!(result.is_ok());
            let journal = stage.join("publication.json");
            let mut value: serde_json::Value =
                serde_json::from_slice(&fs::read(&journal).unwrap()).unwrap();
            value["asset"]["path"] =
                serde_json::Value::String(target.to_string_lossy().into_owned());
            fs::write(&journal, serde_json::to_vec(&value).unwrap()).unwrap();
            assert!(recover_publications(&settings).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn publication_rejects_symlinked_artist_before_creating_album_outside_library() {
        let library = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), library.path().join("Artist")).unwrap();
        let settings = Settings {
            music_directory: library.path().to_string_lossy().into_owned(),
            download_layout: DownloadLayout::ArtistAlbum,
            ..Settings::default()
        };
        let stage = staging(&settings, "symlink-parent").unwrap();
        let audio = stage.join("audio.mp3");
        fs::write(&audio, b"fixture").unwrap();
        let mut asset = LocalAsset {
            id: "asset".into(),
            recording_id: "recording".into(),
            path: String::new(),
            hash: hash_file(&audio).unwrap(),
            source_codec: "mp3".into(),
            final_codec: "mp3".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: None,
            channels: None,
            bit_depth: None,
            duration_seconds: None,
            size_bytes: None,
            bitrate_origin: None,
            processing: "fixture".into(),
            track: Track {
                artist: "Artist".into(),
                album: Some("New Album".into()),
                title: "Song".into(),
                ..Track::default()
            },
        };
        let result = journaled_publish(
            &audio,
            &settings,
            "symlink-parent",
            "Artist - Song",
            "mp3",
            &mut asset,
            None,
        );
        assert!(result.is_err());
        assert!(!outside.path().join("New Album").exists());
        assert!(fs::read_dir(outside.path()).unwrap().next().is_none());
    }

    #[test]
    fn publication_recovery_clears_missing_target_intent_before_same_job_retry() {
        let directory = tempfile::tempdir().unwrap();
        let settings = Settings {
            music_directory: directory.path().to_string_lossy().into(),
            ..Settings::default()
        };
        let job = "album-excerpt-retry";
        let stage = staging(&settings, job).unwrap();
        let first_audio = stage.join("first.m4a");
        fs::write(&first_audio, b"first attempt").unwrap();
        let mut first_asset = LocalAsset {
            id: "first-asset".into(),
            recording_id: "recording".into(),
            path: String::new(),
            hash: hash_file(&first_audio).unwrap(),
            source_codec: "aac".into(),
            final_codec: "aac".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: None,
            channels: None,
            bit_depth: None,
            duration_seconds: Some(90.0),
            size_bytes: None,
            bitrate_origin: None,
            processing: "fixture".into(),
            track: Track::default(),
        };
        journaled_publish(
            &first_audio,
            &settings,
            job,
            "Artist - Title",
            "m4a",
            &mut first_asset,
            None,
        )
        .unwrap();
        let journal = directory
            .path()
            .join(".burrata-staging")
            .join(job)
            .join("publication.json");
        assert!(journal.is_file());

        // Simulate a crash after journaling but before the final hard-link.
        fs::remove_file(&first_asset.path).unwrap();
        assert!(recover_publications(&settings).unwrap().is_empty());
        assert!(!journal.exists());

        let retry_audio = staging(&settings, job).unwrap().join("retry.m4a");
        fs::write(&retry_audio, b"retry attempt").unwrap();
        let mut retry_asset = LocalAsset {
            id: "retry-asset".into(),
            recording_id: "recording".into(),
            path: String::new(),
            hash: hash_file(&retry_audio).unwrap(),
            source_codec: "aac".into(),
            final_codec: "aac".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: None,
            channels: None,
            bit_depth: None,
            duration_seconds: Some(90.0),
            size_bytes: None,
            bitrate_origin: None,
            processing: "fixture".into(),
            track: Track::default(),
        };
        journaled_publish(
            &retry_audio,
            &settings,
            job,
            "Artist - Title",
            "m4a",
            &mut retry_asset,
            None,
        )
        .unwrap();
        assert_eq!(recover_publications(&settings).unwrap().len(), 1);
        assert!(Path::new(&retry_asset.path).is_file());
    }

    #[test]
    fn compatibility_export_labels_do_not_upgrade_quality() {
        let copy = export_processing("mp3", "/source.mp3");
        assert!(copy.contains("without re-encoding"));
        assert!(!copy.contains("320"));
        let transcoded = export_processing("opus", "/source.opus");
        assert!(transcoded.contains("Lossy opus"));
        assert!(transcoded.contains("quality is not upgraded"));
        assert!(export_processing("flac", "/source.flac").contains("encoded from flac"));
    }
    #[tokio::test]
    async fn archive_reuse_detects_external_changes() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("audio.mp3");
        fs::write(&path, b"original").unwrap();
        let asset = LocalAsset {
            id: "asset".into(),
            recording_id: "recording".into(),
            path: path.to_string_lossy().into(),
            hash: hash_file(&path).unwrap(),
            source_codec: "mp3".into(),
            final_codec: "mp3".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: None,
            channels: None,
            bit_depth: None,
            duration_seconds: None,
            size_bytes: None,
            bitrate_origin: None,
            processing: String::new(),
            track: Track::default(),
        };
        verify_asset(&asset).await.unwrap();
        fs::write(&path, b"changed").unwrap();
        assert!(verify_asset(&asset).await.is_err());
    }

    #[tokio::test]
    async fn selected_chapters_publish_independent_tagged_segments_only() {
        if Command::new("ffmpeg")
            .arg("-version")
            .output()
            .await
            .is_err()
            || Command::new("ffprobe")
                .arg("-version")
                .output()
                .await
                .is_err()
        {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings {
            music_directory: dir.path().to_string_lossy().into_owned(),
            ..Settings::default()
        };
        let attempt = tempfile::tempdir_in(dir.path()).unwrap();
        let source = attempt.path().join("parent.wav");
        let foreign = staging(&settings, "chapter-fixture")
            .unwrap()
            .join("chapter-0.wav");
        fs::write(&foreign, b"foreign").unwrap();
        let generated = Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=4",
                "-c:a",
                "pcm_s16le",
                "-y",
            ])
            .arg(&source)
            .output()
            .await
            .unwrap();
        assert!(
            generated.status.success(),
            "{}",
            String::from_utf8_lossy(&generated.stderr)
        );

        let candidate = Candidate {
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=parent".into(),
            duration_seconds: Some(2.0),
            ..Default::default()
        };
        let chapters = [
            Chapter {
                id: "one".into(),
                title: "Artist One - Track One".into(),
                start_seconds: 0.0,
                end_seconds: 2.0,
                confidence: "source_metadata_unverified".into(),
                suggested_track: None,
                suggestion_confidence: None,
            },
            Chapter {
                id: "two".into(),
                title: "Artist Two - Track Two".into(),
                start_seconds: 2.0,
                end_seconds: 4.0,
                confidence: "source_metadata_unverified".into(),
                suggested_track: None,
                suggestion_confidence: None,
            },
        ];
        let mut published = Vec::new();
        for (index, chapter) in chapters.iter().enumerate() {
            let segment = split_chapter(&source, chapter, &settings, "chapter-fixture", index)
                .await
                .unwrap();
            let (artist, title) = chapter.title.split_once(" - ").unwrap();
            let provider_id = format!("youtube:parent:{}", chapter.id);
            let track = Track {
                id: format!("chapter:{provider_id}"),
                provider: "chapter".into(),
                provider_id,
                source_url: candidate.url.clone(),
                artist: artist.into(),
                title: title.into(),
                album: Some("Parent recording".into()),
                duration_seconds: Some(2.0),
                isrc: None,
                provenance: serde_json::json!({"chapter":{"parentTitle":"Parent recording","startSeconds":chapter.start_seconds,"endSeconds":chapter.end_seconds,"identity":"unverified chapter-derived recording"}}),
                ..Track::default()
            };
            let asset = finalize_download(
                &segment,
                &track,
                &candidate,
                &settings,
                "source",
                &format!("chapter-fixture-{index}"),
                &crate::test_support::stub_key_analyzer(),
            )
            .await
            .unwrap();
            let read = inspect_local_file(Path::new(&asset.path), &settings)
                .await
                .unwrap();
            assert_eq!(read.artist, artist);
            assert_eq!(read.title, title);
            assert!(read.isrc.is_none());
            assert!((read.duration_seconds.unwrap() - 2.0).abs() < 0.2);
            published.push(asset);
        }
        assert!(
            split_chapter(&source, &chapters[0], &settings, "chapter-fixture", 0)
                .await
                .is_err()
        );
        let temp = attempt.path().to_owned();
        drop(attempt);
        assert!(!temp.exists());
        assert_eq!(fs::read(foreign).unwrap(), b"foreign");
        assert_eq!(published.len(), 2);
        assert!(published.iter().all(|asset| {
            Path::new(&asset.path)
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| !name.contains("Parent recording"))
                && Path::new(&asset.path)
                    .parent()
                    .and_then(Path::file_name)
                    .and_then(|name| name.to_str())
                    == Some("Parent recording")
        }));
        assert!(!published.iter().any(|asset| asset.track.id == "parent"));
    }

    #[tokio::test]
    async fn tags_round_trip_supported_formats() {
        if std::process::Command::new("ffmpeg")
            .arg("-version")
            .output()
            .is_err()
        {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let artwork_path = dir.path().join("cover.png");
        let artwork_result = Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=red:s=16x16",
                "-frames:v",
                "1",
            ])
            .arg(&artwork_path)
            .output()
            .await
            .unwrap();
        assert!(
            artwork_result.status.success(),
            "PNG fixture: {}",
            String::from_utf8_lossy(&artwork_result.stderr)
        );
        let cover = fs::read(&artwork_path).unwrap();
        let track = Track {
            artist: "Test artist".into(),
            title: "Test title".into(),
            version: Some("Extended Mix".into()),
            album: Some("Test release".into()),
            label: Some("Burrata Records".into()),
            genre: Some("House".into()),
            bpm: Some(123.4),
            key: Some("Am".into()),
            release_date: Some("2024-06-12".into()),
            isrc: Some("US-ABC-24-00001".into()),
            catalog_number: Some("BR-2024-007".into()),
            ..Track::default()
        };
        for (extension, codec) in [
            ("mp3", "libmp3lame"),
            ("flac", "flac"),
            ("opus", "libopus"),
            ("m4a", "aac"),
            ("wav", "pcm_s16le"),
            ("aiff", "pcm_s16be"),
        ] {
            let path = dir.path().join(format!("test.{extension}"));
            let result = Command::new("ffmpeg")
                .args([
                    "-nostdin",
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:duration=1",
                    "-c:a",
                    codec,
                ])
                .arg(&path)
                .output()
                .await
                .unwrap();
            assert!(
                result.status.success(),
                "{extension}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
            tag_media(&path, &track, Some(cover.clone())).unwrap();
            if extension == "mp3" {
                let asset = LocalAsset {
                    id: "embedded-cover-test".into(),
                    recording_id: track.id.clone(),
                    path: fs::canonicalize(&path)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                    hash: hash_file(&path).unwrap(),
                    source_codec: "mp3".into(),
                    final_codec: "mp3".into(),
                    source_bitrate: None,
                    final_bitrate: None,
                    sample_rate: None,
                    channels: None,
                    bit_depth: None,
                    duration_seconds: None,
                    size_bytes: None,
                    bitrate_origin: None,
                    processing: "fixture".into(),
                    track: track.clone(),
                };
                assert_eq!(
                    embedded_artwork_for_asset(&asset).await.unwrap().unwrap(),
                    cover
                );
            }
            let read = inspect_local_file(&path, &Settings::default())
                .await
                .unwrap();
            assert_eq!(read.artist, track.artist);
            assert_eq!(read.title, "Test title (Extended Mix)", "{extension}");
            assert_eq!(read.album, track.album, "{extension}");
            assert_eq!(read.label, track.label, "{extension}");
            assert_eq!(read.genre, track.genre, "{extension}");
            assert_eq!(read.bpm, track.bpm, "{extension}");
            assert_eq!(read.bpm, track.bpm);
            assert_eq!(read.key, track.key, "{extension}");
            assert_eq!(read.release_date, track.release_date, "{extension}");
            assert_eq!(read.isrc, track.isrc, "{extension}");
            assert_eq!(read.catalog_number, track.catalog_number, "{extension}");

            let tagged = Probe::open(&path)
                .unwrap()
                .guess_file_type()
                .unwrap()
                .read()
                .unwrap();
            let tag = tagged.primary_tag().or_else(|| tagged.first_tag()).unwrap();
            let picture = tag
                .pictures()
                .first()
                .unwrap_or_else(|| panic!("{extension}: artwork was not persisted"));
            assert_eq!(picture.data(), cover, "{extension}");
        }
    }

    #[tokio::test]
    async fn autotag_merge_writes_isrc_and_catalog_number_without_replacing_other_tags() {
        if std::process::Command::new("ffmpeg")
            .arg("-version")
            .output()
            .is_err()
        {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("autotag-merge.flac");
        let result = Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=1",
                "-c:a",
                "flac",
            ])
            .arg(&path)
            .output()
            .await
            .unwrap();
        assert!(
            result.status.success(),
            "FLAC fixture: {}",
            String::from_utf8_lossy(&result.stderr)
        );

        let mut track = Track {
            artist: "Curated Artist".into(),
            title: "Curated Title".into(),
            album: Some("Curated Album".into()),
            isrc: Some("USABC2400001".into()),
            catalog_number: Some("CURATED-42".into()),
            ..Track::default()
        };
        tag_media(&path, &track, None).unwrap();
        let mut tagged = Probe::open(&path)
            .unwrap()
            .guess_file_type()
            .unwrap()
            .read()
            .unwrap();
        let primary_tag_type = tagged.primary_tag_type();
        let tag = tagged
            .tag_mut(primary_tag_type)
            .expect("primary tag exists");
        tag.insert_text(ItemKey::Comment, "Keep this producer note".into());
        tagged.save_to_path(&path, WriteOptions::default()).unwrap();

        // The merged Track is authoritative, including manually retained values.
        track.provenance = serde_json::json!({"manualFields":{"isrc":true,"catalogNumber":true}});
        merge_autotag_tags(&path, &track).unwrap();
        let read = inspect_local_file(&path, &Settings::default())
            .await
            .unwrap();
        assert_eq!(read.isrc.as_deref(), Some("USABC2400001"));
        assert_eq!(read.catalog_number.as_deref(), Some("CURATED-42"));
        assert_eq!(read.artist, "Curated Artist");
        assert_eq!(read.title, "Curated Title");
        assert_eq!(read.album.as_deref(), Some("Curated Album"));
        let tagged = Probe::open(&path)
            .unwrap()
            .guess_file_type()
            .unwrap()
            .read()
            .unwrap();
        let tag = tagged.primary_tag().or_else(|| tagged.first_tag()).unwrap();
        assert_eq!(
            tag.get_string(&ItemKey::Comment).as_deref(),
            Some("Keep this producer note")
        );
    }

    #[tokio::test]
    async fn asset_retag_preserves_audio_and_recovers_the_committed_journal() {
        let dir = tempfile::tempdir().unwrap();
        let library = fs::canonicalize(dir.path()).unwrap();
        let settings = Settings {
            music_directory: library.to_string_lossy().into_owned(),
            ..Settings::default()
        };
        let path = library.join("retag-fixture.wav");
        let result = Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "aevalsrc=0.3*sin(2*PI*130.8128*t)+0.3*sin(2*PI*164.8138*t)+0.3*sin(2*PI*196*t):s=44100:d=40",
                "-c:a",
                "pcm_s16le",
            ])
            .arg(&path)
            .output()
            .await
            .unwrap();
        assert!(
            result.status.success(),
            "Audio fixture: {}",
            String::from_utf8_lossy(&result.stderr)
        );

        let old_track = Track {
            id: "recording-1".into(),
            artist: "Old artist".into(),
            title: "Old title".into(),
            ..Track::default()
        };
        tag_media(&path, &old_track, None).unwrap();
        let original_audio = Command::new("ffmpeg")
            .args(["-nostdin", "-v", "error", "-i"])
            .arg(&path)
            .args(["-map", "0:a:0", "-f", "s16le", "pipe:1"])
            .output()
            .await
            .unwrap();
        assert!(original_audio.status.success());
        let original_hash = hash_file(&path).unwrap();
        let asset = LocalAsset {
            id: "asset-1".into(),
            recording_id: "recording-1".into(),
            path: path.to_string_lossy().into_owned(),
            hash: original_hash.clone(),
            source_codec: "wav".into(),
            final_codec: "wav".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: None,
            channels: None,
            bit_depth: None,
            duration_seconds: None,
            size_bytes: None,
            bitrate_origin: None,
            processing: "preserved".into(),
            track: Track {
                id: "recording-1".into(),
                artist: "Corrected artist".into(),
                title: "Corrected title".into(),
                version: Some("Radio Edit (3:45)".into()),
                bpm: Some(125.3),
                ..Track::default()
            },
        };

        // LibKeyFinder enum value 6 is "C"; the native classifier is covered by
        // the app's key_analyzer tests.
        let analyzer: Arc<dyn KeyAnalyzer> =
            Arc::new(crate::test_support::FixedKeyAnalyzer(6, 0.5, 0.1));
        let updated = analyze_and_retag_asset(&asset, &settings, &analyzer)
            .await
            .unwrap();
        assert_eq!(updated.path, asset.path);
        assert_ne!(updated.hash, original_hash);
        assert_eq!(updated.track.artist, "Corrected artist");
        assert_eq!(updated.track.title, "Corrected title");
        assert_eq!(updated.track.version.as_deref(), Some("Radio Edit (3:45)"));
        assert_eq!(
            updated.track.bpm,
            Some(125.3),
            "provided BPM must be preserved"
        );
        assert_eq!(updated.track.key.as_deref(), Some("C"));
        assert_eq!(
            updated.track.provenance["keyAnalysis"]["status"],
            "complete"
        );
        let journal_id = updated.track.provenance["retagJournalId"]
            .as_str()
            .expect("retag journal id should be returned");
        let scratch = |dir: &Path| {
            fs::read_dir(dir)
                .unwrap()
                .flatten()
                .filter(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .starts_with(".burrata-retag-")
                })
                .count()
        };
        assert_eq!(scratch(&library), 0, "a retag leaves no scratch copy");
        // A second pass changes nothing: its scratch copy must go too, and
        // it must not exist while the (slow) analysis runs.
        let _ = analyze_and_retag_asset(&updated, &settings, &analyzer).await;
        assert_eq!(
            scratch(&library),
            0,
            "a no-change pass leaves no scratch copy"
        );

        let inspected = inspect_local_file(&path, &settings).await.unwrap();
        assert_eq!(inspected.artist, "Corrected artist");
        assert_eq!(inspected.title, "Corrected title (Radio Edit)");
        assert_eq!(inspected.bpm, Some(125.3));
        assert_eq!(inspected.key.as_deref(), Some("C"));
        let current_audio = Command::new("ffmpeg")
            .args(["-nostdin", "-v", "error", "-i"])
            .arg(&path)
            .args(["-map", "0:a:0", "-f", "s16le", "pipe:1"])
            .output()
            .await
            .unwrap();
        assert!(current_audio.status.success());
        assert_eq!(
            current_audio.stdout, original_audio.stdout,
            "retag changed decoded audio"
        );

        let recovered = recover_retag_journals(&settings).unwrap();
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].0, journal_id);
        assert_eq!(recovered[0].1.hash, updated.hash);
        acknowledge_retag_journal(&settings, journal_id).unwrap();
        assert!(recover_retag_journals(&settings).unwrap().is_empty());
    }

    #[tokio::test]
    async fn asset_retag_refuses_an_externally_modified_file() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings {
            music_directory: dir.path().to_string_lossy().into_owned(),
            ..Settings::default()
        };
        let path = dir.path().join("externally-changed.wav");
        fs::write(&path, b"initial file bytes").unwrap();
        let asset = LocalAsset {
            id: "asset-2".into(),
            recording_id: "recording-2".into(),
            path: path.to_string_lossy().into_owned(),
            hash: hash_file(&path).unwrap(),
            source_codec: "wav".into(),
            final_codec: "wav".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: None,
            channels: None,
            bit_depth: None,
            duration_seconds: None,
            size_bytes: None,
            bitrate_origin: None,
            processing: String::new(),
            track: Track {
                id: "recording-2".into(),
                artist: "Artist".into(),
                title: "Title".into(),
                ..Track::default()
            },
        };
        fs::write(&path, b"changed outside Burrata").unwrap();
        let changed_hash = hash_file(&path).unwrap();
        assert!(analyze_and_retag_asset(
            &asset,
            &settings,
            &crate::test_support::stub_key_analyzer()
        )
        .await
        .is_err());
        assert_eq!(hash_file(&path).unwrap(), changed_hash);
        assert!(recover_retag_journals(&settings).unwrap().is_empty());
    }

    #[tokio::test]
    async fn detects_bpm_from_decoded_pulse_audio_and_persists_it_as_a_tag() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pulse.wav");
        let result = Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "aevalsrc=exprs='if(lt(mod(t,0.5),0.08),sin(2*PI*80*t)*exp(-mod(t,0.5)*25),0)':s=44100:d=32",
                "-c:a",
                "pcm_s16le",
            ])
            .arg(&path)
            .output()
            .await
            .unwrap();
        assert!(
            result.status.success(),
            "Synthetic pulse audio: {}",
            String::from_utf8_lossy(&result.stderr)
        );

        let analysis = detect_bpm(&path, &Settings::default())
            .await
            .unwrap()
            .expect("regular 120 BPM pulses should produce an estimate");
        assert!((analysis.bpm - 120.0).abs() <= 1.0, "{analysis:?}");
        assert!(analysis.confidence >= 0.9, "{analysis:?}");
        assert!(
            (analysis.related_tempo_bpm.unwrap_or_default() - 60.0).abs() <= 1.0,
            "{analysis:?}"
        );

        let mut track = Track {
            artist: "Synthetic artist".into(),
            title: "Pulse test".into(),
            ..Track::default()
        };
        let (_, diagnostics) = estimate_bpm_with_diagnostics(&periodic_pulse_envelope(120.0, 32));
        track = add_bpm_analysis(&track, Some(analysis), Some(diagnostics), None);
        assert_eq!(track.bpm, Some(analysis.bpm));
        assert_eq!(track.provenance["bpmAnalysis"]["bpm"], analysis.bpm);
        assert_eq!(
            track.provenance["bpmAnalysis"]["relatedTempoAlternativeBpm"],
            serde_json::json!(analysis.related_tempo_bpm)
        );
        assert_eq!(track.provenance["bpmAnalysis"]["tempoAmbiguity"], true);
        assert_eq!(
            track.provenance["bpmAnalysis"]["diagnostics"]["rejectionReason"],
            serde_json::Value::Null
        );
        assert!(
            !track.provenance["bpmAnalysis"]["diagnostics"]["candidatePeaks"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        tag_media(&path, &track, None).unwrap();
        let inspected = inspect_local_file(&path, &Settings::default())
            .await
            .unwrap();
        assert_eq!(inspected.bpm, Some(analysis.bpm));
    }

    #[test]
    fn mixed_chords_and_transient_pulses_produce_tempo_and_tonal_stationarity_does_not() {
        let analyze = |duration: usize,
                       bpm: f64,
                       chord: [f64; 3],
                       transient_hz: f64,
                       transient_seconds: f64| {
            let mut accumulator = BpmEnvelopeAccumulator::default();
            for index in 0..BPM_SAMPLE_RATE as usize * duration {
                let time = index as f64 / f64::from(BPM_SAMPLE_RATE);
                let beat_phase = time % (60.0 / bpm);
                let chord_sample = chord
                    .iter()
                    .map(|frequency| (std::f64::consts::TAU * frequency * time).sin())
                    .sum::<f64>()
                    * 0.18;
                let transient = if beat_phase < transient_seconds {
                    (std::f64::consts::TAU * transient_hz * beat_phase).sin()
                        * (-beat_phase * if transient_hz > 500.0 { 260.0 } else { 25.0 }).exp()
                        * if transient_hz > 500.0 { 0.55 } else { 0.8 }
                } else {
                    0.0
                };
                accumulator.push(chord_sample + transient);
            }
            accumulator.finish_frame();
            let (rms, high_pass) = accumulator.into_envelopes();
            estimate_bpm_envelopes_with_diagnostics(&rms, &high_pass)
        };

        // This reproduces the mixed A-minor chord and short 1.2kHz onset used
        // by the isolated qualification profile; the ordinary RMS lane alone
        // aliases chord beating to a faster false candidate.
        let (high_click, _) = analyze(20, 120.0, [220.0, 261.63, 329.63], 1_200.0, 0.012);
        let high_click = high_click.expect("broadband 120 BPM click should be detected");
        assert!((high_click.bpm - 120.0).abs() <= 1.0, "{high_click:?}");

        // A different chord and tempo verify the selected source doesn't
        // simply return the fixture's nominal 120 BPM.
        let (different_tempo, _) = analyze(24, 90.0, [130.81, 164.81, 196.0], 1_200.0, 0.012);
        let different_tempo = different_tempo.expect("90 BPM C-major click should be detected");
        assert!(
            (different_tempo.bpm - 90.0).abs() <= 1.0,
            "{different_tempo:?}"
        );

        // A bass-only pulse exercises the ordinary energy lane and guards
        // against requiring bright percussion for every valid rhythm.
        let (low_kick, _) = analyze(24, 90.0, [0.0, 0.0, 0.0], 80.0, 0.08);
        let low_kick = low_kick.expect("90 BPM low kick should be detected");
        assert!((low_kick.bpm - 90.0).abs() <= 1.0, "{low_kick:?}");

        let (steady_chord, diagnostics) = analyze(20, 120.0, [220.0, 261.63, 329.63], 0.0, 0.0);
        assert!(
            steady_chord.is_none(),
            "stationary chord was labeled rhythmic"
        );
        assert_eq!(
            diagnostics.rejection_reason,
            Some("no_confident_transient_pattern")
        );
    }

    #[test]
    fn silence_and_deterministic_noise_do_not_receive_tempo_confidence() {
        let mut silence = BpmEnvelopeAccumulator::default();
        let mut noise = BpmEnvelopeAccumulator::default();
        let mut state = 0x1f2e_3d4cu32;
        for _ in 0..BPM_SAMPLE_RATE as usize * 24 {
            silence.push(0.0);
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let sample = (state as i32 as f64 / i32::MAX as f64) * 0.2;
            noise.push(sample);
        }
        silence.finish_frame();
        noise.finish_frame();
        let silence_envelopes = silence.into_envelopes();
        let noise_envelopes = noise.into_envelopes();
        assert!(estimate_bpm_envelopes_with_diagnostics(
            &silence_envelopes.0,
            &silence_envelopes.1
        )
        .0
        .is_none());
        assert!(
            estimate_bpm_envelopes_with_diagnostics(&noise_envelopes.0, &noise_envelopes.1)
                .0
                .is_none()
        );
    }

    #[test]
    fn detected_bpm_never_replaces_catalog_bpm() {
        let catalog = Track {
            bpm: Some(123.5),
            ..Track::default()
        };
        let result = add_bpm_analysis(
            &catalog,
            Some(BpmAnalysis {
                bpm: 128.0,
                confidence: 0.91,
                related_tempo_bpm: None,
            }),
            None,
            None,
        );
        assert_eq!(result.bpm, Some(123.5));
        assert!(result.provenance.get("bpmAnalysis").is_none());
    }

    fn periodic_pulse_envelope(bpm: f64, seconds: usize) -> Vec<f64> {
        let mut envelope = vec![0.0; seconds * 100];
        let period_frames = 6000.0 / bpm;
        let pulses = (envelope.len() as f64 / period_frames).floor() as usize;
        for pulse in 0..pulses {
            let frame = (pulse as f64 * period_frames).round() as usize;
            if let Some(value) = envelope.get_mut(frame) {
                *value = 1.0;
            }
        }
        envelope
    }

    #[test]
    fn unrelated_fast_peak_does_not_replace_stronger_tempo() {
        let mut envelope = vec![0.0; 3200];
        for frame in (0..envelope.len()).step_by(43) {
            envelope[frame] += 1.0;
        }
        for frame in (0..envelope.len()).step_by(32) {
            envelope[frame] += 0.7;
        }
        let estimate = estimate_bpm(&envelope).expect("dominant regular tempo");
        assert!(
            (estimate.bpm - 6000.0 / 43.0).abs() < 1.0,
            "an unrelated faster rhythm replaced the stronger tempo: {estimate:?}"
        );
    }

    #[test]
    fn bpm_local_peaks_recover_fast_periods_and_expose_octave_ambiguity() {
        for bpm in [60.0, 63.0, 75.0, 90.0, 120.0, 150.0, 180.0, 196.0] {
            let estimate = estimate_bpm(&periodic_pulse_envelope(bpm, 32))
                .unwrap_or_else(|| panic!("regular {bpm} BPM pulses should be estimated"));
            let tolerance = if bpm >= 180.0 { 3.0 } else { 1.0 };
            assert!(
                (estimate.bpm - bpm).abs() <= tolerance,
                "expected {bpm}, got {estimate:?}"
            );
        }

        let ambiguous = estimate_bpm(&periodic_pulse_envelope(120.0, 32)).unwrap();
        assert!((ambiguous.bpm - 120.0).abs() <= 1.0, "{ambiguous:?}");
        assert!(
            (ambiguous.related_tempo_bpm.unwrap_or_default() - 60.0).abs() <= 1.0,
            "{ambiguous:?}"
        );

        let mut slow_with_weak_subbeats = vec![0.0; 3200];
        for beat in 0..32 {
            let main = beat * 100;
            slow_with_weak_subbeats[main] = [1.0, 0.8, 0.9, 0.7][beat % 4];
            let jitter = [0_i32, 1, -1, 2, -2][beat % 5];
            let subbeat = (main as i32 + 50 + jitter) as usize;
            slow_with_weak_subbeats[subbeat] = 0.25;
        }
        for (index, value) in slow_with_weak_subbeats.iter_mut().enumerate() {
            *value += ((index * 37 % 101) as f64 / 101.0) * 0.015;
        }
        let slow =
            estimate_bpm(&slow_with_weak_subbeats).expect("regular main beats remain detectable");
        assert!(
            (slow.bpm - 60.0).abs() <= 1.0,
            "weak jittered subdivisions became the tempo: {slow:?}"
        );
        assert!(
            slow.related_tempo_bpm.is_none(),
            "weak subdivisions should not be presented as an equally likely tempo: {slow:?}"
        );
    }

    #[test]
    fn bpm_diagnostics_explain_abstention_without_creating_a_tempo() {
        let short = vec![0.0; 100];
        let (estimate, diagnostics) = estimate_bpm_with_diagnostics(&short);
        assert!(estimate.is_none());
        assert_eq!(
            diagnostics.rejection_reason,
            Some("insufficient_period_coverage")
        );

        let silent = vec![0.0; 1000];
        let (estimate, diagnostics) = estimate_bpm_with_diagnostics(&silent);
        assert!(estimate.is_none());
        assert_eq!(diagnostics.rejection_reason, Some("no_onset_energy"));
        let track = add_bpm_analysis(&Track::default(), estimate, Some(diagnostics), None);
        assert!(track.bpm.is_none());
        assert_eq!(
            track.provenance["bpmAnalysis"]["status"],
            "no confident estimate"
        );
        assert_eq!(
            track.provenance["bpmAnalysis"]["diagnostics"]["rejectionReason"],
            "no_onset_energy"
        );
    }

    #[test]
    fn automatic_source_reported_fields_are_scoped_without_claiming_user_approval() {
        let mut metadata = Track::default();
        metadata.provenance = serde_json::json!({"source":"exact_source_reported_metadata","identityStatus":"source_reported_unverified","sourceReportedFields":["artist","album","label"]});
        assert!(autotag_field_approved(&metadata, "artist"));
        assert!(autotag_field_approved(&metadata, "album"));
        assert!(!autotag_field_approved(&metadata, "label"));
        assert!(!autotag_field_approved(&metadata, "title"));
        assert!(metadata.provenance.get("userApprovedFields").is_none());
        metadata.provenance["source"] = serde_json::json!("catalog lookup");
        assert!(!autotag_field_approved(&metadata, "artist"));
    }

    fn source_reported_test_track() -> Track {
        Track {
            id: "youtube:video-123".into(),
            provider: "youtube".into(),
            provider_id: "video-123".into(),
            source_url: "https://youtube.com/watch?v=video-123".into(),
            ..Track::default()
        }
    }

    fn source_reported_test_metadata() -> Track {
        let marker = serde_json::json!({
            "identityStatus":"source_reported_unverified",
            "provider":"youtube",
            "providerId":"video-123",
            "sourceUrl":"https://youtube.com/watch?v=video-123",
            "origin":"ytDlpFullInfo",
            "fields":["artist","album"]
        });
        Track {
            artist: "Los Niños de Sara".into(),
            album: Some("Gipsyolé".into()),
            provenance: serde_json::json!({
                "source":"exact_source_reported_metadata",
                "identityStatus":"source_reported_unverified",
                "sourceReportedFields":["artist","album"],
                "sourceReportedMetadata":marker
            }),
            ..Track::default()
        }
    }

    #[test]
    fn source_reported_provenance_requires_exact_stable_source_identity() {
        let source = source_reported_test_track();
        let metadata = source_reported_test_metadata();
        assert!(source_reported_metadata_provenance(&source, &metadata).is_some());

        let mut stale = metadata.clone();
        stale.provenance["sourceReportedMetadata"]["sourceUrl"] =
            serde_json::json!("https://youtube.com/watch?v=other-video");
        assert!(source_reported_metadata_provenance(&source, &stale).is_none());

        let mut unsupported_field = metadata.clone();
        unsupported_field.provenance["sourceReportedFields"] = serde_json::json!(["providerId"]);
        assert!(source_reported_metadata_provenance(&source, &unsupported_field).is_none());

        let mut tampered_inner_status = metadata.clone();
        tampered_inner_status.provenance["sourceReportedMetadata"]["identityStatus"] =
            serde_json::json!("catalog_verified");
        assert!(source_reported_metadata_provenance(&source, &tampered_inner_status).is_none());
    }

    #[tokio::test]
    async fn source_reported_marker_is_in_returned_asset_and_committed_recovery_journal() {
        let directory = tempfile::tempdir().unwrap();
        let library = fs::canonicalize(directory.path()).unwrap();
        let settings = Settings {
            music_directory: library.to_string_lossy().into_owned(),
            ..Settings::default()
        };
        let path = library.join("source-reported-fixture.wav");
        let generated = Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=3",
                "-c:a",
                "pcm_s16le",
            ])
            .arg(&path)
            .output()
            .await
            .unwrap();
        assert!(generated.status.success());
        let source_track = Track {
            artist: String::new(),
            title: "La Cubanita".into(),
            local_path: Some(path.to_string_lossy().into_owned()),
            ..source_reported_test_track()
        };
        let asset = LocalAsset {
            id: "asset-source-reported".into(),
            recording_id: source_track.id.clone(),
            path: path.to_string_lossy().into_owned(),
            hash: hash_file(&path).unwrap(),
            source_codec: "wav".into(),
            final_codec: "wav".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: None,
            channels: None,
            bit_depth: None,
            duration_seconds: Some(3.0),
            size_bytes: None,
            bitrate_origin: None,
            processing: "preserved".into(),
            track: source_track,
        };
        let metadata = source_reported_test_metadata();
        let expected_marker = metadata.provenance["sourceReportedMetadata"].clone();
        let updated = autotag_asset(&asset, &metadata, &settings).await.unwrap();
        assert_eq!(updated.track.artist, "Los Niños de Sara");
        assert_eq!(updated.track.album.as_deref(), Some("Gipsyolé"));
        assert_eq!(
            updated.track.provenance["sourceReportedMetadata"],
            expected_marker
        );

        let recovered = recover_retag_journals(&settings).unwrap();
        assert_eq!(recovered.len(), 1);
        assert_eq!(
            recovered[0].1.track.provenance["sourceReportedMetadata"],
            expected_marker
        );
    }

    #[tokio::test]
    async fn force_recomputes_provider_bpm_and_key_but_preserves_manual_values_and_blanks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("silence.wav");
        let generated = Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "anullsrc=r=44100:cl=stereo:d=3",
                "-c:a",
                "pcm_s16le",
            ])
            .arg(&path)
            .output()
            .await
            .unwrap();
        assert!(
            generated.status.success(),
            "{}",
            String::from_utf8_lossy(&generated.stderr)
        );
        let settings = Settings::default();
        let provider = Track {
            title: "Analysis fixture".into(),
            artist: "Fixture performer".into(),
            bpm: Some(60.2),
            key: Some("Dm".into()),
            provenance: serde_json::json!({"bpmAnalysis":{"source":"provider"},"keyAnalysis":{"source":"provider"}}),
            ..Track::default()
        };
        let ordinary = analyze_missing_fields(
            &path,
            &provider,
            &settings,
            false,
            &crate::test_support::stub_key_analyzer(),
        )
        .await;
        assert_eq!(ordinary.bpm, Some(60.2));
        assert_eq!(ordinary.key.as_deref(), Some("Dm"));
        assert_eq!(ordinary.provenance["bpmAnalysis"]["source"], "provider");
        assert_eq!(ordinary.provenance["keyAnalysis"]["source"], "provider");

        let forced = analyze_missing_fields(
            &path,
            &provider,
            &settings,
            true,
            &crate::test_support::stub_key_analyzer(),
        )
        .await;
        assert_eq!(forced.bpm, None);
        assert_eq!(forced.key, None);
        assert_eq!(
            forced.provenance["bpmAnalysis"]["status"],
            "no confident estimate"
        );
        assert_eq!(
            forced.provenance["keyAnalysis"]["status"],
            "no_confident_estimate"
        );
        tag_media(&path, &provider, None).unwrap();
        tag_media(&path, &forced, None).unwrap();
        let inspected = inspect_local_file(&path, &settings).await.unwrap();
        assert_eq!(inspected.bpm, None);
        assert_eq!(inspected.key, None);

        let manual = Track {
            bpm: Some(133.0),
            key: Some("F#m".into()),
            provenance: serde_json::json!({"manualFields":{"bpm":true,"key":true}}),
            ..Track::default()
        };
        let forced_manual = analyze_missing_fields(
            &path,
            &manual,
            &settings,
            true,
            &crate::test_support::stub_key_analyzer(),
        )
        .await;
        assert_eq!(forced_manual.bpm, Some(133.0));
        assert_eq!(forced_manual.key.as_deref(), Some("F#m"));

        let manual_blank = Track {
            bpm: None,
            key: Some(String::new()),
            provenance: serde_json::json!({"manualFields":{"bpm":true,"key":true}}),
            ..Track::default()
        };
        let forced_blank = analyze_missing_fields(
            &path,
            &manual_blank,
            &settings,
            true,
            &crate::test_support::stub_key_analyzer(),
        )
        .await;
        assert_eq!(forced_blank.bpm, None);
        assert_eq!(forced_blank.key.as_deref(), Some(""));
    }

    #[tokio::test]
    async fn staged_download_is_tagged_in_place_and_leaves_no_copies() {
        use super::*;
        if std::process::Command::new("ffmpeg")
            .arg("-version")
            .output()
            .is_err()
        {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("Music");
        let settings = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            download_layout: crate::models::DownloadLayout::ArtistAlbum,
            ..Settings::default()
        };
        let job = "job-in-place";
        let stage = staging(&settings, job).unwrap();
        let make = |name: &str| {
            let path = stage.join(name);
            let out = std::process::Command::new("ffmpeg")
                .args([
                    "-nostdin",
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:duration=2",
                    "-c:a",
                    "flac",
                    "-y",
                ])
                .arg(&path)
                .output()
                .unwrap();
            assert!(out.status.success());
            path
        };
        let track = Track {
            id: "t".into(),
            provider: "youtube".into(),
            provider_id: "t".into(),
            artist: "Artist".into(),
            title: "Title".into(),
            ..Track::default()
        };
        let mut candidate = Candidate {
            id: "youtube:t".into(),
            provider: "youtube".into(),
            title: "Title".into(),
            url: "https://example.invalid/t".into(),
            ..Candidate::default()
        };
        let files_in =
            |dir: &Path| -> usize { fs::read_dir(dir).map(|d| d.flatten().count()).unwrap_or(0) };
        // Failure before tagging: the library is untouched and no tagged copy is left.
        let source = make("source.flac");
        candidate.duration_seconds = Some(600.0);
        let failed = finalize_download(
            &source,
            &track,
            &candidate,
            &settings,
            "source",
            job,
            &crate::test_support::stub_key_analyzer(),
        )
        .await;
        assert!(failed.is_err());
        assert!(
            source.exists(),
            "a refused download keeps its source for retry"
        );
        assert_eq!(files_in(&stage), 1);
        // Success: the source itself is tagged and published, nothing stays in staging.
        candidate.duration_seconds = None;
        let asset = finalize_download(
            &source,
            &track,
            &candidate,
            &settings,
            "source",
            job,
            &crate::test_support::stub_key_analyzer(),
        )
        .await
        .unwrap();
        assert!(Path::new(&asset.path).is_file());
        assert!(!source.exists());
        // The publication journal stays until the job commit acknowledges it.
        acknowledge_publication(&settings, job).unwrap();
        assert_eq!(files_in(&stage), 0, "no source or tagged copy remains");
        assert_eq!(hash_file(Path::new(&asset.path)).unwrap(), asset.hash);
    }

    #[tokio::test]
    async fn f4_soulseek_transfer_merges_tags_mbids_date_duration_before_placement() {
        use super::*;
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("peer-transfer.flac");
        let recording_mbid = "11111111-1111-4111-8111-111111111111";
        let release_mbid = "22222222-2222-4222-8222-222222222222";
        let generated = Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=2",
                "-c:a",
                "flac",
                "-metadata",
                "title=Tag Title",
                "-metadata",
                "artist=Embedded Artist",
                "-metadata",
                "album=Embedded Album",
                "-metadata",
                "album_artist=Embedded Album Artist",
                "-metadata",
                "track=3",
                "-metadata",
                "tracktotal=9",
                "-metadata",
                "disc=2",
                "-metadata",
                "disctotal=2",
                "-metadata",
                "date=2021-05-14",
                "-metadata",
                &format!("MUSICBRAINZ_TRACKID={recording_mbid}"),
                "-metadata",
                &format!("MUSICBRAINZ_ALBUMID={release_mbid}"),
                "-y",
            ])
            .arg(&source)
            .output()
            .await
            .unwrap();
        assert!(generated.status.success());

        let music_dir = dir.path().join("Music");
        let settings = Settings {
            music_directory: music_dir.to_string_lossy().into_owned(),
            download_layout: crate::models::DownloadLayout::ArtistAlbum,
            ..Settings::default()
        };
        let track = Track {
            id: "slskd:f4-fixture".into(),
            provider: "slskd".into(),
            provider_id: "f4-fixture".into(),
            source_url: "slskd://peer/file.flac".into(),
            title: "Original Search Title".into(),
            album_artist: Some("Manual Album Artist".into()),
            provenance: serde_json::json!({
                "catalogProvider": "slskd",
                "manualFields": { "albumArtist": true }
            }),
            ..Track::default()
        };
        let candidate = Candidate {
            id: "slskd:f4-fixture".into(),
            provider: "slskd".into(),
            title: "Original Search Title".into(),
            url: "slskd://peer/file.flac".into(),
            ..Candidate::default()
        };

        let asset = finalize_download_with_lyrics(
            &source,
            &track,
            &candidate,
            &settings,
            "source",
            "job-f4-1",
            settings.download_layout,
            None,
            &crate::test_support::open_store(&dir.path().join("db.sqlite")).unwrap(),
            &crate::test_support::stub_key_analyzer(),
        )
        .await
        .unwrap();

        // Source identity + non-empty title + manual albumArtist must stay untouched.
        assert_eq!(asset.track.id, "slskd:f4-fixture");
        assert_eq!(asset.track.provider, "slskd");
        assert_eq!(asset.track.source_url, "slskd://peer/file.flac");
        assert_eq!(asset.track.title, "Original Search Title");
        assert_eq!(
            asset.track.album_artist.as_deref(),
            Some("Manual Album Artist")
        );
        assert_eq!(asset.track.provenance["catalogProvider"], "slskd");

        // Missing fields + date + track/disc + MBIDs + duration filled BEFORE placement!
        assert_eq!(asset.track.artist, "Embedded Artist");
        assert_eq!(asset.track.album.as_deref(), Some("Embedded Album"));
        assert_eq!(asset.track.track_number, Some(3));
        assert_eq!(asset.track.disc_number, Some(2));
        assert_eq!(asset.track.release_date.as_deref(), Some("2021-05-14"));
        assert_eq!(
            asset.track.provenance["recordingId"].as_str(),
            Some(recording_mbid)
        );
        assert_eq!(
            asset.track.provenance["releaseId"].as_str(),
            Some(release_mbid)
        );
        assert!(asset.track.duration_seconds.is_some_and(|d| d >= 1.5));

        // Destination path must reflect merged artist/album before placement.
        let placed = Path::new(&asset.path);
        assert!(placed.exists());
        let placed_str = placed.to_string_lossy();
        assert!(placed_str.contains("Embedded Artist"));
        assert!(placed_str.contains("Embedded Album"));
    }
}

#[cfg(test)]
mod beat_grid_from_pcm_tests {
    use super::*;

    /// 40 s of 22.05 kHz mono: a kick on every beat (accent on the bar's first), first beat at 0.5 s.
    fn click_track(bpm: f64) -> Vec<f32> {
        let rate = 22_050usize;
        let mut pcm = vec![0.0f32; rate * 40];
        let period = 60.0 / bpm;
        let mut beat = 0usize;
        loop {
            let at = ((0.5 + beat as f64 * period) * rate as f64) as usize;
            if at + 2000 >= pcm.len() {
                break;
            }
            let gain = if beat % 4 == 0 { 1.0 } else { 0.6 };
            for k in 0..2000 {
                let t = k as f64 / rate as f64;
                pcm[at + k] +=
                    (gain * (std::f64::consts::TAU * 90.0 * t).sin() * (-t * 40.0).exp()) as f32;
            }
            beat += 1;
        }
        pcm
    }

    #[test]
    fn stream_pcm_yields_a_beat_grid_with_first_beat_and_downbeat() {
        let grid = beat_grid_from_pcm(&click_track(120.0)).expect("grid for a clear click track");
        assert_eq!(grid.version, 1);
        assert!(
            (grid.sections[0].bpm - 120.0).abs() < 1.5,
            "{:?}",
            grid.sections
        );
        assert!(
            (grid.first_beat_ms - 500.0).abs() < 60.0 || (grid.first_beat_ms % 500.0).abs() < 60.0,
            "{}",
            grid.first_beat_ms
        );
        assert_eq!(grid.beats_per_bar, 4);
        assert!(grid.downbeat_offset_ms.is_some());
        assert!(grid.validate(40.0).is_ok());
        // Per-beat storage: first beat plus ~500 ms gaps, one per beat after the first.
        assert_eq!(grid.beat_deltas_ms.len() + 1, grid.beat_count);
        assert!(
            grid.beat_count > 60 && grid.beat_deltas_ms.iter().all(|d| (480..=520).contains(d)),
            "{:?}",
            &grid.beat_deltas_ms[..8]
        );
        let json = serde_json::to_value(&grid).unwrap();
        assert!(json["beatDeltasMs"].is_array());
    }

    #[test]
    fn silence_has_no_grid() {
        assert!(beat_grid_from_pcm(&vec![0.0f32; 22_050 * 20]).is_none());
    }
}
