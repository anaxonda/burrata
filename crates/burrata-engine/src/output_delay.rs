//! Output delay: how long after the engine's reported playback position the
//! sound actually reaches the listener's ears (AirPlay, Bluetooth, large
//! device buffers). One value per output device, used by everything visual
//! that follows audio (lyrics highlight, beat effects, waveform, party screen).
//!
//! Three sources are combined: the audio system's report (`system_delay`),
//! an exact measurement with the microphone (`estimate_delay` over mic audio
//! and the PCM the engine sent) and the owner's manual fine adjustment.
//! Effective = (measured ?? system) + manual. The microphone is only opened
//! while a measurement runs and nothing it hears is stored or sent.

use serde_json::{json, Map, Value};
use std::time::{Duration, Instant};

/// Correlation sample rate. Speech/music energy that survives a speaker and
/// a room is well below 4 kHz, and 8 kHz keeps the FFT small.
pub const CORRELATION_RATE: u32 = 8_000;
/// Longest delay searched.
pub const MAX_DELAY_SECONDS: f64 = 4.0;
/// Microphone recording length of one measurement.
pub const MEASURE_SECONDS: f64 = 8.0;
/// Reference PCM needed: the recording plus the search window.
pub const REFERENCE_SECONDS: f64 = MEASURE_SECONDS + MAX_DELAY_SECONDS;
/// Smallest (peak - mean) / stddev of the correlation that counts as a match.
pub const MIN_CONFIDENCE: f64 = 7.0;
/// Microphone tail left out of a music measurement, so the reference (which
/// runs ahead of the clock by up to one device buffer) still reaches past it.
const MUSIC_MIC_TRIM_SECONDS: f64 = 1.0;
// Three seconds of sweeps plus the full search window AFTER presentation.
// Allow 1.15 s of client queue, one 16k period to join the mixer and
// another period for the first input callback and worker scheduling.
pub(crate) const SIGNAL_SECONDS: f64 = 3.0 + MAX_DELAY_SECONDS + 2.5;
const SIGNAL_TOO_SHORT: &str = "Recording too short after test signal onset — try again";
/// Test-signal rounds at most; two of them must agree.
const SIGNAL_ROUNDS: usize = 3;
const AGREEMENT_MS: f64 = 30.0;
/// How far below the compensated buffer a raw delay may still be real.
const FLOOR_TOLERANCE_MS: f64 = 100.0;
const INCONSISTENT_MESSAGE: &str = "Inconsistent delays — keep the microphone still and try again";
pub const MANUAL_LIMIT_MS: i64 = 2000;
pub const WEAK_MESSAGE: &str = "Too quiet or too noisy — try again";

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DelayEstimate {
    pub delay_ms: f64,
    pub confidence: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DelayError {
    Silent,
    Weak { confidence: f64 },
    Ambiguous,
    TooShort,
}

impl DelayError {
    pub fn message(&self) -> String {
        match self {
            DelayError::Silent | DelayError::Weak { .. } => WEAK_MESSAGE.into(),
            DelayError::Ambiguous => {
                "The music repeats too exactly to tell the delay — try another song".into()
            }
            DelayError::TooShort => "Play music for at least ten seconds first".into(),
        }
    }
}

// ---------------------------------------------------------------- DSP

/// Interleaved PCM to mono at `CORRELATION_RATE` (box-filter decimation).
pub fn to_mono_8k(samples: &[f32], rate: u32, channels: u16) -> Vec<f32> {
    let channels = usize::from(channels.max(1));
    let frames = samples.len() / channels;
    if rate == 0 || frames == 0 {
        return Vec::new();
    }
    let ratio = f64::from(rate) / f64::from(CORRELATION_RATE);
    let out_len = (frames as f64 / ratio).floor() as usize;
    let mono = |i: usize| -> f32 {
        samples[i * channels..i * channels + channels]
            .iter()
            .sum::<f32>()
            / channels as f32
    };
    let mut out = Vec::with_capacity(out_len);
    for n in 0..out_len {
        let start = n as f64 * ratio;
        let end = ((n + 1) as f64 * ratio).min(frames as f64);
        let (a, b) = (start.floor() as usize, end.ceil() as usize);
        let mut sum = 0.0f64;
        let mut weight = 0.0f64;
        for i in a..b.min(frames) {
            let w = (end.min(i as f64 + 1.0) - start.max(i as f64)).max(0.0);
            sum += f64::from(mono(i)) * w;
            weight += w;
        }
        out.push(if weight > 0.0 {
            (sum / weight) as f32
        } else {
            0.0
        });
    }
    out
}

fn fft(re: &mut [f64], im: &mut [f64], inverse: bool) {
    let n = re.len();
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let angle = 2.0 * std::f64::consts::PI / len as f64 * if inverse { 1.0 } else { -1.0 };
        let (wr, wi) = (angle.cos(), angle.sin());
        for start in (0..n).step_by(len) {
            let (mut cr, mut ci) = (1.0f64, 0.0f64);
            for k in 0..len / 2 {
                let (a, b) = (start + k, start + k + len / 2);
                let (tr, ti) = (re[b] * cr - im[b] * ci, re[b] * ci + im[b] * cr);
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
                let next = cr * wr - ci * wi;
                ci = cr * wi + ci * wr;
                cr = next;
            }
        }
        len <<= 1;
    }
    if inverse {
        let scale = 1.0 / n as f64;
        for v in re.iter_mut().chain(im.iter_mut()) {
            *v *= scale;
        }
    }
}

/// RMS level of mono samples.
pub fn level(x: &[f32]) -> f64 {
    rms(x)
}

fn rms(x: &[f32]) -> f64 {
    if x.is_empty() {
        return 0.0;
    }
    (x.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / x.len() as f64).sqrt()
}

/// Delay of `mic` behind `reference`, both mono at `CORRELATION_RATE`, where
/// the last sample of each was taken at the same moment and the microphone
/// recording is shorter than the reference. GCC-PHAT over 150–3400 Hz.
pub fn estimate_delay(reference: &[f32], mic: &[f32]) -> Result<DelayEstimate, DelayError> {
    let fs = f64::from(CORRELATION_RATE);
    let (r, m) = (reference.len(), mic.len());
    if m < (fs * 4.0) as usize || r <= m {
        return Err(DelayError::TooShort);
    }
    if rms(reference) < 1e-4 || rms(mic) < 1e-5 {
        return Err(DelayError::Silent);
    }
    // Each window ends at the corresponding point in the longer tap.
    let history = r - m;
    let mut votes = Vec::new();
    for i in 0..4 {
        let start = i * m / 4;
        let end = (i + 1) * m / 4;
        if let Ok(v) = correlate(&reference[start..history + end], &mic[start..end], false) {
            votes.push(v);
        }
    }
    if votes.len() < 3 {
        return Err(DelayError::Weak { confidence: 0.0 });
    }
    votes.sort_by(|a, b| a.delay_ms.total_cmp(&b.delay_ms));
    for group in votes.windows(3) {
        if group[2].delay_ms - group[0].delay_ms <= 20.0 {
            if votes.len() == 4 && votes[3].delay_ms - votes[0].delay_ms <= 20.0 {
                return Ok(DelayEstimate {
                    delay_ms: (votes[1].delay_ms + votes[2].delay_ms) / 2.0,
                    confidence: votes[1].confidence.min(votes[2].confidence),
                });
            }
            return Ok(group[1]);
        }
    }
    Err(DelayError::Ambiguous)
}

// Opposite sweep directions distinguish the two repetitions even when the
// search range spans both. A 60 ms cosine taper avoids clicks at each end.
pub fn calibration_signal(rate: u32) -> Vec<f32> {
    let n = rate as usize * 3 / 2;
    (0..2 * n)
        .map(|i| {
            let t = (i % n) as f64 / rate as f64;
            let edge = (t.min(1.5 - t) / 0.06).min(1.0);
            let cycles = if i < n {
                350.0 * t + 700.0 * t * t
            } else {
                2450.0 * t - 700.0 * t * t
            };
            (0.04
                * (1.0 - (std::f64::consts::PI * edge).cos())
                * (std::f64::consts::TAU * cycles).sin()) as f32
        })
        .collect()
}

pub fn estimate_signal(mic: &[f32]) -> Result<DelayEstimate, String> {
    let signal = calibration_signal(CORRELATION_RATE);
    let n = signal.len() / 2;
    let width = n + (MAX_DELAY_SECONDS * CORRELATION_RATE as f64) as usize;
    if mic.len() < n + width {
        return Err(SIGNAL_TOO_SHORT.into());
    }
    if rms(mic) < 1e-5 {
        return Err("No test signal heard — check the microphone and volume".into());
    }
    let measure = |i| {
        correlate(&mic[i..i + width], &signal[i..i + n], true)
            .map_err(|_| "Too noisy to hear the test signal — try again".to_owned())
    };
    let a = measure(0)?;
    let b = measure(n)?;
    if (a.delay_ms - b.delay_ms).abs() > 20.0 {
        return Err(INCONSISTENT_MESSAGE.into());
    }
    Ok(DelayEstimate {
        delay_ms: (a.delay_ms + b.delay_ms) / 2.0,
        confidence: a.confidence.min(b.confidence),
    })
}

/// Delay of a microphone recording that began at `mic_origin` behind the
/// mixer's PCM, whose final sample is due at `pcm_end`.
fn estimate_music(
    pcm: &[f32],
    rate: u32,
    channels: u16,
    pcm_end: Instant,
    mic: &[f32],
    mic_rate: u32,
    mic_origin: Instant,
) -> Result<DelayEstimate, String> {
    let fs = f64::from(CORRELATION_RATE);
    let reference = to_mono_8k(pcm, rate, channels);
    let mic = to_mono_8k(mic, mic_rate, 1);
    let kept = mic
        .len()
        .saturating_sub((MUSIC_MIC_TRIM_SECONDS * fs) as usize);
    let mic_end = mic_origin + Duration::from_secs_f64(kept as f64 / fs);
    // Samples of the reference due after the microphone stopped.
    let ahead = (pcm_end.saturating_duration_since(mic_end).as_secs_f64() * fs).round() as usize;
    let behind = (mic_end.saturating_duration_since(pcm_end).as_secs_f64() * fs).round() as usize;
    // The trim plus three queued 16k periods can exceed two seconds.
    if ahead as f64 > 3.0 * fs || behind >= kept {
        return Err("Playback changed during the measurement — try again".into());
    }
    estimate_delay(
        &reference[..reference.len().saturating_sub(ahead)],
        &mic[..kept - behind],
    )
    .map_err(|e| e.message())
}

/// Less than the engine already subtracts cannot be a real delay. A wired
/// speaker's near-zero stays valid: its raw delay is about the buffer itself.
fn plausible(estimate: &DelayEstimate, compensated_ms: f64) -> bool {
    estimate.delay_ms >= compensated_ms - FLOOR_TOLERANCE_MS
}

/// What the test-signal rounds so far say. `None` asks for another round.
fn settle(
    rounds: &[Result<DelayEstimate, String>],
    compensated_ms: f64,
) -> Option<Result<DelayEstimate, String>> {
    let good: Vec<&DelayEstimate> = rounds
        .iter()
        .filter_map(|r| r.as_ref().ok())
        .filter(|e| plausible(e, compensated_ms))
        .collect();
    for (i, a) in good.iter().enumerate() {
        if let Some(b) = good[i + 1..]
            .iter()
            .find(|b| (a.delay_ms - b.delay_ms).abs() <= AGREEMENT_MS)
        {
            return Some(Ok(DelayEstimate {
                delay_ms: (a.delay_ms + b.delay_ms) / 2.0,
                confidence: a.confidence.min(b.confidence),
            }));
        }
    }
    if rounds.len() < SIGNAL_ROUNDS && good.len() + SIGNAL_ROUNDS - rounds.len() >= 2 {
        return None;
    }
    if rounds
        .iter()
        .any(|r| matches!(r, Err(message) if message == SIGNAL_TOO_SHORT))
    {
        return Some(Err(SIGNAL_TOO_SHORT.into()));
    }
    let error = match rounds.last() {
        Some(Err(message)) if rounds.iter().all(|r| r.is_err()) => message.clone(),
        _ => INCONSISTENT_MESSAGE.into(),
    };
    Some(Err(error))
}

fn correlate(reference: &[f32], mic: &[f32], signal: bool) -> Result<DelayEstimate, DelayError> {
    let fs = CORRELATION_RATE as f64;
    let (r, m) = (reference.len(), mic.len());
    let max_lag = (MAX_DELAY_SECONDS * fs) as usize;
    let max_lag = max_lag.min(r - m);
    let size = (r + m).next_power_of_two();
    let (mut ar, mut ai) = (vec![0.0f64; size], vec![0.0f64; size]);
    let (mut br, mut bi) = (vec![0.0f64; size], vec![0.0f64; size]);
    for (i, v) in reference.iter().enumerate() {
        ar[i] = f64::from(*v);
    }
    for (i, v) in mic.iter().enumerate() {
        br[i] = f64::from(*v);
    }
    fft(&mut ar, &mut ai, false);
    fft(&mut br, &mut bi, false);
    let bin_hz = fs / size as f64;
    let (lo, hi) = ((150.0 / bin_hz) as usize, (3400.0 / bin_hz) as usize);
    // Cross spectrum A * conj(B), phase transform, band limited.
    let (mut cr, mut ci) = (vec![0.0f64; size], vec![0.0f64; size]);
    let mut mags = Vec::with_capacity(hi - lo);
    for k in lo..=hi {
        let (xr, xi) = (ar[k] * br[k] + ai[k] * bi[k], ai[k] * br[k] - ar[k] * bi[k]);
        mags.push((k, xr, xi, (xr * xr + xi * xi).sqrt()));
    }
    let mean_mag = mags.iter().map(|v| v.3).sum::<f64>() / mags.len().max(1) as f64;
    let floor = mean_mag * 1e-2 + 1e-30;
    for (k, xr, xi, mag) in mags {
        let w = 1.0 / (mag + floor);
        cr[k] = xr * w;
        ci[k] = xi * w;
        cr[size - k] = xr * w;
        ci[size - k] = -xi * w;
    }
    fft(&mut cr, &mut ci, true);
    // corr[j] peaks at j = r - m - lag.
    let base = r - m;
    let value = |lag: usize| cr[if signal { lag } else { base - lag }].abs();
    let (mut best_lag, mut best) = (0usize, f64::MIN);
    for lag in 0..=max_lag {
        if value(lag) > best {
            best = value(lag);
            best_lag = lag;
        }
    }
    let guard = (0.05 * fs) as usize;
    let (mut sum, mut sum2, mut count) = (0.0f64, 0.0f64, 0usize);

    for lag in 0..=max_lag {
        if lag.abs_diff(best_lag) <= guard {
            continue;
        }
        let v = value(lag);
        sum += v;
        sum2 += v * v;
        count += 1;
    }
    if count < 16 {
        return Err(DelayError::TooShort);
    }
    let mean = sum / count as f64;
    let std = (sum2 / count as f64 - mean * mean).max(0.0).sqrt();
    let confidence = if std > 0.0 { (best - mean) / std } else { 0.0 };
    if confidence < MIN_CONFIDENCE {
        return Err(DelayError::Weak { confidence });
    }
    // Parabolic refinement around the peak.
    let mut lag_f = best_lag as f64;
    if best_lag > 0 && best_lag < max_lag {
        let (y0, y1, y2) = (value(best_lag - 1), best, value(best_lag + 1));
        let denom = y0 - 2.0 * y1 + y2;
        if denom.abs() > 1e-12 {
            lag_f += (0.5 * (y0 - y2) / denom).clamp(-0.5, 0.5);
        }
    }
    Ok(DelayEstimate {
        delay_ms: lag_f / fs * 1000.0,
        confidence,
    })
}

// ---------------------------------------------------------- effective math

/// One output device's delay record.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DelayRecord {
    pub system_delay_ms: Option<f64>,
    pub measured_delay_ms: Option<f64>,
    pub measured_at: Option<i64>,
    /// How the measurement was made: "mic", "tap-beat" or "tap-clicks".
    pub measured_method: Option<String>,
    pub manual_adjust_ms: i64,
}

impl DelayRecord {
    /// "measured", "system" or "none".
    pub fn source(&self) -> &'static str {
        if self.measured_delay_ms.is_some() {
            "measured"
        } else if self.system_delay_ms.is_some() {
            "system"
        } else {
            "none"
        }
    }
    /// Device part (measured, else system) plus the manual adjustment.
    pub fn effective_ms(&self) -> f64 {
        self.measured_delay_ms
            .or(self.system_delay_ms)
            .unwrap_or(0.0)
            + self.manual_adjust_ms as f64
    }
    pub fn from_json(value: &Value) -> Self {
        let num = |k: &str| {
            value
                .get(k)
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
        };
        Self {
            system_delay_ms: None,
            measured_delay_ms: num("measuredDelayMs"),
            measured_at: value.get("measuredAt").and_then(Value::as_i64),
            measured_method: value
                .get("measuredMethod")
                .and_then(Value::as_str)
                .filter(|m| METHODS.contains(m))
                .map(str::to_owned),
            manual_adjust_ms: value
                .get("manualAdjustMs")
                .and_then(Value::as_i64)
                .unwrap_or(0)
                .clamp(-MANUAL_LIMIT_MS, MANUAL_LIMIT_MS),
        }
    }
    pub fn stored_json(&self) -> Value {
        json!({
            "measuredDelayMs": self.measured_delay_ms,
            "measuredAt": self.measured_at,
            "measuredMethod": self.measured_method,
            "manualAdjustMs": self.manual_adjust_ms,
        })
    }
}

pub const METHODS: [&str; 3] = ["mic", "tap-beat", "tap-clicks"];

// v1 may include default-device buffering or a tap against raw progress.
// Keep it intact for rollback. Only manual trims have unambiguous units.
pub const PREFERENCE_KEY: &str = "outputDelay.v2";
const MAX_DEVICES: usize = 64;

/// Stored records, by device key.
pub fn load_records(store: &burrata_store::storage::Store) -> Map<String, Value> {
    store
        .get_json_preference(PREFERENCE_KEY)
        .ok()
        .flatten()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_else(|| {
            let legacy = store.get_json_preference("outputDelay.v1").ok().flatten();
            legacy_trims(legacy.as_ref())
        })
}

fn legacy_trims(legacy: Option<&Value>) -> Map<String, Value> {
    legacy
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| {
            let trim = DelayRecord::from_json(value).manual_adjust_ms;
            (trim != 0).then(|| (key.clone(), json!({"manualAdjustMs":trim})))
        })
        .collect()
}

pub fn save_record(
    store: &burrata_store::storage::Store,
    device_key: &str,
    record: &DelayRecord,
) -> Result<(), String> {
    let mut all = load_records(store);
    if record.measured_delay_ms.is_none() && record.manual_adjust_ms == 0 {
        all.remove(device_key);
    } else {
        all.insert(device_key.to_owned(), record.stored_json());
    }
    while all.len() > MAX_DEVICES {
        let Some(first) = all.keys().next().cloned() else {
            break;
        };
        all.remove(&first);
    }
    store
        .set_json_preference(PREFERENCE_KEY, &Value::Object(all))
        .map_err(|e| e.to_string())
}

// ------------------------------------------------------------- system sink

#[derive(Debug, Clone, PartialEq)]
pub struct OutputDevice {
    pub key: String,
    pub label: String,
    pub kind: &'static str,
    /// What the audio system says sits between the engine and the listener,
    /// not counting the buffer the engine already compensates.
    pub system_delay_ms: Option<f64>,
}

const RAOP_DEFAULT_LATENCY_MS: f64 = 1500.0;

/// Pick the default sink out of `pactl --format=json list sinks`.
/// `compensated_ms` is what the engine already subtracts from its position.
pub fn parse_default_sink(
    sinks_json: &str,
    default_name: &str,
    compensated_ms: f64,
) -> Option<OutputDevice> {
    let sinks: Value = serde_json::from_str(sinks_json).ok()?;
    let name = default_name.trim();
    let sink = sinks.as_array()?.iter().find(|s| s["name"] == name)?;
    let empty = Map::new();
    let props = sink["properties"].as_object().unwrap_or(&empty);
    let text = |k: &str| props.get(k).and_then(Value::as_str).unwrap_or("");
    let label = [
        text("device.description"),
        sink["description"].as_str().unwrap_or(""),
        name,
    ]
    .into_iter()
    .find(|v| !v.is_empty())
    .unwrap_or(name)
    .to_owned();
    let network =
        crate::output_buffer::classify_sink(name, props) == crate::output_buffer::SinkKind::Network;
    let raop = text("media.name").starts_with("RAOP")
        || text("sess.media") == "raop"
        || name.starts_with("raop_sink")
        || matches!(text("device.api"), "raop" | "airplay");
    let reported_us = sink["latency"]["actual"].as_f64().unwrap_or(0.0);
    let system = if raop {
        let ms = text("raop.latency.ms")
            .parse::<f64>()
            .unwrap_or(RAOP_DEFAULT_LATENCY_MS);
        Some(ms)
    } else if reported_us > 0.0 {
        Some((reported_us / 1000.0 - compensated_ms).max(0.0))
    } else if network {
        None
    } else {
        Some(0.0)
    };
    Some(OutputDevice {
        key: name.to_owned(),
        label,
        kind: if raop {
            "airplay"
        } else if network {
            "network"
        } else {
            "local"
        },
        system_delay_ms: system.map(|v| v.round()),
    })
}

/// The current default output on this host. `None` where the platform does
/// not report it yet (Windows, macOS: TODO; Android: reported by the shell).
pub fn current_device() -> Option<OutputDevice> {
    #[cfg(target_os = "linux")]
    {
        use std::{
            io::Read,
            process::{Command, Stdio},
        };
        // One probe at a time: a hung audio service must not collect a blocked process per refresh.
        static PROBE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _one_at_a_time = PROBE.lock().unwrap_or_else(|e| e.into_inner());
        fn run(args: &'static [&'static str]) -> Option<String> {
            let mut child = Command::new("pactl")
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .ok()?;
            let mut stdout = child.stdout.take()?;
            let reader = std::thread::spawn(move || {
                let mut text = String::new();
                let _ = stdout.read_to_string(&mut text);
                text
            });
            let deadline = Instant::now() + Duration::from_millis(1500);
            let status = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break Some(status),
                    Ok(None) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(10))
                    }
                    // Timed out (or lost track of it): end the process so neither it nor its reader lingers.
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break None;
                    }
                }
            };
            let text = reader.join().ok()?;
            status?.success().then_some(text)
        }
        let name = run(&["get-default-sink"])?;
        let sinks = run(&["--format=json", "list", "sinks"])?;
        // Sink latency excludes the client stream queue.
        parse_default_sink(&sinks, &name, 0.0)
    }
    #[cfg(not(target_os = "linux"))]
    {
        // TODO: Windows (IAudioClient::GetStreamLatency) and macOS
        // (kAudioDevicePropertyLatency + stream latency).
        None
    }
}

// ---------------------------------------------------------------- microphone

/// Record `seconds` from the default input as mono f32 plus its sample rate.
/// Blocking; call from a worker thread. The stream exists only for this call.
pub fn record_microphone(
    seconds: f64,
    ready: impl FnOnce() -> Result<(), String>,
) -> Result<(u32, Vec<f32>, std::time::Instant), String> {
    use rodio::cpal::{
        traits::{DeviceTrait, HostTrait, StreamTrait},
        SampleFormat,
    };
    use std::sync::{Arc, Mutex};
    let device = rodio::cpal::default_host()
        .default_input_device()
        .ok_or("No microphone is available")?;
    let config = device
        .default_input_config()
        .map_err(|e| format!("The microphone cannot be used: {e}"))?;
    let rate = config.sample_rate();
    let channels = usize::from(config.channels().max(1));
    let want = (seconds * f64::from(rate)) as usize;
    let buffer: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::with_capacity(want)));
    let sink = buffer.clone();
    // Signalled by the audio callback the moment the buffer is full, so the caller can capture the
    // playback reference right then instead of up to a polling interval later.
    let full = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let signal = full.clone();
    let (first, started) = std::sync::mpsc::sync_channel(1);
    let push = move |info: &rodio::cpal::InputCallbackInfo,
                     frames: &mut dyn Iterator<Item = f32>| {
        let now = std::time::Instant::now();
        let mut buf = sink.lock().unwrap_or_else(|e| e.into_inner());
        let initial = buf.is_empty();
        let mut acc = 0.0f32;
        let mut n = 0usize;
        for s in frames {
            acc += s;
            n += 1;
            if n == channels {
                if buf.len() < want {
                    buf.push(acc / channels as f32);
                }
                acc = 0.0;
                n = 0;
            }
        }
        if initial && !buf.is_empty() {
            // Translate the first captured frame to the mixer's monotonic clock.
            // AAudio reports identical timestamps, so allow at least one block.
            let stamp = info.timestamp();
            let block = std::time::Duration::from_secs_f64(buf.len() as f64 / rate as f64);
            let age = stamp
                .callback
                .duration_since(&stamp.capture)
                .unwrap_or_default()
                .max(block);
            let _ = first.try_send(now.checked_sub(age).unwrap_or(now));
        }
        if buf.len() >= want {
            *signal.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
            signal.1.notify_all();
        }
    };
    let on_error = |_e| {};
    let stream_config = config.config();
    let stream = match config.sample_format() {
        SampleFormat::F32 => device.build_input_stream(
            &stream_config,
            move |d: &[f32], info| push(info, &mut d.iter().copied()),
            on_error,
            None,
        ),
        SampleFormat::I16 => device.build_input_stream(
            &stream_config,
            move |d: &[i16], info| push(info, &mut d.iter().map(|v| f32::from(*v) / 32768.0)),
            on_error,
            None,
        ),
        SampleFormat::U16 => device.build_input_stream(
            &stream_config,
            move |d: &[u16], info| {
                push(
                    info,
                    &mut d.iter().map(|v| (f32::from(*v) - 32768.0) / 32768.0),
                )
            },
            on_error,
            None,
        ),
        other => return Err(format!("Unsupported microphone format {other:?}")),
    }
    .map_err(|e| format!("The microphone cannot be opened (is access allowed?): {e}"))?;
    stream
        .play()
        .map_err(|e| format!("The microphone cannot be started: {e}"))?;
    let origin = started
        .recv_timeout(std::time::Duration::from_secs(3))
        .map_err(|_| "The microphone did not deliver audio")?;
    ready()?;
    {
        let (lock, condvar) = &*full;
        let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let (guard, _) = condvar
            .wait_timeout_while(
                guard,
                std::time::Duration::from_secs_f64(seconds + 3.0),
                |done| !*done,
            )
            .unwrap_or_else(|e| e.into_inner());
        if !*guard {
            return Err("The microphone did not deliver audio".into());
        }
    }
    drop(stream);
    let data = std::mem::take(&mut *buffer.lock().unwrap_or_else(|e| e.into_inner()));
    Ok((rate, data, origin))
}

/// Blocking measurement on the exact mixer that owns the decoder. Desktop
/// remote mode and the shared playback service use different engine instances.
pub(crate) fn measure_native(
    output: &crate::native_output::NativeOutput,
    generation: u64,
    signal: bool,
) -> Result<Value, String> {
    use crate::native_output::OutputCommand;
    use std::sync::Arc;
    let tap = output.tap();
    if !signal && tap.available_seconds(generation) < MAX_DELAY_SECONDS {
        return Err(DelayError::TooShort.message());
    }
    // Both signal onset and music batches already include the device lead.
    let compensated_ms: f64 = 0.0;
    static BUSY: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _exclusive = BUSY
        .try_lock()
        .map_err(|_| "Already measuring output delay")?;
    let started = std::time::Instant::now();
    let lifetime = Arc::new(());
    let signal_level = if signal {
        tap.capture_pcm(generation, 2.0)
            .map(|(_, _, pcm)| (level(&pcm) as f32 / 0.08).min(1.0))
            .unwrap_or(0.5)
    } else {
        0.0
    };
    let mut mic_level = 0.0;
    let mut cpu_ms = 0.0;
    let estimate = if signal {
        let mut rounds = Vec::new();
        loop {
            let onset = Arc::new(std::sync::OnceLock::new());
            let (mic_rate, mic, origin) = record_microphone(SIGNAL_SECONDS, || {
                output.send(OutputCommand::Calibrate {
                    generation,
                    lifetime: Arc::downgrade(&lifetime),
                    onset: onset.clone(),
                    level: signal_level,
                })
            })?;
            let cpu_started = std::time::Instant::now();
            mic_level = level(&mic);
            rounds.push((|| {
                let start: &Instant = onset
                    .get()
                    .ok_or("No test signal played — load a track on this output first")?;
                let offset = (start.saturating_duration_since(origin).as_secs_f64()
                    * mic_rate as f64)
                    .round() as usize;
                let samples = mic.get(offset..).ok_or(SIGNAL_TOO_SHORT)?;
                estimate_signal(&to_mono_8k(samples, mic_rate, 1))
            })());
            cpu_ms += cpu_started.elapsed().as_secs_f64() * 1000.0;
            if let Some(settled) = settle(&rounds, compensated_ms) {
                break settled;
            }
        }
    } else {
        let (mic_rate, mic, origin) = record_microphone(MEASURE_SECONDS, || Ok(()))?;
        let cpu_started = std::time::Instant::now();
        mic_level = level(&mic);
        let (rate, channels, pcm, pcm_end) =
            tap.capture_pcm_timed(generation, REFERENCE_SECONDS)?;
        let estimate = estimate_music(&pcm, rate, channels, pcm_end, &mic, mic_rate, origin)
            .and_then(|e| {
                plausible(&e, compensated_ms)
                    .then_some(e)
                    .ok_or_else(|| INCONSISTENT_MESSAGE.to_owned())
            });
        cpu_ms = cpu_started.elapsed().as_secs_f64() * 1000.0;
        estimate
    };
    // The music stays held until every round is done.
    drop(lifetime);
    let wall_s = started.elapsed().as_secs_f64();
    let estimate = estimate?;
    let reported = (estimate.delay_ms - compensated_ms).max(0.0);
    Ok(json!({
        "delayMs": reported.round(),
        "rawDelayMs": estimate.delay_ms.round(),
        "bufferCompensatedMs": compensated_ms.round(),
        "confidence": (estimate.confidence * 10.0).round() / 10.0,
        "micLevel": mic_level,
        "analysisCpuMs": cpu_ms.round(),
        "recordedSeconds": (wall_s * 10.0).round() / 10.0,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic music-like signal: decaying noise bursts on a beat grid
    /// plus a couple of tones, at 8 kHz.
    fn song(seconds: f64, seed: u64) -> Vec<f32> {
        let fs = f64::from(CORRELATION_RATE);
        let n = (seconds * fs) as usize;
        let mut state = seed;
        let mut next = move || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((state >> 33) as f64 / (1u64 << 31) as f64) * 2.0 - 1.0
        };
        let mut out = vec![0.0f32; n];
        for (i, o) in out.iter_mut().enumerate() {
            let t = i as f64 / fs;
            let beat_phase = (t * 2.3).fract();
            let env = (-beat_phase * 9.0).exp();
            let tone =
                (2.0 * std::f64::consts::PI * (220.0 + 55.0 * (t * 0.37).floor() % 5.0) * t).sin();
            *o = (0.5 * env * next() + 0.2 * tone) as f32;
        }
        out
    }

    /// Reference ends "now"; the mic hears it `delay_ms` later, plus noise.
    fn scenario(delay_ms: f64, noise: f64, gain: f32) -> (Vec<f32>, Vec<f32>) {
        let fs = f64::from(CORRELATION_RATE);
        let reference = song(REFERENCE_SECONDS, 7);
        let m = (MEASURE_SECONDS * fs) as usize;
        let r = reference.len();
        let lag = (delay_ms / 1000.0 * fs).round() as usize;
        let mut noise_state = 99u64;
        let mic: Vec<f32> = (0..m)
            .map(|i| {
                noise_state = noise_state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let n = ((noise_state >> 33) as f64 / (1u64 << 31) as f64) * 2.0 - 1.0;
                let idx = (r - m + i) as i64 - lag as i64;
                let heard = if idx >= 0 {
                    reference[idx as usize]
                } else {
                    0.0
                };
                heard * gain + (n * noise) as f32
            })
            .collect();
        (reference, mic)
    }

    #[test]
    fn room_matrix() {
        for ms in [50, 500, 2270, 3800] {
            for gain in [0.05, 0.25, 1.0] {
                let lag = ms * 8;
                let room = |source: &[f32], offset: usize| {
                    let mut noise = 91u32;
                    (0..64000)
                        .map(|i| {
                            noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
                            let at = |d: usize| {
                                (offset + i)
                                    .checked_sub(lag + d)
                                    .and_then(|j| source.get(j))
                                    .copied()
                                    .unwrap_or_default()
                            };
                            gain * (at(0) + 0.45 * at(337) + 0.2 * at(941))
                                + 0.004 * (noise as i32 as f32 / i32::MAX as f32)
                                + 0.015 * (i as f32 * std::f32::consts::TAU * 440.0 / 8000.0).sin()
                        })
                        .collect::<Vec<_>>()
                };
                let signal = estimate_signal(&room(&calibration_signal(8000), 0)).unwrap();
                let mut music = song(12.0, 77);
                let beat = song(0.5, 4);
                for (i, x) in music.iter_mut().enumerate() {
                    *x += beat[i % 4000];
                }
                let vote = estimate_delay(&music, &room(&music, 32000)).unwrap();
                println!(
                    "room {ms} {gain} {:.3} {:.3}",
                    signal.delay_ms, vote.delay_ms
                );
                for e in [signal, vote] {
                    assert!((e.delay_ms - ms as f64).abs() < 3.0);
                }
            }
        }
    }

    #[test]
    fn music_votes_out_a_louder_wrong_window() {
        let (reference, mut mic) = scenario(2270.0, 0.0, 0.05);
        for i in 0..16000 {
            mic[i] = reference[32000 + i - 400];
        }
        let estimate = estimate_delay(&reference, &mic).unwrap();
        assert!((estimate.delay_ms - 2270.0).abs() < 1.0);
    }

    #[test]
    fn rejects_missing_and_inconsistent_sweeps() {
        let mut mic = vec![0.0; 64000];
        assert!(estimate_signal(&mic).unwrap_err().contains("No test"));
        let signal = calibration_signal(8000);
        mic[800..12800].copy_from_slice(&signal[..12000]);
        mic[13600..25600].copy_from_slice(&signal[12000..]);
        assert!(estimate_signal(&mic).unwrap_err().contains("Inconsistent"));
        assert!(estimate_signal(&song(8.0, 44)).is_err());
    }

    /// The mixer as the tap sees it: a whole device buffer is taken at once,
    /// each time the callback runs, and the music measurement asks for the
    /// reference some way into one of those periods.
    fn music_through_bursts(
        delay_s: f64,
        frames: usize,
        phase: f64,
        noise: f64,
        blocks: usize,
    ) -> f64 {
        let rate = 48_000u32;
        let buffer_s = frames as f64 / f64::from(rate);
        let lead = blocks as f64 * buffer_s;
        let music = to_mono_8k_up(&song(32.0, 7));
        let tap = crate::pcm_tap::PcmTap::new();
        let mut writer = tap.writer(1, rate, 1);
        let origin = Instant::now();
        let at = |seconds: f64| origin + Duration::from_secs_f64(seconds);
        // Callback `k` runs at `k * buffer_s` and takes the next buffer.
        let mic_start = 10.0 + phase * buffer_s;
        let mic_stop = mic_start + MEASURE_SECONDS;
        let snapshot = mic_stop + 0.04;
        let mut k = 0usize;
        while k as f64 * buffer_s <= snapshot {
            for (i, sample) in music[k * frames..(k + 1) * frames].iter().enumerate() {
                if blocks == 0 {
                    writer.push_at(*sample, at(k as f64 * buffer_s + 0.001 + i as f64 * 1e-8));
                } else {
                    crate::audible_clock::advance(
                        at(k as f64 * buffer_s),
                        Some(Duration::from_secs_f64(lead)),
                        Duration::ZERO,
                        rate as f64,
                    );
                    writer.push(*sample);
                }
            }
            // Let the tap worker keep up, as it does in real time.
            tap.capture_pcm(1, 3.0).ok();
            k += 1;
        }
        let (r, c, pcm, end) = tap.capture_pcm_timed(1, REFERENCE_SECONDS).unwrap();
        let mic_rate = 8_000u32;
        let mut state = 99u64;
        // The microphone sees both the device queue and the external delay.
        let mic: Vec<f32> = (0..(MEASURE_SECONDS * f64::from(mic_rate)) as usize)
            .map(|i| {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let n = ((state >> 33) as f64 / (1u64 << 31) as f64) * 2.0 - 1.0;
                let heard = mic_start + i as f64 / f64::from(mic_rate) - lead - delay_s;
                0.3 * music[(heard * f64::from(rate)) as usize] + (n * noise) as f32
            })
            .collect();
        estimate_music(&pcm, r, c, end, &mic, mic_rate, at(mic_start))
            .unwrap_or_else(|e| panic!("{delay_s} {frames} {phase}: {e}"))
            .delay_ms
    }

    fn to_mono_8k_up(samples: &[f32]) -> Vec<f32> {
        samples.iter().flat_map(|v| [*v; 6]).collect()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn music_measurement_is_unaffected_by_device_buffer_bursts() {
        let mut worst = 0.0f64;
        for delay in [0.15, 0.5, 1.0, 2.0, 2.5] {
            for (frames, phase) in [(16_384, 0.05), (16_384, 0.5), (16_384, 0.95), (1024, 0.5)] {
                let measured = music_through_bursts(delay, frames, phase, 0.05, 0);
                let error = measured - delay * 1000.0;
                println!("music delay {delay} buffer {frames} phase {phase}: {error:+.1} ms");
                worst = worst.max(error.abs());
            }
        }
        assert!(worst < 50.0, "worst error {worst:.1} ms");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn audible_clock_music_reports_only_the_external_delay() {
        for (frames, blocks, delay) in [(1024, 1, 0.15), (16384, 1, 2.), (16384, 3, 0.15)] {
            let measured = music_through_bursts(delay, frames, 0.05, 0.05, blocks);
            assert!(
                (measured - delay * 1000.).abs() < 17.,
                "{frames} {blocks} {measured}"
            );
        }
    }

    fn round(delay_ms: f64) -> Result<DelayEstimate, String> {
        Ok(DelayEstimate {
            delay_ms,
            confidence: 20.0,
        })
    }

    #[test]
    fn test_signal_needs_two_rounds_that_agree() {
        assert_eq!(settle(&[round(2010.0)], 0.0), None);
        let agreed = settle(&[round(2010.0), round(2030.0)], 0.0).unwrap();
        assert_eq!(agreed.unwrap().delay_ms, 2020.0);
        // One bad round is outvoted by the third.
        let split = [round(1800.0), round(2010.0)];
        assert_eq!(settle(&split, 0.0), None);
        let third = [round(1800.0), round(2010.0), round(2012.0)];
        assert_eq!(settle(&third, 0.0).unwrap().unwrap().delay_ms, 2011.0);
        let never = [round(1800.0), round(2010.0), round(900.0)];
        assert!(settle(&never, 0.0)
            .unwrap()
            .unwrap_err()
            .contains("Inconsistent"));
    }

    #[test]
    fn test_signal_reports_missing_signal() {
        let silent = || Err::<DelayEstimate, _>("No test signal heard".to_owned());
        assert_eq!(settle(&[silent()], 0.0), None);
        let error = settle(&[silent(), silent()], 0.0).unwrap().unwrap_err();
        assert_eq!(error, "No test signal heard");
        // A round lost among good ones does not fail the measurement.
        let rounds = [round(500.0), silent(), round(505.0)];
        assert!(settle(&rounds, 0.0).unwrap().is_ok());
    }

    #[test]
    fn near_zero_is_valid_but_less_than_the_buffer_is_not() {
        // Wired speaker: nothing to compensate, or a raw delay about the buffer.
        for (raw, compensated) in [(2.0, 0.0), (371.0, 372.0), (330.0, 372.0)] {
            assert!(settle(&[round(raw), round(raw)], compensated)
                .unwrap()
                .is_ok());
        }
        // The delay changed under the measurement: 77 ms raw, 372 ms buffer.
        let error = settle(&[round(77.0), round(77.0)], 372.0)
            .unwrap()
            .unwrap_err();
        assert!(error.contains("Inconsistent"));
    }

    #[test]
    fn finds_known_delays() {
        for ms in [0.0, 120.0, 1840.0, 2900.0, 3800.0] {
            let (r, m) = scenario(ms, 0.02, 0.3);
            let e = estimate_delay(&r, &m).unwrap_or_else(|e| panic!("{ms}: {e:?}"));
            assert!((e.delay_ms - ms).abs() < 3.0, "{ms} -> {e:?}");
        }
    }

    #[test]
    fn survives_noise_louder_than_a_third_of_the_music() {
        let (r, m) = scenario(1840.0, 0.15, 0.3);
        let e = estimate_delay(&r, &m).unwrap();
        assert!((e.delay_ms - 1840.0).abs() < 5.0, "{e:?}");
    }

    #[test]
    fn refuses_silence_and_pure_noise() {
        let (r, _) = scenario(500.0, 0.0, 0.0);
        let silent = vec![0.0f32; (MEASURE_SECONDS * 8000.0) as usize];
        assert_eq!(estimate_delay(&r, &silent), Err(DelayError::Silent));
        let (r, noise_only) = scenario(500.0, 0.2, 0.0);
        assert!(matches!(
            estimate_delay(&r, &noise_only),
            Err(DelayError::Weak { .. })
        ));
        assert_eq!(WEAK_MESSAGE, DelayError::Silent.message());
    }

    #[test]
    fn refuses_a_recording_that_is_too_short() {
        let (r, m) = scenario(100.0, 0.0, 0.3);
        assert_eq!(estimate_delay(&r, &m[..1000]), Err(DelayError::TooShort));
    }

    #[test]
    fn downsamples_to_eight_khz_mono() {
        let stereo: Vec<f32> = (0..48_000 * 2)
            .map(|i| if i % 2 == 0 { 0.5 } else { -0.5 })
            .collect();
        let out = to_mono_8k(&stereo, 48_000, 2);
        assert_eq!(out.len(), 8_000);
        assert!(out.iter().all(|v| v.abs() < 1e-6));
    }

    #[test]
    fn effective_delay_prefers_measured_and_adds_manual() {
        let mut r = DelayRecord {
            system_delay_ms: Some(1500.0),
            ..Default::default()
        };
        assert_eq!(r.effective_ms(), 1500.0);
        assert_eq!(r.source(), "system");
        r.manual_adjust_ms = -60;
        assert_eq!(r.effective_ms(), 1440.0);
        r.measured_delay_ms = Some(1840.0);
        assert_eq!(r.effective_ms(), 1780.0);
        assert_eq!(r.source(), "measured");
        assert_eq!(DelayRecord::default().effective_ms(), 0.0);
    }

    #[test]
    fn legacy_measurements_are_retired_without_losing_manual_trims() {
        let old = json!({"a":{"manualAdjustMs":-35,"measuredDelayMs":219,"measuredMethod":"mic"},
                         "b":{"measuredDelayMs":800,"measuredMethod":"tap-beat"}});
        assert_eq!(
            Value::Object(legacy_trims(Some(&old))),
            json!({"a":{"manualAdjustMs":-35}})
        );
        assert!(legacy_trims(None).is_empty());
    }

    #[test]
    fn records_round_trip_and_clamp_manual() {
        let r = DelayRecord {
            measured_delay_ms: Some(1840.0),
            measured_at: Some(5),
            measured_method: Some("tap-beat".into()),
            manual_adjust_ms: 50,
            system_delay_ms: Some(1.0),
        };
        let back = DelayRecord::from_json(&r.stored_json());
        assert_eq!(back.measured_delay_ms, Some(1840.0));
        assert_eq!(back.measured_method.as_deref(), Some("tap-beat"));
        assert_eq!(back.system_delay_ms, None);
        assert_eq!(
            DelayRecord::from_json(&json!({"manualAdjustMs": 99999})).manual_adjust_ms,
            MANUAL_LIMIT_MS
        );
    }

    #[test]
    fn reads_the_airplay_and_local_default_sinks() {
        let sinks = json!([
            {"name": "raop_sink.Living-Room.local.1.7000", "description": "Living Room",
             "latency": {"actual": 0.0}, "properties": {"device.description": "Living Room",
             "media.name": "RAOP to Living Room", "node.virtual": "true", "node.network": "true"}},
            {"name": "alsa_output.pci", "latency": {"actual": 30000.0},
             "properties": {"device.api": "alsa"}},
            {"name": "alsa_idle", "latency": {"actual": 0.0}, "properties": {}}
        ])
        .to_string();
        let air =
            parse_default_sink(&sinks, "raop_sink.Living-Room.local.1.7000\n", 247.0).unwrap();
        assert_eq!(air.kind, "airplay");
        assert_eq!(air.label, "Living Room");
        assert_eq!(air.system_delay_ms, Some(1500.0));
        let local = parse_default_sink(&sinks, "alsa_output.pci", 0.0).unwrap();
        assert_eq!(local.system_delay_ms, Some(30.0));
        assert_eq!(
            parse_default_sink(&sinks, "alsa_idle", 0.0)
                .unwrap()
                .system_delay_ms,
            Some(0.0)
        );
        assert!(parse_default_sink(&sinks, "missing", 0.0).is_none());
    }
}
