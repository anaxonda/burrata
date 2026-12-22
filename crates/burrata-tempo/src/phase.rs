//! Cheap beat-phase estimate for live audio: fold an onset envelope at a known beat period.

/// Fold the 10 ms onset envelope at the beat period and return
/// (milliseconds since the last beat at window end, phase concentration 0..1).
/// O(n), no FFT: cheap enough to run on every live estimate.
pub fn fold_beat_phase(envelope: &[f64], frame_seconds: f64, bpm: f64) -> Option<(f64, f64)> {
    local_pulse(envelope, frame_seconds, bpm).map(|(_, ago, confidence)| (ago, confidence))
}

/// Refine the local period and phase together. A narrow, circular template
/// lets a second attack contribute a separate peak instead of rotating the
/// beat toward it. Linear splatting keeps the score continuous across bins.
pub fn local_pulse(x: &[f64], dt: f64, bpm: f64) -> Option<(f64, f64, f64)> {
    if x.len() < 100 || !(30.0..=300.0).contains(&bpm) || !dt.is_finite() || dt <= 0. {
        return None;
    }
    let x = &x[x.len().saturating_sub((8. / dt) as usize)..];
    let mass: f64 = x.iter().sum();
    if mass <= 1e-9 {
        return None;
    }
    const N: usize = 64;
    let mut best = (0., bpm, 0.);
    for step in -16i32..=16 {
        // Ignore a single search increment either side. Quantization of a
        // stationary peak between bins can otherwise invent a small drift.
        if step.abs() == 1 {
            continue;
        }
        let rate = bpm * (1. + step as f64 * 0.001);
        let bins = dt * rate / 60. * N as f64;
        let mut h = [0.; N];
        for (i, &v) in x.iter().rev().enumerate() {
            let bin = (i as f64 + 0.5) * bins;
            let j = bin as usize % N;
            h[j] += v * (1. - bin.fract());
            h[(j + 1) % N] += v * bin.fract();
        }
        for j in 0..N {
            let at = |k: usize| h[(j + k) % N];
            let score = (4. * at(0)
                + 3. * (at(1) + at(N - 1))
                + 2. * (at(2) + at(N - 2))
                + at(3)
                + at(N - 3))
                * (1. - 0.0002 * (step * step) as f64);
            if score > best.0 {
                let mut moment = 0.;
                let mut weight = 0.;
                for k in -4..=4 {
                    let v = at((N as i32 + k) as usize);
                    moment += v * k as f64;
                    weight += v;
                }
                best = (score, rate, (j as f64 + moment / weight) / N as f64);
            }
        }
    }
    let (_, rate, cycles) = best;
    let period = 60000. / rate;
    let conf = ((best.0 / mass - 0.25) / 3.75).clamp(0., 1.);
    Some((rate, cycles.rem_euclid(1.) * period, conf))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_last_beat_relative_to_window_end() {
        // 10 ms frames, 120 BPM (a pulse every 50 frames), 10.13 s window: last pulse at 10.0 s.
        let mut env = vec![0.0; 1013];
        for i in (0..1013).step_by(50) {
            env[i] = 1.0;
        }
        let (ago, conf) = fold_beat_phase(&env, 0.01, 120.0).unwrap();
        assert!((ago - 130.0).abs() < 25.0, "{ago}");
        assert!(conf > 0.7);
    }

    #[test]
    fn unstructured_noise_has_low_phase_confidence() {
        let mut x = 12345u32;
        let env: Vec<f64> = (0..1000)
            .map(|_| {
                x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                (x >> 16) as f64 / 65535.0
            })
            .collect();
        let (_, conf) = fold_beat_phase(&env, 0.01, 123.0).unwrap();
        assert!(conf < 0.2, "{conf}");
    }

    /// Music-like envelope: a strong kick on every beat plus weaker off-beat hats and decaying tails. The fold must still return a beat
    /// position (always Some for any audible envelope) and place it within 30 ms; its concentration is modest (well under a click track),
    /// which is why the UI rescales it instead of treating it as a 0..1 confidence.
    #[test]
    fn music_like_envelope_keeps_a_beat_position_with_modest_concentration() {
        let (frames, period) = (1200usize, 50usize); // 12 s of 10 ms frames at 120 BPM
        let mut env = vec![0.02; frames];
        for beat in (0..frames).step_by(period) {
            for k in 0..8 {
                if beat + k < frames {
                    env[beat + k] += 1.0 * (-(k as f64) / 2.0).exp();
                }
            }
            let hat = beat + period / 2;
            if hat < frames {
                env[hat] += 0.7;
            }
        }
        // Last kick at frame 1150, window end at 1200: 500 ms ago.
        let (ago, conf) = fold_beat_phase(&env, 0.01, 120.0).expect("phase present");
        assert!((ago - 500.0).abs() < 30.0, "{ago}");
        assert!(conf > 0.1 && conf < 0.7, "{conf}");
    }
}

#[test]
fn syncopation_does_not_pull_the_beat_toward_the_pickup() {
    let mut x = vec![0.; 1200];
    for i in (10..1200).step_by(50) {
        x[i] = 1.;
        x[i + 37] = 0.65;
    }
    let (ago, _) = fold_beat_phase(&x, 0.01, 120.).unwrap();
    assert!((ago - 400.).abs() < 15., "{ago}");
}
