//! Per-output radio FIFO. Only the decoder and analysis worker touch the ring.
//! The mixer consumes ordinary blocks and advances its existing sample counter.
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::SyncSender,
        Arc, Mutex,
    },
};

#[derive(Default)]
pub(crate) struct Slots(Mutex<(u64, u8, Option<Arc<Delay>>)>);

impl Slots {
    pub fn configure(&self, generation: u64, seconds: u8) {
        *self.0.lock().unwrap() = (generation, seconds, None);
    }

    pub fn seconds(&self, generation: u64) -> u8 {
        let slot = self.0.lock().unwrap();
        if slot.0 == generation {
            slot.1
        } else {
            0
        }
    }

    pub fn start(
        &self,
        generation: u64,
        rate: u32,
        channels: u16,
        base: f64,
        played: Arc<AtomicU64>,
    ) -> Option<Arc<Delay>> {
        let mut slot = self.0.lock().unwrap();
        if generation != slot.0 || !matches!(slot.1, 5 | 10) {
            return None;
        }
        let stride = rate as usize * channels as usize;
        let target = stride.checked_mul(slot.1 as usize)?;
        // Up to 40 MiB of interleaved PCM per active output, including history
        // and space for the output queue and the decoder's next block.
        if stride == 0 || target + 6 * 4096 > MAX_SAMPLES {
            return None;
        }
        let capacity = (target + stride * 12 + 6 * 4096).min(MAX_SAMPLES);
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let delay = Arc::new(Delay {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            rate,
            channels,
            base,
            played,
            target,
            capacity,
            ring: Mutex::new(Ring {
                pcm: VecDeque::with_capacity(capacity),
                ..Default::default()
            }),
            change: Default::default(),
            model: Default::default(),
        });
        slot.2 = Some(delay.clone());
        Some(delay)
    }

    pub fn get(&self, generation: u64) -> Option<Arc<Delay>> {
        let slot = self.0.lock().unwrap();
        slot.2.clone().filter(|_| slot.0 == generation)
    }
}

const MAX_SAMPLES: usize = 10 * 1024 * 1024;

#[derive(Default)]
struct Ring {
    pcm: VecDeque<f32>,
    received: u64,
    sent: u64,
}

pub(crate) struct Delay {
    pub id: u64,
    rate: u32,
    channels: u16,
    base: f64,
    played: Arc<AtomicU64>,
    target: usize,
    capacity: usize,
    ring: Mutex<Ring>,
    pub change: Mutex<Change>,
    pub model: Arc<crate::beat_detection::RadioState>,
}

/// Interleaved output-rate samples. Positions are frame boundaries relative
/// to base_seconds, end exclusive. No hardware latency compensation here.
pub(crate) struct Window {
    pub samples: Vec<f32>,
    pub rate: u32,
    pub channels: u16,
    pub base_seconds: f64,
    pub first_frame: u64,
    pub audible_frame: u64,
    pub end_frame: u64,
}

impl Delay {
    fn push(&self, block: Vec<f32>) -> Option<Vec<f32>> {
        let mut r = self.ring.lock().unwrap();
        let discard = (r.pcm.len() + block.len()).saturating_sub(self.capacity);
        r.pcm.drain(..discard);
        r.received += block.len() as u64;
        r.pcm.extend(block);
        let available = (r.received - r.sent) as usize;
        if available <= self.target {
            return None;
        }
        let start = r.pcm.len() - available;
        let end = r.pcm.len() - self.target;
        r.sent += (end - start) as u64;
        Some(r.pcm.range(start..end).copied().collect())
    }

    pub fn edge(&self) -> u64 {
        self.ring.lock().unwrap().received
    }
    pub fn heard(&self, sample: u64) -> bool {
        self.played.load(Ordering::Acquire) >= sample
    }

    pub fn read(&self, past_seconds: usize) -> Window {
        let r = self.ring.lock().unwrap();
        let c = u64::from(self.channels);
        let audible = self.played.load(Ordering::Acquire) / c;
        let oldest = r.received - r.pcm.len() as u64;
        let first = audible
            .saturating_sub(past_seconds.min(12) as u64 * u64::from(self.rate))
            .max(oldest.div_ceil(c));
        let end = (audible + self.target as u64 / c).min(r.received / c);
        Window {
            samples: r
                .pcm
                .range((first * c - oldest) as usize..(end * c - oldest) as usize)
                .copied()
                .collect(),
            rate: self.rate,
            channels: self.channels,
            base_seconds: self.base,
            first_frame: first,
            audible_frame: audible,
            end_frame: end,
        }
    }
}

// A title only shortens the confirmation interval. Require repeated strong,
// phase-bearing evidence of a different tempo even after a title change.
#[derive(Default)]
pub(crate) struct Change {
    locked: Option<f64>,
    candidate: Option<(f64, f64)>,
    pub title_at: Option<f64>,
    serial: u64,
}
impl Change {
    pub fn observe(&mut self, now: f64, bpm: f64, strong: bool) -> u64 {
        if !strong {
            self.candidate = None;
            return self.serial;
        }
        let old = *self.locked.get_or_insert(bpm);
        let ratio = bpm / old;
        if [0.5, 1., 2.]
            .into_iter()
            .any(|f| (ratio / f - 1.).abs() < 0.05)
        {
            self.candidate = None;
        } else {
            let hinted = self.title_at.is_some_and(|t| now >= t && now - t <= 15.);
            match self.candidate {
                Some((b, since)) if (bpm / b - 1.).abs() < 0.03 => {
                    if now - since >= if hinted { 2. } else { 5. } {
                        self.locked = Some(bpm);
                        self.serial += 1;
                        self.candidate = None;
                        self.title_at = None;
                    }
                }
                _ => self.candidate = Some((bpm, now)),
            }
        }
        self.serial
    }
}

pub struct Sender(
    pub(crate) SyncSender<Vec<f32>>,
    pub(crate) Option<Arc<Delay>>,
);
impl From<SyncSender<Vec<f32>>> for Sender {
    fn from(tx: SyncSender<Vec<f32>>) -> Self {
        Self(tx, None)
    }
}
impl Sender {
    pub(crate) fn send(&self, block: Vec<f32>) -> Result<(), std::sync::mpsc::SendError<Vec<f32>>> {
        let block = match &self.1 {
            None => block,
            Some(d) => match d.push(block) {
                Some(b) => b,
                None => return Ok(()),
            },
        };
        self.0.send(block)
    }
}

#[cfg(test)]
mod radio_delay_tests {
    use super::*;
    use std::sync::mpsc::sync_channel;

    #[test]
    fn slow_and_burst_stations_release_the_same_samples_and_clock() {
        for seconds in [5, 10] {
            for block in [2, 100] {
                let slots = Slots::default();
                slots.configure(1, seconds);
                let played = Arc::new(AtomicU64::new(0));
                let d = slots.start(1, 10, 2, 7.5, played.clone()).unwrap();
                let count = seconds as usize * 20;
                for i in (0..count).step_by(block) {
                    assert!(d.push((i..i + block).map(|n| n as f32).collect()).is_none());
                }
                let marker = d.edge();
                let released = d
                    .push((count..count + 20).map(|n| n as f32).collect())
                    .unwrap();
                assert_eq!(released, (0..20).map(|n| n as f32).collect::<Vec<_>>());
                played.store(11, Ordering::Release);
                let w = d.read(12);
                assert_eq!(
                    (w.first_frame, w.audible_frame, w.end_frame),
                    (0, 5, 5 + count as u64 / 2)
                );
                assert_eq!(w.samples[10], 10.);
                assert_eq!(w.base_seconds + w.audible_frame as f64 / w.rate as f64, 8.);
                assert_eq!(w.channels, 2);
                // A stall, pause or synthetic silence never moves the title marker.
                assert!(!d.heard(marker));
                assert_eq!(d.read(12).audible_frame, 5);
                for n in 1..seconds {
                    d.push(vec![0.; 20]);
                    played.store((n as u64 + 1) * 20, Ordering::Release);
                }
                assert!(d.heard(marker));
            }
        }
    }

    #[test]
    fn switch_while_filling_and_reopen_isolate_producers() {
        let slots = Slots::default();
        slots.configure(1, 5);
        let open = |g| slots.start(g, 100, 1, 0., Default::default()).unwrap();
        let old = open(1);
        assert!(old.push(vec![1.; 400]).is_none());
        slots.configure(2, 10);
        assert!(slots.get(1).is_none());
        let second = open(2);
        old.push(vec![1.; 200]);
        assert_eq!(second.edge(), 0);
        second.push(vec![2.; 1000]);
        let reopened = open(2);
        assert_ne!(second.id, reopened.id);
        assert_eq!(slots.seconds(2), 10);
        assert!(reopened.push(vec![3.; 1000]).is_none());
        assert_eq!(reopened.push(vec![4.]), Some(vec![3.]));
    }

    #[test]
    fn off_is_passthrough() {
        let slots = Slots::default();
        slots.configure(3, 0);
        let (tx, rx) = sync_channel(1);
        let sender = Sender(tx, slots.start(3, 48000, 2, 0., Default::default()));
        sender.send(vec![1., -1.]).unwrap();
        assert_eq!(rx.recv().unwrap(), [1., -1.]);
    }

    #[test]
    fn bounded_history_survives_wrap() {
        let slots = Slots::default();
        slots.configure(5, 5);
        let played = Arc::new(AtomicU64::default());
        let delay = slots.start(5, 1000, 1, 0., played.clone()).unwrap();
        for i in 0..100 {
            delay.push(vec![i as f32; 1000]);
            played.store(((i + 1) * 1000u64).saturating_sub(5000), Ordering::Release);
        }
        let w = delay.read(usize::MAX);
        assert_eq!(w.first_frame, 83000);
        assert_eq!(w.samples.len(), 17000);
        assert_eq!(w.samples[0], 83.);
        assert_eq!(*w.samples.last().unwrap(), 99.);
    }

    #[test]
    fn false_title_and_transient_tempo_do_not_reset() {
        let mut change = Change::default();
        change.observe(0., 120., true);
        change.title_at = Some(1.);
        assert_eq!(change.observe(2., 120., true), 0);
        assert_eq!(change.observe(4., 140., true), 0);
        assert_eq!(change.observe(6., 120., true), 0);
        assert_eq!(change.observe(8., 140., true), 0);
        assert_eq!(change.observe(10., 140., true), 1);
        assert_eq!(change.observe(14., 100., true), 1);
        assert_eq!(change.observe(20., 100., true), 2);
    }
}
