//! Map runs of real PCM to the instant they leave the client queue. Keep older
//! runs while the device queues future callbacks. Silence has no song time.
use std::{
    cell::Cell,
    sync::atomic::{AtomicU64, Ordering::*},
    time::{Duration, Instant},
};

use rodio::Source;

#[derive(Clone, Copy)]
struct Cursor {
    callback: Instant,
    first: Instant,
    offset: u64,
    per_second: f64,
    new_run: bool,
    real: bool,
}

thread_local! {
    static CURSOR: Cell<Option<Cursor>> = const { Cell::new(None) };
}

// Rodio can add or resume a player half way through a callback. Its mixer
// visits sources in insertion order. Count every output sample before any
// player, even while paused, and only once when two voices overlap.
pub(crate) fn install(device: &rodio::MixerDeviceSink, fallback_frames: Option<u32>) {
    let rate = device.config().sample_rate();
    let channels = device.config().channel_count();
    let per_second = rate.get() as f64 * channels.get() as f64;
    let fallback = Duration::from_secs_f64(fallback_frames.unwrap_or(0) as f64 / rate.get() as f64);
    device
        .mixer()
        .add(
            rodio::source::Zero::new(channels, rate).periodic_access(Duration::ZERO, move |_| {
                if let Some((callback, lead)) = rodio::cpal::OutputCallbackInfo::current_timing() {
                    // Only ALSA and WASAPI supply isolated client occupancy.
                    // CoreAudio's device estimate and AAudio's hardware clock
                    // belong downstream. Keep the nominal fallback there.
                    advance(callback, lead, fallback, per_second);
                }
            }),
        );
}

pub(crate) fn advance(
    callback: Instant,
    lead: Option<Duration>,
    fallback: Duration,
    per_second: f64,
) {
    let cursor = match CURSOR.get() {
        Some(prev) if prev.callback == callback => Cursor {
            offset: prev.offset + 1,
            new_run: !prev.real,
            real: false,
            ..prev
        },
        _ => Cursor {
            callback,
            first: callback
                + lead
                    .filter(|d| *d <= Duration::from_millis(1150))
                    .unwrap_or(fallback.min(Duration::from_millis(400))),
            offset: 0,
            per_second,
            new_run: true,
            real: false,
        },
    };
    CURSOR.set(Some(cursor));
}

pub(crate) fn presentation() -> Instant {
    match CURSOR.get() {
        Some(c) => c.first + Duration::from_secs_f64(c.offset as f64 / c.per_second),
        None => Instant::now(),
    }
}

#[derive(Default)]
struct Anchor {
    sample: AtomicU64,
    nanos: AtomicU64,
}

pub(crate) struct Clock {
    epoch: Instant,
    base: AtomicU64,
    // One writer (the mixer). Odd sequence means a publication is in flight.
    sequence: AtomicU64,
    count: AtomicU64,
    runs: [Anchor; 64],
}

impl Clock {
    pub(crate) fn new(base: f64) -> Self {
        Self {
            epoch: Instant::now(),
            base: AtomicU64::new(base.to_bits()),
            sequence: AtomicU64::new(0),
            count: AtomicU64::new(0),
            runs: std::array::from_fn(|_| Anchor::default()),
        }
    }

    pub(crate) fn reset(&self, base: f64, samples: &AtomicU64, owner: &AtomicU64, generation: u64) {
        self.sequence.fetch_add(1, SeqCst);
        self.base.store(base.to_bits(), SeqCst);
        samples.store(0, SeqCst);
        self.count.store(0, SeqCst);
        owner.store(generation, Release);
        self.sequence.fetch_add(1, SeqCst);
    }

    pub(crate) fn note(&self, sample: u64) {
        if let Some(mut c) = CURSOR.get() {
            if (c.new_run && !c.real) || sample == 0 {
                self.publish(sample, presentation());
            }
            c.real = true;
            CURSOR.set(Some(c));
        }
    }

    fn publish(&self, sample: u64, due: Instant) {
        let n = self.count.load(Relaxed);
        let slot = &self.runs[n as usize % self.runs.len()];
        self.sequence.fetch_add(1, SeqCst);
        slot.sample.store(sample, SeqCst);
        slot.nanos.store(
            due.saturating_duration_since(self.epoch).as_nanos() as u64,
            SeqCst,
        );
        self.count.store(n + 1, SeqCst);
        self.sequence.fetch_add(1, SeqCst);
    }

    pub(crate) fn read(&self, now: Instant, samples: &AtomicU64, per_second: f64) -> f64 {
        self.snapshot(now, samples, per_second).seconds
    }

    // Bound each run by the next real sample index. During a silent gap
    // the position holds even if a subsequent run has already been queued.
    pub(crate) fn snapshot(&self, now: Instant, samples: &AtomicU64, per_second: f64) -> Reading {
        let elapsed = now.saturating_duration_since(self.epoch).as_nanos() as u64;
        loop {
            let seq = self.sequence.load(SeqCst);
            if seq % 2 != 0 {
                continue;
            }
            let base = f64::from_bits(self.base.load(SeqCst));
            let count = self.count.load(SeqCst);
            let consumed = samples.load(Acquire);
            let mut limit = consumed;
            let mut started = false;
            let mut heard = if count == 0 { consumed } else { 0 };
            for n in (count.saturating_sub(self.runs.len() as u64)..count).rev() {
                let slot = &self.runs[n as usize % self.runs.len()];
                let start = slot.sample.load(SeqCst);
                let due = slot.nanos.load(SeqCst);
                if due <= elapsed {
                    started = true;
                    heard =
                        limit
                            .min(start.saturating_add(
                                ((elapsed - due) as f64 * per_second / 1e9) as u64,
                            ));
                    break;
                }
                limit = start;
            }
            if self.sequence.load(SeqCst) == seq {
                return Reading {
                    seconds: (base + heard.min(consumed) as f64 / per_second).max(0.),
                    advancing: started && heard < limit,
                    drained: heard >= consumed,
                };
            }
        }
    }
}

pub(crate) struct Reading {
    pub seconds: f64,
    pub advancing: bool,
    pub drained: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downstream_two_seconds_are_counted_once() {
        use rodio::cpal::{OutputCallbackInfo, OutputStreamTimestamp, StreamInstant};
        // PipeWire reports 100 ms client PCM plus a 2 s network sink.
        let info = OutputCallbackInfo::new(OutputStreamTimestamp {
            callback: StreamInstant::new(0, 0),
            playback: StreamInstant::new(2, 100_000_000),
        });
        let clock = Clock::new(10.);
        info.with_client_queue(9600, 4800, 48000, || {
            let (at, lead) = OutputCallbackInfo::current_timing().unwrap();
            advance(at, lead, Duration::ZERO, 48000.);
            clock.note(0);
            let now = at + Duration::from_millis(150);
            let position = clock.read(now, &AtomicU64::new(4800), 48000.);
            assert!((position - 10.05).abs() < 0.001);
            assert!((position - 2.0 - 8.05).abs() < 0.001);
            assert_eq!(presentation(), at + Duration::from_millis(100));
        });
    }

    #[test]
    fn implausible_queue_lead_falls_back_to_a_bounded_period() {
        let at = Instant::now();
        advance(
            at,
            Some(Duration::from_secs(3)),
            Duration::from_secs(5),
            48000.,
        );
        assert_eq!(presentation(), at + Duration::from_millis(400));
    }

    #[test]
    fn jittered_callbacks_follow_heard_time_for_both_buffers() {
        for rate in [44100., 48000.] {
            for frames in [1024, 16384] {
                for blocks in 1..=3 {
                    let clock = Clock::new(0.);
                    let samples = AtomicU64::new(0);
                    let period = frames as f64 / rate;
                    let start = clock.epoch + Duration::from_secs(1);
                    let at = |seconds| start + Duration::from_secs_f64(seconds);
                    let heard_start = blocks as f64 * period;
                    let mut previous = 0.;
                    let mut next = 0;
                    // Inject wall time independently of callback time. The
                    // queue absorbs jitter, so presentation stays periodic.
                    for ms in (0..(period * 1000. * 80.) as usize).step_by(3) {
                        let t = ms as f64 / 1000.;
                        let jitter = [0., 0.003, -0.004, 0.001][next % 4];
                        let callback = next as f64 * period + jitter;
                        if callback <= t {
                            let due = heard_start + next as f64 * period;
                            advance(
                                at(callback),
                                Some(at(due) - at(callback)),
                                Duration::ZERO,
                                rate * 2.,
                            );
                            clock.note(samples.fetch_add(2 * frames, Relaxed));
                            next += 1;
                        }
                        let actual = clock.read(at(t), &samples, rate * 2.);
                        let expected = (t - heard_start).max(0.);
                        assert!(
                            (actual - expected).abs() < 0.015,
                            "{frames} {blocks} {rate} {actual} {expected}"
                        );
                        assert!(
                            actual >= previous
                                && actual <= samples.load(Relaxed) as f64 / (2. * rate)
                        );
                        previous = actual;
                    }
                }
            }
        }
    }

    #[test]
    fn pause_underrun_resume_and_mid_callback_handoff() {
        let clock = Clock::new(5.);
        let samples = AtomicU64::new(0);
        let at = |ms| clock.epoch + Duration::from_millis(ms);
        let read = |ms| clock.read(at(ms), &samples, 1000.);
        for n in 0..1000 {
            advance(at(0), None, Duration::from_millis(100), 1000.);
            if n < 200 || (500..700).contains(&n) {
                clock.note(samples.fetch_add(1, Relaxed));
            }
        }
        for (ms, expected) in [(50, 5.), (150, 5.05), (450, 5.2), (650, 5.25), (800, 5.4)] {
            assert_eq!(read(ms), expected);
        }
        assert!(!clock.snapshot(at(799), &samples, 1000.).drained);
        assert!(clock.snapshot(at(800), &samples, 1000.).drained);
        clock.reset(0., &samples, &AtomicU64::new(1), 2);
        advance(at(0), None, Duration::from_millis(100), 1000.);
        clock.note(0);
        samples.store(100, Release);
        assert_eq!(read(1000), 0.);
        assert_eq!(read(1150), 0.05);
    }

    #[test]
    fn seek_and_reopen_drop_queued_audio_and_change_rate() {
        let samples = AtomicU64::new(0);
        let clock = Clock::new(10.);
        let now = clock.epoch;
        clock.publish(0, now + Duration::from_secs(1));
        samples.store(44100, Release);
        clock.reset(3., &samples, &AtomicU64::new(2), 3);
        assert_eq!(clock.read(now, &samples, 44100.), 3.);
        clock.publish(0, now);
        samples.store(44100, Release);
        let resume = clock.read(now + Duration::from_millis(250), &samples, 44100.);
        assert_eq!(resume, 3.25);
        let reopened = Clock::new(resume);
        reopened.publish(0, reopened.epoch + Duration::from_millis(20));
        samples.store(4800, Release);
        assert_eq!(
            reopened.read(reopened.epoch + Duration::from_millis(70), &samples, 48000.),
            3.30
        );
    }
}
