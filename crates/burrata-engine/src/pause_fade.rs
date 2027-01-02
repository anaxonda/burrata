//! Fade out and pause: a gain ramp over everything one player sounds. It sits
//! after the player's own volume, so the user's volume is never touched.
use rodio::source::SeekError;
use rodio::{ChannelCount, Player, Sample, SampleRate, Source};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Rise after a pause: short enough to feel instant, long enough not to click.
pub(crate) const RESUME_RAMP_MS: u32 = 30;
/// Rise when a fade is called off while the song still sounds.
pub(crate) const CANCEL_RAMP_MS: u32 = 200;

#[derive(Debug)]
pub(crate) struct Fade {
    /// Ramp length in milliseconds, shifted one left; the low bit is the goal.
    goal: AtomicU64,
    silent: AtomicBool,
}

impl Fade {
    fn new() -> Self {
        Self {
            goal: AtomicU64::new(1),
            silent: AtomicBool::new(false),
        }
    }

    pub(crate) fn out(&self, milliseconds: u32) {
        self.silent.store(false, Ordering::Release);
        self.goal
            .store(u64::from(milliseconds) << 1, Ordering::Release);
    }

    pub(crate) fn rise(&self, milliseconds: u32) {
        self.silent.store(false, Ordering::Release);
        self.goal
            .store((u64::from(milliseconds) << 1) | 1, Ordering::Release);
    }

    /// The fade out has reached silence.
    pub(crate) fn is_silent(&self) -> bool {
        self.silent.load(Ordering::Acquire)
    }
}

/// A new player on `mixer` together with the fade over what it sounds.
pub(crate) fn player(mixer: &rodio::mixer::Mixer) -> (Player, Arc<Fade>) {
    let (player, output) = Player::new();
    let fade = Arc::new(Fade::new());
    mixer.add(Faded::new(output, fade.clone()));
    (player, fade)
}

pub(crate) struct Faded<S> {
    inner: S,
    fade: Arc<Fade>,
    /// Between 0 and 1, moving in equal steps; heard as its square.
    level: f32,
    gain: f32,
    channel: u16,
}

impl<S: Source> Faded<S> {
    pub(crate) fn new(inner: S, fade: Arc<Fade>) -> Self {
        Self {
            inner,
            fade,
            level: 1.0,
            gain: 1.0,
            channel: 0,
        }
    }

    fn next_frame_gain(&mut self) {
        let goal = self.fade.goal.load(Ordering::Acquire);
        let target = (goal & 1) as f32;
        if self.level != target {
            let frames = (goal >> 1) as f32 * self.inner.sample_rate().get() as f32 / 1000.0;
            let step = 1.0 / frames.max(1.0);
            self.level = if target > self.level {
                (self.level + step).min(1.0)
            } else {
                (self.level - step).max(0.0)
            };
            self.gain = self.level * self.level;
        }
        if self.level == 0.0 && target == 0.0 {
            self.fade.silent.store(true, Ordering::Release);
        }
    }
}

impl<S: Source> Iterator for Faded<S> {
    type Item = Sample;

    fn next(&mut self) -> Option<Sample> {
        if self.channel == 0 {
            self.next_frame_gain();
        }
        self.channel += 1;
        if self.channel >= self.inner.channels().get() {
            self.channel = 0;
        }
        self.inner.next().map(|sample| sample * self.gain)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl<S: Source> Source for Faded<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }
    fn channels(&self) -> ChannelCount {
        self.inner.channels()
    }
    fn sample_rate(&self) -> SampleRate {
        self.inner.sample_rate()
    }
    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }
    fn try_seek(&mut self, position: Duration) -> Result<(), SeekError> {
        self.inner.try_seek(position)
    }
}

/// What a playback command means for a fade that is asked for or running.
#[derive(Debug, PartialEq)]
pub(crate) enum Step {
    /// Carry the command out as always.
    Pass,
    /// Begin to fade; the song counts as playing until it is silent.
    Start,
    /// Bring the sound back, then carry the command out.
    CallOff,
}

/// `fading` holds the playback generation that is fading out.
pub(crate) fn step(
    fading: &mut Option<u64>,
    action: &str,
    wants_fade: bool,
    status: &str,
    generation: u64,
) -> Step {
    let running = *fading == Some(generation);
    match action {
        "pause" if wants_fade && status == "playing" && !running => {
            *fading = Some(generation);
            Step::Start
        }
        // A second press, or a pause from the system, pauses at once.
        "pause" => {
            *fading = None;
            Step::Pass
        }
        "resume" | "seek" | "next" | "previous" | "select" | "play" | "stop" | "restore"
        | "restore_queue" => {
            *fading = None;
            if running {
                Step::CallOff
            } else {
                Step::Pass
            }
        }
        _ => Step::Pass,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rodio::buffer::SamplesBuffer;

    const RATE: u32 = 1_000;

    fn steady(channels: u16) -> (Faded<SamplesBuffer>, Arc<Fade>) {
        let fade = Arc::new(Fade::new());
        let samples = vec![1.0; 10_000 * channels as usize];
        let buffer = SamplesBuffer::new(
            ChannelCount::new(channels).unwrap(),
            SampleRate::new(RATE).unwrap(),
            samples,
        );
        (Faded::new(buffer, fade.clone()), fade)
    }

    fn take(source: &mut impl Iterator<Item = Sample>, count: usize) -> Vec<Sample> {
        source.take(count).collect()
    }

    #[test]
    fn untouched_audio_passes_unchanged() {
        let (mut source, fade) = steady(2);
        assert!(take(&mut source, 500).iter().all(|sample| *sample == 1.0));
        assert!(!fade.is_silent());
    }

    #[test]
    fn a_fade_out_takes_its_length_and_ends_silent() {
        let (mut source, fade) = steady(1);
        fade.out(1_000);
        let first = take(&mut source, 500);
        assert!(first.windows(2).all(|pair| pair[1] < pair[0]));
        assert!((first[499] - 0.25).abs() < 0.01, "halfway {}", first[499]);
        assert!(!fade.is_silent());
        let rest = take(&mut source, 600);
        assert!(rest[510..].iter().all(|sample| *sample == 0.0));
        assert!(fade.is_silent());
    }

    #[test]
    fn channels_of_a_frame_share_one_gain() {
        let (mut source, fade) = steady(2);
        fade.out(100);
        for frame in take(&mut source, 300).chunks(2) {
            assert_eq!(frame[0], frame[1]);
        }
    }

    #[test]
    fn calling_off_and_resuming_rise_from_where_the_fade_stood() {
        let (mut source, fade) = steady(1);
        fade.out(1_000);
        let low = *take(&mut source, 600).last().unwrap();
        fade.rise(CANCEL_RAMP_MS);
        let back = take(&mut source, 300);
        // No jump from the faded level, and full volume again soon after.
        assert!(back[0] > low && back[0] < low + 0.05);
        assert_eq!(back[299], 1.0);
        fade.out(100);
        take(&mut source, 200);
        assert!(fade.is_silent());
        fade.rise(RESUME_RAMP_MS);
        assert!(!fade.is_silent());
        let up = take(&mut source, 40);
        assert!(up[0] < 0.01);
        assert_eq!(up[39], 1.0);
    }

    #[test]
    fn a_player_fades_what_it_sounds_and_a_new_one_starts_at_full() {
        let (mixer, mut output) = rodio::mixer::mixer(
            ChannelCount::new(1).unwrap(),
            SampleRate::new(RATE).unwrap(),
        );
        let song = || {
            SamplesBuffer::new(
                ChannelCount::new(1).unwrap(),
                SampleRate::new(RATE).unwrap(),
                vec![1.0; 10_000],
            )
        };
        let (first, fade) = player(&mixer);
        first.set_volume(0.5);
        first.append(song());
        fade.out(100);
        take(&mut output, 300);
        assert!(fade.is_silent());
        assert_eq!(take(&mut output, 10), vec![0.0; 10]);
        assert_eq!(first.volume(), 0.5);
        // Skipping or the next song replaces the player.
        first.stop();
        let (second, _) = player(&mixer);
        second.set_volume(0.5);
        second.append(song());
        assert_eq!(*take(&mut output, 50).last().unwrap(), 0.5);
    }

    #[test]
    fn only_a_wanted_pause_of_a_playing_song_fades() {
        let mut fading = None;
        assert_eq!(step(&mut fading, "pause", false, "playing", 1), Step::Pass);
        assert_eq!(step(&mut fading, "pause", true, "buffering", 1), Step::Pass);
        assert_eq!(step(&mut fading, "pause", true, "playing", 1), Step::Start);
        assert_eq!(step(&mut fading, "volume", false, "playing", 1), Step::Pass);
        assert_eq!(fading, Some(1));
        // Pressed again: at once.
        assert_eq!(step(&mut fading, "pause", true, "playing", 1), Step::Pass);
        assert_eq!(fading, None);
        for action in ["resume", "seek", "next", "previous", "select", "stop"] {
            step(&mut fading, "pause", true, "playing", 2);
            assert_eq!(
                step(&mut fading, action, false, "playing", 2),
                Step::CallOff,
                "{action}"
            );
            assert_eq!(fading, None);
        }
        // Left over from an earlier song: nothing to call off.
        fading = Some(1);
        assert_eq!(step(&mut fading, "seek", false, "playing", 2), Step::Pass);
    }
}
