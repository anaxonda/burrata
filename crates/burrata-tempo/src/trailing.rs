//! Rolling spectral grid for consumed PCM. Each input block ends at a poll.
use crate::onset::{self, BANDS, FFT_SIZE, HOP};
use crate::tempo::{analyze_frames, TempoParams};

#[derive(Default)]
pub struct History {
    levels: [Vec<f32>; BANDS],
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
        let fresh = onset::spectral_levels(&self.pending, &|| true)?;
        self.pending.drain(..fresh[0].len() * HOP);
        let max = (seconds * 11025 - FFT_SIZE) / HOP + 1;
        for (band, new) in self.levels.iter_mut().zip(fresh) {
            band.extend(new);
            band.drain(..band.len().saturating_sub(max));
        }
        let elapsed =
            (self.levels[0].len() * HOP + self.pending.len()) as f64 / onset::ANALYSIS_RATE;
        if elapsed < 5.99 {
            return None;
        }
        let onsets = onset::from_levels(&self.levels, &|| true)?;
        let grid = analyze_frames(&onsets, &TempoParams::default(), &|| true)?;
        if grid.confidence < 0.60 {
            return None;
        }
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
}
fn median(x: &mut [f64]) -> f64 {
    x.sort_unstable_by(f64::total_cmp);
    (x[x.len() / 2] + x[(x.len() - 1) / 2]) * 0.5
}

#[cfg(test)]
mod tests {
    use super::*;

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
