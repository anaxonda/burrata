//! Streaming EBU R128 / ITU-R BS.1770-4 integrated loudness and true peak.
//!
//! The meter is fed interleaved PCM in any chunk size and keeps only one
//! 100 ms energy per sub-block (plus a few filter states), so a 4 minute track
//! costs about 10 KB. It never allocates in steady state. Gating follows
//! BS.1770-4: 400 ms blocks with 75 % overlap, an absolute gate at -70 LUFS and
//! a relative gate 10 LU below the ungated-by-relative mean.
//!
//! A [`R128Meter::discontinuity`] (seek, dropped batch, gain change) restarts
//! the filter and block assembly without discarding earlier blocks, so audio on
//! either side of a gap is never fused into one block.

use std::f64::consts::PI;

const OFFSET_LUFS: f64 = -0.691;
const ABSOLUTE_GATE_LUFS: f64 = -70.0;
const RELATIVE_GATE_LU: f64 = -10.0;
/// 4 hours of 100 ms hops. Beyond this the meter stops adding blocks.
pub const MAX_BLOCKS: usize = 144_000;
const HALF_TAPS: usize = 6;
const TAPS: usize = 2 * HALF_TAPS + 1; // odd, so the centre tap lands on a sample
const HISTORY: usize = TAPS - 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeterError {
    SampleRate,
    Channels,
}

#[derive(Clone, Copy)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

#[derive(Clone, Copy, Default)]
struct BiquadState {
    z1: f64,
    z2: f64,
}

impl Biquad {
    #[inline(always)]
    fn run(&self, state: &mut BiquadState, x: f64) -> f64 {
        let y = self.b0 * x + state.z1;
        state.z1 = self.b1 * x - self.a1 * y + state.z2;
        state.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/// BS.1770 pre-filter (head-related shelf) and RLB high-pass for any rate.
fn k_weighting(rate: f64) -> (Biquad, Biquad) {
    let f0 = 1681.974450955533;
    let gain_db = 3.999843853973347;
    let q = 0.7071752369554196;
    let k = (PI * f0 / rate).tan();
    let vh = 10f64.powf(gain_db / 20.0);
    let vb = vh.powf(0.4996667741545416);
    let a0 = 1.0 + k / q + k * k;
    let shelf = Biquad {
        b0: (vh + vb * k / q + k * k) / a0,
        b1: 2.0 * (k * k - vh) / a0,
        b2: (vh - vb * k / q + k * k) / a0,
        a1: 2.0 * (k * k - 1.0) / a0,
        a2: (1.0 - k / q + k * k) / a0,
    };
    let f0 = 38.13547087602444;
    let q = 0.5003270373238773;
    let k = (PI * f0 / rate).tan();
    let a0 = 1.0 + k / q + k * k;
    let high_pass = Biquad {
        b0: 1.0,
        b1: -2.0,
        b2: 1.0,
        a1: 2.0 * (k * k - 1.0) / a0,
        a2: (1.0 - k / q + k * k) / a0,
    };
    (shelf, high_pass)
}

/// Polyphase interpolator for inter-sample (true) peak detection.
struct TruePeakFilter {
    /// Number of sub-sample positions per input sample (4, 2 or 1).
    factor: usize,
    /// `coeff[p - 1]` for phases `1..factor`, oldest sample first.
    coeff: Vec<[f32; TAPS]>,
    /// Upper bound on any phase output for |x| <= 1.
    max_l1: f32,
}

impl TruePeakFilter {
    fn new(rate: u32) -> Self {
        let factor = if rate < 96_000 {
            4
        } else if rate < 192_000 {
            2
        } else {
            1
        };
        if factor == 1 {
            return Self {
                factor,
                coeff: Vec::new(),
                max_l1: 0.0,
            };
        }
        let n = HALF_TAPS * factor * 2 + 1;
        let centre = (n - 1) / 2;
        let mut h = vec![0f64; n];
        let mut sum = 0f64;
        for (i, tap) in h.iter_mut().enumerate() {
            let t = (i as f64 - centre as f64) / factor as f64;
            let sinc = if t == 0.0 {
                1.0
            } else {
                (PI * t).sin() / (PI * t)
            };
            // Blackman-Harris window keeps stop-band ripple far below the
            // 0.1 dB accuracy BS.1770 asks of a true-peak meter.
            let w = i as f64 / (n - 1) as f64;
            let window = 0.35875 - 0.48829 * (2.0 * PI * w).cos() + 0.14128 * (4.0 * PI * w).cos()
                - 0.01168 * (6.0 * PI * w).cos();
            *tap = sinc * window;
            sum += *tap;
        }
        let normalise = factor as f64 / sum;
        let mut coeff = Vec::with_capacity(factor - 1);
        let mut max_l1 = 0f32;
        for phase in 1..factor {
            let mut taps = [0f32; TAPS];
            // y = sum_k h[k*factor + phase] * x[m-k]; store oldest first.
            for k in 0..TAPS {
                let index = k * factor + phase;
                if index < n {
                    taps[TAPS - 1 - k] = (h[index] * normalise) as f32;
                }
            }
            max_l1 = max_l1.max(taps.iter().map(|c| c.abs()).sum());
            coeff.push(taps);
        }
        Self {
            factor,
            coeff,
            max_l1,
        }
    }
}

pub struct R128Meter {
    rate: u32,
    channels: usize,
    weights: Vec<f64>,
    shelf: Biquad,
    high_pass: Biquad,
    filters: Vec<[BiquadState; 2]>,
    true_peak_filter: TruePeakFilter,
    /// Per channel: the previous HISTORY samples followed by the segment.
    scratch: Vec<Vec<f32>>,
    history: Vec<[f32; HISTORY]>,
    history_valid: usize,
    sub_frames: usize,
    sub_filled: usize,
    sub_energy: f64,
    ring: [f64; 4],
    ring_len: usize,
    warmup_frames: usize,
    warmup_total: usize,
    blocks: Vec<f32>,
    truncated: bool,
    sample_peak: f32,
    true_peak: f32,
    frames_total: u64,
    discontinuities: u32,
    /// Audio was pushed since the last restart; repeated restarts count once.
    dirty: bool,
}

impl R128Meter {
    pub fn new(sample_rate: u32, channels: u16) -> Result<Self, MeterError> {
        if !(8_000..=384_000).contains(&sample_rate) {
            return Err(MeterError::SampleRate);
        }
        if channels == 0 || channels > 8 {
            return Err(MeterError::Channels);
        }
        let channels = usize::from(channels);
        let weights = (0..channels)
            .map(|index| match (channels, index) {
                // A mono signal is metered as if duplicated to both speakers.
                (1, _) => 2.0,
                // 5.1 and wider: LFE is excluded, surrounds get +1.5 dB.
                (6.., 3) => 0.0,
                (6.., 4 | 5) => 1.41,
                _ => 1.0,
            })
            .collect();
        let (shelf, high_pass) = k_weighting(f64::from(sample_rate));
        let sub_frames = (sample_rate / 10) as usize;
        let mut meter = Self {
            rate: sample_rate,
            channels,
            weights,
            shelf,
            high_pass,
            filters: vec![[BiquadState::default(); 2]; channels],
            true_peak_filter: TruePeakFilter::new(sample_rate),
            scratch: vec![Vec::new(); channels],
            history: vec![[0.0; HISTORY]; channels],
            history_valid: 0,
            sub_frames,
            sub_filled: 0,
            sub_energy: 0.0,
            ring: [0.0; 4],
            ring_len: 0,
            warmup_frames: 0,
            warmup_total: (sample_rate / 20) as usize,
            blocks: Vec::new(),
            truncated: false,
            sample_peak: 0.0,
            true_peak: 0.0,
            frames_total: 0,
            discontinuities: 0,
            dirty: false,
        };
        meter.warmup_frames = meter.warmup_total;
        Ok(meter)
    }

    pub fn sample_rate(&self) -> u32 {
        self.rate
    }

    pub fn channels(&self) -> u16 {
        self.channels as u16
    }

    /// Start a new continuous run: earlier blocks stay, but no block may span
    /// the gap and the filters settle again before energy counts.
    pub fn discontinuity(&mut self) {
        for state in &mut self.filters {
            *state = [BiquadState::default(); 2];
        }
        for history in &mut self.history {
            *history = [0.0; HISTORY];
        }
        self.history_valid = 0;
        self.sub_filled = 0;
        self.sub_energy = 0.0;
        self.ring_len = 0;
        self.warmup_frames = self.warmup_total;
        if self.dirty {
            self.discontinuities = self.discontinuities.saturating_add(1);
            self.dirty = false;
        }
    }

    pub fn discontinuities(&self) -> u32 {
        self.discontinuities
    }

    pub fn frames_pushed(&self) -> u64 {
        self.frames_total
    }

    /// Feed interleaved samples. `scale` multiplies every sample first; the
    /// playback pipeline passes the inverse of the normalization gain it
    /// applied so the measurement describes the source, not the output.
    pub fn push_interleaved(&mut self, samples: &[f32], scale: f32) {
        let frames = samples.len() / self.channels;
        self.dirty |= frames > 0;
        let mut offset = 0;
        while offset < frames {
            if self.warmup_frames > 0 {
                let take = (frames - offset).min(self.warmup_frames);
                self.process(
                    &samples[offset * self.channels..(offset + take) * self.channels],
                    scale,
                    false,
                );
                self.warmup_frames -= take;
                offset += take;
                continue;
            }
            let take = (frames - offset).min(self.sub_frames - self.sub_filled);
            self.process(
                &samples[offset * self.channels..(offset + take) * self.channels],
                scale,
                true,
            );
            self.sub_filled += take;
            offset += take;
            if self.sub_filled == self.sub_frames {
                self.close_sub_block();
            }
        }
        self.frames_total += frames as u64;
    }

    fn close_sub_block(&mut self) {
        self.ring.rotate_left(1);
        self.ring[3] = self.sub_energy;
        self.ring_len = (self.ring_len + 1).min(4);
        self.sub_energy = 0.0;
        self.sub_filled = 0;
        if self.ring_len == 4 {
            if self.blocks.len() >= MAX_BLOCKS {
                self.truncated = true;
                return;
            }
            let mean_square = self.ring.iter().sum::<f64>() / (4.0 * self.sub_frames as f64);
            self.blocks.push(mean_square as f32);
        }
    }

    fn process(&mut self, segment: &[f32], scale: f32, count_energy: bool) {
        let channels = self.channels;
        let frames = segment.len() / channels;
        if frames == 0 {
            return;
        }
        let mut segment_peak = 0f32;
        for channel in 0..channels {
            let buffer = &mut self.scratch[channel];
            buffer.clear();
            buffer.extend_from_slice(&self.history[channel]);
            let mut energy = 0f64;
            let state = &mut self.filters[channel];
            let weight = self.weights[channel];
            for frame in 0..frames {
                let x = segment[frame * channels + channel] * scale;
                let x = if x.is_finite() { x } else { 0.0 };
                buffer.push(x);
                segment_peak = segment_peak.max(x.abs());
                if weight > 0.0 || !count_energy {
                    let shelved = self.shelf.run(&mut state[0], f64::from(x));
                    let y = self.high_pass.run(&mut state[1], shelved);
                    energy += y * y;
                }
            }
            if count_energy {
                self.sub_energy += weight * energy;
            }
        }
        self.sample_peak = self.sample_peak.max(segment_peak);
        self.true_peak = self.true_peak.max(segment_peak);
        let filter = &self.true_peak_filter;
        // The interpolated value between two samples cannot exceed
        // max|x| * L1 norm, so quiet segments skip the convolution entirely.
        if filter.factor > 1 && segment_peak * filter.max_l1 > self.true_peak {
            let mut best = 0f32;
            for buffer in &self.scratch {
                // Frames whose 13-sample window reaches before the first
                // valid sample after a discontinuity are excluded.
                let first = HISTORY - self.history_valid.min(HISTORY);
                for start in first..frames {
                    let window = &buffer[start..start + TAPS];
                    for taps in &filter.coeff {
                        let mut sum = 0f32;
                        for k in 0..TAPS {
                            sum += taps[k] * window[k];
                        }
                        best = best.max(sum.abs());
                    }
                }
            }
            self.true_peak = self.true_peak.max(best);
        }
        for channel in 0..channels {
            let buffer = &self.scratch[channel];
            let tail = &buffer[buffer.len() - HISTORY..];
            self.history[channel].copy_from_slice(tail);
        }
        self.history_valid = (self.history_valid + frames).min(HISTORY);
    }

    /// Number of 400 ms blocks collected so far.
    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }

    pub fn truncated(&self) -> bool {
        self.truncated
    }

    pub fn true_peak_dbtp(&self) -> Option<f64> {
        (self.true_peak > 0.0).then(|| 20.0 * f64::from(self.true_peak).log10())
    }

    pub fn sample_peak_dbfs(&self) -> Option<f64> {
        (self.sample_peak > 0.0).then(|| 20.0 * f64::from(self.sample_peak).log10())
    }

    /// Seconds of audio inside the BS.1770 gate (absolute and relative).
    pub fn gated_seconds(&self) -> f64 {
        self.gate().map_or(0.0, |(_, count)| count as f64 * 0.1)
    }

    pub fn integrated_lufs(&self) -> Option<f64> {
        self.gate()
            .map(|(mean, _)| OFFSET_LUFS + 10.0 * mean.log10())
    }

    /// Returns (mean mean-square of gated blocks, gated block count).
    fn gate(&self) -> Option<(f64, usize)> {
        let absolute = 10f64.powf((ABSOLUTE_GATE_LUFS - OFFSET_LUFS) / 10.0);
        let (mut sum, mut count) = (0f64, 0usize);
        for &z in &self.blocks {
            if f64::from(z) > absolute {
                sum += f64::from(z);
                count += 1;
            }
        }
        if count == 0 {
            return None;
        }
        let relative = (sum / count as f64) * 10f64.powf(RELATIVE_GATE_LU / 10.0);
        let threshold = absolute.max(relative);
        let (mut sum, mut count) = (0f64, 0usize);
        for &z in &self.blocks {
            if f64::from(z) > threshold {
                sum += f64::from(z);
                count += 1;
            }
        }
        (count > 0).then(|| (sum / count as f64, count))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(
        rate: u32,
        channels: usize,
        seconds: f64,
        hz: f64,
        amplitude: f32,
        phase: f64,
    ) -> Vec<f32> {
        let frames = (f64::from(rate) * seconds) as usize;
        let mut out = Vec::with_capacity(frames * channels);
        for n in 0..frames {
            let v = amplitude * (2.0 * PI * hz * n as f64 / f64::from(rate) + phase).sin() as f32;
            for _ in 0..channels {
                out.push(v);
            }
        }
        out
    }

    fn feed(meter: &mut R128Meter, samples: &[f32], chunk_frames: usize) {
        let channels = usize::from(meter.channels());
        for chunk in samples.chunks(chunk_frames * channels) {
            meter.push_interleaved(chunk, 1.0);
        }
    }

    #[test]
    fn stereo_997hz_at_minus_20_dbfs_reads_minus_20_lufs_at_common_rates() {
        for rate in [44_100u32, 48_000, 96_000] {
            let mut meter = R128Meter::new(rate, 2).unwrap();
            feed(&mut meter, &sine(rate, 2, 20.0, 997.0, 0.1, 0.0), 256);
            let lufs = meter.integrated_lufs().unwrap();
            assert!((lufs + 20.0).abs() < 0.1, "{rate}: {lufs}");
            assert!(meter.gated_seconds() > 19.0);
        }
    }

    #[test]
    fn chunk_size_does_not_change_the_result() {
        let samples = sine(44_100, 2, 10.0, 440.0, 0.2, 0.3);
        let mut a = R128Meter::new(44_100, 2).unwrap();
        let mut b = R128Meter::new(44_100, 2).unwrap();
        feed(&mut a, &samples, 7);
        feed(&mut b, &samples, 4410);
        assert!((a.integrated_lufs().unwrap() - b.integrated_lufs().unwrap()).abs() < 1e-6);
        assert_eq!(a.block_count(), b.block_count());
    }

    #[test]
    fn mono_is_metered_as_duplicated_to_both_speakers() {
        let mut mono = R128Meter::new(48_000, 1).unwrap();
        let mut stereo = R128Meter::new(48_000, 2).unwrap();
        feed(&mut mono, &sine(48_000, 1, 8.0, 997.0, 0.1, 0.0), 480);
        feed(&mut stereo, &sine(48_000, 2, 8.0, 997.0, 0.1, 0.0), 480);
        assert!((mono.integrated_lufs().unwrap() - stereo.integrated_lufs().unwrap()).abs() < 0.01);
    }

    #[test]
    fn silence_and_quiet_passages_are_gated_out() {
        let mut meter = R128Meter::new(48_000, 2).unwrap();
        // 10 s at -20 LUFS, 10 s of silence, 10 s at -45 LUFS (below the
        // relative gate), then 10 s at -20 LUFS again.
        for (seconds, amplitude) in [(10.0, 0.1), (10.0, 0.0), (10.0, 0.0056), (10.0, 0.1)] {
            feed(
                &mut meter,
                &sine(48_000, 2, seconds, 997.0, amplitude, 0.0),
                480,
            );
        }
        let lufs = meter.integrated_lufs().unwrap();
        assert!((lufs + 20.0).abs() < 0.15, "{lufs}");
        assert!(meter.gated_seconds() < 21.0);
    }

    #[test]
    fn digital_silence_has_no_integrated_loudness() {
        let mut meter = R128Meter::new(44_100, 2).unwrap();
        feed(&mut meter, &vec![0.0; 44_100 * 2 * 5], 441);
        assert_eq!(meter.integrated_lufs(), None);
        assert_eq!(meter.true_peak_dbtp(), None);
    }

    #[test]
    fn scale_undoes_an_applied_gain() {
        let loud = sine(48_000, 2, 6.0, 997.0, 0.2, 0.0);
        let attenuated: Vec<f32> = loud.iter().map(|x| x * 0.25).collect();
        let mut meter = R128Meter::new(48_000, 2).unwrap();
        for chunk in attenuated.chunks(960) {
            meter.push_interleaved(chunk, 4.0);
        }
        let mut reference = R128Meter::new(48_000, 2).unwrap();
        feed(&mut reference, &loud, 480);
        assert!(
            (meter.integrated_lufs().unwrap() - reference.integrated_lufs().unwrap()).abs() < 0.01
        );
        assert!(
            (meter.true_peak_dbtp().unwrap() - reference.true_peak_dbtp().unwrap()).abs() < 0.01
        );
    }

    #[test]
    fn true_peak_sees_inter_sample_overshoot_that_sample_peak_misses() {
        // fs/4 tone at 45 degrees: every sample is +-0.707 but the waveform
        // reaches 1.0 between samples.
        let mut meter = R128Meter::new(44_100, 2).unwrap();
        feed(
            &mut meter,
            &sine(44_100, 2, 3.0, 11_025.0, 1.0, PI / 4.0),
            256,
        );
        let sample = meter.sample_peak_dbfs().unwrap();
        let truth = meter.true_peak_dbtp().unwrap();
        assert!((sample + 3.01).abs() < 0.05, "{sample}");
        assert!(truth.abs() < 0.3, "{truth}");
    }

    #[test]
    fn discontinuity_never_fuses_blocks_across_a_gap() {
        let mut meter = R128Meter::new(48_000, 2).unwrap();
        let tone = sine(48_000, 2, 1.0, 997.0, 0.1, 0.0);
        feed(&mut meter, &tone, 480);
        let before = meter.block_count();
        meter.discontinuity();
        // 0.3 s after a gap is not enough for a 400 ms block plus settling.
        feed(&mut meter, &tone[..48_000 * 2 * 3 / 10], 480);
        assert_eq!(meter.block_count(), before);
        assert_eq!(meter.discontinuities(), 1);
        feed(&mut meter, &tone, 480);
        assert!(meter.block_count() > before);
    }

    #[test]
    fn rejects_unusable_formats() {
        assert!(R128Meter::new(100, 2).is_err());
        assert!(R128Meter::new(48_000, 0).is_err());
        assert!(R128Meter::new(48_000, 9).is_err());
    }
}
