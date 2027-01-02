//! Native desktop audio output. The device stream is created and controlled on one
//! dedicated thread because CPAL streams are intentionally not `Send` on all hosts.

pub use crate::native_storage_fault as storage_fault;
use crate::output_stream::OutputStream;
use crate::{
    audible_clock, decoder_worker, native_crossfade, native_http,
    native_resample as continuous_resample,
    opened_format::{FfmpegLog, HeadReader, OpenedFormat},
    output_progress,
};

use burrata_core::playback_policy::{
    chapter_ended_early, recording_ended_early, INCOMPLETE_HTTP_AUDIO,
};
use rodio::{DeviceSinkBuilder, Player, Source};
use std::num::{NonZeroU16, NonZeroU32};
use std::{
    collections::VecDeque,
    fs::File,
    io::{BufReader, Read},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering},
        mpsc as std_mpsc, Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tokio::sync::mpsc::UnboundedSender;

pub use burrata_core::audio_source::{
    AudioSource, AudioSourceDecodePolicy, AudioSourceDecoderHint, CencDecryptionKey,
    EncryptedMp4Audio,
};

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartupReserveDiagnostics {
    pub target_samples: usize,
    pub released_samples: usize,
    pub short_clean_eof: bool,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum StartupReservePolicy {
    Disabled,
    DecodedTwoSeconds,
}
fn configured_startup_reserve_policy() -> StartupReservePolicy {
    // Tests inject policy per source, never mutate global process configuration.
    #[cfg(any(test, feature = "test-support"))]
    {
        StartupReservePolicy::Disabled
    }
    #[cfg(not(any(test, feature = "test-support")))]
    {
        static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *ENABLED.get_or_init(|| {
            std::env::var("BURRATA_EXPERIMENTAL_FINITE_PCM_STARTUP_RESERVE")
                .is_ok_and(|value| value == "1")
        }) {
            StartupReservePolicy::DecodedTwoSeconds
        } else {
            StartupReservePolicy::Disabled
        }
    }
}
fn startup_reserve_target(
    source: &AudioSource,
    position: f64,
    end: Option<f64>,
    paused: bool,
    rate: u32,
    channels: u16,
    policy: StartupReservePolicy,
) -> Option<usize> {
    if policy != StartupReservePolicy::DecodedTwoSeconds
        || paused
        || position != 0.
        || end.is_some()
        || !(source.input.starts_with("https://") || source.input.starts_with("http://"))
        || !source
            .decoder_hint
            .as_ref()
            .and_then(|hint| hint.duration_seconds)
            .is_some_and(|seconds| seconds.is_finite() && seconds > 0.)
    {
        return None;
    }
    let samples = (rate as usize)
        .checked_mul(channels as usize)?
        .checked_mul(2)?;
    // Pilot allocation bound, derived from real output format; never silently shorten2s.
    (samples > 0 && samples.checked_mul(std::mem::size_of::<f32>())? <= 2 * 1024 * 1024)
        .then_some(samples)
}
struct StartupPcmReserve {
    target: usize,
    samples: usize,
    blocks: VecDeque<Vec<f32>>,
    ready: bool,
    short_clean_eof: bool,
}
enum ReserveFill {
    Waiting,
    Ready,
    Failed,
}
impl StartupPcmReserve {
    fn new(target: usize) -> Self {
        Self {
            target,
            samples: 0,
            blocks: VecDeque::with_capacity(target.div_ceil(4096) + 1),
            ready: false,
            short_clean_eof: false,
        }
    }
    fn fill(&mut self, rx: &std_mpsc::Receiver<Vec<f32>>, failed: &AtomicBool) -> ReserveFill {
        if failed.load(Ordering::Acquire) {
            return ReserveFill::Failed;
        }
        for _ in 0..4 {
            if self.samples >= self.target {
                break;
            }
            match rx.try_recv() {
                Ok(block) => {
                    self.samples += block.len();
                    self.blocks.push_back(block);
                }
                Err(std_mpsc::TryRecvError::Empty) => break,
                Err(std_mpsc::TryRecvError::Disconnected) => {
                    if failed.load(Ordering::Acquire) || self.samples == 0 {
                        return ReserveFill::Failed;
                    }
                    self.short_clean_eof = self.samples < self.target;
                    self.ready = true;
                    return ReserveFill::Ready;
                }
            }
        }
        if failed.load(Ordering::Acquire) {
            return ReserveFill::Failed;
        }
        self.ready = self.samples >= self.target;
        if self.ready {
            ReserveFill::Ready
        } else {
            ReserveFill::Waiting
        }
    }
}
// Keep the channel connected until completion/failure accounting is published.
// Struct fields drop after this destructor, so EOF cannot race the finished flag.
struct DecodeProducerCompletion {
    session: Arc<DecoderSession>,
    failed: Arc<AtomicBool>,
    _sender: std_mpsc::SyncSender<Vec<f32>>,
}
impl Drop for DecodeProducerCompletion {
    fn drop(&mut self) {
        if thread::panicking() {
            self.failed.store(true, Ordering::Release);
        }
        self.session
            .decode_thread_finished
            .store(true, Ordering::Release);
    }
}

// A pilot consumer must not mistake sender-drop-before-error-publication for cleanEOF.
struct ReserveProducerCompletion {
    _sender: std_mpsc::SyncSender<Vec<f32>>,
    failed: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
    events: UnboundedSender<OutputEvent>,
    generation: u64,
}
impl Drop for ReserveProducerCompletion {
    fn drop(&mut self) {
        if thread::panicking() {
            self.failed.store(true, Ordering::Release);
            if !self.cancelled.load(Ordering::Acquire) {
                let _ = self.events.send(OutputEvent::Failed {
                    generation: self.generation,
                    message: "Audio decoder stopped unexpectedly".into(),
                });
            }
        }
    }
}

/// Safe numeric and media-type facts about the active native decoder. No source URL,
/// response headers other than content metadata, or credentials are retained here.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DecoderDiagnostics {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub startup_reserve: Option<StartupReserveDiagnostics>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed_native_attempt: Option<FailedNativeAttemptDiagnostics>,
    pub decoder_kind: String,
    pub codec_hint: Option<String>,
    /// What was really opened; reported through the player's `quality`.
    #[serde(skip)]
    pub opened: Option<OpenedFormat>,
    pub content_type: Option<String>,
    pub input_content_length: Option<u64>,
    pub content_range_total: Option<u64>,
    /// Native reader accounting only. FFmpeg leaves this at zero; this is not network-byte telemetry.
    pub bytes_read: u64,
    /// Native stream progress only. FFmpeg leaves this at zero; this is not network-byte telemetry.
    pub bytes_received: u64,
    pub sample_rate: u32,
    pub channels: u16,
    pub total_duration_seconds: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reader_setup_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decoder_setup_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_decoded_block_ms: Option<u64>,
    pub reader_reused: bool,
    pub decoder_reused: bool,
}

/// Accounting retained when the native reader/decoder falls back to FFmpeg.
/// Range progress is a high-water mark, not network bytes transferred.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FailedNativeAttemptDiagnostics {
    pub reason: FailedNativeAttemptReason,
    pub duration_ms: u64,
    pub reader_setup_ms: Option<u64>,
    pub native_decoder_setup_ms: Option<u64>,
    pub reader_bytes_read: u64,
    pub downloaded_range_end: u64,
}

#[derive(Debug, Clone, Copy, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FailedNativeAttemptReason {
    DecoderSetup,
    Seek,
    Decode,
}

#[derive(Debug)]
pub struct FirstPcmGate {
    pub generation: u64,
    pub deadline: Instant,
    pub boundary_claimed: Arc<AtomicBool>,
}

/// A single queued voice has two contenders. The command path can
/// withdraw it until the mixer commits to an overlap or a gapless handoff.
/// ClearPreload alone is asynchronous and can arrive after the first frame.
/// A voice entering an overlap also passes through activate(), so repeated
/// claims by the same side are idempotent.
#[derive(Clone, Debug, Default)]
pub struct PreloadHandoff(Arc<AtomicU8>);

impl PreloadHandoff {
    const QUEUED: u8 = 0;
    const ACTIVE: u8 = 1;
    const WITHDRAWN: u8 = 2;

    fn claim(&self, side: u8) -> bool {
        match self
            .0
            .compare_exchange(Self::QUEUED, side, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => true,
            Err(winner) => winner == side,
        }
    }

    pub(crate) fn withdraw(&self) -> bool {
        self.claim(Self::WITHDRAWN)
    }

    fn activate(&self) -> bool {
        self.claim(Self::ACTIVE)
    }
}

#[derive(Debug)]
pub enum OutputCommand {
    /// Fade what is sounding to silence and then pause it. Answered with
    /// `OutputEvent::FadeEnded`.
    FadePause {
        generation: u64,
        milliseconds: u32,
    },
    /// Bring a fading song back.
    CancelFade,
    Calibrate {
        generation: u64,
        lifetime: std::sync::Weak<()>,
        onset: Arc<std::sync::OnceLock<Instant>>,
        level: f32,
    },
    Load {
        generation: u64,
        /// Absolute deadline for this request's first audio. Reader setup must
        /// consume the remaining startup budget rather than starting a new one.
        startup_deadline: Instant,
        allow_startup_reserve: bool,
        source: AudioSource,
        position: f64,
        end: Option<f64>,
    },
    /// Same as `Load`, with a validated resource-specific gain already known
    /// before the first PCM sample is handed to the device.
    LoadWithNormalization {
        generation: u64,
        startup_deadline: Instant,
        allow_startup_reserve: bool,
        source: AudioSource,
        position: f64,
        end: Option<f64>,
        initial_gain_db: f32,
    },
    /// Native route plan resolved against the opened device before the PCM
    /// queue is constructed. Legacy scalar commands remain available.
    LoadWithNormalizationPlan {
        generation: u64,
        startup_deadline: Instant,
        first_pcm_gate: Option<FirstPcmGate>,
        allow_startup_reserve: bool,
        source: AudioSource,
        position: f64,
        end: Option<f64>,
        plan: crate::loudness_manager::NativeNormalizationGainPlan,
    },
    Preload {
        generation: u64,
        next_generation: u64,
        source: AudioSource,
        position: f64,
        end: Option<f64>,
    },
    /// Same as `Preload`, with a source-specific gain for gapless activation.
    PreloadWithNormalization {
        generation: u64,
        next_generation: u64,
        source: AudioSource,
        position: f64,
        end: Option<f64>,
        initial_gain_db: f32,
    },
    PreloadWithNormalizationPlan {
        handoff: PreloadHandoff,
        generation: u64,
        next_generation: u64,
        source: AudioSource,
        position: f64,
        end: Option<f64>,
        plan: crate::loudness_manager::NativeNormalizationGainPlan,
        crossfade_seconds: Option<u8>,
    },
    FadeToPreload {
        generation: u64,
        next_generation: u64,
        seconds: u8,
        claimed: Arc<AtomicBool>,
    },
    ClearPreload {
        generation: u64,
    },
    Pause,
    Resume,
    Stop,
    Seek {
        generation: u64,
        position: f64,
    },
    Volume(f32),
    NormalizationGain {
        generation: u64,
        gain_db: f32,
        ramp_ms: u16,
    },
    NormalizationGainPlan {
        queued_only: bool,
        generation: u64,
        plan: crate::loudness_manager::NativeNormalizationGainPlan,
        ramp_ms: u16,
    },
    Shutdown,
}

// Collected only on actual PCM-queue starvation; contains no source paths/URLs.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BufferingDiagnostics {
    pub reader_observed: bool,
    pub network_reader: bool,
    pub bytes_read: u64,
    pub downloaded_range_end: u64,
    pub download_progress_age_ms: Option<u64>,
    pub read_in_flight_ms: Option<u64>,
    pub max_read_ms: u64,
    pub seek_in_flight_ms: Option<u64>,
    pub max_seek_ms: u64,
    pub pcm_produced_samples: u64,
    pub pcm_consumed_samples: u64,
    pub synthetic_silence_samples: u64,
}
struct StreamRuntimeStats {
    paused: AtomicBool,
    origin: Instant,
    reader_observed: AtomicBool,
    network_reader: AtomicBool,
    bytes_read: AtomicU64,
    downloaded_range_end: AtomicU64,
    last_progress: AtomicU64,
    read_started: AtomicU64,
    max_read_ms: AtomicU64,
    seek_started: AtomicU64,
    max_seek_ms: AtomicU64,
    pcm_produced_samples: AtomicU64,
    synthetic_silence_samples: AtomicU64,
}
impl Default for StreamRuntimeStats {
    fn default() -> Self {
        Self {
            paused: AtomicBool::new(false),
            origin: Instant::now(),
            reader_observed: AtomicBool::new(false),
            network_reader: AtomicBool::new(false),
            bytes_read: AtomicU64::new(0),
            downloaded_range_end: AtomicU64::new(0),
            last_progress: AtomicU64::new(0),
            read_started: AtomicU64::new(0),
            max_read_ms: AtomicU64::new(0),
            seek_started: AtomicU64::new(0),
            max_seek_ms: AtomicU64::new(0),
            pcm_produced_samples: AtomicU64::new(0),
            synthetic_silence_samples: AtomicU64::new(0),
        }
    }
}
impl StreamRuntimeStats {
    fn playback_reserve(
        self: &Arc<Self>,
        generation: u64,
        active: Arc<AtomicU64>,
        consumed: Arc<AtomicU64>,
        stalled: Arc<AtomicBool>,
        samples_per_second: u64,
    ) -> crate::stream_ahead::Reserve {
        let stats = self.clone();
        Arc::new(move || {
            let current = active.load(Ordering::Acquire) == generation;
            let produced = stats.pcm_produced_samples.load(Ordering::Relaxed);
            let played = consumed.load(Ordering::Relaxed);
            let ms = if current
                && played > 0
                && !stats.paused.load(Ordering::Relaxed)
                && !stalled.load(Ordering::Relaxed)
            {
                produced.saturating_sub(played).saturating_mul(1000) / samples_per_second.max(1)
            } else {
                0
            };
            (
                ms,
                stats.synthetic_silence_samples.load(Ordering::Relaxed),
                crate::output_buffer::underrun_count(),
            )
        })
    }

    fn ms(&self) -> u64 {
        self.origin.elapsed().as_millis().min(u64::MAX as u128 - 1) as u64
    }
    fn snapshot(&self, consumed: u64) -> BufferingDiagnostics {
        let now = self.ms();
        let age = |value: u64| (value != 0).then(|| now.saturating_sub(value - 1));
        BufferingDiagnostics {
            reader_observed: self.reader_observed.load(Ordering::Relaxed),
            network_reader: self.network_reader.load(Ordering::Relaxed),
            bytes_read: self.bytes_read.load(Ordering::Relaxed),
            downloaded_range_end: self.downloaded_range_end.load(Ordering::Relaxed),
            download_progress_age_ms: age(self.last_progress.load(Ordering::Relaxed)),
            read_in_flight_ms: age(self.read_started.load(Ordering::Relaxed)),
            max_read_ms: self.max_read_ms.load(Ordering::Relaxed),
            seek_in_flight_ms: age(self.seek_started.load(Ordering::Relaxed)),
            max_seek_ms: self.max_seek_ms.load(Ordering::Relaxed),
            pcm_produced_samples: self.pcm_produced_samples.load(Ordering::Relaxed),
            pcm_consumed_samples: consumed,
            synthetic_silence_samples: self.synthetic_silence_samples.load(Ordering::Relaxed),
        }
    }
}
struct TimedStreamReader<T> {
    inner: T,
    stats: Arc<StreamRuntimeStats>,
}
impl<T: Read> Read for TimedStreamReader<T> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        self.stats.reader_observed.store(true, Ordering::Relaxed);
        let started = self.stats.ms();
        self.stats
            .read_started
            .store(started + 1, Ordering::Relaxed);
        let result = self.inner.read(buffer);
        self.stats
            .max_read_ms
            .fetch_max(self.stats.ms().saturating_sub(started), Ordering::Relaxed);
        self.stats.read_started.store(0, Ordering::Relaxed);
        if let Ok(bytes) = &result {
            self.stats
                .bytes_read
                .fetch_add(*bytes as u64, Ordering::Relaxed);
        }
        result
    }
}
impl<T: std::io::Seek> std::io::Seek for TimedStreamReader<T> {
    fn seek(&mut self, position: std::io::SeekFrom) -> std::io::Result<u64> {
        let started = self.stats.ms();
        self.stats
            .seek_started
            .store(started + 1, Ordering::Relaxed);
        let result = self.inner.seek(position);
        self.stats
            .max_seek_ms
            .fetch_max(self.stats.ms().saturating_sub(started), Ordering::Relaxed);
        self.stats.seek_started.store(0, Ordering::Relaxed);
        result
    }
}

#[derive(Debug, Clone)]
pub enum OutputEvent {
    ProgressReady,
    /// A fade reached silence and the output paused. A song that runs out
    /// first reports `Ended` instead.
    FadeEnded {
        generation: u64,
    },
    // Diagnostic evidence only; never advances the queue.
    GaplessCompleted {
        from_generation: u64,
        to_generation: u64,
        position: f64,
    },
    CrossfadeStarted {
        from_generation: u64,
        to_generation: u64,
    },
    CrossfadeProgress {
        from_generation: u64,
        to_generation: u64,
        progress: f64,
    },
    NormalizationSelected {
        generation: u64,
        output_channels: u16,
        status: crate::loudness_manager::LoudnessStatus,
    },
    Started {
        generation: u64,
        first_pcm_at: Option<Instant>,
        duration: Option<f64>,
        sample_rate: u32,
        channels: u16,
        decoder: Option<DecoderDiagnostics>,
    },
    Position {
        generation: u64,
        seconds: f64,
    },
    Buffering {
        generation: u64,
        diagnostics: Option<BufferingDiagnostics>,
    },
    Ended {
        generation: u64,
    },
    StartupDeadlineElapsed {
        generation: u64,
    },
    LocalStorageFailed {
        generation: u64,
        fault: storage_fault::Fault,
    },
    Failed {
        generation: u64,
        message: String,
    },
    DeviceLost {
        generation: u64,
        position: f64,
        reason: String,
    },
    Interrupted {
        generation: u64,
    },
}

// Keep only clock inputs, never the player or decoder. Progress notifications
// can sit behind a command, so read again at delivery and for explicit polls.
struct LivePosition {
    generation: Arc<AtomicU64>,
    clock: Arc<audible_clock::Clock>,
    samples: Arc<AtomicU64>,
    per_second: f64,
}

#[derive(Default)]
struct Progress {
    latest: output_progress::LatestProgress,
    live: std::sync::Mutex<Option<LivePosition>>,
}

impl Progress {
    fn take(&self) -> Option<(u64, f64)> {
        let (generation, sent) = self.latest.take()?;
        Some((generation, self.read(generation).unwrap_or(sent)))
    }

    fn read(&self, generation: u64) -> Option<f64> {
        let guard = self.live.lock().unwrap_or_else(|e| e.into_inner());
        let live = guard.as_ref()?;
        if live.generation.load(Ordering::Acquire) != generation {
            return None;
        }
        let position = live
            .clock
            .read(Instant::now(), &live.samples, live.per_second);
        (live.generation.load(Ordering::Acquire) == generation).then_some(position)
    }
}

#[derive(Default)]
struct ProgressCadence {
    state: Option<(u64, bool, bool, bool)>,
    sent: Option<Instant>,
    empty_since: Option<Instant>,
}

impl ProgressCadence {
    fn wait(&self) -> Duration {
        let tick = Duration::from_millis(40);
        match (self.state, self.sent) {
            (Some((_, _, _, true)), Some(last)) => {
                tick.min(Duration::from_millis(250).saturating_sub(last.elapsed()))
            }
            _ => tick,
        }
    }

    fn due(
        &mut self,
        now: Instant,
        generation: u64,
        paused: bool,
        buffering: bool,
        advancing: bool,
    ) -> bool {
        let state = (generation, paused, buffering, advancing);
        if self.state.is_some_and(|previous| previous.0 != generation) {
            self.empty_since = None;
        }
        let changed = self.state.replace(state) != Some(state);
        if changed
            || (advancing
                && self
                    .sent
                    .is_none_or(|last| now.duration_since(last) >= Duration::from_millis(250)))
        {
            self.sent = Some(now);
            true
        } else {
            false
        }
    }

    fn waiting_for_tail(&mut self, now: Instant, empty: bool, drained: bool) -> bool {
        if !empty || drained {
            self.empty_since = None;
            return false;
        }
        now.duration_since(*self.empty_since.get_or_insert(now)) < Duration::from_millis(1500)
    }
}

/// A paused song keeps its decoder and place, but after this long the device
/// stream stops too: nothing to render, and the sound device may sleep.
const PAUSED_RELEASE: Duration = Duration::from_secs(10);

#[derive(Default)]
struct DeviceRest {
    paused_since: Option<Instant>,
    released: bool,
}

impl DeviceRest {
    /// True once, when the stream has been idle long enough to stop.
    fn due(&mut self, now: Instant, idle: bool) -> bool {
        if !idle {
            self.paused_since = None;
            return false;
        }
        if self.released
            || now.duration_since(*self.paused_since.get_or_insert(now)) < PAUSED_RELEASE
        {
            return false;
        }
        self.released = true;
        true
    }

    /// A command that may need the device: true when it must be started again.
    fn wake(&mut self) -> bool {
        self.paused_since = None;
        std::mem::take(&mut self.released)
    }
}

pub struct NativeOutput {
    progress: Arc<Progress>,
    tx: std_mpsc::Sender<OutputCommand>,
    worker: Option<JoinHandle<()>>,
    tap: Arc<crate::pcm_tap::PcmTap>,
}

/// Opt a dedicated integration-test process into a command sink. Never
/// probe the system device or forward playback to the native worker.
#[cfg(feature = "test-isolation")]
static NULL_OUTPUT: AtomicBool = AtomicBool::new(false);

#[cfg(feature = "test-isolation")]
pub fn use_null_output_for_tests() {
    NULL_OUTPUT.store(true, Ordering::SeqCst);
}

/// Whether the host has a default audio output device (hosts without one,
/// such as CI runners, cannot play; the engine then fails to open its sink).
/// Whether a default output stream can actually be opened. The probe opens (and
/// drops) a real stream on its own short-lived thread so platform audio state
/// (WASAPI/COM on Windows runners without a device) never lives on, or is torn
/// down with, a caller's runtime thread. The answer is cached per process.
pub fn output_device_available() -> bool {
    #[cfg(feature = "test-isolation")]
    if NULL_OUTPUT.load(Ordering::SeqCst) {
        return true;
    }
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        thread::Builder::new()
            .name("burrata-output-probe".into())
            .spawn(|| DeviceSinkBuilder::from_default_device().is_ok())
            .ok()
            .and_then(|probe| probe.join().ok())
            .unwrap_or(false)
    })
}

impl NativeOutput {
    pub fn new(events: UnboundedSender<OutputEvent>) -> Result<Self, String> {
        let (tx, rx) = std_mpsc::channel();
        #[cfg(test)]
        crate::install_test_runtime();
        let tap = crate::pcm_tap::PcmTap::new();
        let worker_tap = tap.clone();
        let progress = Arc::new(Progress::default());
        let worker_progress = progress.clone();
        let worker = thread::Builder::new()
            .name("burrata-audio-output".into())
            .spawn(move || run_worker(rx, events, worker_tap, worker_progress))
            .map_err(|e| format!("could not start audio output thread: {e}"))?;
        Ok(Self {
            progress,
            tx,
            worker: Some(worker),
            tap,
        })
    }

    pub fn tap(&self) -> Arc<crate::pcm_tap::PcmTap> {
        self.tap.clone()
    }
    pub fn take_latest_progress(&self) -> Option<(u64, f64)> {
        self.progress.take()
    }

    pub(crate) fn current_position(&self, generation: u64) -> Option<f64> {
        self.progress.read(generation)
    }

    pub fn send(&self, command: OutputCommand) -> Result<(), String> {
        #[cfg(feature = "test-isolation")]
        if NULL_OUTPUT.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.tx
            .send(command)
            .map_err(|_| "native audio output has stopped".to_owned())
    }

    /// Change normalization for the active generation without stopping or
    /// rebuilding its decoder.
    pub fn set_normalization_gain(
        &self,
        generation: u64,
        gain_db: f32,
        ramp_ms: u16,
    ) -> Result<(), String> {
        self.send(OutputCommand::NormalizationGain {
            generation,
            gain_db,
            ramp_ms,
        })
    }
}

impl Drop for NativeOutput {
    fn drop(&mut self) {
        let _ = self.tx.send(OutputCommand::Shutdown);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

type RodioDecoder = rodio::Decoder<BufReader<Box<dyn ReadSeekSend>>>;

pub(crate) enum NativeDecoder {
    Rodio(RodioDecoder),
    #[cfg(feature = "experimental-opus")]
    Opus(crate::opus_experiment::OpusSource),
}

impl NativeDecoder {
    pub(crate) fn failure_handle(&self) -> Option<Arc<std::sync::Mutex<Option<String>>>> {
        match self {
            Self::Rodio(_) => None,
            #[cfg(feature = "experimental-opus")]
            Self::Opus(source) => Some(source.failure_handle()),
        }
    }
}

impl Iterator for NativeDecoder {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Rodio(decoder) => decoder.next(),
            #[cfg(feature = "experimental-opus")]
            Self::Opus(decoder) => decoder.next(),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Self::Rodio(decoder) => decoder.size_hint(),
            #[cfg(feature = "experimental-opus")]
            Self::Opus(decoder) => decoder.size_hint(),
        }
    }
}

impl Source for NativeDecoder {
    fn current_span_len(&self) -> Option<usize> {
        match self {
            Self::Rodio(decoder) => decoder.current_span_len(),
            #[cfg(feature = "experimental-opus")]
            Self::Opus(decoder) => decoder.current_span_len(),
        }
    }

    fn channels(&self) -> NonZeroU16 {
        match self {
            Self::Rodio(decoder) => decoder.channels(),
            #[cfg(feature = "experimental-opus")]
            Self::Opus(decoder) => decoder.channels(),
        }
    }

    fn sample_rate(&self) -> NonZeroU32 {
        match self {
            Self::Rodio(decoder) => decoder.sample_rate(),
            #[cfg(feature = "experimental-opus")]
            Self::Opus(decoder) => decoder.sample_rate(),
        }
    }

    fn total_duration(&self) -> Option<Duration> {
        match self {
            Self::Rodio(decoder) => decoder.total_duration(),
            #[cfg(feature = "experimental-opus")]
            Self::Opus(decoder) => decoder.total_duration(),
        }
    }

    fn try_seek(&mut self, position: Duration) -> Result<(), rodio::source::SeekError> {
        match self {
            Self::Rodio(decoder) => decoder.try_seek(position),
            #[cfg(feature = "experimental-opus")]
            Self::Opus(decoder) => decoder.try_seek(position),
        }
    }
}

// Activation and initial buffering may arrive in either order. Never spawn
// from the mixer callback, or count preload time against the refill deadline.
#[derive(Default)]
struct AheadActivation {
    active: bool,
    pending: Option<Box<dyn FnOnce() + Send>>,
}
impl AheadActivation {
    fn update(
        &mut self,
        start: Option<Box<dyn FnOnce() + Send>>,
    ) -> Option<Box<dyn FnOnce() + Send>> {
        if let Some(start) = start {
            self.pending = Some(start);
        } else {
            self.active = true;
        }
        if self.active {
            self.pending.take()
        } else {
            None
        }
    }
}

/// One track's decoder and downloaded ranges survive output-queue replacement.
/// Only the decode worker takes `decoder`; the audio callback never locks it.
#[derive(Default)]
pub struct DecoderSession {
    preload_handoff: Option<PreloadHandoff>,
    #[cfg(test)]
    ahead_fixture: std::sync::OnceLock<PathBuf>,
    prefix_start: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
    ahead_activation: std::sync::Mutex<AheadActivation>,
    // A seek reuses the decoder session but replaces the output queue and
    // its consumption counter. Bind the reserve to each new queue.
    ahead: std::sync::Mutex<
        Option<(
            std::sync::Weak<crate::stream_ahead::Job>,
            crate::stream_ahead::Reserve,
        )>,
    >,
    decode_thread_finished: AtomicBool,
    #[cfg(any(test, feature = "test-support"))]
    force_legacy_opus_probe: AtomicBool,
    #[cfg(any(test, feature = "test-support"))]
    force_loopback_opus_ffmpeg: AtomicBool,
    stream_stats: Arc<StreamRuntimeStats>,
    storage_faults: storage_fault::Faults,
    decoder: std::sync::Mutex<Option<NativeDecoder>>,
    http_download: std::sync::Mutex<Option<stream_download::StreamHandle>>,
    cached_diagnostics: std::sync::Mutex<Option<DecoderDiagnostics>>,
    active_cancel: std::sync::Mutex<std::sync::Weak<AtomicBool>>,
    cancel_download: std::sync::Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    startup_deadline: std::sync::Mutex<Option<Instant>>,
    first_pcm_gate: std::sync::OnceLock<FirstPcmGate>,
    // A queued decoder may fail before its occurrence becomes active. The
    // output worker, never the mixer callback, delivers this retained failure.
    retained_failure: std::sync::Mutex<Option<String>>,
    /// See `opened_format::LosslessOnly`.
    lossless_only: AtomicBool,
}
impl DecoderSession {
    /// Why this playback may not start with what the decoder opened.
    fn refused_format(&self, opened: Option<&OpenedFormat>) -> Option<String> {
        if !self.lossless_only.load(Ordering::Acquire) {
            return None;
        }
        opened
            .filter(|format| format.lossy())
            .map(|format| burrata_providers::playback_sources::lower_quality_refusal(&format.codec))
    }

    fn schedule_ahead(&self, start: Option<Box<dyn FnOnce() + Send>>) {
        let ready = self
            .ahead_activation
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .update(start);
        if let Some(start) = ready {
            start();
        }
    }

    fn first_pcm_gate(&self, generation: u64) -> Option<&FirstPcmGate> {
        self.first_pcm_gate
            .get()
            .filter(|gate| gate.generation == generation)
    }

    fn http_download_failed(&self) -> bool {
        self.http_download
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(stream_download::StreamHandle::is_failed)
    }

    pub fn bind(&self, cancel: &Arc<AtomicBool>) {
        *self.active_cancel.lock().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(cancel);
    }
    fn lock_decoder(
        &self,
        cancelled: &AtomicBool,
    ) -> Result<std::sync::MutexGuard<'_, Option<NativeDecoder>>, String> {
        let started = Instant::now();
        let mut invalidated = false;
        loop {
            if cancelled.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            match self.decoder.try_lock() {
                Ok(mut decoder) => {
                    if invalidated {
                        *decoder = None;
                    }
                    return Ok(decoder);
                }
                Err(std::sync::TryLockError::Poisoned(error)) => return Ok(error.into_inner()),
                Err(std::sync::TryLockError::WouldBlock) => {
                    // A retired decoder may still be blocked waiting on HTTP bytes.
                    // Stop that download rather than making the new seek wait for its timeout.
                    if !invalidated && started.elapsed() >= Duration::from_millis(100) {
                        if let Some(cancel) = self
                            .cancel_download
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .as_ref()
                        {
                            cancel();
                        }
                        invalidated = true;
                    }
                    thread::sleep(Duration::from_millis(2));
                }
            }
        }
    }
    pub(crate) fn paused(&self) -> bool {
        self.stream_stats.paused.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn set_paused(&self, paused: bool) {
        self.stream_stats.paused.store(paused, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn set_ahead_reserve(&self, reserve: crate::stream_ahead::Reserve) {
        *self.ahead.lock().unwrap() = Some((std::sync::Weak::new(), reserve));
    }

    pub(crate) fn ahead_reserve(&self) -> Option<(u64, u64, u64)> {
        let reserve = self.ahead.lock().ok()?.as_ref()?.1.clone();
        Some(reserve())
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.active_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .upgrade()
            .is_none_or(|cancel| cancel.load(Ordering::Relaxed))
    }

    pub fn set_startup_deadline(&self, deadline: Option<Instant>) {
        *self
            .startup_deadline
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = deadline;
    }

    fn startup_deadline(&self) -> Option<Instant> {
        *self
            .startup_deadline
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }
}

fn register_download_cancellation<F, D>(
    runtime: &tokio::runtime::Runtime,
    session: &Arc<DecoderSession>,
    cancel_download: F,
    download_finished: D,
) where
    F: Fn() + Send + Sync + 'static,
    D: Fn() -> bool + Send + Sync + 'static,
{
    let cancel_download: Arc<dyn Fn() + Send + Sync> = Arc::new(cancel_download);
    *session
        .cancel_download
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = {
        let cancel_download = cancel_download.clone();
        Some(Box::new(move || cancel_download()))
    };
    let weak_session = Arc::downgrade(session);
    let cancel_worker = cancel_download.clone();
    let download_finished = Arc::new(download_finished);
    runtime.spawn(async move {
        loop {
            if download_finished() {
                break;
            }
            if weak_session
                .upgrade()
                .is_none_or(|session| session.cancelled())
            {
                cancel_worker();
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
}

async fn wait_for_decode_cancel(cancelled: Arc<AtomicBool>) {
    while !cancelled.load(Ordering::Relaxed) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Await the initial HTTP stream handshake under the playback request's
/// absolute deadline and the decoder's cancellation flag. Dropping this future
/// cancels reqwest/stream-download setup before a reader cancellation token
/// exists.
fn await_remote_reader_setup<T, F>(
    runtime: &tokio::runtime::Runtime,
    cancelled: Arc<AtomicBool>,
    deadline: Option<Instant>,
    setup: F,
) -> Result<T, String>
where
    F: std::future::Future<Output = Result<T, String>>,
{
    runtime.block_on(async move {
        let setup = async move {
            if let Some(deadline) = deadline {
                tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), setup)
                    .await
                    .map_err(|_| {
                        "Audio reader setup exceeded the playback startup deadline".to_owned()
                    })?
            } else {
                setup.await
            }
        };
        tokio::select! {
            biased;
            _ = wait_for_decode_cancel(cancelled) => Err("Cancelled".into()),
            result = setup => result,
        }
    })
}

fn network_runtime() -> Result<&'static tokio::runtime::Runtime, String> {
    static RUNTIME: std::sync::OnceLock<Result<tokio::runtime::Runtime, String>> =
        std::sync::OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .thread_name("burrata-stream-io")
                .build()
                .map_err(|e| e.to_string())
        })
        .as_ref()
        .map_err(Clone::clone)
}

struct Playback {
    decoder_session: Arc<DecoderSession>,
    generation: u64,
    player: Player,
    fade: Arc<crate::pause_fade::Fade>,
    /// The generation whose fade out is running.
    fading: Option<u64>,
    samples: Arc<AtomicU64>,
    sample_rate: Arc<std::sync::atomic::AtomicU32>,
    channels: Arc<std::sync::atomic::AtomicU32>,
    source: AudioSource,
    end: Option<f64>,
    position: f64,
    cancel: Arc<AtomicBool>,
    decode_failed: Arc<AtomicBool>,
    active_generation: Arc<AtomicU64>,
    activation_gate: ActivationGate,
    clock: Arc<audible_clock::Clock>,
    preload_cancel: Option<Arc<AtomicBool>>,
    activation_rx: std_mpsc::Receiver<Activation>,
    activation_tx: std_mpsc::Sender<Activation>,
    buffering: Arc<AtomicBool>,
    buffering_reported: bool,
    source_duration: Option<f64>,
    decoder_diagnostics: Option<DecoderDiagnostics>,
    source_sample_rate: u32,
    source_channels: u16,
    live_metadata: Option<ActiveMetadata>,
    normalization_gain_target: Arc<AtomicU32>,
    normalization_ramp_ms: Arc<AtomicU32>,
    normalization_plan: Option<crate::loudness_manager::NativeNormalizationGainPlan>,
    preload_normalization: Arc<std::sync::Mutex<Option<QueuedNormalizationControl>>>,
    crossfade_queued: Arc<std::sync::Mutex<Option<QueuedCrossfade>>>,
    queued_successor_generation: Arc<AtomicU64>,
    crossfade_available: Arc<AtomicBool>,
    crossfade_in_progress: Arc<AtomicBool>,
    paused: bool,
}

impl Playback {
    fn can_update_preload(&self, generation: u64) -> bool {
        self.generation != generation
            && self.active_generation.load(Ordering::Acquire) != generation
            && !self.crossfade_in_progress.load(Ordering::Acquire)
            && self.queued_successor_generation.load(Ordering::Acquire) == generation
    }
}

#[derive(Clone)]
struct QueuedNormalizationControl {
    generation: u64,
    output_channels: u16,
    normalization_gain_target: Arc<AtomicU32>,
    normalization_ramp_ms: Arc<AtomicU32>,
    normalization_plan:
        Arc<std::sync::Mutex<Option<crate::loudness_manager::NativeNormalizationGainPlan>>>,
}

fn take_queued_plan_for_activation(
    control_slot: &mut Option<QueuedNormalizationControl>,
    generation: u64,
    fallback: Option<crate::loudness_manager::NativeNormalizationGainPlan>,
) -> Option<crate::loudness_manager::NativeNormalizationGainPlan> {
    let matches = control_slot
        .as_ref()
        .is_some_and(|control| control.generation == generation);
    let latest = control_slot
        .as_ref()
        .filter(|control| control.generation == generation)
        .and_then(|control| {
            control
                .normalization_plan
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone()
        });
    if matches {
        control_slot.take();
    }
    latest.or(fallback)
}

// Linear gains are positive. Mark activation in the same atomic word so
// queued-only writes and the first sample have a single ordering point.
const GAIN_ACTIVE: u32 = 1 << 31;

fn update_queued_normalization(
    control: &QueuedNormalizationControl,
    generation: u64,
    plan: &crate::loudness_manager::NativeNormalizationGainPlan,
    ramp_ms: u16,
    queued_only: bool,
) -> Option<(u16, crate::loudness_manager::LoudnessStatus)> {
    if control.generation != generation {
        return None;
    }
    let selected = if queued_only {
        let selected = plan.select(control.output_channels);
        let gain = gain_db_to_linear(selected.applied_gain_db as f32).to_bits();
        control
            .normalization_gain_target
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |bits| {
                (bits & GAIN_ACTIVE == 0).then_some(gain)
            })
            .ok()?;
        selected
    } else {
        update_normalization_gain_target(
            control.output_channels,
            &control.normalization_gain_target,
            &control.normalization_ramp_ms,
            plan,
            ramp_ms,
        )
    };
    *control
        .normalization_plan
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = Some(plan.clone());
    Some((control.output_channels, selected))
}

fn update_normalization_gain_target(
    output_channels: u16,
    normalization_gain_target: &Arc<AtomicU32>,
    normalization_ramp_ms: &Arc<AtomicU32>,
    plan: &crate::loudness_manager::NativeNormalizationGainPlan,
    ramp_ms: u16,
) -> crate::loudness_manager::LoudnessStatus {
    let selected = plan.select(output_channels);
    normalization_ramp_ms.store(ramp_ms.clamp(5, 250) as u32, Ordering::Relaxed);
    normalization_gain_target.store(
        gain_db_to_linear(selected.applied_gain_db as f32).to_bits(),
        Ordering::Release,
    );
    selected
}

fn update_reconnect_normalization_plan(
    reconnect: &mut Reconnect,
    generation: u64,
    plan: crate::loudness_manager::NativeNormalizationGainPlan,
) -> bool {
    if reconnect.generation != generation {
        return false;
    }
    reconnect.normalization_plan = Some(plan);
    true
}

struct Activation {
    decoder_session: Arc<DecoderSession>,
    generation: u64,
    source: AudioSource,
    position: f64,
    end: Option<f64>,
    cancel: Arc<AtomicBool>,
    sample_rate: u32,
    channels: u16,
    duration: Option<f64>,
    decoder_diagnostics: Option<DecoderDiagnostics>,
    decode_failed: Arc<AtomicBool>,
    buffering: Arc<AtomicBool>,
    live_metadata: ActiveMetadata,
    normalization_gain_target: Arc<AtomicU32>,
    normalization_ramp_ms: Arc<AtomicU32>,
    normalization_plan: Option<crate::loudness_manager::NativeNormalizationGainPlan>,
    replace_normalization_plan: bool,
}

/// Serializes callback-side queue activation with worker-side device-loss
/// snapshots. The mixer callback only uses `try_lock`; recovery may wait.
type ActivationGate = Arc<std::sync::Mutex<bool>>;

fn new_activation_gate() -> ActivationGate {
    Arc::new(std::sync::Mutex::new(false))
}

fn try_activation_gate(gate: &ActivationGate) -> Option<std::sync::MutexGuard<'_, bool>> {
    match gate.try_lock() {
        Ok(guard) if !*guard => Some(guard),
        Ok(_)
        | Err(std::sync::TryLockError::WouldBlock)
        | Err(std::sync::TryLockError::Poisoned(_)) => None,
    }
}

fn freeze_activation_gate(gate: &ActivationGate) -> std::sync::MutexGuard<'_, bool> {
    let mut frozen = gate.lock().unwrap_or_else(|error| error.into_inner());
    *frozen = true;
    frozen
}

struct ActiveMetadata {
    rate: Arc<std::sync::atomic::AtomicU32>,
    channels: Arc<std::sync::atomic::AtomicU32>,
    duration: Arc<AtomicU64>,
    decoder: Arc<std::sync::Mutex<Option<DecoderDiagnostics>>>,
}

struct Reconnect {
    generation: u64,
    source: AudioSource,
    position: f64,
    end: Option<f64>,
    paused: bool,
    attempts: u8,
    last_error: String,
    retry_at: Instant,
    normalization_gain_db: f32,
    normalization_plan: Option<crate::loudness_manager::NativeNormalizationGainPlan>,
}

fn reconnect_after_device_loss(current: &mut Playback, reason: String) -> Reconnect {
    // An activation either finishes publishing its complete snapshot before
    // this lock is acquired, or sees the frozen gate and cancels its queued
    // voice without publishing a new active generation.
    let gate = current.activation_gate.clone();
    let _frozen = freeze_activation_gate(&gate);
    loop {
        // The frozen gate excludes callback-side publication while the worker
        // drains completed activations and snapshots their worker state.
        while let Ok(activation) = current.activation_rx.try_recv() {
            apply_activation(current, activation);
        }
        let generation = current.active_generation.load(Ordering::Acquire);
        if generation != current.generation {
            if let Ok(activation) = current
                .activation_rx
                .recv_timeout(Duration::from_millis(10))
            {
                apply_activation(current, activation);
            }
            continue;
        }

        let source = current.source.clone();
        let end = current.end;
        // A pause that was still fading holds through the reconnect.
        let paused = current.paused || current.fading.is_some();
        let position = playback_position(current);
        let normalization_gain_db = linear_gain_to_db(f32::from_bits(
            current.normalization_gain_target.load(Ordering::Acquire) & !GAIN_ACTIVE,
        ));
        let normalization_plan = current.normalization_plan.clone();
        // An activation racing the snapshot invalidates it; retry with its full
        // worker message instead of combining fields from two generations.
        if current.active_generation.load(Ordering::Acquire) != generation {
            continue;
        }

        return Reconnect {
            generation,
            source,
            position,
            end,
            paused,
            attempts: 0,
            last_error: reason,
            retry_at: Instant::now() + reconnect_delay(0),
            normalization_gain_db,
            normalization_plan,
        };
    }
}

fn apply_seek_to_reconnect(
    reconnect: &mut Option<Reconnect>,
    generation: u64,
    position: f64,
) -> bool {
    let Some(reconnect) = reconnect.as_mut() else {
        return false;
    };
    if generation < reconnect.generation {
        return false;
    }
    reconnect.generation = generation;
    reconnect.position = position.max(0.0);
    true
}

// Only combine adjacent seeks. Preserve pause, load, stop and queue command ordering.
fn coalesce_seeks(
    mut command: Result<OutputCommand, std_mpsc::RecvTimeoutError>,
    rx: &std_mpsc::Receiver<OutputCommand>,
    pending: &mut Option<OutputCommand>,
) -> Result<OutputCommand, std_mpsc::RecvTimeoutError> {
    if matches!(&command, Ok(OutputCommand::Seek { .. })) {
        while let Ok(next) = rx.try_recv() {
            if matches!(&next, OutputCommand::Seek { .. }) {
                command = Ok(next);
            } else {
                *pending = Some(next);
                break;
            }
        }
    }
    command
}

use output_progress::OutputProgressWatch;

// Keep the music decoder in place. The service retains its transport state,
// so explicit pause/resume commands still supersede a measurement.
struct Calibration {
    signal: Player,
    lifetime: std::sync::Weak<()>,
    level: f32,
}

impl Calibration {
    fn begin(
        music: &Player,
        mixer: &rodio::mixer::Mixer,
        rate: NonZeroU32,
        lifetime: std::sync::Weak<()>,
        onset: Arc<std::sync::OnceLock<Instant>>,
        level: f32,
    ) -> Self {
        let signal = Player::connect_new(mixer);
        signal.set_volume(music.volume() * level);
        let source = rodio::buffer::SamplesBuffer::new(
            NonZeroU16::MIN,
            rate,
            crate::output_delay::calibration_signal(rate.get()),
        )
        .periodic_access(Duration::from_secs(5), move |_| {
            let _ = onset.set(audible_clock::presentation());
        });
        music.pause();
        signal.append(source);
        Self {
            signal,
            lifetime,
            level,
        }
    }
    fn finish(self, music: &Player, paused: bool) {
        self.signal.stop();
        if !paused {
            music.play();
        }
    }
}

fn run_worker(
    rx: std_mpsc::Receiver<OutputCommand>,
    events: UnboundedSender<OutputEvent>,
    tap: Arc<crate::pcm_tap::PcmTap>,
    progress: Arc<Progress>,
) {
    let mut calibration: Option<Calibration> = None;
    let mut player: Option<Playback> = None;
    let mut sink: Option<OutputStream> = None;
    let device_lost = Arc::new(AtomicBool::new(false));
    let device_error = Arc::new(std::sync::Mutex::new(None::<String>));
    let mut reconnect: Option<Reconnect> = None;
    let mut volume = 1.0f32;
    let mut cadence = ProgressCadence::default();
    let mut progress_watch = OutputProgressWatch::default();
    let mut pending = None;
    let mut idle_sink_since = None;
    let mut rest = DeviceRest::default();
    loop {
        // Keep the device warm between tracks, but don't render silence indefinitely after
        // the last voice is retired. A paused voice still owns its decoder and sink.
        let wait = if player.is_some() || reconnect.is_some() {
            idle_sink_since = None;
            Some(if rest.released {
                Duration::from_millis(500)
            } else {
                cadence.wait()
            })
        } else if sink.is_some() {
            let since = idle_sink_since.get_or_insert_with(Instant::now);
            let remaining = Duration::from_secs(2).saturating_sub(since.elapsed());
            if remaining.is_zero() {
                sink = None;
                idle_sink_since = None;
                device_lost.store(false, Ordering::Relaxed);
                device_error
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .take();
                None
            } else {
                Some(remaining)
            }
        } else {
            idle_sink_since = None;
            None
        };
        let command = pending.take().map(Ok).unwrap_or_else(|| match wait {
            Some(wait) => rx.recv_timeout(wait),
            None => rx
                .recv()
                .map_err(|_| std_mpsc::RecvTimeoutError::Disconnected),
        });
        let command = coalesce_seeks(command, &rx, &mut pending);
        // Start a rested stream before the command runs: a seek or a new voice
        // waits for the device to take samples.
        if command
            .as_ref()
            .is_ok_and(|command| !matches!(command, OutputCommand::Pause))
            && rest.wake()
        {
            if let Some(Err(error)) = sink.as_ref().map(|device| device.play()) {
                *device_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(error.to_string());
                device_lost.store(true, Ordering::Relaxed);
            }
        }
        // Preserve the unity-gain legacy commands while allowing the resolver
        // to provide a resource-specific value before first output.
        let mut initial_gain_db = 0.0_f32;
        let mut normalization_plan = None;
        let mut first_pcm_gate = None;
        let mut preload_handoff = None;
        let mut crossfade_seconds = None;
        let command = match command {
            Ok(OutputCommand::LoadWithNormalization {
                generation,
                startup_deadline,
                allow_startup_reserve,
                source,
                position,
                end,
                initial_gain_db: gain,
            }) => {
                initial_gain_db = validated_gain_db(gain);
                Ok(OutputCommand::Load {
                    generation,
                    startup_deadline,
                    allow_startup_reserve,
                    source,
                    position,
                    end,
                })
            }
            Ok(OutputCommand::LoadWithNormalizationPlan {
                generation,
                startup_deadline,
                first_pcm_gate: gate,
                allow_startup_reserve,
                source,
                position,
                end,
                plan,
            }) => {
                normalization_plan = Some(plan);
                first_pcm_gate = gate;
                Ok(OutputCommand::Load {
                    generation,
                    startup_deadline,
                    allow_startup_reserve,
                    source,
                    position,
                    end,
                })
            }
            Ok(OutputCommand::PreloadWithNormalization {
                generation,
                next_generation,
                source,
                position,
                end,
                initial_gain_db: gain,
            }) => {
                initial_gain_db = validated_gain_db(gain);
                Ok(OutputCommand::Preload {
                    generation,
                    next_generation,
                    source,
                    position,
                    end,
                })
            }
            Ok(OutputCommand::PreloadWithNormalizationPlan {
                handoff,
                generation,
                next_generation,
                source,
                position,
                end,
                plan,
                crossfade_seconds: seconds,
            }) => {
                normalization_plan = Some(plan);
                preload_handoff = Some(handoff);
                crossfade_seconds = seconds;
                Ok(OutputCommand::Preload {
                    generation,
                    next_generation,
                    source,
                    position,
                    end,
                })
            }
            other => other,
        };
        if calibration.as_ref().is_some_and(|c| {
            c.lifetime.strong_count() == 0
                || device_lost.load(Ordering::Relaxed)
                || matches!(
                    &command,
                    Ok(OutputCommand::Load { .. }
                        | OutputCommand::Stop
                        | OutputCommand::Seek { .. }
                        | OutputCommand::Resume
                        | OutputCommand::Pause
                        | OutputCommand::FadeToPreload { .. })
                )
        }) {
            if let (Some(c), Some(current)) = (calibration.take(), player.as_ref()) {
                c.finish(
                    &current.player,
                    current.paused || matches!(&command, Ok(OutputCommand::Pause)),
                );
            }
        }
        match command {
            Ok(OutputCommand::Calibrate {
                generation,
                lifetime,
                onset,
                level,
            }) => {
                if let (Some(current), Some(device)) = (player.as_ref(), sink.as_ref()) {
                    // Another round of the same measurement replaces the signal
                    // while the music stays held.
                    if calibration
                        .as_ref()
                        .is_none_or(|c| c.lifetime.ptr_eq(&lifetime))
                        && lifetime.strong_count() > 0
                        && current.active_generation.load(Ordering::Acquire) == generation
                    {
                        if let Some(previous) = calibration.take() {
                            previous.signal.stop();
                        }
                        calibration = Some(Calibration::begin(
                            &current.player,
                            device.mixer(),
                            device.sample_rate(),
                            lifetime,
                            onset,
                            level,
                        ));
                    }
                }
            }
            Ok(OutputCommand::Shutdown) => break,
            Ok(OutputCommand::LoadWithNormalization { .. })
            | Ok(OutputCommand::LoadWithNormalizationPlan { .. })
            | Ok(OutputCommand::PreloadWithNormalization { .. })
            | Ok(OutputCommand::PreloadWithNormalizationPlan { .. }) => {
                unreachable!("normalization commands are converted before worker dispatch")
            }
            Ok(OutputCommand::Load {
                generation,
                startup_deadline,
                allow_startup_reserve,
                source,
                position,
                end,
            }) => {
                reconnect = None;
                // A new generation starts with a clean buffering transition state.
                if let Some(old) = player.take() {
                    crate::stream_ahead::cancel_analysis(&old.cancel);
                    if let Some(cancel) = old.preload_cancel {
                        crate::stream_ahead::cancel_analysis(&cancel);
                    }
                    old.player.stop();
                }
                let _ = events.send(OutputEvent::Buffering {
                    generation,
                    diagnostics: None,
                });
                if sink.is_none() {
                    match open_device_sink(device_lost.clone(), device_error.clone()) {
                        Ok(device) => sink = Some(device),
                        Err(error) => {
                            let _ = events.send(OutputEvent::Failed {
                                generation,
                                message: format!("could not open audio output device: {error}"),
                            });
                            continue;
                        }
                    }
                }
                let output_rate = sink.as_ref().expect("sink opened").sample_rate().get();
                let output_channels = sink.as_ref().expect("sink opened").channel_count().get();
                if let Some(plan) = normalization_plan.as_ref() {
                    let selected = plan.select(output_channels);
                    initial_gain_db = selected.applied_gain_db as f32;
                    let _ = events.send(OutputEvent::NormalizationSelected {
                        generation,
                        output_channels,
                        status: selected,
                    });
                }
                let decoder_session = Arc::new(DecoderSession::default());
                decoder_session.set_startup_deadline(Some(startup_deadline));
                if let Some(gate) = first_pcm_gate {
                    let _ = decoder_session.first_pcm_gate.set(gate);
                }
                let mut started = start_playback_with_reserve_policy_and_gain(
                    sink.as_ref().expect("sink opened").mixer(),
                    volume,
                    generation,
                    source,
                    position,
                    end,
                    position,
                    output_rate,
                    output_channels,
                    events.clone(),
                    tap.clone(),
                    decoder_session,
                    false,
                    if allow_startup_reserve {
                        configured_startup_reserve_policy()
                    } else {
                        StartupReservePolicy::Disabled
                    },
                    initial_gain_db,
                );
                started.normalization_plan = normalization_plan;
                player = Some(started);
            }
            Ok(OutputCommand::Preload {
                generation,
                next_generation,
                source,
                position,
                end,
            }) => {
                if let Some(current) = player.as_mut() {
                    if current.active_generation.load(Ordering::Relaxed) != current.generation {
                        while let Ok(activation) = current.activation_rx.try_recv() {
                            apply_activation(current, activation);
                        }
                    }
                    if current.active_generation.load(Ordering::Relaxed) == generation
                        && current.preload_cancel.is_none()
                    {
                        let output_channels = current.channels.load(Ordering::Acquire) as u16;
                        let selected = normalization_plan
                            .as_ref()
                            .map(|plan| plan.select(output_channels));
                        let selected_gain_db =
                            selected.as_ref().map_or(initial_gain_db, |selection| {
                                selection.applied_gain_db as f32
                            });
                        if let Some(status) = selected {
                            let _ = events.send(OutputEvent::NormalizationSelected {
                                generation: next_generation,
                                output_channels,
                                status,
                            });
                        }
                        let preload_normalization = Arc::new(std::sync::Mutex::new(None));
                        current.preload_cancel = Some(append_source(
                            &current.player,
                            next_generation,
                            source,
                            position,
                            end,
                            current.active_generation.clone(),
                            current.activation_gate.clone(),
                            current.queued_successor_generation.clone(),
                            current.samples.clone(),
                            current.clock.clone(),
                            current.sample_rate.load(Ordering::Relaxed),
                            current.channels.load(Ordering::Relaxed) as u16,
                            events.clone(),
                            tap.clone(),
                            current.activation_tx.clone(),
                            Arc::new(AtomicBool::new(false)),
                            Arc::new(AtomicBool::new(false)),
                            selected_gain_db,
                            normalization_plan,
                            preload_normalization.clone(),
                            preload_handoff,
                            crossfade_seconds.map(|seconds| {
                                (
                                    current.crossfade_queued.clone(),
                                    current.crossfade_available.clone(),
                                    seconds,
                                )
                            }),
                        ));
                        current.preload_normalization = preload_normalization;
                    }
                }
            }
            Ok(OutputCommand::FadeToPreload {
                generation,
                next_generation,
                seconds,
                claimed,
            }) => {
                if let Some(current) = player.as_ref().filter(|current| {
                    current.active_generation.load(Ordering::Acquire) == generation
                }) {
                    let mut queued = current
                        .crossfade_queued
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if let Some(next) = queued
                        .as_mut()
                        .filter(|next| next.source.generation == next_generation)
                    {
                        next.manual = Some(ManualCrossfade { seconds, claimed });
                    }
                }
            }
            Ok(OutputCommand::ClearPreload { generation }) => {
                let mut interrupt = false;
                if let Some(current) = player.as_mut() {
                    while let Ok(activation) = current.activation_rx.try_recv() {
                        apply_activation(current, activation);
                    }
                    interrupt = current.active_generation.load(Ordering::Relaxed) != generation;
                    if let Some(cancel) = current.preload_cancel.take() {
                        if !Arc::ptr_eq(&cancel, &current.cancel) {
                            crate::stream_ahead::cancel_analysis(&cancel);
                        }
                    }
                    current
                        .queued_successor_generation
                        .store(0, Ordering::Release);
                    current.crossfade_available.store(false, Ordering::Release);
                    current
                        .crossfade_queued
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take();
                    current
                        .preload_normalization
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .take();
                }
                if interrupt {
                    if let Some(current) = player.take() {
                        crate::stream_ahead::cancel_analysis(&current.cancel);
                        current.player.stop();
                    }
                    let _ = events.send(OutputEvent::Interrupted { generation });
                }
            }
            Ok(OutputCommand::FadePause {
                generation,
                milliseconds,
            }) => match player.as_mut().filter(|current| !current.paused) {
                Some(current) => start_fade(current, generation, milliseconds),
                // Nothing is sounding, as while a lost device is reopened.
                None => {
                    if let Some(reconnect) = reconnect.as_mut() {
                        reconnect.paused = true;
                    }
                    let _ = events.send(OutputEvent::FadeEnded { generation });
                }
            },
            Ok(OutputCommand::CancelFade) => {
                if let Some(current) = player.as_mut() {
                    call_off_fade(current);
                }
            }
            Ok(OutputCommand::Pause) => {
                if let Some(current) = player.as_mut() {
                    pause_playback(current);
                } else if let Some(reconnect) = reconnect.as_mut() {
                    reconnect.paused = true;
                }
            }
            Ok(OutputCommand::Resume) => {
                if let Some(current) = player.as_mut() {
                    resume_playback(current, &events);
                } else if let Some(reconnect) = reconnect.as_mut() {
                    reconnect.paused = false;
                }
            }
            Ok(OutputCommand::Stop) => {
                reconnect = None;
                if let Some(current) = player.take() {
                    crate::stream_ahead::cancel_analysis(&current.cancel);
                    if let Some(cancel) = current.preload_cancel {
                        crate::stream_ahead::cancel_analysis(&cancel);
                    }
                    current.player.stop();
                }
            }
            Ok(OutputCommand::Volume(value)) => {
                volume = value.clamp(0.0, 1.0);
                if let Some(c) = &calibration {
                    c.signal.set_volume(volume * c.level);
                }
                if let Some(current) = player.as_ref() {
                    current.player.set_volume(volume);
                }
            }
            Ok(OutputCommand::NormalizationGain {
                generation,
                gain_db,
                ramp_ms,
            }) => {
                if let Some(current) = player.as_mut() {
                    if current.active_generation.load(Ordering::Acquire) != current.generation {
                        while let Ok(activation) = current.activation_rx.try_recv() {
                            apply_activation(current, activation);
                        }
                    }
                    if current.generation == generation {
                        current
                            .normalization_ramp_ms
                            .store(ramp_ms.clamp(5, 250) as u32, Ordering::Relaxed);
                        current.normalization_gain_target.store(
                            gain_db_to_linear(validated_gain_db(gain_db)).to_bits(),
                            Ordering::Release,
                        );
                        // A scalar update deliberately opts out of route-aware
                        // reselection on a later device reconnect.
                        current.normalization_plan = None;
                    }
                }
            }
            Ok(OutputCommand::NormalizationGainPlan {
                generation,
                plan,
                ramp_ms,
                queued_only,
            }) => {
                // An album can finish between planning and the audio handoff.
                // Discard the update if that song has already started.
                if queued_only
                    && !player
                        .as_ref()
                        .is_some_and(|p| p.can_update_preload(generation))
                {
                    continue;
                }
                if let Some(current) = player.as_mut() {
                    if current.active_generation.load(Ordering::Acquire) != current.generation {
                        while let Ok(activation) = current.activation_rx.try_recv() {
                            apply_activation(current, activation);
                        }
                    }
                    if current.generation == generation {
                        if queued_only {
                            continue;
                        }
                        let output_channels = current.channels.load(Ordering::Acquire) as u16;
                        let selected = update_normalization_gain_target(
                            output_channels,
                            &current.normalization_gain_target,
                            &current.normalization_ramp_ms,
                            &plan,
                            ramp_ms,
                        );
                        current.normalization_plan = Some(plan);
                        let _ = events.send(OutputEvent::NormalizationSelected {
                            generation,
                            output_channels,
                            status: selected,
                        });
                    } else if let Some(selected) = current
                        .preload_normalization
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .as_ref()
                        .and_then(|control| {
                            update_queued_normalization(
                                control,
                                generation,
                                &plan,
                                ramp_ms,
                                queued_only,
                            )
                        })
                    {
                        let _ = events.send(OutputEvent::NormalizationSelected {
                            generation,
                            output_channels: selected.0,
                            status: selected.1,
                        });
                    }
                } else if let Some(reconnect) = reconnect.as_mut() {
                    let _ = update_reconnect_normalization_plan(reconnect, generation, plan);
                } else if let Some(device) = sink.as_ref() {
                    let output_channels = device.channel_count().get();
                    let selected = plan.select(output_channels);
                    let _ = events.send(OutputEvent::NormalizationSelected {
                        generation,
                        output_channels,
                        status: selected,
                    });
                }
            }
            Ok(OutputCommand::Seek {
                generation,
                position: seconds,
            }) => {
                if let Some(current) = player.as_mut() {
                    if current.active_generation.load(Ordering::Relaxed) != current.generation {
                        while let Ok(activation) = current.activation_rx.try_recv() {
                            apply_activation(current, activation);
                        }
                    }
                }
                if let Some(current) = player.take() {
                    let was_paused = current.paused;
                    if let Some(cancel) = current.preload_cancel.as_ref() {
                        crate::stream_ahead::cancel_analysis(&cancel);
                    }
                    if sink.is_none() {
                        crate::stream_ahead::cancel_analysis(&current.cancel);
                        current.player.stop();
                        continue;
                    }
                    // Keep the download alive while retiring the old output source.
                    let handoff = Arc::new(AtomicBool::new(false));
                    // A seek after first audio is steady playback, not startup.
                    current.decoder_session.set_startup_deadline(None);
                    current.decoder_session.bind(&handoff);
                    crate::stream_ahead::cancel_analysis(&current.cancel);
                    current.player.stop();
                    let _ = events.send(OutputEvent::Buffering {
                        generation,
                        diagnostics: None,
                    });
                    let normalization_gain_db = linear_gain_to_db(f32::from_bits(
                        current.normalization_gain_target.load(Ordering::Acquire) & !GAIN_ACTIVE,
                    ));
                    let normalization_plan = current.normalization_plan.clone();
                    let mut restarted = start_playback_with_gain(
                        sink.as_ref().expect("checked sink").mixer(),
                        volume,
                        generation,
                        current.source.clone(),
                        seconds.max(0.0),
                        current.end,
                        seconds.max(0.0),
                        sink.as_ref().expect("checked sink").sample_rate().get(),
                        sink.as_ref().expect("checked sink").channel_count().get(),
                        events.clone(),
                        tap.clone(),
                        current.decoder_session.clone(),
                        was_paused,
                        normalization_gain_db,
                    );
                    restarted.normalization_plan = normalization_plan;
                    player = Some(restarted);
                } else {
                    // DeviceLost may still be waiting in the service event queue.
                    // Keep a ready seek attached to the pending recovery so it is
                    // not lost merely because the old Player has been retired.
                    apply_seek_to_reconnect(&mut reconnect, generation, seconds);
                }
            }
            Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
            Err(std_mpsc::RecvTimeoutError::Timeout) => {}
        }
        if let Some(current) = player.as_ref() {
            if progress_watch.stalled(
                current.active_generation.load(Ordering::Acquire),
                current.samples.load(Ordering::Relaxed),
                calibration.is_none()
                    && !current.paused
                    && !current.buffering.load(Ordering::Relaxed)
                    && !current.player.empty(),
                Instant::now(),
            ) {
                *device_error.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some("audio output stopped consuming samples".into());
                device_lost.store(true, Ordering::Relaxed);
                progress_watch.observed = None;
            }
        } else {
            progress_watch.observed = None;
        }
        if device_lost.swap(false, Ordering::Relaxed) {
            if let Some(mut current) = player.take() {
                let reason = device_error
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .take()
                    .unwrap_or_else(|| "audio output stream was invalidated".into());
                let pending = reconnect_after_device_loss(&mut current, reason);
                eprintln!("native audio output disconnected: {}", pending.last_error);
                let _ = events.send(OutputEvent::DeviceLost {
                    generation: pending.generation,
                    position: pending.position,
                    reason: pending.last_error.clone(),
                });
                reconnect = Some(pending);
                crate::stream_ahead::cancel_analysis(&current.cancel);
                if let Some(cancel) = current.preload_cancel {
                    crate::stream_ahead::cancel_analysis(&cancel);
                }
                current.player.stop();
            }
            sink = None;
        }
        if reconnect
            .as_ref()
            .is_some_and(|reconnect| Instant::now() >= reconnect.retry_at)
        {
            let pending = reconnect.as_mut().expect("reconnect checked");
            match open_device_sink(device_lost.clone(), device_error.clone()) {
                Ok(device) => {
                    let output_rate = device.sample_rate().get();
                    let output_channels = device.channel_count().get();
                    let selected = pending
                        .normalization_plan
                        .as_ref()
                        .map(|plan| plan.select(output_channels));
                    let normalization_gain_db = selected
                        .as_ref()
                        .map_or(pending.normalization_gain_db, |status| {
                            status.applied_gain_db as f32
                        });
                    if let Some(status) = selected {
                        let _ = events.send(OutputEvent::NormalizationSelected {
                            generation: pending.generation,
                            output_channels,
                            status,
                        });
                    }
                    // A new live connection cannot seek to the previous
                    // output clock. Start at its head and preserve the clock
                    // base independently while the new output format fills.
                    let decoder_position = tap
                        .radio_delay
                        .reconnect_position(pending.generation, pending.position);
                    let mut restarted = start_playback_with_gain(
                        device.mixer(),
                        volume,
                        pending.generation,
                        pending.source.clone(),
                        decoder_position,
                        pending.end,
                        pending.position,
                        output_rate,
                        output_channels,
                        events.clone(),
                        tap.clone(),
                        Arc::new(DecoderSession::default()),
                        pending.paused,
                        normalization_gain_db,
                    );
                    restarted.normalization_plan = pending.normalization_plan.clone();
                    player = Some(restarted);
                    sink = Some(device);
                    reconnect = None;
                }
                Err(error) => {
                    pending.attempts += 1;
                    pending.last_error = error;
                    if pending.attempts >= MAX_RECONNECT_ATTEMPTS {
                        let _ = events.send(OutputEvent::Failed {
                            generation: pending.generation,
                            message: format!(
                                "could not reopen audio output device after {} attempts: {}",
                                pending.attempts, pending.last_error
                            ),
                        });
                        reconnect = None;
                    } else {
                        pending.retry_at = Instant::now() + reconnect_delay(pending.attempts);
                    }
                }
            }
        }
        if let Some(current) = player.as_ref() {
            if let Ok(activation) = current.activation_rx.try_recv() {
                let current = player.as_mut().expect("playback exists");
                apply_activation(current, activation);
            }
        }
        if let Some(current) = player.as_mut() {
            settle_fade(current, &events);
        }
        // Only a voice that has sounded and is not still filling: its start and
        // buffering reports come from the device pulling samples.
        let idle = calibration.is_none()
            && player.as_ref().is_some_and(|current| {
                current.paused
                    && current.samples.load(Ordering::Relaxed) > 0
                    && !current.buffering.load(Ordering::Relaxed)
                    && !current.crossfade_in_progress.load(Ordering::Acquire)
            });
        if let Some(device) = sink.as_ref() {
            if rest.due(Instant::now(), idle) && device.pause().is_err() {
                rest.wake();
            }
        } else {
            rest.wake();
        }
        if player.is_none() && cadence.state.is_some() {
            cadence = ProgressCadence::default();
            *progress.live.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
        if let Some(current) = player.as_mut() {
            if !current.crossfade_in_progress.load(Ordering::Acquire) {
                if let Some(event) = take_active_decode_failure(
                    current.generation,
                    &current.decoder_session,
                    &current.cancel,
                ) {
                    let _ = events.send(event);
                }
            }
            let is_buffering = current.buffering.load(Ordering::Relaxed);
            if is_buffering && !current.buffering_reported {
                let _ = events.send(buffering_event(current));
                current.buffering_reported = true;
            } else if !is_buffering && current.buffering_reported {
                if let Some(metadata) = &current.live_metadata {
                    current.source_sample_rate = metadata.rate.load(Ordering::Acquire);
                    current.source_channels = metadata
                        .channels
                        .load(Ordering::Acquire)
                        .clamp(1, u16::MAX as u32)
                        as u16;
                    let duration = f64::from_bits(metadata.duration.load(Ordering::Acquire));
                    current.source_duration = duration.is_finite().then_some(duration);
                    current.decoder_diagnostics = metadata
                        .decoder
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone();
                }
                let _ = events.send(OutputEvent::Started {
                    generation: current.generation,
                    first_pcm_at: None,
                    duration: current.source_duration,
                    sample_rate: current.source_sample_rate,
                    channels: current.source_channels,
                    decoder: current.decoder_diagnostics.clone(),
                });
                current.buffering_reported = false;
            }
            let generation = current.active_generation.load(Ordering::Acquire);
            let per_second = current.sample_rate.load(Ordering::Relaxed) as f64
                * current.channels.load(Ordering::Relaxed) as f64;
            let empty = current.player.empty();
            let now = Instant::now();
            let reading = current.clock.snapshot(now, &current.samples, per_second);
            if generation != current.active_generation.load(Ordering::Acquire) {
                continue;
            }
            if cadence.due(
                now,
                generation,
                current.paused,
                is_buffering,
                reading.advancing,
            ) {
                *progress.live.lock().unwrap_or_else(|e| e.into_inner()) = Some(LivePosition {
                    generation: current.active_generation.clone(),
                    clock: current.clock.clone(),
                    samples: current.samples.clone(),
                    per_second,
                });
                if progress.latest.update(generation, reading.seconds) {
                    let _ = events.send(OutputEvent::ProgressReady);
                }
            }
            // Device-loss handling above runs even while the tail drains.
            let waiting = cadence.waiting_for_tail(now, empty, reading.drained);
            if empty && (!waiting || current.decode_failed.load(Ordering::Relaxed)) {
                if !current.cancel.load(Ordering::Relaxed) {
                    if let Some(event) = active_storage_failure_event(
                        current.generation,
                        &current.decoder_session,
                        &current.cancel,
                    ) {
                        // A preload's first event can precede adoption. Re-publish its retained
                        // fault at the active selection boundary, even if decoding already failed.
                        current.decode_failed.store(true, Ordering::Release);
                        let _ = events.send(event);
                    }
                }
                if !current.decode_failed.load(Ordering::Relaxed) {
                    let _ = events.send(OutputEvent::Position {
                        generation,
                        seconds: playback_position(current),
                    });
                    let _ = events.send(OutputEvent::Ended { generation });
                }
                player = None;
            }
        }
    }
    if let Some(current) = player {
        crate::stream_ahead::cancel_analysis(&current.cancel);
        if let Some(cancel) = current.preload_cancel {
            crate::stream_ahead::cancel_analysis(&cancel);
        }
        current.player.stop();
    }
}

fn buffering_event(current: &Playback) -> OutputEvent {
    OutputEvent::Buffering {
        // Callback adoption can precede the worker's Activation message. The
        // diagnostics still belong to the worker's adopted source.
        generation: current.generation,
        diagnostics: Some(
            current
                .decoder_session
                .stream_stats
                .snapshot(current.samples.load(Ordering::Relaxed)),
        ),
    }
}

fn start_fade(current: &mut Playback, generation: u64, milliseconds: u32) {
    current.fading = Some(generation);
    current.fade.out(milliseconds);
}

fn call_off_fade(current: &mut Playback) {
    if current.fading.take().is_some() {
        current.fade.rise(crate::pause_fade::CANCEL_RAMP_MS);
    }
}

/// Pause a faded song once it is silent. A next song that was already
/// crossfading in fades with it.
fn settle_fade(current: &mut Playback, events: &UnboundedSender<OutputEvent>) {
    let Some(generation) = current.fading else {
        return;
    };
    // A song that ran out reports its own end, and the next one stays paused.
    if !current.fade.is_silent() || current.player.empty() {
        return;
    }
    pause_playback(current);
    let _ = events.send(OutputEvent::FadeEnded { generation });
}

fn pause_playback(current: &mut Playback) {
    current.fading = None;
    current
        .decoder_session
        .stream_stats
        .paused
        .store(true, Ordering::Release);
    current.player.pause();
    current.paused = true;
}

fn resume_playback(current: &mut Playback, events: &UnboundedSender<OutputEvent>) {
    current.fading = None;
    current.fade.rise(crate::pause_fade::RESUME_RAMP_MS);
    // Pause retires the service's buffering watchdog. Re-announce an existing
    // underrun on resume so it gets a fresh deadline, even if no PCM arrives.
    // Retain the pending Started transition, including when PCM arrives before
    // the worker's next poll after this notification.
    if current.paused && current.buffering.load(Ordering::Relaxed) {
        let _ = events.send(buffering_event(current));
        current.buffering_reported = true;
    }
    current
        .decoder_session
        .stream_stats
        .paused
        .store(false, Ordering::Release);
    current.player.play();
    current.paused = false;
}

fn active_storage_failure_event(
    generation: u64,
    session: &DecoderSession,
    cancelled: &AtomicBool,
) -> Option<OutputEvent> {
    if cancelled.load(Ordering::Acquire) {
        return None;
    }
    session
        .storage_faults
        .get()
        .map(|fault| OutputEvent::LocalStorageFailed { generation, fault })
}

fn take_active_decode_failure(
    generation: u64,
    session: &DecoderSession,
    cancelled: &AtomicBool,
) -> Option<OutputEvent> {
    if cancelled.load(Ordering::Acquire) || session.storage_faults.get().is_some() {
        return None;
    }
    session
        .retained_failure
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .map(|message| OutputEvent::Failed {
            generation,
            message,
        })
}

fn decode_failure_event(
    generation: u64,
    message: String,
    faults: &storage_fault::Faults,
    cancelled: &AtomicBool,
) -> Option<OutputEvent> {
    if cancelled.load(Ordering::Acquire) {
        return None;
    }
    Some(faults.get().map_or_else(
        || OutputEvent::Failed {
            generation,
            message,
        },
        |fault| OutputEvent::LocalStorageFailed { generation, fault },
    ))
}

const MAX_RECONNECT_ATTEMPTS: u8 = 6;

fn validated_gain_db(gain_db: f32) -> f32 {
    if gain_db.is_finite() {
        gain_db.clamp(-60.0, 6.0)
    } else {
        0.0
    }
}

fn gain_db_to_linear(gain_db: f32) -> f32 {
    10.0_f32
        .powf(validated_gain_db(gain_db) / 20.0)
        .clamp(0.001, 2.0)
}

fn linear_gain_to_db(gain: f32) -> f32 {
    if gain.is_finite() && gain > 0.0 {
        validated_gain_db(20.0 * gain.log10())
    } else {
        0.0
    }
}

fn reconnect_delay(attempt: u8) -> Duration {
    Duration::from_millis(250u64.saturating_mul(1u64 << u32::from(attempt.min(3))))
}

fn playback_position(current: &Playback) -> f64 {
    let per_second = current.sample_rate.load(Ordering::Relaxed).max(1) as f64
        * current.channels.load(Ordering::Relaxed).max(1) as f64;
    current
        .clock
        .read(Instant::now(), &current.samples, per_second)
}

#[cfg(test)]
fn position_from_output_samples(base: f64, samples: u64, sample_rate: u32, channels: u32) -> f64 {
    base + samples as f64 / (sample_rate.max(1) as f64 * channels.max(1) as f64)
}

fn should_reconnect_for_stream_error(error: &rodio::cpal::StreamError) -> bool {
    !matches!(error, rodio::cpal::StreamError::BufferUnderrun)
}

fn open_device_sink(
    device_lost: Arc<AtomicBool>,
    device_error: Arc<std::sync::Mutex<Option<String>>>,
) -> Result<OutputStream, String> {
    use crate::output_buffer;
    let mode = output_buffer::mode();
    // Only probe the sink when the mode could use the answer.
    let sink = if mode == burrata_core::models::OutputBufferMode::Automatic {
        output_buffer::detect_default_sink()
    } else {
        output_buffer::SinkKind::Local
    };
    let frames = output_buffer::buffer_frames(mode, sink);
    let open = |frames: Option<u32>| {
        let device_lost = device_lost.clone();
        let device_error = device_error.clone();
        OutputStream::open(frames, move |error| {
            if matches!(error, rodio::cpal::StreamError::BufferUnderrun) {
                output_buffer::record_underrun();
            }
            if should_reconnect_for_stream_error(&error) {
                *device_error
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(error.to_string());
                device_lost.store(true, Ordering::Relaxed);
            }
        })
    };
    let (device, used) = match frames {
        // A backend that rejects the large buffer must not cost the output.
        Some(frames) => match open(Some(frames)) {
            Ok(device) => (device, Some(frames)),
            Err(_) => (open(None)?, None),
        },
        None => (open(None)?, None),
    };
    audible_clock::install(&device, used);
    output_buffer::record_open(used, device.sample_rate().get(), sink);
    Ok(device)
}

fn apply_activation(current: &mut Playback, activation: Activation) {
    current.decoder_session = activation.decoder_session;
    current.decoder_session.schedule_ahead(None);
    current.generation = activation.generation;
    current.source = activation.source;
    current.position = activation.position;
    current.end = activation.end;
    current.cancel = activation.cancel.clone();
    current.decode_failed = activation.decode_failed.clone();
    current.buffering = activation.buffering;
    current.buffering_reported = false;
    current.source_duration = activation.duration;
    current.decoder_diagnostics = activation.decoder_diagnostics;
    current.source_sample_rate = activation.sample_rate;
    current.source_channels = activation.channels;
    current.live_metadata = Some(activation.live_metadata);
    current.normalization_gain_target = activation.normalization_gain_target;
    current.normalization_ramp_ms = activation.normalization_ramp_ms;
    if activation.replace_normalization_plan {
        let mut preload = current
            .preload_normalization
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        current.normalization_plan = take_queued_plan_for_activation(
            &mut preload,
            activation.generation,
            activation.normalization_plan,
        );
    }
    if current
        .preload_cancel
        .as_ref()
        .is_some_and(|queued| Arc::ptr_eq(queued, &activation.cancel))
    {
        current.preload_cancel = None;
    }
}

fn start_playback(
    mixer: &rodio::mixer::Mixer,
    volume: f32,
    generation: u64,
    source: AudioSource,
    position: f64,
    end: Option<f64>,
    base_position: f64,
    output_rate: u32,
    output_channels: u16,
    events: UnboundedSender<OutputEvent>,
    tap: Arc<crate::pcm_tap::PcmTap>,
    decoder_session: Arc<DecoderSession>,
    paused: bool,
) -> Playback {
    start_playback_with_gain(
        mixer,
        volume,
        generation,
        source,
        position,
        end,
        base_position,
        output_rate,
        output_channels,
        events,
        tap,
        decoder_session,
        paused,
        0.0,
    )
}

fn start_playback_with_gain(
    mixer: &rodio::mixer::Mixer,
    volume: f32,
    generation: u64,
    source: AudioSource,
    position: f64,
    end: Option<f64>,
    base_position: f64,
    output_rate: u32,
    output_channels: u16,
    events: UnboundedSender<OutputEvent>,
    tap: Arc<crate::pcm_tap::PcmTap>,
    decoder_session: Arc<DecoderSession>,
    paused: bool,
    initial_gain_db: f32,
) -> Playback {
    start_playback_with_reserve_policy_and_gain(
        mixer,
        volume,
        generation,
        source,
        position,
        end,
        base_position,
        output_rate,
        output_channels,
        events,
        tap,
        decoder_session,
        paused,
        StartupReservePolicy::Disabled,
        initial_gain_db,
    )
}

fn start_playback_with_reserve_policy(
    mixer: &rodio::mixer::Mixer,
    volume: f32,
    generation: u64,
    source: AudioSource,
    position: f64,
    end: Option<f64>,
    base_position: f64,
    output_rate: u32,
    output_channels: u16,
    events: UnboundedSender<OutputEvent>,
    tap: Arc<crate::pcm_tap::PcmTap>,
    decoder_session: Arc<DecoderSession>,
    paused: bool,
    reserve_policy: StartupReservePolicy,
) -> Playback {
    start_playback_with_reserve_policy_and_gain(
        mixer,
        volume,
        generation,
        source,
        position,
        end,
        base_position,
        output_rate,
        output_channels,
        events,
        tap,
        decoder_session,
        paused,
        reserve_policy,
        0.0,
    )
}

fn start_playback_with_reserve_policy_and_gain(
    mixer: &rodio::mixer::Mixer,
    volume: f32,
    generation: u64,
    source: AudioSource,
    position: f64,
    end: Option<f64>,
    base_position: f64,
    output_rate: u32,
    output_channels: u16,
    events: UnboundedSender<OutputEvent>,
    tap: Arc<crate::pcm_tap::PcmTap>,
    decoder_session: Arc<DecoderSession>,
    paused: bool,
    reserve_policy: StartupReservePolicy,
    initial_gain_db: f32,
) -> Playback {
    let (player, fade) = crate::pause_fade::player(mixer);
    player.set_volume(volume);
    let initial_linear_gain = gain_db_to_linear(validated_gain_db(initial_gain_db));
    let normalization_gain_target = Arc::new(AtomicU32::new(initial_linear_gain.to_bits()));
    let normalization_ramp_ms = Arc::new(AtomicU32::new(80));
    if paused {
        player.pause();
    }
    let reserve_target = startup_reserve_target(
        &source,
        position,
        end,
        paused,
        output_rate,
        output_channels,
        reserve_policy,
    );
    let samples = Arc::new(AtomicU64::new(0));
    let delay = tap.radio_delay.start(
        generation,
        output_rate,
        output_channels,
        base_position,
        samples.clone(),
    );
    let (sample_tx, sample_rx) =
        std_mpsc::sync_channel(burrata_core::playback_policy::PCM_BLOCK_CAPACITY);
    // The queue and clock use the immutable output-device format. Decoder metadata
    // lives separately because a source may begin at a different rate/channel count.
    let sample_rate = Arc::new(std::sync::atomic::AtomicU32::new(output_rate));
    let channels = Arc::new(std::sync::atomic::AtomicU32::new(output_channels as u32));
    let source_rate = Arc::new(std::sync::atomic::AtomicU32::new(output_rate));
    let source_channels = Arc::new(std::sync::atomic::AtomicU32::new(output_channels as u32));
    let cancel = Arc::new(AtomicBool::new(false));
    decoder_session.bind(&cancel);
    decoder_session
        .lossless_only
        .store(tap.lossless_only.applies(generation), Ordering::Release);
    let worker_session = decoder_session.clone();
    let (activation_tx, activation_rx) = std_mpsc::channel();
    let buffering = Arc::new(AtomicBool::new(false));
    let decode_failed = Arc::new(AtomicBool::new(false));
    let incomplete_end = Arc::new(AtomicBool::new(false));
    let incomplete_end_for_decoder = incomplete_end.clone();
    decoder_session
        .stream_stats
        .paused
        .store(paused, Ordering::Release);
    decoder_session.schedule_ahead(None);
    let active_generation = Arc::new(AtomicU64::new(generation));
    tap.ahead.bind_session(generation, &decoder_session);
    let ahead = tap
        .ahead
        .pending_for_source(generation, &source)
        .map(|job| {
            let reserve = decoder_session.stream_stats.playback_reserve(
                generation,
                active_generation.clone(),
                samples.clone(),
                buffering.clone(),
                u64::from(output_rate) * u64::from(output_channels),
            );
            (job, reserve)
        });
    *decoder_session
        .ahead
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = ahead;
    let activation_gate = new_activation_gate();
    let clock = Arc::new(audible_clock::Clock::new(base_position));
    let duration_bits = Arc::new(AtomicU64::new(f64::NAN.to_bits()));
    let decoder_diagnostics = Arc::new(std::sync::Mutex::new(None));
    let failed = decode_failed.clone();
    let (sw, sr, ch, dur, decoder_info, ev, cc, src) = (
        samples.clone(),
        source_rate.clone(),
        source_channels.clone(),
        duration_bits.clone(),
        decoder_diagnostics.clone(),
        events.clone(),
        cancel.clone(),
        source.clone(),
    );
    decoder_session
        .decode_thread_finished
        .store(false, Ordering::Release);
    let decode_cancelled = cc.clone();
    let storage_faults = worker_session.storage_faults.clone();
    let crossfade_in_progress = Arc::new(AtomicBool::new(false));
    let overlap_for_decoder = crossfade_in_progress.clone();
    let failure_session = decoder_session.clone();
    let spawned = thread::Builder::new()
        .name("burrata-audio-decode".into())
        .spawn(move || {
            let _completion = DecodeProducerCompletion {
                session: worker_session.clone(),
                failed: failed.clone(),
                _sender: sample_tx.clone(),
            };
            let _reserve_completion = reserve_target.map(|_| ReserveProducerCompletion {
                _sender: sample_tx.clone(),
                failed: failed.clone(),
                cancelled: decode_cancelled.clone(),
                events: ev.clone(),
                generation,
            });
            if let Err(message) = decoder_worker::run(|| {
                decode_with_session_and_diagnostics(
                    src,
                    position,
                    end,
                    output_rate,
                    output_channels,
                    crate::radio_delay::Sender(sample_tx, delay),
                    sw,
                    sr,
                    ch,
                    dur,
                    Some(decoder_info),
                    cc,
                    worker_session,
                )
            }) {
                if !decode_cancelled.load(Ordering::Relaxed) {
                    if message == INCOMPLETE_HTTP_AUDIO {
                        incomplete_end_for_decoder.store(true, Ordering::Release);
                        return;
                    }
                    if !failed.swap(true, Ordering::AcqRel) {
                        if overlap_for_decoder.load(Ordering::Acquire) {
                            if storage_faults.get().is_none() {
                                *failure_session
                                    .retained_failure
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner()) = Some(message);
                            }
                        } else if let Some(event) = decode_failure_event(
                            generation,
                            message,
                            &storage_faults,
                            &decode_cancelled,
                        ) {
                            let _ = ev.send(event);
                        }
                    }
                }
            }
        });
    if let Err(error) = spawned {
        decode_failed.store(true, Ordering::Relaxed);
        let _ = events.send(OutputEvent::Failed {
            generation,
            message: error.to_string(),
        });
    }
    let crossfade_queued = Arc::new(std::sync::Mutex::new(None));
    let crossfade_available = Arc::new(AtomicBool::new(false));
    let queued_successor_generation = Arc::new(AtomicU64::new(0));
    let primary = QueuedSamples {
        reserve: reserve_target.map(StartupPcmReserve::new),
        reserve_diagnostics: None,
        decoder_session: decoder_session.clone(),
        rx: sample_rx,
        pending: VecDeque::with_capacity(4096),
        channels: output_channels,
        sample_rate: output_rate,
        samples_played: samples.clone(),
        voice_samples: 0,
        silence_phase: 0,
        aligning_after_silence: false,
        alignment_phase: 0,
        generation,
        active_generation: active_generation.clone(),
        activation_gate: activation_gate.clone(),
        queued_successor_generation: queued_successor_generation.clone(),
        clock: clock.clone(),
        initial_position: base_position,
        started: false,
        activated: false,
        cancelled: cancel.clone(),
        source: source.clone(),
        end,
        activation_tx: activation_tx.clone(),
        tap_writer: tap.writer(generation, output_rate, output_channels),
        events: events.clone(),
        duration_bits,
        decoder_diagnostics: decoder_diagnostics.clone(),
        source_rate,
        source_channels,
        decode_failed: decode_failed.clone(),
        incomplete_end,
        buffering: buffering.clone(),
        normalization_gain_target: normalization_gain_target.clone(),
        normalization_ramp_ms: normalization_ramp_ms.clone(),
        normalization_plan: None,
        replace_normalization_plan: false,
        normalization_current_gain: initial_linear_gain,
        normalization_seen_target: initial_linear_gain.to_bits(),
        normalization_ramp_start: initial_linear_gain,
        normalization_ramp_total: 0,
        normalization_ramp_remaining: 0,
        exhausted: false,
    };
    player.append(NativeCrossfadeSource::new(
        primary,
        crossfade_queued.clone(),
        crossfade_available.clone(),
        crossfade_in_progress.clone(),
    ));
    if !paused {
        player.play();
    }
    Playback {
        decoder_session,
        generation,
        player,
        fade,
        fading: None,
        samples,
        sample_rate,
        channels,
        source,
        end,
        position: base_position,
        cancel,
        decode_failed,
        active_generation,
        activation_gate,
        clock,
        preload_cancel: None,
        activation_rx,
        activation_tx,
        buffering,
        buffering_reported: false,
        source_duration: None,
        decoder_diagnostics: None,
        source_sample_rate: 44_100,
        source_channels: 2,
        live_metadata: None,
        normalization_gain_target,
        normalization_ramp_ms,
        normalization_plan: None,
        preload_normalization: Arc::new(std::sync::Mutex::new(None)),
        crossfade_queued,
        queued_successor_generation,
        crossfade_available,
        crossfade_in_progress,
        paused,
    }
}

fn append_source(
    player: &Player,
    generation: u64,
    source: AudioSource,
    position: f64,
    end: Option<f64>,
    active_generation: Arc<AtomicU64>,
    activation_gate: ActivationGate,
    queued_successor_generation: Arc<AtomicU64>,
    samples_played: Arc<AtomicU64>,
    clock: Arc<audible_clock::Clock>,
    output_rate: u32,
    output_channels: u16,
    events: UnboundedSender<OutputEvent>,
    tap: Arc<crate::pcm_tap::PcmTap>,
    activation_tx: std_mpsc::Sender<Activation>,
    decode_failed: Arc<AtomicBool>,
    buffering: Arc<AtomicBool>,
    initial_gain_db: f32,
    normalization_plan: Option<crate::loudness_manager::NativeNormalizationGainPlan>,
    preload_normalization_out: Arc<std::sync::Mutex<Option<QueuedNormalizationControl>>>,
    preload_handoff: Option<PreloadHandoff>,
    crossfade_queue: Option<(
        Arc<std::sync::Mutex<Option<QueuedCrossfade>>>,
        Arc<AtomicBool>,
        u8,
    )>,
) -> Arc<AtomicBool> {
    let (tx, rx) = std_mpsc::sync_channel(burrata_core::playback_policy::PCM_BLOCK_CAPACITY);
    let cancel = Arc::new(AtomicBool::new(false));
    let duration_bits = Arc::new(AtomicU64::new(f64::NAN.to_bits()));
    let decoder_diagnostics = Arc::new(std::sync::Mutex::new(None));
    let rate = Arc::new(std::sync::atomic::AtomicU32::new(output_rate));
    let channels = Arc::new(std::sync::atomic::AtomicU32::new(output_channels as u32));
    let initial_linear_gain = gain_db_to_linear(validated_gain_db(initial_gain_db));
    let normalization_gain_target = Arc::new(AtomicU32::new(initial_linear_gain.to_bits()));
    let normalization_ramp_ms = Arc::new(AtomicU32::new(80));
    let queued_normalization_plan = normalization_plan.clone();
    let shared_normalization_plan = Arc::new(std::sync::Mutex::new(normalization_plan));
    *preload_normalization_out
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = Some(QueuedNormalizationControl {
        generation,
        output_channels,
        normalization_gain_target: normalization_gain_target.clone(),
        normalization_ramp_ms: normalization_ramp_ms.clone(),
        normalization_plan: shared_normalization_plan,
    });
    let decoder_session = Arc::new(DecoderSession {
        preload_handoff,
        ..Default::default()
    });
    tap.ahead.bind_session(generation, &decoder_session);
    let ahead = tap
        .ahead
        .pending_for_source(generation, &source)
        .map(|job| {
            let reserve = decoder_session.stream_stats.playback_reserve(
                generation,
                active_generation.clone(),
                samples_played.clone(),
                buffering.clone(),
                u64::from(output_rate) * u64::from(output_channels),
            );
            (job, reserve)
        });
    *decoder_session
        .ahead
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = ahead;
    decoder_session.bind(&cancel);
    decoder_session
        .lossless_only
        .store(tap.lossless_only.applies(generation), Ordering::Release);
    let worker_session = decoder_session.clone();
    let queue_source = source.clone();
    let failed = decode_failed.clone();
    let incomplete_end = Arc::new(AtomicBool::new(false));
    let incomplete_end_for_decoder = incomplete_end.clone();
    let (cc, src, dur, decoder_info, rate_writer, channels_writer) = (
        cancel.clone(),
        source,
        duration_bits.clone(),
        decoder_diagnostics.clone(),
        rate.clone(),
        channels.clone(),
    );
    let decode_cancelled = cc.clone();
    let storage_faults = worker_session.storage_faults.clone();
    let failure_session = decoder_session.clone();
    let spawned = thread::Builder::new()
        .name("burrata-audio-preload".into())
        .spawn(move || {
            let _completion = DecodeProducerCompletion {
                session: worker_session.clone(),
                failed: failed.clone(),
                _sender: tx.clone(),
            };

            if let Err(message) = decoder_worker::run(|| {
                decode_with_session_and_diagnostics(
                    src,
                    position,
                    end,
                    output_rate,
                    output_channels,
                    tx,
                    Arc::new(AtomicU64::new(0)),
                    rate_writer,
                    channels_writer,
                    dur,
                    Some(decoder_info),
                    cc,
                    worker_session,
                )
            }) {
                if !decode_cancelled.load(Ordering::Relaxed) {
                    if message == INCOMPLETE_HTTP_AUDIO {
                        incomplete_end_for_decoder.store(true, Ordering::Release);
                        return;
                    }
                    if storage_faults.get().is_none() {
                        *failure_session
                            .retained_failure
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) = Some(message);
                    }
                    if !failed.swap(true, Ordering::AcqRel) {
                        // All preload faults stay with the queued reader until
                        // selection/activation, not just local storage faults.
                    }
                }
            }
        });
    if let Err(error) = spawned {
        *decoder_session
            .retained_failure
            .lock()
            .unwrap_or_else(|e| e.into_inner()) =
            Some(format!("Could not start the next-track decoder: {error}"));
        decode_failed.store(true, Ordering::Release);
    }
    let queued_source = QueuedSamples {
        reserve: None,
        reserve_diagnostics: None,
        decoder_session,
        rx,
        pending: VecDeque::with_capacity(4096),
        channels: output_channels,
        sample_rate: output_rate,
        samples_played,
        voice_samples: 0,
        silence_phase: 0,
        aligning_after_silence: false,
        alignment_phase: 0,
        generation,
        active_generation,
        activation_gate,
        queued_successor_generation: queued_successor_generation.clone(),
        clock,
        initial_position: position,
        started: false,
        activated: false,
        cancelled: cancel.clone(),
        tap_writer: tap.writer(generation, output_rate, output_channels),
        events,
        duration_bits,
        decoder_diagnostics,
        source_rate: rate,
        source_channels: channels,
        decode_failed,
        incomplete_end,
        source: queue_source,
        end,
        activation_tx,
        buffering,
        normalization_gain_target,
        normalization_ramp_ms,
        normalization_plan: queued_normalization_plan,
        replace_normalization_plan: true,
        normalization_current_gain: initial_linear_gain,
        normalization_seen_target: initial_linear_gain.to_bits(),
        normalization_ramp_start: initial_linear_gain,
        normalization_ramp_total: 0,
        normalization_ramp_remaining: 0,
        exhausted: false,
    };
    install_queued_reader(player, queued_source, crossfade_queue);
    cancel
}

fn install_queued_reader(
    player: &Player,
    queued_source: QueuedSamples,
    crossfade_queue: Option<(
        Arc<std::sync::Mutex<Option<QueuedCrossfade>>>,
        Arc<AtomicBool>,
        u8,
    )>,
) {
    queued_source
        .queued_successor_generation
        .store(queued_source.generation, Ordering::Release);
    if let Some((slot, available, seconds)) = crossfade_queue {
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(QueuedCrossfade {
            source: queued_source,
            seconds,
            manual: None,
        });
        available.store(true, Ordering::Release);
    } else {
        player.append(queued_source);
    }
}

struct QueuedSamples {
    reserve: Option<StartupPcmReserve>,
    reserve_diagnostics: Option<StartupReserveDiagnostics>,
    decoder_session: Arc<DecoderSession>,
    rx: std_mpsc::Receiver<Vec<f32>>,
    pending: VecDeque<f32>,
    channels: u16,
    sample_rate: u32,
    samples_played: Arc<AtomicU64>,
    voice_samples: u64,
    // Track the output lane and pad each buffering episode to a whole number
    // of frames, including underruns in the middle of a decoded frame.
    silence_phase: u16,
    aligning_after_silence: bool,
    alignment_phase: u16,
    generation: u64,
    active_generation: Arc<AtomicU64>,
    activation_gate: ActivationGate,
    queued_successor_generation: Arc<AtomicU64>,
    clock: Arc<audible_clock::Clock>,
    initial_position: f64,
    started: bool,
    activated: bool,
    cancelled: Arc<AtomicBool>,
    tap_writer: crate::pcm_tap::PcmTapWriter,
    events: UnboundedSender<OutputEvent>,
    duration_bits: Arc<AtomicU64>,
    decoder_diagnostics: Arc<std::sync::Mutex<Option<DecoderDiagnostics>>>,
    source_rate: Arc<std::sync::atomic::AtomicU32>,
    source_channels: Arc<std::sync::atomic::AtomicU32>,
    decode_failed: Arc<AtomicBool>,
    incomplete_end: Arc<AtomicBool>,
    source: AudioSource,
    end: Option<f64>,
    activation_tx: std_mpsc::Sender<Activation>,
    buffering: Arc<AtomicBool>,
    normalization_gain_target: Arc<AtomicU32>,
    normalization_ramp_ms: Arc<AtomicU32>,
    normalization_plan: Option<crate::loudness_manager::NativeNormalizationGainPlan>,
    replace_normalization_plan: bool,
    normalization_current_gain: f32,
    normalization_seen_target: u32,
    normalization_ramp_start: f32,
    normalization_ramp_total: u32,
    normalization_ramp_remaining: u32,
    exhausted: bool,
}
impl Iterator for QueuedSamples {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        if self.cancelled.load(Ordering::Relaxed) {
            self.exhausted = true;
            return None;
        }
        if !self.started && self.reject_expired_first_pcm(Instant::now()) {
            return None;
        }
        // Selection is the mixer reaching this occurrence, not first PCM. This
        // transfers ownership of a buffering preload so its startup is bounded.
        if !self.activated && self.active_generation.load(Ordering::Acquire) != self.generation {
            if !self.activate() {
                self.exhausted = true;
                return None;
            }
        }
        if let Some(reserve) = self.reserve.as_mut() {
            if !reserve.ready {
                match reserve.fill(&self.rx, &self.decode_failed) {
                    ReserveFill::Waiting => {
                        self.decoder_session
                            .stream_stats
                            .synthetic_silence_samples
                            .fetch_add(1, Ordering::Relaxed);
                        self.buffering.store(true, Ordering::Relaxed);
                        return Some(self.buffering_silence());
                    }
                    ReserveFill::Failed => {
                        if self.incomplete_end.load(Ordering::Acquire) {
                            return Some(self.wait_for_incomplete_end_recovery());
                        }
                        if self.decode_failed.load(Ordering::Acquire) && !self.activated {
                            self.activate();
                        }
                        self.exhausted = true;
                        return None;
                    }
                    ReserveFill::Ready => {
                        self.reserve_diagnostics = Some(StartupReserveDiagnostics {
                            target_samples: reserve.target,
                            released_samples: reserve.samples,
                            short_clean_eof: reserve.short_clean_eof,
                        });
                    }
                }
            }
            // Cancellation wins even when a reserve becomes ready in this callback turn.
            if self.cancelled.load(Ordering::Acquire) {
                self.exhausted = true;
                return None;
            }
            if self.pending.is_empty() {
                if let Some(block) = reserve.blocks.pop_front() {
                    self.pending = block.into();
                }
            }
        }
        if !self.pending.is_empty() && self.aligning_after_silence {
            if self.silence_phase != self.alignment_phase {
                return Some(self.buffering_silence());
            }
            self.aligning_after_silence = false;
        }
        if let Some(value) = self.pending.pop_front() {
            if !self.started {
                if !self.begin_track() {
                    return None;
                }
            }
            self.note_voice_sample();
            self.buffering.store(false, Ordering::Relaxed);
            let output = self.apply_normalization_gain(value);
            self.push_tap_sample(output);
            return Some(output);
        }
        if self.exhausted {
            return self
                .incomplete_end
                .load(Ordering::Acquire)
                .then(|| self.buffering_silence());
        }
        match self.rx.try_recv() {
            Ok(block) => {
                self.pending.extend(block);
                if !self.pending.is_empty() && self.aligning_after_silence {
                    if self.silence_phase != self.alignment_phase {
                        return Some(self.buffering_silence());
                    }
                    self.aligning_after_silence = false;
                }
                let value = self.pending.pop_front();
                if value.is_some() {
                    if !self.started {
                        if !self.begin_track() {
                            return None;
                        }
                    }
                    self.note_voice_sample();
                    self.buffering.store(false, Ordering::Relaxed);
                    if let Some(sample) = value {
                        let output = self.apply_normalization_gain(sample);
                        self.push_tap_sample(output);
                        return Some(output);
                    }
                }
                None
            }
            Err(std_mpsc::TryRecvError::Empty) => {
                self.decoder_session
                    .stream_stats
                    .synthetic_silence_samples
                    .fetch_add(1, Ordering::Relaxed);
                self.buffering.store(true, Ordering::Relaxed);
                Some(self.buffering_silence())
            }
            Err(std_mpsc::TryRecvError::Disconnected) => {
                if self.incomplete_end.load(Ordering::Acquire) {
                    return Some(self.wait_for_incomplete_end_recovery());
                }
                if !self.activated && self.decode_failed.load(Ordering::Acquire) {
                    // The mixer has reached this occurrence, but no PCM was produced.
                    // Activate ownership only; never publish Started/first-audio for this case.
                    self.activate();
                }
                self.exhausted = true;
                self.observe_consumed_gapless_eof();
                None
            }
        }
    }
}
impl QueuedSamples {
    // Drain the valid PCM first. Silence holds the current occurrence at its
    // last audible position until the service replaces or stops this voice.
    fn wait_for_incomplete_end_recovery(&mut self) -> f32 {
        if !self.exhausted {
            self.exhausted = true;
            let generation = self.generation;
            let seconds = self.clock.read(
                Instant::now(),
                &self.samples_played,
                f64::from(self.sample_rate) * f64::from(self.channels),
            );
            let _ = self.events.send(OutputEvent::Position {
                generation,
                seconds,
            });
            let _ = self.events.send(OutputEvent::Failed {
                generation,
                message: INCOMPLETE_HTTP_AUDIO.into(),
            });
        }
        self.buffering_silence()
    }

    // Only a disconnected producer with all real PCM consumed can establish EOF.
    // The successor hint scopes this diagnostic to queued handoff; final Ended
    // retains ownership of the final occurrence's completion observation.
    fn observe_consumed_gapless_eof(&self) {
        let next_generation = self.queued_successor_generation.load(Ordering::Acquire);
        if next_generation == 0 || next_generation == self.generation {
            return;
        }
        if let Some(position) = self.clean_consumed_eof_position() {
            let _ = self.events.send(OutputEvent::GaplessCompleted {
                from_generation: self.generation,
                to_generation: next_generation,
                position,
            });
        }
    }

    fn clean_consumed_eof_position(&self) -> Option<f64> {
        if !self.started
            || !self.exhausted
            || self.voice_samples == 0
            || self.cancelled.load(Ordering::Acquire)
            || self.decode_failed.load(Ordering::Acquire)
            || self.incomplete_end.load(Ordering::Acquire)
            || !self
                .decoder_session
                .decode_thread_finished
                .load(Ordering::Acquire)
        {
            return None;
        }
        let position = self.initial_position
            + self.voice_samples as f64
                / f64::from(self.sample_rate.max(1))
                / f64::from(self.channels.max(1));
        (position.is_finite() && position >= 0.0).then_some(position)
    }

    fn buffering_silence(&mut self) -> f32 {
        if !self.aligning_after_silence {
            self.alignment_phase = self.silence_phase;
        }
        self.aligning_after_silence = true;
        self.silence_phase = (self.silence_phase + 1) % self.channels.max(1);
        0.0
    }
    fn apply_normalization_gain(&mut self, sample: f32) -> f32 {
        let target_bits = self.normalization_gain_target.load(Ordering::Acquire) & !GAIN_ACTIVE;
        if target_bits != self.normalization_seen_target {
            self.normalization_seen_target = target_bits;
            self.normalization_ramp_start = self.normalization_current_gain;
            let milliseconds = self
                .normalization_ramp_ms
                .load(Ordering::Relaxed)
                .clamp(5, 250);
            let frames = (u64::from(self.sample_rate.max(1))
                .saturating_mul(u64::from(self.channels.max(1)))
                .saturating_mul(u64::from(milliseconds))
                / 1000)
                .clamp(1, u64::from(u32::MAX)) as u32;
            self.normalization_ramp_total = frames;
            self.normalization_ramp_remaining = frames;
        }
        // Tell the PCM tap what gain this sample carries so a passive loudness
        // meter can undo it; a ramp in progress marks the batch untrustworthy.
        self.tap_writer.set_applied_gain(
            (self.normalization_ramp_remaining == 0).then_some(self.normalization_current_gain),
        );
        if self.normalization_ramp_remaining > 0 {
            let target = f32::from_bits(self.normalization_seen_target).clamp(0.0, 2.0);
            let progressed = self
                .normalization_ramp_total
                .saturating_sub(self.normalization_ramp_remaining)
                .saturating_add(1);
            let fraction = progressed as f32 / self.normalization_ramp_total.max(1) as f32;
            self.normalization_current_gain =
                self.normalization_ramp_start + (target - self.normalization_ramp_start) * fraction;
            self.normalization_ramp_remaining -= 1;
            if self.normalization_ramp_remaining == 0 {
                self.normalization_current_gain = target;
            }
        }
        if sample.is_finite() {
            sample * self.normalization_current_gain
        } else {
            0.0
        }
    }

    fn note_voice_sample(&mut self) {
        self.silence_phase = (self.silence_phase + 1) % self.channels.max(1);
        self.voice_samples = self.voice_samples.saturating_add(1);
        if self.active_generation.load(Ordering::Relaxed) == self.generation {
            self.clock.note(self.voice_samples - 1);
            self.samples_played.fetch_add(1, Ordering::Release);
        }
    }

    fn push_tap_sample(&mut self, sample: f32) {
        let played_samples = self.voice_samples as f64;
        let frame_position = self.initial_position
            + played_samples / self.sample_rate.max(1) as f64 / self.channels.max(1) as f64;
        self.tap_writer
            .push_with_position(sample, Some(frame_position));
    }

    fn start_diagnostics(&self) -> Option<DecoderDiagnostics> {
        self.decoder_diagnostics
            .try_lock()
            .ok()
            .and_then(|value| value.clone())
            .map(|mut value| {
                value.startup_reserve = self.reserve_diagnostics.clone();
                value
            })
    }
    fn claim_handoff(&self) -> bool {
        self.decoder_session
            .preload_handoff
            .as_ref()
            .is_none_or(PreloadHandoff::activate)
    }

    fn activate(&mut self) -> bool {
        if !self.claim_handoff() {
            crate::stream_ahead::cancel_analysis(&self.cancelled);
            self.exhausted = true;
            return false;
        }
        let Some(_gate) = try_activation_gate(&self.activation_gate) else {
            crate::stream_ahead::cancel_analysis(&self.cancelled);
            self.exhausted = true;
            return false;
        };
        self.normalization_gain_target
            .fetch_or(GAIN_ACTIVE, Ordering::AcqRel);
        self.clock.reset(
            self.initial_position,
            &self.samples_played,
            &self.active_generation,
            self.generation,
        );
        self.activated = true;
        let activation = Activation {
            decoder_session: self.decoder_session.clone(),
            generation: self.generation,
            source: self.source.clone(),
            position: self.initial_position,
            end: self.end,
            cancel: self.cancelled.clone(),
            sample_rate: self.source_rate.load(Ordering::Relaxed),
            channels: self
                .source_channels
                .load(Ordering::Relaxed)
                .clamp(1, u16::MAX as u32) as u16,
            duration: {
                let duration = f64::from_bits(self.duration_bits.load(Ordering::Relaxed));
                duration.is_finite().then_some(duration)
            },
            decoder_diagnostics: self.start_diagnostics(),
            decode_failed: self.decode_failed.clone(),
            buffering: self.buffering.clone(),
            live_metadata: ActiveMetadata {
                rate: self.source_rate.clone(),
                channels: self.source_channels.clone(),
                duration: self.duration_bits.clone(),
                decoder: self.decoder_diagnostics.clone(),
            },
            normalization_gain_target: self.normalization_gain_target.clone(),
            normalization_ramp_ms: self.normalization_ramp_ms.clone(),
            normalization_plan: self.normalization_plan.clone(),
            replace_normalization_plan: self.replace_normalization_plan,
        };
        let _ = self.activation_tx.send(activation);
        true
    }
    fn reject_expired_first_pcm(&mut self, now: Instant) -> bool {
        let Some(gate) = self.decoder_session.first_pcm_gate(self.generation) else {
            return false;
        };
        if now < gate.deadline && !gate.boundary_claimed.load(Ordering::Acquire) {
            return false;
        }
        let notify = !gate.boundary_claimed.swap(true, Ordering::AcqRel);
        self.discard_startup_pcm(notify);
        true
    }

    fn discard_startup_pcm(&mut self, notify: bool) {
        // Suppress normal EOF and stop the producer before the service can
        // consume the deadline event. The watchdog and mixer share one claim.
        self.exhausted = true;
        self.decode_failed.store(true, Ordering::Release);
        crate::stream_ahead::cancel_analysis(&self.cancelled);
        if notify {
            let _ = self.events.send(OutputEvent::StartupDeadlineElapsed {
                generation: self.generation,
            });
        }
    }

    fn begin_track(&mut self) -> bool {
        if !self.activated {
            if !self.activate() {
                return false;
            }
        }
        // A queued source may have been repriced while it waited behind the
        // current track. Before its first audible sample, start at the latest
        // selected gain instead of ramping from the obsolete preload gain.
        let target_bits = self.normalization_gain_target.load(Ordering::Acquire) & !GAIN_ACTIVE;
        if target_bits != self.normalization_seen_target {
            let target = f32::from_bits(target_bits).clamp(0.0, 2.0);
            self.normalization_current_gain = target;
            self.normalization_seen_target = target_bits;
            self.normalization_ramp_start = target;
            self.normalization_ramp_total = 0;
            self.normalization_ramp_remaining = 0;
        }
        let first_pcm_at = if let Some(gate) = self.decoder_session.first_pcm_gate(self.generation)
        {
            if gate.boundary_claimed.swap(true, Ordering::AcqRel) {
                self.discard_startup_pcm(false);
                return false;
            }
            let now = Instant::now();
            if now >= gate.deadline {
                self.discard_startup_pcm(true);
                return false;
            }
            Some(now)
        } else {
            None
        };
        self.started = true;
        let duration = f64::from_bits(self.duration_bits.load(Ordering::Relaxed));
        let _ = self.events.send(OutputEvent::Started {
            generation: self.generation,
            first_pcm_at,
            duration: duration.is_finite().then_some(duration),
            sample_rate: self.source_rate.load(Ordering::Relaxed),
            channels: self
                .source_channels
                .load(Ordering::Relaxed)
                .clamp(1, u16::MAX as u32) as u16,
            decoder: self.start_diagnostics(),
        });
        true
    }
}
impl native_crossfade::Voice for QueuedSamples {
    fn buffered_frames(&mut self) -> usize {
        // Bound retained PCM to twelve seconds, the largest supported fade.
        let maximum = self.sample_rate as usize * self.channels as usize * 12;
        while self.pending.len() < maximum {
            match self.rx.try_recv() {
                Ok(block) => self.pending.extend(block),
                Err(_) => break,
            }
        }
        self.pending.len() / self.channels.max(1) as usize
    }

    fn read_frame(&mut self, output: &mut [f32]) -> Option<()> {
        for sample in output {
            *sample = self.next()?;
        }
        Some(())
    }
}

/// Single rodio source that may overlap one already-decoded queued voice.
/// Its per-voice pulls retain independent normalization and PCM tap writers.
struct NativeCrossfadeSource {
    primary: Option<QueuedSamples>,
    queued: Arc<std::sync::Mutex<Option<QueuedCrossfade>>>,
    available: Arc<AtomicBool>,
    in_progress: Arc<AtomicBool>,
    transition: Option<native_crossfade::TransitionMixer<QueuedSamples, QueuedSamples>>,
    transition_event: Option<(u64, u64, UnboundedSender<OutputEvent>, u64)>,
    frame: Vec<f32>,
    frame_index: usize,
    ended: bool,
    channels: u16,
    rate: u32,
}

struct QueuedCrossfade {
    source: QueuedSamples,
    seconds: u8,
    manual: Option<ManualCrossfade>,
}

struct ManualCrossfade {
    seconds: u8,
    claimed: Arc<AtomicBool>,
}

impl NativeCrossfadeSource {
    fn new(
        primary: QueuedSamples,
        queued: Arc<std::sync::Mutex<Option<QueuedCrossfade>>>,
        available: Arc<AtomicBool>,
        in_progress: Arc<AtomicBool>,
    ) -> Self {
        let channels = primary.channels;
        let rate = primary.sample_rate;
        Self {
            primary: Some(primary),
            queued,
            available,
            in_progress,
            transition: None,
            transition_event: None,
            frame: vec![0.0; usize::from(channels)],
            frame_index: usize::from(channels),
            ended: false,
            channels,
            rate,
        }
    }

    fn begin_if_ready(&mut self) {
        use native_crossfade::Voice;
        if !self.available.load(Ordering::Acquire) {
            return;
        }
        let Some(primary) = self.primary.as_mut() else {
            return;
        };
        let check_every = u64::from(self.channels.max(1)) * u64::from((self.rate / 200).max(1));
        if primary.voice_samples % check_every != 0 || primary.silence_phase != 0 {
            return;
        }
        let Ok(mut queued) = self.queued.try_lock() else {
            return;
        };
        let Some(next) = queued.as_mut() else {
            return;
        };
        if next.source.cancelled.load(Ordering::Acquire) {
            queued.take();
            self.available.store(false, Ordering::Release);
            return;
        }
        // Failed preloads are retained for the normal selection/recovery path;
        // never fade away a healthy outgoing voice into a known-bad decoder.
        if next.source.decode_failed.load(Ordering::Acquire)
            || next.source.incomplete_end.load(Ordering::Acquire)
        {
            return;
        }
        let manual = next
            .manual
            .as_ref()
            .filter(|fade| !fade.claimed.load(Ordering::Acquire));
        let seconds = manual.map_or(next.seconds, |fade| fade.seconds);
        if seconds == 0 {
            return;
        }
        // Natural fades wait for verified EOF. A skip can start earlier once
        // the overlap has been decoded for both voices.
        let outgoing_buffered = primary.buffered_frames();
        let outgoing_finished = primary
            .decoder_session
            .decode_thread_finished
            .load(Ordering::Acquire);
        if (manual.is_none() && !outgoing_finished)
            || primary.decode_failed.load(Ordering::Acquire)
            || primary.incomplete_end.load(Ordering::Acquire)
        {
            return;
        }
        let outgoing_duration = f64::from_bits(primary.duration_bits.load(Ordering::Acquire));
        let incoming_duration = f64::from_bits(next.source.duration_bits.load(Ordering::Acquire));
        let frames =
            native_crossfade::fade_frames(seconds, outgoing_duration, incoming_duration, self.rate)
                .or_else(|| manual.map(|_| u64::from(seconds) * u64::from(self.rate)));
        let Some(mut frames) = frames else {
            return;
        };
        if manual.is_some() {
            if outgoing_finished {
                frames = frames.min(outgoing_buffered as u64);
            }
            if outgoing_buffered < frames as usize
                || next.source.buffered_frames() < frames as usize
            {
                return;
            }
        } else {
            let played_frames = primary.voice_samples / u64::from(self.channels.max(1));
            let total_frames = ((outgoing_duration - primary.initial_position).max(0.0)
                * f64::from(self.rate)) as u64;
            if played_frames < total_frames.saturating_sub(frames)
                || next.source.buffered_frames() < frames as usize
            {
                return;
            }
            frames = frames.min(total_frames.saturating_sub(played_frames));
        }
        if frames < 2 {
            return;
        }
        // A producer can fail or be canceled while its buffered blocks are
        // drained; recheck ownership immediately before claiming the voice.
        if next.source.decode_failed.load(Ordering::Acquire)
            || next.source.incomplete_end.load(Ordering::Acquire)
            || next.source.cancelled.load(Ordering::Acquire)
        {
            return;
        }
        if manual.is_some_and(|fade| fade.claimed.swap(true, Ordering::AcqRel)) {
            return;
        }
        if !next.source.claim_handoff() {
            crate::stream_ahead::cancel_analysis(&next.source.cancelled);
            queued.take();
            self.available.store(false, Ordering::Release);
            return;
        }
        let next = queued.take().expect("queued source was checked");
        self.available.store(false, Ordering::Release);
        let primary = self.primary.take().expect("primary source was checked");
        let from_generation = primary.generation;
        let to_generation = next.source.generation;
        let events = primary.events.clone();
        self.in_progress.store(true, Ordering::Release);
        let _ = events.send(OutputEvent::CrossfadeStarted {
            from_generation,
            to_generation,
        });
        self.transition_event = Some((from_generation, to_generation, events, 0));
        self.transition = native_crossfade::TransitionMixer::new(
            primary,
            next.source,
            usize::from(self.channels),
            frames,
        );
    }
}

impl Iterator for NativeCrossfadeSource {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        if self.frame_index < self.frame.len() {
            let sample = self.frame[self.frame_index];
            self.frame_index += 1;
            return Some(sample);
        }
        if self.transition.is_none() {
            self.begin_if_ready();
        }
        if let Some(transition) = self.transition.as_mut() {
            let (available, event) = transition.next_frame(&mut self.frame);
            if let Some((from_generation, to_generation, events, emitted_frames)) =
                self.transition_event.as_mut()
            {
                *emitted_frames += 1;
                if *emitted_frames == 1
                    || *emitted_frames % u64::from((self.rate / 4).max(1)) == 0
                    || matches!(event, Some(native_crossfade::TransitionEvent::Finished))
                {
                    let _ = events.send(OutputEvent::CrossfadeProgress {
                        from_generation: *from_generation,
                        to_generation: *to_generation,
                        progress: transition.progress(),
                    });
                }
            }
            if matches!(event, Some(native_crossfade::TransitionEvent::Finished)) {
                self.in_progress.store(false, Ordering::Release);
                self.transition_event = None;
                let (outgoing, incoming) = self
                    .transition
                    .take()
                    .expect("transition exists")
                    .into_voices();
                crate::stream_ahead::cancel_analysis(&outgoing.cancelled);
                self.primary = Some(incoming);
            }
            if available {
                self.frame_index = 1;
                return self.frame.first().copied();
            }
            self.in_progress.store(false, Ordering::Release);
            self.ended = true;
            return None;
        }
        let primary = self.primary.as_mut()?;
        if let Some(sample) = primary.next() {
            return Some(sample);
        }
        // If the incoming voice was not fully buffered in time, retain the
        // original gapless behavior and start it only when the old voice ends.
        let next = if self.available.load(Ordering::Acquire) {
            let Ok(mut queued) = self.queued.try_lock() else {
                // Retry only after an entire device frame, preserving the
                // channel lane of the next occurrence under lock contention.
                self.frame.fill(0.0);
                self.frame_index = 1;
                return Some(0.0);
            };
            let next = queued.take();
            self.available.store(false, Ordering::Release);
            next
        } else {
            None
        };
        if let Some(next) = next {
            self.primary = Some(next.source);
            return self.next();
        }
        self.ended = true;
        None
    }
}

impl Drop for NativeCrossfadeSource {
    fn drop(&mut self) {
        if let Some(primary) = self.primary.take() {
            if !self.ended {
                crate::stream_ahead::cancel_analysis(&primary.cancelled);
            }
        }
        if let Some(transition) = self.transition.take() {
            let (outgoing, incoming) = transition.into_voices();
            if !self.ended {
                crate::stream_ahead::cancel_analysis(&outgoing.cancelled);
                crate::stream_ahead::cancel_analysis(&incoming.cancelled);
            }
        }
        if let Ok(mut slot) = self.queued.try_lock() {
            if let Some(queued) = slot.take() {
                crate::stream_ahead::cancel_analysis(&queued.source.cancelled);
            }
        }
        self.available.store(false, Ordering::Release);
        self.in_progress.store(false, Ordering::Release);
    }
}

impl Source for NativeCrossfadeSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> NonZeroU16 {
        NonZeroU16::new(self.channels).unwrap()
    }
    fn sample_rate(&self) -> NonZeroU32 {
        NonZeroU32::new(self.rate).unwrap()
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

impl Source for QueuedSamples {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> NonZeroU16 {
        NonZeroU16::new(self.channels).unwrap()
    }
    fn sample_rate(&self) -> NonZeroU32 {
        NonZeroU32::new(self.sample_rate).unwrap()
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

#[cfg(test)]
fn decode_to_blocks(
    source: AudioSource,
    position: f64,
    end: Option<f64>,
    output_rate: u32,
    output_channels: u16,
    tx: std_mpsc::SyncSender<Vec<f32>>,
    samples: Arc<AtomicU64>,
    sample_rate_out: Arc<std::sync::atomic::AtomicU32>,
    channels_out: Arc<std::sync::atomic::AtomicU32>,
    duration_out: Arc<AtomicU64>,
    cancelled: Arc<AtomicBool>,
) -> Result<(), String> {
    let session = Arc::new(DecoderSession::default());
    session.bind(&cancelled);
    decode_with_session(
        source,
        position,
        end,
        output_rate,
        output_channels,
        tx,
        samples,
        sample_rate_out,
        channels_out,
        duration_out,
        cancelled,
        session,
    )
}

pub fn decode_with_session(
    source: AudioSource,
    position: f64,
    end: Option<f64>,
    output_rate: u32,
    output_channels: u16,
    tx: std_mpsc::SyncSender<Vec<f32>>,
    samples: Arc<AtomicU64>,
    sample_rate_out: Arc<std::sync::atomic::AtomicU32>,
    channels_out: Arc<std::sync::atomic::AtomicU32>,
    duration_out: Arc<AtomicU64>,
    cancelled: Arc<AtomicBool>,
    session: Arc<DecoderSession>,
) -> Result<(), String> {
    decode_with_session_and_diagnostics(
        source,
        position,
        end,
        output_rate,
        output_channels,
        tx,
        samples,
        sample_rate_out,
        channels_out,
        duration_out,
        None,
        cancelled,
        session,
    )
}

/// A synthetic archive file server for tests: where it listens and its certificate.
#[cfg(test)]
const ARCHIVE_TEST_HOST: &str = "synthetic.us.archive.org";
#[cfg(test)]
static ARCHIVE_TEST_SERVER: std::sync::Mutex<Option<(std::net::SocketAddr, Vec<u8>)>> =
    std::sync::Mutex::new(None);

pub fn decode_with_session_and_diagnostics(
    source: AudioSource,
    position: f64,
    end: Option<f64>,
    output_rate: u32,
    output_channels: u16,
    tx: impl Into<crate::radio_delay::Sender>,
    samples: Arc<AtomicU64>,
    sample_rate_out: Arc<std::sync::atomic::AtomicU32>,
    channels_out: Arc<std::sync::atomic::AtomicU32>,
    duration_out: Arc<AtomicU64>,
    diagnostics_out: Option<Arc<std::sync::Mutex<Option<DecoderDiagnostics>>>>,
    cancelled: Arc<AtomicBool>,
    session: Arc<DecoderSession>,
) -> Result<(), String> {
    let tx = tx.into();
    let decode_started = Instant::now();
    let seek_position = burrata_core::playback_policy::position_duration(position)?;
    let initial_samples = position * f64::from(output_rate) * f64::from(output_channels);
    if !initial_samples.is_finite() || initial_samples >= u64::MAX as f64 {
        return Err("Playback position exceeds the decoder sample clock".into());
    }
    let reader_bytes_at_start = session.stream_stats.bytes_read.load(Ordering::Relaxed);
    let public_radio = is_public_radio(&source);
    if public_radio && (!source.is_http() || !source.headers.is_empty() || source.cenc.is_some()) {
        return Err("Invalid directory radio input".into());
    }
    let use_ffmpeg = should_use_ffmpeg_for_source(&source);
    if requests_opus_head_gain_policy(&source) && !use_ffmpeg {
        return Err(
            "The qualified Ogg Opus decoder policy is incomplete; replay the track to refresh it"
                .into(),
        );
    }
    #[cfg(any(test, feature = "test-support"))]
    let use_ffmpeg = {
        let valid_loopback_opus = has_finite_opus_webm_hint(&source)
            && url::Url::parse(&source.input).ok().is_some_and(|url| {
                url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "[::1]"))
            });
        let legacy_opus = session.force_legacy_opus_probe.load(Ordering::Relaxed)
            && (is_finite_remote_opus_webm(&source) || valid_loopback_opus);
        let loopback_opus =
            session.force_loopback_opus_ffmpeg.load(Ordering::Relaxed) && valid_loopback_opus;
        (use_ffmpeg || loopback_opus) && !legacy_opus
    };
    if use_ffmpeg {
        let hint = source.decoder_hint.as_ref();
        let duration = hint
            .and_then(|hint| hint.duration_seconds)
            .filter(|value| value.is_finite() && *value > 0.0);
        duration_out.store(duration.unwrap_or(f64::NAN).to_bits(), Ordering::Relaxed);
        sample_rate_out.store(output_rate, Ordering::Relaxed);
        channels_out.store(output_channels as u32, Ordering::Relaxed);
        if let Some(diagnostics_out) = diagnostics_out.as_ref() {
            *diagnostics_out.lock().unwrap_or_else(|e| e.into_inner()) = Some(DecoderDiagnostics {
                startup_reserve: None,
                failed_native_attempt: None,
                decoder_kind: "ffmpeg".into(),
                codec_hint: hint.and_then(|hint| hint.codec.clone()),
                opened: None,
                content_type: hint.and_then(|hint| hint.mime_type.clone()),
                input_content_length: hint.and_then(|hint| hint.content_length),
                content_range_total: None,
                bytes_read: 0,
                bytes_received: 0,
                sample_rate: output_rate,
                channels: output_channels,
                total_duration_seconds: duration,
                reader_setup_ms: None,
                decoder_setup_ms: None,
                first_decoded_block_ms: None,
                reader_reused: false,
                decoder_reused: false,
            });
        }
        return decode_ffmpeg_with_diagnostics(
            source,
            position,
            end,
            output_rate,
            output_channels,
            tx,
            &session,
            sample_rate_out,
            channels_out,
            duration_out,
            cancelled,
            diagnostics_out,
            decode_started,
        );
    }
    #[cfg(all(any(test, feature = "test-support"), feature = "experimental-opus"))]
    if std::env::var_os("BURRATA_FORCE_FFMPEG").is_some() {
        prepare_ffmpeg_fallback_diagnostics(
            diagnostics_out.as_ref(),
            &source,
            output_rate,
            output_channels,
            None,
        );
        return decode_ffmpeg_with_diagnostics(
            source,
            position,
            end,
            output_rate,
            output_channels,
            tx,
            &session,
            sample_rate_out,
            channels_out,
            duration_out,
            cancelled,
            diagnostics_out.clone(),
            decode_started,
        );
    }
    let mut cached = match session.lock_decoder(&cancelled) {
        Ok(decoder) => decoder,
        Err(_) if cancelled.load(Ordering::Relaxed) => return Ok(()),
        Err(error) => return Err(error),
    };
    if cancelled.load(Ordering::Relaxed) {
        return Ok(());
    }
    if session.storage_faults.get().is_some() {
        return Err("Local playback storage failed".into());
    }
    session
        .stream_stats
        .pcm_produced_samples
        .store(0, Ordering::Relaxed);
    session
        .stream_stats
        .synthetic_silence_samples
        .store(0, Ordering::Relaxed);
    // The cached decoder and its file survive a seek before the first
    // quarter-second of PCM. Keep the deferred start with them.
    let mut prefix_ready = false;
    let reused = cached.is_some();
    let mut reader_setup_ms = None;
    let mut decoder_setup_ms = None;
    let mut head = None;
    let mut source_stream_info: Option<(
        Option<u64>,
        Option<String>,
        Option<u64>,
        Arc<AtomicU64>,
        Arc<AtomicU64>,
    )> = None;
    if cached.is_none() {
        let ffmpeg_fallback = source.clone();
        let input = source.input.clone();
        let bytes_read = Arc::new(AtomicU64::new(0));
        let reader_setup_started = Instant::now();
        let (reader, byte_len, content_type, range_total, received): (
            Box<dyn ReadSeekSend>,
            Option<u64>,
            Option<String>,
            Option<u64>,
            Arc<AtomicU64>,
        ) = if source.is_http() {
            let rt = network_runtime()?;
            let uri = reqwest::Url::parse(&input).map_err(|e| e.to_string())?;
            let headers = source.headers.clone();
            let verified_length = source
                .decoder_hint
                .as_ref()
                .and_then(|hint| hint.content_length);
            let ahead = session
                .ahead
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let storage_faults = session.storage_faults.clone();
            let stream_stats = session.stream_stats.clone();
            stream_stats.network_reader.store(true, Ordering::Relaxed);
            let transport = source.transport;
            let reader = await_remote_reader_setup(
                rt,
                cancelled.clone(),
                session.startup_deadline(),
                async move {
                    use stream_download::http::reqwest as stream_reqwest;
                    use stream_download::{
                        http::HttpStream, storage::adaptive::AdaptiveStorageProvider, Settings,
                        StreamDownload,
                    };
                    let mut builder = stream_reqwest::Client::builder();
                    if is_buffered_audio_relay(&input) {
                        builder = builder.no_proxy();
                    }
                    #[cfg(target_os = "android")]
                    {
                        // reqwest's platform verifier needs JNI initialisation that this
                        // engine never has; verify against the system CA bundle instead.
                        builder = android_tls_roots(builder);
                    }
                    #[cfg(test)]
                    if uri.host_str() == Some(ARCHIVE_TEST_HOST) {
                        if let Some((address, ca)) = ARCHIVE_TEST_SERVER.lock().unwrap().clone() {
                            builder = builder
                                .resolve(ARCHIVE_TEST_HOST, address)
                                .add_root_certificate(
                                    stream_reqwest::Certificate::from_pem(&ca)
                                        .map_err(|_| "Invalid synthetic test root")?,
                                );
                        }
                    }
                    #[cfg(any(test, feature = "test-support"))]
                    {
                        if let Some((address, ca)) =
                            burrata_providers::acquisition::playback_test_transport::trusted_fixture(
                                &uri,
                            )
                        {
                            builder = builder
                                .no_proxy()
                                .resolve(uri.host_str().unwrap(), address)
                                .add_root_certificate(
                                    stream_reqwest::Certificate::from_pem(&ca)
                                        .map_err(|_| "Invalid synthetic test root")?,
                                );
                        }
                    }
                    // Test fixtures must not route literal loopback requests through host proxies.
                    #[cfg(any(test, feature = "test-support"))]
                    if matches!(uri.host_str(), Some("127.0.0.1") | Some("[::1]")) {
                        builder = builder.no_proxy();
                    }
                    let mut map = stream_reqwest::header::HeaderMap::new();
                    for (name, value) in headers {
                        let name = stream_reqwest::header::HeaderName::from_bytes(name.as_bytes())
                            .map_err(|e| e.to_string())?;
                        let value = stream_reqwest::header::HeaderValue::from_str(&value)
                            .map_err(|e| e.to_string())?;
                        map.insert(name, value);
                    }
                    builder = burrata_providers::restrict_client!(
                        stream_download::http::reqwest,
                        transport,
                        builder
                    )
                    .connect_timeout(Duration::from_secs(10))
                    .default_headers(map);
                    let client = builder.build().map_err(|e| e.to_string())?;
                    let uri =
                        stream_reqwest::Url::parse(uri.as_str()).map_err(|e| e.to_string())?;
                    let stream = HttpStream::new(
                        native_http::NativeHttpClient::new(client)
                            .with_verified_length(verified_length)
                            .with_public_radio(public_radio),
                        uri,
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                    let content_type = stream
                        .content_type()
                        .as_ref()
                        .map(|mime| format!("{}/{}", mime.r#type, mime.subtype));
                    let range_total = content_range_total(stream.header("content-range"));
                    let received = Arc::new(AtomicU64::new(0));
                    let progress = received.clone();
                    let local = crate::stream_ahead::PlaybackStorage::default();
                    let prefix = Arc::new(AtomicU64::new(0));
                    let contiguous = prefix.clone();
                    // Live radio must not grow a temporary file for the entire listening session.
                    let storage = AdaptiveStorageProvider::new(
                        storage_fault::Observed {
                            inner: local.clone(),
                            faults: storage_faults,
                        },
                        std::num::NonZeroUsize::new(2 * 1024 * 1024).unwrap(),
                    );
                    let reader = StreamDownload::from_stream(
                        stream,
                        storage,
                        Settings::default()
                            .prefetch_bytes(32 * 1024)
                            .fail_on_stream_error()
                            .on_progress(move |_stream, state, _| {
                                crate::stream_ahead::advance_prefix(&contiguous, &state);
                                progress.fetch_max(state.current_chunk.end, Ordering::Relaxed);
                                let end = state.current_chunk.end;
                                let old = stream_stats
                                    .downloaded_range_end
                                    .swap(end, Ordering::Relaxed);
                                if end != old {
                                    stream_stats
                                        .last_progress
                                        .store(stream_stats.ms() + 1, Ordering::Relaxed);
                                }
                            }),
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                    let byte_len = reader.content_length();
                    Ok::<_, String>((
                        reader,
                        byte_len,
                        content_type,
                        range_total,
                        received,
                        local,
                        prefix,
                        ahead,
                    ))
                },
            )?;
            let (reader, byte_len, content_type, range_total, received, local, prefix, ahead) =
                reader;
            if let Some((job, reserve)) = ahead {
                let stop = cancelled.clone();
                *session.prefix_start.lock().unwrap() = Some(Box::new(move || {
                    let _ = crate::stream_ahead::start(job, local, byte_len, prefix, stop, reserve);
                }));
            }
            *session
                .http_download
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(reader.handle());
            let download_cancel = reader.cancellation_token();
            let abort = download_cancel.clone();
            let finished = download_cancel.clone();
            register_download_cancellation(
                rt,
                &session,
                move || abort.cancel(),
                move || finished.is_cancelled(),
            );
            (
                Box::new(reader),
                byte_len,
                content_type,
                range_total,
                received,
            )
        } else {
            let file = burrata_core::local_source::open(std::path::Path::new(&input))
                .map_err(|e| format!("could not open audio file: {e}"))?;
            let byte_len = file.metadata().ok().map(|metadata| metadata.len());
            (Box::new(file), byte_len, None, None, bytes_read.clone())
        };
        reader_setup_ms = Some(reader_setup_started.elapsed().as_millis() as u64);
        let (reader, opened_head) = HeadReader::new(reader);
        head = Some((opened_head, byte_len));
        let counted_reader: Box<dyn ReadSeekSend> = Box::new(TimedStreamReader {
            inner: CountingReader {
                inner: Box::new(reader),
                bytes_read: bytes_read.clone(),
            },
            stats: session.stream_stats.clone(),
        });
        source_stream_info = Some((byte_len, content_type, range_total, bytes_read, received));
        let decoder_setup_started = Instant::now();
        *cached = Some(
            match build_native_decoder(BufReader::new(counted_reader), byte_len) {
                Ok(decoder) => decoder,
                Err(error) => {
                    if session.storage_faults.get().is_some() {
                        return Err("Local playback storage failed".into());
                    }
                    if session.http_download_failed() {
                        return Err(INCOMPLETE_HTTP_AUDIO.into());
                    }
                    prepare_ffmpeg_fallback_diagnostics(
                        diagnostics_out.as_ref(),
                        &ffmpeg_fallback,
                        output_rate,
                        output_channels,
                        Some(failed_native_attempt(
                            FailedNativeAttemptReason::DecoderSetup,
                            &session,
                            decode_started,
                            reader_setup_ms,
                            Some(decoder_setup_started.elapsed().as_millis() as u64),
                            reader_bytes_at_start,
                        )),
                    );
                    return decode_ffmpeg_with_diagnostics(
                        ffmpeg_fallback,
                        position,
                        end,
                        output_rate,
                        output_channels,
                        tx,
                        &session,
                        sample_rate_out,
                        channels_out,
                        duration_out,
                        cancelled,
                        diagnostics_out.clone(),
                        decode_started,
                    )
                    .map_err(|fallback| {
                        format!(
                    "audio decoder rejected input ({error}); ffmpeg fallback failed: {fallback}"
                )
                    });
                }
            },
        );
        decoder_setup_ms = Some(decoder_setup_started.elapsed().as_millis() as u64);
    }
    let decoder = cached.as_mut().expect("decoder initialized");
    let decoder_failure = decoder.failure_handle();
    let sample_rate = decoder.sample_rate().get();
    let channels = decoder.channels().get();
    let duration = decoder.total_duration().map(|v| v.as_secs_f64());
    // Always finished, so the bytes kept while opening are freed.
    let opened = head.and_then(|(head, byte_len)| head.finish(byte_len, duration));
    if let Some(refusal) = session.refused_format(opened.as_ref()) {
        *cached = None;
        return Err(refusal);
    }
    if let Some(diagnostics_out) = diagnostics_out.as_ref() {
        let decoder_kind = match decoder {
            NativeDecoder::Rodio(_) => "rodio",
            #[cfg(feature = "experimental-opus")]
            NativeDecoder::Opus(_) => "experimental-opus",
        };
        let mut diagnostics = if reused {
            session
                .cached_diagnostics
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .unwrap_or_else(|| DecoderDiagnostics {
                    startup_reserve: None,
                    failed_native_attempt: None,
                    decoder_kind: decoder_kind.to_owned(),
                    codec_hint: source
                        .decoder_hint
                        .as_ref()
                        .and_then(|hint| hint.codec.clone()),
                    opened: None,
                    content_type: source
                        .decoder_hint
                        .as_ref()
                        .and_then(|hint| hint.mime_type.clone()),
                    input_content_length: source
                        .decoder_hint
                        .as_ref()
                        .and_then(|hint| hint.content_length),
                    content_range_total: None,
                    bytes_read: 0,
                    bytes_received: 0,
                    sample_rate,
                    channels,
                    total_duration_seconds: duration,
                    reader_setup_ms: None,
                    decoder_setup_ms: None,
                    first_decoded_block_ms: None,
                    reader_reused: true,
                    decoder_reused: true,
                })
        } else {
            let (content_length, content_type, range_total, bytes_read, bytes_received) =
                source_stream_info.as_ref().map_or(
                    (
                        source
                            .decoder_hint
                            .as_ref()
                            .and_then(|hint| hint.content_length),
                        source
                            .decoder_hint
                            .as_ref()
                            .and_then(|hint| hint.mime_type.clone()),
                        None,
                        0,
                        0,
                    ),
                    |(length, kind, total, read, received)| {
                        (
                            *length,
                            kind.clone(),
                            *total,
                            read.load(Ordering::Relaxed),
                            received.load(Ordering::Relaxed),
                        )
                    },
                );
            DecoderDiagnostics {
                startup_reserve: None,
                failed_native_attempt: None,
                decoder_kind: decoder_kind.to_owned(),
                codec_hint: source
                    .decoder_hint
                    .as_ref()
                    .and_then(|hint| hint.codec.clone()),
                opened,
                content_type,
                input_content_length: content_length,
                content_range_total: range_total,
                bytes_read,
                bytes_received,
                sample_rate,
                channels,
                total_duration_seconds: duration,
                reader_setup_ms,
                decoder_setup_ms,
                first_decoded_block_ms: None,
                reader_reused: false,
                decoder_reused: false,
            }
        };
        diagnostics.reader_reused = reused;
        diagnostics.decoder_reused = reused;
        // Do not expose the previous decode's first-block time while this seek warms up.
        diagnostics.first_decoded_block_ms = None;
        diagnostics.reader_setup_ms = reader_setup_ms;
        diagnostics.decoder_setup_ms = decoder_setup_ms;
        *session
            .cached_diagnostics
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(diagnostics.clone());
        *diagnostics_out.lock().unwrap_or_else(|e| e.into_inner()) = Some(diagnostics);
    }
    let seek_error = if reused || position > 0.0 {
        decoder.try_seek(seek_position).err()
    } else {
        None
    };
    if let Some(seek_error) = seek_error {
        if cancelled.load(Ordering::Relaxed) {
            return Ok(());
        }
        if session.storage_faults.get().is_some() {
            return Err("Local playback storage failed".into());
        }
        if session.http_download_failed() {
            return Err(INCOMPLETE_HTTP_AUDIO.into());
        }
        let seek_reason = seek_error
            .to_string()
            .split_whitespace()
            .map(|part| {
                if part.contains("http://")
                    || part.contains("https://")
                    || part.contains("file://")
                    || part.trim_start_matches(['(', '\"', '\'']).starts_with('/')
                {
                    "[source]"
                } else {
                    part
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(250)
            .collect::<String>();
        *cached = None;
        drop(cached);
        prepare_ffmpeg_fallback_diagnostics(
            diagnostics_out.as_ref(),
            &source,
            output_rate,
            output_channels,
            Some(failed_native_attempt(
                FailedNativeAttemptReason::Seek,
                &session,
                decode_started,
                reader_setup_ms,
                decoder_setup_ms,
                reader_bytes_at_start,
            )),
        );
        return decode_ffmpeg_with_diagnostics(
            source,
            position,
            end,
            output_rate,
            output_channels,
            tx,
            &session,
            sample_rate_out,
            channels_out,
            duration_out,
            cancelled,
            diagnostics_out.clone(),
            decode_started,
        )
        .map_err(|error| {
            format!("decoder could not seek to {position:.3}s ({seek_reason}); ffmpeg fallback failed: {error}")
        });
    }
    duration_out.store(duration.unwrap_or(f64::NAN).to_bits(), Ordering::Relaxed);
    sample_rate_out.store(sample_rate, Ordering::Relaxed);
    channels_out.store(channels as u32, Ordering::Relaxed);
    let decoder = continuous_resample::ContinuousSourceIterator::new(
        decoder,
        NonZeroU16::new(output_channels).unwrap(),
        NonZeroU32::new(output_rate).unwrap(),
    );
    let mut decoded_samples = initial_samples as u64;
    let mut sent_samples = 0u64;
    let mut block = Vec::with_capacity(4096);
    let mut first_block_recorded = false;
    for sample in decoder {
        if cancelled.load(Ordering::Relaxed) {
            return Ok(());
        }
        if end.is_some_and(|end| {
            decoded_samples as f64 / (output_rate as f64 * output_channels as f64) >= end
        }) {
            break;
        }
        block.push(sample);
        decoded_samples = decoded_samples.saturating_add(1);
        if block.len() == 4096 {
            if session.storage_faults.get().is_some() {
                return Err("Local playback storage failed".into());
            }
            sent_samples += block.len() as u64;
            if !first_block_recorded {
                if let Some(diagnostics_out) = diagnostics_out.as_ref() {
                    if let Some(diagnostics) = diagnostics_out
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_mut()
                    {
                        diagnostics.first_decoded_block_ms =
                            Some(decode_started.elapsed().as_millis() as u64);
                    }
                }
                first_block_recorded = true;
            }
            if tx.send(std::mem::take(&mut block)).is_err() {
                return Ok(());
            }
            session
                .stream_stats
                .pcm_produced_samples
                .store(sent_samples, Ordering::Relaxed);
            // Avoid spawning early. The worker checks remaining playable PCM.
            if !prefix_ready
                && sent_samples >= u64::from(output_rate) * u64::from(output_channels) / 4
            {
                prefix_ready = true;
                if let Some(start) = session.prefix_start.lock().unwrap().take() {
                    session.schedule_ahead(Some(start));
                }
            }
            block = Vec::with_capacity(4096);
        }
    }
    if cancelled.load(Ordering::Relaxed) {
        return Ok(());
    }
    if session.storage_faults.get().is_some() {
        return Err("Local playback storage failed".into());
    }
    let download_failed = session.http_download_failed();
    if let Some(error) = decoder_failure
        .filter(|_| !download_failed)
        .and_then(|failure| failure.lock().unwrap_or_else(|e| e.into_inner()).take())
    {
        *cached = None;
        drop(cached);
        let fallback_position =
            position.max(0.0) + sent_samples as f64 / (output_rate as f64 * output_channels as f64);
        prepare_ffmpeg_fallback_diagnostics(
            diagnostics_out.as_ref(),
            &source,
            output_rate,
            output_channels,
            Some(failed_native_attempt(
                FailedNativeAttemptReason::Decode,
                &session,
                decode_started,
                reader_setup_ms,
                decoder_setup_ms,
                reader_bytes_at_start,
            )),
        );
        return decode_ffmpeg_with_diagnostics(
            source,
            fallback_position,
            end,
            output_rate,
            output_channels,
            tx,
            &session,
            sample_rate_out,
            channels_out,
            duration_out,
            cancelled,
            diagnostics_out.clone(),
            decode_started,
        )
        .map_err(|fallback| {
            format!("Opus decoder failed ({error}); ffmpeg fallback failed: {fallback}")
        });
    }
    if !block.is_empty() {
        if !first_block_recorded {
            if let Some(diagnostics_out) = diagnostics_out.as_ref() {
                if let Some(diagnostics) = diagnostics_out
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_mut()
                {
                    diagnostics.first_decoded_block_ms =
                        Some(decode_started.elapsed().as_millis() as u64);
                }
            }
        }
        let _ = tx.send(block);
    }
    tx.finish();
    let decoded_end =
        decoded_samples as f64 / (f64::from(output_rate) * f64::from(output_channels));
    if source.is_http()
        && match end {
            Some(end) => chapter_ended_early(decoded_end, end),
            None => {
                download_failed
                    || duration.is_some_and(|duration| recording_ended_early(decoded_end, duration))
            }
        }
    {
        return Err(INCOMPLETE_HTTP_AUDIO.into());
    }
    duration_out.store(decoded_end.to_bits(), Ordering::Release);
    let _ = (samples, source.ffmpeg);
    Ok(())
}

// Media servers supply a private loopback lease and frequently omit a codec.
// Restrict container-only routing to those exact leases. Ordinary HTTP inputs
// still require the existing verified codec hints.
fn server_demuxer(source: &AudioSource) -> Option<&'static str> {
    let hint = source.decoder_hint.as_ref()?;
    if hint.has_video
        || hint.content_length? == 0
        || !(8.0..=crate::stream_analysis::MAX_TRACK_SECONDS).contains(&hint.duration_seconds?)
    {
        return None;
    }
    let url = url::Url::parse(&source.input).ok()?;
    if url.scheme() != "http"
        || !matches!(url.host_str(), Some("127.0.0.1" | "[::1]"))
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let token = url
        .path()
        .strip_prefix("/jellyfin-audio/")
        .or_else(|| url.path().strip_prefix("/subsonic-audio/"))?;
    if token.len() != 32 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match hint
        .mime_type
        .as_deref()?
        .split(';')
        .next()?
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "audio/mp4" | "audio/x-m4a" | "audio/m4a" => Some("mov"),
        "audio/webm" => Some("matroska"),
        "audio/opus" | "audio/ogg" | "application/ogg" => Some("ogg"),
        _ => None,
    }
}

pub(crate) fn ahead_demuxer(source: &AudioSource) -> Option<&'static str> {
    server_demuxer(source).or_else(
        || match source.decoder_hint.as_ref()?.mime_type.as_deref()? {
            "audio/webm" => Some("matroska"),
            "audio/mp4" => Some("mov"),
            _ => None,
        },
    )
}

/// FFmpeg options that open `source` with its own request headers.
pub(crate) fn ffmpeg_input_options(source: &AudioSource) -> Vec<String> {
    let mut options = Vec::new();
    if cfg!(target_os = "android") && source.input.starts_with("https://") {
        // The bundled OpenSSL build must verify peers against the CA bundle in SSL_CERT_FILE.
        options.extend(["-tls_verify".into(), "1".into()]);
    }
    for (name, value) in &source.headers {
        if name.eq_ignore_ascii_case("user-agent") {
            options.extend(["-user_agent".into(), value.clone()]);
        }
    }
    let header_block = source
        .headers
        .iter()
        .filter(|(name, _)| !name.eq_ignore_ascii_case("user-agent"))
        .map(|(name, value)| format!("{name}: {value}\r\n"))
        .collect::<String>();
    if !header_block.is_empty() {
        options.extend(["-headers".into(), header_block]);
    }
    options
}

/// One recording served as an HLS playlist (SoundCloud). A live playlist has
/// no duration. There is no total size: the duration bounds the read instead.
pub(crate) fn is_finite_hls(source: &AudioSource) -> bool {
    let secure = source.input.starts_with("https://");
    #[cfg(test)]
    let secure = secure || source.input.starts_with("http://127.0.0.1:");
    secure
        && source.cenc.is_none()
        && source.decoder_hint.as_ref().is_some_and(|hint| {
            !hint.has_video
                && hint
                    .mime_type
                    .as_deref()
                    .is_some_and(|mime| mime.to_ascii_lowercase().contains("mpegurl"))
                && hint.duration_seconds.is_some_and(|seconds| {
                    (8.0..=crate::stream_analysis::MAX_TRACK_SECONDS).contains(&seconds)
                })
        })
}

pub(crate) fn can_read_ffmpeg_ahead(source: &AudioSource, session: &DecoderSession) -> bool {
    // A Symphonia fallback has already opened the playback download.
    !session.stream_stats.network_reader.load(Ordering::Relaxed)
        && source.cenc.is_none()
        && !is_remote_transcode(source)
        && (server_demuxer(source).is_some()
            || is_finite_hls(source)
            || is_finite_remote_opus_webm(source)
            || is_finite_remote_aac_mp4(source))
}

fn is_finite_remote_aac_mp4(source: &AudioSource) -> bool {
    (source.input.starts_with("https://") || source.input.starts_with("http://"))
        && source.decoder_hint.as_ref().is_some_and(|hint| {
            !hint.has_video
                && hint.mime_type.as_deref() == Some("audio/mp4")
                && hint
                    .duration_seconds
                    .is_some_and(|duration| duration.is_finite() && duration > 0.)
                && hint.content_length.is_some_and(|length| length > 0)
                && hint
                    .codec
                    .as_deref()
                    .is_some_and(|codec| codec == "aac" || codec.starts_with("mp4a.40."))
        })
}

fn has_finite_opus_webm_hint(source: &AudioSource) -> bool {
    source.decoder_hint.as_ref().is_some_and(|hint| {
        !hint.has_video
            && hint.mime_type.as_deref() == Some("audio/webm")
            && hint.codec.as_deref() == Some("opus")
            && hint
                .duration_seconds
                .is_some_and(|duration| duration.is_finite() && duration > 0.)
            && hint.content_length.is_some_and(|length| length > 0)
    })
}

fn is_remote_transcode(source: &AudioSource) -> bool {
    url::Url::parse(&source.input).is_ok_and(|url| {
        url.scheme() == "http"
            && matches!(url.host_str(), Some("127.0.0.1" | "[::1]"))
            && url
                .path()
                .starts_with(crate::remote_player::PROXY_PATH_PREFIX)
    }) && source.decoder_hint.as_ref().is_some_and(|hint| {
        matches!(
            hint.mime_type.as_deref(),
            Some("audio/webm") | Some("audio/mp4")
        )
    })
}

/// Android: trust exactly the system CAs (`SSL_CERT_FILE`, written from the conscrypt store at
/// start-up). With no readable bundle the client trusts no roots (fails closed). reqwest's
/// platform verifier needs JNI initialisation this engine never has.
#[cfg(any(target_os = "android", test))]
fn pem_roots(pem: &[u8]) -> Vec<stream_download::http::reqwest::Certificate> {
    stream_download::http::reqwest::Certificate::from_pem_bundle(pem).unwrap_or_default()
}

#[cfg(target_os = "android")]
pub(crate) fn android_tls_roots(
    builder: stream_download::http::reqwest::ClientBuilder,
) -> stream_download::http::reqwest::ClientBuilder {
    let certs = std::env::var_os("SSL_CERT_FILE")
        .and_then(|path| std::fs::read(path).ok())
        .map(|pem| pem_roots(&pem))
        .unwrap_or_default();
    builder.tls_certs_only(certs)
}

fn is_buffered_audio_relay(input: &str) -> bool {
    url::Url::parse(input).is_ok_and(|url| {
        url.scheme() == "http"
            && matches!(url.host_str(), Some("127.0.0.1" | "[::1]"))
            && url.path().starts_with("/webview-audio/")
    })
}

fn is_finite_remote_opus_webm(source: &AudioSource) -> bool {
    has_finite_opus_webm_hint(source)
        && (is_buffered_audio_relay(&source.input)
            || url::Url::parse(&source.input)
                .is_ok_and(|url| url.scheme() == "https" && url.host_str().is_some()))
}

/// Track explicit FFmpeg truncation diagnostics even when it exits with status
/// zero. Keep bounded overlap independently of the sanitized stderr tail.
#[derive(Default)]
struct FfmpegDemuxErrorScanner {
    overlap: Vec<u8>,
    incomplete: bool,
}

impl FfmpegDemuxErrorScanner {
    fn push(&mut self, bytes: &[u8]) {
        const MARKERS: [&[u8]; 4] = [
            b"stream ends prematurely",
            b"file ended prematurely",
            b"error during demuxing",
            b"read error",
        ];
        const OVERLAP: usize = b"stream ends prematurely".len() - 1;
        if self.incomplete {
            return;
        }
        let mut window = Vec::with_capacity(self.overlap.len() + bytes.len());
        window.extend_from_slice(&self.overlap);
        window.extend(bytes.iter().map(u8::to_ascii_lowercase));
        self.incomplete = MARKERS.iter().any(|marker| {
            window
                .windows(marker.len())
                .any(|candidate| candidate == *marker)
        });
        self.overlap.clear();
        self.overlap
            .extend_from_slice(&window[window.len().saturating_sub(OVERLAP)..]);
    }
}

fn is_public_radio(source: &AudioSource) -> bool {
    source
        .decoder_hint
        .as_ref()
        .is_some_and(|hint| hint.decode_policy == AudioSourceDecodePolicy::PublicDirectoryRadio)
}

pub fn should_use_ffmpeg_for_source(source: &AudioSource) -> bool {
    // A decoder opening the URL itself could follow a playlist or redirect
    // outside the vetted transport, including on a subsequent DNS lookup.
    if is_public_radio(source) {
        return false;
    }
    if source.decoder_hint.as_ref().is_some_and(|hint| {
        hint.decode_policy == AudioSourceDecodePolicy::FfmpegOggOpusHeadGain
            && hint.mime_type.as_deref() == Some("audio/ogg")
            && hint
                .codec
                .as_deref()
                .is_some_and(|codec| codec.eq_ignore_ascii_case("opus"))
            && hint
                .decoder_fingerprint
                .as_deref()
                .is_some_and(|fingerprint| {
                    fingerprint.len() == 64
                        && fingerprint.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
            && !source.input.starts_with("http://")
            && !source.input.starts_with("https://")
            && !source.input.starts_with("ytdl://")
            && source.cenc.is_none()
    }) {
        return true;
    }
    // Symphonia scans every MP4 atom before starting a seekable stream. For
    // verified finite remote AAC, use the existing incremental FFmpeg path.
    source.cenc.is_some()
        || source.input.to_ascii_lowercase().contains(".m3u8")
        // The desktop's remote mode plays the daemon's Opus/WebM and AAC/MP4
        // transcodes (unseekable, no length) through a loopback proxy.
        || is_remote_transcode(source)
        || server_demuxer(source).is_some_and(|format|format=="mov" || !cfg!(feature="experimental-opus"))
        || is_finite_remote_aac_mp4(source)
        // The default Symphonia registry has no Opus decoder. Avoid opening a
        // seekable WebM reader only to fail codec creation and reopen via FFmpeg.
        || (!cfg!(feature = "experimental-opus") && is_finite_remote_opus_webm(source))
        // Registered local Opus files already carry the probed codec. The
        // default build can get straight to FFmpeg without a rejected decode.
        || (!cfg!(feature = "experimental-opus")
            && source.decoder_hint.as_ref().is_some_and(|hint|
                hint.decode_policy == AudioSourceDecodePolicy::Automatic
                    && hint.mime_type.is_none()
                    && hint.codec.as_deref() == Some("opus"))
            && !source.input.contains("://"))
        || source
            .decoder_hint
            .as_ref()
            .is_some_and(|hint| hint.has_video && hint.mime_type.as_deref() == Some("audio/mp4"))
}

fn requests_opus_head_gain_policy(source: &AudioSource) -> bool {
    source
        .decoder_hint
        .as_ref()
        .is_some_and(|hint| hint.decode_policy == AudioSourceDecodePolicy::FfmpegOggOpusHeadGain)
}

fn verify_opus_decoder_before_launch(source: &AudioSource) -> Result<(), String> {
    if !requests_opus_head_gain_policy(source) {
        return Ok(());
    }
    if !should_use_ffmpeg_for_source(source) {
        return Err(
            "The qualified Ogg Opus decoder policy is incomplete; replay the track to refresh it"
                .into(),
        );
    }
    let fingerprint = source
        .decoder_hint
        .as_ref()
        .and_then(|hint| hint.decoder_fingerprint.as_deref())
        .ok_or_else(|| "The qualified Ogg Opus decoder fingerprint is missing".to_owned())?;
    if !crate::opus_decoder_capability::executable_matches_fingerprint(&source.ffmpeg, fingerprint)
    {
        return Err(
            "The qualified Opus decoder changed after verification; replay the track to check the configured decoder again"
                .into(),
        );
    }
    Ok(())
}

const MAX_CENC_FFCONCAT_MANIFEST: usize = 2048;

struct CencManifest(Vec<u8>);

impl Drop for CencManifest {
    fn drop(&mut self) {
        for byte in &mut self.0 {
            unsafe { std::ptr::write_volatile(byte, 0) };
        }
    }
}

fn ffconcat_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn build_cenc_manifest(source: &AudioSource) -> Result<CencManifest, String> {
    let context = source
        .cenc
        .as_ref()
        .ok_or_else(|| "missing encrypted MP4 context".to_owned())?;
    if source.input.chars().any(|character| {
        character == '\r'
            || character == '\n'
            || character == '\0'
            || character == '\\'
            || character == '\''
    }) {
        return Err("encrypted MP4 URL contains unsupported concat syntax".into());
    }
    let url =
        url::Url::parse(&source.input).map_err(|_| "encrypted MP4 URL is invalid".to_owned())?;
    let lease_matches = context.has_registered_lease_for_input(&source.input);
    if context.has_registered_lease() && !lease_matches {
        return Err("encrypted MP4 URL does not match its registered relay".into());
    }
    if context.has_registered_lease() && !source.headers.is_empty() {
        return Err("registered encrypted media must use relay-owned headers".into());
    }
    if !cfg!(test) && !lease_matches {
        return Err("encrypted MP4 requires a registered native relay".into());
    }
    let scheme_allowed = (lease_matches
        && url.scheme() == "http"
        && matches!(url.host_str(), Some("127.0.0.1" | "[::1]")))
        || url.scheme() == "https"
        || (cfg!(test)
            && (url.scheme() == "file"
                || (url.scheme() == "http"
                    && matches!(url.host_str(), Some("127.0.0.1" | "[::1]")))));
    if !scheme_allowed || !url.username().is_empty() || url.password().is_some() {
        return Err("encrypted MP4 URL uses an unsupported transport".into());
    }
    if url.scheme() == "https" {
        burrata_providers::acquisition::validate_source_url(url.as_str(), "direct")
            .map_err(|_| "encrypted MP4 URL failed source validation".to_owned())?;
    }
    let mut custom_header_count = 0;
    let mut header_options = String::new();
    for (name, value) in &source.headers {
        if name.eq_ignore_ascii_case("authorization")
            || name.eq_ignore_ascii_case("proxy-authorization")
        {
            return Err("encrypted media headers may not carry authorization tokens".into());
        }
        if name.is_empty()
            || name.bytes().any(|byte| {
                byte <= 0x20 || byte >= 0x7f || matches!(byte, b':' | b'\\' | b'\'' | b'"')
            })
            || value
                .bytes()
                .any(|byte| matches!(byte, b'\r' | b'\n' | b'\0' | b'\\' | b'\''))
        {
            return Err("encrypted media headers contain unsupported concat syntax".into());
        }
        if name.eq_ignore_ascii_case("user-agent") {
            header_options.push_str(&format!("option user_agent {}\n", ffconcat_quote(value)));
        } else {
            custom_header_count += 1;
            if custom_header_count > 1 {
                return Err("multiple custom encrypted media headers are not supported".into());
            }
            header_options.push_str(&format!(
                "option headers {}\n",
                ffconcat_quote(&format!("{name}: {value}"))
            ));
        }
    }
    let file_line = format!(
        "ffconcat version 1.0\nfile {}\noption decryption_key ",
        ffconcat_quote(url.as_str())
    );
    if file_line.len() + 33 + header_options.len() >= MAX_CENC_FFCONCAT_MANIFEST {
        return Err("encrypted MP4 manifest exceeds its size limit".into());
    }
    let mut manifest = file_line;
    context.key().append_hex(&mut manifest);
    manifest.push('\n');
    manifest.push_str(&header_options);
    Ok(CencManifest(manifest.into_bytes()))
}

/// All exit paths, including a disconnected PCM queue, must reap the child.
struct FfmpegChildReaper {
    child: Arc<std::sync::Mutex<std::process::Child>>,
    watcher_done: Arc<AtomicBool>,
    stderr: Option<JoinHandle<(String, bool)>>,
}
impl Drop for FfmpegChildReaper {
    fn drop(&mut self) {
        self.watcher_done.store(true, Ordering::Relaxed);
        let mut child = self.child.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(child.try_wait(), Ok(Some(_))) {
            let _ = child.kill();
            let _ = child.wait();
        }
        drop(child);
        if let Some(stderr) = self.stderr.take() {
            let _ = stderr.join();
        }
    }
}

fn failed_native_attempt(
    reason: FailedNativeAttemptReason,
    session: &DecoderSession,
    started: Instant,
    reader_setup_ms: Option<u64>,
    native_decoder_setup_ms: Option<u64>,
    reader_bytes_at_start: u64,
) -> FailedNativeAttemptDiagnostics {
    FailedNativeAttemptDiagnostics {
        reason,
        duration_ms: started.elapsed().as_millis() as u64,
        reader_setup_ms,
        native_decoder_setup_ms,
        reader_bytes_read: session
            .stream_stats
            .bytes_read
            .load(Ordering::Relaxed)
            .saturating_sub(reader_bytes_at_start),
        downloaded_range_end: session
            .stream_stats
            .downloaded_range_end
            .load(Ordering::Relaxed),
    }
}

fn prepare_ffmpeg_fallback_diagnostics(
    diagnostics_out: Option<&Arc<std::sync::Mutex<Option<DecoderDiagnostics>>>>,
    source: &AudioSource,
    output_rate: u32,
    output_channels: u16,
    failed_native_attempt: Option<FailedNativeAttemptDiagnostics>,
) {
    let Some(diagnostics_out) = diagnostics_out else {
        return;
    };
    let mut guard = diagnostics_out.lock().unwrap_or_else(|e| e.into_inner());
    let hint = source.decoder_hint.as_ref();
    let duration = hint
        .and_then(|hint| hint.duration_seconds)
        .filter(|value| value.is_finite() && *value > 0.0);
    let diagnostics = guard.get_or_insert_with(|| DecoderDiagnostics {
        startup_reserve: None,
        failed_native_attempt: None,
        decoder_kind: "ffmpeg".into(),
        codec_hint: hint.and_then(|hint| hint.codec.clone()),
        opened: None,
        content_type: hint.and_then(|hint| hint.mime_type.clone()),
        input_content_length: hint.and_then(|hint| hint.content_length),
        content_range_total: None,
        bytes_read: 0,
        bytes_received: 0,
        sample_rate: output_rate,
        channels: output_channels,
        total_duration_seconds: duration,
        reader_setup_ms: None,
        decoder_setup_ms: None,
        first_decoded_block_ms: None,
        reader_reused: false,
        decoder_reused: false,
    });
    diagnostics.decoder_kind = "ffmpeg".into();
    diagnostics.opened = None;
    diagnostics.failed_native_attempt = failed_native_attempt;
    diagnostics.reader_setup_ms = None;
    diagnostics.decoder_setup_ms = None;
    diagnostics.first_decoded_block_ms = None;
    diagnostics.reader_reused = false;
    diagnostics.decoder_reused = false;
    // Native-reader counters do not describe the FFmpeg subprocess fallback.
    diagnostics.bytes_read = 0;
    diagnostics.bytes_received = 0;
}

/// How long the first samples of a guarded playback wait for FFmpeg's description of its input.
const FFMPEG_FORMAT_WAIT: Duration = Duration::from_secs(3);

/// The same check for FFmpeg, once its first samples are there and before any goes out. FFmpeg describes its input
/// before it writes samples, but another thread reads the description. If none comes, because that thread `ended`
/// without one or the wait is over, the song plays: only a format known to be lossy is refused.
fn refused_ffmpeg_format(
    session: &DecoderSession,
    diagnostics_out: Option<&Arc<std::sync::Mutex<Option<DecoderDiagnostics>>>>,
    cancelled: &AtomicBool,
    ended: impl Fn() -> bool,
) -> Option<String> {
    if !session.lossless_only.load(Ordering::Acquire) {
        return None;
    }
    let diagnostics_out = diagnostics_out?;
    let deadline = Instant::now() + FFMPEG_FORMAT_WAIT;
    loop {
        // Read before the description, so one that came last is still seen.
        let ended = ended();
        let opened = diagnostics_out
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .and_then(|diagnostics| diagnostics.opened.clone());
        if opened.is_some()
            || ended
            || cancelled.load(Ordering::Relaxed)
            || Instant::now() >= deadline
        {
            return session.refused_format(opened.as_ref());
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn decode_ffmpeg_with_diagnostics(
    source: AudioSource,
    position: f64,
    end: Option<f64>,
    output_rate: u32,
    output_channels: u16,
    tx: impl Into<crate::radio_delay::Sender>,
    session: &DecoderSession,
    sample_rate_out: Arc<std::sync::atomic::AtomicU32>,
    channels_out: Arc<std::sync::atomic::AtomicU32>,
    duration_out: Arc<AtomicU64>,
    cancelled: Arc<AtomicBool>,
    diagnostics_out: Option<Arc<std::sync::Mutex<Option<DecoderDiagnostics>>>>,
    decode_started: Instant,
) -> Result<(), String> {
    if is_public_radio(&source) {
        return Err("This station’s stream format isn’t supported. Try another station.".into());
    }
    let tx = tx.into();
    // FFmpeg would follow this address wherever it leads.
    if source.is_http() && !source.transport.allows_external_reader() {
        return Err("This recording could not be played".into());
    }
    use std::process::{Command, Stdio};
    // Phase timing starts here; only first PCM keeps the original decode origin.
    let ffmpeg_setup_started = Instant::now();
    verify_opus_decoder_before_launch(&source)?;
    let cenc_manifest = if source.cenc.is_some() {
        Some(build_cenc_manifest(&source)?)
    } else {
        None
    };
    #[cfg(unix)]
    #[allow(unused_assignments)]
    let mut saf_input_guard: Option<std::fs::File> = None;
    let mut command = Command::new(&source.ffmpeg);
    burrata_providers::tools::configure_no_console(&mut command);
    command.args([
        "-nostdin",
        "-hide_banner",
        // Errors as before, plus FFmpeg's description of what it opened (see `FfmpegLog`).
        "-loglevel",
        "level+info",
        "-nostats",
        "-rw_timeout",
        burrata_core::playback_policy::NETWORK_READ_TIMEOUT_US,
    ]);
    // A loopback relay must not send its capability token through a proxy.
    if is_buffered_audio_relay(&source.input)
        || source
            .cenc
            .as_ref()
            .is_some_and(|cenc| cenc.has_registered_lease())
    {
        command.args(["-http_proxy", ""]);
    }
    // A finite AAC transport must not turn a truncated response into clean EOF.
    // FFmpeg otherwise permits some demux/read errors and can exit successfully.
    if is_finite_remote_aac_mp4(&source) || cenc_manifest.is_some() {
        command.arg("-xerror");
    }
    if position > 0.0 {
        command.arg("-ss").arg(position.to_string());
    }
    if cenc_manifest.is_some() {
        let protocols = if cfg!(test) {
            "file,pipe,crypto,data,http,https,tcp,tls"
        } else {
            "pipe,crypto,data,http,tcp"
        };
        command.args(["-protocol_whitelist", protocols]);
        command.args(["-f", "concat", "-safe", "0", "-i", "pipe:0"]);
    } else {
        command.args(ffmpeg_input_options(&source));
        // A `saf://` library file is read through a descriptor the child inherits; the guard keeps it open
        // until ffmpeg has exited (it lives to the end of this function).
        #[cfg(unix)]
        if burrata_core::local_source::is_saf(std::path::Path::new(&source.input)) {
            let (file, fd_path) =
                burrata_core::local_source::open_for_child(std::path::Path::new(&source.input))
                    .map_err(|e| format!("could not open the library file: {e}"))?;
            saf_input_guard = Some(file);
            let mut input = Vec::new();
            burrata_core::local_source::push_child_input(&mut input, Some("-i"), &fd_path);
            command.args(input);
        } else {
            command.arg("-i").arg(&source.input);
        }
        #[cfg(not(unix))]
        command.arg("-i").arg(&source.input);
    }
    if let Some(end) = end {
        let duration = (end - position).max(0.0);
        command.arg("-t").arg(duration.to_string());
        // FFmpeg 4.4 counts output -t from the first decoded packet timestamp.
        // Opus pre-skip leaves that timestamp 6.5ms after the requested window
        // start, truncating finite PCM. Normalize only finite windows so -t
        // measures from their first decoded audio sample.
        command.args(["-af", "asetpts=PTS-STARTPTS"]);
    }
    let child = command
        .args(["-vn", "-f", "f32le", "-acodec", "pcm_f32le", "-ar"])
        .arg(output_rate.to_string())
        .arg("-ac")
        .arg(output_channels.to_string())
        .arg("pipe:1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if cenc_manifest.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .spawn()
        .map_err(|e| format!("could not start ffmpeg ({:?}): {e}", source.ffmpeg))?;
    let child = Arc::new(std::sync::Mutex::new(child));
    let watcher_done = Arc::new(AtomicBool::new(false));
    let stderr = child
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .stderr
        .take();
    let stderr = stderr.and_then(|mut pipe| {
        let cenc_key = source.cenc.as_ref().map(|context| context.key().clone());
        let diagnostics_out = diagnostics_out.clone();
        thread::Builder::new()
            .name("burrata-decoder-diagnostics".into())
            .spawn(move || {
                let mut tail = VecDeque::with_capacity(8192);
                let mut demux_errors = FfmpegDemuxErrorScanner::default();
                let mut log = FfmpegLog::default();
                let mut on_error = |line: &[u8]| {
                    demux_errors.push(line);
                    for byte in line {
                        if tail.len() == 8192 {
                            tail.pop_front();
                        }
                        tail.push_back(*byte);
                    }
                };
                let mut bytes = [0; 1024];
                while let Ok(count) = pipe.read(&mut bytes) {
                    if count == 0 {
                        break;
                    }
                    log.push(&bytes[..count], &mut on_error, |format| {
                        let Some(out) = diagnostics_out.as_ref() else {
                            return;
                        };
                        let mut out = out.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(diagnostics) = out.as_mut() {
                            diagnostics.opened = Some(format);
                        }
                    });
                }
                log.finish(&mut on_error);
                let mut diagnostic = tail.into_iter().collect::<Vec<_>>();
                if let Some(key) = cenc_key.as_ref() {
                    key.redact_hex_from(&mut diagnostic);
                }
                let text = String::from_utf8_lossy(&diagnostic);
                let incomplete_demux = demux_errors.incomplete;
                (
                    crate::failure_text::safe_failure_text(&text, 512),
                    incomplete_demux,
                )
            })
            .ok()
    });
    let mut _reap = FfmpegChildReaper {
        child: child.clone(),
        watcher_done: watcher_done.clone(),
        stderr,
    };
    if let Some(mut manifest) = cenc_manifest {
        let write_result = child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stdin
            .take()
            .ok_or_else(|| "ffmpeg did not provide a manifest pipe".to_owned())
            .and_then(|mut stdin| {
                use std::io::Write;
                stdin
                    .write_all(&manifest.0)
                    .map_err(|error| error.to_string())
            });
        manifest.0.fill(0);
        if let Err(error) = write_result {
            return Err(format!(
                "could not provide encrypted media manifest: {error}"
            ));
        }
    }
    let mut stdout = child
        .lock()
        .map_err(|_| "ffmpeg process lock was poisoned".to_owned())?
        .stdout
        .take()
        .ok_or_else(|| "ffmpeg did not provide an audio pipe".to_owned())?;
    if let Some(diagnostics_out) = diagnostics_out.as_ref() {
        if let Some(diagnostics) = diagnostics_out
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
        {
            diagnostics.decoder_setup_ms = Some(ffmpeg_setup_started.elapsed().as_millis() as u64);
        }
    }
    let ahead = session
        .ahead
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let mut schedule = end.is_none() && can_read_ffmpeg_ahead(&source, session);
    let mut queued = crate::stream_ahead::QueuedPreview::default();
    let mut decoded_sample_count = 0u64;
    let mut first_block_recorded = false;
    // stdout.read may block while ffmpeg waits on a stalled network response.
    // A small watcher can kill the child immediately when Load/Stop/Seek cancels it.
    let watcher = {
        let child = child.clone();
        let cancelled = cancelled.clone();
        let done = watcher_done.clone();
        thread::Builder::new()
            .name("burrata-ffmpeg-cancel".into())
            .spawn(move || {
                while !done.load(Ordering::Relaxed) {
                    if cancelled.load(Ordering::Relaxed) {
                        if let Ok(mut child) = child.lock() {
                            let _ = child.kill();
                        }
                        break;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
            })
            .ok()
    };
    sample_rate_out.store(output_rate, Ordering::Relaxed);
    channels_out.store(output_channels as u32, Ordering::Relaxed);
    let expected_duration = source
        .decoder_hint
        .as_ref()
        .and_then(|hint| hint.duration_seconds)
        .filter(|value| value.is_finite() && *value > 0.0);
    duration_out.store(
        expected_duration.unwrap_or(f64::NAN).to_bits(),
        Ordering::Relaxed,
    );
    let mut bytes = [0u8; 16 * 1024];
    let mut carry = Vec::<u8>::new();
    let mut block = Vec::with_capacity(4096);
    let mut format_checked = false;
    loop {
        if cancelled.load(Ordering::Relaxed) {
            if let Ok(mut child) = child.lock() {
                let _ = child.kill();
            }
            break;
        }
        let count = match stdout.read(&mut bytes) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) => {
                if let Ok(mut child) = child.lock() {
                    let _ = child.kill();
                }
                watcher_done.store(true, Ordering::Relaxed);
                if let Some(watcher) = watcher {
                    let _ = watcher.join();
                }
                return Err(format!("could not read ffmpeg audio: {error}"));
            }
        };
        if !std::mem::replace(&mut format_checked, true) {
            if let Some(refusal) =
                refused_ffmpeg_format(session, diagnostics_out.as_ref(), &cancelled, || {
                    _reap
                        .stderr
                        .as_ref()
                        .is_none_or(|reader| reader.is_finished())
                })
            {
                if let Ok(mut child) = child.lock() {
                    let _ = child.kill();
                }
                watcher_done.store(true, Ordering::Relaxed);
                if let Some(watcher) = watcher {
                    let _ = watcher.join();
                }
                return Err(refusal);
            }
        }
        carry.extend_from_slice(&bytes[..count]);
        let aligned = carry.len() / 4 * 4;
        for sample_bytes in carry[..aligned].chunks_exact(4) {
            block.push(f32::from_le_bytes(sample_bytes.try_into().unwrap()));
            decoded_sample_count += 1;
            if block.len() == 4096 {
                if !first_block_recorded {
                    if let Some(diagnostics_out) = diagnostics_out.as_ref() {
                        if let Some(diagnostics) = diagnostics_out
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .as_mut()
                        {
                            diagnostics.first_decoded_block_ms =
                                Some(decode_started.elapsed().as_millis() as u64);
                        }
                    }
                    first_block_recorded = true;
                }
                if let Some((job, reserve)) = &ahead {
                    let start = position
                        + (decoded_sample_count - block.len() as u64) as f64
                            / (f64::from(output_rate) * f64::from(output_channels));
                    queued.push(job, reserve, start, output_rate, output_channels, &block);
                }
                if tx.send(std::mem::take(&mut block)).is_err() {
                    if let Ok(mut child) = child.lock() {
                        let _ = child.kill();
                    }
                    watcher_done.store(true, Ordering::Relaxed);
                    if let Some(watcher) = watcher {
                        let _ = watcher.join();
                    }
                    return Ok(());
                }
                session
                    .stream_stats
                    .pcm_produced_samples
                    .store(decoded_sample_count, Ordering::Relaxed);
                if std::mem::take(&mut schedule) {
                    if let Some((job, reserve)) = ahead.clone() {
                        let stop = cancelled.clone();
                        let media = source.clone();
                        #[cfg(test)]
                        let fixture = session.ahead_fixture.get().cloned();
                        session.schedule_ahead(Some(Box::new(move || {
                            let _ = crate::stream_ahead::ffmpeg::start(
                                job,
                                stop,
                                reserve,
                                media,
                                #[cfg(test)]
                                fixture,
                            );
                        })));
                    }
                }
            }
        }
        carry.drain(..aligned);
    }
    if !block.is_empty() {
        if !first_block_recorded {
            if let Some(diagnostics_out) = diagnostics_out.as_ref() {
                if let Some(diagnostics) = diagnostics_out
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_mut()
                {
                    diagnostics.first_decoded_block_ms =
                        Some(decode_started.elapsed().as_millis() as u64);
                }
            }
        }
        if tx.send(block).is_ok() {
            session
                .stream_stats
                .pcm_produced_samples
                .store(decoded_sample_count, Ordering::Relaxed);
        }
    }
    watcher_done.store(true, Ordering::Relaxed);
    if let Some(watcher) = watcher {
        let _ = watcher.join();
    }
    let status = child
        .lock()
        .map_err(|_| "ffmpeg process lock was poisoned".to_owned())?
        .wait()
        .map_err(|e| e.to_string())?;
    if !cancelled.load(Ordering::Relaxed) {
        tx.finish();
        let (diagnostic, incomplete_demux) = _reap
            .stderr
            .take()
            .and_then(|worker| worker.join().ok())
            .unwrap_or_default();
        let decoded_end = position.max(0.0)
            + decoded_sample_count as f64 / (f64::from(output_rate) * f64::from(output_channels));
        if source.is_http()
            && (end.is_some_and(|end| chapter_ended_early(decoded_end, end)) && status.success()
                || incomplete_demux
                    && (end.is_some()
                        || is_finite_remote_opus_webm(&source)
                        || source
                            .decoder_hint
                            .as_ref()
                            .is_some_and(|hint| hint.content_length.is_some())))
        {
            return Err(INCOMPLETE_HTTP_AUDIO.into());
        }
        if !status.success() {
            return Err(format!("ffmpeg exited with status {status}: {diagnostic}"));
        }
        duration_out.store(decoded_end.to_bits(), Ordering::Release);
    }
    Ok(())
}

#[allow(unused_mut)] // The optional Opus header probe rewinds this reader.
pub(crate) fn build_native_decoder(
    mut data: BufReader<Box<dyn ReadSeekSend>>,
    byte_len: Option<u64>,
) -> Result<NativeDecoder, String> {
    #[cfg(feature = "experimental-opus")]
    {
        use std::io::Seek;
        let mut prefix = vec![0u8; 64 * 1024];
        let bytes = data
            .read(&mut prefix)
            .map_err(|error| format!("could not inspect audio header: {error}"))?;
        data.seek(std::io::SeekFrom::Start(0))
            .map_err(|error| format!("could not rewind audio source: {error}"))?;
        let prefix = &prefix[..bytes];
        let contains_opus = [b"OpusHead".as_slice(), b"A_OPUS".as_slice()]
            .iter()
            .any(|needle| prefix.windows(needle.len()).any(|window| window == *needle));
        if contains_opus {
            return crate::opus_experiment::OpusSource::open(data, byte_len)
                .map(NativeDecoder::Opus);
        }
    }

    let builder = rodio::Decoder::builder().with_data(data);
    let decoder = match byte_len {
        Some(length) => builder.with_byte_len(length).with_seekable(true).build(),
        None => builder.with_seekable(false).build(),
    }
    .map_err(|error| error.to_string())?;
    Ok(NativeDecoder::Rodio(decoder))
}

pub(crate) trait ReadSeekSend: Read + std::io::Seek + Send + Sync {}
impl<T: Read + std::io::Seek + Send + Sync> ReadSeekSend for T {}

struct CountingReader {
    inner: Box<dyn ReadSeekSend>,
    bytes_read: Arc<AtomicU64>,
}
impl Read for CountingReader {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let read = self.inner.read(buffer)?;
        self.bytes_read.fetch_add(read as u64, Ordering::Relaxed);
        Ok(read)
    }
}
impl std::io::Seek for CountingReader {
    fn seek(&mut self, from: std::io::SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(from)
    }
}

fn content_range_total(value: Option<&str>) -> Option<u64> {
    let (_, range) = value?.split_once(' ')?;
    let (_, total) = range.rsplit_once('/')?;
    total.trim().parse().ok()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Cursor;
    use std::io::Write;
    use std::net::TcpListener;

    /// The whole path on a real sound server, so only on a private one with a
    /// null sink: `BURRATA_DEVICE_LOSS` names a command that restarts it.
    /// Without that variable the test does nothing, never the host's device.
    #[test]
    #[ignore = "set BURRATA_DEVICE_LOSS inside a sandbox with its own sound server"]
    fn a_device_lost_while_rested_is_reopened_where_the_song_paused() {
        let Ok(lose) = std::env::var("BURRATA_DEVICE_LOSS") else {
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("tone.wav");
        std::fs::write(&path, silent_wav(60)).unwrap();
        let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        let output = NativeOutput::new(events_tx).unwrap();
        output
            .send(OutputCommand::Load {
                generation: 1,
                startup_deadline: Instant::now() + Duration::from_secs(10),
                allow_startup_reserve: false,
                source: AudioSource {
                    input: path.to_string_lossy().into_owned(),
                    ffmpeg: "ffmpeg".into(),
                    headers: Vec::new(),
                    decoder_hint: None,
                    cenc: None,
                    transport: Default::default(),
                },
                position: 0.0,
                end: None,
            })
            .unwrap();
        let position = || output.current_position(1).unwrap_or(0.0);
        thread::sleep(Duration::from_secs(4));
        output.send(OutputCommand::Pause).unwrap();
        thread::sleep(Duration::from_secs(1));
        let paused = position();
        assert!(paused > 1.0, "nothing played: {paused}");
        thread::sleep(PAUSED_RELEASE + Duration::from_secs(2));
        assert!(std::process::Command::new("sh")
            .args(["-c", &lose])
            .status()
            .unwrap()
            .success());
        output.send(OutputCommand::Resume).unwrap();
        thread::sleep(Duration::from_secs(10));
        let resumed = position();
        while let Ok(event) = events.try_recv() {
            println!(
                "event: {}",
                match event {
                    OutputEvent::DeviceLost {
                        position, reason, ..
                    } => format!("device lost at {position:.2}: {reason}"),
                    OutputEvent::Failed { message, .. } => format!("failed: {message}"),
                    _ => continue,
                }
            );
        }
        println!("paused at {paused:.2}, after loss and resume {resumed:.2}");
        assert!(
            resumed > paused + 2.0 && resumed < paused + 11.0,
            "paused at {paused}, then {resumed}"
        );
    }

    fn silent_wav(seconds: u32) -> Vec<u8> {
        let (rate, data) = (48_000u32, 48_000 * 4 * seconds);
        let mut wav = Vec::with_capacity(44 + data as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&rate.to_le_bytes());
        wav.extend_from_slice(&(rate * 4).to_le_bytes());
        wav.extend_from_slice(&4u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data.to_le_bytes());
        wav.resize(44 + data as usize, 0);
        wav
    }

    #[test]
    fn a_long_pause_rests_the_device_once_and_any_command_wakes_it() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut rest = DeviceRest::default();
        assert!(!rest.due(at(0), true));
        assert!(!rest.due(at(9), true));
        assert!(rest.due(at(10), true));
        assert!(!rest.due(at(11), true), "released only once");
        assert!(rest.wake());
        assert!(!rest.wake(), "nothing to start a second time");
        // Playing resets the count.
        assert!(!rest.due(at(20), true));
        assert!(!rest.due(at(25), false));
        assert!(!rest.due(at(31), true));
        assert!(rest.due(at(41), true));
    }

    #[test]
    fn audible_clock_delivery_resamples_and_polling_preserves_pending_notification() {
        let progress = Progress::default();
        let samples = Arc::new(AtomicU64::new(0));
        let generation = Arc::new(AtomicU64::new(7));
        *progress.live.lock().unwrap() = Some(LivePosition {
            generation: generation.clone(),
            clock: Arc::new(audible_clock::Clock::new(3.)),
            samples: samples.clone(),
            per_second: 48000.,
        });
        assert!(progress.latest.update(7, 3.));
        samples.store(4800, Ordering::Release);
        assert_eq!(progress.read(7), Some(3.1));
        samples.store(9600, Ordering::Release);
        assert_eq!(progress.take(), Some((7, 3.2)));
        assert!(progress.take().is_none());
        generation.store(8, Ordering::Release);
        assert_eq!(progress.read(7), None);
    }

    #[test]
    fn audible_clock_progress_is_periodic_except_at_transport_edges() {
        let mut cadence = ProgressCadence::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        assert!(cadence.due(at(0), 1, false, false, false));
        assert!(cadence.due(at(40), 1, false, false, true));
        assert!(!cadence.due(at(289), 1, false, false, true));
        assert!(cadence.due(at(290), 1, false, false, true));
        assert!(cadence.due(at(300), 1, true, false, true));
        assert!(cadence.due(at(340), 1, true, false, false));
        assert!(!cadence.due(at(900), 1, true, false, false));
        assert!(cadence.due(at(910), 1, false, false, false));
        assert!(cadence.due(at(950), 1, false, false, true));
        assert!(cadence.due(at(960), 1, false, true, true));
        assert!(cadence.due(at(970), 2, false, false, false));
        assert!(cadence.waiting_for_tail(at(980), true, false));
        assert!(!cadence.waiting_for_tail(at(2480), true, false));
    }

    #[test]
    fn audible_clock_rodio_mid_block_start_counts_stereo_silence_once() {
        let rate = NonZeroU32::new(48_000).unwrap();
        let channels = NonZeroU16::new(2).unwrap();
        let (mixer, mut output) = rodio::mixer::mixer(channels, rate);
        let mut voice = queued_gain_fixture(rate.get(), channels.get(), 0.);
        voice.pending.extend(std::iter::repeat_n(0.25, 9600));
        let clock = voice.clock.clone();
        let samples = voice.samples_played.clone();
        let callback = Instant::now();
        mixer.add(rodio::source::Zero::new(channels, rate).periodic_access(
            Duration::ZERO,
            move |_| {
                audible_clock::advance(
                    callback,
                    Some(Duration::from_millis(100)),
                    Duration::ZERO,
                    96000.,
                );
            },
        ));
        assert!(output.by_ref().take(4800).all(|v| v == 0.));
        mixer.add(voice);
        assert!(output.by_ref().take(9600).all(|v| v == 0.25));
        let read = |ms| clock.read(callback + Duration::from_millis(ms), &samples, 96000.);
        assert_eq!(read(149), 0.);
        assert!((read(200) - 0.05).abs() < 0.001);
        assert_eq!(read(300), 0.1);
    }

    #[test]
    fn diagnostic_contention_does_not_block_actual_pcm_consumption() {
        let mut voice = queued_gain_fixture(48_000, 2, 0.0);
        voice.pending.push_back(0.25);
        let diagnostics = voice.decoder_diagnostics.clone();
        let held = diagnostics.lock().unwrap();
        let (sent, received) = std_mpsc::sync_channel(1);
        let worker = std::thread::spawn(move || {
            let _ = sent.send(voice.next());
        });
        let result = received.recv_timeout(Duration::from_millis(250));
        drop(held);
        worker.join().unwrap();
        assert_eq!(result.unwrap(), Some(0.25));
    }
    fn queued_gain_fixture(sample_rate: u32, channels: u16, initial_gain_db: f32) -> QueuedSamples {
        queued_gain_fixture_with_observers(sample_rate, channels, initial_gain_db).0
    }

    fn queued_gain_fixture_with_observers(
        sample_rate: u32,
        channels: u16,
        initial_gain_db: f32,
    ) -> (
        QueuedSamples,
        tokio::sync::mpsc::UnboundedReceiver<OutputEvent>,
        std_mpsc::Receiver<Activation>,
    ) {
        let (_tx, rx) = std_mpsc::sync_channel(1);
        let (events, event_rx) = tokio::sync::mpsc::unbounded_channel();
        let (activation_tx, activation_rx) = std_mpsc::channel();
        let initial_gain = gain_db_to_linear(initial_gain_db);
        let queued = QueuedSamples {
            reserve: None,
            reserve_diagnostics: None,
            decoder_session: Arc::new(DecoderSession::default()),
            rx,
            pending: VecDeque::new(),
            channels,
            sample_rate,
            samples_played: Arc::new(AtomicU64::new(0)),
            voice_samples: 0,
            silence_phase: 0,
            aligning_after_silence: false,
            alignment_phase: 0,
            generation: 1,
            active_generation: Arc::new(AtomicU64::new(1)),
            activation_gate: new_activation_gate(),
            queued_successor_generation: Arc::new(AtomicU64::new(0)),
            clock: Arc::new(audible_clock::Clock::new(0.0)),
            initial_position: 0.0,
            started: false,
            activated: false,
            cancelled: Arc::new(AtomicBool::new(false)),
            tap_writer: crate::test_pcm_tap().writer(1, sample_rate, channels),
            events,
            duration_bits: Arc::new(AtomicU64::new(f64::NAN.to_bits())),
            decoder_diagnostics: Arc::new(std::sync::Mutex::new(None)),
            source_rate: Arc::new(std::sync::atomic::AtomicU32::new(sample_rate)),
            source_channels: Arc::new(std::sync::atomic::AtomicU32::new(channels as u32)),
            decode_failed: Arc::new(AtomicBool::new(false)),
            incomplete_end: Arc::new(AtomicBool::new(false)),
            source: AudioSource {
                input: "generated-pcm-fixture".into(),
                ffmpeg: "unused".into(),
                headers: vec![],
                decoder_hint: None,
                cenc: None,
                transport: Default::default(),
            },
            end: None,
            activation_tx,
            buffering: Arc::new(AtomicBool::new(false)),
            normalization_gain_target: Arc::new(AtomicU32::new(initial_gain.to_bits())),
            normalization_ramp_ms: Arc::new(AtomicU32::new(80)),
            normalization_plan: None,
            replace_normalization_plan: false,
            normalization_current_gain: initial_gain,
            normalization_seen_target: initial_gain.to_bits(),
            normalization_ramp_start: initial_gain,
            normalization_ramp_total: 0,
            normalization_ramp_remaining: 0,
            exhausted: false,
        };
        (queued, event_rx, activation_rx)
    }

    #[test]
    fn mi_gente_prefilled_pcm_is_discarded_at_the_primary_and_rescue_cutoffs() {
        for generation in [1, 2] {
            let (mut voice, mut events, activations) =
                queued_gain_fixture_with_observers(48_000, 2, 0.0);
            voice.generation = generation;
            voice.active_generation.store(generation, Ordering::Release);
            voice.pending.extend([0.25, 0.5]);
            let boundary_claimed = Arc::new(AtomicBool::new(false));
            voice
                .decoder_session
                .first_pcm_gate
                .set(FirstPcmGate {
                    generation,
                    deadline: Instant::now(),
                    boundary_claimed: boundary_claimed.clone(),
                })
                .unwrap();

            let mut mixer = NativeCrossfadeSource::new(
                voice,
                Arc::new(std::sync::Mutex::new(None)),
                Arc::new(AtomicBool::new(false)),
                Arc::new(AtomicBool::new(false)),
            );
            assert_eq!(mixer.next(), None);
            assert!(boundary_claimed.load(Ordering::Acquire));
            let voice = mixer.primary.as_ref().unwrap();
            assert_eq!(voice.samples_played.load(Ordering::Acquire), 0);
            assert!(voice.decode_failed.load(Ordering::Acquire));
            assert!(activations.try_recv().is_err());
            assert!(matches!(
                events.try_recv(),
                Ok(OutputEvent::StartupDeadlineElapsed { generation: found }) if found == generation
            ));
            assert_eq!(mixer.next(), None);
            assert!(events.try_recv().is_err());
        }
    }

    #[test]
    fn mi_gente_in_budget_first_pcm_claims_startup_before_the_started_receipt() {
        let (mut voice, mut events, _activations) =
            queued_gain_fixture_with_observers(48_000, 2, 0.0);
        voice.pending.extend([0.25, 0.5]);
        let boundary_claimed = Arc::new(AtomicBool::new(false));
        let deadline = Instant::now() + Duration::from_secs(10);
        voice
            .decoder_session
            .first_pcm_gate
            .set(FirstPcmGate {
                generation: 1,
                deadline,
                boundary_claimed: boundary_claimed.clone(),
            })
            .unwrap();

        let mut mixer = NativeCrossfadeSource::new(
            voice,
            Arc::new(std::sync::Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(mixer.next(), Some(0.25));
        // The command-side watchdog sees the claim even without consuming Started.
        assert!(boundary_claimed.swap(true, Ordering::AcqRel));
        assert!(matches!(
            events.try_recv(),
            Ok(OutputEvent::Started { generation: 1, first_pcm_at: Some(at), .. }) if at < deadline
        ));
        assert_eq!(mixer.next(), Some(0.5));
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn frozen_activation_gate_suppresses_successor_activation_and_started() {
        let (mut held, mut held_events, held_activations) =
            queued_gain_fixture_with_observers(48_000, 2, 0.0);
        held.generation = 2;
        held.pending.push_back(0.5);
        let held_gate = held.activation_gate.clone();
        let held_guard = held_gate.lock().unwrap();
        assert_eq!(
            held.next(),
            None,
            "callback must not block on recovery gate"
        );
        drop(held_guard);
        assert!(held.cancelled.load(Ordering::Acquire));
        assert!(!held.activated);
        assert!(!held.started);
        assert_eq!(held.active_generation.load(Ordering::Acquire), 1);
        assert!(held_activations.try_recv().is_err());
        assert!(held_events.try_recv().is_err());

        let (mut frozen, mut frozen_events, frozen_activations) =
            queued_gain_fixture_with_observers(48_000, 2, 0.0);
        frozen.generation = 2;
        frozen.pending.push_back(0.5);
        let frozen_gate = frozen.activation_gate.clone();
        drop(freeze_activation_gate(&frozen_gate));
        assert_eq!(frozen.next(), None);
        assert!(frozen.cancelled.load(Ordering::Acquire));
        assert!(!frozen.activated);
        assert!(!frozen.started);
        assert_eq!(frozen.active_generation.load(Ordering::Acquire), 1);
        assert!(frozen_activations.try_recv().is_err());
        assert!(frozen_events.try_recv().is_err());
    }

    #[test]
    fn impossible_seek_positions_fail_before_opening_or_decoding_a_source() {
        for position in [1e300, 1e18] {
            let (tx, _rx) = std_mpsc::sync_channel(1);
            let result = decode_to_blocks(
                AudioSource {
                    input: "nonexistent-redteam-source.wav".into(),
                    ffmpeg: "not-used".into(),
                    headers: vec![],
                    decoder_hint: None,
                    cenc: None,
                    transport: Default::default(),
                },
                position,
                None,
                48000,
                2,
                tx,
                Arc::new(AtomicU64::new(0)),
                Arc::new(std::sync::atomic::AtomicU32::new(0)),
                Arc::new(std::sync::atomic::AtomicU32::new(0)),
                Arc::new(AtomicU64::new(0)),
                Arc::new(AtomicBool::new(false)),
            );
            assert!(result
                .unwrap_err()
                .to_ascii_lowercase()
                .contains("position"));
        }
    }

    #[test]
    fn decoder_producer_disconnect_follows_finished_and_failure_publication() {
        for outcome in ["success", "error", "panic"] {
            let session = Arc::new(DecoderSession::default());
            let failed = Arc::new(AtomicBool::new(false));
            let (sender, receiver) = std_mpsc::sync_channel(1);
            let child_session = session.clone();
            let child_failed = failed.clone();
            let worker = thread::spawn(move || {
                let _completion = DecodeProducerCompletion {
                    session: child_session,
                    failed: child_failed.clone(),
                    _sender: sender.clone(),
                };
                drop(sender); // The decoder function has released its moved sender.
                if outcome == "error" {
                    child_failed.store(true, Ordering::Release);
                }
                if outcome == "panic" {
                    panic!("controlled decoder panic");
                }
            });
            assert!(matches!(
                receiver.recv_timeout(Duration::from_secs(2)),
                Err(std_mpsc::RecvTimeoutError::Disconnected)
            ));
            assert!(
                session.decode_thread_finished.load(Ordering::Acquire),
                "disconnect cannot precede finished publication"
            );
            assert_eq!(
                failed.load(Ordering::Acquire),
                outcome != "success",
                "panic and error cannot qualify as clean EOF"
            );
            assert_eq!(worker.join().is_err(), outcome == "panic");
        }
    }

    #[test]
    fn pause_after_withdrawal_beats_gapless_and_crossfade_without_a_worker_round_trip() {
        for seconds in [0, 1] {
            for withdraw in [false, true] {
                let mut outgoing = queued_gain_fixture(4, 1, 0.);
                outgoing.pending = vec![0.25; 8].into();
                outgoing
                    .duration_bits
                    .store(2.0f64.to_bits(), Ordering::Release);
                outgoing
                    .decoder_session
                    .decode_thread_finished
                    .store(true, Ordering::Release);
                let mut incoming = queued_gain_fixture(4, 1, 0.);
                incoming.generation = 2;
                incoming.active_generation = outgoing.active_generation.clone();
                incoming.pending = vec![0.75; 8].into();
                incoming
                    .duration_bits
                    .store(2.0f64.to_bits(), Ordering::Release);
                let handoff = PreloadHandoff::default();
                Arc::get_mut(&mut incoming.decoder_session)
                    .unwrap()
                    .preload_handoff = Some(handoff.clone());
                let active = incoming.active_generation.clone();
                let queued = Arc::new(std::sync::Mutex::new(Some(QueuedCrossfade {
                    source: incoming,
                    seconds,
                    manual: None,
                })));
                let mut output = NativeCrossfadeSource::new(
                    outgoing,
                    queued,
                    Arc::new(AtomicBool::new(true)),
                    Arc::new(AtomicBool::new(false)),
                );
                // Last callback before the fade, or last outgoing frame.
                let before = if seconds == 0 { 8 } else { 4 };
                assert_eq!(
                    output.by_ref().take(before).collect::<Vec<_>>(),
                    vec![0.25; before]
                );
                if withdraw {
                    assert!(handoff.withdraw());
                    assert_eq!(output.collect::<Vec<_>>(), vec![0.25; 8 - before]);
                    assert_eq!(active.load(Ordering::Acquire), 1);
                } else {
                    assert!(output.next().is_some());
                    assert!(
                        !handoff.withdraw(),
                        "a committed transition cannot be marked retroactively"
                    );
                    assert_eq!(active.load(Ordering::Acquire), 2);
                    assert_eq!(output.last(), Some(0.75));
                }
            }
        }
    }

    #[test]
    fn soft_next_fades_before_outgoing_eof_only_if_request_is_live() {
        for expired in [false, true] {
            let (mut outgoing, mut events, _activations) =
                queued_gain_fixture_with_observers(4, 1, 0.0);
            outgoing.pending = vec![1.0; 20].into();
            let outgoing_cancel = outgoing.cancelled.clone();
            let mut incoming = queued_gain_fixture(4, 1, 0.0);
            incoming.generation = 2;
            incoming.events = outgoing.events.clone();
            incoming.pending = vec![0.0; 8].into();
            let claimed = Arc::new(AtomicBool::new(expired));
            let queued = Arc::new(std::sync::Mutex::new(Some(QueuedCrossfade {
                source: incoming,
                seconds: 0,
                manual: None,
            })));
            let mut output = NativeCrossfadeSource::new(
                outgoing,
                queued.clone(),
                Arc::new(AtomicBool::new(true)),
                Arc::new(AtomicBool::new(false)),
            );
            assert_eq!(output.next(), Some(1.0));
            queued.lock().unwrap().as_mut().unwrap().manual = Some(ManualCrossfade {
                seconds: 1,
                claimed: claimed.clone(),
            });
            let mixed: Vec<_> = output.by_ref().take(4).collect();
            let expected = if expired {
                [1.0; 4]
            } else {
                [1.0, 2.0 / 3.0, 1.0 / 3.0, 0.0]
            };
            for (actual, expected) in mixed.iter().zip(expected) {
                assert!((actual - expected).abs() < 1e-6, "{mixed:?}");
            }
            assert_eq!(outgoing_cancel.load(Ordering::Acquire), !expired);
            assert!(claimed.load(Ordering::Acquire));
            let transition_events = std::iter::from_fn(|| events.try_recv().ok()).filter(|event| {
                matches!(
                    event,
                    OutputEvent::CrossfadeStarted {
                        from_generation: 1,
                        to_generation: 2
                    }
                )
            });
            assert_eq!(transition_events.count(), usize::from(!expired));
        }
    }

    #[test]
    fn gapless_completion_reports_consumed_pcm_before_incoming_started_once() {
        let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
        let mut outgoing = queued_gain_fixture(2, 2, 0.0);
        outgoing.events = events.clone();
        outgoing.pending = vec![0.2, 0.3, 0.2, 0.3, 0.2, 0.3, 0.2, 0.3, 0.0, 0.0, 0.0, 0.0].into();
        outgoing
            .duration_bits
            .store(400.0f64.to_bits(), Ordering::Release);
        outgoing
            .decoder_session
            .decode_thread_finished
            .store(true, Ordering::Release);
        let mut incoming = queued_gain_fixture(2, 2, 0.0);
        incoming.generation = 2;
        incoming.events = events;
        incoming.pending = vec![0.4, 0.5].into();
        incoming
            .decoder_session
            .decode_thread_finished
            .store(true, Ordering::Release);
        outgoing
            .queued_successor_generation
            .store(2, Ordering::Release);
        let queued = Arc::new(std::sync::Mutex::new(Some(QueuedCrossfade {
            source: incoming,
            seconds: 0,
            manual: None,
        })));
        let mut source = NativeCrossfadeSource::new(
            outgoing,
            queued,
            Arc::new(AtomicBool::new(true)),
            Arc::new(AtomicBool::new(false)),
        );
        let samples = source.by_ref().collect::<Vec<_>>();
        assert_eq!(
            samples.len(),
            14,
            "all outgoing PCM including silent tail and incoming PCM survive"
        );
        assert_eq!(&samples[8..12], &[0.0; 4]);
        let events = std::iter::from_fn(|| received.try_recv().ok()).collect::<Vec<_>>();
        assert!(
            matches!(events.as_slice(), [OutputEvent::Started { generation: 1, .. }, OutputEvent::GaplessCompleted { from_generation: 1, to_generation: 2, position }, OutputEvent::Started { generation: 2, .. }] if *position == 3.0)
        );
        assert_eq!(source.next(), None);
        assert!(
            received.try_recv().is_err(),
            "repeated pulls cannot duplicate completion"
        );
    }

    #[test]
    fn incomplete_audio_drains_pcm_and_holds_the_preloaded_successor() {
        let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
        let mut outgoing = queued_gain_fixture(2, 2, 0.0);
        outgoing.events = events.clone();
        outgoing.initial_position = 12.0;
        outgoing.pending = vec![0.2, 0.3, 0.2, 0.3].into();
        outgoing.incomplete_end.store(true, Ordering::Release);
        outgoing
            .queued_successor_generation
            .store(2, Ordering::Release);
        outgoing
            .decoder_session
            .decode_thread_finished
            .store(true, Ordering::Release);
        let mut incoming = queued_gain_fixture(2, 2, 0.0);
        incoming.generation = 2;
        incoming.events = events;
        incoming.pending = vec![0.4, 0.5].into();
        let queued = Arc::new(std::sync::Mutex::new(Some(QueuedCrossfade {
            source: incoming,
            seconds: 0,
            manual: None,
        })));
        let mut output = NativeCrossfadeSource::new(
            outgoing,
            queued.clone(),
            Arc::new(AtomicBool::new(true)),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(
            output.by_ref().take(12).collect::<Vec<_>>(),
            vec![0.2, 0.3, 0.2, 0.3, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
        );
        assert!(queued.lock().unwrap().is_some());
        let observed: Vec<_> = std::iter::from_fn(|| received.try_recv().ok()).collect();
        assert!(
            matches!(
                observed.as_slice(),
                [
                    OutputEvent::Started { generation: 1, .. },
                    OutputEvent::Position { generation: 1, seconds },
                    OutputEvent::Failed { generation: 1, message },
                ] if *seconds == 13.0 && message == INCOMPLETE_HTTP_AUDIO
            ),
            "{observed:?}"
        );
    }

    include!("native_plain_queue_completion_tests.rs");

    #[test]
    fn gapless_completion_rejects_unfinished_failed_cancelled_or_unstarted_voices() {
        let mut voice = queued_gain_fixture(2, 2, 0.0);
        voice.started = true;
        voice.exhausted = true;
        voice.voice_samples = 12;
        assert_eq!(voice.clean_consumed_eof_position(), None);
        voice
            .decoder_session
            .decode_thread_finished
            .store(true, Ordering::Release);
        assert_eq!(voice.clean_consumed_eof_position(), Some(3.0));
        voice.initial_position = 6.0;
        assert_eq!(voice.clean_consumed_eof_position(), Some(9.0));
        voice.cancelled.store(true, Ordering::Release);
        assert_eq!(voice.clean_consumed_eof_position(), None);
        voice.cancelled.store(false, Ordering::Release);
        voice.decode_failed.store(true, Ordering::Release);
        assert_eq!(voice.clean_consumed_eof_position(), None);
        voice.decode_failed.store(false, Ordering::Release);
        voice.started = false;
        assert_eq!(voice.clean_consumed_eof_position(), None);
        voice.started = true;
        voice.exhausted = false;
        assert_eq!(
            voice.clean_consumed_eof_position(),
            None,
            "preload/overlap readiness is not EOF"
        );
    }

    fn accept_loopback(
        listener: &TcpListener,
        timeout: Duration,
    ) -> std::io::Result<std::net::TcpStream> {
        listener.set_nonblocking(true)?;
        let deadline = Instant::now() + timeout;
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    // Accepted sockets may inherit O_NONBLOCK on some platforms
                    // (notably macOS). The fixture callers rely on blocking reads
                    // plus explicit read/write timeouts, so normalize the socket.
                    stream.set_nonblocking(false)?;
                    return Ok(stream);
                }
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "loopback accept timed out",
                    ));
                }
                Err(error) => return Err(error),
            }
        }
    }

    #[test]
    fn native_normalization_applies_before_first_pcm_and_preserves_off_parity() {
        let mut off = queued_gain_fixture(48_000, 2, 0.0);
        let generated = [0.0_f32, 0.25, -0.5, 0.9];
        off.pending = generated.into_iter().collect();
        let rendered = (0..generated.len())
            .map(|_| off.next().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(rendered, generated);

        let mut attenuated = queued_gain_fixture(48_000, 2, -6.0);
        attenuated.pending = vec![0.9, -0.9, 0.5].into();
        let first = attenuated.next().unwrap();
        let expected = 0.9 * gain_db_to_linear(-6.0);
        assert!((first - expected).abs() < 1.0e-6);
        assert!(
            first < 0.9,
            "attenuation is present on the first output sample"
        );
        let rendered_peak = std::iter::once(first)
            .chain((0..2).map(|_| attenuated.next().unwrap()))
            .map(f32::abs)
            .fold(0.0_f32, f32::max);
        assert!(rendered_peak <= 0.9 * gain_db_to_linear(-6.0) + 1.0e-6);
    }

    #[test]
    fn native_mono_route_plan_gain_is_applied_to_the_first_queued_sample() {
        use crate::loudness::{MeasurementProvenance, NormalizationMode};
        use crate::loudness_manager::{LoudnessStatus, LoudnessStatusKind};
        let source = LoudnessStatus {
            mode: NormalizationMode::Track,
            status: LoudnessStatusKind::Applied,
            applied_gain_db: -1.33,
            measurement_source: Some(MeasurementProvenance::FfmpegAnalysis),
            reason: None,
            source_resource_key: Some("mono-resource".into()),
            stream: None,
            album: None,
        };
        let stereo = LoudnessStatus {
            applied_gain_db: -4.33,
            ..source.clone()
        };
        let plan = crate::loudness_manager::NativeNormalizationGainPlan::mono(source, Some(stereo));
        let selected = plan.select(2);
        let mut queued = queued_gain_fixture(48_000, 2, selected.applied_gain_db as f32);
        queued.pending.push_back(0.5);
        let first = queued.next().unwrap();
        let expected = 0.5 * gain_db_to_linear(-4.33);
        assert!((first - expected).abs() < 1.0e-6);
        assert!(first < 0.5 * gain_db_to_linear(-1.33));
    }

    #[test]
    fn queued_normalization_plan_updates_only_its_generation_before_and_after_activation() {
        use crate::loudness::{MeasurementProvenance, NormalizationMode};
        use crate::loudness_manager::{LoudnessStatus, LoudnessStatusKind};
        let source = LoudnessStatus {
            mode: NormalizationMode::Track,
            status: LoudnessStatusKind::Applied,
            applied_gain_db: -1.33,
            measurement_source: Some(MeasurementProvenance::FfmpegAnalysis),
            reason: None,
            source_resource_key: Some("queued-mono-resource".into()),
            stream: None,
            album: None,
        };
        let old_plan = crate::loudness_manager::NativeNormalizationGainPlan::mono(
            source.clone(),
            Some(LoudnessStatus {
                applied_gain_db: -1.33,
                ..source.clone()
            }),
        );
        let next_plan = crate::loudness_manager::NativeNormalizationGainPlan::mono(
            source.clone(),
            Some(LoudnessStatus {
                applied_gain_db: -4.33,
                ..source.clone()
            }),
        );
        let after_activation_plan = crate::loudness_manager::NativeNormalizationGainPlan::mono(
            source.clone(),
            Some(LoudnessStatus {
                applied_gain_db: -6.0,
                ..source
            }),
        );

        let plan_state = Arc::new(std::sync::Mutex::new(Some(old_plan.clone())));
        let mut queued = queued_gain_fixture(1_000, 1, -1.33);
        queued.generation = 31;
        queued.replace_normalization_plan = true;
        queued.normalization_plan = Some(old_plan);
        let (activation_tx, activation_rx) = std_mpsc::channel();
        queued.activation_tx = activation_tx;
        let control = QueuedNormalizationControl {
            generation: 31,
            output_channels: 2,
            normalization_gain_target: queued.normalization_gain_target.clone(),
            normalization_ramp_ms: queued.normalization_ramp_ms.clone(),
            normalization_plan: plan_state,
        };

        assert!(update_queued_normalization(&control, 32, &next_plan, 80, true).is_none());
        assert!(
            (f32::from_bits(control.normalization_gain_target.load(Ordering::Acquire))
                - gain_db_to_linear(-1.33))
            .abs()
                < 1.0e-6
        );
        let (_, selected) =
            update_queued_normalization(&control, 31, &next_plan, 80, true).unwrap();
        assert_eq!(selected.applied_gain_db, -4.33);
        queued.pending.extend(std::iter::repeat(0.5).take(100));
        let first = queued.next().unwrap();
        assert!(
            (first - 0.5 * gain_db_to_linear(-4.33)).abs() < 1.0e-6,
            "the first audible sample uses the replacement plan"
        );
        // The worker validated generation 31 while queued. Force activation
        // before it publishes a second album result through that same control.
        assert!(
            update_queued_normalization(&control, 31, &after_activation_plan, 0, true).is_none()
        );
        assert_eq!(control.normalization_ramp_ms.load(Ordering::Relaxed), 80);
        let activation = activation_rx.recv().unwrap();
        let mut worker_control = Some(control.clone());
        let activated_plan = take_queued_plan_for_activation(
            &mut worker_control,
            activation.generation,
            activation.normalization_plan.clone(),
        );
        assert_eq!(
            activated_plan.unwrap().select(2).applied_gain_db,
            -4.33,
            "worker activation reconciles the latest queued plan"
        );
        assert!(worker_control.is_none());
        let rendered = (0..99).map(|_| queued.next().unwrap()).collect::<Vec<_>>();
        assert!((rendered.last().unwrap() - 0.5 * gain_db_to_linear(-4.33)).abs() < 1.0e-6);

        // After activation the same target Arc is owned by active Playback, so
        // an active-generation update changes subsequent samples and the plan
        // retained for a later reconnect.
        let selected = update_normalization_gain_target(
            2,
            &activation.normalization_gain_target,
            &activation.normalization_ramp_ms,
            &after_activation_plan,
            5,
        );
        assert_eq!(selected.applied_gain_db, -6.0);
        queued.normalization_plan = Some(after_activation_plan);
        let after_ramp = (0..11)
            .map(|_| queued.apply_normalization_gain(0.5))
            .last()
            .unwrap();
        assert!((after_ramp - 0.5 * gain_db_to_linear(-6.0)).abs() < 1.0e-6);
    }

    #[test]
    fn stale_normalization_refresh_cannot_replace_reconnects_other_generation() {
        use crate::loudness::{MeasurementProvenance, NormalizationMode};
        use crate::loudness_manager::{LoudnessStatus, LoudnessStatusKind};
        let status = LoudnessStatus {
            mode: NormalizationMode::Track,
            status: LoudnessStatusKind::Applied,
            applied_gain_db: -3.0,
            measurement_source: Some(MeasurementProvenance::FfmpegAnalysis),
            reason: None,
            source_resource_key: Some("reconnect-resource".into()),
            stream: None,
            album: None,
        };
        let plan = crate::loudness_manager::NativeNormalizationGainPlan::fixed(status);
        let mut reconnect = Reconnect {
            generation: 42,
            source: AudioSource {
                input: "fixture.wav".into(),
                ffmpeg: "ffmpeg".into(),
                headers: vec![],
                decoder_hint: None,
                cenc: None,
                transport: Default::default(),
            },
            position: 0.0,
            end: None,
            paused: false,
            attempts: 0,
            last_error: "fixture device loss".into(),
            retry_at: Instant::now(),
            normalization_gain_db: 0.0,
            normalization_plan: None,
        };
        assert!(!update_reconnect_normalization_plan(
            &mut reconnect,
            41,
            plan.clone()
        ));
        assert!(reconnect.normalization_plan.is_none());
        assert!(update_reconnect_normalization_plan(
            &mut reconnect,
            42,
            plan
        ));
        assert!(reconnect.normalization_plan.is_some());
    }

    #[test]
    fn native_gain_changes_ramp_without_a_pcm_step() {
        let mut ramp = queued_gain_fixture(1_000, 1, -6.0);
        ramp.normalization_ramp_ms.store(5, Ordering::Relaxed);
        ramp.normalization_gain_target
            .store(1.0f32.to_bits(), Ordering::Release);
        let generated = [1.0_f32; 6];
        let rendered = generated
            .iter()
            .map(|sample| ramp.apply_normalization_gain(*sample))
            .collect::<Vec<_>>();
        assert!(rendered.windows(2).all(|pair| pair[0] <= pair[1]));
        assert!(
            rendered[0] < 0.7,
            "first ramped sample avoids a full-scale jump"
        );
        assert_eq!(*rendered.last().unwrap(), 1.0);
    }

    #[test]
    fn failed_zero_pcm_preload_activates_only_at_selection_without_claiming_first_audio() {
        let healthy = DecoderSession::default();
        let failed = Arc::new(DecoderSession::default());
        failed.storage_faults.record(
            storage_fault::Operation::Write,
            &std::io::Error::from(std::io::ErrorKind::QuotaExceeded),
        );
        let (tx, rx) = std_mpsc::sync_channel(1);
        drop(tx);
        let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
        let (activation_tx, activation_rx) = std_mpsc::channel();
        let active_generation = Arc::new(AtomicU64::new(1));
        let decode_failed = Arc::new(AtomicBool::new(true));
        let mut queued = QueuedSamples {
            reserve: None,
            reserve_diagnostics: None,
            decoder_session: failed.clone(),
            rx,
            pending: VecDeque::new(),
            channels: 1,
            sample_rate: 48_000,
            samples_played: Arc::new(AtomicU64::new(0)),
            voice_samples: 0,
            silence_phase: 0,
            aligning_after_silence: false,
            alignment_phase: 0,
            generation: 2,
            active_generation: active_generation.clone(),
            activation_gate: new_activation_gate(),
            queued_successor_generation: Arc::new(AtomicU64::new(0)),
            clock: Arc::new(audible_clock::Clock::new(0.)),
            initial_position: 0.,
            started: false,
            activated: false,
            cancelled: Arc::new(AtomicBool::new(false)),
            tap_writer: crate::test_pcm_tap().writer(2, 48_000, 1),
            events,
            duration_bits: Arc::new(AtomicU64::new(f64::NAN.to_bits())),
            decoder_diagnostics: Arc::new(std::sync::Mutex::new(None)),
            source_rate: Arc::new(std::sync::atomic::AtomicU32::new(48_000)),
            source_channels: Arc::new(std::sync::atomic::AtomicU32::new(1)),
            decode_failed: decode_failed.clone(),
            incomplete_end: Arc::new(AtomicBool::new(false)),
            source: AudioSource {
                input: "fixture".into(),
                ffmpeg: "unused".into(),
                headers: vec![],
                decoder_hint: None,

                cenc: None,
                transport: Default::default(),
            },
            end: None,
            activation_tx,
            buffering: Arc::new(AtomicBool::new(false)),
            normalization_gain_target: Arc::new(AtomicU32::new(1.0_f32.to_bits())),
            normalization_ramp_ms: Arc::new(AtomicU32::new(80)),
            normalization_plan: None,
            replace_normalization_plan: false,
            normalization_current_gain: 1.0,
            normalization_seen_target: 1.0_f32.to_bits(),
            normalization_ramp_start: 1.0,
            normalization_ramp_total: 0,
            normalization_ramp_remaining: 0,
            exhausted: false,
        };
        // The next reader's failure cannot affect the healthy current reader.
        assert!(active_storage_failure_event(1, &healthy, &AtomicBool::new(false)).is_none());
        assert_eq!(active_generation.load(Ordering::Relaxed), 1);
        assert!(activation_rx.try_recv().is_err());
        assert!(received.try_recv().is_err());
        // The mixer reaches this occurrence: activate ownership despite zero produced PCM.
        assert_eq!(queued.next(), None);
        let activation = activation_rx.try_recv().unwrap();
        assert_eq!(activation.generation, 2);
        assert_eq!(active_generation.load(Ordering::Relaxed), 2);
        assert!(activation.decode_failed.load(Ordering::Relaxed));
        assert!(
            received.try_recv().is_err(),
            "zero PCM must not publish Started"
        );
        assert!(matches!(
            active_storage_failure_event(
                activation.generation,
                &activation.decoder_session,
                &activation.cancel
            ),
            Some(OutputEvent::LocalStorageFailed { generation: 2, .. })
        ));
        assert!(decode_failed.load(Ordering::Relaxed));
        // Re-publishing at the active boundary is independent of the already-set failed flag.
        assert!(active_storage_failure_event(2, &failed, &AtomicBool::new(false)).is_some());
        assert!(active_storage_failure_event(2, &failed, &AtomicBool::new(true)).is_none());
        assert_eq!(queued.next(), None);
        assert!(activation_rx.try_recv().is_err(), "activate only once");
    }

    #[test]
    fn cancelled_storage_fault_is_not_published_and_unrelated_failure_stays_generic() {
        let faults = storage_fault::Faults::default();
        faults.record(
            storage_fault::Operation::Write,
            &std::io::Error::from(std::io::ErrorKind::StorageFull),
        );
        assert!(
            decode_failure_event(1, "ignored".into(), &faults, &AtomicBool::new(true)).is_none()
        );
        assert!(matches!(
            decode_failure_event(2, "ignored".into(), &faults, &AtomicBool::new(false)),
            Some(OutputEvent::LocalStorageFailed { generation: 2, .. })
        ));
        assert!(matches!(
            decode_failure_event(
                3,
                "network".into(),
                &storage_fault::Faults::default(),
                &AtomicBool::new(false)
            ),
            Some(OutputEvent::Failed { generation: 3, .. })
        ));
    }

    // Uses the real downloader and Rodio decoder, without disk filling or an audio device.
    fn run_storage_fault_fixture_child() {
        use std::process::{Child, Command, Stdio};
        type Drain = JoinHandle<(Vec<u8>, usize)>;
        fn drain(mut pipe: impl Read) -> (Vec<u8>, usize) {
            const CAP: usize = 16 * 1024;
            let mut kept = Vec::new();
            let mut total = 0usize;
            let mut bytes = [0u8; 4096];
            loop {
                match pipe.read(&mut bytes) {
                    Ok(0) => break,
                    Ok(count) => {
                        total = total.saturating_add(count);
                        let retain = count.min(CAP.saturating_sub(kept.len()));
                        kept.extend_from_slice(&bytes[..retain]);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            (kept, total)
        }
        struct OwnedChild {
            child: Option<Child>,
            stdout: Option<Drain>,
            stderr: Option<Drain>,
        }
        impl OwnedChild {
            fn stop(&mut self) {
                if let Some(child) = self.child.as_mut() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                self.child = None;
            }
            fn collect(&mut self) -> ((Vec<u8>, usize), (Vec<u8>, usize)) {
                let stdout = self
                    .stdout
                    .take()
                    .and_then(|pipe| pipe.join().ok())
                    .unwrap_or_default();
                let stderr = self
                    .stderr
                    .take()
                    .and_then(|pipe| pipe.join().ok())
                    .unwrap_or_default();
                (stdout, stderr)
            }
        }
        impl Drop for OwnedChild {
            fn drop(&mut self) {
                self.stop();
                let _ = self.collect();
            }
        }
        let child = Command::new(std::env::current_exe().expect("test executable path"))
            .args(["--exact", "native_output::tests::stream_download_rodio_retains_local_write_failure_instead_of_clean_eof", "--nocapture", "--test-threads=1"])
            .env("BURRATA_STORAGE_FAULT_FIXTURE_CHILD_V1", "1")
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped())
            .spawn().expect("spawn owned storage fault fixture");
        // Install the owner before spawning drain threads so a drain-spawn panic
        // cannot leave the child running. Every pipe is drained beyond the cap.
        let mut owner = OwnedChild {
            child: Some(child),
            stdout: None,
            stderr: None,
        };
        let stdout = owner.child.as_mut().unwrap().stdout.take().unwrap();
        let stderr = owner.child.as_mut().unwrap().stderr.take().unwrap();
        owner.stdout = Some(thread::spawn(move || drain(stdout)));
        owner.stderr = Some(thread::spawn(move || drain(stderr)));
        let deadline = Instant::now() + Duration::from_secs(25);
        let outcome = loop {
            match owner.child.as_mut().unwrap().try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) if Instant::now() < deadline => {
                    thread::park_timeout(Duration::from_millis(10))
                }
                Ok(None) => break Err("owned storage fault fixture exceeded25s"),
                Err(_) => break Err("could not wait for owned storage fault fixture"),
            }
        };
        if outcome.is_ok() {
            // try_wait(Some) has already reaped this exact child; no signal on success.
            owner.child = None;
        } else {
            owner.stop(); // kill+wait before joining pipes on timeout/error.
        }
        let ((stdout, stdout_bytes), (stderr, stderr_bytes)) = owner.collect();
        let output = format!(
            "stdout({stdout_bytes}bytes, retained={}):\n{}\nstderr({stderr_bytes}bytes, retained={}):\n{}",
            stdout.len(),
            String::from_utf8_lossy(&stdout),
            stderr.len(),
            String::from_utf8_lossy(&stderr)
        );
        match outcome {
            Ok(status) => assert!(
                status.success(),
                "owned storage fault fixture failed: {status}\n{output}"
            ),
            Err(reason) => panic!("{reason}; child killed/reaped\n{output}"),
        }
        // Keep finite child phases visible on --nocapture successful runs too.
        eprintln!("{output}");
    }

    #[test]
    fn stream_download_rodio_retains_local_write_failure_instead_of_clean_eof() {
        if std::env::var("BURRATA_STORAGE_FAULT_FIXTURE_CHILD_V1").as_deref() != Ok("1") {
            run_storage_fault_fixture_child();
            return;
        }
        fn phase(kind: &str, phase: &str) {
            eprintln!("storage_fault_fixture kind={kind} phase={phase}");
        }

        use stream_download::storage::{
            memory::{MemoryStorage, MemoryStorageProvider},
            StorageProvider,
        };
        // StreamDownload waits for the entire requested read range. Model
        // ordinary short streaming reads so decoder read-ahead cannot demand
        // the gated tail before the first sample releases it.
        struct ChunkedReader<R> {
            inner: R,
            enabled: Arc<AtomicBool>,
            position: u64,
        }
        impl<R: Read> Read for ChunkedReader<R> {
            fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
                let length = bytes.len().min(8192);
                assert!(
                    self.enabled.load(Ordering::Acquire) || self.position + length as u64 <= 65536,
                    "decoder requested the gated tail before its first sample"
                );
                let read = self.inner.read(&mut bytes[..length])?;
                self.position += read as u64;
                Ok(read)
            }
        }
        impl<R: std::io::Seek> std::io::Seek for ChunkedReader<R> {
            fn seek(&mut self, position: std::io::SeekFrom) -> std::io::Result<u64> {
                let position = self.inner.seek(position)?;
                self.position = position;
                Ok(position)
            }
        }
        struct Inject {
            enabled: Arc<AtomicBool>,
            kind: Option<std::io::ErrorKind>,
        }
        struct Writer {
            inner: MemoryStorage,
            enabled: Arc<AtomicBool>,
            kind: Option<std::io::ErrorKind>,
        }
        impl Write for Writer {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                if self.enabled.load(Ordering::Acquire) {
                    if let Some(kind) = self.kind {
                        #[cfg(unix)]
                        {
                            return Err(std::io::Error::from_raw_os_error(
                                if kind == std::io::ErrorKind::QuotaExceeded {
                                    libc::EDQUOT
                                } else {
                                    libc::ENOSPC
                                },
                            ));
                        }
                        #[cfg(not(unix))]
                        {
                            return Err(std::io::Error::from(kind));
                        }
                    }
                }
                self.inner.write(bytes)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                self.inner.flush()
            }
        }
        impl std::io::Seek for Writer {
            fn seek(&mut self, position: std::io::SeekFrom) -> std::io::Result<u64> {
                self.inner.seek(position)
            }
        }
        impl StorageProvider for Inject {
            type Reader = MemoryStorage;
            type Writer = Writer;
            fn into_reader_writer(
                self,
                length: Option<u64>,
            ) -> std::io::Result<(Self::Reader, Self::Writer)> {
                let (reader, writer) = MemoryStorageProvider.into_reader_writer(length)?;
                Ok((
                    reader,
                    Writer {
                        inner: writer,
                        enabled: self.enabled,
                        kind: self.kind,
                    },
                ))
            }
        }
        for kind in [
            None,
            Some(std::io::ErrorKind::QuotaExceeded),
            Some(std::io::ErrorKind::StorageFull),
        ] {
            let kind_name = match kind {
                None => "normal_eof",
                Some(std::io::ErrorKind::QuotaExceeded) => "quota",
                _ => "no_space",
            };
            phase(kind_name, "start");
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let wav = pcm_wav(48_000, 1, 4);
            let length = wav.len();
            let (release, gate) = std_mpsc::channel();
            let server = thread::spawn(move || {
                let mut stream = accept_loopback(&listener, Duration::from_secs(5)).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                    assert!(request.len() < 8192);
                }
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
                stream.write_all(&wav[..65536]).unwrap();
                stream.flush().unwrap();
                gate.recv_timeout(Duration::from_secs(5)).unwrap();
                let _ = stream.write_all(&wav[65536..]);
            });
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .unwrap();
            let enabled = Arc::new(AtomicBool::new(false));
            let session = DecoderSession::default();
            let faults = session.storage_faults.clone();
            let reader = runtime.block_on(async {
                let client = stream_download::http::reqwest::Client::builder()
                    .no_proxy()
                    .timeout(Duration::from_secs(5))
                    .build()
                    .unwrap();
                let stream = stream_download::http::HttpStream::new(
                    client,
                    format!("http://{address}/audio").parse().unwrap(),
                )
                .await
                .unwrap();
                stream_download::StreamDownload::from_stream(
                    stream,
                    storage_fault::Observed {
                        inner: Inject {
                            enabled: enabled.clone(),
                            kind,
                        },
                        faults: faults.clone(),
                    },
                    stream_download::Settings::default().prefetch_bytes(32768),
                )
                .await
                .unwrap()
            });
            phase(kind_name, "reader_ready");
            // Unknown byte length avoids an eager seek to the yet-unreleased tail.
            let mut decoder = build_native_decoder(
                BufReader::new(Box::new(ChunkedReader {
                    inner: reader,
                    enabled: enabled.clone(),
                    position: 0,
                }) as Box<dyn ReadSeekSend>),
                None,
            )
            .unwrap();
            phase(kind_name, "decoder_ready");
            assert!(decoder.next().is_some());
            phase(kind_name, "first_sample");
            enabled.store(true, Ordering::Release);
            release.send(()).unwrap();
            phase(kind_name, "tail_released");
            let consumed = decoder.by_ref().count();
            eprintln!(
                "storage_fault_fixture kind={kind_name} phase=count_done consumed={consumed}"
            );
            server.join().unwrap();
            phase(kind_name, "server_done");
            match kind {
                None => {
                    assert!(consumed >= 48_000 * 3);
                    assert_eq!(faults.get(), None);
                }
                Some(kind) => {
                    assert!(consumed < 48_000 * 4);
                    let expected = if kind == std::io::ErrorKind::QuotaExceeded {
                        storage_fault::Kind::QuotaExceeded
                    } else {
                        storage_fault::Kind::NoSpace
                    };
                    assert_eq!(
                        faults.get(),
                        Some(storage_fault::Fault {
                            operation: storage_fault::Operation::Write,
                            kind: expected
                        })
                    );
                    // Same session/read cache retains evidence; a new reader/session is independent.
                    assert_eq!(session.storage_faults.get(), faults.get());
                    assert_eq!(DecoderSession::default().storage_faults.get(), None);
                }
            }
            phase(kind_name, "case_done");
        }
        phase("all", "child_done");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stream_ahead_excludes_radio_live_hls_and_encrypted_before_scheduling() {
        use burrata_core::models::{Candidate, Track};
        let dir = tempfile::tempdir().unwrap();
        let manager = crate::observed_analysis::ObservedAnalysis::new(Arc::new(
            crate::open_test_store(&dir.path().join("library.sqlite")).unwrap(),
        ));
        for (generation, case) in ["playlist", "mime", "encrypted", "radio"]
            .into_iter()
            .enumerate()
        {
            let generation = generation as u64 + 1;
            let tap = crate::pcm_tap::PcmTap::new();
            let track = Track {
                id: "fixture".into(),
                provider: if case == "radio" { "radio" } else { "youtube" }.into(),
                ..Default::default()
            };
            let candidate = Candidate {
                id: track.id.clone(),
                provider: "youtube".into(),
                ..Default::default()
            };
            manager.begin(tap.clone(), generation, &track, Some(&candidate), 32., 0.);
            let mut source = AudioSource {
                input: "https://media.invalid/track".into(),
                ffmpeg: "ffmpeg".into(),
                headers: vec![],
                cenc: None,
                decoder_hint: Some(AudioSourceDecoderHint {
                    mime_type: Some("audio/mp4".into()),
                    codec: Some("aac".into()),
                    duration_seconds: Some(32.),
                    content_length: Some(1024),
                    has_video: false,
                    decode_policy: AudioSourceDecodePolicy::Automatic,
                    decoder_fingerprint: None,
                }),
                transport: Default::default(),
            };
            match case {
                "playlist" => source.input.push_str(".M3U8?variant=1"),
                "mime" => {
                    let hint = source.decoder_hint.as_mut().unwrap();
                    hint.mime_type = Some("application/x-mpegURL".into());
                    hint.duration_seconds = None;
                }
                "encrypted" => {
                    source.cenc = Some(EncryptedMp4Audio::new(
                        CencDecryptionKey::from_hex("0123456789abcdef0123456789abcdef").unwrap(),
                    ))
                }
                _ => {}
            }
            assert!(
                tap.ahead.pending_for_source(generation, &source).is_none(),
                "{case}"
            );
            assert!(tap.ahead.pending(generation).is_none(), "{case}");
            let mut writer = tap.writer(generation, 48000, 2);
            for i in 1..=9600 {
                writer.push_with_position(0.25, Some(i as f64 / 96000.));
            }
            let mut result = tap.waveform_snapshot(generation, 32., 200).unwrap();
            tap.ahead.attach(&mut result, 0.);
            assert_eq!(
                serde_json::to_value(result).unwrap()["aheadReason"],
                "not-eligible",
                "{case}"
            );
        }
    }

    #[cfg(all(target_os = "linux", not(feature = "experimental-opus")))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stream_ahead_youtube_ffmpeg_publishes_unplayed_bins() {
        check_youtube_ffmpeg(false, 0., false).await;
    }

    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stream_ahead_youtube_ffmpeg_aac_mp4() {
        check_youtube_ffmpeg(true, 0., false).await;
    }

    #[cfg(target_os = "linux")]
    #[cfg(not(feature = "experimental-opus"))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stream_ahead_youtube_offset_resume() {
        check_youtube_ffmpeg(false, 114., false).await;
    }

    #[cfg(all(target_os = "linux", not(feature = "experimental-opus")))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stream_ahead_youtube_offset_early_seek() {
        check_youtube_ffmpeg(false, 114., true).await;
    }

    #[cfg(target_os = "linux")]
    async fn check_youtube_ffmpeg(aac: bool, position: f64, seek: bool) {
        let duration = position + 32.;
        use burrata_core::models::{Candidate, Track};
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let manager = crate::observed_analysis::ObservedAnalysis::new(Arc::new(
            crate::open_test_store(&dir.path().join("library.sqlite")).unwrap(),
        ));
        let tap = crate::pcm_tap::PcmTap::new();
        let track = Track {
            id: "youtube:fixture".into(),
            provider: "youtube".into(),
            ..Default::default()
        };
        let candidate = Candidate {
            id: track.id.clone(),
            provider: track.provider.clone(),
            ..Default::default()
        };
        // Beat reuse requires the same resolved encoding on both plays.
        let quality = if aac {
            serde_json::json!({"formatId": "140", "codec": "mp4a.40.2"})
        } else {
            serde_json::json!({"formatId": "251", "codec": "opus"})
        };
        manager.begin_resolved(
            tap.clone(),
            if seek { 70 } else { 71 },
            &track,
            Some(&candidate),
            duration,
            if seek { 0. } else { position },
            &quality,
        );
        // Stand in for the external process only. No HTTP or audio device.
        let executable = dir.path().join("ffmpeg");
        let media = dir.path().join(if aac { "beat.m4a" } else { "beat.webm" });
        let mut wav = pcm_wav(44100, 1, duration as u32);
        for (i, sample) in wav[44..].chunks_exact_mut(2).enumerate() {
            let t = (i % 22050) as f64 / 44100.;
            let v = (30000. * (std::f64::consts::TAU * 80. * t).sin() * (-t / 0.04).exp()) as i16;
            sample.copy_from_slice(&v.to_le_bytes());
        }
        let input = dir.path().join("beat.wav");
        std::fs::write(&input, wav).unwrap();
        assert!(std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(input)
            .args(if aac {
                &["-c:a", "aac", "-movflags", "+faststart"][..]
            } else {
                &["-c:a", "libopus"][..]
            })
            .arg(&media)
            .status()
            .unwrap()
            .success());
        crate::test_script::write(
            &executable,
            r#"#!/bin/sh
case " $* " in
  *" pipe:0 "*) exec ffmpeg "$@" ;;
  *) exec head -c 2097152 /dev/zero ;;
esac
"#,
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let source = AudioSource {
            input: "http://127.0.0.1/webview-audio/fixture".into(),
            ffmpeg: executable,
            headers: vec![],
            cenc: None,
            decoder_hint: Some(AudioSourceDecoderHint {
                mime_type: Some(if aac { "audio/mp4" } else { "audio/webm" }.into()),
                codec: Some(if aac { "mp4a.40.2" } else { "opus" }.into()),
                duration_seconds: Some(duration),
                content_length: Some(media.metadata().unwrap().len()),
                has_video: false,
                decode_policy: AudioSourceDecodePolicy::Automatic,
                decoder_fingerprint: None,
            }),
            transport: Default::default(),
        };
        let fallback = DecoderSession::default();
        fallback
            .stream_stats
            .network_reader
            .store(true, Ordering::Relaxed);
        assert!(!can_read_ffmpeg_ahead(&source, &fallback));
        let mut direct = source.clone();
        direct.input = "https://media.invalid/track".into();
        assert!(can_read_ffmpeg_ahead(&direct, &DecoderSession::default()));
        let mut transcode = source.clone();
        transcode.input = "http://127.0.0.1/remote-audio/fixture".into();
        assert!(!can_read_ffmpeg_ahead(
            &transcode,
            &DecoderSession::default()
        ));
        assert!(should_use_ffmpeg_for_source(&source));
        let (mixer, mut output) = rodio::mixer::mixer(
            std::num::NonZeroU16::new(2).unwrap(),
            std::num::NonZeroU32::new(48000).unwrap(),
        );
        let (events, _rx) = tokio::sync::mpsc::unbounded_channel();
        let session = Arc::new(DecoderSession::default());
        // The app runs one look-ahead analysis at a time, so these take turns;
        // otherwise the last in line would run out of its time limit.
        static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        // One that finishes must not withdraw another's demand.
        let demand = format!("ahead-test-{aac}-{seek}-{position}");
        fn usage(who: libc::c_int) -> (f64, i64) {
            let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
            // SAFETY: successful getrusage initializes the output.
            let usage = unsafe {
                assert_eq!(libc::getrusage(who, usage.as_mut_ptr()), 0);
                usage.assume_init()
            };
            (
                (usage.ru_utime.tv_sec + usage.ru_stime.tv_sec) as f64
                    + (usage.ru_utime.tv_usec + usage.ru_stime.tv_usec) as f64 / 1e6,
                usage.ru_maxrss as i64,
            )
        }
        let before = usage(libc::RUSAGE_SELF);
        let children = usage(libc::RUSAGE_CHILDREN);
        let started = Instant::now();
        eprintln!("fixture bytes {}", media.metadata().unwrap().len());
        session.ahead_fixture.set(media).unwrap();
        if seek {
            let first = start_playback(
                &mixer,
                1.,
                70,
                source.clone(),
                0.,
                None,
                0.,
                48000,
                2,
                events.clone(),
                tap.clone(),
                session.clone(),
                false,
            );
            let handoff = Arc::new(AtomicBool::new(false));
            session.bind(&handoff);
            crate::stream_ahead::cancel_analysis(&first.cancel);
            first.player.stop();
            assert_eq!(first.samples.load(Ordering::Relaxed), 0);
        }
        let playback = start_playback(
            &mixer,
            1.,
            71,
            source,
            position,
            None,
            position,
            48000,
            2,
            events,
            tap.clone(),
            session.clone(),
            false,
        );
        assert!(session.ahead.lock().unwrap().is_some());
        crate::stream_ahead::set_waveform_demand(&demand, true);
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut found = false;
        while Instant::now() < deadline {
            for _ in 0..960 {
                output.next();
            }
            let played = playback.samples.load(Ordering::Relaxed) as f64 / 96000.;
            if let Ok(mut snapshot) = tap.waveform_snapshot(71, duration, 200) {
                tap.ahead.attach(&mut snapshot, 0.);
                if snapshot.ahead.is_none() {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                }
                let value = serde_json::to_value(snapshot).unwrap();
                assert!(value.get("aheadReason").is_none());
                assert_eq!(value["ahead"]["complete"], false);
                let bins = value["ahead"]["bins"].as_array().unwrap();
                found = played > 0.
                    && bins.iter().enumerate().any(|(i, b)| {
                        !b.is_null() && i as f64 * duration / bins.len() as f64 > position + played
                    });
                if found {
                    break;
                }
            }
            thread::sleep(Duration::from_millis(5));
        }
        let deadline = Instant::now() + Duration::from_secs(24);
        let mut progressive = false;
        while Instant::now() < deadline {
            if let Some(preview) = tap.ahead.preview(71, duration) {
                let v = serde_json::to_value(preview).unwrap();
                let bins = v["bins"].as_array().unwrap();
                if !v["beatGrid"].is_null() && !bins[bins.len() / 2].is_null() {
                    if v["complete"] == true {
                        break;
                    }
                    if !progressive {
                        eprintln!("grid and midpoint coverage {:?}", started.elapsed());
                    }
                    progressive = true;
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            progressive,
            "missing grid and peaks at midpoint with only 5.46s playback PCM"
        );
        assert!(
            tap.ahead.preview(71, duration).is_some_and(|p| {
                let value = serde_json::to_value(p).unwrap();
                value["complete"] == true && !value["beatGrid"].is_null()
            }),
            "whole recording did not finish"
        );
        let after = usage(libc::RUSAGE_SELF);
        let child = usage(libc::RUSAGE_CHILDREN);
        eprintln!(
            "complete {:?}, CPU {:.3}s + child {:.3}s, RSS KiB {} -> {}, child max {}",
            started.elapsed(),
            after.0 - before.0,
            child.0 - children.0,
            before.1,
            after.1,
            child.1
        );
        // Replaying this recording must have full peaks and beats immediately,
        // without another request or waiting for observed playback EOF.
        manager.begin_resolved(
            tap.clone(),
            72,
            &track,
            Some(&candidate),
            duration,
            0.,
            &quality,
        );
        // Light results can still be upgraded, so pending() may return a
        // parked job. Check the complete cached result itself below.
        let replay = serde_json::to_value(tap.ahead.preview(72, duration).unwrap()).unwrap();
        assert_eq!(replay["complete"], true);
        assert!(replay["beatGrid"]["beatCount"].as_u64().unwrap() > 8);
        assert!(replay["bins"]
            .as_array()
            .unwrap()
            .iter()
            .all(|bin| !bin.is_null()));
        // Without resolver metadata only the recording's peaks are reusable.
        manager.begin(tap.clone(), 73, &track, Some(&candidate), duration, 0.);
        let unresolved = serde_json::to_value(tap.ahead.preview(73, duration).unwrap()).unwrap();
        assert_eq!(unresolved["bins"], replay["bins"]);
        assert!(unresolved["beatGrid"].is_null());
        assert!(playback.samples.load(Ordering::Relaxed) < 96000 * 2);
        playback.cancel.store(true, Ordering::Relaxed);
        playback.player.stop();
        crate::stream_ahead::set_waveform_demand(&demand, false);
        assert!(found, "missing preview beyond played PCM");
    }

    #[test]
    fn stream_ahead_requires_activation_and_buffer_in_either_order() {
        for active_first in [false, true] {
            let mut gate = AheadActivation::default();
            let start = Some(Box::new(|| {}) as Box<dyn FnOnce() + Send>);
            let (first, second) = if active_first {
                (None, start)
            } else {
                (start, None)
            };
            assert!(gate.update(first).is_none());
            assert!(gate.update(second).is_some());
            assert!(gate.update(None).is_none());
        }
    }

    #[test]
    fn stream_ahead_counts_only_unplayed_active_pcm() {
        let stats = Arc::new(StreamRuntimeStats::default());
        let active = Arc::new(AtomicU64::new(6));
        let played = Arc::new(AtomicU64::new(96000));
        let stalled = Arc::new(AtomicBool::new(false));
        let reserve =
            stats.playback_reserve(7, active.clone(), played.clone(), stalled.clone(), 96000);
        stats.pcm_produced_samples.store(120000, Ordering::Relaxed);
        assert_eq!(reserve().0, 0);
        active.store(7, Ordering::Release);
        assert_eq!(reserve().0, 250);
        stats.paused.store(true, Ordering::Release);
        assert_eq!(reserve().0, 0);
        stats.paused.store(false, Ordering::Release);
        stalled.store(true, Ordering::Relaxed);
        assert_eq!(reserve().0, 0);
        stalled.store(false, Ordering::Relaxed);
        played.store(119040, Ordering::Relaxed);
        assert_eq!(reserve().0, 10);
    }

    #[test]
    fn buffering_facts_distinguish_blocked_reader_from_no_pcm_without_exposing_source() {
        struct HeldRead {
            entered: std_mpsc::Sender<()>,
            release: std_mpsc::Receiver<()>,
        }
        impl Read for HeldRead {
            fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
                self.entered.send(()).unwrap();
                self.release.recv_timeout(Duration::from_secs(2)).unwrap();
                bytes[0] = 0;
                Ok(1)
            }
        }
        let stats = Arc::new(StreamRuntimeStats::default());
        let (entered, entered_rx) = std_mpsc::channel();
        let (release, release_rx) = std_mpsc::channel();
        let reader_stats = stats.clone();
        let worker = thread::spawn(move || {
            let mut reader = TimedStreamReader {
                inner: HeldRead {
                    entered,
                    release: release_rx,
                },
                stats: reader_stats,
            };
            reader.read(&mut [0]).unwrap()
        });
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let blocked = stats.snapshot(12);
        assert!(blocked.reader_observed);
        assert!(blocked.read_in_flight_ms.is_some());
        assert_eq!(blocked.bytes_read, 0);
        assert_eq!(blocked.pcm_consumed_samples, 12);
        assert_eq!(blocked.download_progress_age_ms, None);
        release.send(()).unwrap();
        assert_eq!(worker.join().unwrap(), 1);
        let completed = stats.snapshot(12);
        assert_eq!(completed.read_in_flight_ms, None);
        assert_eq!(completed.bytes_read, 1);
        let encoded = serde_json::to_value(completed).unwrap();
        assert_eq!(encoded.as_object().unwrap().len(), 12);
        assert!(encoded
            .as_object()
            .unwrap()
            .values()
            .all(|value| value.is_boolean() || value.is_number() || value.is_null()));
    }

    #[test]
    fn buffering_facts_report_real_held_seek_and_clear_after_completion_or_error() {
        struct HeldSeek {
            entered: std_mpsc::Sender<()>,
            release: std_mpsc::Receiver<()>,
            fail: bool,
        }
        impl std::io::Seek for HeldSeek {
            fn seek(&mut self, _: std::io::SeekFrom) -> std::io::Result<u64> {
                self.entered.send(()).unwrap();
                self.release.recv_timeout(Duration::from_secs(2)).unwrap();
                if self.fail {
                    Err(std::io::Error::other("private fixture source"))
                } else {
                    Ok(123)
                }
            }
        }
        for fail in [false, true] {
            let stats = Arc::new(StreamRuntimeStats::default());
            let (entered, entered_rx) = std_mpsc::channel();
            let (release, release_rx) = std_mpsc::channel();
            let worker_stats = stats.clone();
            let worker = thread::spawn(move || {
                let mut reader = TimedStreamReader {
                    inner: HeldSeek {
                        entered,
                        release: release_rx,
                        fail,
                    },
                    stats: worker_stats,
                };
                std::io::Seek::seek(&mut reader, std::io::SeekFrom::Start(123))
            });
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let blocked = stats.snapshot(0);
            assert!(blocked.seek_in_flight_ms.is_some());
            assert_eq!(
                blocked.read_in_flight_ms, None,
                "seek waiting must not masquerade as read waiting"
            );
            release.send(()).unwrap();
            let result = worker.join().unwrap();
            assert_eq!(result.is_err(), fail);
            if !fail {
                assert_eq!(result.unwrap(), 123);
            }
            let completed = stats.snapshot(0);
            assert_eq!(completed.seek_in_flight_ms, None);
            assert!(completed.max_seek_ms >= blocked.seek_in_flight_ms.unwrap());
            let encoded = serde_json::to_string(&completed).unwrap();
            assert!(!encoded.contains("private"));
            assert_eq!(
                StreamRuntimeStats::default().snapshot(0).seek_in_flight_ms,
                None
            );
        }
    }

    #[test]
    fn buffering_runtime_facts_are_live_per_reader_and_have_no_invented_network_progress() {
        let stats = Arc::new(StreamRuntimeStats::default());
        let mut reader = TimedStreamReader {
            inner: Cursor::new(vec![1, 2, 3]),
            stats: stats.clone(),
        };
        assert_eq!(reader.read(&mut [0; 2]).unwrap(), 2);
        assert_eq!(stats.snapshot(0).bytes_read, 2);
        assert_eq!(reader.read(&mut [0; 2]).unwrap(), 1);
        assert_eq!(stats.snapshot(0).bytes_read, 3);
        assert_eq!(reader.read(&mut [0; 2]).unwrap(), 0);
        assert_eq!(stats.snapshot(0).bytes_read, 3);
        assert!(!stats.snapshot(0).network_reader);
        assert_eq!(stats.snapshot(0).download_progress_age_ms, None);
        assert_eq!(StreamRuntimeStats::default().snapshot(0).bytes_read, 0);
    }

    #[test]
    fn actual_loopback_body_gap_exhausts_production_pcm_while_immediate_same_wav_does_not() {
        use std::panic::{catch_unwind, AssertUnwindSafe};
        // Counter/gate driven, not a latency or realtime5-second qualification.
        for delayed in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let wav = pcm_wav(44_100, 2, 6);
            let (prefix_sent, prefix_rx) = std_mpsc::channel();
            let (release, release_rx) = std_mpsc::channel();
            let server = thread::spawn(move || {
                let mut socket = accept_loopback(&listener, Duration::from_secs(3)).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                socket
                    .set_write_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    socket.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                    assert!(request.len() < 8192);
                }
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", wav.len()).unwrap();
                if delayed {
                    socket.write_all(&wav[..65536]).unwrap();
                    socket.flush().unwrap();
                    prefix_sent.send(()).unwrap();
                    // Cancellation, not timeout or a network error, ends the held case.
                    release_rx.recv_timeout(Duration::from_secs(8)).unwrap();
                    let mut byte = [0];
                    match socket.read(&mut byte) {
                        Ok(0) => {}
                        Err(error)
                            if matches!(
                                error.kind(),
                                std::io::ErrorKind::ConnectionReset
                                    | std::io::ErrorKind::ConnectionAborted
                            ) => {}
                        _ => panic!("owned request did not close on cancellation"),
                    }
                } else {
                    socket.write_all(&wav).unwrap();
                    socket.flush().unwrap();
                    prefix_sent.send(()).unwrap();
                }
            });
            let (mixer, mut output) = rodio::mixer::mixer(
                NonZeroU16::new(2).unwrap(),
                NonZeroU32::new(44_100).unwrap(),
            );
            let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
            let session = Arc::new(DecoderSession::default());
            session.set_startup_deadline(Some(Instant::now() + Duration::from_secs(5)));
            let playback = start_playback(
                &mixer,
                0.,
                71,
                AudioSource {
                    input: format!("http://{address}/fixture.wav"),
                    ffmpeg: "not-used-by-wav-fixture".into(),
                    headers: vec![],
                    decoder_hint: None,

                    cenc: None,
                    transport: Default::default(),
                },
                0.,
                None,
                0.,
                44_100,
                2,
                events,
                crate::test_pcm_tap(),
                session.clone(),
                true,
            );
            let result = catch_unwind(AssertUnwindSafe(|| {
                prefix_rx.recv_timeout(Duration::from_secs(3)).unwrap();
                let ready_deadline = Instant::now() + Duration::from_secs(3);
                while session
                    .stream_stats
                    .pcm_produced_samples
                    .load(Ordering::Relaxed)
                    < 6 * 4096
                {
                    assert!(
                        Instant::now() < ready_deadline,
                        "initial prefix never decoded"
                    );
                    assert!(!playback.decode_failed.load(Ordering::Relaxed));
                    thread::park_timeout(Duration::from_millis(1));
                }
                // Equal initial decoded reserve prevents startup probing/scheduling from
                // being mistaken for the intentionally held input tail.
                playback.player.play();
                let deadline = Instant::now() + Duration::from_secs(3);
                let mut body_wait_observed = false;
                for _ in 0..32 {
                    let consumed = playback.samples.load(Ordering::Relaxed);
                    let target = consumed + 4096;
                    while session
                        .stream_stats
                        .pcm_produced_samples
                        .load(Ordering::Relaxed)
                        < target
                    {
                        let facts = session.stream_stats.snapshot(consumed);
                        if delayed
                            && facts.read_in_flight_ms.is_some()
                            && facts.downloaded_range_end == 65536
                            && facts.pcm_produced_samples == consumed
                        {
                            body_wait_observed = true;
                            break;
                        }
                        assert!(
                            Instant::now() < deadline,
                            "fixture producer failed to progress"
                        );
                        thread::park_timeout(Duration::from_millis(1));
                    }
                    if body_wait_observed {
                        break;
                    }
                    // Mixer framing can emit startup padding; drive by actual PCM
                    // consumption rather than assuming one iterator call per sample.
                    while playback.samples.load(Ordering::Relaxed) < target {
                        assert!(
                            Instant::now() < deadline,
                            "mixer failed to consume ready PCM"
                        );
                        assert!(output.next().is_some());
                    }
                }
                if delayed {
                    assert!(
                        body_wait_observed,
                        "known prefix should exhaust while body gate is held"
                    );
                    let consumed = playback.samples.load(Ordering::Relaxed);
                    for _ in 0..4096 {
                        assert!(output.next().is_some());
                    }
                    assert_eq!(
                        playback.samples.load(Ordering::Relaxed),
                        consumed,
                        "synthetic zeros cannot count as consumed PCM"
                    );
                    assert!(playback.buffering.load(Ordering::Relaxed));
                    let OutputEvent::Buffering {
                        generation,
                        diagnostics: Some(facts),
                    } = buffering_event(&playback)
                    else {
                        panic!("actual buffering event has no facts")
                    };
                    assert_eq!(generation, 71);
                    assert!(facts.read_in_flight_ms.is_some());
                    assert_eq!(facts.pcm_produced_samples, facts.pcm_consumed_samples);
                    assert!(facts.synthetic_silence_samples >= 4096);
                    assert!(session.storage_faults.get().is_none());
                } else {
                    assert!(!body_wait_observed);
                    assert!(playback.samples.load(Ordering::Relaxed) >= 32 * 4096);
                    assert_eq!(
                        session
                            .stream_stats
                            .synthetic_silence_samples
                            .load(Ordering::Relaxed),
                        0
                    );
                    assert!(!playback.buffering.load(Ordering::Relaxed));
                }
            }));
            // Cleanup also executes on assertion failure: stop producer, drop the queued
            // consumer to unblock send, then prove the detached decode thread returned.
            playback.cancel.store(true, Ordering::Release);
            playback.player.stop();
            drop(output);
            let finished_deadline = Instant::now() + Duration::from_secs(3);
            while !session.decode_thread_finished.load(Ordering::Acquire)
                && Instant::now() < finished_deadline
            {
                thread::park_timeout(Duration::from_millis(1));
            }
            let finished = session.decode_thread_finished.load(Ordering::Acquire);
            if finished {
                session.decoder.lock().unwrap().take();
            }
            let _ = release.send(());
            let server_result = server.join();
            assert!(
                finished,
                "owned decode thread did not settle after cancellation"
            );
            server_result.unwrap();
            if result.is_ok() {
                while let Ok(event) = received.try_recv() {
                    assert!(
                        !matches!(
                            event,
                            OutputEvent::Failed { .. } | OutputEvent::LocalStorageFailed { .. }
                        ),
                        "cancellation must not publish source/storage failure"
                    );
                }
            }
            if let Err(panic) = result {
                std::panic::resume_unwind(panic);
            }
        }
    }

    #[test]
    #[ignore = "paced software-mixer causal fixture; run alone on an idle host under an outer timeout"]
    fn paced_same_wav_input_gap_preserves_real_consumption_and_exposes_baseline_starvation() {
        use std::panic::{catch_unwind, AssertUnwindSafe};
        // Same immutable bytes in both arms; no provider request, physical audio or policy change.
        let wav = Arc::new(pcm_wav(44_100, 2, 8));
        for delayed in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let body = wav.clone();
            let (prefix_sent, prefix_rx) = std_mpsc::channel();
            let (release, release_rx) = std_mpsc::channel::<()>();
            let server = thread::spawn(move || {
                let mut socket = accept_loopback(&listener, Duration::from_secs(4)).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(4)))
                    .unwrap();
                socket
                    .set_write_timeout(Some(Duration::from_secs(4)))
                    .unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    socket.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                    assert!(request.len() < 8192);
                }
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
                if delayed {
                    socket.write_all(&body[..65536]).unwrap();
                    socket.flush().unwrap();
                    prefix_sent.send(()).unwrap();
                    // Main test releases this on a monotonic2s consumer timeline, not a server sleep.
                    release_rx.recv_timeout(Duration::from_secs(10)).unwrap();
                    // Early cleanup may close the request; cancellation is not a fixture server panic.
                    let _ = socket.write_all(&body[65536..]);
                    let _ = socket.flush();
                } else {
                    socket.write_all(&body).unwrap();
                    socket.flush().unwrap();
                    prefix_sent.send(()).unwrap();
                }
            });
            let (mixer, mut output) = rodio::mixer::mixer(
                NonZeroU16::new(2).unwrap(),
                NonZeroU32::new(44_100).unwrap(),
            );
            let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
            let session = Arc::new(DecoderSession::default());
            session.set_startup_deadline(Some(
                Instant::now()
                    + burrata_providers::playback_sources::playback_resolution_deadline(),
            ));
            let playback = start_playback(
                &mixer,
                0.,
                81,
                AudioSource {
                    input: format!("http://{address}/fixture.wav"),
                    ffmpeg: "unused-for-wav-fixture".into(),
                    headers: vec![],
                    decoder_hint: None,

                    cenc: None,
                    transport: Default::default(),
                },
                0.,
                None,
                0.,
                44_100,
                2,
                events,
                crate::test_pcm_tap(),
                session.clone(),
                false,
            );
            let result = catch_unwind(AssertUnwindSafe(|| {
                prefix_rx.recv_timeout(Duration::from_secs(4)).unwrap();
                let setup_deadline = Instant::now() + Duration::from_secs(4);
                while session
                    .stream_stats
                    .pcm_produced_samples
                    .load(Ordering::Relaxed)
                    < 6 * 4096
                    || (delayed
                        && (session.stream_stats.read_started.load(Ordering::Relaxed) == 0
                            || session
                                .stream_stats
                                .downloaded_range_end
                                .load(Ordering::Relaxed)
                                != 65536))
                {
                    assert!(
                        Instant::now() < setup_deadline,
                        "paced fixture initial prefix never decoded"
                    );
                    assert!(!playback.decode_failed.load(Ordering::Relaxed));
                    thread::park_timeout(Duration::from_millis(1));
                }
                playback.player.play();
                let origin = Instant::now();
                let mut released = !delayed;
                let mut first_starvation = None;
                let mut first_real_ms = None;
                let mut last_tick = origin;
                for tick in 0..1400u32 {
                    let due = origin + Duration::from_millis(u64::from(tick + 1) * 10);
                    while Instant::now() < due {
                        thread::park_timeout(due.saturating_duration_since(Instant::now()));
                    }
                    let now = Instant::now();
                    // Scheduling pauses are a separate fixture failure, never evidence of input causality.
                    assert!(
                        now.duration_since(last_tick) < Duration::from_millis(100),
                        "paced fixture scheduler gap"
                    );
                    last_tick = now;
                    if delayed && !released && now.duration_since(origin) >= Duration::from_secs(2)
                    {
                        release.send(()).unwrap();
                        released = true;
                    }
                    // Pace ITERATOR output, then read actual PCM accounting. Mixer startup
                    // framing/zeros do not count as consumed source samples.
                    for _ in 0..882 {
                        assert!(output.next().is_some());
                    }
                    let consumed = playback.samples.load(Ordering::Relaxed);
                    if consumed > 0 && first_real_ms.is_none() {
                        first_real_ms = Some(origin.elapsed().as_millis());
                    }
                    if first_starvation.is_none()
                        && session
                            .stream_stats
                            .synthetic_silence_samples
                            .load(Ordering::Relaxed)
                            > 0
                    {
                        let OutputEvent::Buffering {
                            generation,
                            diagnostics: Some(facts),
                        } = buffering_event(&playback)
                        else {
                            panic!("paced buffering event missing facts")
                        };
                        first_starvation = Some((origin.elapsed().as_millis(), generation, facts));
                    }
                    assert!(!playback.decode_failed.load(Ordering::Relaxed));
                    if consumed >= 44_100 * 2 * 5 {
                        assert!(
                            origin.elapsed() >= Duration::from_secs(5),
                            "five consumed seconds require five paced wall seconds"
                        );
                        break;
                    }
                }
                let consumed = playback.samples.load(Ordering::Relaxed);
                assert!(
                    consumed >= 44_100 * 2 * 5,
                    "paced fixture did not consume five real PCM seconds"
                );
                assert!(first_real_ms.is_some());
                if delayed {
                    let (at_ms, generation, facts) =
                        first_starvation.expect("held body should starve baseline");
                    assert_eq!(generation, 81);
                    assert!(
                        at_ms < 2000,
                        "body gate must still be held at first starvation"
                    );
                    assert!(facts.read_in_flight_ms.is_some());
                    assert_eq!(facts.downloaded_range_end, 65536);
                    assert_eq!(facts.pcm_produced_samples, facts.pcm_consumed_samples);
                    assert!(facts.synthetic_silence_samples > 0);
                    assert!(released);
                } else {
                    assert!(
                        first_starvation.is_none(),
                        "immediate control unexpectedly starved"
                    );
                    assert_eq!(
                        session
                            .stream_stats
                            .synthetic_silence_samples
                            .load(Ordering::Relaxed),
                        0
                    );
                }
                assert!(session.storage_faults.get().is_none());
                eprintln!(
                    "paced_body_gap delayed={delayed} consumed={consumed} elapsedMs={} firstRealMs={}",
                    origin.elapsed().as_millis(),
                    first_real_ms.unwrap()
                );
            }));
            // Same explicit owned cancellation/decoder completion protocol as the fast fixture.
            playback.cancel.store(true, Ordering::Release);
            playback.player.stop();
            drop(output);
            let finished_deadline = Instant::now() + Duration::from_secs(3);
            while !session.decode_thread_finished.load(Ordering::Acquire)
                && Instant::now() < finished_deadline
            {
                thread::park_timeout(Duration::from_millis(1));
            }
            let finished = session.decode_thread_finished.load(Ordering::Acquire);
            if finished {
                session.decoder.lock().unwrap().take();
            }
            let _ = release.send(());
            let server_result = server.join();
            assert!(finished, "paced fixture decode thread did not settle");
            server_result.unwrap();
            if result.is_ok() {
                while let Ok(event) = received.try_recv() {
                    assert!(!matches!(
                        event,
                        OutputEvent::Failed { .. } | OutputEvent::LocalStorageFailed { .. }
                    ));
                }
            }
            if let Err(panic) = result {
                std::panic::resume_unwind(panic);
            }
        }
    }

    include!("native_output_reserve_tests.rs");
    include!("native_output_seek_range_tests.rs");

    #[test]
    fn content_range_diagnostics_extract_only_numeric_total() {
        assert_eq!(
            content_range_total(Some("bytes 0-32767/11844321")),
            Some(11_844_321)
        );
        assert_eq!(content_range_total(Some("bytes 10-20/*")), None);
        assert_eq!(content_range_total(Some("malformed")), None);
        assert_eq!(content_range_total(None), None);
    }

    #[test]
    fn counting_reader_tracks_actual_decoder_reads_across_seeks() {
        let bytes_read = Arc::new(AtomicU64::new(0));
        let inner: Box<dyn ReadSeekSend> = Box::new(Cursor::new(vec![1, 2, 3, 4]));
        let mut reader = CountingReader {
            inner,
            bytes_read: bytes_read.clone(),
        };
        let mut buffer = [0; 2];
        assert_eq!(reader.read(&mut buffer).unwrap(), 2);
        std::io::Seek::seek(&mut reader, std::io::SeekFrom::Start(0)).unwrap();
        assert_eq!(reader.read(&mut buffer).unwrap(), 2);
        assert_eq!(bytes_read.load(Ordering::Relaxed), 4);
    }

    #[test]
    fn reconnect_position_keeps_the_sample_accurate_playhead() {
        let rendered = 44_100u64 * 2 * 3 / 2;
        assert_eq!(
            position_from_output_samples(85.0, rendered, 44_100, 2),
            86.5
        );
        assert_eq!(reconnect_delay(0), Duration::from_millis(250));
        assert_eq!(
            reconnect_delay(MAX_RECONNECT_ATTEMPTS),
            Duration::from_secs(2)
        );
    }

    fn recovery_playback_fixture(
        source: AudioSource,
        activation_rx: std_mpsc::Receiver<Activation>,
        activation_tx: std_mpsc::Sender<Activation>,
    ) -> Playback {
        let (mixer, _mixer_source) = rodio::mixer::mixer(
            NonZeroU16::new(2).unwrap(),
            NonZeroU32::new(44_100).unwrap(),
        );
        let player = Player::connect_new(&mixer);
        let samples = Arc::new(AtomicU64::new(0));
        let active_generation = Arc::new(AtomicU64::new(1));
        let clock = Arc::new(audible_clock::Clock::new(12.0));
        Playback {
            decoder_session: Arc::new(DecoderSession::default()),
            generation: 1,
            player,
            fade: crate::pause_fade::player(
                &rodio::mixer::mixer(rodio::ChannelCount::MIN, rodio::SampleRate::MIN).0,
            )
            .1,
            fading: None,
            samples,
            sample_rate: Arc::new(std::sync::atomic::AtomicU32::new(44_100)),
            channels: Arc::new(std::sync::atomic::AtomicU32::new(2)),
            source,
            end: Some(90.0),
            position: 12.0,
            cancel: Arc::new(AtomicBool::new(false)),
            decode_failed: Arc::new(AtomicBool::new(false)),
            active_generation,
            activation_gate: new_activation_gate(),
            clock,
            preload_cancel: None,
            activation_rx,
            activation_tx,
            buffering: Arc::new(AtomicBool::new(false)),
            buffering_reported: false,
            source_duration: Some(90.0),
            decoder_diagnostics: None,
            source_sample_rate: 44_100,
            source_channels: 2,
            live_metadata: None,
            normalization_gain_target: Arc::new(AtomicU32::new(gain_db_to_linear(0.0).to_bits())),
            normalization_ramp_ms: Arc::new(AtomicU32::new(80)),
            normalization_plan: None,
            preload_normalization: Arc::new(std::sync::Mutex::new(None)),
            crossfade_queued: Arc::new(std::sync::Mutex::new(None)),
            queued_successor_generation: Arc::new(AtomicU64::new(0)),
            crossfade_available: Arc::new(AtomicBool::new(false)),
            crossfade_in_progress: Arc::new(AtomicBool::new(false)),
            paused: false,
        }
    }

    /// A playing song of `frames` milliseconds whose sound the test pulls.
    fn fading_fixture(frames: usize) -> (Playback, impl Iterator<Item = f32>) {
        let (activation_tx, activation_rx) = std_mpsc::channel();
        let mut current = recovery_playback_fixture(
            AudioSource {
                input: "fixture.wav".into(),
                ffmpeg: "unused".into(),
                headers: vec![],
                transport: Default::default(),
                decoder_hint: None,
                cenc: None,
            },
            activation_rx,
            activation_tx,
        );
        let (channels, rate) = (NonZeroU16::MIN, NonZeroU32::new(1_000).unwrap());
        let (mixer, output) = rodio::mixer::mixer(channels, rate);
        let (player, fade) = crate::pause_fade::player(&mixer);
        player.append(rodio::buffer::SamplesBuffer::new(
            channels,
            rate,
            vec![1.0; frames],
        ));
        current.player = player;
        current.fade = fade;
        // A fade is asked for while the song sounds. The mixer converts a new
        // player's first two spans of 512 samples with the empty queue's format
        // (48 kHz), so play past them first.
        let mut output = output;
        output.by_ref().take(100).for_each(drop);
        (current, output)
    }

    fn pull(output: &mut impl Iterator<Item = f32>, count: usize) -> f32 {
        output.by_ref().take(count).last().unwrap()
    }

    #[test]
    fn a_fade_pauses_once_silent_and_resume_brings_the_song_back() {
        let (mut current, mut output) = fading_fixture(10_000);
        let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
        start_fade(&mut current, 1, 100);
        assert!(pull(&mut output, 50) < 1.0);
        settle_fade(&mut current, &events);
        assert!(!current.paused && received.try_recv().is_err());
        assert_eq!(pull(&mut output, 200), 0.0);
        settle_fade(&mut current, &events);
        assert!(current.paused && current.fading.is_none());
        assert!(matches!(
            received.try_recv(),
            Ok(OutputEvent::FadeEnded { generation: 1 })
        ));
        resume_playback(&mut current, &events);
        assert_eq!(pull(&mut output, 100), 1.0);
        assert!(!current.paused);
    }

    #[test]
    fn a_fade_lasts_as_long_as_asked_at_any_song_and_output_rate() {
        for (song_rate, song_channels) in [44_100, 48_000, 96_000]
            .into_iter()
            .flat_map(|rate| [(rate, 1), (rate, 2)])
        {
            for output_rate in [44_100, 48_000] {
                let rate = NonZeroU32::new(song_rate).unwrap();
                let channels = NonZeroU16::new(song_channels).unwrap();
                let (mixer, mut output) = rodio::mixer::mixer(
                    NonZeroU16::new(2).unwrap(),
                    NonZeroU32::new(output_rate).unwrap(),
                );
                let (player, fade) = crate::pause_fade::player(&mixer);
                player.append(rodio::buffer::SamplesBuffer::new(
                    channels,
                    rate,
                    vec![1.0; (song_rate * u32::from(song_channels)) as usize],
                ));
                output.by_ref().take(8_192).for_each(drop);
                fade.out(100);
                let samples = output.by_ref().take_while(|sample| *sample != 0.0).count();
                let (frames, expected) = (samples / 2, output_rate as usize / 10);
                assert!(
                    frames.abs_diff(expected) <= expected / 10,
                    "{song_rate} Hz x{song_channels} on {output_rate} Hz: {frames} frames, not {expected}"
                );
                assert!(fade.is_silent());
            }
        }
    }

    #[test]
    fn a_second_press_pauses_at_once_and_a_seek_or_skip_calls_the_fade_off() {
        let (mut current, mut output) = fading_fixture(10_000);
        let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
        start_fade(&mut current, 1, 1_000);
        pull(&mut output, 200);
        pause_playback(&mut current);
        settle_fade(&mut current, &events);
        assert!(current.paused && current.fading.is_none());
        resume_playback(&mut current, &events);
        assert_eq!(pull(&mut output, 100), 1.0);

        start_fade(&mut current, 1, 1_000);
        assert!(pull(&mut output, 500) < 0.5);
        call_off_fade(&mut current);
        assert_eq!(pull(&mut output, 300), 1.0);
        settle_fade(&mut current, &events);
        assert!(!current.paused && received.try_recv().is_err());
    }

    #[test]
    fn a_song_that_runs_out_while_fading_is_left_to_report_its_end() {
        let (mut current, mut output) = fading_fixture(650);
        let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
        start_fade(&mut current, 1, 100);
        pull(&mut output, 300);
        assert!(current.player.empty() && current.fade.is_silent());
        settle_fade(&mut current, &events);
        assert_eq!(current.fading, Some(1));
        assert!(received.try_recv().is_err());
    }

    #[test]
    fn an_output_change_during_a_fade_reconnects_paused() {
        for fading in [false, true] {
            let (mut current, _output) = fading_fixture(10_000);
            if fading {
                start_fade(&mut current, 1, 3_000);
            }
            let pending = reconnect_after_device_loss(&mut current, "unplugged".into());
            assert_eq!(pending.paused, fading);
        }
    }

    #[test]
    fn resuming_an_existing_underrun_rearms_buffering_without_losing_started() {
        let (activation_tx, activation_rx) = std_mpsc::channel();
        let mut current = recovery_playback_fixture(
            AudioSource {
                input: "fixture.wav".into(),
                ffmpeg: "unused".into(),
                headers: vec![],
                decoder_hint: None,
                cenc: None,
                transport: Default::default(),
            },
            activation_rx,
            activation_tx,
        );
        current.paused = true;
        current.buffering.store(true, Ordering::Relaxed);
        current.buffering_reported = true;
        let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
        resume_playback(&mut current, &events);
        assert!(matches!(
            received.try_recv(),
            Ok(OutputEvent::Buffering { generation: 1, .. })
        ));
        assert!(!current.paused);
        assert!(current.buffering_reported);
        resume_playback(&mut current, &events);
        assert!(
            received.try_recv().is_err(),
            "an already playing resume must not restart the watchdog"
        );
        current.paused = true;
        current.buffering.store(false, Ordering::Relaxed);
        resume_playback(&mut current, &events);
        assert!(
            received.try_recv().is_err(),
            "a filled buffer must not report a new underrun"
        );
        assert!(
            current.buffering_reported,
            "the pending Started transition must remain reportable"
        );
        current.paused = true;
        current.buffering.store(true, Ordering::Relaxed);
        current.buffering_reported = false;
        resume_playback(&mut current, &events);
        assert!(matches!(
            received.try_recv(),
            Ok(OutputEvent::Buffering { .. })
        ));
        assert!(current.buffering_reported, "new PCM must produce Started even when resume precedes the worker's first underrun poll");
        current.paused = true;
        current.active_generation.store(2, Ordering::Release);
        resume_playback(&mut current, &events);
        assert!(matches!(received.try_recv(), Ok(OutputEvent::Buffering { generation: 1, .. })), "callback adoption must not relabel the previous source's diagnostics as successor generation 2");
    }

    #[test]
    fn device_loss_adopts_pending_successor_as_one_reconnect_snapshot() {
        let source_a = AudioSource {
            input: "track-a.wav".into(),
            ffmpeg: "unused".into(),
            headers: vec![],
            decoder_hint: None,
            cenc: None,
            transport: Default::default(),
        };
        let source_b = AudioSource {
            input: "track-b.wav".into(),
            ..source_a.clone()
        };
        let (activation_tx, activation_rx) = std_mpsc::channel();
        let mut current = recovery_playback_fixture(source_a, activation_rx, activation_tx.clone());

        let mut successor = queued_gain_fixture(44_100, 2, -6.0);
        successor.generation = 2;
        successor.source = source_b.clone();
        successor.end = Some(42.0);
        successor.initial_position = 21.0;
        successor.activation_gate = current.activation_gate.clone();
        successor.clock = current.clock.clone();
        successor.active_generation = current.active_generation.clone();
        successor.samples_played = current.samples.clone();
        successor.activation_tx = activation_tx;
        current
            .queued_successor_generation
            .store(2, Ordering::Release);
        assert!(!current.can_update_preload(1));
        assert!(current.can_update_preload(2));
        assert!(successor.activate());
        // A late album result cannot touch a successor already producing PCM,
        // even before its activation message has reached the control thread.
        assert!(!current.can_update_preload(2));
        current.samples.store(44_100 * 2, Ordering::Relaxed);

        let pending = reconnect_after_device_loss(&mut current, "device lost".into());
        assert_eq!(pending.generation, 2);
        assert_eq!(pending.source.input, "track-b.wav");
        assert_eq!(pending.end, Some(42.0));
        assert_eq!(pending.position, 22.0);
        assert!((pending.normalization_gain_db + 6.0).abs() < 0.001);
        assert_eq!(current.generation, pending.generation);
    }

    #[test]
    fn seek_updates_pending_reconnect_and_rejects_stale_generation() {
        let source = AudioSource {
            input: "track.wav".into(),
            ffmpeg: "unused".into(),
            headers: vec![],
            decoder_hint: None,
            cenc: None,
            transport: Default::default(),
        };
        let mut reconnect = Some(Reconnect {
            generation: 8,
            source: source.clone(),
            position: 12.0,
            end: Some(90.0),
            paused: true,
            attempts: 1,
            last_error: "device lost".into(),
            retry_at: Instant::now(),
            normalization_gain_db: -2.0,
            normalization_plan: None,
        });

        assert!(!apply_seek_to_reconnect(&mut reconnect, 7, 30.0));
        assert_eq!(reconnect.as_ref().unwrap().generation, 8);
        assert_eq!(reconnect.as_ref().unwrap().position, 12.0);

        assert!(apply_seek_to_reconnect(&mut reconnect, 9, -4.0));
        let pending = reconnect.unwrap();
        assert_eq!(pending.generation, 9);
        assert_eq!(pending.position, 0.0);
        assert_eq!(pending.source.input, "track.wav");
        assert_eq!(pending.end, Some(90.0));
        assert!(
            pending.paused,
            "a paused seek remains paused after recovery"
        );

        let mut playing_reconnect = Some(Reconnect {
            generation: 12,
            source,
            position: 5.0,
            end: None,
            paused: false,
            attempts: 0,
            last_error: "device lost".into(),
            retry_at: Instant::now(),
            normalization_gain_db: 0.0,
            normalization_plan: None,
        });
        assert!(apply_seek_to_reconnect(&mut playing_reconnect, 13, 25.0));
        let pending = playing_reconnect.unwrap();
        assert_eq!(pending.position, 25.0);
        assert!(
            !pending.paused,
            "a playing seek remains playing after recovery"
        );
    }

    #[test]
    fn lyric_playhead_counts_consumption_not_decoder_lookahead_or_underrun_silence() {
        let (tx, rx) = std_mpsc::sync_channel(2);
        let (events, _) = tokio::sync::mpsc::unbounded_channel();
        let (activation_tx, _) = std_mpsc::channel();
        let samples = Arc::new(AtomicU64::new(0));
        let mut source = QueuedSamples {
            reserve: None,
            reserve_diagnostics: None,
            decoder_session: Arc::new(DecoderSession::default()),
            rx,
            pending: VecDeque::new(),
            channels: 2,
            sample_rate: 48_000,
            samples_played: samples.clone(),
            voice_samples: 0,
            silence_phase: 0,
            aligning_after_silence: false,
            alignment_phase: 0,
            generation: 1,
            active_generation: Arc::new(AtomicU64::new(1)),
            activation_gate: new_activation_gate(),
            queued_successor_generation: Arc::new(AtomicU64::new(0)),
            clock: Arc::new(audible_clock::Clock::new(12.)),
            initial_position: 12.,
            started: true,
            activated: true,
            cancelled: Arc::new(AtomicBool::new(false)),
            tap_writer: crate::test_pcm_tap().writer(1, 48_000, 2),
            events,
            duration_bits: Arc::new(AtomicU64::new(f64::NAN.to_bits())),
            decoder_diagnostics: Arc::new(std::sync::Mutex::new(None)),
            source_rate: Arc::new(std::sync::atomic::AtomicU32::new(48_000)),
            source_channels: Arc::new(std::sync::atomic::AtomicU32::new(2)),
            decode_failed: Arc::new(AtomicBool::new(false)),
            incomplete_end: Arc::new(AtomicBool::new(false)),
            source: AudioSource {
                input: "fixture".into(),
                ffmpeg: "unused".into(),
                headers: vec![],
                decoder_hint: None,
                cenc: None,
                transport: Default::default(),
            },
            end: None,
            activation_tx,
            buffering: Arc::new(AtomicBool::new(false)),
            normalization_gain_target: Arc::new(AtomicU32::new(1.0_f32.to_bits())),
            normalization_ramp_ms: Arc::new(AtomicU32::new(80)),
            normalization_plan: None,
            replace_normalization_plan: false,
            normalization_current_gain: 1.0,
            normalization_seen_target: 1.0_f32.to_bits(),
            normalization_ramp_start: 1.0,
            normalization_ramp_total: 0,
            normalization_ramp_remaining: 0,
            exhausted: false,
        };
        // Five seconds already decoded must not advance the lyric clock.
        tx.send(vec![0.25; 48_000 * 2 * 5]).unwrap();
        assert_eq!(samples.load(Ordering::Relaxed), 0);
        for _ in 0..48_000 * 2 {
            assert_eq!(source.next(), Some(0.25));
        }
        assert_eq!(
            position_from_output_samples(12., samples.load(Ordering::Relaxed), 48_000, 2),
            13.
        );
        for _ in 0..48_000 * 2 * 4 {
            assert_eq!(source.next(), Some(0.25));
        }
        // Output still receives silence during a network stall, but song time freezes.
        for _ in 0..48_000 * 2 {
            assert_eq!(source.next(), Some(0.));
        }
        assert_eq!(
            position_from_output_samples(12., samples.load(Ordering::Relaxed), 48_000, 2),
            17.
        );
    }

    #[test]
    fn underruns_do_not_reopen_output_but_backend_errors_do() {
        use rodio::cpal::{BackendSpecificError, StreamError};

        assert!(!should_reconnect_for_stream_error(
            &StreamError::BufferUnderrun
        ));
        assert!(should_reconnect_for_stream_error(
            &StreamError::BackendSpecific {
                err: BackendSpecificError {
                    description: "device stream failed".into(),
                },
            }
        ));
        assert!(should_reconnect_for_stream_error(
            &StreamError::DeviceNotAvailable
        ));
        assert!(should_reconnect_for_stream_error(
            &StreamError::StreamInvalidated
        ));
    }

    pub(crate) fn pcm_wav(rate: u32, channels: u16, seconds: u32) -> Vec<u8> {
        let data_len = rate * u32::from(channels) * 2 * seconds;
        let mut wav = Vec::with_capacity(44 + data_len as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&channels.to_le_bytes());
        wav.extend_from_slice(&rate.to_le_bytes());
        wav.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
        wav.extend_from_slice(&(channels * 2).to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        wav.resize(44 + data_len as usize, 0);
        wav
    }

    #[test]
    fn decoded_eof_preserves_stereo_trailing_silence_despite_bad_duration_and_seek() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("tail.wav");
        let mut wav = pcm_wav(8_000, 2, 3);
        for frame in 0..16_000usize {
            for (channel, hz) in [440.0, 660.0].into_iter().enumerate() {
                let sample =
                    (10_000.0 * (std::f64::consts::TAU * hz * frame as f64 / 8_000.0).sin()) as i16;
                let offset = 44 + (frame * 2 + channel) * 2;
                wav[offset..offset + 2].copy_from_slice(&sample.to_le_bytes());
            }
        }
        std::fs::write(&path, wav).unwrap();
        for metadata_duration in [1.0, 8.0] {
            for seek in [0.0, 0.5, 2.5] {
                let duration = Arc::new(AtomicU64::new(f64::NAN.to_bits()));
                let (tx, rx) = std_mpsc::sync_channel(64);
                decode_with_session_and_diagnostics(
                    AudioSource {
                        input: path.to_string_lossy().into_owned(),
                        ffmpeg: "ffmpeg".into(),
                        headers: vec![],
                        decoder_hint: Some(AudioSourceDecoderHint {
                            duration_seconds: Some(metadata_duration),
                            mime_type: None,
                            codec: None,
                            content_length: None,
                            has_video: false,
                            decode_policy: AudioSourceDecodePolicy::Automatic,
                            decoder_fingerprint: None,
                        }),
                        cenc: None,
                        transport: Default::default(),
                    },
                    seek,
                    None,
                    8_000,
                    2,
                    tx,
                    Arc::new(AtomicU64::new(0)),
                    Arc::new(AtomicU32::new(0)),
                    Arc::new(AtomicU32::new(0)),
                    duration.clone(),
                    None,
                    Arc::new(AtomicBool::new(false)),
                    Arc::new(DecoderSession::default()),
                )
                .unwrap();
                let pcm: Vec<f32> = rx.into_iter().flatten().collect();
                assert_eq!(pcm.len(), ((3.0 - seek) * 8_000.0 * 2.0) as usize);
                assert!((f64::from_bits(duration.load(Ordering::Acquire)) - 3.0).abs() < 0.001);
                assert!(
                    pcm[pcm.len().saturating_sub(16_000)..]
                        .iter()
                        .all(|sample| sample.abs() < 0.0001),
                    "valid trailing silence was lost"
                );
                let tone = |channel: usize, hz: f64| {
                    pcm.iter()
                        .skip(channel)
                        .step_by(2)
                        .take(8_000)
                        .enumerate()
                        .map(|(frame, sample)| {
                            f64::from(*sample)
                                * (std::f64::consts::TAU * hz * frame as f64 / 8_000.0).sin()
                        })
                        .sum::<f64>()
                        .abs()
                };
                if seek < 2.0 {
                    assert!(tone(0, 440.0) > 1000.0 && tone(0, 660.0) < 1.0);
                    assert!(tone(1, 660.0) > 1000.0 && tone(1, 440.0) < 1.0);
                }
            }
        }
    }

    #[test]
    fn generated_wav_reports_decoder_phases_and_preserves_metadata_on_reuse() {
        let path = std::env::temp_dir().join(format!(
            "burrata-native-timing-{}-{}.wav",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, pcm_wav(48_000, 1, 1)).expect("write decoder timing fixture");
        let session = Arc::new(DecoderSession::default());
        let diagnostics = Arc::new(std::sync::Mutex::new(None));
        let run_decode = |diagnostics: Arc<std::sync::Mutex<Option<DecoderDiagnostics>>>| {
            let (tx, rx) = std_mpsc::sync_channel(64);
            decode_with_session_and_diagnostics(
                AudioSource {
                    input: path.to_string_lossy().into_owned(),
                    ffmpeg: "ffmpeg".into(),
                    headers: Vec::new(),
                    decoder_hint: None,

                    cenc: None,
                    transport: Default::default(),
                },
                0.0,
                None,
                44_100,
                2,
                tx,
                Arc::new(AtomicU64::new(0)),
                Arc::new(std::sync::atomic::AtomicU32::new(0)),
                Arc::new(std::sync::atomic::AtomicU32::new(0)),
                Arc::new(AtomicU64::new(f64::NAN.to_bits())),
                Some(diagnostics),
                Arc::new(AtomicBool::new(false)),
                session.clone(),
            )
            .expect("decode generated fixture");
            let samples = rx.into_iter().map(|block| block.len()).sum::<usize>();
            assert!(samples > 0, "fixture should yield decoded PCM");
        };

        run_decode(diagnostics.clone());
        let initial = diagnostics
            .lock()
            .unwrap()
            .clone()
            .expect("first diagnostics");
        assert_eq!(initial.decoder_kind, "rodio");
        assert!(initial.reader_setup_ms.is_some());
        assert!(initial.decoder_setup_ms.is_some());
        assert!(initial.first_decoded_block_ms.is_some());
        assert!(!initial.reader_reused);
        assert!(!initial.decoder_reused);
        let serialized = serde_json::to_value(&initial).unwrap();
        assert!(serialized.get("readerSetupMs").is_some());
        assert!(serialized.get("decoderSetupMs").is_some());
        assert!(serialized.get("firstDecodedBlockMs").is_some());
        assert!(serialized.get("readerReused").is_some());
        assert!(serialized.get("decoderReused").is_some());

        run_decode(diagnostics.clone());
        let reused = diagnostics
            .lock()
            .unwrap()
            .clone()
            .expect("reused diagnostics");
        assert!(reused.reader_reused);
        assert!(reused.decoder_reused);
        assert_eq!(reused.reader_setup_ms, None);
        assert_eq!(reused.decoder_setup_ms, None);
        assert_eq!(reused.bytes_read, initial.bytes_read);
        assert_eq!(reused.bytes_received, initial.bytes_received);
        assert_eq!(reused.content_type, initial.content_type);
        assert!(reused.first_decoded_block_ms.is_some());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn decodes_generated_wav_without_audio_device() {
        // One second of 8 kHz, mono, signed 16-bit PCM silence.
        let data_len = 8_000u32 * 2;
        let mut wav = Vec::with_capacity(44 + data_len as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&8_000u32.to_le_bytes());
        wav.extend_from_slice(&16_000u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        wav.resize(44 + data_len as usize, 0);
        let bytes = std::env::var_os("BURRATA_NATIVE_PLAYBACK_FIXTURE")
            .map(std::fs::read)
            .transpose()
            .expect("playback fixture should be readable")
            .unwrap_or(wav);
        let decoder = rodio::Decoder::try_from(Cursor::new(bytes)).expect("WAV should decode");
        assert!(decoder.sample_rate().get() > 0);
        assert!(decoder.channels().get() > 0);
        assert_eq!(decoder.total_duration(), Some(Duration::from_secs(1)));
        assert!(decoder.count() > 0);
    }

    #[test]
    #[ignore = "set BURRATA_NATIVE_AUDIO_FIXTURE to a local audio file for decoder duration/late-seek qualification"]
    fn external_audio_fixture_reports_duration_and_decodes_after_late_seek() {
        let path = std::env::var_os("BURRATA_NATIVE_AUDIO_FIXTURE")
            .expect("qualification fixture path is required");
        let file = File::open(path).expect("open local fixture");
        let byte_len = file.metadata().expect("fixture metadata").len();
        let input: Box<dyn ReadSeekSend> = Box::new(file);
        let mut decoder = build_native_decoder(BufReader::new(input), Some(byte_len))
            .expect("audio fixture should decode");
        let duration = decoder
            .total_duration()
            .expect("decoder should report a known duration")
            .as_secs_f64();
        let expected = std::env::var("BURRATA_NATIVE_AUDIO_EXPECTED_SECONDS")
            .expect("independently probed duration is required")
            .parse::<f64>()
            .expect("expected duration must be numeric");
        assert!(
            (duration - expected).abs() <= 1.0,
            "decoder duration {duration} differs from independent duration {expected}"
        );

        let seek = expected * 0.95;
        decoder
            .try_seek(Duration::from_secs_f64(seek))
            .expect("95% seek should be supported");
        let sample_rate = decoder.sample_rate().get() as f64;
        let channels = decoder.channels().get() as f64;
        let decoded_samples = decoder.count() as u64;
        let decoded_seconds = decoded_samples as f64 / sample_rate / channels;
        let expected_remaining = expected - seek;
        assert!(decoded_seconds > expected_remaining - 1.0);
        assert!(decoded_seconds < expected_remaining + 1.0);
    }

    #[test]
    fn only_verified_muxed_or_finite_remote_aac_mp4_sources_force_ffmpeg() {
        let source = AudioSource {
            input: "https://cdn.example/stream".into(),
            ffmpeg: "ffmpeg".into(),
            headers: vec![],
            decoder_hint: Some(AudioSourceDecoderHint {
                mime_type: Some("audio/mp4".into()),
                codec: Some("aac".into()),
                duration_seconds: Some(250.0),
                content_length: Some(10_000_000),
                has_video: true,
                decode_policy: crate::native_output::AudioSourceDecodePolicy::Automatic,
                decoder_fingerprint: None,
            }),

            cenc: None,
            transport: Default::default(),
        };
        assert!(should_use_ffmpeg_for_source(&source));

        let mut audio_only = source.clone();
        audio_only.decoder_hint.as_mut().unwrap().has_video = false;
        assert!(should_use_ffmpeg_for_source(&audio_only));
        audio_only.decoder_hint.as_mut().unwrap().codec = Some("mp4a.40.2".into());
        assert!(should_use_ffmpeg_for_source(&audio_only));
        for change in 0..6 {
            let mut unsupported = audio_only.clone();
            match change {
                0 => unsupported.input = "/local/file.m4a".into(),
                1 => unsupported.decoder_hint.as_mut().unwrap().codec = None,
                2 => unsupported.decoder_hint.as_mut().unwrap().codec = Some("alac".into()),
                3 => unsupported.decoder_hint.as_mut().unwrap().duration_seconds = None,
                4 => unsupported.decoder_hint.as_mut().unwrap().duration_seconds = Some(f64::NAN),
                _ => unsupported.decoder_hint.as_mut().unwrap().content_length = None,
            }
            assert!(!should_use_ffmpeg_for_source(&unsupported));
        }

        let mut non_mp4_video = source;
        non_mp4_video.decoder_hint.as_mut().unwrap().mime_type = Some("audio/webm".into());
        assert!(!should_use_ffmpeg_for_source(&non_mp4_video));
    }

    #[test]
    fn cenc_key_validation_debug_and_manifest_injection_guards() {
        let key = CencDecryptionKey::from_hex("0123456789abcdef0123456789ABCDEF").unwrap();
        assert!(!format!("{key:?}").contains("0123456789"));
        let mut diagnostic = b"ffmpeg diagnostic key=0123456789abcdef0123456789abcdef".to_vec();
        key.redact_hex_from(&mut diagnostic);
        assert!(!String::from_utf8_lossy(&diagnostic).contains("0123456789abcdef"));
        assert!(CencDecryptionKey::from_hex("0123456789abcdef").is_err());
        assert!(CencDecryptionKey::from_hex("0123456789abcdef0123456789abcdef00").is_err());
        assert!(CencDecryptionKey::from_hex("0123456789abcdef0123456789abcdeg").is_err());

        let source = AudioSource {
            input: "https://media.example/track.mp4?sig=synthetic".into(),
            ffmpeg: "ffmpeg".into(),
            headers: vec![],
            decoder_hint: None,
            cenc: Some(EncryptedMp4Audio::new(
                CencDecryptionKey::from_hex("0123456789abcdef0123456789abcdef").unwrap(),
            )),
            transport: Default::default(),
        };
        let manifest = build_cenc_manifest(&source).unwrap();
        let text = String::from_utf8(manifest.0.clone()).unwrap();
        assert!(text.contains("option decryption_key 0123456789abcdef0123456789abcdef"));
        assert!(text.contains("file 'https://media.example/track.mp4?sig=synthetic'"));
        assert!(manifest.0.len() < MAX_CENC_FFCONCAT_MANIFEST);
        let debug = format!("{source:?}");
        assert!(!debug.contains("0123456789abcdef"));
        assert!(!debug.contains("media.example"));
        assert!(!debug.contains("synthetic"));

        for input in [
            "https://media.example/track.mp4'\nfile 'file:///etc/passwd",
            "https://media.example/track.mp4\\nfile:///etc/passwd",
            "http://media.example/track.mp4",
        ] {
            let mut malicious = source.clone();
            malicious.input = input.into();
            assert!(build_cenc_manifest(&malicious).is_err());
        }
        let mut api_bearer = source.clone();
        api_bearer.headers = vec![("Authorization".into(), "Bearer synthetic".into())];
        assert!(build_cenc_manifest(&api_bearer).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn encrypted_flac_mp4_decodes_first_audio_seeks_and_cancels_cleanly() {
        use std::process::Command;

        const KEY: &str = "0123456789abcdef0123456789abcdef";
        const KID: &str = "abcdef0123456789abcdef0123456789";
        let ffmpeg = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../src-tauri/resources/tools/x86_64-unknown-linux-gnu/ffmpeg");
        if !ffmpeg.is_file() {
            eprintln!("skipping synthetic CENC decoder test: bundled Linux FFmpeg missing");
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let clear = directory.path().join("clear.mp4");
        let ordinary = directory.path().join("encrypted.mp4");
        let fragmented = directory.path().join("encrypted-fragmented.mp4");
        let generated = Command::new(&ffmpeg)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=44100:duration=3",
                "-c:a",
                "flac",
                "-y",
            ])
            .arg(&clear)
            .status()
            .unwrap();
        assert!(
            generated.success(),
            "could not generate clear synthetic fixture"
        );
        for (path, fragmented_output) in [(&ordinary, false), (&fragmented, true)] {
            let mut command = Command::new(&ffmpeg);
            command.args(["-hide_banner", "-loglevel", "error", "-i"]);
            command.arg(&clear).args([
                "-c",
                "copy",
                "-encryption_scheme",
                "cenc-aes-ctr",
                "-encryption_key",
                KEY,
                "-encryption_kid",
                KID,
            ]);
            if fragmented_output {
                command.args(["-movflags", "frag_keyframe+empty_moov"]);
            }
            let status = command.arg("-y").arg(path).status().unwrap();
            assert!(
                status.success(),
                "could not generate synthetic CENC fixture"
            );
        }

        let clear_url = url::Url::from_file_path(&clear).unwrap().to_string();
        let reference = AudioSource {
            input: clear_url,
            ffmpeg: ffmpeg.clone(),
            headers: vec![],
            decoder_hint: Some(AudioSourceDecoderHint {
                mime_type: Some("audio/mp4".into()),
                codec: Some("flac".into()),
                duration_seconds: Some(3.),
                content_length: None,
                has_video: true,
                decode_policy: crate::native_output::AudioSourceDecodePolicy::Automatic,
                decoder_fingerprint: None,
            }),
            cenc: None,
            transport: Default::default(),
        };
        assert!(should_use_ffmpeg_for_source(&reference));

        for encrypted_path in [&ordinary, &fragmented] {
            let encrypted = AudioSource {
                input: url::Url::from_file_path(encrypted_path)
                    .unwrap()
                    .to_string(),
                ffmpeg: ffmpeg.clone(),
                headers: vec![],
                decoder_hint: Some(AudioSourceDecoderHint {
                    mime_type: Some("audio/mp4".into()),
                    codec: Some("flac".into()),
                    duration_seconds: Some(3.),
                    content_length: None,
                    has_video: false,
                    decode_policy: crate::native_output::AudioSourceDecodePolicy::Automatic,
                    decoder_fingerprint: None,
                }),
                cenc: Some(EncryptedMp4Audio::new(
                    CencDecryptionKey::from_hex(KEY).unwrap(),
                )),
                transport: Default::default(),
            };
            assert!(should_use_ffmpeg_for_source(&encrypted));
            let first = decode_window(
                encrypted.clone(),
                Arc::new(DecoderSession::default()),
                0.,
                1.,
                Arc::new(AtomicBool::new(false)),
            );
            let expected_first = decode_window(
                reference.clone(),
                Arc::new(DecoderSession::default()),
                0.,
                1.,
                Arc::new(AtomicBool::new(false)),
            );
            assert!(
                !first.is_empty(),
                "encrypted source did not produce first audio"
            );
            assert_eq!(first.len(), expected_first.len());
            assert!(first
                .iter()
                .zip(&expected_first)
                .all(|(a, b)| (a - b).abs() < 1e-6));

            let sought = decode_window(
                encrypted.clone(),
                Arc::new(DecoderSession::default()),
                1.,
                2.,
                Arc::new(AtomicBool::new(false)),
            );
            let expected_seek = decode_window(
                reference.clone(),
                Arc::new(DecoderSession::default()),
                1.,
                2.,
                Arc::new(AtomicBool::new(false)),
            );
            assert_eq!(sought.len(), expected_seek.len());
            assert!(sought
                .iter()
                .zip(&expected_seek)
                .all(|(a, b)| (a - b).abs() < 1e-6));

            let mut wrong_key = encrypted.clone();
            wrong_key.cenc = Some(EncryptedMp4Audio::new(
                CencDecryptionKey::from_hex("11111111111111111111111111111111").unwrap(),
            ));
            let (tx, rx) = std_mpsc::sync_channel(64);
            let result = decode_with_session(
                wrong_key,
                0.,
                Some(1.),
                48_000,
                1,
                tx,
                Arc::new(AtomicU64::new(0)),
                Arc::new(std::sync::atomic::AtomicU32::new(0)),
                Arc::new(std::sync::atomic::AtomicU32::new(0)),
                Arc::new(AtomicU64::new(f64::NAN.to_bits())),
                Arc::new(AtomicBool::new(false)),
                Arc::new(DecoderSession::default()),
            );
            assert!(result.is_err(), "wrong synthetic key unexpectedly decoded");
            drop(rx);
        }

        let cancelled_source = AudioSource {
            input: url::Url::from_file_path(&ordinary).unwrap().to_string(),
            ffmpeg,
            headers: vec![],
            decoder_hint: None,
            cenc: Some(EncryptedMp4Audio::new(
                CencDecryptionKey::from_hex(KEY).unwrap(),
            )),
            transport: Default::default(),
        };
        let cancelled = Arc::new(AtomicBool::new(true));
        let started = Instant::now();
        let output = decode_window(
            cancelled_source,
            Arc::new(DecoderSession::default()),
            0.,
            3.,
            cancelled,
        );
        assert!(output.is_empty());
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "cancelled child was not reaped promptly"
        );
    }

    #[test]
    fn registered_local_opus_skips_unsupported_decoder_in_the_default_build() {
        let mut source = AudioSource {
            input: "/music/registered.opus".into(),
            ffmpeg: "ffmpeg".into(),
            headers: vec![],
            decoder_hint: Some(AudioSourceDecoderHint {
                mime_type: None,
                codec: Some("opus".into()),
                duration_seconds: Some(120.0),
                content_length: None,
                has_video: false,
                decode_policy: AudioSourceDecodePolicy::Automatic,
                decoder_fingerprint: None,
            }),
            cenc: None,
            transport: Default::default(),
        };
        assert_eq!(
            should_use_ffmpeg_for_source(&source),
            !cfg!(feature = "experimental-opus")
        );
        source.input = "https://example.invalid/fixture.opus".into();
        assert!(!should_use_ffmpeg_for_source(&source));
    }

    #[test]
    fn finite_https_opus_webm_routes_only_when_native_opus_is_disabled() {
        let source = AudioSource {
            input: "https://cdn.example/stream".into(),
            ffmpeg: "ffmpeg".into(),
            headers: vec![],
            decoder_hint: Some(AudioSourceDecoderHint {
                mime_type: Some("audio/webm".into()),
                codec: Some("opus".into()),
                duration_seconds: Some(250.0),
                content_length: Some(4_000_000),
                has_video: false,
                decode_policy: crate::native_output::AudioSourceDecodePolicy::Automatic,
                decoder_fingerprint: None,
            }),

            cenc: None,
            transport: Default::default(),
        };
        assert!(is_finite_remote_opus_webm(&source));
        assert_eq!(
            should_use_ffmpeg_for_source(&source),
            !cfg!(feature = "experimental-opus")
        );
        let mut normalization_source = source.clone();
        normalization_source
            .decoder_hint
            .as_mut()
            .unwrap()
            .decode_policy = AudioSourceDecodePolicy::FfmpegOggOpusHeadGain;
        // The decoder policy is intentionally Ogg Opus only. The original
        // fixture describes a remote audio/webm stream, so switch the local
        // source's MIME hint along with its registered Ogg path.
        normalization_source
            .decoder_hint
            .as_mut()
            .unwrap()
            .mime_type = Some("audio/ogg".into());
        normalization_source
            .decoder_hint
            .as_mut()
            .unwrap()
            .decoder_fingerprint = Some("a".repeat(64));
        normalization_source.input = "/music/verified.opus".into();
        assert!(
            should_use_ffmpeg_for_source(&normalization_source),
            "the typed local normalization policy selects FFmpeg with experimental Opus enabled"
        );
        normalization_source.input = "https://cdn.example/stream".into();
        let mut remote_ogg_automatic = normalization_source.clone();
        remote_ogg_automatic
            .decoder_hint
            .as_mut()
            .unwrap()
            .decode_policy = AudioSourceDecodePolicy::Automatic;
        assert_eq!(
            should_use_ffmpeg_for_source(&normalization_source),
            should_use_ffmpeg_for_source(&remote_ogg_automatic),
            "typed Opus policy must not alter remote Ogg routing"
        );
        assert!(!should_use_ffmpeg_for_source(&normalization_source));
        let mut invalid_codec = source.clone();
        invalid_codec.input = "/music/verified.opus".into();
        invalid_codec.decoder_hint.as_mut().unwrap().mime_type = Some("audio/ogg".into());
        invalid_codec.decoder_hint.as_mut().unwrap().decode_policy =
            AudioSourceDecodePolicy::FfmpegOggOpusHeadGain;
        invalid_codec
            .decoder_hint
            .as_mut()
            .unwrap()
            .decoder_fingerprint = Some("a".repeat(64));
        invalid_codec.decoder_hint.as_mut().unwrap().codec = Some("vorbis".into());
        assert!(!should_use_ffmpeg_for_source(&invalid_codec));
        for change in 0..13 {
            let mut unsupported = source.clone();
            match change {
                0 => unsupported.input = "http://cdn.example/stream".into(),
                1 => unsupported.input = "/local/file.webm".into(),
                2 => unsupported.decoder_hint = None,
                3 => unsupported.decoder_hint.as_mut().unwrap().codec = None,
                4 => unsupported.decoder_hint.as_mut().unwrap().codec = Some("vorbis".into()),
                5 => {
                    unsupported.decoder_hint.as_mut().unwrap().mime_type = Some("video/webm".into())
                }
                6 => unsupported.decoder_hint.as_mut().unwrap().duration_seconds = None,
                7 => unsupported.decoder_hint.as_mut().unwrap().duration_seconds = Some(f64::NAN),
                8 => unsupported.decoder_hint.as_mut().unwrap().duration_seconds = Some(0.),
                9 => unsupported.decoder_hint.as_mut().unwrap().content_length = None,
                10 => unsupported.decoder_hint.as_mut().unwrap().content_length = Some(0),
                11 => unsupported.decoder_hint.as_mut().unwrap().has_video = true,
                _ => {
                    unsupported.decoder_hint.as_mut().unwrap().duration_seconds =
                        Some(f64::INFINITY)
                }
            }
            assert!(!is_finite_remote_opus_webm(&unsupported), "case {change}");
            assert!(!should_use_ffmpeg_for_source(&unsupported), "case {change}");
        }
    }

    #[test]
    fn ffmpeg_incomplete_demux_guard_requires_explicit_failure_markers() {
        for diagnostic in [
            "Stream ends prematurely at 51308, should be 102617",
            "File ended prematurely",
            "Error during demuxing: Input/output error",
            "Read error",
        ] {
            let mut scanner = FfmpegDemuxErrorScanner::default();
            scanner.push(diagnostic.as_bytes());
            assert!(
                scanner.incomplete,
                "expected explicit truncation diagnostic to be recognized: {diagnostic}"
            );
        }
        for diagnostic in [
            "",
            "Estimating duration from bitrate",
            "Invalid timestamps may result in incorrect output",
            "Non-monotonous DTS in output stream",
        ] {
            let mut scanner = FfmpegDemuxErrorScanner::default();
            scanner.push(diagnostic.as_bytes());
            assert!(
                !scanner.incomplete,
                "ordinary FFmpeg warning must not imply truncation: {diagnostic}"
            );
        }

        let mut scanner = FfmpegDemuxErrorScanner::default();
        scanner.push(&vec![b'x'; 16 * 1024]);
        scanner.push(b"stream ends pre");
        scanner.push(b"maturely");
        assert!(
            scanner.incomplete,
            "marker must survive stderr chunk boundaries"
        );
    }

    #[cfg(unix)]
    #[test]
    fn finite_remote_opus_ffmpeg_rejects_status_zero_demux_error_but_accepts_clean_eof() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("fake-ffmpeg");
        let source_for = |stderr: &str| {
            let quoted_stderr = format!("'{}'", stderr.replace('\'', "'\\''"));
            let script = format!(
                "#!/bin/sh\nprintf '\\000\\000\\000\\000'\nprintf '%s' {} >&2\nexit 0\n",
                quoted_stderr
            );
            crate::test_script::write(&executable, script).unwrap();
            let mut permissions = std::fs::metadata(&executable).unwrap().permissions();
            permissions.set_mode(0o700);
            std::fs::set_permissions(&executable, permissions).unwrap();
            AudioSource {
                input: "https://media.example/audio.webm".into(),
                ffmpeg: executable.clone(),
                headers: vec![],
                decoder_hint: Some(AudioSourceDecoderHint {
                    mime_type: Some("audio/webm".into()),
                    codec: Some("opus".into()),
                    duration_seconds: Some(10.0),
                    content_length: Some(100_000),
                    has_video: false,
                    decode_policy: AudioSourceDecodePolicy::Automatic,
                    decoder_fingerprint: None,
                }),
                cenc: None,
                transport: Default::default(),
            }
        };

        for (stderr, expect_error) in [
            ("Error during demuxing: Input/output error", true),
            ("", false),
        ] {
            let source = source_for(stderr);
            let (tx, rx) = std_mpsc::sync_channel(8);
            let result = decode_ffmpeg_with_diagnostics(
                source,
                0.0,
                None,
                48_000,
                1,
                tx,
                &DecoderSession::default(),
                Arc::new(AtomicU32::new(0)),
                Arc::new(AtomicU32::new(0)),
                Arc::new(AtomicU64::new(f64::NAN.to_bits())),
                Arc::new(AtomicBool::new(false)),
                None,
                Instant::now(),
            );
            let _pcm = rx.into_iter().flatten().count();
            if expect_error {
                let error = result.expect_err("status-0 demux truncation must fail");
                assert_eq!(error, INCOMPLETE_HTTP_AUDIO);
            } else {
                result.expect("clean status-0 EOF remains successful");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn replaced_opus_decoder_is_rejected_before_first_pcm_or_process_launch() {
        use sha2::Digest;
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("ffmpeg-wrapper");
        let marker = directory.path().join("replacement-ran");
        let replacement = format!("#!/bin/sh\necho launched > '{}'\n", marker.display());
        let prefix = "#!/bin/sh\n# baseline ";
        let suffix = "\nexit 0\n";
        assert!(replacement.len() > prefix.len() + suffix.len());
        let original = format!(
            "{prefix}{}{suffix}",
            "x".repeat(replacement.len() - prefix.len() - suffix.len())
        );
        assert_eq!(original.len(), replacement.len());
        crate::test_script::write(&executable, original.as_bytes()).unwrap();
        let mut permissions = std::fs::metadata(&executable).unwrap().permissions();
        permissions.set_mode(0o700);
        std::fs::set_permissions(&executable, permissions).unwrap();
        let original_metadata = std::fs::metadata(&executable).unwrap();
        let original_modified = original_metadata.modified().unwrap();
        let expected_fingerprint = format!("{:x}", sha2::Sha256::digest(original.as_bytes()));
        crate::test_script::write(&executable, replacement.as_bytes()).unwrap();
        std::fs::File::open(&executable)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(original_modified))
            .unwrap();
        let replacement_metadata = std::fs::metadata(&executable).unwrap();
        assert_eq!(original_metadata.len(), replacement_metadata.len());
        assert_eq!(
            original_metadata.modified().unwrap(),
            replacement_metadata.modified().unwrap()
        );
        use std::os::unix::fs::MetadataExt;
        assert_eq!(original_metadata.dev(), replacement_metadata.dev());
        assert_eq!(original_metadata.ino(), replacement_metadata.ino());
        assert_eq!(original_metadata.mode(), replacement_metadata.mode());

        let source = AudioSource {
            input: directory
                .path()
                .join("audio.ogg")
                .to_string_lossy()
                .into_owned(),
            ffmpeg: executable,
            headers: vec![],
            decoder_hint: Some(AudioSourceDecoderHint {
                mime_type: Some("audio/ogg".into()),
                codec: Some("opus".into()),
                duration_seconds: Some(1.0),
                content_length: None,
                has_video: false,
                decode_policy: AudioSourceDecodePolicy::FfmpegOggOpusHeadGain,
                decoder_fingerprint: Some(expected_fingerprint),
            }),
            cenc: None,
            transport: Default::default(),
        };
        let (tx, rx) = std_mpsc::sync_channel(1);
        let result = decode_ffmpeg_with_diagnostics(
            source,
            0.0,
            None,
            48_000,
            2,
            tx,
            &DecoderSession::default(),
            Arc::new(AtomicU32::new(0)),
            Arc::new(AtomicU32::new(0)),
            Arc::new(AtomicU64::new(f64::NAN.to_bits())),
            Arc::new(AtomicBool::new(false)),
            None,
            Instant::now(),
        );
        assert!(result.unwrap_err().contains("changed after verification"));
        assert!(rx.try_recv().is_err(), "stale decoder emitted PCM");
        assert!(!marker.exists(), "replacement executable was launched");
    }

    #[test]
    fn a_restricted_source_is_never_given_to_ffmpeg() {
        let source = AudioSource {
            input: "https://ia801.us.archive.org/1/a.mp3".into(),
            ffmpeg: "/nonexistent/ffmpeg".into(),
            headers: vec![],
            decoder_hint: None,
            cenc: None,
            transport: burrata_core::audio_source::TransportPolicy::ArchiveOnly,
        };
        let (tx, _rx) = std_mpsc::sync_channel(1);
        let result = decode_ffmpeg_with_diagnostics(
            source,
            0.0,
            None,
            48_000,
            2,
            tx,
            &DecoderSession::default(),
            Arc::new(AtomicU32::new(0)),
            Arc::new(AtomicU32::new(0)),
            Arc::new(AtomicU64::new(f64::NAN.to_bits())),
            Arc::new(AtomicBool::new(false)),
            None,
            Instant::now(),
        );
        assert_eq!(result.unwrap_err(), "This recording could not be played");
    }

    /// The engine's own reader keeps the source's rule: plain HTTP is not requested.
    /// A reader that did ask gets an answer, and the wait is limited, so a broken rule
    /// fails with a message instead of hanging.
    #[test]
    fn a_restricted_source_is_read_only_within_its_rule() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let asked = Arc::new(AtomicBool::new(false));
        let contacted = asked.clone();
        // Left waiting for a connection when none comes; it ends with the test process.
        thread::spawn(move || {
            for mut socket in listener.incoming().flatten() {
                contacted.store(true, Ordering::SeqCst);
                let _ = std::io::Read::read(&mut socket, &mut [0; 2048]);
                let _ = std::io::Write::write_all(
                    &mut socket,
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        });
        let source = AudioSource {
            input: format!("http://{address}/a.mp3"),
            ffmpeg: "/nonexistent/ffmpeg".into(),
            headers: vec![],
            decoder_hint: None,
            cenc: None,
            transport: burrata_core::audio_source::TransportPolicy::ArchiveOnly,
        };
        let (done, finished) = std_mpsc::channel();
        thread::spawn(move || {
            let (tx, _rx) = std_mpsc::sync_channel(1);
            let result = decode_with_session_and_diagnostics(
                source,
                0.0,
                None,
                48_000,
                2,
                tx,
                Arc::new(AtomicU64::new(0)),
                Arc::new(AtomicU32::new(0)),
                Arc::new(AtomicU32::new(0)),
                Arc::new(AtomicU64::new(f64::NAN.to_bits())),
                None,
                Arc::new(AtomicBool::new(false)),
                Arc::new(DecoderSession::default()),
            );
            let _ = done.send(result);
        });
        let result = finished
            .recv_timeout(Duration::from_secs(10))
            .expect("the decoder never gave up on a refused address");
        assert!(result.is_err());
        assert!(!asked.load(Ordering::SeqCst), "the address was contacted");
    }

    /// A real redirect through the decoder: one that stays on the archive is followed and
    /// the recording plays; one that leaves it ends the song and the other server hears nothing.
    #[test]
    fn a_restricted_source_follows_only_redirects_that_stay_on_the_archive() {
        use std::io::Read;
        let away = TcpListener::bind("127.0.0.1:0").unwrap();
        let away_address = away.local_addr().unwrap();
        let reached = Arc::new(AtomicBool::new(false));
        let contacted = reached.clone();
        // Left waiting when nothing connects; it ends with the test process.
        thread::spawn(move || {
            for _socket in away.incoming().flatten() {
                contacted.store(true, Ordering::SeqCst);
            }
        });
        let certified =
            rcgen::generate_simple_self_signed(vec![ARCHIVE_TEST_HOST.to_owned()]).unwrap();
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![certified.cert.der().clone()],
            rustls::pki_types::PrivatePkcs8KeyDer::from(certified.key_pair.serialize_der()).into(),
        )
        .unwrap();
        let config = Arc::new(config);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        *ARCHIVE_TEST_SERVER.lock().unwrap() = Some((
            listener.local_addr().unwrap(),
            certified.cert.pem().into_bytes(),
        ));
        let served = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = served.clone();
        let audio = silent_wav(1);
        thread::spawn(move || {
            for socket in listener.incoming().flatten() {
                let (config, log, audio) = (config.clone(), log.clone(), audio.clone());
                thread::spawn(move || {
                    let connection = rustls::ServerConnection::new(config).unwrap();
                    let mut tls = rustls::StreamOwned::new(connection, socket);
                    let mut request = [0u8; 4096];
                    let read = tls.read(&mut request).unwrap_or(0);
                    let request = String::from_utf8_lossy(&request[..read]).into_owned();
                    let path = request.split_whitespace().nth(1).unwrap_or_default();
                    log.lock().unwrap().push(path.to_owned());
                    let moved = match path {
                        "/start.wav" => Some(format!("https://{ARCHIVE_TEST_HOST}/moved.wav")),
                        "/away.wav" => Some(format!("https://{away_address}/elsewhere.wav")),
                        _ => None,
                    };
                    let head = match &moved {
                        Some(to) => format!("302 Found\r\nLocation: {to}\r\nContent-Length: 0"),
                        None => format!("200 OK\r\nContent-Length: {}", audio.len()),
                    };
                    let head = format!("HTTP/1.1 {head}\r\nConnection: close\r\n\r\n");
                    let _ = tls.write_all(head.as_bytes());
                    if moved.is_none() {
                        let _ = tls.write_all(&audio);
                    }
                    tls.conn.send_close_notify();
                    let _ = tls.flush();
                });
            }
        });
        let play = |file: &str| {
            let source = AudioSource {
                input: format!("https://{ARCHIVE_TEST_HOST}/{file}"),
                ffmpeg: "/nonexistent/ffmpeg".into(),
                headers: vec![],
                decoder_hint: None,
                cenc: None,
                transport: burrata_core::audio_source::TransportPolicy::ArchiveOnly,
            };
            let (tx, rx) = std_mpsc::sync_channel::<Vec<f32>>(64);
            let (done, finished) = std_mpsc::channel();
            // As playback does: a session with no live flag counts as cancelled, and its
            // download is then stopped while the song is still arriving.
            let cancelled = Arc::new(AtomicBool::new(false));
            let session = Arc::new(DecoderSession::default());
            session.bind(&cancelled);
            thread::spawn(move || {
                let result = decode_with_session_and_diagnostics(
                    source,
                    0.0,
                    None,
                    48_000,
                    2,
                    tx,
                    Arc::new(AtomicU64::new(0)),
                    Arc::new(AtomicU32::new(0)),
                    Arc::new(AtomicU32::new(0)),
                    Arc::new(AtomicU64::new(f64::NAN.to_bits())),
                    None,
                    cancelled,
                    session,
                );
                let _ = done.send(result);
            });
            let decoded = thread::spawn(move || rx.iter().map(|block| block.len()).sum::<usize>());
            let result = finished
                .recv_timeout(Duration::from_secs(20))
                .expect("the decoder never finished");
            (result, decoded.join().unwrap())
        };
        let (result, decoded) = play("start.wav");
        assert!(result.is_ok(), "{result:?}");
        assert!(decoded > 0);
        assert!(served
            .lock()
            .unwrap()
            .iter()
            .any(|path| path == "/moved.wav"));
        let (result, decoded) = play("away.wav");
        assert!(result.is_err());
        assert_eq!(decoded, 0);
        assert!(
            !reached.load(Ordering::SeqCst),
            "the other server was reached"
        );
    }

    struct AacHttpFixture {
        source: AudioSource,
        requests: Arc<AtomicU64>,
        stalled_prefix_written: Arc<AtomicBool>,
        stop: Arc<AtomicBool>,
        worker: Option<thread::JoinHandle<()>>,
    }
    impl Drop for AacHttpFixture {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            self.worker.take().unwrap().join().unwrap();
        }
    }
    fn aac_http_fixture(mode: u8) -> AacHttpFixture {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let bytes = include_bytes!("../../../src-tauri/tests/fixtures/aac-startup-fixture.m4a");
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let requests = Arc::new(AtomicU64::new(0));
        let worker_requests = requests.clone();
        let stalled_prefix_written = Arc::new(AtomicBool::new(false));
        let worker_stalled_prefix_written = stalled_prefix_written.clone();
        let worker = thread::spawn(move || {
            let mut clients = Vec::new();
            while !worker_stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let stop = worker_stop.clone();
                        let requests = worker_requests.clone();
                        let stalled_prefix_written = worker_stalled_prefix_written.clone();
                        clients.push(thread::spawn(move || {
                            stream.set_nonblocking(false).unwrap();
                            stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                            stream.set_write_timeout(Some(Duration::from_secs(2))).unwrap();
                            let mut request=Vec::new(); let mut byte=[0u8;1];
                            while !request.ends_with(b"\r\n\r\n") { if stream.read_exact(&mut byte).is_err() { return; } request.push(byte[0]); }
                            requests.fetch_add(1,Ordering::Relaxed);
                            let text=String::from_utf8_lossy(&request).to_ascii_lowercase();
                            if mode==1 || !text.contains("x-fixture: exact-token") {
                                let _=stream.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"); return;
                            }
                            let offset=text.lines().find_map(|line|line.strip_prefix("range: bytes="))
                                .and_then(|range|range.split('-').next()).and_then(|value|value.parse::<usize>().ok()).unwrap_or(0);
                            if offset>=bytes.len(){return;}
                            if write!(stream,"HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nAccept-Ranges: bytes\r\nContent-Type: audio/mp4\r\nConnection: close\r\n\r\n",bytes.len()-offset,offset,bytes.len()-1,bytes.len()).is_err(){return;}
                            let end=if mode==2 { bytes.len()/2 } else if mode==3 { 1024 } else { bytes.len() };
                            if offset<end && stream.write_all(&bytes[offset..end]).is_err() { return; }
                            if mode==3 { stalled_prefix_written.store(true, Ordering::Release); }
                            if mode==3 { while !stop.load(Ordering::Relaxed){thread::sleep(Duration::from_millis(5));} }
                        }));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(1))
                    }
                    Err(error) => panic!("AAC fixture accept: {error}"),
                }
            }
            for client in clients {
                client.join().unwrap();
            }
        });
        AacHttpFixture {
            source: AudioSource {
                input: format!("http://{address}/audio.m4a"),
                ffmpeg: "ffmpeg".into(),
                headers: vec![("X-Fixture".into(), "exact-token".into())],
                decoder_hint: Some(AudioSourceDecoderHint {
                    mime_type: Some("audio/mp4".into()),
                    codec: Some("mp4a.40.2".into()),
                    duration_seconds: Some(4.),
                    content_length: Some(bytes.len() as u64),
                    has_video: false,
                    decode_policy: crate::native_output::AudioSourceDecodePolicy::Automatic,
                    decoder_fingerprint: None,
                }),

                cenc: None,
                transport: Default::default(),
            },
            requests,
            stalled_prefix_written,
            stop,
            worker: Some(worker),
        }
    }

    #[test]
    fn finite_remote_aac_preserves_tones_repeated_seeks_and_chapter_end() {
        let fixture = aac_http_fixture(0);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("reference.m4a");
        std::fs::write(
            &path,
            include_bytes!("../../../src-tauri/tests/fixtures/aac-startup-fixture.m4a"),
        )
        .unwrap();
        let reference = AudioSource {
            input: path.to_string_lossy().into(),
            ffmpeg: "unused".into(),
            headers: vec![],
            decoder_hint: None,

            cenc: None,
            transport: Default::default(),
        };
        assert!(!should_use_ffmpeg_for_source(&reference));
        assert!(should_use_ffmpeg_for_source(&fixture.source));
        for (position, expected_hz) in [
            (0.2, 440.),
            (2.2, 1320.),
            (1.2, 880.),
            (0.2, 440.),
            (3.7, 1320.),
        ] {
            let actual = decode_window(
                fixture.source.clone(),
                Arc::new(DecoderSession::default()),
                position,
                position + 0.2,
                Arc::new(AtomicBool::new(false)),
            );
            let baseline = decode_window(
                reference.clone(),
                Arc::new(DecoderSession::default()),
                position,
                position + 0.2,
                Arc::new(AtomicBool::new(false)),
            );
            assert!(
                (actual.len() as i64 - baseline.len() as i64).abs() <= 512,
                "AAC sample-count parity"
            );
            assert!(
                (actual.len() as i64 - 9600).abs() <= 512,
                "chapter endpoint bounds"
            );
            let hz = actual
                .windows(2)
                .filter(|pair| pair[0] <= 0. && pair[1] > 0.)
                .count() as f64
                / (actual.len() as f64 / 48000.);
            assert!(
                (hz - expected_hz).abs() < 30.,
                "seek returned wrong tone: {hz}"
            );
        }
        assert!(fixture.requests.load(Ordering::Relaxed) >= 5);
    }

    #[test]
    fn finite_remote_aac_stalled_input_cancels_and_reaps_without_pcm() {
        let fixture = aac_http_fixture(3);
        let source = fixture.source.clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancelled = cancelled.clone();
        let (tx, _rx) = std_mpsc::sync_channel(16);
        let (done, finished) = std_mpsc::channel();
        let worker = thread::spawn(move || {
            let result = decode_to_blocks(
                source,
                0.,
                Some(1.),
                48000,
                1,
                tx,
                Arc::new(AtomicU64::new(0)),
                Arc::new(std::sync::atomic::AtomicU32::new(0)),
                Arc::new(std::sync::atomic::AtomicU32::new(0)),
                Arc::new(AtomicU64::new(f64::NAN.to_bits())),
                worker_cancelled,
            );
            let _ = done.send(result);
        });
        let test_started = Instant::now();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !fixture.stalled_prefix_written.load(Ordering::Acquire) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        let prefix_ready = fixture.stalled_prefix_written.load(Ordering::Acquire);
        let prefix_ready_ms = test_started.elapsed().as_millis();
        if !prefix_ready {
            cancelled.store(true, Ordering::Relaxed);
            fixture.stop.store(true, Ordering::Release);
            let cleanup = finished.recv_timeout(Duration::from_secs(5));
            if cleanup.is_ok() {
                worker.join().unwrap();
            }
            eprintln!(
                "{}",
                serde_json::json!({"test":"finite_remote_aac_stalled_input_cancels_and_reaps_without_pcm",
                    "prefixReadyMs":prefix_ready_ms,
                    "cleanupCompleted":cleanup.is_ok(),
                    "failure":"prefix_not_ready"})
            );
            panic!(
                "stalled FFmpeg fixture did not write its prefix in time ({prefix_ready_ms}ms; cleanupCompleted={})",
                cleanup.is_ok()
            );
        }
        cancelled.store(true, Ordering::Relaxed);
        let cancel_started = Instant::now();
        let worker_result = match finished.recv_timeout(Duration::from_secs(2)) {
            Ok(result) => {
                let cancel_to_completion_ms = cancel_started.elapsed().as_millis();
                eprintln!(
                    "{}",
                    serde_json::json!({"test":"finite_remote_aac_stalled_input_cancels_and_reaps_without_pcm",
                        "prefixReadyMs":prefix_ready_ms,
                        "cancelToCompletionMs":cancel_to_completion_ms,
                        "completedWithinBound":true,
                        "workerOk":result.is_ok()})
                );
                Some(result)
            }
            Err(error) => {
                let cancel_to_timeout_ms = cancel_started.elapsed().as_millis();
                // Release the stalled peer so FFmpeg can unwind even if process
                // termination is delayed on a loaded CI runner. Keep the original
                // two-second cancellation bound as the assertion under test.
                fixture.stop.store(true, Ordering::Release);
                let cleanup = finished.recv_timeout(Duration::from_secs(5));
                let cleanup_ms = cancel_started.elapsed().as_millis();
                if cleanup.is_ok() {
                    worker.join().unwrap();
                }
                eprintln!(
                    "{}",
                    serde_json::json!({"test":"finite_remote_aac_stalled_input_cancels_and_reaps_without_pcm",
                        "prefixReadyMs":prefix_ready_ms,
                        "cancelToTimeoutMs":cancel_to_timeout_ms,
                        "cleanupMs":cleanup_ms.saturating_sub(cancel_to_timeout_ms),
                        "cleanupCompleted":cleanup.is_ok(),
                        "failure":"cancel_timeout"})
                );
                panic!(
                    "cancelled FFmpeg did not stop within 2s ({error:?}; cleanupCompleted={})",
                    cleanup.is_ok()
                );
            }
        };
        worker.join().unwrap();
        worker_result
            .expect("successful completion branch retains worker result")
            .unwrap();
    }

    #[test]
    fn finite_remote_aac_rejects_inaccessible_and_truncated_input() {
        for mode in [1, 2] {
            let fixture = aac_http_fixture(mode);
            let source = fixture.source.clone();
            let (tx, rx) = std_mpsc::sync_channel(128);
            let result = decode_to_blocks(
                source,
                0.,
                None,
                48000,
                1,
                tx,
                Arc::new(AtomicU64::new(0)),
                Arc::new(std::sync::atomic::AtomicU32::new(0)),
                Arc::new(std::sync::atomic::AtomicU32::new(0)),
                Arc::new(AtomicU64::new(f64::NAN.to_bits())),
                Arc::new(AtomicBool::new(false)),
            );
            let _samples = rx.into_iter().flatten().count();
            assert!(
                result.is_err(),
                "inaccessible/truncated AAC must not be treated as clean EOF (mode {mode})"
            );
        }
    }

    #[test]
    #[ignore = "set BURRATA_MUXED_MP4_FIXTURE and BURRATA_MUXED_MP4_EXPECTED_SECONDS for late-seek qualification"]
    fn external_muxed_mp4_uses_ffmpeg_and_preserves_duration_after_late_seek() {
        let path = std::env::var_os("BURRATA_MUXED_MP4_FIXTURE")
            .expect("exact muxed stream fixture path is required");
        let expected = std::env::var("BURRATA_MUXED_MP4_EXPECTED_SECONDS")
            .expect("independently probed stream duration is required")
            .parse::<f64>()
            .expect("expected duration must be numeric");
        let path = PathBuf::from(path);
        let byte_len = std::fs::metadata(&path).expect("fixture metadata").len();
        let source = AudioSource {
            input: path.to_string_lossy().into_owned(),
            ffmpeg: "ffmpeg".into(),
            headers: vec![],
            decoder_hint: Some(AudioSourceDecoderHint {
                mime_type: Some("audio/mp4".into()),
                codec: Some("aac".into()),
                duration_seconds: Some(expected),
                content_length: Some(byte_len),
                has_video: true,
                decode_policy: crate::native_output::AudioSourceDecodePolicy::Automatic,
                decoder_fingerprint: None,
            }),

            cenc: None,
            transport: Default::default(),
        };
        assert!(should_use_ffmpeg_for_source(&source));

        let seek = expected * 0.95;
        let (tx, rx) = std_mpsc::sync_channel(64);
        let duration = Arc::new(AtomicU64::new(f64::NAN.to_bits()));
        let decoded_duration = duration.clone();
        // Drain while decoding: the bounded PCM queue otherwise fills before
        // this synchronous helper returns for a long fixture.
        let decoder = std::thread::spawn(move || {
            decode_to_blocks(
                source,
                seek,
                None,
                44_100,
                2,
                tx,
                Arc::new(AtomicU64::new(0)),
                Arc::new(std::sync::atomic::AtomicU32::new(0)),
                Arc::new(std::sync::atomic::AtomicU32::new(0)),
                duration,
                Arc::new(AtomicBool::new(false)),
            )
        });
        let samples = rx.into_iter().map(|block| block.len() as u64).sum::<u64>();
        decoder
            .join()
            .expect("decoder thread should finish")
            .expect("FFmpeg should decode from the late seek through actual EOF");
        let reported_duration = f64::from_bits(decoded_duration.load(Ordering::Relaxed));
        assert!((reported_duration - expected).abs() <= 0.01);
        let decoded_seconds = samples as f64 / 44_100.0 / 2.0;
        let expected_remaining = expected - seek;
        assert!(
            (decoded_seconds - expected_remaining).abs() <= 1.0,
            "decoded {decoded_seconds:.3}s from a {expected_remaining:.3}s tail"
        );
    }

    #[test]
    fn decoder_resamples_to_fixed_output_format_and_keeps_source_metadata() {
        let path = std::env::temp_dir().join(format!(
            "burrata-native-format-{}-{}.wav",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, pcm_wav(48_000, 1, 1)).expect("write fixture");
        let (tx, rx) = std_mpsc::sync_channel(64);
        let source_rate = Arc::new(std::sync::atomic::AtomicU32::new(44_100));
        let source_channels = Arc::new(std::sync::atomic::AtomicU32::new(2));
        let duration = Arc::new(AtomicU64::new(f64::NAN.to_bits()));
        decode_to_blocks(
            AudioSource {
                input: path.to_string_lossy().into_owned(),
                ffmpeg: "ffmpeg".into(),
                headers: Vec::new(),
                decoder_hint: None,

                cenc: None,
                transport: Default::default(),
            },
            0.0,
            None,
            44_100,
            2,
            tx,
            Arc::new(AtomicU64::new(0)),
            source_rate.clone(),
            source_channels.clone(),
            duration,
            Arc::new(AtomicBool::new(false)),
        )
        .expect("decode and resample");
        let output_samples: usize = rx.into_iter().map(|block| block.len()).sum();
        let _ = std::fs::remove_file(path);
        assert_eq!(source_rate.load(Ordering::Relaxed), 48_000);
        assert_eq!(source_channels.load(Ordering::Relaxed), 1);
        // Rodio's resampler rounds its conversion ratio; allow less than 2ms.
        assert!((output_samples as i64 - 44_100 * 2).abs() < 177);
    }

    #[test]
    fn known_length_file_seek_at_sixty_percent_is_fast_and_has_duration() {
        let path = std::env::temp_dir().join(format!(
            "burrata-native-seek-{}-{}.wav",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut wav = pcm_wav(48_000, 1, 15);
        for frame in 0..48_000usize * 15 {
            let level = ((frame / 48_000 + 1) as i16) * 1_000;
            let offset = 44 + frame * 2;
            wav[offset..offset + 2].copy_from_slice(&level.to_le_bytes());
        }
        std::fs::write(&path, wav).expect("write seek fixture");
        let (tx, rx) = std_mpsc::sync_channel(2);
        let duration_bits = Arc::new(AtomicU64::new(f64::NAN.to_bits()));
        let decoded_duration = duration_bits.clone();
        let decode_path = path.clone();
        let decode = thread::spawn(move || {
            decode_to_blocks(
                AudioSource {
                    input: decode_path.to_string_lossy().into_owned(),
                    ffmpeg: "ffmpeg-unavailable".into(),
                    headers: Vec::new(),
                    decoder_hint: None,

                    cenc: None,
                    transport: Default::default(),
                },
                9.0,
                None,
                44_100,
                2,
                tx,
                Arc::new(AtomicU64::new(0)),
                Arc::new(std::sync::atomic::AtomicU32::new(0)),
                Arc::new(std::sync::atomic::AtomicU32::new(0)),
                duration_bits,
                Arc::new(AtomicBool::new(false)),
            )
        });
        let mut output_samples = 0usize;
        let mut first_sample = None;
        for block in rx {
            output_samples += block.len();
            first_sample.get_or_insert(block[0]);
        }
        decode
            .join()
            .unwrap()
            .expect("seek and decode from 60 percent");
        let _ = std::fs::remove_file(path);
        assert_eq!(
            f64::from_bits(decoded_duration.load(Ordering::Relaxed)),
            15.0
        );
        assert!((output_samples as i64 - 44_100 * 2 * 6).abs() < 500);
        assert!(first_sample.unwrap() > 0.25, "seek should start near t=9s");
    }

    #[test]
    #[ignore = "local diagnostic: synthetic two-minute markers through real codecs and native seek/resampling"]
    fn lyric_clock_codec_marker_alignment_and_long_track_drift() {
        let directory = tempfile::tempdir().unwrap();
        let original = directory.path().join("markers.wav");
        let rate = 44_100usize;
        let markers = [1.25, 60.25, 119.25];
        let mut wav = pcm_wav(rate as u32, 1, 120);
        for frame in 0..rate * 120 {
            let time = frame as f64 / rate as f64;
            let active = markers
                .iter()
                .any(|start| time >= *start && time < start + 0.1);
            let sample = if active {
                (0.7 * (time * 1000. * std::f64::consts::TAU).sin() * i16::MAX as f64) as i16
            } else {
                0
            };
            wav[44 + frame * 2..46 + frame * 2].copy_from_slice(&sample.to_le_bytes());
        }
        std::fs::write(&original, wav).unwrap();
        for (extension, codec) in [
            ("wav", "pcm_s16le"),
            ("flac", "flac"),
            ("mp3", "libmp3lame"),
            ("m4a", "aac"),
        ] {
            let path = directory.path().join(format!("encoded.{extension}"));
            let encoded = std::process::Command::new("ffmpeg")
                .args(["-nostdin", "-v", "error", "-y", "-i"])
                .arg(&original)
                .args(["-c:a", codec])
                .arg(&path)
                .output()
                .expect("installed ffmpeg");
            assert!(
                encoded.status.success(),
                "encode {extension}: {}",
                String::from_utf8_lossy(&encoded.stderr)
            );
            let session = Arc::new(DecoderSession::default());
            for position in [0., 59.5, 118.5] {
                let source = AudioSource {
                    input: path.to_string_lossy().into_owned(),
                    ffmpeg: "ffmpeg".into(),
                    headers: vec![],
                    decoder_hint: None,
                    cenc: None,
                    transport: Default::default(),
                };
                let worker_session = session.clone();
                let cancel = Arc::new(AtomicBool::new(false));
                session.bind(&cancel);
                let (tx, rx) = std_mpsc::sync_channel(2);
                let worker = thread::spawn(move || {
                    decode_with_session(
                        source,
                        position,
                        Some(120.),
                        48_000,
                        1,
                        tx,
                        Arc::new(AtomicU64::new(0)),
                        Arc::new(std::sync::atomic::AtomicU32::new(0)),
                        Arc::new(std::sync::atomic::AtomicU32::new(0)),
                        Arc::new(AtomicU64::new(f64::NAN.to_bits())),
                        cancel,
                        worker_session,
                    )
                });
                let mut index = 0u64;
                let mut last_sound = None;
                let mut onsets = Vec::new();
                for block in rx {
                    for sample in block {
                        if sample.abs() > 0.2 {
                            if last_sound.is_none_or(|last| index - last > 24_000) {
                                onsets.push(position + index as f64 / 48_000.);
                            }
                            last_sound = Some(index);
                        }
                        index += 1;
                    }
                }
                worker.join().unwrap().expect("native decode");
                let expected = markers
                    .iter()
                    .copied()
                    .filter(|time| *time >= position)
                    .collect::<Vec<_>>();
                assert_eq!(
                    onsets.len(),
                    expected.len(),
                    "{extension}, seek {position}: {onsets:?}"
                );
                let errors = onsets
                    .iter()
                    .zip(&expected)
                    .map(|(actual, expected)| actual - expected)
                    .collect::<Vec<_>>();
                eprintln!("LYRIC_CLOCK_CODEC extension={extension} seek={position:.1} markerErrorsMs={:?} tailErrorMs={:.3}", errors.iter().map(|error| error * 1000.).collect::<Vec<_>>(), (position + index as f64 / 48_000. - 120.) * 1000.);
                assert!(
                    errors.iter().all(|error| error.abs() <= 0.025),
                    "{extension} seek {position}: offsets {errors:?}"
                );
                if errors.len() > 1 {
                    assert!(
                        (errors.last().unwrap() - errors[0]).abs() <= 0.002,
                        "{extension}: cumulative drift {errors:?}"
                    );
                }
            }
        }
    }

    fn decode_excerpt(
        source: AudioSource,
        session: Arc<DecoderSession>,
        position: f64,
        cancel: Arc<AtomicBool>,
    ) -> Vec<f32> {
        decode_window(source, session, position, position + 0.05, cancel)
    }

    fn decode_window(
        source: AudioSource,
        session: Arc<DecoderSession>,
        position: f64,
        end: f64,
        cancel: Arc<AtomicBool>,
    ) -> Vec<f32> {
        session.bind(&cancel);
        let (tx, rx) = std_mpsc::sync_channel(128);
        decode_with_session(
            source,
            position,
            Some(end),
            48_000,
            1,
            tx,
            Arc::new(AtomicU64::new(0)),
            Arc::new(std::sync::atomic::AtomicU32::new(0)),
            Arc::new(std::sync::atomic::AtomicU32::new(0)),
            Arc::new(AtomicU64::new(f64::NAN.to_bits())),
            cancel,
            session,
        )
        .expect("decode excerpt");
        rx.into_iter().flatten().collect()
    }

    #[cfg(all(feature = "experimental-opus", target_os = "linux"))]
    fn opus_fixture_source(directory: &tempfile::TempDir) -> AudioSource {
        let path = directory.path().join("opus-fixture.ogg");
        std::fs::write(
            &path,
            include_bytes!("../../../src-tauri/tests/fixtures/opus-fixture.ogg"),
        )
        .unwrap();
        AudioSource {
            input: path.to_string_lossy().into(),
            ffmpeg: "ffmpeg-unavailable".into(),
            headers: vec![],
            decoder_hint: None,
            cenc: None,
            transport: Default::default(),
        }
    }

    #[cfg(all(feature = "experimental-opus", target_os = "linux"))]
    #[test]
    fn experimental_opus_seek_discards_preroll_and_respects_chapter_end() {
        let directory = tempfile::tempdir().unwrap();
        let source = opus_fixture_source(&directory);
        let session = Arc::new(DecoderSession::default());
        let cancel = Arc::new(AtomicBool::new(false));

        let first_segment =
            decode_window(source.clone(), session.clone(), 0.2, 0.4, cancel.clone());
        let final_segment = decode_window(
            source.clone(),
            session.clone(),
            2.2,
            2.4,
            Arc::new(AtomicBool::new(false)),
        );
        let returned_segment =
            decode_window(source, session, 0.2, 0.4, Arc::new(AtomicBool::new(false)));

        assert_eq!(first_segment.len(), 9_600);
        assert_eq!(final_segment.len(), 9_600);
        assert_eq!(returned_segment.len(), 9_600);
        let estimate_hz = |samples: &[f32]| {
            let crossings = samples
                .windows(2)
                .filter(|pair| pair[0] <= 0. && pair[1] > 0.)
                .count();
            crossings as f64 / (samples.len() as f64 / 48_000.)
        };
        assert!((estimate_hz(&first_segment) - 440.).abs() < 30.);
        assert!((estimate_hz(&final_segment) - 1320.).abs() < 60.);
        assert!((estimate_hz(&returned_segment) - 440.).abs() < 30.);
    }

    #[cfg(all(feature = "experimental-opus", target_os = "linux"))]
    #[test]
    fn experimental_opus_decode_stops_after_cancellation() {
        let directory = tempfile::tempdir().unwrap();
        let source = opus_fixture_source(&directory);
        let cancel = Arc::new(AtomicBool::new(false));
        let session = Arc::new(DecoderSession::default());
        session.bind(&cancel);
        let worker_cancel = cancel.clone();
        let (tx, rx) = std_mpsc::sync_channel(1);
        let worker = thread::spawn(move || {
            decode_with_session(
                source,
                0.,
                None,
                48_000,
                1,
                tx,
                Arc::new(AtomicU64::new(0)),
                Arc::new(std::sync::atomic::AtomicU32::new(0)),
                Arc::new(std::sync::atomic::AtomicU32::new(0)),
                Arc::new(AtomicU64::new(f64::NAN.to_bits())),
                worker_cancel.clone(),
                session,
            )
        });
        let mut decoded = rx.recv_timeout(Duration::from_secs(2)).unwrap().len();
        cancel.store(true, Ordering::Relaxed);
        decoded += rx.into_iter().flatten().count();
        worker.join().unwrap().unwrap();
        assert!(decoded < 4 * 48_000, "cancelled Opus decode ran to EOF");
    }

    #[cfg(all(feature = "experimental-opus", target_os = "linux"))]
    #[test]
    fn experimental_opus_paused_chapter_seek_remains_silent() {
        let directory = tempfile::tempdir().unwrap();
        let source = opus_fixture_source(&directory);
        let (mixer, mut rendered) = rodio::mixer::mixer(
            NonZeroU16::new(2).unwrap(),
            NonZeroU32::new(48_000).unwrap(),
        );
        let (events, _) = tokio::sync::mpsc::unbounded_channel();
        let playback = start_playback(
            &mixer,
            0.8,
            7,
            source,
            2.2,
            Some(2.4),
            2.2,
            48_000,
            2,
            events,
            crate::test_pcm_tap(),
            Arc::new(DecoderSession::default()),
            true,
        );
        assert!(playback.player.is_paused());
        for _ in 0..1_000 {
            assert_eq!(rendered.next(), Some(0.));
        }
        assert_eq!(playback.samples.load(Ordering::Relaxed), 0);
        playback.cancel.store(true, Ordering::Relaxed);
        playback.player.stop();
    }

    #[test]
    fn stream_ahead_cached_symphonia_keeps_deferred_prefix_across_early_seek() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("seek.wav");
        std::fs::write(&path, pcm_wav(48000, 1, 116)).unwrap();
        let source = AudioSource {
            input: path.to_string_lossy().into(),
            ffmpeg: "ffmpeg-unavailable".into(),
            headers: vec![],
            decoder_hint: None,
            cenc: None,
            transport: Default::default(),
        };
        let session = Arc::new(DecoderSession::default());
        session.schedule_ahead(None);
        // Stand in for the deferred playback-file opener. No HTTP required.
        let (started, starts) = std_mpsc::channel();
        *session.prefix_start.lock().unwrap() = Some(Box::new(move || started.send(()).unwrap()));
        let old = Arc::new(AtomicBool::new(false));
        decode_excerpt(source.clone(), session.clone(), 0., old.clone());
        assert!(starts.try_recv().is_err());
        assert!(session.decoder.lock().unwrap().is_some());
        let next = Arc::new(AtomicBool::new(false));
        session.bind(&next);
        crate::stream_ahead::cancel_analysis(&old);
        decode_window(source.clone(), session.clone(), 114., 114.5, next.clone());
        starts
            .try_recv()
            .expect("start after refill on the reused decoder");
        decode_window(source, session, 115., 115.5, next);
        assert!(starts.try_recv().is_err());
    }

    #[test]
    fn local_seeks_reuse_open_decoder_and_preserve_excerpt_bounds() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("seek.wav");
        let mut wav = pcm_wav(48_000, 1, 15);
        for frame in 0..48_000usize * 15 {
            let level = ((frame / 48_000 + 1) as i16) * 1000;
            wav[44 + frame * 2..46 + frame * 2].copy_from_slice(&level.to_le_bytes());
        }
        std::fs::write(&path, wav).unwrap();
        let source = AudioSource {
            input: path.to_string_lossy().into(),
            ffmpeg: "ffmpeg-unavailable".into(),
            headers: vec![],
            decoder_hint: None,

            cenc: None,
            transport: Default::default(),
        };
        let session = Arc::new(DecoderSession::default());
        let cancel = Arc::new(AtomicBool::new(false));
        for position in [0., 9., 1., 14., 0.] {
            let output = decode_excerpt(source.clone(), session.clone(), position, cancel.clone());
            assert_eq!(output.len(), 2400, "chapter end must remain bounded");
            let expected = (position as i16 + 1) as f32 * 1000. / 32768.;
            assert!(
                (output[0] - expected).abs() < 0.001,
                "wrong audio after seek to {position}"
            );
            // A reopen would fail. Changing the path does not affect the open decoder.
            if position == 0. && path.exists() {
                std::fs::rename(&path, directory.path().join("open.wav")).unwrap();
            }
        }
    }

    #[test]
    fn retired_blocked_reader_is_cancelled_before_waiting_for_network_timeout() {
        let session = Arc::new(DecoderSession::default());
        let aborted = Arc::new(AtomicBool::new(false));
        let flag = aborted.clone();
        *session.cancel_download.lock().unwrap() =
            Some(Box::new(move || flag.store(true, Ordering::Relaxed)));
        let (ready_tx, ready_rx) = std_mpsc::channel();
        let old = session.clone();
        let stopped = aborted.clone();
        let worker = thread::spawn(move || {
            let _guard = old.decoder.lock().unwrap();
            ready_tx.send(()).unwrap();
            let started = Instant::now();
            while !stopped.load(Ordering::Relaxed) && started.elapsed() < Duration::from_secs(2) {
                thread::sleep(Duration::from_millis(1));
            }
        });
        ready_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        let cancel = AtomicBool::new(false);
        let guard = session.lock_decoder(&cancel).unwrap();
        assert!(aborted.load(Ordering::Relaxed));
        drop(guard);
        worker.join().unwrap();
    }

    #[test]
    fn slow_reader_setup_future_is_dropped_at_its_absolute_deadline() {
        struct DropFlag(Arc<AtomicBool>);
        impl Drop for DropFlag {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Relaxed);
            }
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let cancelled = Arc::new(AtomicBool::new(false));
        let dropped = Arc::new(AtomicBool::new(false));
        let future_dropped = dropped.clone();
        let deadline = Instant::now() + Duration::from_millis(30);
        let result = await_remote_reader_setup(&runtime, cancelled, Some(deadline), async move {
            let _drop_flag = DropFlag(future_dropped);
            // Models the pending HttpStream header future without racing client startup.
            tokio::time::sleep(Duration::from_secs(60)).await;
            Ok::<(), String>(())
        });
        assert!(result.unwrap_err().contains("startup deadline"));
        assert!(dropped.load(Ordering::Relaxed));
    }

    #[test]
    fn cancellation_before_response_headers_drops_the_pending_request() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (accepted_tx, accepted_rx) = std_mpsc::channel();
        let server = thread::spawn(move || {
            let mut stream = accept_loopback(&listener, Duration::from_secs(3)).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut request = Vec::new();
            let mut byte = [0u8; 1];
            while !request.ends_with(b"\r\n\r\n") {
                if stream.read_exact(&mut byte).is_err() {
                    return;
                }
                request.push(byte[0]);
            }
            accepted_tx.send(()).unwrap();
            // Hold response headers until the client drops the request.
            let _ = stream.read(&mut byte);
        });

        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancelled.clone();
        let url = format!("http://{address}/audio");
        let (result_tx, result_rx) = std_mpsc::channel();
        let worker = thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            let result =
                await_remote_reader_setup(&runtime, worker_cancel, Some(deadline), async move {
                    let client = stream_download::http::reqwest::Client::builder()
                        .no_proxy()
                        .connect_timeout(Duration::from_secs(1))
                        .build()
                        .map_err(|error| error.to_string())?;
                    let url = stream_download::http::reqwest::Url::parse(&url)
                        .map_err(|error| error.to_string())?;
                    stream_download::http::HttpStream::new(client, url)
                        .await
                        .map_err(|error| error.to_string())
                })
                .map(|_| ());
            result_tx.send(result).unwrap();
        });

        if accepted_rx.recv_timeout(Duration::from_secs(3)).is_err() {
            cancelled.store(true, Ordering::Relaxed);
            let _ = result_rx.recv_timeout(Duration::from_secs(1));
            let _ = worker.join();
            let _ = server.join();
            panic!("request never reached the stalled-header fixture");
        }
        cancelled.store(true, Ordering::Relaxed);
        assert_eq!(
            result_rx
                .recv_timeout(Duration::from_secs(1))
                .unwrap()
                .unwrap_err(),
            "Cancelled"
        );
        worker.join().unwrap();
        server.join().unwrap();
    }

    #[test]
    fn cancellation_reaches_a_stalled_initial_prefetch_read() {
        use std::io::Write;

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut stream = accept_loopback(&listener, Duration::from_secs(3)).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut request = Vec::new();
            let mut byte = [0u8; 1];
            while !request.ends_with(b"\r\n\r\n") {
                if stream.read_exact(&mut byte).is_err() {
                    return;
                }
                request.push(byte[0]);
            }
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1048576\r\nContent-Type: audio/mpeg\r\nConnection: close\r\n\r\nx");
            let _ = stream.flush();
            let _ = stream.read(&mut byte);
        });

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let session = Arc::new(DecoderSession::default());
        let cancelled = Arc::new(AtomicBool::new(false));
        session.bind(&cancelled);
        let url = format!("http://{address}/audio");
        let reader = await_remote_reader_setup(&runtime, cancelled.clone(), None, async move {
            use stream_download::{
                storage::{adaptive::AdaptiveStorageProvider, temp::TempStorageProvider},
                Settings, StreamDownload,
            };
            let client = stream_download::http::reqwest::Client::builder()
                .no_proxy()
                .build()
                .map_err(|error| error.to_string())?;
            let url = stream_download::http::reqwest::Url::parse(&url)
                .map_err(|error| error.to_string())?;
            let stream = stream_download::http::HttpStream::new(client, url)
                .await
                .map_err(|error| error.to_string())?;
            StreamDownload::from_stream(
                stream,
                AdaptiveStorageProvider::new(
                    TempStorageProvider::default(),
                    std::num::NonZeroUsize::new(2 * 1024 * 1024).unwrap(),
                ),
                Settings::default().prefetch_bytes(32 * 1024),
            )
            .await
            .map_err(|error| format!("{error:?}"))
        })
        .unwrap();

        let download_cancelled = Arc::new(AtomicBool::new(false));
        let download_flag = download_cancelled.clone();
        let finished_flag = download_cancelled.clone();
        let token = reader.cancellation_token();
        register_download_cancellation(
            &runtime,
            &session,
            move || {
                download_flag.store(true, Ordering::Relaxed);
                token.cancel();
            },
            move || finished_flag.load(Ordering::Relaxed),
        );
        let stop_flag = cancelled.clone();
        let stop = thread::spawn(move || {
            thread::sleep(Duration::from_millis(30));
            stop_flag.store(true, Ordering::Relaxed);
        });
        runtime.block_on(async {
            let read = tokio::task::spawn_blocking(move || {
                let mut reader = reader;
                let mut buffer = [0u8; 4096];
                reader.read(&mut buffer)
            });
            tokio::time::timeout(Duration::from_secs(1), async {
                while !download_cancelled.load(Ordering::Relaxed) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("startup cancellation did not reach the active download");
            let _ = tokio::time::timeout(Duration::from_secs(1), read)
                .await
                .expect("cancelled prefetch reader remained blocked")
                .unwrap();
        });
        stop.join().unwrap();
        server.join().unwrap();
    }

    #[test]
    fn superseded_seek_does_not_wait_for_busy_decoder() {
        let session = DecoderSession::default();
        let _busy = session.decoder.lock().unwrap();
        assert!(session.lock_decoder(&AtomicBool::new(true)).is_err());
    }

    #[test]
    fn paused_seek_output_never_starts_audible_playback() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("paused.wav");
        std::fs::write(&path, pcm_wav(48_000, 1, 1)).unwrap();
        let (mixer, mut rendered) = rodio::mixer::mixer(
            NonZeroU16::new(2).unwrap(),
            NonZeroU32::new(48_000).unwrap(),
        );
        let (events, _) = tokio::sync::mpsc::unbounded_channel();
        let playback = start_playback(
            &mixer,
            0.8,
            2,
            AudioSource {
                input: path.to_string_lossy().into(),
                ffmpeg: "ffmpeg-unavailable".into(),
                headers: vec![],
                decoder_hint: None,

                cenc: None,
                transport: Default::default(),
            },
            0.5,
            None,
            0.5,
            48_000,
            2,
            events,
            crate::test_pcm_tap(),
            Arc::new(DecoderSession::default()),
            true,
        );
        assert!(playback.player.is_paused());
        for _ in 0..1000 {
            assert_eq!(rendered.next(), Some(0.));
        }
        assert_eq!(playback.samples.load(Ordering::Relaxed), 0);
        playback.cancel.store(true, Ordering::Relaxed);
        playback.player.stop();
        for _ in 0..1000 {
            let _ = rendered.next();
        }
    }

    #[test]
    fn cancellation_handoff_tracks_latest_seek_not_retired_source() {
        let session = DecoderSession::default();
        let old = Arc::new(AtomicBool::new(false));
        let next = Arc::new(AtomicBool::new(false));
        session.bind(&old);
        session.bind(&next);
        old.store(true, Ordering::Relaxed);
        assert!(!session.cancelled());
        next.store(true, Ordering::Relaxed);
        assert!(session.cancelled());
    }

    #[test]
    fn buffered_http_seeks_do_not_reopen_stream() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let wav = pcm_wav(48_000, 1, 5);
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            let mut byte = [0u8; 1];
            while !request.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: audio/wav\r\nConnection: close\r\n\r\n", wav.len()).unwrap();
            stream.write_all(&wav).unwrap();
            // The listening socket is dropped: a new extraction/download cannot succeed.
        });
        let source = AudioSource {
            input: format!("http://{address}/audio.wav"),
            ffmpeg: "ffmpeg-unavailable".into(),
            headers: vec![],
            decoder_hint: None,

            cenc: None,
            transport: Default::default(),
        };
        let session = Arc::new(DecoderSession::default());
        let cancel = Arc::new(AtomicBool::new(false));
        let initial = decode_window(source.clone(), session.clone(), 0., 5., cancel.clone());
        assert!(!initial.is_empty());
        server.join().unwrap();
        for position in [3., 1., 4., 0.] {
            let samples = decode_excerpt(source.clone(), session.clone(), position, cancel.clone());
            assert_eq!(samples.len(), 2400);
        }
        cancel.store(true, Ordering::Relaxed);
    }

    #[test]
    fn unbuffered_http_seek_uses_ranges_and_keeps_recording_position() {
        struct Fixture {
            stop: Arc<AtomicBool>,
            worker: Option<thread::JoinHandle<()>>,
        }
        impl Drop for Fixture {
            fn drop(&mut self) {
                self.stop.store(true, Ordering::Relaxed);
                if let Some(worker) = self.worker.take() {
                    worker.join().unwrap();
                }
            }
        }
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut wav = pcm_wav(48_000, 1, 30);
        for frame in 0..48_000usize * 30 {
            let value = (frame / 48_000 + 1) as i16 * 1000;
            wav[44 + frame * 2..46 + frame * 2].copy_from_slice(&value.to_le_bytes());
        }
        let bytes = Arc::new(wav);
        let stop = Arc::new(AtomicBool::new(false));
        let ranged = Arc::new(AtomicBool::new(false));
        let bounded_range = Arc::new(AtomicBool::new(false));
        let (server_stop, server_ranged, server_bounded_range) =
            (stop.clone(), ranged.clone(), bounded_range.clone());
        let worker = thread::spawn(move || {
            let mut clients = Vec::new();
            while !server_stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let (bytes, stop, ranged, bounded_range) = (
                            bytes.clone(),
                            server_stop.clone(),
                            server_ranged.clone(),
                            server_bounded_range.clone(),
                        );
                        clients.push(thread::spawn(move || {
                            // Accepted sockets can inherit O_NONBLOCK from the listener on
                            // macOS. This fixture reads the request with blocking read_exact.
                            stream
                                .set_nonblocking(false)
                                .expect("configure accepted seek fixture socket as blocking");
                            stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                            stream.set_write_timeout(Some(Duration::from_secs(2))).unwrap();
                            let mut request = Vec::new();
                            let mut byte = [0u8;1];
                            while !request.ends_with(b"\r\n\r\n") {
                                if stream.read_exact(&mut byte).is_err() { return; }
                                request.push(byte[0]);
                            }
                            let text = String::from_utf8_lossy(&request).to_ascii_lowercase();
                            let range = text.lines().find_map(|line| line.strip_prefix("range: bytes="));
                            let (start, requested_end) = match range {
                                Some(range) => {
                                    let Some((start, end)) = range.split_once('-') else { return; };
                                    let Ok(start) = start.parse::<usize>() else { return; };
                                    let end = if end.is_empty() { None } else {
                                        let Ok(end) = end.parse::<usize>() else { return; };
                                        Some(end)
                                    };
                                    (Some(start), end)
                                }
                                None => (None, None),
                            };
                            let offset = start.unwrap_or(0);
                            if offset >= bytes.len() { return; }
                            let end = requested_end.unwrap_or(bytes.len()-1).min(bytes.len()-1);
                            if end < offset { return; }
                            if offset > 0 { ranged.store(true, Ordering::Relaxed); }
                            if requested_end.is_some_and(|end| end < bytes.len()-1) {
                                bounded_range.store(true, Ordering::Relaxed);
                            }
                            let status = if start.is_some() { "206 Partial Content" } else { "200 OK" };
                            if write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nContent-Type: audio/wav\r\nConnection: close\r\n", end-offset+1).is_err() { return; }
                            if start.is_some() && write!(stream, "Content-Range: bytes {}-{}/{}\r\n", offset, end, bytes.len()).is_err() { return; }
                            if stream.write_all(b"\r\n").is_err() { return; }
                            let began = Instant::now();
                            for (index, chunk) in bytes[offset..=end].chunks(8192).enumerate() {
                                if stop.load(Ordering::Relaxed) { break; }
                                // Force the first far seek to request bytes not downloaded yet.
                                while offset == 0 && index >= 8 && !ranged.load(Ordering::Relaxed)
                                    && !stop.load(Ordering::Relaxed) && began.elapsed() < Duration::from_secs(3) {
                                    thread::sleep(Duration::from_millis(1));
                                }
                                if stream.write_all(chunk).is_err() { break; }
                                thread::sleep(Duration::from_millis(1));
                            }
                        }));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(1))
                    }
                    Err(error) => panic!("fixture accept: {error}"),
                }
            }
            for client in clients {
                client.join().unwrap();
            }
        });
        let _fixture = Fixture {
            stop,
            worker: Some(worker),
        };
        let session = Arc::new(DecoderSession::default());
        let cancel = Arc::new(AtomicBool::new(false));
        let source = AudioSource {
            input: format!("http://{address}/range.wav"),
            ffmpeg: "ffmpeg-unavailable".into(),
            headers: vec![],
            decoder_hint: None,

            cenc: None,
            transport: Default::default(),
        };
        for position in [0., 25., 1., 28., 0.] {
            let output = decode_excerpt(source.clone(), session.clone(), position, cancel.clone());
            assert_eq!(output.len(), 2400);
            let expected = (position as i16 + 1) as f32 * 1000. / 32768.;
            assert!(
                (output[0] - expected).abs() < 0.001,
                "incorrect source position after {position}s seek"
            );
        }
        assert!(
            ranged.load(Ordering::Relaxed),
            "far seek must exercise a real range request"
        );
        assert!(
            bounded_range.load(Ordering::Relaxed),
            "backward seek must exercise a bounded range request"
        );
        cancel.store(true, Ordering::Relaxed);
    }

    #[test]
    fn ffmpeg_cleanup_reaps_the_child_even_on_early_exit() {
        use std::process::{Command, Stdio};
        let child = Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "error",
                "-re",
                "-f",
                "lavfi",
                "-i",
                "anullsrc",
                "-t",
                "60",
                "-f",
                "null",
                "-",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        let child = Arc::new(std::sync::Mutex::new(child));
        let done = Arc::new(AtomicBool::new(false));
        drop(FfmpegChildReaper {
            child: child.clone(),
            watcher_done: done.clone(),
            stderr: None,
        });
        assert!(done.load(Ordering::Relaxed));
        #[cfg(target_os = "linux")]
        assert!(
            !std::path::Path::new(&format!("/proc/{pid}")).exists(),
            "a zombie is still an unreaped process"
        );
        #[cfg(not(target_os = "linux"))]
        let _ = pid;
        assert!(child.lock().unwrap().try_wait().unwrap().is_some());
    }

    #[cfg(target_os = "linux")]
    fn decoder_child_cpu_ms() -> Option<f64> {
        let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
        // Only used by the isolated, single-test benchmark process. Child processes
        // are reaped before sampling, so their consumed CPU is accounted here.
        if unsafe { libc::getrusage(libc::RUSAGE_CHILDREN, usage.as_mut_ptr()) } != 0 {
            return None;
        }
        let usage = unsafe { usage.assume_init() };
        Some(
            (usage.ru_utime.tv_sec + usage.ru_stime.tv_sec) as f64 * 1000.
                + (usage.ru_utime.tv_usec + usage.ru_stime.tv_usec) as f64 / 1000.,
        )
    }
    #[cfg(not(target_os = "linux"))]
    fn decoder_child_cpu_ms() -> Option<f64> {
        None
    }

    /// Local attribution only: whether a 16KiB readable WAV prefix can produce
    /// PCM before the server releases the rest of the body after 300ms.
    #[test]
    #[ignore = "explicit loopback prefetch attribution benchmark"]
    fn paced_reader_startup_attribution() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let wav = pcm_wav(48_000, 2, 2);
        let (release, first_pcm) = std_mpsc::channel();
        let server = thread::spawn(move || {
            let mut stream = accept_loopback(&listener, Duration::from_secs(3)).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut request = Vec::new();
            let mut byte = [0u8; 1];
            while !request.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: audio/wav\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",wav.len()).unwrap();
            stream.write_all(&wav[..16 * 1024]).unwrap();
            stream.flush().unwrap();
            let before_remaining = first_pcm.recv_timeout(Duration::from_millis(300)).is_ok();
            let _ = stream.write_all(&wav[16 * 1024..]);
            before_remaining
        });
        let source = AudioSource {
            input: format!("http://{address}/fixture.wav"),
            ffmpeg: "ffmpeg".into(),
            headers: vec![],
            decoder_hint: None,

            cenc: None,
            transport: Default::default(),
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancelled = cancelled.clone();
        let diagnostics = Arc::new(std::sync::Mutex::new(None));
        let worker_diagnostics = diagnostics.clone();
        let session = Arc::new(DecoderSession::default());
        session.bind(&cancelled);
        let (tx, rx) = std_mpsc::sync_channel(16);
        let started = Instant::now();
        let worker = thread::spawn(move || {
            decode_with_session_and_diagnostics(
                source,
                0.,
                Some(1.),
                48_000,
                2,
                tx,
                Arc::new(AtomicU64::new(0)),
                Arc::new(std::sync::atomic::AtomicU32::new(0)),
                Arc::new(std::sync::atomic::AtomicU32::new(0)),
                Arc::new(AtomicU64::new(f64::NAN.to_bits())),
                Some(worker_diagnostics),
                worker_cancelled,
                session,
            )
        });
        let first = rx
            .recv_timeout(Duration::from_secs(3))
            .expect("bounded first PCM");
        let first_ms = started.elapsed().as_secs_f64() * 1000.;
        let _ = release.send(());
        let count = first.len() + rx.into_iter().map(|block| block.len()).sum::<usize>();
        worker.join().unwrap().unwrap();
        let before_remaining = server.join().unwrap();
        assert!(count >= 48_000 * 2, "one second decoded PCM");
        println!(
            "{}",
            serde_json::json!({"workload":"paced_reader_startup_attribution","initialBodyBytes":16*1024,"bodyReleaseWaitMs":300,"firstPcmBeforeRemainingBody":before_remaining,"firstPcmMs":first_ms,"decodedSamples":count,"decoderDiagnostics":diagnostics.lock().unwrap().clone()})
        );
    }

    /// Decoder benchmark only: excludes resolver, mixer, device and GUI latency.
    #[test]
    #[ignore = "requires BURRATA_SEEK_BENCH_FIXTURE and BURRATA_SEEK_BENCH_OUTPUT"]
    fn seek_decoder_benchmark() {
        let fixture = std::env::var("BURRATA_SEEK_BENCH_FIXTURE").unwrap();
        let output = std::env::var("BURRATA_SEEK_BENCH_OUTPUT").unwrap();
        let duration: f64 = std::env::var("BURRATA_SEEK_BENCH_DURATION")
            .unwrap_or("300".into())
            .parse()
            .unwrap();
        let source = AudioSource {
            input: fixture,
            ffmpeg: "ffmpeg".into(),
            headers: vec![],
            decoder_hint: None,

            cenc: None,
            transport: Default::default(),
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let compare_opus = cfg!(feature = "experimental-opus")
            && std::env::var_os("BURRATA_SEEK_BENCH_COMPARE_OPUS").is_some();
        let retained = Arc::new(DecoderSession::default());
        let mut rows = Vec::new();
        if compare_opus {
            for _ in 0..3 {
                std::env::set_var("BURRATA_FORCE_FFMPEG", "1");
                decode_excerpt(
                    source.clone(),
                    Arc::new(DecoderSession::default()),
                    duration * 0.5,
                    cancel.clone(),
                );
                std::env::remove_var("BURRATA_FORCE_FFMPEG");
                decode_excerpt(
                    source.clone(),
                    retained.clone(),
                    duration * 0.5,
                    cancel.clone(),
                );
            }
        } else {
            std::env::remove_var("BURRATA_FORCE_FFMPEG");
            for _ in 0..3 {
                decode_excerpt(
                    source.clone(),
                    Arc::new(DecoderSession::default()),
                    duration * 0.5,
                    cancel.clone(),
                );
                decode_excerpt(
                    source.clone(),
                    retained.clone(),
                    duration * 0.5,
                    cancel.clone(),
                );
            }
        }
        for iteration in 0..20 {
            for fraction in [0.01, 0.5, 0.95] {
                // Alternate which strategy runs first to reduce order bias.
                let strategies = if compare_opus {
                    if iteration % 2 == 0 {
                        ["ffmpegFresh", "opusRetained"]
                    } else {
                        ["opusRetained", "ffmpegFresh"]
                    }
                } else if iteration % 2 == 0 {
                    ["fresh", "retained"]
                } else {
                    ["retained", "fresh"]
                };
                for strategy in strategies {
                    if compare_opus && strategy == "ffmpegFresh" {
                        std::env::set_var("BURRATA_FORCE_FFMPEG", "1");
                    } else {
                        std::env::remove_var("BURRATA_FORCE_FFMPEG");
                    }
                    let session = if strategy == "retained" {
                        retained.clone()
                    } else if strategy == "opusRetained" {
                        retained.clone()
                    } else {
                        Arc::new(DecoderSession::default())
                    };
                    session.bind(&cancel);
                    let (tx, rx) = std_mpsc::sync_channel(2);
                    let (source, cancel) = (source.clone(), cancel.clone());
                    let child_cpu_before = decoder_child_cpu_ms();
                    let started = Instant::now();
                    let decode = thread::spawn(move || {
                        #[cfg(target_os = "linux")]
                        fn cpu_ms() -> f64 {
                            let mut time = libc::timespec {
                                tv_sec: 0,
                                tv_nsec: 0,
                            };
                            // Thread CPU time excludes waiting for ranges and channel backpressure.
                            assert_eq!(
                                unsafe {
                                    libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time)
                                },
                                0
                            );
                            time.tv_sec as f64 * 1000. + time.tv_nsec as f64 / 1_000_000.
                        }
                        #[cfg(not(target_os = "linux"))]
                        fn cpu_ms() -> f64 {
                            0.
                        }
                        let cpu = cpu_ms();
                        let result = decode_with_session(
                            source,
                            duration * fraction,
                            None,
                            48_000,
                            2,
                            tx,
                            Arc::new(AtomicU64::new(0)),
                            Arc::new(std::sync::atomic::AtomicU32::new(0)),
                            Arc::new(std::sync::atomic::AtomicU32::new(0)),
                            Arc::new(AtomicU64::new(f64::NAN.to_bits())),
                            cancel,
                            session,
                        );
                        (result, cpu_ms() - cpu)
                    });
                    let first = rx
                        .recv_timeout(Duration::from_secs(15))
                        .expect("first decoded PCM");
                    let first_ms = started.elapsed().as_secs_f64() * 1000.;
                    assert!(!first.is_empty() && first.iter().all(|sample| sample.is_finite()));
                    drop(rx);
                    let (result, cpu) = decode.join().unwrap();
                    result.expect("seek decoding");
                    let child_cpu = decoder_child_cpu_ms()
                        .zip(child_cpu_before)
                        .map(|(after, before)| (after - before).max(0.));
                    rows.push(serde_json::json!({"strategy":strategy,"iteration":iteration,"fraction":fraction,
                        "firstPcmMs":first_ms,"decodeThreadCpuMs":cpu,"decoderChildCpuMs":child_cpu,"wallMs":started.elapsed().as_secs_f64()*1000.}));
                }
            }
        }
        std::env::remove_var("BURRATA_FORCE_FFMPEG");
        std::fs::write(output, serde_json::to_vec_pretty(&rows).unwrap()).unwrap();
    }

    #[test]
    fn http_stream_keeps_runtime_alive_while_audio_arrives() {
        let (result, output_samples) = decode_paced_http_wav(false, None);
        result.expect("decode streaming response");
        assert!((output_samples as i64 - 44_100 * 2 * 5).abs() < 441);
    }

    #[test]
    fn a_short_http_body_is_a_playback_failure_even_near_the_expected_duration() {
        let (result, output_samples) = decode_paced_http_wav(true, None);
        assert_eq!(result.unwrap_err(), INCOMPLETE_HTTP_AUDIO);
        assert!(output_samples > 0 && output_samples < 44_100 * 2 * 5);
    }

    #[test]
    fn a_complete_http_body_ending_before_a_chapter_boundary_requires_recovery() {
        let (result, _) = decode_paced_http_wav(false, Some(8.0));
        assert_eq!(result.unwrap_err(), INCOMPLETE_HTTP_AUDIO);
        decode_paced_http_wav(false, Some(4.0)).0.unwrap();
    }

    fn decode_paced_http_wav(truncate_body: bool, end: Option<f64>) -> (Result<(), String>, usize) {
        use std::io::Read;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local server");
        let address = listener.local_addr().unwrap();
        let wav = pcm_wav(48_000, 1, 5);
        let wav_len = wav.len();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept stream client");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            let mut byte = [0u8; 1];
            while !request.ends_with(b"\r\n\r\n") {
                if stream.read_exact(&mut byte).is_err() {
                    return;
                }
                request.push(byte[0]);
            }
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {wav_len}\r\nContent-Type: audio/wav\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            let body = if truncate_body {
                &wav[..wav_len * 3 / 5]
            } else {
                &wav
            };
            for chunk in body.chunks(8 * 1024) {
                if stream.write_all(chunk).is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
        });
        let (tx, rx) = std_mpsc::sync_channel(16);
        let url = format!("http://{address}/audio.wav");
        let decode = thread::spawn(move || {
            decode_to_blocks(
                AudioSource {
                    input: url,
                    ffmpeg: "ffmpeg".into(),
                    headers: Vec::new(),
                    decoder_hint: None,

                    cenc: None,
                    transport: Default::default(),
                },
                0.0,
                end,
                44_100,
                2,
                tx,
                Arc::new(AtomicU64::new(0)),
                Arc::new(std::sync::atomic::AtomicU32::new(0)),
                Arc::new(std::sync::atomic::AtomicU32::new(0)),
                Arc::new(AtomicU64::new(f64::NAN.to_bits())),
                Arc::new(AtomicBool::new(false)),
            )
        });
        let output_samples: usize = rx.into_iter().map(|block| block.len()).sum();
        let result = decode.join().unwrap();
        server.join().unwrap();
        (result, output_samples)
    }
}

#[cfg(test)]
mod seek_queue_tests {
    use super::*;
    #[test]
    fn queued_signal_keeps_both_sweeps_and_stamps_the_first_mixed_frame() {
        use crate::output_delay::{estimate_signal, to_mono_8k, SIGNAL_SECONDS};
        let rate = NonZeroU32::new(44100).unwrap();
        let (mixer, mut render) = rodio::mixer::mixer(NonZeroU16::MIN, rate);
        let music = Player::connect_new(&mixer);
        let onset = Arc::new(std::sync::OnceLock::new());
        let guard = Arc::new(());
        let origin = Instant::now();
        let at = |frames: usize| origin + Duration::from_secs_f64(frames as f64 / 44100.);
        let block = 16384;
        let queue = 3 * block;
        let offset = 4096;
        let echo = 2 * 44100;
        let mut mic = vec![0.; (SIGNAL_SECONDS * 44100.) as usize];
        let mut signal = None;
        for i in 0..offset + 3 * 44100 {
            audible_clock::advance(
                at(i / block * block),
                Some(at(queue) - origin),
                Duration::ZERO,
                44100.,
            );
            if i == offset {
                signal = Some(Calibration::begin(
                    &music,
                    &mixer,
                    rate,
                    Arc::downgrade(&guard),
                    onset.clone(),
                    1.,
                ));
            }
            mic[queue + i + echo] = render.next().unwrap_or(0.);
        }
        let start = (*onset.get().unwrap() - origin).as_secs_f64();
        let first = (start * 44100.).round() as usize;
        // An empty rodio queue first plays out a ~10 ms silent chunk; the stamp must
        // follow the real first frame (the delay below proves it), not the append.
        assert!(
            (queue + offset..queue + offset + 882).contains(&first),
            "{first}"
        );
        let captured = to_mono_8k(&mic[first..], 44100, 1);
        assert!(estimate_signal(&captured[..48000])
            .unwrap_err()
            .contains("too short"));
        assert!((estimate_signal(&captured).unwrap().delay_ms - 2000.).abs() < 2.);
        signal.unwrap().finish(&music, true);
    }

    #[test]
    fn output_delay_holds_decoder_and_restores_transport() {
        for paused in [true, false] {
            let rate = NonZeroU32::new(8000).unwrap();
            let (mixer, mut render) = rodio::mixer::mixer(NonZeroU16::MIN, rate);
            let music = Player::connect_new(&mixer);
            music.set_volume(0.25);
            music.append(rodio::buffer::SamplesBuffer::new(
                NonZeroU16::MIN,
                rate,
                vec![0.5; 64000],
            ));
            for _ in 0..800 {
                render.next();
            }
            if paused {
                music.pause();
            }
            let onset = Arc::new(std::sync::OnceLock::new());
            let guard = Arc::new(());
            let c = Calibration::begin(
                &music,
                &mixer,
                rate,
                Arc::downgrade(&guard),
                onset.clone(),
                1.0,
            );
            for _ in 0..120 {
                render.next();
            }
            let held = music.get_pos();
            let peak = render
                .by_ref()
                .take(24000)
                .fold(0.0_f32, |p, x| p.max(x.abs()));
            assert!(onset.get().is_some() && peak > 0.01 && peak <= 0.021);
            assert_eq!(music.get_pos(), held);
            c.finish(&music, paused);
            for _ in 0..800 {
                render.next();
            }
            assert_eq!(music.is_paused(), paused);
            assert_eq!(music.get_pos() == held, paused);
        }
    }

    #[test]
    fn latest_seek_wins_without_crossing_pause() {
        let (tx, rx) = std_mpsc::channel();
        tx.send(OutputCommand::Seek {
            generation: 2,
            position: 20.,
        })
        .unwrap();
        tx.send(OutputCommand::Pause).unwrap();
        tx.send(OutputCommand::Seek {
            generation: 3,
            position: 30.,
        })
        .unwrap();
        let mut pending = None;
        let result = coalesce_seeks(
            Ok(OutputCommand::Seek {
                generation: 1,
                position: 10.,
            }),
            &rx,
            &mut pending,
        );
        assert!(matches!(
            result,
            Ok(OutputCommand::Seek {
                generation: 2,
                position: 20.
            })
        ));
        assert!(matches!(pending, Some(OutputCommand::Pause)));
        assert!(matches!(
            rx.try_recv(),
            Ok(OutputCommand::Seek { generation: 3, .. })
        ));
    }
}

#[cfg(test)]
#[path = "native_preload_tests.rs"]
mod reliability_tests;

#[cfg(any(test, feature = "test-support"))]
#[path = "native_direct_pcm_experiment.rs"]
pub mod direct_pcm_experiment;

#[cfg(all(test, not(feature = "experimental-opus")))]
#[path = "native_direct_opus_tests.rs"]
mod direct_opus_tests;

#[cfg(test)]
#[path = "opened_format_tests.rs"]
mod opened_format_tests;

/// Diagnostic-only comparison: production preflight + native URL open versus
/// a validated owned StreamDownload handed to the same native decoder. No device.
#[cfg(test)]
mod validation_handoff_diagnostic {
    use super::*;
    use std::io::{Seek, SeekFrom, Write};
    use std::net::TcpListener;

    #[derive(Clone, Copy, Debug)]
    enum Fault {
        None,
        WrongTailRange,
        TruncatedTail,
        CorruptAudio,
        WrongInitialRange,
        WrongInitialLength,
        InitialHtml,
        TruncatedPrefix,
    }

    // The downloader may repair a short response with another range request.
    // Observe the underlying transport, rather than mistaking a completed read
    // for equivalence with preflight's strict single-response validation.
    #[derive(Clone)]
    struct ObservedHttpClient {
        inner: native_http::NativeHttpClient,
        failures: Arc<AtomicU64>,
    }
    struct ObservedHttpResponse {
        inner: native_http::NativeHttpResponse,
        failures: Arc<AtomicU64>,
    }
    impl stream_download::http::Client for ObservedHttpClient {
        type Url = <native_http::NativeHttpClient as stream_download::http::Client>::Url;
        type Headers = <native_http::NativeHttpClient as stream_download::http::Client>::Headers;
        type Response = ObservedHttpResponse;
        type Error = native_http::NativeHttpError;
        fn create() -> Self {
            Self {
                inner: stream_download::http::Client::create(),
                failures: Arc::new(AtomicU64::new(0)),
            }
        }
        async fn get(&self, url: &Self::Url) -> Result<Self::Response, Self::Error> {
            let response = stream_download::http::Client::get(&self.inner, url).await;
            if response.is_err() {
                self.failures.fetch_add(1, Ordering::Relaxed);
            }
            response.map(|inner| ObservedHttpResponse {
                inner,
                failures: self.failures.clone(),
            })
        }
        async fn get_range(
            &self,
            url: &Self::Url,
            start: u64,
            end: Option<u64>,
        ) -> Result<Self::Response, Self::Error> {
            let response =
                stream_download::http::Client::get_range(&self.inner, url, start, end).await;
            if response.is_err() {
                self.failures.fetch_add(1, Ordering::Relaxed);
            }
            response.map(|inner| ObservedHttpResponse {
                inner,
                failures: self.failures.clone(),
            })
        }
    }
    impl stream_download::http::ClientResponse for ObservedHttpResponse {
        type ResponseError = native_http::NativeHttpError;
        type StreamError = native_http::NativeHttpError;
        type Headers =
            <native_http::NativeHttpResponse as stream_download::http::ClientResponse>::Headers;
        fn content_length(&self) -> Option<u64> {
            stream_download::http::ClientResponse::content_length(&self.inner)
        }
        fn content_type(&self) -> Option<&str> {
            stream_download::http::ClientResponse::content_type(&self.inner)
        }
        fn headers(&self) -> Self::Headers {
            stream_download::http::ClientResponse::headers(&self.inner)
        }
        fn into_result(self) -> Result<Self, Self::ResponseError> {
            let Self { inner, failures } = self;
            let result = stream_download::http::ClientResponse::into_result(inner);
            if result.is_err() {
                failures.fetch_add(1, Ordering::Relaxed);
            }
            result.map(|inner| Self { inner, failures })
        }
        fn stream(
            self,
        ) -> Box<
            dyn futures_util::Stream<Item = Result<axum::body::Bytes, Self::StreamError>>
                + Unpin
                + Send
                + Sync,
        > {
            use futures_util::StreamExt;
            let failures = self.failures;
            Box::new(
                stream_download::http::ClientResponse::stream(self.inner).inspect(move |result| {
                    if result.is_err() {
                        failures.fetch_add(1, Ordering::Relaxed);
                    }
                }),
            )
        }
    }

    #[derive(Clone, serde::Serialize)]
    struct Request {
        ranged: bool,
        start: usize,
        end: usize,
        accepted_body_bytes: usize,
    }

    struct Fixture {
        url: String,
        length: usize,
        requests: Arc<std::sync::Mutex<Vec<Request>>>,
        stop: Arc<AtomicBool>,
        worker: Option<JoinHandle<()>>,
    }
    impl Fixture {
        fn start(rtt_ms: u64, fault: Fault) -> Self {
            let mut wav = Vec::new();
            let frames = 48_000usize * 15;
            wav.extend_from_slice(b"RIFF");
            wav.extend_from_slice(&(36 + frames as u32 * 2).to_le_bytes());
            wav.extend_from_slice(b"WAVEfmt ");
            wav.extend_from_slice(&16u32.to_le_bytes());
            wav.extend_from_slice(&1u16.to_le_bytes());
            wav.extend_from_slice(&1u16.to_le_bytes());
            wav.extend_from_slice(&48_000u32.to_le_bytes());
            wav.extend_from_slice(&96_000u32.to_le_bytes());
            wav.extend_from_slice(&2u16.to_le_bytes());
            wav.extend_from_slice(&16u16.to_le_bytes());
            wav.extend_from_slice(b"data");
            wav.extend_from_slice(&(frames as u32 * 2).to_le_bytes());
            for frame in 0..frames {
                wav.extend_from_slice(&(((frame % 97) as i16 - 48) * 300).to_le_bytes());
            }
            if matches!(fault, Fault::CorruptAudio) {
                wav[..64].fill(b'X');
            }
            let bytes = Arc::new(wav);
            let length = bytes.len();
            assert!(
                length > 1024 * 1024,
                "must exercise production tail preflight"
            );
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/fixture.wav", listener.local_addr().unwrap());
            listener.set_nonblocking(true).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
            let (worker_stop, worker_requests) = (stop.clone(), requests.clone());
            let worker = thread::spawn(move || {
                let mut clients = Vec::new();
                while !worker_stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut socket, _)) => {
                            let (bytes, stop, requests) =
                                (bytes.clone(), worker_stop.clone(), worker_requests.clone());
                            clients.push(thread::spawn(move || {
                                // The listener is polled in nonblocking mode; normalize each
                                // accepted socket before the fixture performs blocking reads.
                                socket
                                    .set_nonblocking(false)
                                    .expect(
                                        "configure accepted diagnostic fixture socket as blocking",
                                    );
                                let _ = socket.set_read_timeout(Some(Duration::from_secs(2)));
                                let _ = socket.set_write_timeout(Some(Duration::from_secs(2)));
                                let mut header = Vec::new(); let mut byte = [0];
                                while !header.ends_with(b"\r\n\r\n") && header.len() < 16_384 {
                                    if socket.read_exact(&mut byte).is_err() { return; } header.push(byte[0]);
                                }
                                let header = String::from_utf8_lossy(&header).to_ascii_lowercase();
                                let range = header.lines().find_map(|line| line.strip_prefix("range: bytes="));
                                let (start, end) = range.and_then(|range| range.split_once('-')).map(|(start,end)| {
                                    (start.parse::<usize>().unwrap(), if end.is_empty() { bytes.len()-1 } else { end.parse::<usize>().unwrap().min(bytes.len()-1) })
                                }).unwrap_or((0,bytes.len()-1));
                                if start >= bytes.len() || end < start { return; }
                                let index = { let mut rows = requests.lock().unwrap(); let index = rows.len(); rows.push(Request {ranged:range.is_some(),start,end,accepted_body_bytes:0}); index };
                                thread::sleep(Duration::from_millis(rtt_ms));
                                let status = if range.is_some() { "206 Partial Content" } else { "200 OK" };
                                let is_tail = start >= bytes.len()-1024;
                                let declared_length = end-start+1 + usize::from(range.is_none() && matches!(fault, Fault::WrongInitialLength));
                                let mime = if range.is_none() && matches!(fault, Fault::InitialHtml) { "text/html" } else { "audio/wav" };
                                if write!(socket,"HTTP/1.1 {status}\r\nContent-Length: {declared_length}\r\nContent-Type: {mime}\r\nAccept-Ranges: bytes\r\nETag: \"fixture-stable\"\r\nConnection: close\r\n").is_err(){return;}
                                if range.is_none() && matches!(fault, Fault::WrongInitialRange) {
                                    if write!(socket,"Content-Range: bytes 1-{end}/{}\r\n",bytes.len()).is_err(){return;}
                                }
                                if range.is_some() {
                                    let reported_start = if is_tail && matches!(fault,Fault::WrongTailRange) { start+1 } else { start };
                                    if write!(socket,"Content-Range: bytes {reported_start}-{end}/{}\r\n",bytes.len()).is_err(){return;}
                                }
                                if socket.write_all(b"\r\n").is_err(){return;}
                                let actual_end = if (is_tail && matches!(fault,Fault::TruncatedTail)) || (start == 0 && matches!(fault,Fault::TruncatedPrefix)) { start+255 } else { end };
                                for chunk in bytes[start..=actual_end].chunks(8192) {
                                    if stop.load(Ordering::Relaxed) { break; }
                                    if socket.write_all(chunk).is_err() { break; }
                                    requests.lock().unwrap()[index].accepted_body_bytes += chunk.len();
                                    // Keep the tail outside the initial 32KiB buffered prefix.
                                    thread::sleep(Duration::from_millis(2));
                                }
                            }));
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(1))
                        }
                        Err(error) => panic!("fixture accept: {error}"),
                    }
                }
                for client in clients {
                    client.join().unwrap();
                }
            });
            Self {
                url,
                length,
                requests,
                stop,
                worker: Some(worker),
            }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(worker) = self.worker.take() {
                worker.join().unwrap();
            }
        }
    }

    struct DeadlineStop {
        done: Arc<AtomicBool>,
        worker: Option<JoinHandle<()>>,
    }
    impl DeadlineStop {
        fn start(cancel: Arc<AtomicBool>) -> Self {
            let done = Arc::new(AtomicBool::new(false));
            let observed = done.clone();
            let worker = thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(6);
                while !observed.load(Ordering::Relaxed) && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(5));
                }
                if !observed.load(Ordering::Relaxed) {
                    cancel.store(true, Ordering::Relaxed);
                }
            });
            Self {
                done,
                worker: Some(worker),
            }
        }
    }
    impl Drop for DeadlineStop {
        fn drop(&mut self) {
            self.done.store(true, Ordering::Relaxed);
            if let Some(worker) = self.worker.take() {
                worker.join().unwrap();
            }
        }
    }

    fn arm(
        fixture: &Fixture,
        handoff: bool,
        enforce_response_errors: bool,
    ) -> (serde_json::Value, Vec<f32>) {
        arm_with_hybrid(fixture, handoff, enforce_response_errors, false)
    }

    fn arm_with_hybrid(
        fixture: &Fixture,
        handoff: bool,
        enforce_response_errors: bool,
        hybrid: bool,
    ) -> (serde_json::Value, Vec<f32>) {
        let session = Arc::new(DecoderSession::default());
        let cancelled = Arc::new(AtomicBool::new(false));
        session.bind(&cancelled);
        session.set_startup_deadline(Some(Instant::now() + Duration::from_secs(5)));
        let _deadline_stop = DeadlineStop::start(cancelled.clone());
        let (tx, rx) = std_mpsc::sync_channel(8);
        let diagnostics = Arc::new(std::sync::Mutex::new(None));
        let source = AudioSource {
            input: fixture.url.clone(),
            ffmpeg: "diagnostic-ffmpeg-unavailable".into(),
            headers: vec![],
            decoder_hint: None,

            cenc: None,
            transport: Default::default(),
        };
        let (url, length) = (fixture.url.clone(), fixture.length as u64);
        let (worker_session, worker_cancel, worker_diagnostics) =
            (session.clone(), cancelled.clone(), diagnostics.clone());
        let validation_http_failures = Arc::new(AtomicU64::new(0));
        let observed_failures = validation_http_failures.clone();
        let started = Instant::now();
        let worker = thread::spawn(move || -> Result<serde_json::Value, String> {
            let runtime = network_runtime()?;
            let validation_started = Instant::now();
            let mut owned_reader_setup_ms = None;
            let mut owned_decoder_setup_ms = None;
            if handoff {
                use stream_download::{
                    http::HttpStream,
                    storage::{adaptive::AdaptiveStorageProvider, temp::TempStorageProvider},
                    Settings, StreamDownload,
                };
                let setup_started = Instant::now();
                let faults = worker_session.storage_faults.clone();
                let transport_failures = observed_failures.clone();
                let mut reader = await_remote_reader_setup(
                    runtime,
                    worker_cancel.clone(),
                    worker_session.startup_deadline(),
                    async move {
                        let tail_url = url.clone();
                        let reader_setup = async move {
                            let client = stream_download::http::reqwest::Client::builder()
                                .no_proxy()
                                .connect_timeout(Duration::from_secs(2))
                                .build()
                                .map_err(|e| e.to_string())?;
                            let stream = HttpStream::new(
                                ObservedHttpClient {
                                    inner: native_http::NativeHttpClient::new(client),
                                    failures: transport_failures,
                                },
                                url.parse().map_err(|e: url::ParseError| e.to_string())?,
                            )
                            .await
                            .map_err(|e| e.to_string())?;
                            if stream.content_type().as_ref().is_none_or(|mime| {
                                format!("{}/{}", mime.r#type, mime.subtype) != "audio/wav"
                            }) {
                                return Err("fixture MIME mismatch".into());
                            }
                            StreamDownload::from_stream(
                                stream,
                                AdaptiveStorageProvider::new(
                                    storage_fault::Observed {
                                        inner: TempStorageProvider::with_tempfile_builder(|| {
                                            stream_download::storage::temp::tempfile::Builder::new()
                                                .tempfile()
                                        }),
                                        faults,
                                    },
                                    std::num::NonZeroUsize::new(2 * 1024 * 1024).unwrap(),
                                ),
                                Settings::default().prefetch_bytes(32 * 1024),
                            )
                            .await
                            .map_err(|e| e.to_string())
                        };
                        if hybrid {
                            let tail_probe = async move {
                                let client = reqwest::Client::builder()
                                    .no_proxy()
                                    .redirect(reqwest::redirect::Policy::none())
                                    .timeout(Duration::from_secs(4))
                                    .build()
                                    .map_err(|e| e.to_string())?;
                                let (_stop, mut cancel) = tokio::sync::watch::channel(false);
                                burrata_providers::acquisition::diagnostic_verify_preview_audio_tail(
                                    &client,
                                    &tail_url
                                        .parse()
                                        .map_err(|e: url::ParseError| e.to_string())?,
                                    length,
                                    &mut cancel,
                                )
                                .await
                            };
                            let (reader, ()) = tokio::try_join!(reader_setup, tail_probe)?;
                            Ok::<_, String>(reader)
                        } else {
                            reader_setup.await
                        }
                    },
                )?;
                owned_reader_setup_ms = Some(setup_started.elapsed().as_secs_f64() * 1000.);
                if reader.content_length() != Some(length) {
                    return Err("fixture length mismatch".into());
                }
                let token = reader.cancellation_token();
                let abort = token.clone();
                register_download_cancellation(
                    runtime,
                    &worker_session,
                    move || abort.cancel(),
                    move || token.is_cancelled(),
                );
                let decoder_started;
                let decoder = if hybrid {
                    // Retain the actual initial response prefix and rewind inside
                    // this same buffer; never seek the downloader to the tail.
                    let mut retained = BufReader::with_capacity(
                        32 * 1024,
                        Box::new(reader) as Box<dyn ReadSeekSend>,
                    );
                    let mut head = [0u8; 1024];
                    retained
                        .read_exact(&mut head)
                        .map_err(|e| format!("hybrid prefix read: {e}"))?;
                    retained
                        .seek_relative(-1024)
                        .map_err(|e| format!("hybrid cached prefix rewind: {e}"))?;
                    if enforce_response_errors && observed_failures.load(Ordering::Relaxed) > 0 {
                        return Err("Hybrid initial response failed before handoff".into());
                    }
                    decoder_started = Instant::now();
                    build_native_decoder(retained, Some(length))?
                } else {
                    let mut head = [0u8; 1024];
                    reader
                        .read_exact(&mut head)
                        .map_err(|e| format!("owned head read: {e}"))?;
                    reader
                        .seek(SeekFrom::Start(length - 1024))
                        .map_err(|e| format!("owned tail seek: {e}"))?;
                    let mut tail = [0u8; 1024];
                    reader
                        .read_exact(&mut tail)
                        .map_err(|e| format!("owned tail read: {e}"))?;
                    reader
                        .seek(SeekFrom::Start(0))
                        .map_err(|e| format!("owned rewind: {e}"))?;
                    if enforce_response_errors && observed_failures.load(Ordering::Relaxed) > 0 {
                        return Err(
                            "Owned validation observed a rejected HTTP response before handoff"
                                .into(),
                        );
                    }
                    decoder_started = Instant::now();
                    build_native_decoder(
                        BufReader::new(Box::new(reader) as Box<dyn ReadSeekSend>),
                        Some(length),
                    )?
                };
                owned_decoder_setup_ms = Some(decoder_started.elapsed().as_secs_f64() * 1000.);
                *worker_session.decoder.lock().unwrap() = Some(decoder);
            } else {
                let (_stop, mut cancel) = tokio::sync::watch::channel(false);
                runtime.block_on(async {
                    let client = reqwest::Client::builder()
                        .no_proxy()
                        .redirect(reqwest::redirect::Policy::none())
                        .timeout(Duration::from_secs(4))
                        .build()
                        .map_err(|e| e.to_string())?;
                    burrata_providers::acquisition::diagnostic_verify_preview_audio_access(
                        &client,
                        &url.parse().map_err(|e: url::ParseError| e.to_string())?,
                        length,
                        &mut cancel,
                    )
                    .await
                })?;
            }
            let validation_ms = validation_started.elapsed().as_secs_f64() * 1000.;
            decode_with_session_and_diagnostics(
                source,
                0.,
                Some(0.25),
                48_000,
                1,
                tx,
                Arc::new(AtomicU64::new(0)),
                Arc::new(std::sync::atomic::AtomicU32::new(0)),
                Arc::new(std::sync::atomic::AtomicU32::new(0)),
                Arc::new(AtomicU64::new(f64::NAN.to_bits())),
                Some(worker_diagnostics),
                worker_cancel,
                worker_session,
            )?;
            Ok(
                serde_json::json!({"validationAndPreparationMs":validation_ms,"ownedReaderSetupMs":owned_reader_setup_ms,"ownedDecoderSetupMs":owned_decoder_setup_ms}),
            )
        });
        let mut pcm = Vec::new();
        let mut first_pcm_ms = None;
        while let Ok(block) = rx.recv_timeout(Duration::from_secs(7)) {
            if !block.is_empty() && first_pcm_ms.is_none() {
                first_pcm_ms = Some(started.elapsed().as_secs_f64() * 1000.);
            }
            pcm.extend(block);
        }
        cancelled.store(true, Ordering::Relaxed);
        let result = worker.join().unwrap();
        let mut report = serde_json::json!({"arm":if hybrid{"owned_prefix_parallel_strict_tail"}else if handoff{"owned_validated_reader_handoff"}else{"separate_preflight_then_production_decode"},"ok":result.is_ok(),"firstPcmMs":first_pcm_ms,"pcmSamples":pcm.len(),"decoder":diagnostics.lock().unwrap().clone()});
        match result {
            Ok(stages) => report["stages"] = stages,
            Err(error) => {
                report["failure"] =
                    serde_json::json!(crate::failure_text::safe_failure_text(&error, 250))
            }
        }
        report["validationObservedHttpFailures"] =
            serde_json::json!(validation_http_failures.load(Ordering::Relaxed));
        report["enforceValidationResponseErrors"] = serde_json::json!(enforce_response_errors);
        let rows = fixture.requests.lock().unwrap().clone();
        let requested_bytes: usize = rows.iter().map(|row| row.end - row.start + 1).sum();
        let mut ranges: Vec<_> = rows.iter().map(|row| (row.start, row.end)).collect();
        ranges.sort_unstable();
        let mut union = 0;
        let mut covered: Option<(usize, usize)> = None;
        for (start, end) in ranges {
            match covered {
                Some((old_start, old_end)) if start <= old_end + 1 => {
                    covered = Some((old_start, old_end.max(end)))
                }
                Some((old_start, old_end)) => {
                    union += old_end - old_start + 1;
                    covered = Some((start, end));
                }
                None => covered = Some((start, end)),
            }
        }
        if let Some((start, end)) = covered {
            union += end - start + 1;
        }
        report["requestCount"] = serde_json::json!(rows.len());
        report["initialByteRequests"] =
            serde_json::json!(rows.iter().filter(|row| row.start == 0).count());
        report["tailRequests"] = serde_json::json!(rows
            .iter()
            .filter(|row| row.start >= fixture.length - 1024)
            .count());
        report["duplicateRequestedBytes"] = serde_json::json!(requested_bytes - union);
        report["requests"] = serde_json::json!(rows);
        (report, pcm)
    }

    fn snapshot(
        trials: &[serde_json::Value],
        safeguards: &[serde_json::Value],
        unguarded: &Option<serde_json::Value>,
        completed: bool,
    ) -> serde_json::Value {
        let report = serde_json::json!({"schemaVersion":2,"completed":completed,"scope":"diagnostic-only local WAV fixtures; production access probe/native decoder baseline versus test-owned reader handoff; no device, queue, live source, credentials, or production change","limitations":["WAV has no trailing container metadata dependency","owned validation performs head/tail seeks sequentially while preflight probes are parallel","owned decoder cache seeding omits native reader counters; compare outer timings and server request accounting","requested byte overlap is distinct from bytes actually received","three trials per simulated RTT are diagnostic, not a release performance claim","response-error rejection is a test-only baseline-equivalence guard, not a production network retry policy"],"trials":trials,"unguardedTruncatedTailControl":unguarded,"safeguards":safeguards});
        if let Some(path) = std::env::var_os("BURRATA_VALIDATION_HANDOFF_REPORT") {
            std::fs::write(path, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
        }
        report
    }

    fn hybrid_snapshot(
        trials: &[serde_json::Value],
        safeguards: &[serde_json::Value],
        completed: bool,
    ) {
        let report = serde_json::json!({
            "schemaVersion":1, "completed":completed,
            "scope":"cfg(test) only; owned initial native reader with retained 1024-byte prefix and independent production strict bounded tail probe in parallel; no production change",
            "limitations":[
                "Initial response uses native complete-resource 200/206 validation, expected total and audio MIME, not a synthetic bounded-206 head response",
                "Exactly 1024 prefix bytes are retained and rewound in the same BufReader; later complete-body errors remain native transport errors",
                "Strict tail uses unchanged production bounded range/length/body checks",
                "Local 15-second PCM WAV, no trailing container metadata dependency, no audio device or live source",
                "Server accepted bytes are successful server writes, not client-received or first-PCM byte counts",
                "Three trials per simulated RTT are diagnostic only"
            ], "trials":trials, "safeguards":safeguards
        });
        if let Some(path) = std::env::var_os("BURRATA_HYBRID_HANDOFF_REPORT") {
            std::fs::write(path, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
        }
    }

    #[test]
    #[ignore = "diagnostic-only hybrid retained-prefix/strict-tail comparison; run explicitly"]
    fn compare_preflight_same_reader_and_hybrid_handoff() {
        let mut trials = Vec::new();
        let mut safeguards = Vec::new();
        hybrid_snapshot(&trials, &safeguards, false);
        for rtt_ms in [0, 40, 100] {
            for trial in 0..3 {
                let mut reference = None;
                // Rotate arm order to avoid giving one strategy a fixed order.
                for offset in 0..3 {
                    let mode = (trial + offset) % 3;
                    let fixture = Fixture::start(rtt_ms, Fault::None);
                    let (mut report, pcm) = arm_with_hybrid(&fixture, mode != 0, true, mode == 2);
                    report["simulatedHandshakeRttMs"] = serde_json::json!(rtt_ms);
                    report["trial"] = serde_json::json!(trial);
                    trials.push(report.clone());
                    hybrid_snapshot(&trials, &safeguards, false);
                    assert_eq!(report["ok"], true, "{report}");
                    assert_eq!(pcm.len(), 12_000, "{report}");
                    if let Some(reference) = reference.as_ref() {
                        assert_eq!(&pcm, reference);
                    } else {
                        reference = Some(pcm);
                    }
                    if mode == 2 {
                        assert_eq!(
                            report["requestCount"], 2,
                            "hybrid must avoid gap/reopen: {report}"
                        );
                        assert_eq!(report["initialByteRequests"], 1, "{report}");
                        assert_eq!(report["tailRequests"], 1, "{report}");
                    }
                }
            }
        }
        for fault in [
            Fault::WrongTailRange,
            Fault::TruncatedTail,
            Fault::CorruptAudio,
            Fault::WrongInitialRange,
            Fault::WrongInitialLength,
            Fault::InitialHtml,
            Fault::TruncatedPrefix,
        ] {
            for hybrid in [false, true] {
                let fixture = Fixture::start(10, fault);
                let (mut report, pcm) = arm_with_hybrid(&fixture, hybrid, true, hybrid);
                report["fault"] = serde_json::json!(format!("{fault:?}"));
                // Initial-full-response-only faults do not affect baseline's
                // earlier bounded head response. Record that independent reopen
                // honestly; require every hybrid fault to fail before PCM.
                let required_rejection = hybrid
                    || !matches!(
                        fault,
                        Fault::WrongInitialRange | Fault::WrongInitialLength | Fault::InitialHtml
                    );
                report["requiredRejectionBeforePcm"] = serde_json::json!(required_rejection);
                safeguards.push(report.clone());
                hybrid_snapshot(&trials, &safeguards, false);
                if required_rejection {
                    assert_eq!(report["ok"], false, "fault must fail before PCM: {report}");
                    assert!(pcm.is_empty(), "fault produced PCM: {report}");
                }
            }
        }
        hybrid_snapshot(&trials, &safeguards, true);
    }

    #[test]
    #[ignore = "diagnostic-only local HTTP preflight/owned-reader comparison; run explicitly"]
    fn compare_preflight_and_owned_validated_reader_handoff() {
        let mut trials = Vec::new();
        let mut safeguards = Vec::new();
        let mut unguarded = None;
        snapshot(&trials, &safeguards, &unguarded, false);
        for rtt_ms in [0, 40, 100] {
            for trial in 0..3 {
                let order = if trial % 2 == 0 {
                    [false, true]
                } else {
                    [true, false]
                };
                let mut pcm_reference = None;
                for handoff in order {
                    let fixture = Fixture::start(rtt_ms, Fault::None);
                    let (mut report, pcm) = arm(&fixture, handoff, true);
                    report["simulatedHandshakeRttMs"] = serde_json::json!(rtt_ms);
                    report["trial"] = serde_json::json!(trial);
                    report["reopenedByteZero"] =
                        serde_json::json!(report["initialByteRequests"].as_u64().unwrap() > 1);
                    trials.push(report.clone());
                    snapshot(&trials, &safeguards, &unguarded, false);
                    assert_eq!(report["ok"], true, "{report}");
                    assert!(!pcm.is_empty());
                    if let Some(reference) = pcm_reference.as_ref() {
                        assert_eq!(&pcm, reference, "arms must decode identical PCM");
                    } else {
                        pcm_reference = Some(pcm);
                    }
                    assert!(
                        report["tailRequests"].as_u64().unwrap() >= 1,
                        "tail validation must remain exercised"
                    );
                }
            }
        }
        {
            let fixture = Fixture::start(10, Fault::TruncatedTail);
            let (mut report, pcm) = arm(&fixture, true, false);
            report["fault"] = serde_json::json!("TruncatedTail");
            unguarded = Some(report.clone());
            snapshot(&trials, &safeguards, &unguarded, false);
            assert_eq!(
                report["ok"], true,
                "unguarded control must reproduce repaired response: {report}"
            );
            assert!(!pcm.is_empty());
            assert!(report["validationObservedHttpFailures"].as_u64().unwrap() > 0);
        }
        for fault in [
            Fault::WrongTailRange,
            Fault::TruncatedTail,
            Fault::CorruptAudio,
        ] {
            for handoff in [false, true] {
                let fixture = Fixture::start(10, fault);
                let (mut report, pcm) = arm(&fixture, handoff, true);
                report["fault"] = serde_json::json!(format!("{fault:?}"));
                safeguards.push(report.clone());
                snapshot(&trials, &safeguards, &unguarded, false);
                assert_eq!(
                    report["ok"], false,
                    "invalid fixture must not qualify: {report}"
                );
                assert!(pcm.is_empty(), "invalid fixture must not produce first PCM");
            }
        }
        let report = snapshot(&trials, &safeguards, &unguarded, true);
        eprintln!("{}", serde_json::to_string(&report).unwrap());
    }
}

#[cfg(test)]
mod android_tls_roots_tests {
    use super::pem_roots;

    #[test]
    fn an_unreadable_or_empty_ca_bundle_trusts_nothing() {
        assert!(pem_roots(b"").is_empty());
        assert!(pem_roots(b"not a pem file").is_empty());
        assert!(
            pem_roots(b"-----BEGIN CERTIFICATE-----\n!!!\n-----END CERTIFICATE-----\n").is_empty()
        );
    }
}

#[test]
fn stream_ahead_server_leases_require_finite_media_and_no_open_reader() {
    for (provider, mime, demuxer) in [
        ("jellyfin", "audio/mp4", "mov"),
        ("subsonic", "audio/webm; codecs=opus", "matroska"),
        ("jellyfin", "audio/opus", "ogg"),
    ] {
        let mut source = AudioSource {
            input: format!("http://127.0.0.1:1234/{provider}-audio/{}", "a".repeat(32)),
            headers: vec![],
            ffmpeg: "ffmpeg".into(),
            cenc: None,
            decoder_hint: Some(AudioSourceDecoderHint {
                mime_type: Some(mime.into()),
                codec: None,
                duration_seconds: Some(42.),
                content_length: Some(5000),
                has_video: false,
                decode_policy: AudioSourceDecodePolicy::Automatic,
                decoder_fingerprint: None,
            }),
            transport: Default::default(),
        };
        assert_eq!(server_demuxer(&source), Some(demuxer));
        let session = DecoderSession::default();
        assert!(can_read_ffmpeg_ahead(&source, &session));
        session
            .stream_stats
            .network_reader
            .store(true, Ordering::Relaxed);
        assert!(!can_read_ffmpeg_ahead(&source, &session));
        source.decoder_hint.as_mut().unwrap().content_length = None;
        assert!(server_demuxer(&source).is_none());
    }
}
