//! A second decoder over the contiguous prefix of native playback's temporary file.
//! Never read or seek StreamDownload here: that could change playback's HTTP requests.
use crate::{
    native_output::build_native_decoder, observed_analysis::ObservedAnalysis, stream_analysis::*,
};
use rodio::Source;
use std::{
    fs::File,
    io::{self, BufReader, Read, Seek, SeekFrom},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, Weak,
    },
    thread,
    time::Duration,
};

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    bins: Vec<Option<StreamWaveformBin>>,
    beat_grid: Option<BeatGridMeasurement>,
    complete: bool,
}

pub(crate) struct Job {
    source_id: String,
    generation: u64,
    duration: f64,
    resource: AnalysisResource,
    manager: Weak<ObservedAnalysis>,
    preview: Mutex<Option<Preview>>,
}

// At most the current and gapless successor. A replacement, even with the
// same generation, revokes the old worker's weak reference.
#[derive(Default)]
pub(crate) struct Slots(Mutex<Vec<Arc<Job>>>);
impl Slots {
    pub fn register(
        &self,
        generation: u64,
        source_id: &str,
        resource: AnalysisResource,
        duration: f64,
        manager: Weak<ObservedAnalysis>,
        cached: Option<&WholeTrackAnalysis>,
    ) {
        let Ok(mut slots) = self.0.lock() else { return };
        slots.retain(|s| s.generation != generation);
        if !(8.0..=MAX_TRACK_SECONDS).contains(&duration) {
            return;
        }
        if slots.len() >= 2 {
            slots.remove(0);
        }
        let preview = cached.and_then(|r| {
            Some(Preview {
                bins: r
                    .waveform
                    .as_ref()?
                    .bins
                    .iter()
                    .cloned()
                    .map(Some)
                    .collect(),
                beat_grid: r.beat_grid.clone(),
                complete: true,
            })
        });
        slots.push(Arc::new(Job {
            source_id: source_id.to_owned(),
            generation,
            duration,
            resource,
            manager,
            preview: Mutex::new(preview),
        }));
    }
    pub fn pending(&self, generation: u64) -> Option<Weak<Job>> {
        let slots = self.0.lock().ok()?;
        let job = slots.iter().find(|s| s.generation == generation)?;
        if job
            .preview
            .lock()
            .ok()?
            .as_ref()
            .is_some_and(|p| p.complete)
        {
            return None;
        }
        Some(Arc::downgrade(job))
    }
    pub fn preview(&self, generation: u64, duration: f64) -> Option<Preview> {
        let slots = self.0.lock().ok()?;
        let job = slots
            .iter()
            .find(|s| s.generation == generation && (s.duration - duration).abs() < 1.0)?;
        let result = job.preview.lock().ok()?.clone();
        result
    }
}

// Playable milliseconds, synthetic silence count and device underrun count.
// Called on the optional worker only, never from the mixer.
pub(crate) type Reserve = Arc<dyn Fn() -> (u64, u64, u64) + Send + Sync>;
const POLL: Duration = Duration::from_millis(10);

#[derive(Default)]
struct Gate {
    running: bool,
    faults: (u64, u64),
    recover_at: Option<std::time::Instant>,
}
impl Gate {
    fn ready(
        &mut self,
        (ms, silence, underruns): (u64, u64, u64),
        now: std::time::Instant,
    ) -> bool {
        if self.faults != (silence, underruns) {
            self.faults = (silence, underruns);
            self.recover_at = Some(now + Duration::from_millis(250));
        }
        self.running = !self.recover_at.is_some_and(|until| now < until)
            && ms >= if self.running { 125 } else { 250 };
        self.running
    }
}

#[derive(Clone)]
struct Owner {
    job: Weak<Job>,
    cancel: Arc<AtomicBool>,
    reserve: Reserve,
    gate: Arc<Mutex<Gate>>,
}
impl Owner {
    fn ready(&self) -> bool {
        self.gate
            .lock()
            .is_ok_and(|mut gate| gate.ready((self.reserve)(), std::time::Instant::now()))
    }
    fn wait(&self) -> bool {
        // A drained queue at natural EOF may never refill. Do not pin
        // the process-wide worker or its PCM indefinitely.
        let start = std::time::Instant::now();
        while self.active() && start.elapsed() < Duration::from_secs(30) {
            if self.ready() {
                return true;
            }
            thread::sleep(POLL);
        }
        false
    }

    fn active(&self) -> bool {
        !self.cancel.load(Ordering::Acquire) && self.job.strong_count() != 0
    }
}

struct Prefix {
    file: File,
    length: u64,
    available: Arc<AtomicU64>,
    owner: Owner,
}
impl Seek for Prefix {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        match pos {
            SeekFrom::End(offset) => self.file.seek(SeekFrom::Start(
                self.length
                    .checked_add_signed(offset)
                    .ok_or(io::ErrorKind::InvalidInput)?,
            )),
            other => self.file.seek(other),
        }
    }
}
impl Read for Prefix {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let pos = self.file.stream_position()?;
        if pos >= self.length || buf.is_empty() {
            return Ok(0);
        }
        for _ in 0..3000 {
            if !self.owner.wait() {
                break;
            }
            let end = self.available.load(Ordering::Acquire).min(self.length);
            if pos < end {
                let n = (end - pos).min(buf.len() as u64) as usize;
                return self.file.read(&mut buf[..n]);
            }
            thread::sleep(POLL);
        }
        Err(io::ErrorKind::TimedOut.into())
    }
}

pub(crate) fn start(
    job: Weak<Job>,
    file: Option<File>,
    length: Option<u64>,
    available: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
    reserve: Reserve,
) -> Option<thread::JoinHandle<()>> {
    let file = file?;
    let length = length.filter(|n| *n > 0 && *n <= MAX_ASSET_BYTES)?;
    let owner = Owner {
        job,
        cancel,
        reserve,
        gate: Default::default(),
    };
    thread::Builder::new()
        .name("burrata-stream-ahead".into())
        .spawn(move || {
            #[cfg(any(target_os = "linux", target_os = "android"))]
            // SAFETY: Linux applies priority to the calling thread only.
            let lowered = unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, 19) == 0 };
            #[cfg(target_os = "macos")]
            let lowered = unsafe {
                unsafe extern "C" {
                    fn pthread_set_qos_class_self_np(class: u32, relative_priority: i32) -> i32;
                }
                const QOS_CLASS_BACKGROUND: u32 = 0x09;
                pthread_set_qos_class_self_np(QOS_CLASS_BACKGROUND, 0) == 0
            };
            #[cfg(windows)]
            let lowered = {
                #[link(name = "kernel32")]
                unsafe extern "system" {
                    fn GetCurrentThread() -> *mut std::ffi::c_void;
                    fn SetThreadPriority(handle: *mut std::ffi::c_void, priority: i32) -> i32;
                }
                unsafe { SetThreadPriority(GetCurrentThread(), -15) != 0 }
            };
            #[cfg(not(any(
                target_os = "linux",
                target_os = "android",
                target_os = "macos",
                windows
            )))]
            let lowered = false;
            if !lowered {
                static WARN: std::sync::Once = std::sync::Once::new();
                WARN.call_once(|| {
                    eprintln!("Stream analysis priority unavailable, using slower pacing")
                });
            }
            // Serialize the two PCM lanes even when tracks are rapidly skipped.
            static WORKER: Mutex<()> = Mutex::new(());
            let _worker = loop {
                if !owner.wait() {
                    return;
                }
                match WORKER.try_lock() {
                    Ok(worker) => break worker,
                    Err(std::sync::TryLockError::WouldBlock) if owner.active() => {
                        thread::sleep(POLL)
                    }
                    _ => return,
                }
            };
            if !owner.active() {
                return;
            }
            let reader = Prefix {
                file,
                length,
                available,
                owner: owner.clone(),
            };
            let Some(record) = decode(reader, lowered) else {
                return;
            };
            if !owner.active() {
                return;
            }
            if let Some(job) = owner.job.upgrade() {
                if let Some(manager) = job.manager.upgrade() {
                    manager.complete_ahead(job.generation, &job.source_id, &record);
                }
                if let (Some(wave), Ok(mut slot)) = (record.waveform, job.preview.lock()) {
                    *slot = Some(Preview {
                        bins: wave.bins.into_iter().map(Some).collect(),
                        beat_grid: record.beat_grid,
                        complete: true,
                    });
                }
            }
        })
        .ok()
}

fn decode(reader: Prefix, lowered: bool) -> Option<WholeTrackAnalysis> {
    let owner = reader.owner.clone();
    let job = owner.job.upgrade()?;
    let (generation, duration, resource) = (job.generation, job.duration, job.resource.clone());
    drop(job);
    let length = reader.length;
    let available = reader.available.clone();
    let mut decoder = build_native_decoder(BufReader::new(Box::new(reader)), Some(length)).ok()?;
    let failure = decoder.failure_handle();
    let rate = decoder.sample_rate().get();
    let channels = decoder.channels().get();
    if !(8000..=192000).contains(&rate) || channels > 8 {
        return None;
    }
    let rounded = duration.fract() == 0.0;
    let mut capture = if rounded {
        WholeTrackCapture::new_with_rounded_duration(generation, resource, duration, 0.0, true)
    } else {
        WholeTrackCapture::new_with_waveform(generation, resource, duration, 0.0)
    }
    .ok()?;
    capture.budget_pcm(ahead_pcm_limit())?;
    let mut pcm = Vec::with_capacity(1024 * channels as usize);
    let mut frames = 0u64;
    let mut publish = 1.0;
    let mut estimate = 8.0;
    let mut grid = None;
    loop {
        if !owner.wait() {
            return None;
        }
        pcm.clear();
        pcm.extend(decoder.by_ref().take(1024 * channels as usize));
        if pcm.is_empty() {
            break;
        }
        if !owner.wait() {
            return None;
        }
        frames += (pcm.len() / channels as usize) as u64;
        let end = frames as f64 / rate as f64;
        capture
            .push(PcmBatch {
                generation,
                sample_rate: rate,
                channels,
                end_position_seconds: end,
                interleaved: &pcm,
            })
            .ok()?;
        if end >= estimate && grid.is_none() && estimate <= 32.0 {
            if !owner.wait() {
                return None;
            }
            grid = capture.preview_grid();
            estimate *= 2.0;
            publish = end;
        }
        if end >= publish {
            let preview = Preview {
                bins: capture.preview_bins()?,
                beat_grid: grid.clone(),
                complete: false,
            };
            *owner.job.upgrade()?.preview.lock().ok()? = Some(preview);
            publish = end + 1.0;
        }
        if lowered {
            thread::yield_now();
        } else {
            thread::sleep(Duration::from_millis(2));
        }
    }
    if !owner.wait()
        || available.load(Ordering::Acquire) < length
        || failure.is_some_and(|f| f.lock().map_or(true, |v| v.is_some()))
    {
        return None;
    }
    drop(decoder);
    let end = frames as f64 / rate as f64;
    let now = chrono::Utc::now().to_rfc3339();
    capture.finish_ahead(end, now, || owner.wait()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    fn resource() -> AnalysisResource {
        AnalysisResource::Stream {
            recording_id: "fixture".into(),
            provider: "youtube".into(),
            source_identity_sha256: stream_source_identity_digest("youtube", "fixture").unwrap(),
            audio_variant_sha256: None,
        }
    }

    #[test]
    fn missing_storage_or_length_keeps_observer_only() {
        let slots = Slots::default();
        slots.register(7, "fixture", resource(), 32., Weak::new(), None);
        for (file, length) in [
            (None, Some(100)),
            (Some(tempfile::tempfile().unwrap()), None),
        ] {
            assert!(start(
                slots.pending(7).unwrap(),
                file,
                length,
                Arc::default(),
                Arc::default(),
                Arc::new(|| (500, 0, 0))
            )
            .is_none());
        }
        assert!(slots.preview(7, 32.).is_none());
    }

    #[test]
    fn suspend_until_refilled_and_underruns_settle() {
        let mut gate = Gate::default();
        let now = std::time::Instant::now();
        assert!(!gate.ready((200, 0, 0), now));
        assert!(gate.ready((250, 0, 0), now));
        assert!(gate.ready((150, 0, 0), now));
        assert!(!gate.ready((124, 0, 0), now));
        assert!(!gate.ready((200, 0, 0), now));
        assert!(gate.ready((300, 0, 0), now));
        assert!(!gate.ready((300, 1, 0), now));
        let later = now + Duration::from_millis(250);
        assert!(gate.ready((300, 1, 0), later));
        assert!(!gate.ready((300, 1, 1), later));
        assert!(gate.ready((300, 1, 1), later + Duration::from_millis(250)));
    }

    #[test]
    fn cancel_during_wait() {
        for ms in [0, 500] {
            let slots = Slots::default();
            slots.register(7, "fixture", resource(), 32., Weak::new(), None);
            let cancel = Arc::new(AtomicBool::new(false));
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            let owner = Owner {
                job: slots.pending(7).unwrap(),
                cancel: cancel.clone(),
                reserve: Arc::new(move || {
                    let _ = tx.try_send(());
                    (ms, 0, 0)
                }),
                gate: Default::default(),
            };
            let mut reader = Prefix {
                file: tempfile::tempfile().unwrap(),
                length: 100,
                available: Arc::default(),
                owner,
            };
            let worker = thread::spawn(move || reader.read(&mut [0; 8]));
            rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let now = std::time::Instant::now();
            cancel.store(true, Ordering::Release);
            assert!(worker.join().unwrap().is_err());
            eprintln!("reserve {}ms cancel to join {:?}", ms, now.elapsed());
            assert!(now.elapsed() < Duration::from_millis(250));
        }
    }

    #[test]
    fn cancel_during_decode_after_first_preview() {
        let slots = Slots::default();
        slots.register(7, "fixture", resource(), 32., Weak::new(), None);
        let mut file = tempfile::NamedTempFile::new().unwrap();
        let wav = crate::native_output::tests::pcm_wav(44100, 1, 32);
        let length = wav.len() as u64;
        file.write_all(&wav).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let job = slots.pending(7).unwrap();
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let worker = start(
            job.clone(),
            Some(file.reopen().unwrap()),
            Some(length),
            Arc::new(AtomicU64::new(length)),
            cancel.clone(),
            Arc::new(move || {
                if job
                    .upgrade()
                    .is_some_and(|j| j.preview.lock().unwrap().is_some())
                {
                    let _ = tx.try_send(());
                }
                (500, 0, 0)
            }),
        )
        .unwrap();
        rx.recv_timeout(Duration::from_secs(45)).unwrap();
        let now = std::time::Instant::now();
        cancel.store(true, Ordering::Release);
        worker.join().unwrap();
        eprintln!("decode cancel to join {:?}", now.elapsed());
        assert!(now.elapsed() < Duration::from_millis(500));
        assert!(!slots.preview(7, 32.).unwrap().complete);
    }

    #[test]
    fn track_change_revokes_waiting_reader() {
        let slots = Slots::default();
        slots.register(7, "fixture", resource(), 32., Weak::new(), None);
        let cancel = Arc::new(AtomicBool::new(false));
        let owner = Owner {
            job: slots.pending(7).unwrap(),
            cancel: cancel.clone(),
            reserve: Arc::new(|| (500, 0, 0)),
            gate: Default::default(),
        };
        let worker = start(
            owner.job.clone(),
            Some(tempfile::tempfile().unwrap()),
            Some(100),
            Arc::default(),
            cancel.clone(),
            owner.reserve.clone(),
        )
        .unwrap();
        assert!(owner.active());
        cancel.store(true, Ordering::Release);
        assert!(!owner.active());
        worker.join().unwrap();
        slots.register(7, "fixture", resource(), 32., Weak::new(), None);
        assert!(owner.job.upgrade().is_none());
        assert!(slots.preview(7, 32.).is_none());
    }

    // Run this fixture alone for a process CPU and high-water RSS receipt.
    #[cfg(target_os = "linux")]
    fn usage() -> (f64, i64) {
        let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
        // SAFETY: getrusage initializes the out parameter on success.
        assert_eq!(
            unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) },
            0
        );
        let usage = unsafe { usage.assume_init() };
        let ms = (usage.ru_utime.tv_sec + usage.ru_stime.tv_sec) as f64 * 1000.
            + (usage.ru_utime.tv_usec + usage.ru_stime.tv_usec) as f64 / 1000.;
        (ms, usage.ru_maxrss as i64)
    }

    #[test]
    fn growing_prefix_publishes_grid_before_eof_then_caches() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(crate::open_test_store(&dir.path().join("library.sqlite")).unwrap());
        let manager = ObservedAnalysis::new(store.clone());
        let slots = Slots::default();
        slots.register(
            7,
            "fixture",
            resource(),
            32.,
            Arc::downgrade(&manager),
            None,
        );
        let mut file = tempfile::NamedTempFile::new().unwrap();
        let rate = 44100;
        let mut wav = crate::native_output::tests::pcm_wav(rate, 1, 32);
        for (i, sample) in wav[44..].chunks_exact_mut(2).enumerate() {
            let t = (i % (rate as usize / 2)) as f64 / rate as f64;
            let v = (30000. * (std::f64::consts::TAU * 80. * t).sin() * (-t / 0.04).exp()) as i16;
            sample.copy_from_slice(&v.to_le_bytes());
        }
        let length = wav.len() as u64;
        file.write_all(&wav).unwrap();
        drop(wav);
        #[cfg(target_os = "linux")]
        let before = usage();
        let available = Arc::new(AtomicU64::new(length * 2 / 3));
        let worker = start(
            slots.pending(7).unwrap(),
            Some(file.reopen().unwrap()),
            Some(length),
            available.clone(),
            Arc::default(),
            Arc::new(|| (500, 0, 0)),
        )
        .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(45);
        loop {
            if let Some(preview) = slots.preview(7, 32.).filter(|p| p.beat_grid.is_some()) {
                assert!(!preview.complete);
                assert!(preview.bins[0].is_some() && preview.bins.last().unwrap().is_none());
                assert!(manager.cached_resource(&resource()).is_none());
                break;
            }
            assert!(std::time::Instant::now() < deadline, "missing partial grid");
            thread::sleep(Duration::from_millis(25));
        }
        available.store(length, Ordering::Release);
        worker.join().unwrap();
        #[cfg(target_os = "linux")]
        {
            let after = usage();
            eprintln!(
                "32s mono 44.1kHz fixture: {:.1} ms CPU, peak RSS {} -> {} KiB",
                after.0 - before.0,
                before.1,
                after.1
            );
        }
        assert!(slots.preview(7, 32.).unwrap().complete);
        let replay = ObservedAnalysis::new(store);
        let track = burrata_core::models::Track {
            id: "fixture".into(),
            ..Default::default()
        };
        let cached = replay
            .cached_stream_media(&track, "youtube", "fixture", 32., None)
            .unwrap();
        assert!(cached.beat_grid.is_some() && cached.waveform.is_some());
        slots.register(
            8,
            "fixture",
            resource(),
            32.,
            Arc::downgrade(&replay),
            Some(&cached),
        );
        assert!(slots.pending(8).is_none());
        assert!(slots.preview(8, 32.).unwrap().complete);
    }
}
