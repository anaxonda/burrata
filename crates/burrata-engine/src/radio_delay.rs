//! Per-output radio FIFO. Only the decoder and analysis worker touch the ring.
//! The mixer consumes ordinary blocks and advances its existing sample counter.
use crate::live_beats::LiveBeats;
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::SyncSender,
        Arc, Mutex,
    },
};

#[derive(Default)]
struct Slot {
    generation: u64,
    seconds: u8,
    /// A station, whatever its delay.
    live: bool,
    delay: Option<Arc<Delay>>,
}

#[derive(Default)]
pub(crate) struct Slots(Mutex<Slot>, Mutex<(u64, Arc<LiveBeats>)>);

impl Slots {
    pub fn configure(&self, generation: u64, seconds: u8, live: bool) {
        // Whoever analysed the sound before this has nothing left to do.
        *self.1.lock().unwrap() = Default::default();
        *self.0.lock().unwrap() = Slot {
            generation,
            seconds,
            live,
            delay: None,
        };
    }

    /// Beat analysis of a stream that plays without a delay.
    pub fn live_beats(&self, generation: u64) -> Arc<LiveBeats> {
        let mut beats = self.1.lock().unwrap();
        if beats.0 != generation {
            *beats = (generation, Default::default());
        }
        beats.1.clone()
    }

    /// A station that plays as it comes in.
    pub fn undelayed_station(&self, generation: u64) -> bool {
        let slot = self.0.lock().unwrap();
        slot.generation == generation && slot.live && slot.seconds == 0
    }

    /// Where a new connection to the same source starts decoding. A live one
    /// has no past to seek to, so it starts at its head.
    pub fn reconnect_position(&self, generation: u64, heard: f64) -> f64 {
        let slot = self.0.lock().unwrap();
        if slot.generation == generation && slot.live {
            0.
        } else {
            heard
        }
    }

    pub fn seconds(&self, generation: u64) -> u8 {
        let slot = self.0.lock().unwrap();
        if slot.generation == generation {
            slot.seconds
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
        if generation != slot.generation || !matches!(slot.seconds, 5 | 10) {
            return None;
        }
        let stride = rate as usize * channels as usize;
        let reserve = (rate as usize * 3 / 2 * channels as usize)
            .min(RESERVE_BLOCKS * BLOCK / channels.max(1) as usize * channels as usize);
        let target = stride.checked_mul(slot.seconds as usize)?;
        // Up to 40 MiB of interleaved PCM per active output, including history
        // and space for the output queue and the decoder's next block.
        if stride == 0 || target + QUEUED_BLOCKS * BLOCK > MAX_SAMPLES {
            return None;
        }
        let capacity = (target + stride * 12 + QUEUED_BLOCKS * BLOCK).min(MAX_SAMPLES);
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let delay = Arc::new(Delay {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            rate,
            channels,
            base,
            played,
            target,
            reserve,
            capacity,
            ring: Mutex::new(Ring {
                pcm: VecDeque::with_capacity(capacity),
                ..Default::default()
            }),
            change: Default::default(),
            model: Default::default(),
        });
        slot.delay = Some(delay.clone());
        Some(delay)
    }

    pub fn get(&self, generation: u64) -> Option<Arc<Delay>> {
        let slot = self.0.lock().unwrap();
        slot.delay.clone().filter(|_| slot.generation == generation)
    }
}

const MAX_SAMPLES: usize = 10 * 1024 * 1024;
const BLOCK: usize = 4096;
// Released sound that may still be unheard: the output queue, the block being
// played and the one being sent. The ring keeps it for the analysis.
const QUEUED_BLOCKS: usize = burrata_core::playback_policy::PCM_BLOCK_CAPACITY + 2;
// The first release waits for this much on top of the delay, 1.5 s at most.
// It sits in the output queue and covers gaps in the network.
const RESERVE_BLOCKS: usize = 48;

#[derive(Default)]
struct Ring {
    pcm: VecDeque<f32>,
    received: u64,
    sent: u64,
    started: bool,
}

pub(crate) struct Delay {
    pub id: u64,
    rate: u32,
    channels: u16,
    base: f64,
    played: Arc<AtomicU64>,
    target: usize,
    reserve: usize,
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
        let held = if r.started {
            self.target
        } else {
            self.target + self.reserve
        };
        if available <= held {
            return None;
        }
        r.started = true;
        let start = r.pcm.len() - available;
        let end = r.pcm.len() - self.target;
        r.sent += (end - start) as u64;
        Some(r.pcm.range(start..end).copied().collect())
    }

    /// The station ended: what is still held can be played.
    fn drain(&self) -> Vec<f32> {
        let mut r = self.ring.lock().unwrap();
        let start = r.pcm.len() - (r.received - r.sent) as usize;
        r.sent = r.received;
        r.pcm.range(start..).copied().collect()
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
    pub fn serial(&self) -> u64 {
        self.serial
    }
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
        match &self.1 {
            None => self.0.send(block),
            Some(d) => d.push(block).map_or(Ok(()), |b| self.send_blocks(b)),
        }
    }

    /// Play out the held sound at the end of a stream. Blocks like `send`, and
    /// ends early when the player is gone.
    pub(crate) fn finish(&self) {
        if let Some(d) = &self.1 {
            let held = d.drain();
            // An empty block would end the player's source.
            if !held.is_empty() {
                let _ = self.send_blocks(held);
            }
        }
    }

    // The queue is bounded in blocks, so never pass on a longer one.
    fn send_blocks(&self, pcm: Vec<f32>) -> Result<(), std::sync::mpsc::SendError<Vec<f32>>> {
        if pcm.len() <= BLOCK {
            return self.0.send(pcm);
        }
        pcm.chunks(BLOCK).try_for_each(|b| self.0.send(b.to_vec()))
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
                slots.configure(1, seconds, true);
                let played = Arc::new(AtomicU64::new(0));
                let d = slots.start(1, 10, 2, 7.5, played.clone()).unwrap();
                // The delay plus the 1.5 s reserve, which is released with it.
                let count = seconds as usize * 20;
                let filled = count + 30;
                for i in (0..count).step_by(block) {
                    assert!(d.push((i..i + block).map(|n| n as f32).collect()).is_none());
                }
                assert!(d.push(vec![0.; 30]).is_none());
                let marker = d.edge();
                let released = d
                    .push((filled..filled + 20).map(|n| n as f32).collect())
                    .unwrap();
                assert_eq!(released.len(), 50);
                assert_eq!(
                    released[..20],
                    (0..20).map(|n| n as f32).collect::<Vec<_>>()
                );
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
                for n in 1..seconds + 2 {
                    d.push(vec![0.; 20]);
                    played.store((n as u64 + 1) * 20, Ordering::Release);
                }
                assert!(d.heard(marker));
            }
        }
    }

    /// A station that sends `burst` seconds on connecting and then in real time, on
    /// a simulated clock in tenths of a second: when the first sound is released,
    /// and how far ahead of the listener the analysis can then read.
    fn simulated_station(delay: u8, burst: usize) -> (f64, f64) {
        const RATE: usize = 8000;
        let slots = Slots::default();
        slots.configure(1, delay, true);
        let played = Arc::new(AtomicU64::new(0));
        let d = slots.start(1, RATE as u32, 2, 0., played.clone()).unwrap();
        let tenth = RATE / 10 * 2;
        let mut released = d.push(vec![0.; burst * 10 * tenth]).map_or(0, |b| b.len());
        let mut tenths = 0;
        while released == 0 {
            tenths += 1;
            released += d.push(vec![0.; tenth]).map_or(0, |b| b.len());
        }
        // Three seconds of listening later.
        let mut heard = 0;
        for _ in 0..30 {
            released += d.push(vec![0.; tenth]).map_or(0, |b| b.len());
            heard = (heard + tenth).min(released);
            played.store(heard as u64, Ordering::Release);
        }
        let window = d.read(12);
        let lead = (window.end_frame - window.audible_frame) as f64 / RATE as f64;
        (tenths as f64 / 10., lead)
    }

    #[test]
    fn a_burst_fills_the_delay_at_once_and_a_real_time_station_is_waited_for() {
        // (delay, burst, seconds until sound): the delay plus the 1.5 s reserve, less the burst.
        for (delay, burst, wait) in [
            (10, 0, 11.6),
            (10, 7, 4.6),
            (10, 12, 0.),
            (5, 0, 6.6),
            (5, 7, 0.),
        ] {
            let (waited, lead) = simulated_station(delay, burst);
            assert_eq!(waited, wait, "delay {delay}, burst {burst}");
            // Either way the analysis reads the full delay ahead of what is heard.
            assert_eq!(lead, f64::from(delay), "delay {delay}, burst {burst}");
        }
    }

    #[test]
    fn a_station_reconnects_at_its_head_whatever_the_delay() {
        let slots = Slots::default();
        for seconds in [0, 5, 10] {
            slots.configure(7, seconds, true);
            assert_eq!(slots.reconnect_position(7, 340.), 0., "{seconds} s delay");
        }
        // A song goes on where it was, also when a seek or a preloaded song
        // moved on from the generation that was loaded.
        assert_eq!(slots.reconnect_position(8, 340.), 340.);
        slots.configure(9, 0, false);
        assert_eq!(slots.reconnect_position(9, 340.), 340.);
    }

    #[test]
    fn switch_while_filling_and_reopen_isolate_producers() {
        let slots = Slots::default();
        slots.configure(1, 5, true);
        let open = |g| slots.start(g, 100, 1, 0., Default::default()).unwrap();
        let old = open(1);
        assert!(old.push(vec![1.; 400]).is_none());
        slots.configure(2, 10, true);
        assert!(slots.get(1).is_none());
        let second = open(2);
        old.push(vec![1.; 200]);
        assert_eq!(second.edge(), 0);
        second.push(vec![2.; 1000]);
        let reopened = open(2);
        assert_ne!(second.id, reopened.id);
        assert_eq!(slots.seconds(2), 10);
        assert!(reopened.push(vec![3.; 1150]).is_none());
        assert_eq!(reopened.push(vec![4.]), Some(vec![3.; 151]));
        assert_eq!(reopened.push(vec![4.; 2]), Some(vec![3.; 2]));
    }

    #[test]
    fn reserve_reaches_the_queue_in_blocks_and_the_end_is_played_out() {
        let slots = Slots::default();
        slots.configure(1, 5, true);
        let (tx, rx) = sync_channel(burrata_core::playback_policy::PCM_BLOCK_CAPACITY);
        let sender = Sender(tx, slots.start(1, 8000, 2, 0., Default::default()));
        let total = 16000 * 7;
        for i in 0..7 {
            let block = (i * 16000..(i + 1) * 16000).map(|n| n as f32).collect();
            sender.send(block).unwrap();
        }
        let mut heard: Vec<f32> = Vec::new();
        for b in rx.try_iter() {
            assert!(b.len() <= BLOCK);
            heard.extend(b);
        }
        // 1.5 s wait in the queue, which covers a short network gap.
        assert_eq!(heard.len(), total - 5 * 16000);
        sender.finish();
        for b in rx.try_iter() {
            assert!(!b.is_empty());
            heard.extend(b);
        }
        assert_eq!(heard, (0..total).map(|n| n as f32).collect::<Vec<_>>());
        sender.finish();
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn off_is_passthrough() {
        let slots = Slots::default();
        slots.configure(3, 0, true);
        let (tx, rx) = sync_channel(1);
        let sender = Sender(tx, slots.start(3, 48000, 2, 0., Default::default()));
        sender.send(vec![1., -1.]).unwrap();
        assert_eq!(rx.recv().unwrap(), [1., -1.]);
    }

    #[test]
    fn bounded_history_survives_wrap() {
        let slots = Slots::default();
        slots.configure(5, 5, true);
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
