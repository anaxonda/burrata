//! Multi-band, log-compressed spectral-flux onset strength at ~110 Hz.

use crate::fft::Fft;

pub const SAMPLE_RATE: u32 = 22_050;
/// Analysis runs on the input decimated by 2 (11.025 kHz) to halve the cost.
pub const ANALYSIS_RATE: f64 = SAMPLE_RATE as f64 / 2.0;
pub const FFT_SIZE: usize = 512;
pub const HOP: usize = 100;
/// Onset frames per second.
pub const FRAME_RATE: f64 = ANALYSIS_RATE / HOP as f64;
/// Band edges in Hz: sub/kick, bass, low-mid, mid, presence, air.
const BAND_EDGES_HZ: [f64; 7] = [30.0, 100.0, 250.0, 600.0, 1500.0, 3000.0, 5000.0];
pub const BANDS: usize = 6;
const LOG_GAIN: f32 = 1000.0;
pub(crate) const WEIGHTS: [f32; BANDS] = [1.0, 1.2, 1.0, 1.0, 0.8, 0.6];

pub struct Onsets {
    /// Per-band half-wave-rectified log-spectral flux, normalised per band.
    pub bands: Vec<Vec<f32>>,
    /// Weighted combination of all bands.
    pub combined: Vec<f32>,
}

/// Halve the sample rate with a [1 2 1]/4 low-pass (cheap, adequate for envelopes).
pub fn decimate2(x: &[f32]) -> Vec<f32> {
    decimate_while(x, &|| true).unwrap()
}

pub(crate) fn decimate_while(x: &[f32], active: &dyn Fn() -> bool) -> Option<Vec<f32>> {
    let mut out = Vec::with_capacity(x.len() / 2);
    for i in 0..x.len() / 2 {
        if i % 16384 == 0 && !active() {
            return None;
        }
        let c = 2 * i;
        let l = if c > 0 { x[c - 1] } else { x[c] };
        let r = x.get(c + 1).copied().unwrap_or(x[c]);
        out.push(0.25 * l + 0.5 * x[c] + 0.25 * r);
    }
    Some(out)
}

pub fn onset_strength(samples: &[f32]) -> Onsets {
    onsets_while(samples, &|| true).unwrap()
}

pub(crate) fn onsets_while(samples: &[f32], active: &dyn Fn() -> bool) -> Option<Onsets> {
    let x = decimate_while(samples, active)?;
    let levels = spectral_levels(&x, active)?;
    from_levels(&levels, active)
}

pub(crate) fn spectral_levels(x: &[f32], active: &dyn Fn() -> bool) -> Option<Vec<Vec<f32>>> {
    spectral_frames(x, active, false, |_, _, _| {})
}

/// Deliver each unpacked magnitude frame in chronological order. The
/// rolling tracker can retain spectral changes without running another FFT.
pub(crate) fn spectral_frames(
    x: &[f32],
    active: &dyn Fn() -> bool,
    delay: bool,
    mut visit: impl FnMut(&[f32; FFT_SIZE / 2], &[(usize, usize)], &[f32; BANDS]),
) -> Option<Vec<Vec<f32>>> {
    let fft = Fft::new(FFT_SIZE);
    let window: Vec<f32> = (0..FFT_SIZE)
        .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / FFT_SIZE as f32).cos())
        .collect();
    let bin_hz = ANALYSIS_RATE / FFT_SIZE as f64;
    let ranges: Vec<(usize, usize)> = (0..BANDS)
        .map(|b| {
            let lo = (BAND_EDGES_HZ[b] / bin_hz).ceil() as usize;
            let hi = ((BAND_EDGES_HZ[b + 1] / bin_hz).ceil() as usize).max(lo + 1);
            (lo, hi.min(FFT_SIZE / 2))
        })
        .collect();
    let frames = if x.len() >= FFT_SIZE {
        (x.len() - FFT_SIZE) / HOP + 1
    } else {
        0
    };
    let mut levels = vec![vec![0.0f32; frames]; BANDS];
    let (mut re, mut im) = (vec![0.0f32; FFT_SIZE], vec![0.0f32; FFT_SIZE]);
    let norm = LOG_GAIN * 2.0 / FFT_SIZE as f32;

    let mut f = 0;
    while f < frames {
        if !active() {
            return None;
        }
        // Two real frames per complex FFT: frame f in re, frame f+1 in im.
        let g = (f + 1).min(frames - 1);
        let (o1, o2) = (f * HOP, g * HOP);
        for i in 0..FFT_SIZE {
            re[i] = x[o1 + i] * window[i];
            im[i] = x[o2 + i] * window[i];
        }
        fft.forward(&mut re, &mut im);
        let mut first = [0.; FFT_SIZE / 2];
        let mut second = [0.; FFT_SIZE / 2];
        let mut ds = [[0.; BANDS]; 2];
        for (b, &(lo, hi)) in ranges.iter().enumerate() {
            let (mut s1, mut s2) = (0.0f32, 0.0f32);
            let mut last = [(0., 0.); 2];
            for k in lo..hi {
                let (zr, zi) = (re[k], im[k]);
                let (cr, ci) = (re[FFT_SIZE - k], -im[FFT_SIZE - k]);
                first[k] = 0.5 * (zr + cr).hypot(zi + ci);
                s1 += first[k];
                second[k] = 0.5 * (zr - cr).hypot(zi - ci);
                s2 += second[k];
                if delay {
                    for (j, (x, y)) in [(zr + cr, zi + ci), (zi - ci, cr - zr)]
                        .into_iter()
                        .enumerate()
                    {
                        let (u, v) = last[j];
                        // centered group delay from adjacent-bin phase slope
                        ds[j][b] += (v * x - u * y) / (1e-5 + x.hypot(y) + u.hypot(v));
                        last[j] = (x, y);
                    }
                }
            }
            ds[0][b] /= s1 + 0.02;
            ds[1][b] /= s2 + 0.02;
            levels[b][f] = (1.0 + norm * s1).ln();
            if f + 1 < frames {
                levels[b][f + 1] = (1.0 + norm * s2).ln();
            }
        }
        visit(&first, &ranges, &ds[0]);
        if g != f {
            visit(&second, &ranges, &ds[1]);
        }
        f += 2;
    }
    Some(levels)
}

pub(crate) fn from_levels(levels: &[Vec<f32>], active: &dyn Fn() -> bool) -> Option<Onsets> {
    let frames = levels[0].len();
    let mut bands = Vec::with_capacity(BANDS);
    for lv in levels {
        if !active() {
            return None;
        }
        let mut flux = vec![0.0f32; frames];
        for f in 1..frames {
            // Compare with the max of the two previous frames so sustained
            // vibrato/tremolo does not read as onsets.
            let prev = if f >= 2 {
                lv[f - 1].max(lv[f - 2])
            } else {
                lv[f - 1]
            };
            flux[f] = (lv[f] - prev).max(0.0);
        }
        // Per-band normalisation: divide by mean flux (floor avoids boosting silence).
        let mean = flux.iter().sum::<f32>() / frames.max(1) as f32;
        let scale = 1.0 / mean.max(0.02);
        for v in &mut flux {
            *v = (*v * scale).min(12.0);
        }
        bands.push(flux);
    }
    // Weights favour percussive low/mid bands slightly.
    let mut combined = vec![0.0f32; frames];
    for (b, flux) in bands.iter().enumerate() {
        for f in 0..frames {
            combined[f] += WEIGHTS[b] * flux[f];
        }
    }
    Some(Onsets { bands, combined })
}
