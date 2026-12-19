//! Verbatim copy of the pre-1218 BPM estimator (media.rs) used ONLY as the
//! baseline in the evaluation harness. Not shipped.
#![allow(dead_code)]
const BPM_SAMPLE_RATE: u32 = 8_000;
const BPM_FRAME_SAMPLES: usize = 80;
const BPM_HIGHPASS_ALPHA: f64 = 0.5334880910911033;
#[derive(Debug, Clone)]
pub struct BpmAnalysis {
    pub bpm: f64,
    pub confidence: f64,
    pub related_tempo_bpm: Option<f64>,
}
#[derive(Default)]
pub struct BpmDiagnostics {
    pub envelope_frames: usize,
    pub min_lag_frames: usize,
    pub max_lag_frames: usize,
    pub required_observations: usize,
    pub strongest_autocorrelation: Option<f64>,
    pub selected_lag_frames: Option<usize>,
    pub candidate_peaks: Vec<BpmPeakDiagnostic>,
    pub rejection_reason: Option<&'static str>,
}
pub struct BpmPeakDiagnostic {
    pub lag_frames: usize,
    pub bpm: f64,
    pub normalized_autocorrelation: f64,
    pub period_ratio_to_selected: Option<f64>,
}
/// Streaming onset accumulator. The ordinary RMS rise catches bass/percussive
/// beats; the high-passed lane emphasizes short broadband attacks when sustained
/// chord beating aliases into the ordinary onset envelope. Both lanes stay at
/// 100 frames/second and require no full decoded PCM buffer.
#[derive(Default)]
pub struct BpmEnvelopeAccumulator {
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
    pub fn push(&mut self, sample: f64) {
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

    pub fn finish_frame(&mut self) {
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

    pub fn into_envelopes(self) -> (Vec<f64>, Vec<f64>) {
        (self.envelope, self.high_pass_envelope)
    }
}

pub fn estimate_bpm_envelopes_with_diagnostics(
    envelope: &[f64],
    high_pass_envelope: &[f64],
) -> (Option<BpmAnalysis>, BpmDiagnostics) {
    let (standard, standard_diagnostics) = estimate_bpm_with_diagnostics(envelope);
    let (high_pass, high_pass_diagnostics) = estimate_bpm_with_diagnostics(high_pass_envelope);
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
