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
        for k in 1..41 {
            out[frame + 2] += (bands[k] - prev[k - 1].max(prev[k]).max(prev[k + 1])).max(0.)
                * if k < 6 { 2. } else { 1. };
        }
        prev = bands;
    }
    out
}
