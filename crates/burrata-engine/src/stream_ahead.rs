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

#[derive(Clone)]
struct Owner {
    job: Weak<Job>,
    cancel: Arc<AtomicBool>,
}
impl Owner {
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
        for _ in 0..600 {
            if !self.owner.active() {
                break;
            }
            let end = self.available.load(Ordering::Acquire).min(self.length);
            if pos < end {
                let n = (end - pos).min(buf.len() as u64) as usize;
                return self.file.read(&mut buf[..n]);
            }
            thread::sleep(Duration::from_millis(50));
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
) -> Option<thread::JoinHandle<()>> {
    let file = file?;
    let length = length.filter(|n| *n > 0 && *n <= MAX_ASSET_BYTES)?;
    let owner = Owner { job, cancel };
    thread::Builder::new()
        .name("burrata-stream-ahead".into())
        .spawn(move || {
            #[cfg(any(target_os = "linux", target_os = "android"))]
            // SAFETY: Linux applies priority to the calling thread only.
            unsafe {
                libc::setpriority(libc::PRIO_PROCESS, 0, 19);
            }
            #[cfg(target_os = "macos")]
            unsafe {
                unsafe extern "C" {
                    fn pthread_set_qos_class_self_np(class: u32, relative_priority: i32) -> i32;
                }
                const QOS_CLASS_BACKGROUND: u32 = 0x09;
                pthread_set_qos_class_self_np(QOS_CLASS_BACKGROUND, 0);
            }
            #[cfg(windows)]
            {
                #[link(name = "kernel32")]
                unsafe extern "system" {
                    fn GetCurrentThread() -> *mut std::ffi::c_void;
                    fn SetThreadPriority(handle: *mut std::ffi::c_void, priority: i32) -> i32;
                }
                unsafe {
                    SetThreadPriority(GetCurrentThread(), -15);
                }
            }
            // Serialize the two PCM lanes even when tracks are rapidly skipped.
            static WORKER: Mutex<()> = Mutex::new(());
            let _worker = loop {
                match WORKER.try_lock() {
                    Ok(worker) => break worker,
                    Err(std::sync::TryLockError::WouldBlock) if owner.active() => {
                        thread::sleep(Duration::from_millis(50))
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
            let Some(record) = decode(reader) else { return };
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

fn decode(reader: Prefix) -> Option<WholeTrackAnalysis> {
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
    let mut pcm = Vec::with_capacity(4096 * channels as usize);
    let mut frames = 0u64;
    let mut publish = 1.0;
    let mut estimate = 8.0;
    let mut grid = None;
    while owner.active() {
        pcm.clear();
        pcm.extend(decoder.by_ref().take(4096 * channels as usize));
        if pcm.is_empty() {
            break;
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
        if frames == (pcm.len() / channels as usize) as u64 {
            capture.reserve_pcm()?;
        }
        if end >= estimate && grid.is_none() && estimate <= 32.0 {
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
    }
    if !owner.active()
        || available.load(Ordering::Acquire) < length
        || failure.is_some_and(|f| f.lock().map_or(true, |v| v.is_some()))
    {
        return None;
    }
    drop(decoder);
    let end = frames as f64 / rate as f64;
    let now = chrono::Utc::now().to_rfc3339();
    capture.finish_ahead(end, now, || owner.active()).ok()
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
                Arc::default()
            )
            .is_none());
        }
        assert!(slots.preview(7, 32.).is_none());
    }

    #[test]
    fn track_change_revokes_waiting_reader() {
        let slots = Slots::default();
        slots.register(7, "fixture", resource(), 32., Weak::new(), None);
        let cancel = Arc::new(AtomicBool::new(false));
        let owner = Owner {
            job: slots.pending(7).unwrap(),
            cancel: cancel.clone(),
        };
        let worker = start(
            owner.job.clone(),
            Some(tempfile::tempfile().unwrap()),
            Some(100),
            Arc::default(),
            cancel.clone(),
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
