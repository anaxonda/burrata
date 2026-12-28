//! Beats of sound that plays without any look-ahead: radio, and streams that never get whole-song beats.
//!
//! The model hears the last seconds every few seconds. The pulse it finds is carried forward to now, so there is no
//! delay. While it has no answer, the light method stays in charge.

use crate::live_bpm::{LiveBpmEstimate, WindowOwner};
use crate::radio_delay::Change;
use burrata_beats::{Live, Pulse, Trust};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Seconds between two analyses once the full window is there.
const EVERY: f64 = 5.;
/// The last pulse goes on this long without being heard again.
const HOLD: f64 = 15.;
/// Two tempos this close are the same.
const SAME: f64 = 0.08;
/// Two windows in a row start a pulse if they agree this well: tempo, and place of the beat in parts of a period.
const AGREE: (f64, f64) = (0.04, 0.15);
/// Windows further apart than this say nothing about each other.
const IN_A_ROW: f64 = 11.;

#[derive(Default)]
pub(crate) struct LiveBeats {
    model: Mutex<Live>,
    state: Mutex<State>,
}

/// Times are seconds on the clock of the samples received.
#[derive(Default)]
struct State {
    owner: WindowOwner,
    /// Tells a late analysis that another song or stream plays now.
    song: u64,
    song_from: f64,
    now: f64,
    due: f64,
    /// When the last analysis started, and until when it has used up its share of the time.
    began: f64,
    rest_until: f64,
    running: bool,
    held: Option<Held>,
    /// The held pulse belongs to the song before this one.
    leftover: bool,
    /// The window before this one was clear, but not enough on its own.
    maybe: Option<Held>,
    change: Change,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Beat {
    period: f64,
    at: f64,
}

#[derive(Clone, Copy, Debug)]
struct Held {
    beat: Beat,
    heard: f64,
}

/// From the start of an analysis to the next, whatever its length and song: at most a third of the time goes into them.
/// None: the pulse could not bridge that. The device gets a long rest, and the light method.
fn rest(took: f64) -> Option<f64> {
    let wait = 3. * took;
    (wait <= HOLD).then_some(wait)
}
const TOO_SLOW_REST: f64 = 120.;

/// How far apart two beats are, in parts of a period: 0 is together, 0.5 is opposite.
fn apart(a: f64, b: f64, period: f64) -> f64 {
    let cycles = (a - b) / period;
    (cycles - cycles.round()).abs()
}

impl State {
    /// Take in the newest samples. Returns the seconds to analyse now, if any.
    fn hear(
        &mut self,
        owner: &WindowOwner,
        now: f64,
        have: f64,
        light: Option<&LiveBpmEstimate>,
        may_analyse: bool,
    ) -> Option<usize> {
        if self.owner != *owner {
            *self = Self {
                owner: owner.clone(),
                song: self.song + 1,
                song_from: now - have,
                running: self.running,
                // The work done is not forgotten when the clock is another one.
                began: now + self.began - self.now,
                rest_until: now + self.rest_until - self.now,
                ..Self::default()
            };
        }
        self.now = now;
        let light = light.filter(|e| e.confidence >= 0.63);
        let changes = self.change.serial();
        if let Some(e) = light {
            if self.change.observe(now, e.bpm, true) != changes {
                self.new_song(now);
            }
        } else {
            self.change.observe(now, 0., false);
        }
        let known = have.min(now - self.song_from) + 1e-6;
        let seconds = Live::SECONDS
            .into_iter()
            .rev()
            .find(|s| *s as f64 <= known)?;
        if !may_analyse || self.running || now < self.due.max(self.rest_until) {
            return None;
        }
        self.running = true;
        self.began = now;
        self.due = match Live::SECONDS.into_iter().find(|s| *s > seconds) {
            Some(longer) => self.song_from + longer as f64,
            None => now + EVERY,
        };
        Some(seconds)
    }

    /// The light method needed some seconds of the new song to notice it. The old pulse goes on until the new one is found.
    fn new_song(&mut self, now: f64) {
        self.song += 1;
        self.song_from = now - Live::SECONDS[0] as f64;
        self.due = now;
        self.leftover = true;
        self.maybe = None;
    }

    /// `found` as from [`Live::window_while`], for the samples up to `end`.
    fn finish(&mut self, song: u64, end: f64, found: Option<Option<Pulse>>, took: f64) {
        self.running = false;
        let rest = rest(took);
        self.rest_until = self.began + rest.unwrap_or(TOO_SLOW_REST);
        if song != self.song {
            return;
        }
        let before = self.maybe.take();
        if rest.is_none() {
            return;
        }
        let Some(pulse) = found.flatten() else { return };
        let held = self.held(end).filter(|_| !self.leftover);
        let mut beat = Beat {
            period: pulse.period_ms / 1000.,
            at: end - pulse.age_ms / 1000.,
        };
        if held.is_none() && pulse.trust < Trust::Certain {
            let clear = pulse.trust == Trust::Clear;
            let agrees = before.is_some_and(|b| {
                end - b.heard <= IN_A_ROW
                    && (beat.period / b.beat.period - 1.).abs() <= AGREE.0
                    && apart(beat.at, b.beat.at, beat.period) <= AGREE.1
            });
            if !(clear && agrees) {
                self.maybe = clear.then_some(Held { beat, heard: end });
                return;
            }
        }
        let is =
            |factor: f64, other: &Beat| (beat.period * factor / other.period - 1.).abs() < SAME;
        // One tempo level per song: a window at double or half tempo continues the pulse that runs.
        if let Some(held) = held {
            if is(0.5, &held) {
                beat.period /= 2.;
            } else if is(2., &held) {
                beat = beat.halved(&held);
            }
        }
        self.held = Some(Held { beat, heard: end });
        self.leftover = false;
    }

    fn held(&self, now: f64) -> Option<Beat> {
        let held = self.held.filter(|h| now - h.heard <= HOLD)?;
        Some(held.beat)
    }

    fn estimate(&self) -> Option<LiveBpmEstimate> {
        let beat = self.held(self.now)?;
        Some(LiveBpmEstimate {
            bpm: 60. / beat.period,
            confidence: 0.95,
            related_tempo_alternative_bpm: None,
            window_seconds: 12.,
            last_beat_ago_ms: Some((self.now - beat.at).rem_euclid(beat.period) * 1000.),
            beat_phase_confidence: Some(0.95),
        })
    }
}

impl Beat {
    /// Every second beat: those that fall together with `other`.
    fn halved(self, other: &Beat) -> Self {
        let next = self.at + self.period;
        let period = 2. * self.period;
        let at = if apart(next, other.at, other.period) < apart(self.at, other.at, other.period) {
            next
        } else {
            self.at
        };
        Self { period, at }
    }
}

impl LiveBeats {
    /// The station announced another song: a tempo change is believed sooner.
    pub fn title_changed(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.change.title_at = Some(state.now);
    }

    /// The newest `samples`, which end at `received`, and what the light method made of them. Starts an analysis when
    /// one is due and a beat view shows this generation. None: no answer, use the light method.
    pub fn hear(
        self: &Arc<Self>,
        owner: &WindowOwner,
        received: u64,
        samples: &[f32],
        light: Option<&LiveBpmEstimate>,
    ) -> Option<LiveBpmEstimate> {
        let may_analyse = crate::stream_ahead::beat_visible(owner.generation)
            && crate::beat_detection::live_model_fits();
        self.hear_if(may_analyse, owner, received, samples, light)
    }

    /// Time goes on without an analysis too, so that a beat not heard again ends.
    fn hear_if(
        self: &Arc<Self>,
        may_analyse: bool,
        owner: &WindowOwner,
        received: u64,
        samples: &[f32],
        light: Option<&LiveBpmEstimate>,
    ) -> Option<LiveBpmEstimate> {
        let generation = owner.generation;
        let (rate, channels) = (owner.rate, usize::from(owner.channels));
        let second = f64::from(rate) * channels as f64;
        if second <= 0. {
            return None;
        }
        let end = received as f64 / second;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let due = state.hear(
            owner,
            end,
            samples.len() as f64 / second,
            light,
            may_analyse,
        );
        let (song, answer) = (state.song, state.estimate());
        drop(state);
        let Some(seconds) = due else { return answer };
        let pcm = samples[samples
            .len()
            .saturating_sub(seconds * rate as usize * channels)..]
            .to_vec();
        let beats = self.clone();
        let spawned = std::thread::Builder::new()
            .name("live-beats".into())
            .stack_size(8 << 20)
            .spawn(move || {
                crate::stream_ahead::lower_priority();
                let start = std::time::Instant::now();
                // The song of a stream that was replaced: nobody else holds this.
                let active = || {
                    Arc::strong_count(&beats) > 1 && crate::stream_ahead::beat_visible(generation)
                };
                let work = || beats.analyse(&pcm, rate, channels as u16, seconds, &active);
                let found = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
                let took: Duration = start.elapsed();
                let mut state = beats.state.lock().unwrap_or_else(|e| e.into_inner());
                state.finish(song, end, found.ok().flatten(), took.as_secs_f64());
            });
        if spawned.is_err() {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.running = false;
        }
        answer
    }

    fn analyse(
        &self,
        pcm: &[f32],
        rate: u32,
        channels: u16,
        seconds: usize,
        active: &dyn Fn() -> bool,
    ) -> Option<Option<Pulse>> {
        let mut mono = crate::stream_analysis::MonoDownsampler::new(rate, 22050, channels).ok()?;
        mono.push_interleaved(pcm).ok()?;
        // A resampler can be a sample short or over; the end is what counts.
        let heard = mono.output();
        let want = seconds * 22050;
        let mut window = vec![0.; want.saturating_sub(heard.len())];
        window.extend_from_slice(&heard[heard.len().saturating_sub(want)..]);
        let mut model = self.model.lock().unwrap_or_else(|e| e.into_inner());
        model.window_while(&window, active)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owner(generation: u64) -> WindowOwner {
        WindowOwner {
            generation,
            rate: 100,
            channels: 1,
            ..Default::default()
        }
    }
    fn light(bpm: f64, ago: f64) -> LiveBpmEstimate {
        LiveBpmEstimate {
            bpm,
            confidence: 0.9,
            related_tempo_alternative_bpm: None,
            window_seconds: 12.,
            last_beat_ago_ms: Some(ago),
            beat_phase_confidence: Some(0.9),
        }
    }
    /// The BPM number on radio, by both methods, for songs of known tempo:
    /// BURRATA_TEMPO_SET=<dir with refset-local.json and pcm/*.raw> cargo test --release ... -- --ignored --nocapture
    #[test]
    #[ignore = "needs a local set of songs"]
    fn radio_number_for_songs_of_known_tempo() {
        let dir = std::env::var("BURRATA_TEMPO_SET").expect("BURRATA_TEMPO_SET");
        let refs: serde_json::Value =
            serde_json::from_slice(&std::fs::read(format!("{dir}/refset-local.json")).unwrap())
                .unwrap();
        let (rate, step) = (22050usize, 1usize);
        let level = |bpm: f64, truth: f64| {
            [(1.0_f64, 0), (0.5, 1), (2., 2)]
                .into_iter()
                .find(|(factor, _)| (bpm / truth / factor - 1.0_f64).abs() < 0.04)
                .map_or(3, |(_, name)| name)
        };
        for song in refs["tracks"].as_array().unwrap() {
            let (Some(id), Some(truth)) = (song["id"].as_str(), song["bpm"].as_f64()) else {
                continue;
            };
            let Ok(raw) = std::fs::read(format!("{dir}/pcm/{id}.raw")) else {
                continue;
            };
            let pcm: Vec<f32> = raw
                .chunks_exact(2)
                .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.)
                .collect();
            let owner = WindowOwner {
                generation: 1,
                rate: rate as u32,
                channels: 1,
                ..Default::default()
            };
            let (beats, mut history) =
                (LiveBeats::default(), crate::live_bpm::RollingBpm::default());
            // Seconds right, half, double, other, none; and the last number.
            let mut counts = [[0; 5]; 2];
            let mut last = [None; 2];
            for now in (12..=(pcm.len() / rate).min(60)).step_by(step) {
                let samples = &pcm[(now - 12) * rate..now * rate];
                let light = crate::beat_detection::detect_live_tempo(
                    burrata_core::models::BeatDetectionMode::Light,
                    None,
                    &mut history,
                    owner.clone(),
                    (now * rate) as u64,
                    samples,
                );
                let fitted = light.estimate.as_ref().filter(|_| light.fitted);
                let due = {
                    let mut state = beats.state.lock().unwrap();
                    state.hear(&owner, now as f64, 12., fitted, true)
                };
                if let Some(seconds) = due {
                    let song = beats.state.lock().unwrap().song;
                    let window = &samples[(12 - seconds) * rate..];
                    let found = beats.analyse(window, rate as u32, 1, seconds, &|| true);
                    beats
                        .state
                        .lock()
                        .unwrap()
                        .finish(song, now as f64, found, 0.1);
                }
                let small = beats.state.lock().unwrap().estimate();
                let light = light
                    .estimate
                    .filter(|e| light.fitted && e.confidence >= 0.63);
                for (k, estimate) in [light, small].into_iter().enumerate() {
                    let index = estimate.as_ref().map_or(4, |e| level(e.bpm, truth));
                    counts[k][index] += 1;
                    last[k] = estimate.map(|e| e.bpm.round()).or(last[k]);
                }
            }
            println!(
                "TEMPO {}",
                serde_json::json!({"id": id, "genre": song["cg"], "truth": truth, "light": counts[0], "small0": counts[1], "last": last})
            );
        }
    }

    fn pulse(bpm: f64, age_ms: f64, trust: Trust) -> Option<Option<Pulse>> {
        Some(Some(Pulse {
            period_ms: 60000. / bpm,
            age_ms,
            trust,
        }))
    }
    /// Poll once a second; `answer(now, seconds)` is the analysis, done at once. Returns when which length was asked for.
    fn play(
        state: &mut State,
        times: std::ops::RangeInclusive<u32>,
        quick: Option<&LiveBpmEstimate>,
        mut answer: impl FnMut(f64) -> Option<Option<Pulse>>,
    ) -> Vec<(u32, usize)> {
        let mut asked = Vec::new();
        for t in times {
            let now = f64::from(t);
            if let Some(seconds) = state.hear(&owner(1), now, now.min(12.), quick, true) {
                asked.push((t, seconds));
                state.finish(state.song, now, answer(now), 0.5);
            }
        }
        asked
    }

    #[test]
    fn the_first_pulse_comes_after_six_seconds_and_then_every_five() {
        let mut state = State::default();
        let asked = play(&mut state, 1..=5, None, |_| unreachable!());
        assert!(asked.is_empty() && state.estimate().is_none());
        let asked = play(&mut state, 6..=22, None, |_| {
            pulse(120., 100., Trust::Certain)
        });
        assert_eq!(asked, [(6, 6), (9, 9), (12, 12), (17, 12), (22, 12)]);
        let now = state.estimate().unwrap();
        assert!((now.bpm - 120.).abs() < 1e-6);
        assert!((now.last_beat_ago_ms.unwrap() - 100.).abs() < 1e-6);
        // Carried forward to now between two analyses.
        state.hear(&owner(1), 24.2, 12., None, true);
        assert!((state.estimate().unwrap().last_beat_ago_ms.unwrap() - 300.).abs() < 1e-6);
    }

    #[test]
    fn an_unclear_beat_follows_but_never_starts_and_ends_as_no_answer() {
        let mut state = State::default();
        play(&mut state, 6..=20, None, |_| pulse(120., 0., Trust::Follow));
        assert!(state.estimate().is_none());
        play(&mut state, 21..=23, None, |_| {
            pulse(120., 0., Trust::Certain)
        });
        assert!(state.estimate().is_some());
        play(&mut state, 24..=30, None, |_| {
            pulse(120., 0., Trust::Follow)
        });
        let last = state.held.unwrap().heard;
        play(&mut state, 31..=(last as u32 + 15), None, |_| Some(None));
        assert!(state.estimate().is_some());
        play(
            &mut state,
            (last as u32 + 16)..=(last as u32 + 16),
            None,
            |_| Some(None),
        );
        assert!(state.estimate().is_none());
    }

    #[test]
    fn a_clear_beat_starts_only_when_two_windows_in_a_row_agree() {
        // Answers as tempo and time of a beat.
        let run = |answers: &[Option<(f64, f64)>]| {
            let mut state = State::default();
            let mut answers = answers.iter();
            play(&mut state, 6..=22, None, |now| {
                let found = answers.next().copied().flatten();
                Some(found.map(|(bpm, beat)| Pulse {
                    period_ms: 60000. / bpm,
                    age_ms: (now - beat).rem_euclid(60. / bpm) * 1000.,
                    trust: Trust::Clear,
                }))
            });
            state.estimate().is_some()
        };
        let a = Some((100., 0.));
        assert!(!run(&[a]));
        assert!(run(&[a, a]));
        // Not in a row, another place, another tempo.
        assert!(!run(&[a, None, a]));
        assert!(!run(&[a, Some((100., 0.2))]));
        assert!(!run(&[a, Some((107., 0.))]));
    }

    #[test]
    fn the_tempo_level_stays_during_a_song() {
        let mut state = State::default();
        play(&mut state, 6..=12, None, |_| {
            pulse(100., 0., Trust::Certain)
        });
        // Double tempo, ending on an off-beat; then half tempo.
        play(&mut state, 13..=17, None, |now| {
            pulse(200., (now * 1000.) % 300., Trust::Certain)
        });
        let e = state.estimate().unwrap();
        assert!((e.bpm - 100.).abs() < 1e-6);
        assert!(apart(state.held.unwrap().beat.at, 12., 0.6) < 0.01);
        play(&mut state, 18..=22, None, |_| {
            pulse(50., 0., Trust::Certain)
        });
        assert!((state.estimate().unwrap().bpm - 100.).abs() < 1e-6);
    }

    #[test]
    fn a_new_song_restarts_the_window_and_keeps_the_old_pulse_until_then() {
        let mut state = State::default();
        let (old, new) = (light(120., 0.), light(95., 0.));
        play(&mut state, 6..=22, Some(&old), |_| {
            pulse(120., 0., Trust::Certain)
        });
        let song = state.song;
        let mut heard = Vec::new();
        for t in 23..=40 {
            let now = f64::from(t);
            let due = state.hear(&owner(1), now, 12., Some(&new), true);
            assert!(state.estimate().is_some(), "no gap at {t} s");
            if let Some(seconds) = due {
                heard.push((state.song - song, seconds));
                // Unclear windows of the new song leave the old pulse alone.
                let trust = [Trust::Follow, Trust::Certain][usize::from(seconds > 6)];
                let found = if state.song == song {
                    Some(None)
                } else {
                    pulse(95., 0., trust)
                };
                state.finish(state.song, now, found, 0.5);
            }
        }
        let after: Vec<_> = heard.iter().filter(|h| h.0 == 1).map(|h| h.1).collect();
        assert_eq!(after[..3], [6, 9, 12]);
        assert!((state.estimate().unwrap().bpm - 95.).abs() < 1e-6);
        // An answer for the song before is dropped.
        state.finish(song, 40., pulse(120., 0., Trust::Certain), 0.5);
        assert!((state.estimate().unwrap().bpm - 95.).abs() < 1e-6);
    }

    /// Polls ten times a second for two minutes, with analyses that take `took` seconds. Returns when they started, and how long
    /// a window each one had. A new song is noticed at each of `songs`.
    fn starts(took: f64, songs: &[u32]) -> Vec<(f64, usize)> {
        let mut state = State::default();
        let (mut starts, mut done) = (Vec::new(), None);
        for tick in 1..=1200 {
            let now = f64::from(tick) / 10.;
            if let Some((song, from, until)) = done.filter(|d: &(u64, f64, f64)| d.2 <= now) {
                state.finish(song, from, pulse(120., 0., Trust::Certain), until - from);
                done = None;
            }
            if songs.contains(&tick) {
                // As `hear` does when the light method finds another tempo.
                state.new_song(now);
            }
            if let Some(seconds) = state.hear(&owner(1), now, now.min(12.), None, true) {
                assert!(done.is_none(), "one at a time");
                done = Some((state.song, now, now + took));
                starts.push((now, seconds));
            }
        }
        starts
    }

    #[test]
    fn analyses_take_at_most_a_third_of_the_time_at_every_window_length() {
        let songs = [300, 330, 360, 400, 500, 520, 700];
        for took in [0.5, 1.5, 3., 4.9] {
            for songs in [&[][..], &songs] {
                let starts = starts(took, songs);
                assert!(starts.len() > 6);
                for pair in starts.windows(2) {
                    let gap = pair[1].0 - pair[0].0;
                    assert!(gap >= 3. * took - 1e-6, "{took} s of work, {gap} s apart");
                }
            }
        }
        // A fast device keeps the usual plan.
        let plan: Vec<_> = starts(0.9, &[]).into_iter().take(5).collect();
        assert_eq!(plan, [(6., 6), (9., 9), (12., 12), (17., 12), (22., 12)]);
        // A new song does not end the long rest of a device that is too slow.
        for songs in [&[][..], &songs] {
            assert_eq!(starts(6., songs), [(6., 6)]);
        }
    }

    #[test]
    fn a_reconnection_does_not_reset_the_share_of_the_time() {
        let mut state = State::default();
        assert_eq!(state.hear(&owner(1), 12., 12., None, true), Some(12));
        state.hear(&owner(1), 15., 12., None, true);
        state.finish(state.song, 12., pulse(120., 0., Trust::Certain), 3.);
        // The clock starts again; nine seconds from the last start are six from now.
        let next = WindowOwner {
            segment: 1,
            ..owner(1)
        };
        assert_eq!(state.hear(&next, 1., 1., None, true), None);
        assert_eq!(state.hear(&next, 6.9, 6.9, None, true), None);
        assert_eq!(state.hear(&next, 7., 7., None, true), Some(6));
    }

    #[test]
    fn the_answer_of_a_device_that_is_too_slow_is_not_used() {
        let mut state = State::default();
        play(&mut state, 6..=12, None, |_| {
            pulse(120., 0., Trust::Certain)
        });
        assert_eq!(state.hear(&owner(1), 17., 12., None, true), Some(12));
        state.finish(state.song, 17., pulse(90., 0., Trust::Certain), 6.);
        assert!((state.estimate().unwrap().bpm - 120.).abs() < 1e-6);
    }

    #[test]
    fn a_reconnected_stream_starts_over() {
        let mut state = State::default();
        play(&mut state, 6..=22, None, |_| {
            pulse(120., 0., Trust::Certain)
        });
        let next = WindowOwner {
            segment: 1,
            ..owner(1)
        };
        assert_eq!(state.hear(&next, 30., 2., None, true), None);
        assert!(state.estimate().is_none());
        assert_eq!(state.hear(&next, 34., 6., None, true), Some(6));
    }

    #[test]
    fn without_memory_a_model_beat_ends_and_the_light_method_takes_over() {
        let beats = Arc::new(LiveBeats::default());
        {
            let mut state = beats.state.lock().unwrap();
            assert_eq!(state.hear(&owner(1), 12., 12., None, true), Some(12));
            let song = state.song;
            state.finish(song, 12., pulse(120., 0., Trust::Certain), 0.5);
        }
        for t in 13..=60 {
            // The music changes its tempo meanwhile.
            let quick = light(if t < 30 { 120. } else { 95. }, 0.);
            let answer = beats.hear_if(false, &owner(1), t * 100, &[0.; 1200], Some(&quick));
            assert_eq!(answer.is_some(), t <= 27, "at {t} s");
            assert!(!beats.state.lock().unwrap().running);
        }
    }

    #[test]
    fn nothing_is_analysed_while_hidden_off_or_light() {
        let beats = Arc::new(LiveBeats::default());
        // The due time moves only when an analysis starts.
        let started = || {
            beats.hear(&owner(9_120_001), 1200, &[0.; 1200], None);
            beats.state.lock().unwrap().due > 0.
        };
        // No claim: hidden or Off. While paused nobody asks: `live_playback_estimates` returns first.
        assert!(!started());
        let demand = crate::stream_ahead::set_waveform_demand;
        // Light shows a beat without the model.
        demand("beats-9120001-light-t", true);
        assert!(!started());
        // A view of another stream.
        demand("beats-9120002-balanced-t", true);
        assert!(!started());
        demand("beats-9120001-balanced-t", true);
        assert_eq!(started(), crate::beat_detection::live_model_fits());
        for claim in ["9120001-light", "9120002-balanced", "9120001-balanced"] {
            demand(&format!("beats-{claim}-t"), false);
        }
    }
}
