//! What the zoomed beat grid draws between its lines: 45 levels a second in which
//! drum hits stand out, also in loud masters whose plain level hardly moves.
//!
//! Most of a value is measured against the few seconds around it: the
//! level between their quiet and loud moments, and the last attack with a short
//! decay. The whole is scaled by how loud the passage is in the song.
use burrata_core::analysis_model::BeatLevels;

/// Of 22,050 Hz mono: exactly 45 a second.
const HOP: usize = 490;
/// Local reference: 2 s to either side, taken once a second.
const STEP: usize = BeatLevels::PER_SECOND;
const AROUND: usize = 2 * STEP;
/// A rise below this (in logarithmic units, both bands together) is no hit.
const HIT: f32 = 0.5;
const DECAY: f32 = 0.62;

fn at(sorted: &[f32], part: f32) -> f32 {
    sorted[((sorted.len() - 1) as f32 * part) as usize]
}

/// None under a second.
pub fn curve(pcm: &[f32]) -> Option<BeatLevels> {
    let n = pcm.len() / HOP;
    if n < STEP {
        return None;
    }
    let (mut level, mut rise) = (Vec::with_capacity(n), Vec::with_capacity(n));
    let (mut smooth, mut last) = (0f32, None::<[f32; 2]>);
    for block in pcm.chunks_exact(HOP) {
        let (mut low, mut high, mut peak) = (0f32, 0f32, 0f32);
        for &x in block {
            smooth += 0.05 * (x - smooth);
            low += smooth * smooth;
            high += (x - smooth) * (x - smooth);
            peak = peak.max(x.abs());
        }
        let (low, high) = (low / HOP as f32, high / HOP as f32);
        level.push(low.sqrt() + high.sqrt() + 0.5 * peak);
        let now = [(1. + 3000. * low).ln(), (1. + 3000. * high).ln()];
        let before = last.replace(now).unwrap_or(now);
        rise.push((now[0] - before[0]).max(0.) + (now[1] - before[1]).max(0.));
    }
    let loud = {
        let mut sorted = level.clone();
        sorted.sort_by(f32::total_cmp);
        at(&sorted, 0.95).max(1e-4)
    };
    // (quiet, loud, hit) around every second.
    let around: Vec<[f32; 3]> = (0..n.div_ceil(STEP) + 1)
        .map(|k| {
            let range = (k * STEP).min(n - 1).saturating_sub(AROUND)..(k * STEP + AROUND).min(n);
            let mut levels = level[range.clone()].to_vec();
            let mut rises = rise[range].to_vec();
            levels.sort_by(f32::total_cmp);
            rises.sort_by(f32::total_cmp);
            [at(&levels, 0.1), at(&levels, 0.95), at(&rises, 0.97)]
        })
        .collect();
    let mut attack = 0f32;
    let values = (0..n)
        .map(|i| {
            let (k, part) = (i / STEP, (i % STEP) as f32 / STEP as f32);
            let [quiet, top, hit] =
                std::array::from_fn(|j| around[k][j] * (1. - part) + around[k + 1][j] * part);
            attack = (rise[i] / hit.max(HIT)).min(1.).max(attack * DECAY);
            // A steady sound has no range of its own to spread out.
            let range = (top - quiet).max(0.3 * top).max(1e-6);
            let within = ((level[i] - quiet) / range).clamp(0., 1.);
            let passage = (top / loud).min(1.).sqrt();
            let value = passage * (0.12 + 0.33 * within + 0.55 * attack);
            BeatLevels::encode(if level[i] < 1e-4 { 0. } else { value })
        })
        .collect();
    Some(BeatLevels {
        start_ms: 0.,
        values,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(curve: &BeatLevels) -> Vec<i32> {
        curve.values.bytes().map(|b| i32::from(b) - 35).collect()
    }

    /// Clicks over a loud steady tone, as in a heavily limited master.
    #[test]
    fn hits_stand_at_their_beat_and_out_of_a_loud_mix() {
        let clicks: Vec<f64> = (0..60).map(|i| 0.41 + f64::from(i) * 0.4873).collect();
        let mut pcm: Vec<f32> = (0..22050 * 30)
            .map(|i| 0.6 * (i as f32 * 0.09).sin())
            .collect();
        for at in &clicks {
            let from = (at * 22050.) as usize;
            for (i, x) in pcm[from..].iter_mut().take(900).enumerate() {
                *x += 0.35 * (i as f32 * 1.1).sin() * (-(i as f32) / 250.).exp();
            }
        }
        let curve = curve(&pcm).unwrap();
        assert_eq!(curve.values.len(), 30 * 45);
        let levels = values(&curve);
        for at in &clicks {
            // The highest value within half a beat is the click, within 25 ms.
            let middle = (at * 45.) as usize;
            let range = middle.saturating_sub(10)..(middle + 11).min(levels.len());
            let best = range
                .clone()
                .max_by_key(|i| (levels[*i], -(*i as i64)))
                .unwrap();
            let centre = (best as f64 + 0.5) / 45.;
            assert!((centre - at).abs() <= 0.025, "{at}: {centre}");
            let rest = levels[(middle + 9).min(levels.len() - 1)];
            assert!(levels[best] >= 2 * rest, "{at}: {} {rest}", levels[best]);
        }
    }

    #[test]
    fn steady_sound_and_silence_show_no_hits() {
        let tone: Vec<f32> = (0..22050 * 10)
            .map(|i| 0.5 * (i as f32 * 0.09).sin())
            .collect();
        let levels = values(&curve(&tone).unwrap());
        let (low, high) = levels[10..440]
            .iter()
            .fold((99, 0), |(a, b), v| (a.min(*v), b.max(*v)));
        assert!(high - low <= 8, "{low} {high}");
        assert!(values(&curve(&vec![0.; 22050 * 10]).unwrap())
            .iter()
            .all(|v| *v == 0));
        assert!(curve(&[0.; 22049]).is_none());
    }
}
