//! Musical key estimation: tuning-corrected harmonic chroma + key-profile fit.
//! Algorithms: HPCP-style chroma (Gomez 2006) and Krumhansl-Schmuckler /
//! Temperley profiles; implemented from the published descriptions (no code ported).

use crate::fft::Fft;
use crate::onset::decimate_while;

const N: usize = 8192;
const HOP: usize = 4096;
const RATE: f64 = 11_025.0;

#[derive(Clone, Debug, PartialEq)]
pub struct KeyEstimate {
    /// Pitch class of the tonic, 0 = C.
    pub tonic: u8,
    pub minor: bool,
    /// 0..1: margin between the best and runner-up key fit.
    pub confidence: f64,
    /// Correlation of the chroma with the winning profile (-1..1).
    pub fit: f64,
    /// Winner minus runner-up fit (absolute, not normalised).
    pub margin: f64,
    /// Estimated tuning offset in cents relative to A440.
    pub tuning_cents: f64,
    /// Mean share of spectral-peak weight held by the 8 strongest peaks (1 = a few clean partials, low = noise-like).
    pub sharpness: f64,
    /// Scores for all 24 keys, index = tonic + 12 * minor.
    pub scores: [f64; 24],
}

impl KeyEstimate {
    pub fn name(&self) -> String {
        key_name(self.tonic, self.minor)
    }
    /// Camelot wheel code (e.g. "8A" for A minor).
    pub fn camelot(&self) -> String {
        // Major keys: C=8B, G=9B ... ; minor: A=8A, E=9A ...
        let t = self.tonic as i32;
        if self.minor {
            let n = (((t + 3) % 12) * 7).rem_euclid(12); // relative major's code
            format!("{}A", (n + 7) % 12 + 1)
        } else {
            let n = (t * 7).rem_euclid(12); // C major (0) -> 8
            format!("{}B", (n + 7) % 12 + 1)
        }
    }
}

pub fn key_name(tonic: u8, minor: bool) -> String {
    const NAMES: [&str; 12] = [
        "C", "Db", "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Bb", "B",
    ];
    format!(
        "{}{}",
        NAMES[tonic as usize % 12],
        if minor { "m" } else { "" }
    )
}

/// Parse "Am", "Bb", "F#m", "Dbm" into (pitch class, minor).
pub fn parse_key_name(name: &str) -> Option<(u8, bool)> {
    let name = name.trim();
    let minor = name.ends_with('m') && name.len() > 1 && !name.ends_with("dim");
    let base = if minor { &name[..name.len() - 1] } else { name };
    let tonic = match base {
        "C" | "B#" => 0,
        "C#" | "Db" => 1,
        "D" => 2,
        "D#" | "Eb" => 3,
        "E" | "Fb" => 4,
        "F" | "E#" => 5,
        "F#" | "Gb" => 6,
        "G" => 7,
        "G#" | "Ab" => 8,
        "A" => 9,
        "A#" | "Bb" => 10,
        "B" | "Cb" => 11,
        _ => return None,
    };
    Some((tonic, minor))
}

/// Camelot code ("8A") for a key name such as "Am".
pub fn camelot_for_name(name: &str) -> Option<String> {
    let (tonic, minor) = parse_key_name(name)?;
    Some(
        KeyEstimate {
            tonic,
            minor,
            confidence: 0.0,
            fit: 0.0,
            margin: 0.0,
            tuning_cents: 0.0,
            sharpness: 0.0,
            scores: [0.0; 24],
        }
        .camelot(),
    )
}

const KK_MAJOR: [f64; 12] = [
    6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88,
];
const KK_MINOR: [f64; 12] = [
    6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17,
];
const TP_MAJOR: [f64; 12] = [
    0.748, 0.060, 0.488, 0.082, 0.670, 0.460, 0.096, 0.715, 0.104, 0.366, 0.057, 0.400,
];
const TP_MINOR: [f64; 12] = [
    0.712, 0.084, 0.474, 0.618, 0.049, 0.460, 0.105, 0.747, 0.404, 0.067, 0.133, 0.330,
];
const SH_MAJOR: [f64; 12] = [6.6, 2.0, 3.5, 2.3, 4.6, 4.0, 2.5, 5.2, 2.4, 3.7, 2.3, 3.4];
const SH_MINOR: [f64; 12] = [6.5, 2.7, 3.5, 5.4, 2.6, 3.5, 2.5, 5.1, 4.0, 2.7, 4.0, 3.2];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Profile {
    KrumhanslKessler,
    Temperley,
    Shaath,
    /// Mean of the three (z-scored) fits.
    Blend,
}

#[derive(Clone, Debug)]
pub struct KeyParams {
    pub profile: Profile,
    /// Weight of the 3rd-harmonic (fifth) contribution of each spectral peak.
    pub harmonic_weight: f64,
    /// Weight of the separate bass-register chroma.
    pub bass_weight: f64,
    pub estimate_tuning: bool,
    /// Minimum max/mean chroma ratio; below it the audio is not tonal.
    pub min_peakiness: f64,
}

impl Default for KeyParams {
    fn default() -> Self {
        Self {
            profile: Profile::Blend,
            harmonic_weight: 0.4,
            bass_weight: 0.5,
            estimate_tuning: true,
            min_peakiness: 1.15,
        }
    }
}

pub fn estimate_key(samples: &[f32]) -> Option<KeyEstimate> {
    estimate_key_with(samples, &KeyParams::default())
}

struct Peak {
    freq: f64,
    weight: f64,
}

fn frame_peaks(re: &[f32], im: &[f32]) -> Vec<Peak> {
    let bin_hz = RATE / N as f64;
    let lo = (50.0 / bin_hz) as usize;
    let hi = ((2000.0 / bin_hz) as usize).min(N / 2 - 3);
    let mag: Vec<f32> = (0..=hi + 3).map(|k| re[k].hypot(im[k])).collect();
    let max = mag[lo..=hi].iter().cloned().fold(0.0f32, f32::max);
    if max <= 1e-6 {
        return Vec::new();
    }
    // Pitched material keeps most of its energy in the musical band; broadband
    // clicks and noise do not, so skip such frames instead of amplifying leakage.
    let band: f32 = mag[lo..=hi].iter().map(|m| m * m).sum();
    let total: f32 = (0..N / 2).map(|k| re[k] * re[k] + im[k] * im[k]).sum();
    if band < 0.1 * total {
        return Vec::new();
    }
    let floor = max * 0.08;
    let mut peaks = Vec::new();
    for k in lo.max(3)..=hi {
        if mag[k] > floor && mag[k] > mag[k - 1] && mag[k] >= mag[k + 1] {
            // A sustained partial concentrates in the Hann main lobe. Estimate
            // the local percussion floor from the median just outside it,
            // ignoring an isolated neighbouring partial on either side.
            let mut sides = [mag[k - 3], mag[k - 2], mag[k + 2], mag[k + 3]];
            sides.sort_unstable_by(f32::total_cmp);
            let background = 0.5 * (sides[1] + sides[2]);
            // Broad kicks lose most of their weight even with gentler
            // subtraction below A2, where bass partials are closely spaced.
            let harmonic =
                mag[k] - (if k as f64 * bin_hz < 110.0 { 1.25 } else { 1.5 }) * background;
            if harmonic <= 0.0 {
                continue;
            }
            // Interpolate the original lobe so subtraction doesn't shift pitch.
            let (a, b, c) = (
                (mag[k - 1] + 1e-9).ln() as f64,
                (mag[k] + 1e-9).ln() as f64,
                (mag[k + 1] + 1e-9).ln() as f64,
            );
            let d = a - 2.0 * b + c;
            let delta = if d.abs() > 1e-9 {
                (0.5 * (a - c) / d).clamp(-0.5, 0.5)
            } else {
                0.0
            };
            peaks.push(Peak {
                freq: (k as f64 + delta) * bin_hz,
                weight: (harmonic / max).sqrt() as f64,
            });
        }
    }
    peaks
}

pub fn estimate_key_with(samples: &[f32], params: &KeyParams) -> Option<KeyEstimate> {
    estimate_key_while(samples, params, &|| true)
}

pub fn estimate_key_while(
    samples: &[f32],
    params: &KeyParams,
    active: &dyn Fn() -> bool,
) -> Option<KeyEstimate> {
    let x = decimate_while(samples, active)?;
    if x.len() < N * 2 {
        return None;
    }
    // Read every frame. A stride over a long song falls into step with its
    // chord loop, so a tenth of a second could change the key or lose it.
    let total = (x.len() - N) / HOP + 1;
    let fft = Fft::new(N);
    let window: Vec<f32> = (0..N)
        .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / N as f32).cos())
        .collect();
    let (mut re, mut im) = (vec![0.0f32; N], vec![0.0f32; N]);
    let mut frames: Vec<Vec<Peak>> = Vec::new();
    for idx in 0..total {
        if !active() {
            return None;
        }
        let off = idx * HOP;
        // Skip impulsive frames (isolated clicks, hits in silence): a pitch cannot be
        // heard in them and their leakage looks like structured peaks.
        let mut blocks = [0.0f32; 16];
        for (b, chunk) in x[off..off + N].chunks_exact(N / 16).enumerate() {
            blocks[b] = chunk.iter().map(|v| v * v).sum();
        }
        let total: f32 = blocks.iter().sum();
        blocks.sort_by(|a, b| b.total_cmp(a));
        if total > 0.0 && blocks[..3].iter().sum::<f32>() > 0.8 * total {
            frames.push(Vec::new());
            continue;
        }
        for i in 0..N {
            re[i] = x[off + i] * window[i];
            im[i] = 0.0;
        }
        fft.forward(&mut re, &mut im);
        frames.push(frame_peaks(&re, &im));
    }
    // Tuning: weighted histogram of peak deviations from the equal-tempered grid.
    let mut tuning = 0.0;
    if params.estimate_tuning {
        let mut hist = [0.0f64; 33];
        for p in frames.iter().flatten() {
            let semis = 12.0 * (p.freq / 440.0).log2();
            let dev = semis - semis.round(); // -0.5..0.5
            let bin = (((dev + 0.5) * 33.0) as usize).min(32);
            hist[bin] += p.weight;
        }
        let smooth: Vec<f64> = (0..33)
            .map(|i| hist[(i + 32) % 33] + 2.0 * hist[i] + hist[(i + 1) % 33])
            .collect();
        let best = (0..33)
            .max_by(|a, b| smooth[*a].total_cmp(&smooth[*b]))
            .unwrap();
        tuning = (best as f64 + 0.5) / 33.0 - 0.5;
    }
    let mut sharp_sum = 0.0;
    for peaks in &frames {
        if !active() {
            return None;
        }
        let mut w: Vec<f64> = peaks.iter().map(|p| p.weight).collect();
        w.sort_by(|a, b| b.total_cmp(a));
        let total: f64 = w.iter().sum();
        if total > 0.0 {
            sharp_sum += w.iter().take(8).sum::<f64>() / total;
        }
    }
    let mean_sharp = sharp_sum / frames.len().max(1) as f64;
    let mut chroma = [0.0f64; 12];
    let mut bass = [0.0f64; 12];
    for peaks in &frames {
        if !active() {
            return None;
        }
        let (mut fc, mut fb) = ([0.0f64; 12], [0.0f64; 12]);
        for p in peaks {
            let semis = 12.0 * (p.freq / 440.0).log2() - tuning;
            let pc = ((semis.round() as i64 + 9).rem_euclid(12)) as usize;
            let off = (semis - semis.round()).abs();
            let w = p.weight * (1.0 - 2.0 * off).max(0.0);
            fc[pc] += w;
            // Third harmonic implies a fundamental a fifth below.
            fc[(pc + 5) % 12] += params.harmonic_weight * w;
            if p.freq < 260.0 {
                fb[pc] += w;
            }
        }
        for (acc, f) in [(&mut chroma, &fc), (&mut bass, &fb)] {
            let s: f64 = f.iter().sum();
            if s > 1e-9 {
                for i in 0..12 {
                    acc[i] += f[i] / s;
                }
            }
        }
    }
    let norm = |c: &mut [f64; 12]| {
        let s: f64 = c.iter().sum();
        if s > 1e-9 {
            c.iter_mut().for_each(|v| *v /= s);
        }
    };
    norm(&mut chroma);
    norm(&mut bass);
    let mut combined = [0.0f64; 12];
    for i in 0..12 {
        combined[i] = chroma[i] + params.bass_weight * bass[i];
    }
    if combined.iter().sum::<f64>() <= 1e-9 {
        return None;
    }
    // Flat chroma (percussion, noise) is not tonal: refuse rather than guess.
    let mean = combined.iter().sum::<f64>() / 12.0;
    let peak = combined.iter().cloned().fold(0.0, f64::max);
    if std::env::var("BK_DEBUG").is_ok() {
        eprintln!(
            "key debug: peakiness {:.3} sharp {:.3}",
            peak / mean,
            mean_sharp
        );
    }
    if peak < params.min_peakiness * mean {
        return None;
    }
    let mut est = score_chroma(&combined, params.profile, tuning * 100.0);
    est.sharpness = mean_sharp;
    if std::env::var("BK_DEBUG").is_ok() {
        eprintln!(
            "key debug: fit {:.3} margin {:.3} frames {}",
            est.fit,
            est.margin,
            frames.len()
        );
    }
    Some(est)
}

fn corr(a: &[f64; 12], b: &[f64; 12], shift: usize) -> f64 {
    let ma = a.iter().sum::<f64>() / 12.0;
    let mb = b.iter().sum::<f64>() / 12.0;
    let (mut num, mut da, mut db) = (0.0, 0.0, 0.0);
    for i in 0..12 {
        let (x, y) = (a[(i + shift) % 12] - ma, b[i] - mb);
        num += x * y;
        da += x * x;
        db += y * y;
    }
    if da <= 0.0 || db <= 0.0 {
        0.0
    } else {
        num / (da * db).sqrt()
    }
}

pub fn score_chroma(chroma: &[f64; 12], profile: Profile, tuning_cents: f64) -> KeyEstimate {
    let sets: Vec<(&[f64; 12], &[f64; 12])> = match profile {
        Profile::KrumhanslKessler => vec![(&KK_MAJOR, &KK_MINOR)],
        Profile::Temperley => vec![(&TP_MAJOR, &TP_MINOR)],
        Profile::Shaath => vec![(&SH_MAJOR, &SH_MINOR)],
        Profile::Blend => vec![
            (&KK_MAJOR, &KK_MINOR),
            (&TP_MAJOR, &TP_MINOR),
            (&SH_MAJOR, &SH_MINOR),
        ],
    };
    let mut scores = [0.0f64; 24];
    for (maj, min) in &sets {
        let mut s = [0.0f64; 24];
        for t in 0..12 {
            // Rotating the chroma by `t` aligns tonic `t` with profile index 0.
            s[t] = corr(chroma, maj, t);
            s[t + 12] = corr(chroma, min, t);
        }
        for i in 0..24 {
            scores[i] += s[i] / sets.len() as f64;
        }
    }
    let mut order: Vec<usize> = (0..24).collect();
    order.sort_by(|a, b| scores[*b].total_cmp(&scores[*a]));
    let (best, second) = (order[0], order[1]);
    KeyEstimate {
        tonic: (best % 12) as u8,
        minor: best >= 12,
        confidence: ((scores[best] - scores[second]) / 0.15).clamp(0.0, 1.0),
        fit: scores[best],
        margin: scores[best] - scores[second],
        tuning_cents,
        sharpness: 0.0,
        scores,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn triad_audio(freqs: &[f64], seconds: f64) -> Vec<f32> {
        let n = (22050.0 * seconds) as usize;
        (0..n)
            .map(|i| {
                let t = i as f64 / 22050.0;
                freqs
                    .iter()
                    .map(|f| {
                        (2.0 * std::f64::consts::PI * f * t).sin()
                            + 0.4 * (4.0 * std::f64::consts::PI * f * t).sin()
                    })
                    .sum::<f64>() as f32
                    * 0.1
            })
            .collect()
    }

    /// A server copy of a song had no key while a stream of the same song had
    /// one: only 160 frames were read, in step with the chord loop.
    #[test]
    fn the_key_of_a_long_song_does_not_depend_on_where_it_starts() {
        // 1000 analysis frames; a 160-frame stride equals this loop.
        let loop_seconds = 6.25 * HOP as f64 / RATE;
        let song = |start: f64| -> Vec<f32> {
            (0..22050 * 372)
                .map(|i| {
                    let t = start + f64::from(i) / 22050.0;
                    let chord = if t % loop_seconds < 1.4 {
                        [261.63, 329.63, 392.0]
                    } else {
                        [277.18, 349.23, 415.3]
                    };
                    let sum: f64 = chord
                        .iter()
                        .map(|f| (std::f64::consts::TAU * f * t).sin())
                        .sum();
                    (sum * 0.2) as f32
                })
                .collect()
        };
        let expected = estimate_key(&song(0.0)).unwrap();
        for start in [0.4, 0.8, 1.2, 1.6, 2.0] {
            let key = estimate_key(&song(start)).unwrap();
            assert_eq!(key.name(), expected.name(), "from {start} s");
            assert!(
                (key.margin - expected.margin).abs() < 0.02,
                "from {start} s"
            );
        }
    }

    #[test]
    fn tuned_chord_survives_repeated_bass_drum_hits() {
        let offset = 2.0_f64.powf(24.0 / 1200.0);
        let mut audio = triad_audio(&[220.0 * offset, 261.6256 * offset, 329.6276 * offset], 4.0);
        for (i, sample) in audio.iter_mut().enumerate() {
            let t = (i % 11025) as f64 / 22050.0;
            // A low drum with a falling pitch and short exponential decay.
            let phase = std::f64::consts::TAU * (73.0 * t + 0.8 * (1.0 - (-40.0 * t).exp()));
            *sample = 0.1 * *sample + (0.8 * (-15.0 * t).exp() * phase.sin()) as f32;
        }
        let k = estimate_key(&audio).unwrap();
        assert_eq!(k.name(), "Am", "{k:?}");
        assert!((k.tuning_cents - 24.0).abs() < 4.0, "{k:?}");
    }

    #[test]
    fn detects_c_major_and_a_minor() {
        // C major chord progression emphasising the tonic triad.
        let mut c = triad_audio(&[130.81, 164.81, 196.0, 261.63], 12.0);
        c.extend(triad_audio(&[174.61, 220.0, 261.63], 4.0));
        c.extend(triad_audio(&[130.81, 164.81, 196.0, 261.63], 8.0));
        let k = estimate_key(&c).unwrap();
        assert_eq!((k.tonic, k.minor), (0, false), "{}", k.name());
        assert_eq!(k.camelot(), "8B");
        let a = triad_audio(&[110.0, 130.81, 164.81, 220.0], 24.0);
        let k = estimate_key(&a).unwrap();
        assert_eq!((k.tonic, k.minor), (9, true), "{}", k.name());
        assert_eq!(k.camelot(), "8A");
    }

    #[test]
    fn rejects_silence_and_percussion_only_audio() {
        assert!(estimate_key(&vec![0.0; 22050 * 40]).is_none());
        let n = 22050 * 40;
        let mut clicks = vec![0.0f32; n];
        for offset in (0..n - 64).step_by(22050 / 2) {
            for (i, s) in clicks[offset..offset + 64].iter_mut().enumerate() {
                *s = if i % 2 == 0 { 0.8 } else { -0.8 };
            }
        }
        assert!(
            estimate_key(&clicks).is_none(),
            "percussion-only signal was labeled a key"
        );
    }

    #[test]
    fn sustained_triads_classify_over_a_short_window() {
        let a = triad_audio(&[220.0, 261.6256, 329.6276], 10.0);
        let k = estimate_key(&a).unwrap();
        assert_eq!(k.name(), "Am");
        assert!(k.fit > 0.2 && k.margin > 0.01);
    }

    #[test]
    fn camelot_wheel_matches_convention() {
        let k = |t, m| {
            KeyEstimate {
                tonic: t,
                minor: m,
                confidence: 1.0,
                fit: 1.0,
                margin: 0.1,
                tuning_cents: 0.0,
                sharpness: 0.0,
                scores: [0.0; 24],
            }
            .camelot()
        };
        assert_eq!(k(7, false), "9B"); // G major
        assert_eq!(k(4, true), "9A"); // E minor
        assert_eq!(k(11, false), "1B"); // B major
        assert_eq!(k(1, true), "12A"); // Db minor (C# minor)
    }
}

#[cfg(test)]
mod name_tests {
    use super::*;
    #[test]
    fn names_round_trip_and_map_to_camelot() {
        assert_eq!(parse_key_name("Bbm"), Some((10, true)));
        assert_eq!(parse_key_name("F#"), Some((6, false)));
        assert_eq!(camelot_for_name("Am").as_deref(), Some("8A"));
        assert_eq!(camelot_for_name("C").as_deref(), Some("8B"));
        assert_eq!(camelot_for_name("nonsense"), None);
        assert_eq!(key_name(1, true), "Dbm");
    }
}
