//! Cheap beat-phase estimate for live audio: fold an onset envelope at a known beat period.

/// Fold the 10 ms onset envelope at the beat period and return
/// (milliseconds since the last beat at window end, phase concentration 0..1).
/// O(n), no FFT: cheap enough to run on every live estimate.
pub fn fold_beat_phase(envelope: &[f64], frame_seconds: f64, bpm: f64) -> Option<(f64, f64)> {
    if envelope.len() < 100 || !(30.0..=300.0).contains(&bpm) {
        return None;
    }
    let period = 60.0 / bpm / frame_seconds; // frames per beat
    let (mut re, mut im, mut total) = (0.0, 0.0, 0.0);
    for (i, v) in envelope.iter().enumerate() {
        let angle = std::f64::consts::TAU * (i as f64 + 0.5) / period;
        re += v * angle.cos();
        im += v * angle.sin();
        total += v;
    }
    if total <= 1e-9 {
        return None;
    }
    let concentration = (re * re + im * im).sqrt() / total;
    // Beats occur where the folded onset energy peaks: angle = atan2(im, re).
    let peak_angle = im.atan2(re).rem_euclid(std::f64::consts::TAU);
    let end_angle =
        (std::f64::consts::TAU * envelope.len() as f64 / period).rem_euclid(std::f64::consts::TAU);
    let ago_frames = ((end_angle - peak_angle).rem_euclid(std::f64::consts::TAU))
        / std::f64::consts::TAU
        * period;
    // Onset frames lead the perceived beat slightly; report the onset time itself.
    Some((
        ago_frames * frame_seconds * 1000.0,
        concentration.clamp(0.0, 1.0),
    ))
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
