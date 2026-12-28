//! What the "Beat detection" setting runs, and when live analysis is needed.

use crate::live_bpm::{estimate_interleaved_pcm, LiveBpmEstimate, RollingBpm, WindowOwner};
use burrata_core::models::{BeatDetectionMode, Settings};

/// Live analysis needed right now. `tempo` carries the method to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveDemand {
    pub tempo: Option<BeatDetectionMode>,
    pub key: bool,
}

impl LiveDemand {
    pub fn uses_model(self) -> bool {
        self.tempo.is_some_and(|m| m.model_context().is_some())
    }
    pub fn is_empty(self) -> bool {
        self.tempo.is_none() && !self.key
    }
}

/// `beats` says a beat view is open; the visible BPM number of a radio station counts as one. Any other BPM number
/// alone uses the light method.
pub fn live_demand(settings: &Settings, beats: bool) -> LiveDemand {
    let mode = settings.beat_detection_mode;
    let tempo = if beats && mode != BeatDetectionMode::Off {
        Some(mode)
    } else {
        settings
            .live_bpm_enabled
            .then_some(BeatDetectionMode::Light)
    };
    LiveDemand {
        tempo,
        key: settings.live_key_enabled,
    }
}

#[derive(Default)]
pub(crate) struct Detection {
    pub estimate: Option<LiveBpmEstimate>,
    pub fitted: bool,
    pub model: bool,
}

/// Model phase is already on the audible clock. Native phase is relative
/// to the end of the input window, which can include future samples.
pub(crate) fn detect_live_tempo(
    mode: BeatDetectionMode,
    radio: Option<(&RadioState, u64)>,
    history: &mut RollingBpm,
    owner: WindowOwner,
    received: u64,
    samples: &[f32],
) -> Detection {
    match mode {
        BeatDetectionMode::Off => Detection::default(),
        BeatDetectionMode::Light => light_tempo(history, owner, received, samples),
        BeatDetectionMode::Balanced | BeatDetectionMode::Accurate => {
            accurate_tempo(radio, history, owner, received, samples)
        }
    }
}

/// A completed rejection is authoritative. Missing/late analysis leaves
/// the native fit in charge, with the same playback clock and phase lock.
fn accurate_tempo(
    radio: Option<(&RadioState, u64)>,
    history: &mut RollingBpm,
    owner: WindowOwner,
    received: u64,
    samples: &[f32],
) -> Detection {
    if let Some((state, audible)) = radio {
        if let Some(estimate) = state.estimate(audible, owner.rate) {
            return Detection {
                estimate,
                fitted: true,
                model: true,
            };
        }
    }
    light_tempo(history, owner, received, samples)
}

fn light_tempo(
    history: &mut RollingBpm,
    owner: WindowOwner,
    received: u64,
    samples: &[f32],
) -> Detection {
    let (rate, channels) = (owner.rate, owner.channels);
    let fit = history.estimate(owner, received, samples);
    let trailing_grid = fit.is_some();
    let bpm = fit.or_else(|| estimate_interleaved_pcm(samples, rate, channels));
    Detection {
        estimate: bpm,
        fitted: trailing_grid,
        model: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_analysis_runs_only_for_what_is_asked() {
        use BeatDetectionMode::{Accurate, Balanced, Light, Off};
        let demand = |bpm, key, mode, beats| {
            let settings = Settings {
                live_bpm_enabled: bpm,
                live_key_enabled: key,
                beat_detection_mode: mode,
                ..Settings::default()
            };
            let demand = live_demand(&settings, beats);
            (demand.tempo, demand.key)
        };
        // Nothing shown and no beat view: nothing runs, whatever the mode.
        assert_eq!(demand(false, false, Accurate, false), (None, false));
        // Key only never runs tempo; BPM only never runs key.
        assert_eq!(demand(false, true, Accurate, false), (None, true));
        assert_eq!(demand(true, false, Accurate, false), (Some(Light), false));
        assert_eq!(
            demand(false, false, Accurate, true),
            (Some(Accurate), false)
        );
        assert_eq!(demand(false, false, Light, true), (Some(Light), false));
        assert_eq!(Balanced.model_context(), Some(600));
        assert_eq!(Light.model_context(), None);
        // The number on radio is asked for like a beat view: it gets the chosen method, and Light stays light.
        assert_eq!(demand(true, false, Balanced, true), (Some(Balanced), false));
        assert_eq!(demand(true, false, Light, true), (Some(Light), false));
        // Off: a beat view adds nothing, the BPM number still works.
        assert_eq!(demand(false, false, Off, true), (None, false));
        assert_eq!(demand(true, false, Off, true), (Some(Light), false));
    }
}

use burrata_core::analysis_model::BeatGridMeasurement;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

// Reserve space for playback, decoded PCM and allocator overhead. 20 s of
// context matches human taps as well as 30 s with half the memory and fewer
// false pulses in passages without a beat. 12 s is close behind and far better
// than the light method, which is left for machines without room for the model.
// Unknown memory stays conservative. A later playback can upgrade a cheaper grid.
fn context(mib: Option<usize>) -> Option<usize> {
    match mib {
        Some(896..) => Some(1000),
        Some(512..) | None => Some(600),
        _ => None,
    }
}
fn preferred(limit: usize) -> Option<usize> {
    context(crate::stream_analysis::available_mib()).map(|n| n.min(limit))
}
/// There is memory for the short windows of live analysis.
pub(crate) fn live_model_fits() -> bool {
    preferred(600).is_some()
}
pub fn sufficient(g: &BeatGridMeasurement, limit: usize) -> bool {
    preferred(limit).is_none_or(|wanted| g.model_frames().is_some_and(|n| n >= wanted))
}

/// Serialize registered files, stream completion and web leases in the
/// same process. Only background workers may wait here. A cancelled view
/// drops out before allocating PCM or starting the next inference.
pub fn song_slot(active: &dyn Fn() -> bool) -> Option<std::sync::MutexGuard<'static, ()>> {
    let mut waiting = None;
    while active() {
        match SONG_SLOT.try_lock() {
            Ok(guard) => return Some(guard),
            Err(std::sync::TryLockError::Poisoned(e)) => return Some(e.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => {
                waiting.get_or_insert_with(Waiting::new);
                std::thread::sleep(std::time::Duration::from_millis(100))
            }
        }
    }
    None
}

static SONG_SLOT: Mutex<()> = Mutex::new(());
static SONG_WAITING: AtomicUsize = AtomicUsize::new(0);
struct Waiting;
impl Waiting {
    fn new() -> Self {
        SONG_WAITING.fetch_add(1, SeqCst);
        Self
    }
}
impl Drop for Waiting {
    fn drop(&mut self) {
        SONG_WAITING.fetch_sub(1, SeqCst);
    }
}

/// The song slot for work that must yield (guest songs): only when it is free
/// now. The holder stops as soon as [`host_waiting`] says so.
pub fn idle_slot() -> Option<std::sync::MutexGuard<'static, ()>> {
    match SONG_SLOT.try_lock() {
        Ok(guard) => Some(guard),
        Err(std::sync::TryLockError::Poisoned(e)) => Some(e.into_inner()),
        Err(std::sync::TryLockError::WouldBlock) => None,
    }
}

/// The host's own analysis is waiting for the slot or the model.
pub fn host_waiting() -> bool {
    SONG_WAITING.load(SeqCst) > 0 || burrata_beats::foreground_waiting()
}

pub use burrata_beats::in_background;

/// `limit` is the context chosen in the settings; free memory can lower it.
pub fn whole_grid(
    pcm: &[f32],
    limit: usize,
    active: &dyn Fn() -> bool,
) -> Option<BeatGridMeasurement> {
    select_grid(
        preferred(limit),
        active,
        |frames| burrata_beats::song(pcm, frames, active),
        || burrata_providers::media::beat_grid_while(pcm, active),
    )
}

fn select_grid(
    frames: Option<usize>,
    active: &dyn Fn() -> bool,
    model: impl FnOnce(usize) -> Option<burrata_beats::Beats>,
    light: impl FnOnce() -> Option<BeatGridMeasurement>,
) -> Option<BeatGridMeasurement> {
    if !active() {
        return None;
    }
    let Some(frames) = frames else { return light() };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| model(frames)));
    // Same glibc cleanup as the store after a large temporary collection.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libc::malloc_trim(0);
    }
    if !active() {
        return None;
    }
    // An empty vector is a successful silence decision.
    let beats = match result.ok().flatten() {
        None => return light(),
        Some(burrata_beats::Beats::Sure(beats)) => beats,
        // Nothing in the model's beats tells whether the song runs at half their tempo: ask the light method.
        // Its answer is stored as this analysis' own, so the song is not analysed again on every play.
        Some(burrata_beats::Beats::Unsure(all)) => {
            let other = light().filter(|g| g.beat_deltas_ms.len() > 3);
            if !active() {
                return None;
            }
            other.map_or(all, |g| {
                let mut at = g.first_beat_ms as u32;
                std::iter::once(at)
                    .chain(g.beat_deltas_ms.into_iter().map(|d| {
                        at += d;
                        at
                    }))
                    .collect()
            })
        }
    };
    Some(BeatGridMeasurement {
        version: match frames {
            1000 => 3,
            _ => 2,
        },
        method: Some(BeatGridMeasurement::MODEL.into()),
        beat_count: beats.len(),
        first_beat_ms: beats.first().copied().unwrap_or_default() as f64,
        beats_per_bar: 4,
        downbeat_offset_ms: None,
        downbeat_confidence: 0.,
        sections: vec![],
        beat_deltas_ms: beats.windows(2).map(|w| w[1] - w[0]).collect(),
        levels: None,
    })
}

#[derive(Default)]
pub(crate) struct RadioState {
    plan: Mutex<burrata_beats::Radio>,
    slot: Mutex<Slot>,
}
#[derive(Default)]
struct Slot {
    next: u64,
    running: bool,
    result: Option<(u64, Vec<u32>)>,
}

impl RadioState {
    pub fn schedule(self: &Arc<Self>, w: &crate::radio_delay::Window, delay: u8, generation: u64) {
        let rate = u64::from(w.rate);
        let frames = 12 * rate;
        if !(delay == 5 || delay == 10)
            || w.end_frame - w.first_frame < frames
            || !crate::stream_ahead::beat_visible(generation)
        {
            return;
        }
        let mut slot = self.slot.lock().unwrap();
        if w.end_frame < slot.next {
            return;
        }
        // Keep the input clock cadence across jittery UI polls. Do not
        // queue missed deadlines or launch a catch-up burst.
        let step = rate * u64::from(delay);
        slot.next = if slot.next == 0 || w.end_frame - slot.next >= step {
            w.end_frame + step
        } else {
            slot.next + step
        };
        if slot.running {
            return;
        }
        slot.running = true;
        let channels = w.channels;
        let end = w.end_frame;
        let pcm = w.samples[w.samples.len() - frames as usize * channels as usize..].to_vec();
        let state = self.clone();
        if std::thread::Builder::new()
            .name("radio-beats".into())
            .stack_size(8 << 20)
            .spawn(move || {
                crate::stream_ahead::lower_priority();
                let start = std::time::Instant::now();
                let beats = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let mut mono =
                        crate::stream_analysis::MonoDownsampler::new(rate as u32, 22050, channels)
                            .ok()?;
                    mono.push_interleaved(&pcm).ok()?;
                    if !crate::stream_ahead::beat_visible(generation) {
                        return None;
                    }
                    state.plan.lock().ok()?.window_while(mono.output(), &|| {
                        Arc::strong_count(&state) > 1
                            && crate::stream_ahead::beat_visible(generation)
                    })
                }))
                .ok()
                .flatten();
                let mut slot = state.slot.lock().unwrap();
                slot.running = false;
                if start.elapsed().as_secs() < delay as u64
                    && crate::stream_ahead::beat_visible(generation)
                {
                    slot.result = beats.map(|b| (end, b));
                } else {
                    slot.result = None
                }
            })
            .is_err()
        {
            slot.running = false
        }
    }
    fn estimate(&self, frame: u64, rate: u32) -> Option<Option<LiveBpmEstimate>> {
        let slot = self.slot.lock().ok()?;
        let (end, beats) = slot.result.as_ref()?;
        let t = 12000. + (frame as f64 - *end as f64) * 1000. / rate as f64;
        if !(0.0..14500.).contains(&t) {
            return None;
        }
        Some(fit(beats, t))
    }
}

fn fit(beats: &[u32], t: f64) -> Option<LiveBpmEstimate> {
    let right = beats.partition_point(|&b| b as f64 <= t);
    let last = *beats.get(right.checked_sub(1)?)? as f64;
    // A 20 ms frame changes the apparent instantaneous BPM by several
    // percent. Use the median slope around the listener, or over the last
    // seven seconds when predicting past the input edge.
    let center = t.min(8500.);
    let tail = &beats[beats.partition_point(|&b| (b as f64) < center - 3500.)
        ..beats.partition_point(|&b| (b as f64) <= center + 3500.)];
    if tail.len() < 3 || t - last > 8000. {
        return None;
    }
    let mut periods = Vec::new();
    for (i, &a) in tail.iter().enumerate() {
        for (j, &b) in tail.iter().enumerate().skip(i + 1) {
            periods.push((b - a) as f64 / (j - i) as f64);
        }
    }
    periods.sort_by(f64::total_cmp);
    let period = periods[periods.len() / 2];
    let mut age = (t - last).rem_euclid(period);
    if right == beats.len() {
        let mut errors = tail
            .iter()
            .map(|&b| (last - b as f64 + period / 2.).rem_euclid(period) - period / 2.)
            .collect::<Vec<_>>();
        errors.sort_by(f64::total_cmp);
        age = (age + errors[errors.len() / 2]).rem_euclid(period);
    }
    let bpm = 60000. / period;
    (40.0..=260.).contains(&bpm).then_some(LiveBpmEstimate {
        bpm,
        confidence: 0.95,
        related_tempo_alternative_bpm: None,
        window_seconds: 12.,
        last_beat_ago_ms: Some(age),
        beat_phase_confidence: Some(0.95),
    })
}

#[cfg(test)]
mod model_tests {
    use super::*;
    use burrata_beats::Beats;
    #[test]
    fn stale_window_falls_back_but_rejection_is_final() {
        let state = RadioState::default();
        assert_eq!(state.estimate(10000, 1000), None);
        state.slot.lock().unwrap().result = Some((12000, vec![]));
        assert_eq!(state.estimate(10000, 1000), Some(None));
        assert_eq!(state.estimate(15000, 1000), None);
        state.slot.lock().unwrap().result = Some((12000, (0..24).map(|n| n * 500).collect()));
        let bpm = state.estimate(13100, 1000).unwrap().unwrap();
        assert_eq!((bpm.bpm, bpm.last_beat_ago_ms), (120., Some(100.)));
    }
    #[test]
    fn context_respects_memory_and_phone_limits() {
        assert_eq!(context(Some(2048)), Some(1000));
        assert_eq!(context(Some(896)), Some(1000));
        assert_eq!(context(Some(600)), Some(600));
        assert_eq!(context(None), Some(600));
        assert_eq!(context(Some(380)), None);
    }
    #[test]
    fn fallback_respects_cancel_and_authoritative_silence() {
        let active = std::cell::Cell::new(true);
        let calls = std::cell::Cell::new(0);
        let light = || {
            calls.set(calls.get() + 1);
            None
        };
        let run = |frames, model: &dyn Fn(usize) -> Option<Beats>| {
            select_grid(frames, &|| active.get(), model, light)
        };
        run(None, &|_| unreachable!());
        run(Some(1000), &|_| None);
        run(Some(1000), &|_| panic!("failed inference"));
        let silence = run(Some(1000), &|_| Some(Beats::Sure(vec![])));
        assert_eq!(silence.unwrap().beat_count, 0);
        run(Some(1000), &|_| {
            active.set(false);
            None
        });
        run(None, &|_| unreachable!());
        assert_eq!(calls.get(), 3);
    }
    #[test]
    fn an_undecided_tempo_level_takes_the_light_method_or_keeps_every_beat() {
        let fast: Vec<u32> = (0..100).map(|n| n * 300).collect();
        let run = |light: Option<BeatGridMeasurement>| {
            let model = |_| Some(Beats::Unsure(fast.clone()));
            select_grid(Some(1000), &|| true, model, || light).unwrap()
        };
        let slow = BeatGridMeasurement {
            method: None,
            version: 1,
            first_beat_ms: 300.,
            beat_count: 50,
            beat_deltas_ms: vec![600; 49],
            beats_per_bar: 4,
            downbeat_offset_ms: None,
            downbeat_confidence: 0.,
            sections: vec![],
            levels: None,
        };
        let chosen = run(Some(slow));
        assert_eq!((chosen.first_beat_ms, chosen.beat_count), (300., 50));
        assert_eq!(chosen.beat_deltas_ms, vec![600; 49]);
        // A final answer: the next play reads it instead of analysing again.
        assert_eq!(chosen.model_frames(), Some(1000));
        assert_eq!(run(None).beat_count, 100);
    }
    #[test]
    fn method_and_version_are_required_and_long_gaps_survive() {
        let mut grid = BeatGridMeasurement {
            method: Some(BeatGridMeasurement::MODEL.into()),
            version: 2,
            first_beat_ms: 500.,
            beat_count: 3,
            beat_deltas_ms: vec![500, 70000],
            beats_per_bar: 4,
            downbeat_offset_ms: None,
            downbeat_confidence: 0.,
            sections: vec![],
            levels: None,
        };
        assert!(grid.validate(72.).is_ok());
        assert!(grid.validate(68.).is_err());
        grid.version = 1;
        assert!(!grid.accurate());
        grid.version = 2;
        grid.method = None;
        assert!(grid.validate(72.).is_err());
    }
}
