//! The output device stream, opened here rather than through rodio's
//! `MixerDeviceSink` so that it can be stopped while a song stays paused.
//! Everything above the stream is still rodio's mixer and players.

use rodio::cpal::{
    self,
    traits::{DeviceTrait, HostTrait, StreamTrait},
    FromSample, SizedSample,
};
use rodio::mixer::{mixer, Mixer, MixerSource};
use rodio::{ChannelCount, SampleRate};

pub(crate) struct OutputStream {
    stream: cpal::Stream,
    mixer: Mixer,
    channels: ChannelCount,
    rate: SampleRate,
}

impl OutputStream {
    /// Opens the default device in its default format and starts it. Without
    /// `frames` the buffer holds about 50 ms, as rodio's own default does.
    pub(crate) fn open<E>(frames: Option<u32>, on_error: E) -> Result<Self, String>
    where
        E: FnMut(cpal::StreamError) + Send + 'static,
    {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or("Could not find any output device")?;
        let supported = device
            .default_output_config()
            .map_err(|error| error.to_string())?;
        let channels = ChannelCount::new(supported.channels()).ok_or("No output channels")?;
        let rate = SampleRate::new(supported.sample_rate()).ok_or("No output sample rate")?;
        let config = cpal::StreamConfig {
            channels: supported.channels(),
            sample_rate: supported.sample_rate(),
            buffer_size: cpal::BufferSize::Fixed(
                frames.unwrap_or_else(|| nearest_power_of_two(rate.get() / 20)),
            ),
        };
        let (mixer, samples) = mixer(channels, rate);
        macro_rules! by_format {
            ($($format:ident => $sample:ty),+) => {
                match supported.sample_format() {
                    $(cpal::SampleFormat::$format => {
                        build::<$sample, E>(&device, &config, samples, on_error)
                    })+
                    other => return Err(format!("Unsupported output sample format {other}")),
                }
            };
        }
        let stream = by_format!(
            F32 => f32, F64 => f64, I8 => i8, I16 => i16, I24 => cpal::I24, I32 => i32,
            I64 => i64, U8 => u8, U16 => u16, U24 => cpal::U24, U32 => u32, U64 => u64
        )
        .map_err(|error| error.to_string())?;
        stream.play().map_err(|error| error.to_string())?;
        Ok(Self {
            stream,
            mixer,
            channels,
            rate,
        })
    }

    pub(crate) fn mixer(&self) -> &Mixer {
        &self.mixer
    }

    pub(crate) fn channel_count(&self) -> ChannelCount {
        self.channels
    }

    pub(crate) fn sample_rate(&self) -> SampleRate {
        self.rate
    }

    /// Stops the device; the mixer and its voices keep their state.
    pub(crate) fn pause(&self) -> Result<(), cpal::PauseStreamError> {
        self.stream.pause()
    }

    pub(crate) fn play(&self) -> Result<(), cpal::PlayStreamError> {
        self.stream.play()
    }
}

fn nearest_power_of_two(frames: u32) -> u32 {
    let next = frames.max(1).next_power_of_two();
    let previous = (next / 2).max(1);
    if frames.saturating_sub(previous) <= next - frames.max(1) {
        previous
    } else {
        next
    }
}

fn build<T, E>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mut samples: MixerSource,
    on_error: E,
) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    T: SizedSample + FromSample<f32>,
    E: FnMut(cpal::StreamError) + Send + 'static,
{
    device.build_output_stream::<T, _, _>(
        config,
        move |data: &mut [T], _| {
            for out in data {
                *out = samples.next().map(T::from_sample).unwrap_or(T::EQUILIBRIUM);
            }
        },
        on_error,
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::OutputStream;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    /// Silence that notes how far the device has taken it.
    struct Counted(Arc<AtomicU32>);
    impl Iterator for Counted {
        type Item = f32;
        fn next(&mut self) -> Option<f32> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Some(0.0)
        }
    }
    impl rodio::Source for Counted {
        fn current_span_len(&self) -> Option<usize> {
            None
        }
        fn channels(&self) -> rodio::ChannelCount {
            rodio::ChannelCount::MIN
        }
        fn sample_rate(&self) -> rodio::SampleRate {
            rodio::SampleRate::new(48_000).unwrap()
        }
        fn total_duration(&self) -> Option<Duration> {
            None
        }
    }

    /// Needs a device that takes samples in real time (a null sink will do):
    /// `cargo test -p burrata-engine -- --ignored a_stopped_stream`.
    #[test]
    #[ignore = "needs an output device"]
    fn a_stopped_stream_takes_nothing_and_goes_on_where_it_was() {
        let stream = OutputStream::open(None, |error| panic!("{error}")).unwrap();
        let taken = Arc::new(AtomicU32::new(0));
        stream.mixer().add(Counted(taken.clone()));
        std::thread::sleep(Duration::from_millis(500));
        stream.pause().unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let stopped = taken.load(Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(taken.load(Ordering::Relaxed), stopped);
        stream.play().unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert!(taken.load(Ordering::Relaxed) > stopped);
    }

    #[test]
    fn the_default_buffer_stays_the_one_rodio_asked_for() {
        assert_eq!(super::nearest_power_of_two(44_100 / 20), 2_048);
        assert_eq!(super::nearest_power_of_two(48_000 / 20), 2_048);
        assert_eq!(super::nearest_power_of_two(96_000 / 20), 4_096);
        assert_eq!(super::nearest_power_of_two(1), 1);
    }
}
