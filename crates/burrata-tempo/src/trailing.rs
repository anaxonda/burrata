//! Rolling spectral grid for consumed PCM. Each input block ends at a poll.
use crate::onset::{self, BANDS, FFT_SIZE, HOP};
use crate::tempo::{analyze_frames, TempoParams};

#[derive(Default)]
pub struct History {
    levels: [Vec<f32>; BANDS],
    group_delay: [Vec<f32>; BANDS],
    superflux: [Vec<f32>; BANDS],
    mean: Vec<f32>,
    attacks: Vec<bool>,
    spectra: std::collections::VecDeque<[f32; FFT_SIZE / 2]>,
    pending: Vec<f32>,
    previous: Option<f32>,
}

impl History {
    /// Even-sized 22.05 kHz mono blocks. Keep the fractional hop and
    /// unfinished FFT, normalizing only after selecting the current window.
    pub fn push(&mut self, pcm: &[f32], seconds: usize) -> Option<(f64, f64, f64)> {
        assert!(matches!(seconds, 12 | 20 | 30));
        assert_eq!(pcm.len() % 2, 0);
        for pair in pcm.chunks_exact(2) {
            self.pending
                .push(0.25 * self.previous.unwrap_or(pair[0]) + 0.5 * pair[0] + 0.25 * pair[1]);
            self.previous = Some(pair[1]);
        }

        let fresh = onset::spectral_frames(&self.pending, &|| true, true, |bins, ranges, ds| {
            for (b, &(lo, hi)) in ranges.iter().enumerate() {
                self.group_delay[b].push(ds[b]);
                // SuperFlux: suppress a vibrato ridge that moved one bin
                // since the reference two hops ago.
                let mut v = 0.;
                if self.spectra.len() >= 2 {
                    let old = &self.spectra[self.spectra.len() - 2];
                    for k in lo..hi {
                        let m = old[k - 1].max(old[k]).max(old[k + 1]);
                        v += ((1. + 4. * bins[k]) / (1. + 4. * m)).ln().max(0.);
                    }
                }
                self.superflux[b].push(v);
            }
            // A soft attack can take several hops to develop. Compare
            // against a spectrum ending 82 ms ago, averaged over ~0.6 s.
            // Sustained detuned partials beat even without any new notes.
            let mut rise = 0.;
            let mut total = 0.;
            if self.spectra.len() == 9 {
                let old = self.spectra.pop_front().unwrap();
                if self.mean.is_empty() {
                    self.mean.extend(old);
                }
                for (avg, v) in self.mean.iter_mut().zip(old) {
                    *avg += (v - *avg) * 0.015;
                }
                for &(lo, hi) in ranges {
                    for k in lo..hi {
                        let floor = self.mean[k - 1].max(self.mean[k]).max(self.mean[k + 1]);
                        rise += (bins[k] - 2.25 * floor).max(0.);
                        total += bins[k];
                    }
                }
            }
            self.attacks.push(total > 1e-6 && rise > 0.015 * total);
            self.spectra.push_back(*bins);
        })?;
        self.pending.drain(..fresh[0].len() * HOP);
        let max = (seconds * 11025 - FFT_SIZE) / HOP + 1;
        for (band, new) in self.levels.iter_mut().zip(fresh) {
            band.extend(new);
            band.drain(..band.len().saturating_sub(max));
        }
        self.attacks.drain(..self.attacks.len().saturating_sub(max));
        for b in self.group_delay.iter_mut().chain(self.superflux.iter_mut()) {
            b.drain(..b.len().saturating_sub(max));
        }

        let elapsed =
            (self.levels[0].len() * HOP + self.pending.len()) as f64 / onset::ANALYSIS_RATE;
        if elapsed < 5.99 {
            return None;
        }
        let mut onsets = onset::from_levels(&self.levels, &|| true)?;
        self.refine_soft_attacks(&mut onsets);
        let primary = fit(&onsets, elapsed)?;
        if primary.2 < 0.60 {
            return None;
        }
        // Only retain attacks near a spectral change that survived
        // frequency dilation. The support window also admits soft attacks
        // and neighbouring subdivisions. Both grids use only past PCM.
        let mut other = onsets;
        let mut changed = false;
        for (i, v) in other.combined.iter_mut().enumerate() {
            if *v > 0.
                && !self.attacks[i.saturating_sub(132)..(i + 133).min(self.attacks.len())]
                    .iter()
                    .any(|x| *x)
            {
                *v = 0.;
                for b in &mut other.bands {
                    b[i] = 0.;
                }
                changed = true;
            }
        }
        // Identical features imply identical grids.
        if changed && !agree(primary, fit(&other, elapsed)?) {
            return None;
        }
        Some(primary)
    }

    fn refine_soft_attacks(&self, onsets: &mut onset::Onsets) {
        let avg = onsets.combined.iter().sum::<f32>() / onsets.combined.len() as f32;
        let contrast = onsets.combined.iter().map(|v| v * v).sum::<f32>()
            / onsets.combined.len() as f32
            / (avg * avg + 1e-6);
        // Preserve ordinary flux on sharp attacks. Broader peaks benefit
        // from a second timing cue as group delay falls.
        if contrast >= 4. {
            return;
        }
        for (b, band) in self.group_delay.iter().enumerate() {
            let mut f = vec![0.; band.len()];
            for i in 1..f.len() - 1 {
                f[i] = (band[i - 1] - band[i + 1]).max(0.);
            }
            let mean = (f.iter().sum::<f32>() / f.len() as f32).max(0.02);
            let sf = &self.superflux[b];
            let sm = (sf.iter().sum::<f32>() / sf.len() as f32).max(0.02);
            const DELAY_WEIGHT: f32 = 0.4;
            for (i, x) in f.iter().enumerate() {
                let v = &mut onsets.bands[b][i];
                let next = DELAY_WEIGHT * (x / mean).min(12.)
                    + (1. - DELAY_WEIGHT) * (sf[i] / sm).min(12.);
                onsets.combined[i] += onset::WEIGHTS[b] * (next - *v);
                *v = next;
            }
        }
    }
}
// Ages refer to the same window end. Compare circularly across zero.
fn agree((bpm, age, _): (f64, f64, f64), (other, seen, _): (f64, f64, f64)) -> bool {
    let cycles = (age - seen) * bpm / 60000.;
    (bpm / other - 1.).abs() <= 0.04 && (cycles - cycles.round()).abs() <= 0.16
}

fn fit(onsets: &onset::Onsets, elapsed: f64) -> Option<(f64, f64, f64)> {
    let grid = analyze_frames(onsets, &TempoParams::default(), &|| true)?;
    let beats = grid.cleaned_beats();
    let recent = &beats[beats.partition_point(|&t| t < elapsed - 7.)..];
    if recent.len() < 4 {
        return None;
    }
    // Theil-Sen slope and median intercept resist isolated missing
    // attacks and the DP's less constrained right boundary.
    let mut slopes = Vec::new();
    for (j, &end) in recent.iter().enumerate() {
        for (i, &start) in recent[..j].iter().enumerate() {
            slopes.push((end - start) / (j - i) as f64);
        }
    }
    let period = median(&mut slopes);
    let mut offsets: Vec<_> = recent
        .iter()
        .enumerate()
        .map(|(i, &t)| t - i as f64 * period)
        .collect();
    let anchor = median(&mut offsets);
    let bpm = 60. / period;
    if !(40.0..=260.0).contains(&bpm) {
        return None;
    }
    Some((
        bpm,
        (elapsed - anchor).rem_euclid(period) * 1000.,
        grid.confidence,
    ))
}
fn median(x: &mut [f64]) -> f64 {
    x.sort_unstable_by(f64::total_cmp);
    (x[x.len() / 2] + x[(x.len() - 1) / 2]) * 0.5
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_attacks_with_vibrato_keep_tempo_and_phase() {
        let rate = onset::SAMPLE_RATE as usize;
        for bpm in [64., 92., 120., 152.] {
            let p = 60. / bpm;
            let mut x = vec![0f32; 12 * rate];
            for beat in 0..32 {
                let start = 0.25 + beat as f64 * p;
                for (i, sample) in x
                    .iter_mut()
                    .skip((start * rate as f64) as usize)
                    .take((1.1 * p * rate as f64) as usize)
                    .enumerate()
                {
                    let t = i as f64 / rate as f64;
                    let hz = [440., 554., 659., 494.][beat % 4];
                    let phase = std::f64::consts::TAU * hz * t
                        + 0.55 * (std::f64::consts::TAU * 5.5 * t).sin();
                    let tone = (1..=6)
                        .map(|h| (h as f64 * phase).sin() / (h as f64).powf(1.4))
                        .sum::<f64>();
                    *sample +=
                        (0.2 * tone * (1. - (-t / 0.09).exp()) * ((1.1 * p - t) / 0.1).min(1.))
                            as f32;
                }
            }
            let mut history = History::default();
            let (estimate, age, _) = history.push(&x, 12).unwrap();
            assert!((estimate - bpm).abs() < 0.5);
            let delta = (age / 1000. - (12. - 0.25)).rem_euclid(p);
            assert!(delta.min(p - delta) < 0.040, "{bpm} BPM, age {age}");
        }
    }

    #[test]
    fn agreement_checks_octave_and_wrapped_phase() {
        let a = (120., 490., 0.8);
        assert!(agree(a, (121., 10., 0.8)));
        assert!(!agree(a, (60., 490., 0.8)));
        assert!(!agree(a, (120., 240., 0.8)));
    }

    #[test]
    fn sustained_beating_tones_need_separate_attack_evidence() {
        let rate = onset::SAMPLE_RATE as usize;
        let pcm: Vec<_> = (0..rate * 12)
            .map(|i| {
                let t = std::f64::consts::TAU * i as f64 / rate as f64;
                (0.25
                    * ((220. * t).sin()
                        + 0.75 * (222. * t).sin()
                        + (330. * t).sin()
                        + (440. * t).sin())) as f32
            })
            .collect();
        let mut history = History::default();
        let result = history.push(&pcm, 12);
        let raw = onset::from_levels(&history.levels, &|| true).unwrap();
        assert!(fit(&raw, 12.).is_some_and(|v| v.2 > 0.63));
        assert!(result.is_none());
    }

    #[test]
    fn overlapping_polls_keep_only_the_last_window_and_agree_with_batch() {
        // Offset clicks straddle both the hop and poll boundaries.
        let rate = onset::SAMPLE_RATE as usize;
        let pcm: Vec<_> = (0..rate * 18)
            .map(|i| {
                let j = (i + 77) % (rate / 2);
                if j < 300 {
                    (j as f32 * 0.2).sin()
                } else {
                    0.
                }
            })
            .collect();
        let mut history = History::default();
        let mut last = None;
        for block in pcm.chunks_exact(3 * rate) {
            last = history.push(block, 12);
            assert!(history.pending.len() < FFT_SIZE);
            assert_eq!(history.spectra.len(), 9);
            for band in history.group_delay.iter().chain(&history.superflux) {
                assert_eq!(band.len(), history.levels[0].len());
            }
            assert_eq!(history.attacks.len(), history.levels[0].len());
            assert!(history
                .levels
                .iter()
                .all(|band| band.len() <= 12 * 11025 / HOP));
        }
        let (bpm, age, _) = last.unwrap();
        let mut batch = History::default();
        let (batch_bpm, batch_age, _) = batch.push(&pcm, 12).unwrap();
        assert!((bpm - batch_bpm).abs() < 0.05);
        assert!((age - batch_age).abs() < 2.);
        assert!((bpm - 120.).abs() < 0.2);
        assert!(age.min(500. - age) < 20.);
        assert!(History::default().push(&vec![0.; 6 * rate], 12).is_none());
    }
}
