// Causal local Fourier kernels. Evaluate their overlap sum near the right
// edge by adding phasors and their derivatives (instantaneous frequency).
pub(super) fn plp(x: &[f64], dt: f64, bpm: f64, delay: f64) -> Option<(f64, f64, f64)> {
    use std::f64::consts::{PI, TAU};
    let mut re = 0.;
    let mut im = 0.;
    let mut dr = 0.;
    let mut di = 0.;
    let mut total = 0.;
    let n = (3. / dt).round() as usize;
    let hann = |k: usize| 0.5 + 0.5 * (PI * k as f64 / n as f64).cos();
    for age in (0..n).step_by(10) {
        let end = x.len() - age;
        let mut best = (0., 0., 0., 0.);
        let span = &x[end - n..end];
        let mass: f64 = span
            .iter()
            .rev()
            .enumerate()
            .map(|(k, v)| hann(k) * v)
            .sum();
        if mass < 1e-8 {
            continue;
        }
        for j in -8..=8 {
            let w = TAU * (bpm + j as f64 * 0.5) / 60.;
            let (s, c) = (w * dt).sin_cos();
            let (mut a, mut b) = (0., 0.);
            for (k, v) in span.iter().rev().enumerate().rev() {
                (a, b) = (a * c - b * s + v * hann(k), a * s + b * c);
            }
            let amp = a.hypot(b);
            if amp > best.0 {
                best = (amp, a, b, w)
            }
        }
        let (_, a, b, w) = best;
        let (s, c) = (w * ((age as f64 + 0.5) * dt + delay)).sin_cos();
        let weight = hann(age);
        let r = (a * c - b * s) * weight / mass;
        let i = (a * s + b * c) * weight / mass;
        re += r;
        im += i;
        dr -= i * w;
        di += r * w;
        total += weight;
    }
    let mag = re.hypot(im);
    if mag < 1e-8 {
        return None;
    }
    let local = ((re * di - im * dr) / (mag * mag) * 60. / TAU).clamp(bpm - 3., bpm + 3.);
    Some((
        local,
        im.atan2(re).rem_euclid(TAU) / TAU * 60000. / local,
        mag / total,
    ))
}

// Triangular mel filters, log magnitude, frequency max over prior frame.
pub(super) fn flux(pcm: &[f32]) -> Vec<f64> {
    flux_inner(pcm, false)
}
fn flux_inner(pcm: &[f32], harmonic: bool) -> Vec<f64> {
    let mut history = [[0.; 42]; 5];
    const N: usize = 1024;
    let fft = burrata_tempo::fft::Fft::new(N);
    let mut re = [0.; N];
    let mut im = [0.; N];
    let mut prev = [0f64; 42];
    let mut out = vec![0.; pcm.len() / 220];
    for (frame, window) in pcm.windows(N).step_by(220).enumerate() {
        for (i, v) in window.iter().enumerate() {
            re[i] = v * (0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / N as f32).cos())
        }
        im.fill(0.);
        fft.forward(&mut re, &mut im);
        let mut bands = [0f64; 42];
        for k in 1..N / 2 {
            let m =
                41. * (1. + k as f64 * 22050. / N as f64 / 700.).ln() / (1f64 + 11025. / 700.).ln();
            let b = m as usize;
            let amp = re[k].hypot(im[k]) as f64;
            bands[b] += amp * (1. - m.fract());
            bands[b + 1] += amp * m.fract();
        }
        for v in &mut bands {
            *v = (*v).ln_1p()
        }
        if harmonic {
            history[frame % 5] = bands;
            for k in 1..18 {
                let mut column = history.map(|row| row[k]);
                column.sort_by(f64::total_cmp);
                bands[k] = column[2];
                out[frame] += (bands[k] - prev[k]).max(0.) * if k < 5 { 2. } else { 1. };
            }
            prev = bands;
            continue;
        }
        for k in 1..41 {
            out[frame + 2] += (bands[k] - prev[k - 1].max(prev[k]).max(prev[k + 1])).max(0.)
                * if k < 6 { 2. } else { 1. };
        }
        prev = bands;
    }
    out
}

// Compare periodicity on the same trailing PCM. Suppress percussive
// transients with a five-frame temporal median before computing novelty.
#[cfg(not(test))]
pub(super) fn harmonic(pcm: &[f32]) -> Option<super::live::LiveBpmEstimate> {
    use super::live;
    if pcm.len() < 22050 * 12 {
        return None;
    }
    let mut energy = live::multiband_onsets(pcm, 22050, 1, 220);
    let mut changes = flux_inner(pcm, true);
    let weight = |x: &[f64]| {
        let periodic = live::correlations(x, 100)[30..]
            .iter()
            .copied()
            .fold(0., f64::max);
        periodic.powi(2) / (x.iter().map(|v| v * v).sum::<f64>().sqrt().max(1e-8))
    };
    let (a, b) = (weight(&energy), weight(&changes));
    for (e, h) in energy.iter_mut().zip(changes.drain(..)) {
        *e = *e * a + h * b;
    }
    let dt = 220. / 22050.;
    let (tempo, confidence, related_tempo_alternative_bpm) = live::stable_tempo(&energy, dt, true)?;
    let (bpm, age, conf) = burrata_tempo::phase::local_pulse(&energy, dt, tempo)?;
    Some(live::LiveBpmEstimate {
        bpm,
        confidence,
        related_tempo_alternative_bpm,
        window_seconds: 12.,
        last_beat_ago_ms: Some(
            (age + 12. + (pcm.len() % 220) as f64 * 1000. / 22050.).rem_euclid(60000. / bpm),
        ),
        beat_phase_confidence: Some(conf),
    })
}
