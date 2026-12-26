//! One steady beat level for a whole song.
//!
//! The model can slip between a tempo and its double inside one song, or run a slow song at double tempo throughout, so
//! that every second pulse falls between the beats people tap. This finds the fast lattice both levels share, picks one
//! level for the song and rewrites the beats on it. An even grid at an ordinary tempo is returned unchanged.
//! The limits come from human taps: docs/beat-phase-evaluation.md, "One beat level per song".

/// Hardly anybody taps along faster than this (beats a minute): such grids are double tempo.
const TOP_BPM: f64 = 185.;
/// Where both levels are used equally, faster than this counts as double tempo.
const BALANCE_BPM: f64 = 172.;
const BALANCE_SLOPE: f64 = 5.5;
/// Share of the time at half the lattice tempo that makes a song mixed.
const MIXED: f64 = 0.08;
/// Less time than this on the two levels: no steady lattice, leave the beats alone.
const COVERAGE: f64 = 0.6;
/// Evidence for one half of a fast grid over the other. An even fast grid needs the first, a mixed one the second.
const SURE: f64 = 1.0;
const LIKELY: f64 = 0.5;
const ATTACK_WEIGHT: f64 = 1.5;
const MISSING: f64 = 1.5;
/// Breaks up to this long are bridged at the song's own tempo.
const BRIDGE_MS: f64 = 8000.;

/// Beat times of a song in milliseconds.
#[derive(Debug, Clone, PartialEq)]
pub enum Beats {
    Sure(Vec<u32>),
    /// The song may be at half this tempo, but nothing tells which half of the beats to keep, and the wrong one puts
    /// every pulse between the beats. These are all of them, evenly spaced: use a second opinion if there is one.
    Unsure(Vec<u32>),
}

struct Level {
    period: f64,
    fast: f64,
    slow: f64,
}

fn near(gap: f64, period: f64) -> bool {
    (gap / period - 1.).abs() <= 0.13
}

fn level(beats: &[f64]) -> Option<Level> {
    let gaps: Vec<f64> = beats
        .windows(2)
        .map(|w| w[1] - w[0])
        .filter(|d| *d < 2500.)
        .collect();
    if gaps.len() < 8 {
        return None;
    }
    let total: f64 = gaps.iter().sum();
    let share = |p: f64| gaps.iter().filter(|d| near(**d, p)).sum::<f64>() / total;
    let fit = |p: f64| -> f64 {
        let weight = |d: &f64| (-((d / p - 1.) / 0.05).powi(2)).exp() * d;
        gaps.iter().map(weight).sum()
    };
    let mut best: Option<(f64, f64)> = None;
    for p in (200..1000).step_by(5).map(f64::from) {
        if share(p) < 0.08 {
            continue;
        }
        let score = fit(p) + fit(2. * p);
        if best.is_none_or(|b| score > b.0) {
            best = Some((score, p));
        }
    }
    let p = best?.1;
    let mut own: Vec<f64> = gaps.iter().copied().filter(|d| near(*d, p)).collect();
    own.sort_unstable_by(f64::total_cmp);
    Some(Level {
        period: (own[own.len() / 2] + own[(own.len() - 1) / 2]) / 2.,
        fast: share(p),
        slow: share(2. * p),
    })
}

/// Beats without a break between them: (place on the fast lattice, time).
type Run = Vec<(i64, f64)>;

fn runs(beats: &[f64], period: f64) -> Vec<Run> {
    let mut p = period;
    let mut place = 0;
    let mut out = vec![vec![(0, beats[0])]];
    for w in beats.windows(2) {
        let d = w[1] - w[0];
        let steps = (d / p).round_ties_even();
        place += steps.max(1.) as i64;
        if (1. ..=8.).contains(&steps) && (d / p - steps).abs() <= 0.22 * steps.min(1.5) {
            // Follow a tempo that drifts.
            if steps <= 2. {
                p = 0.9 * p + 0.1 * d / steps;
            }
        } else {
            out.push(Vec::new());
        }
        out.last_mut().unwrap().push((place, w[1]));
    }
    out.retain(|r| r.len() >= 4);
    out
}

fn ends(run: &Run) -> (i64, i64) {
    (run[0].0, run[run.len() - 1].0)
}

/// Times of the lattice places inside a run that `every` and `half` select. A place without a beat is filled in evenly.
fn kept(run: &Run, every: i64, half: i64) -> Vec<f64> {
    let (first, last) = ends(run);
    let mut i = 0;
    let mut out = Vec::new();
    for place in first..=last {
        while i + 1 < run.len() && run[i + 1].0 <= place {
            i += 1;
        }
        if place % every != half {
            continue;
        }
        let (at, t) = run[i];
        out.push(match run.get(i + 1) {
            Some(&(to, u)) => t + (u - t) * (place - at) as f64 / (to - at) as f64,
            None => t,
        });
    }
    out
}

/// How much a beat looks like one people tap: the model's own likelihood and the strength of the attack,
/// both relative to the song's other beats.
fn evidence<'a>(beats: &[f64], logits: &'a [f32], attack: &'a [f32]) -> impl Fn(f64) -> f64 + 'a {
    let peak = |x: &[f32], t: f64| {
        let j = (t / 20.).round_ties_even() as usize;
        let around = x.get(j.saturating_sub(2)..(j + 3).min(x.len()));
        let top = around.unwrap_or_default().iter().copied();
        top.reduce(f32::max).map_or(0., f64::from)
    };
    let scale = |x: &[f32]| {
        let n = beats.len() as f64;
        let mean = beats.iter().map(|t| peak(x, *t)).sum::<f64>() / n;
        let square = beats.iter().map(|t| (peak(x, *t) - mean).powi(2));
        (mean, (square.sum::<f64>() / n).sqrt() + 1e-6)
    };
    let (likely, strong) = (scale(logits), scale(attack));
    move |t| {
        (peak(logits, t) - likely.0) / likely.1
            + ATTACK_WEIGHT * (peak(attack, t) - strong.0) / strong.1
    }
}

/// Which half of the lattice to keep in every run, and how clear the choice is.
fn halves(runs: &[Run], period: f64, looks: impl Fn(f64) -> f64) -> (Vec<i64>, f64) {
    let size = |run: &Run| (ends(run).1 - ends(run).0 + 1) as f64 / 2.;
    let score = |run: &Run, half: i64| {
        let (first, last) = ends(run);
        let places = (first..=last).filter(|p| p % 2 == half).count() as f64;
        let (mut sum, mut found) = (0., 0.);
        for (_, t) in run.iter().filter(|(p, _)| p % 2 == half) {
            sum += looks(*t);
            found += 1.;
        }
        (sum - MISSING * (places - found)) / places * size(run).sqrt()
    };
    let scores: Vec<[f64; 2]> = runs.iter().map(|r| [score(r, 0), score(r, 1)]).collect();
    // Changing halves at a break has to outweigh the rhythm carried across it.
    let mut total = scores[0];
    let mut back = Vec::new();
    for u in 1..runs.len() {
        let reach = |before: usize, half: usize| {
            let from = *kept(&runs[u - 1], 2, before as i64).last().unwrap();
            let gap = kept(&runs[u], 2, half as i64)[0] - from;
            let steps = gap / (2. * period);
            let off = if steps.round_ties_even() >= 1. {
                (steps - steps.round_ties_even()).abs()
            } else {
                0.5
            };
            total[before] + if gap < BRIDGE_MS { 1. - 4. * off } else { 0. }
        };
        let from = [0, 1].map(|half| usize::from(reach(1, half) > reach(0, half)));
        total = [0, 1].map(|half| reach(from[half], half) + scores[u][half]);
        back.push(from);
    }
    let mut choice = vec![usize::from(total[1] > total[0])];
    for from in back.iter().rev() {
        choice.push(from[*choice.last().unwrap()]);
    }
    choice.reverse();
    let margin: f64 = scores
        .iter()
        .zip(&choice)
        .map(|(s, &c)| s[c] - s[1 - c])
        .sum();
    let places: f64 = runs.iter().map(size).sum();
    (
        choice.iter().map(|c| *c as i64).collect(),
        margin / places.sqrt(),
    )
}

/// Join the runs into one pulse with `step` between beats. Where nothing steady was found for longer than a bridge
/// (a real tempo change, a long break), the model's own beats stay.
fn join(beats: &[f64], parts: impl Iterator<Item = Vec<f64>>, step: f64) -> Vec<u32> {
    let mut out: Vec<f64> = Vec::new();
    for mut part in parts {
        if let Some(&last) = out.last() {
            if part[0] - last < 0.6 * step {
                part.remove(0);
            }
            let Some(&start) = part.first() else { continue };
            let gap = start - last;
            if gap <= BRIDGE_MS {
                let places = (gap / step).round_ties_even().max(1.) as usize;
                out.extend((1..places).map(|i| last + gap * i as f64 / places as f64));
            } else {
                let inside = |t: &f64| *t > last + 0.6 * step && *t < start - 0.6 * step;
                out.extend(beats.iter().copied().filter(inside));
            }
        }
        out.extend(part);
    }
    // Continue over the uneven beats before the first and after the last run.
    let far = (BRIDGE_MS / step) as usize;
    let (first, last) = (out[0], out[out.len() - 1]);
    let (from, to) = (
        (beats[0] - 0.3 * step).max(0.),
        beats[beats.len() - 1] + 0.3 * step,
    );
    let mut whole: Vec<f64> = (1..=far)
        .map(|k| first - k as f64 * step)
        .take_while(|t| *t >= from)
        .collect();
    whole.reverse();
    whole.extend(out);
    whole.extend(
        (1..=far)
            .map(|k| last + k as f64 * step)
            .take_while(|t| *t <= to),
    );
    let (from, to) = (whole[0] - 0.6 * step, whole[whole.len() - 1] + 0.6 * step);
    let before = beats.iter().filter(|t| **t < from);
    let after = beats.iter().filter(|t| **t > to);
    before
        .chain(&whole)
        .chain(after)
        .map(|t| t.round() as u32)
        .collect()
}

/// `logits` and `attack` have one value per 20 ms.
pub(crate) fn steady(found: Vec<u32>, logits: &[f32], attack: &[f32]) -> Beats {
    let beats: Vec<f64> = found.iter().map(|&t| f64::from(t)).collect();
    let Some(Level { period, fast, slow }) = level(&beats) else {
        return Beats::Sure(found);
    };
    let bpm = 60000. / period;
    let part = slow / (slow + fast);
    let even = part < MIXED;
    if slow + fast < COVERAGE || even && bpm < TOP_BPM {
        return Beats::Sure(found);
    }
    let runs = runs(&beats, period);
    if runs.is_empty() {
        return Beats::Sure(found);
    }
    let all = || join(&beats, runs.iter().map(|r| kept(r, 1, 0)), period);
    let halve =
        bpm >= TOP_BPM || (part / (1. - part)).ln() > BALANCE_SLOPE * (BALANCE_BPM / bpm).ln();
    if !halve {
        return Beats::Sure(all());
    }
    let (choice, clear) = halves(&runs, period, evidence(&beats, logits, attack));
    if clear < if even { SURE } else { LIKELY } {
        return Beats::Unsure(all());
    }
    let parts = runs.iter().zip(choice);
    let parts = parts.map(|(r, half)| kept(r, 2, half));
    Beats::Sure(join(&beats, parts, 2. * period))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (gap in ms, how many) stretches after a first beat at 200 ms.
    fn beats(parts: &[(u32, usize)]) -> Vec<u32> {
        let mut out = vec![200];
        for &(gap, count) in parts {
            for _ in 0..count {
                out.push(out[out.len() - 1] + gap);
            }
        }
        out
    }
    /// Likelihood and attack curves that are high at `strong`, lower at every other beat.
    fn curve(beats: &[u32], strong: impl Fn(u32) -> bool) -> Vec<f32> {
        let mut x = vec![0.; *beats.last().unwrap() as usize / 20 + 10];
        for &t in beats {
            x[t as usize / 20] = if strong(t) { 4. } else { 2. };
        }
        x
    }
    fn gaps(b: &[u32]) -> Vec<u32> {
        b.windows(2).map(|w| w[1] - w[0]).collect()
    }
    fn sure(b: Beats) -> Vec<u32> {
        match b {
            Beats::Sure(b) => b,
            Beats::Unsure(_) => panic!("unsure"),
        }
    }

    #[test]
    fn a_grid_that_flips_level_gets_one_level_on_the_beats_of_its_slow_stretches() {
        // 90 a minute, with stretches at 180.
        let b = beats(&[(660, 20), (330, 40), (660, 30), (330, 50), (660, 20)]);
        let x = curve(&b, |t| (t - 200) % 660 == 0);
        let out = sure(steady(b, &x, &x));
        assert!(gaps(&out).iter().all(|g| *g == 660), "{out:?}");
        assert_eq!(out[0], 200);
    }

    #[test]
    fn the_slow_stretches_alone_can_show_which_half_to_keep() {
        let b = beats(&[(330, 41), (660, 40), (330, 40), (660, 20)]);
        let flat = curve(&b, |_| true);
        let out = sure(steady(b, &flat, &flat));
        assert_eq!(out[1], 200 + 330 + 660);
        assert!(gaps(&out).iter().all(|g| *g == 660), "{out:?}");
    }

    #[test]
    fn an_ordinary_tempo_that_drops_beats_is_filled_in() {
        let b = beats(&[(420, 40), (840, 15), (420, 60)]);
        let x = curve(&b, |_| true);
        let out = sure(steady(b, &x, &x));
        assert!(gaps(&out).iter().all(|g| *g == 420), "{out:?}");
    }

    #[test]
    fn a_double_tempo_grid_keeps_its_strong_half() {
        for first in [0, 300] {
            let b = beats(&[(300, 200)]);
            let x = curve(&b, |t| (t - 200) % 600 == first);
            let out = sure(steady(b, &x, &x));
            assert!(gaps(&out).iter().all(|g| *g == 600));
            assert_eq!((out[1] - 200) % 600, first);
        }
    }

    #[test]
    fn an_even_fast_grid_without_a_strong_half_is_unsure_and_keeps_every_beat() {
        let b = beats(&[(290, 200)]);
        let x = curve(&b, |_| true);
        assert_eq!(steady(b.clone(), &x, &x), Beats::Unsure(b));
    }

    #[test]
    fn a_song_whose_slow_stretches_change_halves_is_unsure() {
        // The slow stretches change halves inside the song.
        let b = beats(&[(660, 30), (330, 21), (660, 30), (330, 21), (660, 6)]);
        let flat = curve(&b, |_| true);
        let Beats::Unsure(out) = steady(b, &flat, &flat) else {
            panic!("sure");
        };
        assert!(gaps(&out).iter().all(|g| *g == 330), "{out:?}");
    }

    #[test]
    fn steady_grids_and_real_tempo_changes_are_left_alone() {
        for b in [
            beats(&[(345, 200)]),
            beats(&[(500, 200)]),
            beats(&[(500, 100), (700, 60)]),
            beats(&[(500, 5)]),
            vec![],
        ] {
            let x = vec![0.; 10_000];
            assert_eq!(steady(b.clone(), &x, &x), Beats::Sure(b));
        }
    }
}
