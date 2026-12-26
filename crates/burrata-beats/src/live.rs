//! The beat of music that is playing now, from what was heard last.
//!
//! The beats found in the last seconds are fitted to one steady pulse, which the caller carries forward to now.
//! Music without a beat must not pulse, so a pulse needs clear and evenly spaced beats.
//! The limits come from human taps: docs/beat-phase-evaluation.md, "Radio without a delay".

/// Least contrast of the beats, share of them that is on the pulse, and share of the pulse that has a beat.
const START: [f64; 3] = [4., 0.8, 0.7];
/// One window like this is enough to start.
const CERTAIN: [f64; 3] = [7., 0.9, 0.85];
const GO_ON: [f64; 3] = [3., 0.6, 0.5];
/// The pulse is fitted to this much of the end of the window.
const TAIL_MS: f64 = 7000.;

/// A steady pulse at the end of a window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pulse {
    pub period_ms: f64,
    /// Time from the last beat to the end of the window.
    pub age_ms: f64,
    pub trust: Trust,
}

/// What a pulse is good for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Trust {
    /// Following a pulse that is already running.
    Follow,
    /// Starting, if the next window agrees. Notes at random times can look this even once, but not twice.
    Clear,
    /// Starting at once.
    Certain,
}

/// `peaks` are beat times in the window with their contrast. `end` is the end of the window.
pub(crate) fn pulse(peaks: &[(u32, f32)], end: f64) -> Option<Pulse> {
    let times: Vec<f64> = peaks.iter().map(|p| f64::from(p.0)).collect();
    let tail = &times[times.partition_point(|t| *t < end - TAIL_MS)..];
    if tail.len() < 4 {
        return None;
    }
    // Count the beats by the usual gap, so that a missing or an extra one does not shift the others.
    let gap = median(tail.windows(2).map(|w| w[1] - w[0]).collect());
    let place = |t: f64| ((t - tail[0]) / gap).round_ties_even();
    let mut periods = Vec::new();
    for (i, a) in tail.iter().enumerate() {
        for b in &tail[i + 1..] {
            let steps = place(*b) - place(*a);
            if steps > 0. {
                periods.push((b - a) / steps);
            }
        }
    }
    periods.sort_unstable_by(f64::total_cmp);
    let period = *periods.get(periods.len() / 2)?;
    if !(230. ..=1500.).contains(&period) {
        return None;
    }
    let off = |from: f64, t: f64| (from - t + period / 2.).rem_euclid(period) - period / 2.;
    let last = tail[tail.len() - 1];
    let beat = last - median(tail.iter().map(|t| off(last, *t)).collect());

    let on = times.iter().filter(|t| off(beat, **t).abs() < 0.1 * period);
    let on = on.count() as f64;
    let places = (times[times.len() - 1] - times[0]) / period + 1.;
    let contrast = median(peaks.iter().map(|p| f64::from(p.1)).collect());
    let seen = [contrast, on / times.len() as f64, (on / places).min(1.)];
    let reaches = |limits: [f64; 3]| seen.iter().zip(limits).all(|(v, limit)| *v >= limit);
    reaches(GO_ON).then_some(Pulse {
        period_ms: period,
        age_ms: end - beat,
        trust: if reaches(CERTAIN) {
            Trust::Certain
        } else if reaches(START) {
            Trust::Clear
        } else {
            Trust::Follow
        },
    })
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_unstable_by(f64::total_cmp);
    (v[v.len() / 2] + v[(v.len() - 1) / 2]) / 2.
}

#[cfg(test)]
mod tests {
    use super::*;

    fn beats(first: u32, gap: u32, count: u32, contrast: f32) -> Vec<(u32, f32)> {
        (0..count).map(|i| (first + i * gap, contrast)).collect()
    }

    #[test]
    fn clear_even_beats_make_a_pulse_in_every_window_length() {
        for (end, count) in [(6000., 12), (9000., 18), (12000., 24)] {
            let found = pulse(&beats(100, 500, count, 9.), end).unwrap();
            assert_eq!((found.period_ms, found.age_ms), (500., 400.));
            assert_eq!(found.trust, Trust::Certain);
        }
    }

    #[test]
    fn weak_or_uneven_beats_never_start_a_pulse() {
        assert_eq!(pulse(&[], 12000.), None);
        // The strongest beatless clip had a contrast of 3.6.
        let trust = |contrast| pulse(&beats(100, 500, 24, contrast), 12000.).unwrap().trust;
        assert_eq!(trust(3.7), Trust::Follow);
        assert_eq!(trust(6.9), Trust::Clear);
        assert_eq!(pulse(&beats(100, 500, 24, 2.9), 12000.), None);
        let mut t = 0;
        let uneven: Vec<_> = (0..24)
            .map(|i| {
                t += 300 + i * 197 % 410;
                (t, 9.)
            })
            .collect();
        assert!(pulse(&uneven, 12000.).is_none_or(|p| p.trust == Trust::Follow));
    }

    #[test]
    fn a_few_missing_and_extra_beats_do_not_matter() {
        let mut b = beats(100, 500, 24, 9.);
        b.remove(9);
        b.remove(4);
        b.insert(12, (b[12].0 - 180, 5.));
        let found = pulse(&b, 12000.).unwrap();
        assert!((found.period_ms - 500.).abs() < 1., "{found:?}");
        assert!((found.age_ms - 400.).abs() < 20., "{found:?}");
        assert_eq!(found.trust, Trust::Certain);
    }
}
