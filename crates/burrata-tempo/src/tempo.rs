//! Tempo, beat-grid and downbeat estimation from mono 22.05 kHz PCM.

use crate::onset::{onsets_while, Onsets, BANDS, FRAME_RATE};

/// Half an FFT to the centre, plus the measured lead of rising spectral
/// flux relative to a sharp attack (about three quarters of a hop).
const ONSET_LATENCY_SECONDS: f64 =
    crate::onset::FFT_SIZE as f64 / 2.0 / crate::onset::ANALYSIS_RATE + 0.007;

pub const MIN_BPM: f64 = 50.0;
pub const MAX_BPM: f64 = 220.0;

#[derive(Clone, Debug, PartialEq)]
pub struct TempoSection {
    pub start_seconds: f64,
    pub bpm: f64,
}

#[derive(Clone, Debug)]
pub struct TempoAnalysis {
    /// Precise tempo (sub-frame accuracy). Round only for display.
    pub bpm: f64,
    /// 0..1: agreement of periodicity, beat-grid regularity and band consensus.
    pub confidence: f64,
    /// The half- or double-time reading when the octave choice is not certain.
    pub octave_alternative_bpm: Option<f64>,
    /// 0..1 certainty that `bpm` is the right octave.
    pub octave_confidence: f64,
    /// Beat times in seconds from the start of the analysed audio.
    pub beats: Vec<f64>,
    pub beats_per_bar: u8,
    /// Index into `beats` of the first downbeat.
    pub downbeat_index: usize,
    pub downbeat_confidence: f64,
    /// Local tempo regions; one entry for steady tempo.
    pub sections: Vec<TempoSection>,
}

impl TempoAnalysis {
    /// Beat times (seconds) with tracker glitches repaired: a single beat more than 35% of the local period away from the midpoint of its
    /// neighbours is moved onto that midpoint, and a gap of about k periods (missed beats) is filled with k-1 evenly spaced beats.
    pub fn cleaned_beats(&self) -> Vec<f64> {
        clean_beats(&self.beats)
    }

    /// Per-beat storage: (first beat ms, millisecond deltas between consecutive cleaned beats). Deltas come from the rounded absolute
    /// times, so rounding never accumulates. None when fewer than two beats.
    pub fn beat_deltas_ms(&self) -> Option<(u32, Vec<u16>)> {
        let ms: Vec<u32> = self
            .cleaned_beats()
            .iter()
            .map(|b| (b * 1000.0).round().max(0.0) as u32)
            .collect();
        if ms.len() < 2 {
            return None;
        }
        let deltas = ms
            .windows(2)
            .map(|w| (w[1] - w[0]).min(u32::from(u16::MAX)) as u16)
            .collect();
        Some((ms[0], deltas))
    }

    pub fn first_beat_seconds(&self) -> Option<f64> {
        self.beats.first().copied()
    }
    pub fn first_downbeat_seconds(&self) -> Option<f64> {
        self.beats.get(self.downbeat_index).copied()
    }
}

/// Tunable parameters (kept together so the evaluation harness can sweep them).
#[derive(Clone, Debug)]
pub struct TempoParams {
    pub prior_center_bpm: f64,
    pub prior_sigma_octaves: f64,
    pub dp_tightness: f64,
    pub double_threshold: f64,
}

impl Default for TempoParams {
    fn default() -> Self {
        Self {
            prior_center_bpm: 115.0,
            prior_sigma_octaves: 1.0,
            dp_tightness: 100.0,
            double_threshold: 0.7,
        }
    }
}

pub fn analyze_tempo(samples: &[f32]) -> Option<TempoAnalysis> {
    analyze_tempo_with(samples, &TempoParams::default())
}

pub fn analyze_tempo_with(samples: &[f32], params: &TempoParams) -> Option<TempoAnalysis> {
    analyze_tempo_while(samples, params, &|| true)
}

pub fn analyze_tempo_while(
    samples: &[f32],
    params: &TempoParams,
    active: &dyn Fn() -> bool,
) -> Option<TempoAnalysis> {
    let onsets = onsets_while(samples, active)?;
    analyze_onsets(&onsets, params, active)
}

fn detrend(env: &[f32]) -> Vec<f32> {
    // Remove a ~1 s moving average, half-wave rectify, scale to unit deviation.
    let n = env.len();
    let half = (FRAME_RATE / 2.0) as usize;
    let mut prefix = vec![0.0f64; n + 1];
    for i in 0..n {
        prefix[i + 1] = prefix[i] + env[i] as f64;
    }
    let mut out = vec![0.0f32; n];
    for i in 0..n {
        let (a, b) = (i.saturating_sub(half), (i + half + 1).min(n));
        let mean = (prefix[b] - prefix[a]) / (b - a) as f64;
        out[i] = (env[i] as f64 - mean).max(0.0) as f32;
    }
    let sd = (out.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / n.max(1) as f64).sqrt();
    if sd > 1e-9 {
        for v in &mut out {
            *v /= sd as f32;
        }
    }
    out
}

/// Unbiased autocorrelation for lags `0..=max_lag`, normalised by lag 0.
fn autocorrelation(env: &[f32], max_lag: usize, active: &dyn Fn() -> bool) -> Option<Vec<f32>> {
    let n = env.len();
    let mut acf = vec![0.0f32; max_lag + 1];
    let zero: f64 = env.iter().map(|v| (*v as f64) * (*v as f64)).sum::<f64>() / n as f64;
    if zero <= 1e-12 {
        return Some(acf);
    }
    for lag in 0..=max_lag.min(n.saturating_sub(1)) {
        if !active() {
            return None;
        }
        let mut s = 0.0f32;
        for i in 0..n - lag {
            s += env[i] * env[i + lag];
        }
        acf[lag] = (s as f64 / (n - lag) as f64 / zero) as f32;
    }
    Some(acf)
}

fn lag_to_bpm(lag: f64) -> f64 {
    60.0 * FRAME_RATE / lag
}

fn bpm_to_lag(bpm: f64) -> f64 {
    60.0 * FRAME_RATE / bpm
}

fn at(acf: &[f32], lag: f64) -> f32 {
    let i = lag.floor() as usize;
    if i + 1 >= acf.len() {
        return 0.0;
    }
    let f = (lag - i as f64) as f32;
    acf[i] * (1.0 - f) + acf[i + 1] * f
}

/// Comb salience of beat period `lag` (frames): the period and its bar-level multiples.
fn salience(acf: &[f32], lag: f64) -> f32 {
    at(acf, lag) + 0.5 * at(acf, lag * 2.0) + 0.25 * at(acf, lag * 4.0)
}

fn analyze_onsets(
    onsets: &Onsets,
    params: &TempoParams,
    active: &dyn Fn() -> bool,
) -> Option<TempoAnalysis> {
    let n = onsets.combined.len();
    if (n as f64) < FRAME_RATE * 8.0 {
        return None;
    }
    analyze_frames(onsets, params, active)
}

pub(crate) fn analyze_frames(
    onsets: &Onsets,
    params: &TempoParams,
    active: &dyn Fn() -> bool,
) -> Option<TempoAnalysis> {
    let combined = detrend(&onsets.combined);
    if combined.iter().all(|v| *v == 0.0) {
        return None;
    }
    let max_lag = (bpm_to_lag(MIN_BPM) * 4.0) as usize + 2;
    let acf = autocorrelation(&combined, max_lag, active)?;
    let band_acfs: Vec<Vec<f32>> = (0..BANDS)
        .map(|b| autocorrelation(&detrend(&onsets.bands[b]), max_lag, active))
        .collect::<Option<_>>()?;

    let (lag_lo, lag_hi) = (bpm_to_lag(MAX_BPM), bpm_to_lag(MIN_BPM));
    // Salience curve over integer-ish lags with a finer 0.25 frame step.
    let steps = ((lag_hi - lag_lo) * 4.0) as usize;
    let lags: Vec<f64> = (0..=steps).map(|i| lag_lo + i as f64 / 4.0).collect();
    let comb: Vec<f32> = lags.iter().map(|l| salience(&acf, *l)).collect();
    let band_sal: Vec<Vec<f32>> = band_acfs
        .iter()
        .map(|a| {
            let s: Vec<f32> = lags.iter().map(|l| salience(a, *l)).collect();
            let m = s.iter().cloned().fold(1e-9f32, f32::max);
            s.iter().map(|v| (v / m).max(0.0)).collect()
        })
        .collect();
    let cmax = comb.iter().cloned().fold(1e-9f32, f32::max);
    let prior = |bpm: f64| -> f64 {
        let d = (bpm / params.prior_center_bpm).log2() / params.prior_sigma_octaves;
        (-0.5 * d * d).exp()
    };
    let score: Vec<f64> = (0..lags.len())
        .map(|i| {
            let band_mean: f32 = band_sal.iter().map(|b| b[i]).sum::<f32>() / BANDS as f32;
            let s = 0.5 * (comb[i] / cmax).max(0.0) as f64 + 0.5 * band_mean as f64;
            s * prior(lag_to_bpm(lags[i]))
        })
        .collect();
    let best = (0..lags.len()).max_by(|a, b| score[*a].total_cmp(&score[*b]))?;
    let lag0 = refine_peak(&lags, &score, best);
    let mut bpm0 = lag_to_bpm(lag0);

    // Candidate octave set; choose the one whose beat grid explains the audio best.
    let mut beats_frames = track_while(&combined, bpm_to_lag(bpm0), params.dp_tightness, active);
    let mut octave_conf = 0.5;
    let mut alt = None;
    if beats_frames.len() >= 8 {
        // Evidence that the felt beat is twice as fast: strong onsets half-way between beats.
        let half_ratio = offbeat_ratio(&combined, &beats_frames, bpm_to_lag(bpm0));
        let slow = bpm0 < 100.0;
        if half_ratio > 0.0 {
            octave_conf = 1.0 - half_ratio.min(1.0);
        }
        if slow && half_ratio >= params.double_threshold && params.double_threshold > 0.0 {
            let doubled = bpm0 * 2.0;
            if doubled <= MAX_BPM {
                alt = Some(bpm0);
                bpm0 = doubled;
                beats_frames =
                    track_while(&combined, bpm_to_lag(bpm0), params.dp_tightness, active);
            }
        }
    }
    if beats_frames.len() < 4 {
        return None;
    }
    let beats: Vec<f64> = beats_frames
        .iter()
        .map(|f| subframe_peak(&combined, *f) / FRAME_RATE + ONSET_LATENCY_SECONDS)
        .collect();
    let (bpm, sections) = refine_tempo(&beats, bpm0);
    // Octave alternative: the neighbouring octave if the salience supports it.
    if alt.is_none() {
        for cand in [bpm * 0.5, bpm * 2.0] {
            if (MIN_BPM..=MAX_BPM).contains(&cand) {
                let idx = lags
                    .iter()
                    .position(|l| *l >= bpm_to_lag(cand))
                    .unwrap_or(0);
                if score[idx] >= 0.6 * score[best] {
                    alt = Some(cand);
                }
            }
        }
    }
    let (beats_per_bar, downbeat_index, downbeat_confidence) = find_downbeat(onsets, &beats_frames);
    // Compare the mean flux within four frames of each beat with the
    // entire interval. A smooth pad can have very regular subdivisions
    // without any excess onset energy on the proposed beat.
    let mut near = 0.;
    let mut total = 0.;

    for pair in beats_frames.windows(2) {
        let span = &onsets.combined[pair[0]..pair[1]];
        let width = 4.min(span.len() / 2);
        if width == 0 {
            continue;
        }
        near += span[..width]
            .iter()
            .chain(&span[span.len() - width..])
            .sum::<f32>() as f64
            / (2 * width) as f64;
        total += span.iter().sum::<f32>() as f64 / span.len() as f64;
    }
    let contrast = near / total.max(1e-9);
    let regularity = ibi_regularity(&beats);
    let acf_peak =
        acf[(bpm_to_lag(bpm).round() as usize).min(acf.len() - 1)].clamp(0.0, 1.0) as f64;
    let confidence = (0.5 * regularity + 0.5 * (acf_peak * 2.0).min(1.0)).clamp(0.0, 1.0);
    // Full weight at 25% excess. Regularity alone can reflect the DP
    // spacing penalty, especially on sustained or unmetered audio.
    let confidence = confidence * ((contrast - 1.) / 0.25).clamp(0., 1.);
    Some(TempoAnalysis {
        bpm,
        confidence,
        octave_alternative_bpm: alt,
        octave_confidence: octave_conf,
        beats,
        beats_per_bar,
        downbeat_index,
        downbeat_confidence,
        sections,
    })
}

fn refine_peak(lags: &[f64], score: &[f64], i: usize) -> f64 {
    if i == 0 || i + 1 >= lags.len() {
        return lags[i];
    }
    let (a, b, c) = (score[i - 1], score[i], score[i + 1]);
    let denom = a - 2.0 * b + c;
    if denom.abs() < 1e-12 {
        return lags[i];
    }
    lags[i] + (0.5 * (a - c) / denom).clamp(-1.0, 1.0) * 0.25
}

/// Ellis-style dynamic-programming beat tracker. Returns beat frame indices.
pub fn track_beats(env: &[f32], period: f64, tightness: f64) -> Vec<usize> {
    track_while(env, period, tightness, &|| true)
}

fn track_while(env: &[f32], period: f64, tightness: f64, active: &dyn Fn() -> bool) -> Vec<usize> {
    let n = env.len();
    let mut cum = vec![0.0f64; n];
    let mut prev = vec![usize::MAX; n];
    let lo = (period / 2.0).round().max(1.0) as usize;
    let hi = (period * 2.0).round() as usize;
    let penalty: Vec<f64> = (0..=hi)
        .map(|d| {
            if d == 0 {
                f64::INFINITY
            } else {
                tightness * (d as f64 / period).ln().powi(2)
            }
        })
        .collect();
    for t in 0..n {
        if t % 128 == 0 && !active() {
            return Vec::new();
        }
        let mut best = f64::NEG_INFINITY;
        let mut best_p = usize::MAX;
        if t >= lo {
            let start = t.saturating_sub(hi);
            for p in start..=(t - lo) {
                let v = cum[p] - penalty[t - p];
                if v > best {
                    best = v;
                    best_p = p;
                }
            }
        }
        if best_p != usize::MAX && best > 0.0 {
            cum[t] = env[t] as f64 + best;
            prev[t] = best_p;
        } else {
            cum[t] = env[t] as f64;
        }
    }
    // Start the backtrace from the best cumulative score in the last period.
    let tail = n.saturating_sub(period as usize + 1);
    let Some(mut t) = (tail..n).max_by(|a, b| cum[*a].total_cmp(&cum[*b])) else {
        return Vec::new();
    };
    let mut beats = vec![t];
    while prev[t] != usize::MAX {
        t = prev[t];
        beats.push(t);
    }
    beats.reverse();
    beats
}

fn subframe_peak(env: &[f32], frame: usize) -> f64 {
    let lo = frame.saturating_sub(2);
    let hi = (frame + 2).min(env.len() - 1);
    let p = (lo..=hi)
        .max_by(|a, b| env[*a].total_cmp(&env[*b]))
        .unwrap_or(frame);
    if p == 0 || p + 1 >= env.len() {
        return p as f64;
    }
    let (a, b, c) = (env[p - 1] as f64, env[p] as f64, env[p + 1] as f64);
    let d = a - 2.0 * b + c;
    if d.abs() < 1e-9 {
        p as f64
    } else {
        p as f64 + (0.5 * (a - c) / d).clamp(-0.5, 0.5)
    }
}

/// Mean onset at the midpoints between beats relative to mean onset at beats.
fn offbeat_ratio(env: &[f32], beats: &[usize], period: f64) -> f64 {
    let peak = |centre: f64| -> f64 {
        let c = centre.round() as isize;
        (c - 2..=c + 2)
            .filter(|i| *i >= 0 && (*i as usize) < env.len())
            .map(|i| env[i as usize] as f64)
            .fold(0.0, f64::max)
    };
    let on: f64 = beats.iter().map(|b| peak(*b as f64)).sum::<f64>() / beats.len() as f64;
    let off: f64 = beats
        .iter()
        .map(|b| peak(*b as f64 + period / 2.0))
        .sum::<f64>()
        / beats.len() as f64;
    if on <= 1e-9 {
        0.0
    } else {
        off / on
    }
}

fn median(v: &mut Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.total_cmp(b));
    v[v.len() / 2]
}

fn refine_tempo(beats: &[f64], fallback: f64) -> (f64, Vec<TempoSection>) {
    let window = 24usize.min(beats.len());
    let slope = |s: &[f64]| -> f64 {
        // Least-squares slope of beat time against beat index.
        let n = s.len() as f64;
        let mx = (n - 1.0) / 2.0;
        let my = s.iter().sum::<f64>() / n;
        let (mut num, mut den) = (0.0, 0.0);
        for (i, y) in s.iter().enumerate() {
            num += (i as f64 - mx) * (y - my);
            den += (i as f64 - mx).powi(2);
        }
        if den > 0.0 {
            num / den
        } else {
            0.0
        }
    };
    let mut locals = Vec::new();
    let mut i = 0;
    while i + window <= beats.len() {
        let period = slope(&beats[i..i + window]);
        if period > 0.0 {
            locals.push((beats[i], 60.0 / period));
        }
        i += (window / 3).max(1);
    }
    if locals.is_empty() {
        return (
            fallback,
            vec![TempoSection {
                start_seconds: beats[0],
                bpm: fallback,
            }],
        );
    }
    let mut all: Vec<f64> = locals.iter().map(|l| l.1).collect();
    let global = median(&mut all);
    // Sections: group consecutive local tempos that stay within 4% of the group median.
    let mut sections: Vec<TempoSection> = Vec::new();
    let mut group: Vec<(f64, f64)> = Vec::new();
    let mut pending = 0;
    for l in &locals {
        if group.is_empty() {
            group.push(*l);
            continue;
        }
        let mut g: Vec<f64> = group.iter().map(|x| x.1).collect();
        let gm = median(&mut g);
        if (l.1 / gm - 1.0).abs() > 0.04 {
            pending += 1;
            if pending >= 4 && group.len() >= 4 {
                sections.push(TempoSection {
                    start_seconds: group[0].0,
                    bpm: gm,
                });
                group = vec![*l];
                pending = 0;
            }
        } else {
            pending = 0;
            group.push(*l);
        }
    }
    let mut g: Vec<f64> = group.iter().map(|x| x.1).collect();
    sections.push(TempoSection {
        start_seconds: group[0].0,
        bpm: median(&mut g),
    });
    if sections.len() == 1 {
        sections[0].bpm = global;
    }
    (global, sections)
}

fn local_period(b: &[f64], i: usize) -> f64 {
    let lo = i.saturating_sub(6);
    let hi = (i + 6).min(b.len() - 1);
    let mut d: Vec<f64> = b[lo..=hi]
        .windows(2)
        .map(|w| w[1] - w[0])
        .filter(|x| *x > 0.0)
        .collect();
    if d.is_empty() {
        return 0.5;
    }
    median(&mut d)
}

pub fn clean_beats(beats: &[f64]) -> Vec<f64> {
    if beats.len() < 4 {
        return beats.to_vec();
    }
    // 1. Fill gaps of about k periods (missed beats); 2. move single displaced beats onto the midpoint of their neighbours.
    let mut filled = Vec::with_capacity(beats.len());
    for i in 0..beats.len() {
        filled.push(beats[i]);
        if i + 1 < beats.len() {
            let period = local_period(beats, i);
            let gap = beats[i + 1] - beats[i];
            if period > 0.0
                && gap > 1.6 * period
                && (gap / period - (gap / period).round()).abs() < 0.3
            {
                let k = (gap / period).round() as usize;
                for j in 1..k {
                    filled.push(beats[i] + gap * j as f64 / k as f64);
                }
            }
        }
    }
    let mut b = filled;
    for i in 1..b.len() - 1 {
        let period = local_period(&b, i);
        let pred = (b[i - 1] + b[i + 1]) / 2.0;
        if (b[i] - pred).abs() > 0.35 * period {
            b[i] = pred;
        }
    }
    b
}

fn ibi_regularity(beats: &[f64]) -> f64 {
    if beats.len() < 4 {
        return 0.0;
    }
    let mut ibi: Vec<f64> = beats.windows(2).map(|w| w[1] - w[0]).collect();
    let m = median(&mut ibi.clone());
    let ok = ibi.iter().filter(|x| (**x / m - 1.0).abs() < 0.08).count();
    ibi.clear();
    ok as f64 / (beats.len() - 1) as f64
}

/// Pick the beat phase (and 3 vs 4 beats per bar) whose beats carry the most low-band energy.
fn find_downbeat(onsets: &Onsets, beats: &[usize]) -> (u8, usize, f64) {
    let at_beat = |f: usize| -> f64 {
        let lo = f.saturating_sub(2);
        let hi = (f + 2).min(onsets.combined.len() - 1);
        (lo..=hi)
            .map(|i| {
                (onsets.bands[0][i] + onsets.bands[1][i]) as f64 + 0.5 * onsets.combined[i] as f64
            })
            .fold(0.0, f64::max)
    };
    let strengths: Vec<f64> = beats.iter().map(|b| at_beat(*b)).collect();
    let mean = strengths.iter().sum::<f64>() / strengths.len().max(1) as f64;
    let phase_score = |m: usize| -> (usize, f64, f64) {
        let mut sums = vec![0.0; m];
        let mut counts = vec![0usize; m];
        for (i, s) in strengths.iter().enumerate() {
            sums[i % m] += s;
            counts[i % m] += 1;
        }
        let means: Vec<f64> = (0..m).map(|k| sums[k] / counts[k].max(1) as f64).collect();
        let best = (0..m)
            .max_by(|a, b| means[*a].total_cmp(&means[*b]))
            .unwrap();
        let rest = (means.iter().sum::<f64>() - means[best]) / (m - 1) as f64;
        (
            best,
            means[best] / rest.max(1e-9),
            means[best] / mean.max(1e-9),
        )
    };
    let (p4, r4, _) = phase_score(4);
    let (p3, r3, _) = phase_score(3);
    // Waltz time only when three-beat accenting is clearly stronger than four-beat.
    if r3 > 1.35 * r4 && r3 > 1.3 {
        (3, p3, ((r3 - 1.0) / 1.0).clamp(0.0, 1.0))
    } else {
        (4, p4, ((r4 - 1.0) / 0.6).clamp(0.0, 1.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Kick + off-beat hat pattern at `bpm`, mono 22.05 kHz.
    pub(super) fn drum_loop(bpm: f64, seconds: f64) -> Vec<f32> {
        let rate = 22050.0;
        let n = (rate * seconds) as usize;
        let mut x = vec![0.0f32; n];
        let beat = 60.0 / bpm;
        let mut t = 0.3;
        let mut i = 0;
        while t < seconds - 0.2 {
            let start = (t * rate) as usize;
            let (amp, freq, len) = if i % 4 == 0 {
                (0.9, 55.0, 2500)
            } else {
                (0.5, 70.0, 2000)
            };
            for k in 0..len.min(n - start) {
                let tt = k as f64 / rate;
                x[start + k] +=
                    (amp * (-tt * 28.0).exp() * (std::f64::consts::TAU * freq * tt).sin()) as f32;
            }
            let hat = ((t + beat / 2.0) * rate) as usize;
            for k in 0..400.min(n.saturating_sub(hat)) {
                x[hat + k] += if k % 2 == 0 { 0.2 } else { -0.2 } * (-(k as f32) / 90.0).exp();
            }
            t += beat;
            i += 1;
        }
        x
    }

    #[test]
    fn recovers_fractional_tempo_beat_grid_and_downbeat() {
        for bpm in [90.0, 123.97, 140.0] {
            let a = analyze_tempo(&drum_loop(bpm, 40.0)).unwrap();
            assert!((a.bpm - bpm).abs() < 0.6, "{bpm}: {}", a.bpm);
            assert!(a.confidence > 0.6, "{bpm}: {}", a.confidence);
            let first = a.first_beat_seconds().unwrap();
            let phase = (first - 0.3).rem_euclid(60.0 / bpm);
            assert!(
                phase < 0.03 || (60.0 / bpm - phase) < 0.03,
                "{bpm}: first beat {first}"
            );
            assert_eq!(a.beats_per_bar, 4);
            assert_eq!(a.sections.len(), 1);
        }
    }

    #[test]
    fn clean_beats_repairs_a_half_period_outlier_and_a_missed_beat() {
        let mut b: Vec<f64> = (0..20).map(|i| 1.0 + i as f64 * 0.5).collect();
        b[8] += 0.25; // one beat landed on the hat
        b.remove(14); // one beat missed
        let c = clean_beats(&b);
        assert_eq!(c.len(), 20);
        for (i, t) in c.iter().enumerate() {
            assert!((t - (1.0 + i as f64 * 0.5)).abs() < 0.01, "{i}: {t}");
        }
    }

    #[test]
    fn rejects_silence_and_short_input() {
        assert!(analyze_tempo(&vec![0.0; 22050 * 30]).is_none());
        assert!(analyze_tempo(&drum_loop(120.0, 5.0)).is_none());
    }

    /// A drifting recording (120 -> 126 BPM linearly over 180 s): how far does a stored constant/sectioned grid drift from the real beats,
    /// compared with the per-beat positions the tracker also finds? Numbers are printed (cargo test -- --nocapture) for the design decision
    /// "store per-beat positions"; the assertions only pin the qualitative result.
    #[test]
    fn drifting_tempo_grid_error_versus_per_beat_positions() {
        let (rate, seconds) = (22050.0, 180.0);
        let n = (rate * seconds) as usize;
        let mut x = vec![0.0f32; n];
        let mut truth = Vec::new();
        let (mut t, mut i) = (0.3, 0usize);
        while t < seconds - 0.4 {
            truth.push(t);
            let start = (t * rate) as usize;
            let (amp, freq, len) = if i % 4 == 0 {
                (0.9, 55.0, 2500)
            } else {
                (0.5, 70.0, 2000)
            };
            for k in 0..len.min(n - start) {
                let tt = k as f64 / rate;
                x[start + k] +=
                    (amp * (-tt * 28.0).exp() * (std::f64::consts::TAU * freq * tt).sin()) as f32;
            }
            let bpm = 120.0 + 6.0 * t / seconds;
            t += 60.0 / bpm;
            i += 1;
        }
        let a = analyze_tempo(&x).expect("analysis");
        // Constant/sectioned grid as the app reconstructs it: first beat, then each section's tempo.
        let first = a.first_beat_seconds().unwrap();
        let k0 = truth
            .iter()
            .position(|b| (b - first).abs() < 0.1)
            .unwrap_or(0);
        let mut worst_grid: f64 = 0.0;
        for (k, tr) in truth.iter().enumerate().skip(k0) {
            let idx = (k - k0) as f64;
            let mut pos = first;
            let mut left = idx;
            for w in 0..a.sections.len() {
                let end_t = a
                    .sections
                    .get(w + 1)
                    .map(|s| s.start_seconds)
                    .unwrap_or(f64::INFINITY);
                let period = 60.0 / a.sections[w].bpm;
                let beats_here = ((end_t - pos) / period).max(0.0).floor();
                if left <= beats_here || w + 1 == a.sections.len() {
                    pos += left * period;
                    break;
                }
                pos += beats_here * period;
                left -= beats_here;
            }
            worst_grid = worst_grid.max((pos - tr).abs());
        }
        let mut errs: Vec<f64> = a
            .beats
            .iter()
            .map(|b| {
                truth
                    .iter()
                    .map(|tr| (tr - b).abs())
                    .fold(f64::INFINITY, f64::min)
            })
            .collect();
        errs.sort_by(|x, y| x.partial_cmp(y).unwrap());
        let worst_beats = *errs.last().unwrap();
        let p95 = errs[(errs.len() as f64 * 0.95) as usize];
        // What is actually stored: the cleaned beats, delta-encoded in whole milliseconds.
        let (first_ms, deltas) = a.beat_deltas_ms().unwrap();
        let mut abs = first_ms as f64 / 1000.0;
        let mut stored = vec![abs];
        for d in &deltas {
            abs += f64::from(*d) / 1000.0;
            stored.push(abs);
        }
        let mut stored_errs: Vec<f64> = stored
            .iter()
            .filter(|b| **b <= truth.last().unwrap() + 0.1)
            .map(|b| {
                truth
                    .iter()
                    .map(|tr| (tr - b).abs())
                    .fold(f64::INFINITY, f64::min)
            })
            .collect();
        stored_errs.sort_by(|x, y| x.partial_cmp(y).unwrap());
        let stored_max = *stored_errs.last().unwrap();
        eprintln!("STORED per-beat (cleaned, delta-ms) max error {:.0} ms, {} beats, {} bytes as u16 deltas", stored_max * 1000.0, stored.len(), deltas.len() * 2);
        for (i, b) in stored
            .iter()
            .enumerate()
            .filter(|(_, b)| **b <= truth.last().unwrap() + 0.1)
        {
            let e = truth
                .iter()
                .map(|tr| (tr - b).abs())
                .fold(f64::INFINITY, f64::min);
            if e > 0.03 {
                eprintln!(
                    "BAD beat {i} at {b:.3}s err {:.0} ms; neighbours {:?}",
                    e * 1000.0,
                    &stored[i.saturating_sub(2)..(i + 3).min(stored.len())]
                );
            }
        }
        assert!(
            stored_max < 0.030,
            "stored per-beat positions stay within 30 ms of the real beats: {stored_max}"
        );
        eprintln!(
            "per-beat tracker: median {:.0} ms, p95 {:.0} ms",
            errs[errs.len() / 2] * 1000.0,
            p95 * 1000.0
        );
        eprintln!(
            "DRIFT 120->126/180s: bpm={:.2} sections={} grid max error = {:.0} ms; per-beat tracker max error = {:.0} ms ({} beats)",
            a.bpm, a.sections.len(), worst_grid * 1000.0, worst_beats * 1000.0, a.beats.len()
        );
        // The constant/sectioned grid cannot follow a 5 % drift: it is off by more than a beat period's worth of tolerance.
        assert!(worst_grid > 0.3, "constant grid error {worst_grid}");
    }

    /// Cost of the whole-track tempo pass (single thread, release build): `cargo test --release -p burrata-tempo bench_ -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn bench_whole_track_tempo_cost() {
        for minutes in [4.0, 15.0, 60.0] {
            let x = drum_loop(123.0, minutes * 60.0);
            let t = std::time::Instant::now();
            let a = analyze_tempo(&x).expect("analysis");
            let el = t.elapsed().as_secs_f64();
            eprintln!("BENCH {minutes:>4} min of audio ({} MB f32 PCM): analyze_tempo {el:.2} s = {:.1}x realtime, {:.2}% of one core at 1x playback speed ({} beats)", x.len() * 4 / 1_000_000, minutes * 60.0 / el, el / (minutes * 60.0) * 100.0, a.beats.len());
        }
    }
}

#[test]
fn cancellation_inside_fft_blocks() {
    use std::cell::Cell;
    use std::time::Instant;
    let samples = vec![0.25; 22050 * 32];
    for key in [false, true] {
        // Compare stage-boundary cancellation with stopping at the next
        // frame. Both reach the same checkpoint inside the FFT loop.
        for interrupt in [false, true] {
            let calls = Cell::new(0);
            let requested = Cell::new(None);
            let active = || {
                calls.set(calls.get() + 1);
                if calls.get() == 32 {
                    requested.set(Some(Instant::now()));
                }
                !interrupt || calls.get() < 32
            };
            let result = if key {
                crate::key::estimate_key_while(&samples, &Default::default(), &active).is_some()
            } else {
                analyze_tempo_while(&samples, &Default::default(), &active).is_some()
            };
            let elapsed = requested.get().unwrap().elapsed();
            eprintln!("key={key} interrupt={interrupt} cancellation to return {elapsed:?}");
            if interrupt {
                assert!(!result);
                assert_eq!(calls.get(), 32);
            } else {
                assert!(calls.get() > 32);
            }
        }
    }
}

#[test]
fn attack_grid_has_no_systematic_fft_lead() {
    let a = analyze_tempo(&tests::drum_loop(120., 16.)).unwrap();
    let bias = a
        .beats
        .iter()
        .map(|b| (b - 0.3 + 0.25).rem_euclid(0.5) - 0.25)
        .sum::<f64>()
        / a.beats.len() as f64;
    assert!(bias.abs() < 0.004, "{bias}");
}

#[test]
fn tiny_periodic_ripple_on_a_constant_bed_is_not_a_confident_grid() {
    let flux: Vec<f32> = (0..1600)
        .map(|i| if i % 55 == 0 { 1.05 } else { 1.0 })
        .collect();
    let onsets = Onsets {
        bands: vec![flux.clone(); BANDS],
        combined: flux,
    };
    let result = analyze_onsets(&onsets, &TempoParams::default(), &|| true).unwrap();
    assert!(result.confidence < 0.55, "{}", result.confidence);
}

/// Offline decoder comparison on 50 Hz activation probabilities. Interpolate
/// to the tracker hop rate. An activation already timestamps the event.
#[cfg(feature = "phase-eval")]
pub fn fit_activation(a: &[f32]) -> Vec<f64> {
    if a.len() < 400 {
        return Vec::new();
    }
    let n = ((a.len() - 1) as f64 * FRAME_RATE / 50.) as usize;
    let combined: Vec<f32> = (0..n)
        .map(|i| {
            let x = i as f64 * 50. / FRAME_RATE;
            let k = x as usize;
            a[k] + (a[k + 1] - a[k]) * x.fract() as f32
        })
        .collect();
    let onsets = Onsets {
        bands: vec![combined.clone(); BANDS],
        combined,
    };
    analyze_frames(&onsets, &TempoParams::default(), &|| true)
        .filter(|g| g.confidence >= 0.60)
        .map(|g| {
            g.cleaned_beats()
                .into_iter()
                .map(|t| t - ONSET_LATENCY_SECONDS)
                .filter(|t| *t >= 0.)
                .collect()
        })
        .unwrap_or_default()
}
