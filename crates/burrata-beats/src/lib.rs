//! Beat This! small0. Mono 22,050 Hz PCM in, gated beat positions in milliseconds out.
use rustfft::{num_complex::Complex, FftPlanner};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, TryLockError};
use tract_onnx::prelude::*;

mod level;
mod live;
pub use level::Beats;
pub use live::{Pulse, Trust};

const FFT: usize = 1024;
const HOP: usize = 441;
const BINS: usize = 513;
const MELS: usize = 128;
fn hz_to_mel(f: f64) -> f64 {
    let sp = 200.0 / 3.0;
    if f >= 1000.0 {
        1000.0 / sp + (f / 1000.0).ln() / (6.4f64.ln() / 27.0)
    } else {
        f / sp
    }
}
fn mel_to_hz(m: f64) -> f64 {
    let sp = 200.0 / 3.0;
    let min = 1000.0 / sp;
    if m >= min {
        1000.0 * ((6.4f64.ln() / 27.0) * (m - min)).exp()
    } else {
        sp * m
    }
}

/// Same as torchaudio MelSpectrogram(n_fft 1024, hop 441, 30-11000 Hz, slaney scale, no area norm,
/// frame_length normalisation, power 1) followed by log1p(1000 x). Returns frames x 128.
fn log_mel(x: &[f32], frames: std::ops::Range<usize>, active: &dyn Fn() -> bool) -> Vec<f32> {
    let (lo, hi) = (hz_to_mel(30.0), hz_to_mel(11000.0));
    let pts: Vec<f64> = (0..MELS + 2)
        .map(|i| mel_to_hz(lo + (hi - lo) * i as f64 / (MELS + 1) as f64))
        .collect();
    let bank: Vec<(usize, Vec<f32>)> = (0..MELS)
        .map(|m| {
            let w: Vec<f32> = (0..BINS)
                .map(|k| {
                    let f = 11025.0 * k as f64 / (BINS - 1) as f64;
                    let down = (f - pts[m]) / (pts[m + 1] - pts[m]);
                    let up = (pts[m + 2] - f) / (pts[m + 2] - pts[m + 1]);
                    down.min(up).max(0.0) as f32
                })
                .collect();
            let a = w.iter().position(|&v| v > 0.0).unwrap_or(0);
            let b = w.iter().rposition(|&v| v > 0.0).map_or(a, |p| p + 1);
            (a, w[a..b].to_vec())
        })
        .collect();
    let win: Vec<f32> = (0..FFT)
        .map(|i| (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / FFT as f64).cos()) as f32)
        .collect();
    let fft = FftPlanner::<f32>::new().plan_fft_forward(FFT);
    let n = x.len() as isize;
    let reflect = |i: isize| {
        let j = if i < 0 {
            -i
        } else if i >= n {
            2 * (n - 1) - i
        } else {
            i
        };
        x[j as usize]
    };
    let mut out = vec![0f32; frames.len() * MELS];
    let mut buf = vec![Complex::new(0f32, 0f32); FFT];
    let mut mag = [0f32; BINS];
    for (row, t) in frames.enumerate() {
        if row % 100 == 0 && !active() {
            return Vec::new();
        }
        let start = (t * HOP) as isize - (FFT / 2) as isize;
        for i in 0..FFT {
            buf[i] = Complex::new(reflect(start + i as isize) * win[i], 0.0);
        }
        fft.process(&mut buf);
        for k in 0..BINS {
            mag[k] = buf[k].norm() / (FFT as f32).sqrt();
        }
        for (m, (a, w)) in bank.iter().enumerate() {
            let s: f32 = w.iter().zip(&mag[*a..]).map(|(p, q)| p * q).sum();
            out[row * MELS + m] = (1000.0 * s).ln_1p();
        }
    }
    out
}

const BORDER: usize = 6;
static BUSY: Mutex<()> = Mutex::new(());

static BACKGROUND_HOLDS: AtomicBool = AtomicBool::new(false);
static FOREGROUND_WAITING: AtomicUsize = AtomicUsize::new(0);
thread_local!(static BACKGROUND: Cell<bool> = const { Cell::new(false) });

/// Run work that must give the model up to any other caller (guest songs).
pub fn in_background<T>(work: impl FnOnce() -> T) -> T {
    let before = BACKGROUND.replace(true);
    let result = work();
    BACKGROUND.set(before);
    result
}

/// Someone is waiting for the model a background caller holds: stop now.
pub fn foreground_waiting() -> bool {
    FOREGROUND_WAITING.load(SeqCst) > 0
}

struct Permit {
    _model: std::sync::MutexGuard<'static, ()>,
    background: bool,
}
impl Drop for Permit {
    fn drop(&mut self) {
        if self.background {
            BACKGROUND_HOLDS.store(false, SeqCst);
        }
    }
}

// This lock protects no data. A failed inference should not prevent
// later tracks from trying again.
fn admit() -> Option<Permit> {
    let background = BACKGROUND.get();
    let model = match BUSY.try_lock() {
        Ok(g) => g,
        Err(TryLockError::Poisoned(e)) => e.into_inner(),
        // A background holder stops at its next check: wait for it.
        Err(TryLockError::WouldBlock) if !background && BACKGROUND_HOLDS.load(SeqCst) => {
            FOREGROUND_WAITING.fetch_add(1, SeqCst);
            let g = BUSY.lock().unwrap_or_else(|e| e.into_inner());
            FOREGROUND_WAITING.fetch_sub(1, SeqCst);
            g
        }
        Err(TryLockError::WouldBlock) => return None,
    };
    if background {
        BACKGROUND_HOLDS.store(true, SeqCst);
    }
    Some(Permit {
        _model: model,
        background,
    })
}

fn load(frames: usize) -> TractResult<Arc<TypedRunnableModel>> {
    tract_onnx::onnx()
        .model_for_read(&mut &include_bytes!("../small0.onnx")[..])?
        .with_input_fact(0, f32::fact([1, frames, MELS]).into())?
        .into_optimized()?
        .into_runnable()
}

fn run(plan: &Arc<TypedRunnableModel>, mel: &[f32]) -> TractResult<Vec<f32>> {
    let input = Tensor::from_shape(&[1, mel.len() / MELS, MELS], mel)?;
    let out = plan.run(tvec!(input.into()))?;
    Ok(out[0]
        .to_plain_array_view::<f32>()?
        .iter()
        .copied()
        .collect())
}

/// Nonblocking admission. None means busy, cancelled or failed. An empty
/// successful result means the detector withheld beats and is cacheable.
pub fn song(pcm: &[f32], frames: usize, active: &dyn Fn() -> bool) -> Option<Beats> {
    let _permit = admit()?;
    if !matches!(frames, 600 | 1000 | 1500) || pcm.len() < FFT || !active() {
        return None;
    }
    // Like the reference, specialize short songs to their true length
    // plus six frames at each edge, without adding silent context.
    let frames = frames.min(pcm.len() / HOP + 1 + 2 * BORDER);
    let plan = load(frames).ok()?;
    // Keep just one window of features. Reflect at the original signal
    // boundaries, never at an internal chunk boundary.
    let mut attack = vec![0.; pcm.len() / HOP + 1];
    let logits = stitch(
        frames,
        pcm.len() / HOP + 1,
        |range| {
            let mel = log_mel(pcm, range.clone(), active);
            attacks(&mel, &mut attack[range]);
            mel
        },
        |chunk| active().then(|| run(&plan, chunk).ok()).flatten(),
    )?;
    drop(plan);
    active().then(|| level::steady(decode(&logits, false), &logits, &attack))
}

/// How much louder each frame is than the one before, over 32 bands. The first frame of a chunk has no frame before it:
/// the chunk that overlaps it has the value.
fn attacks(mel: &[f32], out: &mut [f32]) {
    let band = |frame: &[f32], b: usize| frame[b * 4..b * 4 + 4].iter().sum::<f32>() / 4.;
    for (pair, out) in mel.windows(2 * MELS).step_by(MELS).zip(&mut out[1..]) {
        let (before, now) = pair.split_at(MELS);
        *out = (0..MELS / 4)
            .map(|b| (band(now, b) - band(before, b)).max(0.))
            .sum();
    }
}

fn stitch(
    frames: usize,
    n: usize,
    mut features: impl FnMut(std::ops::Range<usize>) -> Vec<f32>,
    mut infer: impl FnMut(&[f32]) -> Option<Vec<f32>>,
) -> Option<Vec<f32>> {
    let step = frames - 2 * BORDER;
    let mut out = vec![0.; n];
    let mut chunk = vec![0.; frames * MELS];
    // Align the last chunk to EOF. Earlier chunks own any overlap.
    for k in (0..n.div_ceil(step)).rev() {
        let start = (k * step).min(n.saturating_sub(step));
        let a = start.saturating_sub(BORDER);
        let b = (start + step + BORDER).min(n);
        let left = BORDER.saturating_sub(start);
        chunk.fill(0.);
        let mel = features(a..b);
        if mel.len() != (b - a) * MELS {
            return None;
        }
        chunk[left * MELS..(left + b - a) * MELS].copy_from_slice(&mel);
        let logits = infer(&chunk)?;
        let count = (n - start).min(step);
        out[start..start + count].copy_from_slice(logits.get(BORDER..BORDER + count)?);
    }
    Some(out)
}

/// Keep specialization only for the lifetime of the radio session.
#[derive(Default)]
pub struct Radio(Option<Arc<TypedRunnableModel>>);
impl Radio {
    pub fn window(&mut self, pcm: &[f32]) -> Option<Vec<u32>> {
        self.window_while(pcm, &|| true)
    }

    pub fn window_while(&mut self, pcm: &[f32], active: &dyn Fn() -> bool) -> Option<Vec<u32>> {
        let _permit = admit()?;
        if pcm.len() != 12 * 22050 || !active() {
            return None;
        }
        if self.0.is_none() {
            self.0 = Some(load(601).ok()?)
        }
        let mel = log_mel(pcm, 0..601, active);
        if mel.is_empty() || !active() {
            return None;
        }
        let logits = run(self.0.as_ref()?, &mel).ok()?;
        active().then(|| decode(&logits, true))
    }
}

/// Live analysis of the last 6, 9 or 12 seconds. Keeps the plan of the full window for as long as it is used.
#[derive(Default)]
pub struct Live(Option<Arc<TypedRunnableModel>>);
impl Live {
    pub const SECONDS: [usize; 3] = [6, 9, 12];

    /// None: busy, cancelled or failed. Some(None): no beat in this window.
    pub fn window_while(
        &mut self,
        pcm: &[f32],
        active: &dyn Fn() -> bool,
    ) -> Option<Option<Pulse>> {
        let _permit = admit()?;
        let seconds = pcm.len() / 22050;
        if pcm.len() % 22050 != 0 || !Self::SECONDS.contains(&seconds) || !active() {
            return None;
        }
        let n = pcm.len() / HOP + 1;
        let frames = n + 2 * BORDER;
        // The short windows are used once at the start of a song.
        let plan = if seconds < 12 {
            load(frames).ok()?
        } else {
            if self.0.is_none() {
                self.0 = Some(load(frames).ok()?);
            }
            self.0.clone()?
        };
        let logits = stitch(
            frames,
            n,
            |range| log_mel(pcm, range, active),
            |chunk| active().then(|| run(&plan, chunk).ok()).flatten(),
        )?;
        active().then(|| live::pulse(&peaks(&logits), ((n - 1) * 20) as f64))
    }
}

fn passes(mut contrasts: Vec<f32>) -> bool {
    if contrasts.is_empty() {
        return false;
    }
    contrasts.sort_unstable_by(f32::total_cmp);
    let n = contrasts.len();
    contrasts[n / 2] + contrasts[(n - 1) / 2] >= 3.
}

/// Beats before any gate: time in ms and how far each stands out from the frames around it.
fn peaks(x: &[f32]) -> Vec<(u32, f32)> {
    let mut peaks = Vec::new();
    let mut i = 0;
    while i < x.len() {
        let peak = |j: usize| {
            x[j] > 0.
                && x[j.saturating_sub(3)..(j + 4).min(x.len())]
                    .iter()
                    .all(|v| *v <= x[j])
        };
        if !peak(i) {
            i += 1;
            continue;
        }
        let first = i;
        while i + 1 < x.len() && peak(i + 1) {
            i += 1
        }
        let t = ((first + i) * 10) as u32;
        let j = (t as f64 / 20.).round_ties_even() as usize;
        let local = &x[j.saturating_sub(6)..(j + 7).min(x.len())];
        peaks.push((t, x[j] - local.iter().sum::<f32>() / local.len() as f32));
        i += 1;
    }
    peaks
}

fn decode(x: &[f32], radio: bool) -> Vec<u32> {
    let peaks = peaks(x);
    if radio {
        if !passes(peaks.iter().map(|p| p.1).collect()) {
            return vec![];
        }
        return peaks.into_iter().map(|p| p.0).collect();
    }
    let mut accepted = Vec::new();
    for &(t, _) in &peaks {
        let lo = peaks.partition_point(|p| p.0 + 6000 < t);
        let hi = peaks.partition_point(|p| p.0 <= t + 6000);
        if passes(peaks[lo..hi].iter().map(|p| p.1).collect()) {
            accepted.push(t);
        }
    }
    bridge(&accepted)
}

// Only extrapolate between confirmed beats, from three steady intervals.
// Never use extrapolated positions as new anchors.
fn bridge(beats: &[u32]) -> Vec<u32> {
    let mut out = Vec::new();
    for (i, &t) in beats.iter().enumerate() {
        if i >= 4 {
            let prev = beats[i - 1];
            let period = (prev - beats[i - 4]) / 3;
            if (230..=1500).contains(&period)
                && t - prev > period * 3 / 2
                && beats[i - 4..i]
                    .windows(2)
                    .all(|w| (w[1] - w[0]).abs_diff(period) <= period / 8)
            {
                let mut next = prev + period;
                while next <= prev + 8000 && next + period / 2 < t {
                    out.push(next);
                    next += period;
                }
            }
        }
        out.push(t)
    }
    out
}

/// The model and its waiting counters are one per process: tests take turns.
#[cfg(test)]
fn test_turn() -> std::sync::MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn clicks() -> Vec<f32> {
        let mut x = vec![0.; 22050 * 12];
        for i in 0..24 {
            for j in 0..500 {
                x[5512 + i * 11025 + j] = ((j * 37 % 101) as f32 - 50.) * (500 - j) as f32 / 32768.;
            }
        }
        x
    }
    #[test]
    fn torchaudio_reference() {
        let _turn = crate::test_turn();
        let m = log_mel(&clicks(), 0..601, &|| true);
        for (i, v) in [
            2.6114888, 3.5122554, 3.4593894, 3.4697847, 4.83417, 4.2279973, 4.2071733, 5.5851154,
        ]
        .iter()
        .enumerate()
        {
            assert!((m[12 * MELS + i * 16] - v).abs() < 0.0001);
        }
    }
    #[test]
    fn onnxruntime_reference() {
        let _turn = crate::test_turn();
        let expected: Vec<_> = (0..24)
            .map(|i| 260 + i * 500 + if i == 1 || i == 3 { 20 } else { 0 })
            .collect();
        assert_eq!(Radio::default().window(&clicks()), Some(expected));

        // ONNX Runtime with the same six-frame trim and EOF alignment.
        let expected: Vec<_> = (0..48)
            .map(|i| {
                260 + i * 500
                    + if i == 1 || (24..28).contains(&i) {
                        20
                    } else {
                        0
                    }
            })
            .collect();
        assert_eq!(
            song(&clicks().repeat(2), 600, &|| true),
            Some(Beats::Sure(expected))
        );
        let reference: Vec<_> = (0..72)
            .map(|i| if i == 1 { 780 } else { 260 + i * 500 })
            .collect();
        for frames in [1000, 1500] {
            assert_eq!(
                song(&clicks().repeat(3), frames, &|| true),
                Some(Beats::Sure(reference.clone()))
            );
        }
    }
    #[test]
    fn live_windows_find_the_same_clicks() {
        let _turn = crate::test_turn();
        let mut live = Live::default();
        for seconds in Live::SECONDS {
            let heard = &clicks()[..seconds * 22050];
            let found = live.window_while(heard, &|| true).unwrap().unwrap();
            // Bare clicks may need a second window to agree; they never read as no beat.
            assert!(
                matches!(found.trust, Trust::Certain | Trust::Clear),
                "{seconds} s: {found:?}"
            );
            assert!((found.period_ms - 500.).abs() < 3., "{found:?}");
            assert!((found.age_ms - 240.).abs() < 15., "{found:?}");
        }
        let silence = vec![0.; 12 * 22050];
        assert_eq!(live.window_while(&silence, &|| true), Some(None));
        assert_eq!(live.window_while(&silence, &|| false), None);
        assert_eq!(live.window_while(&silence[1..], &|| true), None);
    }
    #[test]
    fn gate() {
        let _turn = crate::test_turn();
        assert!(!passes(vec![]));
        assert!(passes(vec![1., 2.]));
        assert!(!passes(vec![1., 1.99]));
        assert!(decode(&[3.; 601], true).is_empty());
        let mut x = vec![0.; 1000];
        x[20] = 3.;
        x[21] = 3.;
        x[800] = 1.;
        assert_eq!(decode(&x, false), [410]);
    }
    #[test]
    fn breaks() {
        let _turn = crate::test_turn();
        let b = bridge(&[0, 500, 1000, 1500, 16000]);
        assert_eq!(&b[b.len() - 2..], &[9500, 16000]);
        assert_eq!(bridge(&[1000, 16000]), [1000, 16000]);
    }
    #[test]
    fn borders_and_cancel() {
        let _turn = crate::test_turn();
        for frames in [600, 1000, 1500] {
            let step = frames - 12;
            for n in [400, step, step + 1, step * 2, step * 2 + 25] {
                let m: Vec<_> = (0..n * MELS).map(|i| (i / MELS) as f32).collect();
                let features = |r: std::ops::Range<usize>| m[r.start * MELS..r.end * MELS].to_vec();
                let y = stitch(frames, n, features, |x| {
                    Some(x.iter().step_by(MELS).copied().collect())
                })
                .unwrap();
                assert_eq!(y, (0..n).map(|i| i as f32).collect::<Vec<_>>());
                assert!(stitch(frames, n, features, |_| None).is_none());
            }
        }
        assert!(song(&clicks(), 1500, &|| false).is_none());
    }
}

#[cfg(test)]
mod priority_tests {
    use super::*;

    #[test]
    fn background_holders_are_asked_to_stop_and_never_queue() {
        let _turn = crate::test_turn();
        let (held, is_held) = std::sync::mpsc::channel();
        let background = std::thread::spawn(move || {
            in_background(|| {
                let _permit = loop {
                    if let Some(permit) = admit() {
                        break permit;
                    }
                };
                // A second background caller is refused, not queued.
                assert!(admit().is_none());
                held.send(()).unwrap();
                while !foreground_waiting() {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            })
        });
        is_held.recv().unwrap();
        assert!(admit().is_some());
        background.join().unwrap();
        assert!(!foreground_waiting());
    }
}
