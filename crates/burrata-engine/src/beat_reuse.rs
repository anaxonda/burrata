//! Beats of one version of a recording for another that only starts earlier or
//! later, or runs at a slightly different speed.
//!
//! A print keeps the onsets of the whole song (about 12 KB for four minutes). Five
//! passages find where the known version lies in the new audio; then every part of
//! it has to be there at that place, in overlapping windows without a gap, or the
//! song is analysed normally: a wrong pulse is worse than a second analysis.
//! The recording ID only says which prints are worth comparing: the audio decides.
use burrata_core::analysis_model::{AnalysisResource, BeatGridMeasurement};

/// Of the PCM: mono, the rate of the whole-song beat analysis.
const RATE: f64 = 22050.;
const HOP: usize = 220;
const FRAME_MS: f64 = HOP as f64 * 1000. / RATE;
const VERSION: u8 = 1;
/// Passages of 20 s, looked for within 10 s of where they were.
const SPOT: usize = 2000;
const REACH: usize = 1000;
const PLACES: [f64; 5] = [0.02, 0.26, 0.5, 0.74, 0.98];
/// Then windows of 10 s, every 5 s, and of 3 s, every 1.5 s.
const WINDOW: usize = 1000;
const NEAR: usize = 30;
const DETAIL: usize = 300;
/// Tuned on 7 real songs and checked on 18 as AAC 96, Opus 64, MP3 128, 0.7 % faster and
/// compressed: no wrong beats, but about a fifth of the true versions are refused, mostly
/// songs with a passage of few onsets. A passage of 3 s moved by 80 ms leaves at most
/// 0.17 in a short window. Moves under about 2 s go unseen, and are over as quickly.
const CLEAR: f64 = 0.55;
const DETAIL_CLEAR: f64 = 0.35;
/// The best place against any other, outside its own peak of two frames.
const UNIQUE: f64 = 0.8;
const PEAK: usize = 2;
const AGREE_MS: f64 = 20.;
const SPEED_STEP: f64 = 0.0005;
const SPEED_STEPS: i32 = 24;

/// Rises of the loudness in two bands, every 10 ms.
pub(crate) fn onsets(pcm: &[f32]) -> Vec<f32> {
    let n = pcm.len() / HOP;
    let mut bands = [vec![0f32; n], vec![0f32; n]];
    let mut smooth = 0f32;
    for (i, block) in pcm.chunks_exact(HOP).enumerate() {
        for &x in block {
            smooth += 0.05 * (x - smooth);
            bands[0][i] += smooth * smooth;
            bands[1][i] += (x - smooth) * (x - smooth);
        }
    }
    let mut out = vec![0f32; n];
    for band in &bands {
        let level = |i: usize| {
            let near = &band[i.saturating_sub(1)..(i + 2).min(n)];
            (1. + 3000. * near.iter().sum::<f32>() / (3 * HOP) as f32).ln()
        };
        let mut last = if n > 0 { level(0) } else { 0. };
        for (i, out) in out.iter_mut().enumerate() {
            let now = level(i);
            *out += (now - last).max(0.);
            last = now;
        }
    }
    out.iter_mut().for_each(|x| *x = x.sqrt());
    out
}

/// The strongest onsets, without the outliers.
fn top(onsets: &[f32]) -> f32 {
    let mut sorted = onsets.to_vec();
    sorted.sort_by(f32::total_cmp);
    sorted[sorted.len() * 99 / 100].max(1e-6)
}

/// None for songs under a minute.
pub(crate) fn print(onsets: &[f32]) -> Option<Vec<u8>> {
    if onsets.len() < 3 * SPOT {
        return None;
    }
    let top = top(onsets);
    let level = |x: f32| (x / top * 15.).round().min(15.) as u8;
    let mut out = vec![VERSION];
    out.extend(
        onsets
            .chunks(2)
            .map(|p| level(p[0]) << 4 | level(*p.get(1).unwrap_or(&0.))),
    );
    Some(out)
}

fn read(print: &[u8]) -> Option<Vec<f32>> {
    let (version, levels) = print.split_first()?;
    (*version == VERSION && levels.len() >= 3 * SPOT / 2).then(|| {
        levels
            .iter()
            .flat_map(|b| [f32::from(b >> 4), f32::from(b & 15)])
            .collect()
    })
}

/// A frame `t` of the known version is at `t * scale + shift` in the new one.
#[derive(Clone, Copy, Debug)]
struct Place {
    scale: f64,
    shift: f64,
}

struct Hit {
    /// Frames from the expected place.
    off: f64,
    score: f64,
    /// The best score elsewhere, outside the peak.
    next: f64,
}

impl Hit {
    fn clear(&self) -> bool {
        self.score >= CLEAR && self.next <= self.score * UNIQUE
    }
}

fn spread(values: &[f32]) -> (f32, f32) {
    let mean = values.iter().sum::<f32>() / values.len() as f32;
    (mean, values.iter().map(|x| (x - mean).powi(2)).sum())
}

/// Look for `known[from..from + len]` up to `reach` frames around its place.
/// None where that is not all inside the new audio.
fn find(
    known: &[f32],
    from: usize,
    len: usize,
    place: Place,
    reach: usize,
    onsets: &[f32],
) -> Option<Hit> {
    let n = (len as f64 * place.scale) as usize - 1;
    let start = (from as f64 * place.scale + place.shift).round();
    // The known levels at the new frames, so the result is free of rounding.
    let mut want: Vec<f32> = (0..n)
        .map(|i| {
            let x = ((start + i as f64 - place.shift) / place.scale).max(0.);
            let (k, part) = (x as usize, x.fract() as f32);
            let at = |k: usize| known[k.min(known.len() - 1)];
            at(k) * (1. - part) + at(k + 1) * part
        })
        .collect();
    let (mean, power) = spread(&want);
    want.iter_mut().for_each(|x| *x -= mean);
    let first = (start as i64 - reach as i64).max(0) as usize;
    let last = ((start as i64 + reach as i64).max(0) as usize).min(onsets.len().checked_sub(n)?);
    if power <= 1e-6 || first + 2 > last {
        return None;
    }
    let scores: Vec<f64> = (first..=last)
        .map(|at| {
            let (mut sum, mut squares, mut product) = (0f32, 0f32, 0f32);
            for (a, b) in onsets[at..at + n].iter().zip(&want) {
                sum += a;
                squares += a * a;
                product += a * b;
            }
            let spread = squares - sum * sum / n as f32;
            if spread <= 1e-6 {
                0.
            } else {
                f64::from(product / (spread * power).sqrt())
            }
        })
        .collect();
    let best = (0..scores.len()).max_by(|a, b| scores[*a].total_cmp(&scores[*b]))?;
    let next = scores
        .iter()
        .enumerate()
        .filter(|(i, _)| i.abs_diff(best) > PEAK)
        .map(|(_, score)| *score)
        .fold(0., f64::max);
    let part = if best == 0 || best + 1 == scores.len() {
        0.
    } else {
        let (a, b, c) = (scores[best - 1], scores[best], scores[best + 1]);
        let bend = a - 2. * b + c;
        if bend < 0. {
            (a - c) / (2. * bend)
        } else {
            0.
        }
    };
    Some(Hit {
        off: (first + best) as f64 + part - start,
        score: scores[best],
        next,
    })
}

/// Where the known version lies, from passages all over it.
fn locate(known: &[f32], onsets: &[f32], active: &dyn Fn() -> bool) -> Option<Place> {
    let spots = PLACES.map(|p| ((known.len() - SPOT) as f64 * p) as usize);
    let hits = |place: Place| -> Vec<(f64, f64)> {
        spots
            .iter()
            .filter_map(|&at| {
                // Between two frames a sharp hit is shared by both: look there too.
                [0., 0.5]
                    .into_iter()
                    .filter_map(|shift| {
                        let hit = find(known, at, SPOT, Place { shift, ..place }, REACH, onsets)?;
                        hit.clear().then_some((hit.score, hit.off + shift))
                    })
                    .max_by(|a, b| a.0.total_cmp(&b.0))
                    .map(|(_, off)| ((at + SPOT / 2) as f64, off))
            })
            .collect()
    };
    let same = Place {
        scale: 1.,
        shift: 0.,
    };
    if let Some((_, shift)) = line(&hits(same), known.len(), false) {
        return Some(Place { scale: 1., shift });
    }
    // One passage finds the speed, the others have to confirm it.
    let mut best: Option<(Place, f64)> = None;
    for step in (-SPEED_STEPS..=SPEED_STEPS).filter(|step| *step != 0) {
        if !active() {
            return None;
        }
        let try_place = Place {
            scale: 1. / (1. + f64::from(step) * SPEED_STEP),
            shift: 0.,
        };
        if let Some(hit) = find(known, spots[2], SPOT, try_place, REACH, onsets) {
            if best.is_none_or(|(_, score)| hit.score > score) {
                best = Some((try_place, hit.score));
            }
        }
    }
    let place = best?.0;
    let (slope, shift) = line(&hits(place), known.len(), true)?;
    Some(Place {
        scale: place.scale + slope,
        shift,
    })
}

/// (slope, shift) of the passages that lie on one line, over most of the song. One of
/// the five may disagree: music that repeats can be found in the wrong place.
fn line(found: &[(f64, f64)], length: usize, drift: bool) -> Option<(f64, f64)> {
    let try_line = |left_out: usize| {
        let used: Vec<_> = (0..found.len())
            .filter(|i| *i != left_out)
            .map(|i| found[i])
            .collect();
        let (first, last) = (used.first()?, used.last()?);
        if used.len() < 4 || last.0 - first.0 + (SPOT as f64) < 0.7 * length as f64 {
            return None;
        }
        let slope = if drift {
            (last.1 - first.1) / (last.0 - first.0)
        } else {
            0.
        };
        let mut shifts: Vec<f64> = used.iter().map(|(at, off)| off - slope * at).collect();
        shifts.sort_by(f64::total_cmp);
        let even = (shifts[shifts.len() - 1] - shifts[0]) * FRAME_MS <= AGREE_MS;
        (even && slope.abs() <= 2. * SPEED_STEP).then(|| (slope, shifts[shifts.len() / 2]))
    };
    // First with all of them, then without each.
    (0..=found.len()).rev().find_map(try_line)
}

/// Every part of the known version that the new audio covers is at its place.
fn continuous(known: &[f32], place: Place, onsets: &[f32]) -> bool {
    let inside = |from: usize, len: usize| {
        let a = from as f64 * place.scale + place.shift;
        a >= 0. && a + len as f64 * place.scale < onsets.len() as f64
    };
    // What `print` rounds to nothing, with some room for the noise of an encoder.
    let quiet = top(onsets) / 15.;
    let check = |len: usize, step: usize, reach: usize, good: &dyn Fn(&Hit) -> bool| {
        // The last window ends with the song.
        (0..known.len() - len)
            .step_by(step)
            .chain([known.len() - len])
            .filter(|&from| inside(from, len))
            .all(|from| {
                if known[from..from + len].iter().all(|x| *x == 0.) {
                    let a = (from as f64 * place.scale + place.shift) as usize;
                    let b = (a + (len as f64 * place.scale) as usize).min(onsets.len());
                    return onsets[a..b].iter().all(|x| *x <= quiet);
                }
                find(known, from, len, place, reach, onsets).is_some_and(|hit| good(&hit))
            })
    };
    check(WINDOW, WINDOW / 2, NEAR, &|hit| {
        hit.clear() && hit.off.abs() * FRAME_MS <= AGREE_MS
    }) && check(DETAIL, DETAIL / 2, PEAK, &|hit| hit.score >= DETAIL_CLEAR)
}

fn alignment(known: &[f32], onsets: &[f32], active: &dyn Fn() -> bool) -> Option<(f64, f64)> {
    let place = locate(known, onsets, active)?;
    continuous(known, place, onsets).then_some((place.scale, place.shift * FRAME_MS))
}

/// The beats of the version `print` belongs to, moved onto `pcm`.
pub(crate) fn moved(
    known: &BeatGridMeasurement,
    known_seconds: f64,
    print: &[u8],
    pcm: &[f32],
    onsets: &[f32],
    active: &dyn Fn() -> bool,
) -> Option<BeatGridMeasurement> {
    if !known.accurate() || known.beat_count == 0 {
        return None;
    }
    let (scale, shift) = alignment(&read(print)?, onsets, active)?;
    let length = pcm.len() as f64 * 1000. / RATE;
    // The known beats say nothing about music before or after that version.
    let sample = |ms: f64| (ms.clamp(0., length) * RATE / 1000.) as usize;
    let silent = |part: &[f32]| {
        part.len() as f64 <= RATE / 2.
            || part
                .chunks(2205)
                .all(|b| b.iter().map(|x| x * x).sum::<f32>() <= 1e-5 * b.len() as f32)
    };
    if !silent(&pcm[..sample(shift)])
        || !silent(&pcm[sample(known_seconds * 1000. * scale + shift).min(pcm.len())..])
    {
        return None;
    }
    let mut at = known.first_beat_ms;
    let mut beats: Vec<i64> = std::iter::once(at)
        .chain(known.beat_deltas_ms.iter().map(|gap| {
            at += f64::from(*gap);
            at
        }))
        .map(|t| t * scale + shift)
        .filter(|t| (-AGREE_MS..=length).contains(t))
        .map(|t| t.max(0.).round() as i64)
        .collect();
    beats.dedup();
    let first = *beats.first()?;
    Some(BeatGridMeasurement {
        first_beat_ms: first as f64,
        beat_count: beats.len(),
        beat_deltas_ms: beats.windows(2).map(|w| (w[1] - w[0]) as u32).collect(),
        ..known.clone()
    })
}

/// The audio of one song, compared with and kept for other versions of it.
pub(crate) struct Versions<'a> {
    store: &'a burrata_store::storage::Store,
    resource: &'a AnalysisResource,
    onsets: Vec<f32>,
}

impl<'a> Versions<'a> {
    pub fn new(
        store: &'a burrata_store::storage::Store,
        resource: &'a AnalysisResource,
        pcm: &[f32],
    ) -> Self {
        Self {
            store,
            resource,
            onsets: onsets(pcm),
        }
    }

    /// The beats of an analysed version that is this audio, only shifted.
    pub fn beats(
        &self,
        pcm: &[f32],
        limit: usize,
        active: &dyn Fn() -> bool,
    ) -> Option<BeatGridMeasurement> {
        if self.store.beat_reset_pending(self.resource)
            || self
                .store
                .replacement_beats(self.resource, |_| true)
                .is_some()
        {
            return None;
        }
        let known = self.store.beat_prints(self.resource).ok()?;
        known
            .iter()
            .filter(|v| crate::beat_detection::sufficient(&v.grid, limit))
            .find_map(|v| moved(&v.grid, v.duration, &v.print, pcm, &self.onsets, active))
    }

    /// Keep the result of a full analysis. Moved beats are not kept, so small
    /// errors cannot add up from version to version.
    pub fn keep(&self, duration: f64, grid: &BeatGridMeasurement) {
        if !grid.accurate() || grid.beat_count == 0 || self.store.beat_reset_pending(self.resource)
        {
            return;
        }
        if let Some(print) = print(&self.onsets) {
            let _ = self
                .store
                .save_beat_print(self.resource, duration, grid, &print);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(seed: &mut u32) -> f32 {
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (*seed >> 8) as f32 / (1 << 23) as f32 - 1.
    }

    /// 100 s of hits on a 120 BPM grid; which ones sound, and how loud, is random.
    fn song(seed: u32, speed: f64) -> Vec<f32> {
        let mut pcm = vec![0f32; (100. * RATE / speed) as usize];
        let (mut pick, mut hiss) = (seed, seed ^ 99);
        for sixteenth in 0..800 {
            let level = noise(&mut pick);
            if level < 0.1 {
                continue;
            }
            let from = (f64::from(sixteenth) * 0.125 * RATE / speed) as usize;
            for (i, x) in pcm[from..].iter_mut().take(2500).enumerate() {
                *x += level * 0.5 * noise(&mut hiss) * (-(i as f32) / 500.).exp();
            }
        }
        pcm
    }

    fn grid() -> BeatGridMeasurement {
        BeatGridMeasurement {
            method: Some(BeatGridMeasurement::MODEL.into()),
            version: 3,
            first_beat_ms: 0.,
            beats_per_bar: 4,
            downbeat_offset_ms: None,
            downbeat_confidence: 0.,
            beat_count: 200,
            sections: vec![],
            beat_deltas_ms: vec![500; 199],
            levels: None,
        }
    }

    fn reuse(known: &[f32], pcm: &[f32]) -> Option<BeatGridMeasurement> {
        let print = print(&onsets(known)).unwrap();
        let seconds = known.len() as f64 / RATE;
        moved(&grid(), seconds, &print, pcm, &onsets(pcm), &|| true)
    }

    fn delayed(pcm: &[f32], seconds: f64) -> Vec<f32> {
        let mut out = vec![0f32; (seconds * RATE) as usize];
        out.extend(pcm);
        out
    }

    #[test]
    fn beats_move_with_a_version_that_starts_earlier_or_later() {
        let known = song(1, 1.);
        for by in [0., 0.3, 2., 7.] {
            let grid = reuse(&known, &delayed(&known, by)).expect("added silence");
            assert!((grid.first_beat_ms - by * 1000.).abs() <= 5., "{by}");
            assert_eq!(grid.beat_count, 200);
            assert!(grid.validate(100. + by).is_ok());
        }
        // A break in the middle, with the noise floor of an encoder in the new one.
        let quiet = (45. * RATE) as usize..(55. * RATE) as usize;
        let mut pause = known.clone();
        pause[quiet.clone()].fill(0.);
        let mut encoded = pause.clone();
        let mut seed = 5;
        encoded[quiet].fill_with(|| 1e-4 * noise(&mut seed));
        assert!(reuse(&pause, &encoded).is_some(), "pause");
        // Two seconds shorter at the start: the beats in them are gone.
        let grid = reuse(&known, &known[(2.1 * RATE) as usize..]).expect("later start");
        assert!((grid.first_beat_ms - 400.).abs() <= 5.);
        assert_eq!(grid.beat_count, 195);
    }

    #[test]
    fn a_small_even_speed_difference_is_followed() {
        let grid = reuse(&song(1, 1.), &song(1, 1.007)).expect("faster");
        let end = grid.first_beat_ms + grid.beat_deltas_ms.iter().sum::<u32>() as f64;
        assert!((end - 99_500. / 1.007).abs() <= 20., "{end}");
        assert_eq!(grid.beat_count, 200);
    }

    #[test]
    fn edits_loops_other_songs_and_new_music_are_refused() {
        let known = song(1, 1.);
        let at = |s: f64| (s * RATE) as usize;
        let cut = [&known[..at(30.)], &known[at(38.)..]].concat();
        assert!(reuse(&known, &cut).is_none(), "radio edit");
        // The same number of seconds taken out and put in: only the middle differs.
        let swapped = [
            &known[..at(25.)],
            &known[at(27.)..at(75.)],
            &known[at(10.)..at(12.)],
            &known[at(75.)..],
        ]
        .concat();
        assert!(reuse(&known, &swapped).is_none(), "moved middle");
        // 30 s a quarter of a second early, the ending restored.
        let mut inner = known.clone();
        inner[at(30.)..at(60.)].copy_from_slice(&known[at(30.25)..at(60.25)]);
        assert!(reuse(&known, &inner).is_none(), "edit between passages");
        inner = known.clone();
        inner[at(44.)..at(48.)].copy_from_slice(&known[at(44.08)..at(48.08)]);
        assert!(reuse(&known, &inner).is_none(), "short edit");
        // Every sound comes again 60 ms later, and louder.
        let mut echo = known.clone();
        for i in at(0.06)..echo.len() {
            echo[i] = 0.95 * known[i] + known[i - at(0.06)];
        }
        assert!(reuse(&known, &echo).is_none(), "echo");
        assert!(reuse(&known, &song(2, 1.)).is_none(), "same tempo");
        let intro = [&song(3, 1.)[..at(4.)], &known[..]].concat();
        assert!(reuse(&known, &intro).is_none(), "longer intro");
        let bar = &known[..at(2.)];
        let looped: Vec<f32> = bar.iter().cycle().take(at(100.)).copied().collect();
        assert!(reuse(&looped, &delayed(&looped, 2.)).is_none(), "loop");
        assert!(reuse(&known, &vec![0.; at(100.)]).is_none(), "silence");
        assert!(print(&onsets(&known[..at(50.)])).is_none(), "too short");
        assert!(moved(&grid(), 100., b"junk", &known, &onsets(&known), &|| true).is_none());
    }
}
