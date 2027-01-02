//! Optional analysis over the playback file prefix or one finite FFmpeg stream.
//! Never read or seek StreamDownload here: that could change playback's HTTP requests.
use crate::{
    beat_reuse::Versions, native_output::build_native_decoder, observed_analysis::ObservedAnalysis,
    stream_analysis::*,
};
use rodio::Source;
use std::{
    collections::HashMap,
    fs::File,
    io::{self, BufReader, Read, Seek, SeekFrom},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Arc, Condvar, Mutex, OnceLock, Weak,
    },
    thread,
    time::{Duration, Instant},
};

/// A visible waveform/beat view holds a lease that expires unless renewed, so
/// a vanished client (closed tab, dropped connection) cannot keep analysis on.
pub const DEMAND_LEASE: Duration = Duration::from_secs(45);
const MAX_LEASES: usize = 128;
const RECLAIM_AFTER: Duration = Duration::from_secs(20);
const PERMIT_REFRESH: Duration = Duration::from_millis(250);

/// Which clients currently show something that consumes look-ahead analysis.
/// With no lease the look-ahead stays parked (default: not active).
#[derive(Default)]
pub struct Demand {
    leases: Mutex<HashMap<String, Instant>>,
    changed: Condvar,
    timer: OnceLock<thread::Thread>,
    always: bool,
    #[cfg(test)]
    idle_limit: Option<Duration>,
    #[cfg(test)]
    refill_limit: Option<Duration>,
    #[cfg(test)]
    stall_limit: Option<Duration>,
    #[cfg(test)]
    pcm_limit: Option<usize>,
    #[cfg(test)]
    wakes: AtomicU64,
}
impl Demand {
    #[cfg(test)]
    fn always() -> Arc<Self> {
        Arc::new(Self {
            always: true,
            ..Default::default()
        })
    }
    fn wake(&self) {
        let _guard = self.leases.lock().unwrap_or_else(|e| e.into_inner());
        self.changed.notify_all();
    }

    pub fn set(&self, client: &str, active: bool, now: Instant) {
        let mut leases = self.leases.lock().unwrap_or_else(|e| e.into_inner());
        leases.retain(|_, expiry| *expiry > now);
        if active {
            if leases.len() >= MAX_LEASES && !leases.contains_key(client) {
                if let Some(oldest) = leases
                    .iter()
                    .min_by_key(|(_, expiry)| **expiry)
                    .map(|(id, _)| id.clone())
                {
                    leases.remove(&oldest);
                }
            }
            leases.insert(client.to_owned(), now + DEMAND_LEASE);
        } else {
            leases.remove(client);
        }
        self.changed.notify_all();
        if let Some(timer) = self.timer.get() {
            timer.unpark();
        }
    }

    // Bridge cancellation from the mixer without taking the leases mutex on
    // the audio thread. An unpark token survives a race with entering park.
    fn reap(&self) {
        loop {
            let next = {
                let mut leases = self.leases.lock().unwrap_or_else(|e| e.into_inner());
                leases.retain(|_, expiry| *expiry > Instant::now());
                self.changed.notify_all();
                leases.values().min().copied()
            };
            match next {
                Some(deadline) => {
                    thread::park_timeout(deadline.saturating_duration_since(Instant::now()))
                }
                None => thread::park(),
            }
        }
    }
    /// The highest level that an open beat view of this generation asks for.
    fn beat_level(&self, generation: u64) -> Option<usize> {
        let now = Instant::now();
        let leases = self.leases.lock().unwrap_or_else(|e| e.into_inner());
        leases
            .iter()
            .filter(|(_, expiry)| **expiry > now)
            .filter_map(|(id, _)| beat_level(id, generation))
            .max()
    }
    pub fn active(&self, now: Instant) -> bool {
        self.always
            || self
                .leases
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .values()
                .any(|expiry| *expiry > now)
    }
}

static DEMAND: OnceLock<Arc<Demand>> = OnceLock::new();
pub fn demand() -> &'static Arc<Demand> {
    DEMAND.get_or_init(|| {
        let registry = Arc::new(Demand::default());
        let timer = registry.clone();
        if let Ok(handle) = thread::Builder::new()
            .name("waveform-leases".into())
            .spawn(move || timer.reap())
        {
            let _ = registry.timer.set(handle.thread().clone());
        }
        registry
    })
}

/// What an open beat view asks for: `LIGHT`, or the model's frames of context.
const LIGHT: usize = 1;
const BEST: usize = 1000;

/// Beat views put the playing generation and the mode in their client id, so
/// ordinary waveform consumers cannot start inference. App.svelte builds it:
/// `beats-<generation>-<mode>-<client>`.
fn beat_level(id: &str, generation: u64) -> Option<usize> {
    use burrata_core::models::BeatDetectionMode::{Accurate, Balanced};
    let (owner, rest) = id.strip_prefix("beats-")?.split_once('-')?;
    if owner.parse() != Ok(generation) {
        return None;
    }
    match rest.split('-').next()? {
        "light" => Some(LIGHT),
        "balanced" => Balanced.model_context(),
        "accurate" => Accurate.model_context(),
        _ => None,
    }
}

/// A beat view of this generation that uses the model is open.
pub(crate) fn beat_visible(generation: u64) -> bool {
    demand().beat_level(generation) > Some(LIGHT)
}

/// Record that `client` does (or no longer does) show a waveform or beat view.
pub fn set_waveform_demand(client: &str, active: bool) {
    demand().set(client, active, Instant::now());
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    bins: Vec<Option<StreamWaveformBin>>,
    beat_grid: Option<BeatGridMeasurement>,
    complete: bool,
}

pub(crate) struct Job {
    remote_started: AtomicBool,
    unavailable: AtomicBool,
    /// A worker for this song exists. It may be waiting for a view.
    working: AtomicBool,
    /// The song came with stored beats.
    saved_beats: bool,
    wake: OnceLock<Weak<Demand>>,
    source_id: String,
    generation: AtomicU64,
    /// When a seek last changed the generation.
    rebound: Mutex<Option<Instant>>,
    /// Highest beat level already tried, whatever came of it. A view must ask
    /// for more to start another pass over the song.
    attempted: AtomicUsize,
    session: OnceLock<Weak<crate::native_output::DecoderSession>>,
    duration: f64,
    resource: AnalysisResource,
    /// `resource` with its encoding, once that is known for certain.
    audio: OnceLock<AnalysisResource>,
    manager: Weak<ObservedAnalysis>,
    preview: Mutex<Option<Preview>>,
}

impl Drop for Job {
    fn drop(&mut self) {
        if let Some(demand) = self.wake.get().and_then(Weak::upgrade) {
            if let Some(timer) = demand.timer.get() {
                timer.unpark()
            } else {
                demand.wake()
            }
        }
    }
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
        slots.retain(|s| s.generation.load(Ordering::Relaxed) != generation);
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
        let attempted = cached
            .and_then(|r| r.beat_grid.as_ref())
            .map_or(0, |g| g.model_frames().unwrap_or(LIGHT));
        slots.push(Arc::new(Job {
            remote_started: AtomicBool::new(false),
            unavailable: AtomicBool::new(false),
            working: AtomicBool::new(false),
            saved_beats: cached.is_some_and(|r| r.beat_grid.is_some()),
            wake: Default::default(),
            source_id: source_id.to_owned(),
            generation: AtomicU64::new(generation),
            rebound: Mutex::new(None),
            attempted: AtomicUsize::new(attempted),
            session: OnceLock::new(),
            duration,
            resource,
            audio: OnceLock::new(),
            manager,
            preview: Mutex::new(preview),
        }));
    }
    pub fn name_audio(&self, generation: u64, audio: AnalysisResource) {
        let Ok(slots) = self.0.lock() else { return };
        for job in slots.iter() {
            if job.generation.load(Ordering::Relaxed) == generation {
                let _ = job.audio.set(audio.clone());
            }
        }
    }
    // Queue generations change on seek. Keep the same job, including
    // any complete preview and the one-shot independent read claim.
    pub fn bind_session(
        &self,
        generation: u64,
        session: &Arc<crate::native_output::DecoderSession>,
    ) {
        let Ok(slots) = self.0.lock() else { return };
        let weak = Arc::downgrade(session);
        for job in slots.iter() {
            if job.session.get().is_some_and(|old| old.ptr_eq(&weak)) {
                if job.generation.swap(generation, Ordering::Relaxed) != generation {
                    *job.rebound.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
                }
                return;
            }
            if job.generation.load(Ordering::Relaxed) == generation {
                let _ = job.session.set(weak);
                return;
            }
        }
    }

    pub fn pending_for_source(
        &self,
        generation: u64,
        source: &crate::native_output::AudioSource,
    ) -> Option<Weak<Job>> {
        // Both queued PCM and the independent reader need this handle.
        // Revoke registration too so snapshots cannot report pending forever.
        if source.cenc.is_some()
            || !crate::native_output::is_finite_hls(source)
                && (source.input.to_ascii_lowercase().contains(".m3u8")
                    || source
                        .decoder_hint
                        .as_ref()
                        .and_then(|hint| hint.mime_type.as_deref())
                        .is_some_and(|mime| mime.to_ascii_lowercase().contains("mpegurl")))
        {
            self.0
                .lock()
                .ok()?
                .retain(|job| job.generation.load(Ordering::Relaxed) != generation);
            return None;
        }
        self.pending(generation)
    }

    /// Whole-song beats of this generation are there or on their way.
    pub fn covers(&self, generation: u64) -> bool {
        self.covers_for(generation, demand())
    }

    fn covers_for(&self, generation: u64, views: &Demand) -> bool {
        let job = self.0.lock().ok().and_then(|slots| {
            let mut jobs = slots.iter();
            jobs.find(|job| job.generation.load(Ordering::Relaxed) == generation)
                .cloned()
        });
        let Some(job) = job else { return false };
        // Before the preview: a worker leaves its result there and then ends.
        let working = job.working.load(Ordering::Acquire);
        let (complete, beats) = job.preview.lock().map_or((false, false), |preview| {
            preview
                .as_ref()
                .filter(|p| p.complete)
                .map_or((false, false), |p| (true, p.beat_grid.is_some()))
        });
        if beats || job.saved_beats {
            return true;
        }
        // After a pass without beats, only a view that asks for more starts another.
        let more =
            !complete || views.beat_level(generation) > Some(job.attempted.load(Ordering::Relaxed));
        working && more && job.manager.upgrade().is_none_or(|m| m.ahead_enabled())
    }

    pub fn pending(&self, generation: u64) -> Option<Weak<Job>> {
        let slots = self.0.lock().ok()?;
        let job = slots
            .iter()
            .find(|s| s.generation.load(Ordering::Relaxed) == generation)?;
        // Setting off: never start (no reopened handle, no worker thread).
        if job.manager.upgrade().is_some_and(|m| !m.ahead_enabled()) {
            return None;
        }
        if job.preview.lock().ok()?.as_ref().is_some_and(|p| {
            p.complete
                && p.beat_grid
                    .as_ref()
                    .is_some_and(|g| g.model_frames() == Some(1500))
        }) {
            return None;
        }
        Some(Arc::downgrade(job))
    }
    pub fn attach(&self, result: &mut crate::pcm_tap::ObservedWaveform, start: f64) {
        match self.lookup(result.generation, start, result.duration_seconds, demand()) {
            Ok(preview) => result.ahead = Some(preview),
            Err(reason) => result.ahead_reason = Some(reason),
        }
    }

    fn lookup(
        &self,
        generation: u64,
        start: f64,
        duration: f64,
        views: &Demand,
    ) -> Result<Preview, &'static str> {
        if start != 0.0 {
            return Err("not-eligible");
        }
        let job = self
            .0
            .lock()
            .map_err(|_| "unavailable")?
            .iter()
            .find(|s| s.generation.load(Ordering::Relaxed) == generation)
            .cloned()
            .ok_or("not-eligible")?;
        if (job.duration - duration).abs() >= 1.0 {
            return Err("duration-mismatch");
        }
        if let Some(preview) = job.preview.lock().map_err(|_| "unavailable")?.clone() {
            return Ok(preview);
        }
        if job.manager.upgrade().is_some_and(|m| !m.ahead_enabled()) {
            return Err("disabled");
        }
        if !views.active(Instant::now()) {
            return Err("no-demand");
        }
        if job.unavailable.load(Ordering::Acquire) {
            return Err("unavailable");
        }
        Err("pending")
    }

    #[cfg(test)]
    pub fn preview(&self, generation: u64, duration: f64) -> Option<Preview> {
        self.lookup(generation, 0., duration, demand()).ok()
    }
}

// Playable milliseconds, synthetic silence count and device underrun count.
// Called on the optional worker only, never from the mixer.
pub(crate) type Reserve = Arc<dyn Fn() -> (u64, u64, u64) + Send + Sync>;
const POLL: Duration = Duration::from_millis(10);
/// How long a playing track's output queue may stay unfilled before its worker
/// gives up. Paused time does not count: the queue cannot refill then.
const REFILL_LIMIT: Duration = Duration::from_secs(30);
const PAUSED_POLL: Duration = Duration::from_millis(250);
/// How long a view may take to renew its lease under a seek's new generation.
const LEASE_HANDOVER: Duration = Duration::from_secs(3);

#[derive(Default)]
struct Gate {
    reclaimed: bool,
    timed_out: bool,
    running: bool,
    faults: (u64, u64),
    recover_at: Option<std::time::Instant>,
    permit: Option<(Instant, bool)>,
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

/// FFmpeg owns its input, so there is no downloaded prefix to reopen.
/// Summarize only PCM already decoded for the output queue. Never wait on
/// a consumer, store raw audio, or promote this partial view to a cache hit.
#[derive(Default)]
pub(crate) struct QueuedPreview(Gate, Vec<Option<LevelStats>>);

impl QueuedPreview {
    pub fn push(
        &mut self,
        job: &Weak<Job>,
        reserve: &Reserve,
        start: f64,
        rate: u32,
        channels: u16,
        pcm: &[f32],
    ) {
        let now = Instant::now();
        if !self.0.ready(reserve(), now) {
            return;
        }
        let Some(demand) = DEMAND.get() else { return };
        if !demand
            .leases
            .try_lock()
            .is_ok_and(|leases| leases.values().any(|expiry| *expiry > now))
        {
            return;
        }
        let Some(job) = job.upgrade() else { return };
        if start >= job.duration {
            return;
        }
        let Ok(mut slot) = job.preview.try_lock() else {
            return;
        };
        let preview = slot.get_or_insert_with(|| Preview {
            bins: vec![None; STREAM_WAVEFORM_BINS],
            beat_grid: None,
            complete: false,
        });
        if !preview.complete {
            self.1.resize(STREAM_WAVEFORM_BINS, None);
            accumulate_waveform(&mut self.1, job.duration, start, rate, channels, pcm);
            let index = |t: f64| {
                ((t / job.duration * STREAM_WAVEFORM_BINS as f64) as usize)
                    .min(STREAM_WAVEFORM_BINS - 1)
            };
            let end = start + pcm.len() as f64 / f64::from(channels) / f64::from(rate);
            for i in index(start)..=index(end) {
                if let Some(b) = self.1[i] {
                    preview.bins[i] = Some(b.finish());
                }
            }
        }
    }
}

#[derive(Clone)]
struct Owner {
    job: Weak<Job>,
    cancel: Arc<AtomicBool>,
    reserve: Reserve,
    gate: Arc<Mutex<Gate>>,
    demand: Arc<Demand>,
}
pub(crate) fn cancel_analysis(flag: &AtomicBool) {
    flag.store(true, Ordering::Release);
    if let Some(timer) = DEMAND.get().and_then(|d| d.timer.get()) {
        timer.unpark();
    }
}
impl Owner {
    fn beat_grid_enabled(&self) -> bool {
        self.job
            .upgrade()
            .and_then(|job| job.manager.upgrade())
            .is_none_or(|m| m.beat_grid_enabled())
    }
    /// Setting on and a visible consumer. Re-evaluated at most every 250 ms so
    /// the decode loop does not touch the settings snapshot per block.
    fn permitted(&self) -> bool {
        let now = Instant::now();
        let Ok(mut gate) = self.gate.lock() else {
            return false;
        };
        if let Some((at, value)) = gate.permit {
            if value && now.duration_since(at) < PERMIT_REFRESH {
                return value;
            }
        }
        let enabled = self
            .job
            .upgrade()
            .and_then(|job| job.manager.upgrade())
            .is_none_or(|m| m.ahead_enabled());
        let value = enabled && self.demand.active(now);
        gate.permit = Some((now, value));
        value
    }
    fn paused(&self) -> bool {
        self.job.upgrade().is_some_and(|job| {
            job.session
                .get()
                .and_then(Weak::upgrade)
                .is_some_and(|session| session.paused())
        })
    }
    fn ready(&self) -> bool {
        let Some(job) = self.job.upgrade() else {
            return false;
        };
        let reserve = match job.session.get() {
            Some(session) => session
                .upgrade()
                .and_then(|s| s.ahead_reserve())
                .unwrap_or_default(),
            None => (self.reserve)(),
        };
        self.gate
            .lock()
            .is_ok_and(|mut gate| gate.ready(reserve, Instant::now()))
    }
    // With no capture there is no deadline. Demand changes and owner
    // retirement are the only reasons to wake up.
    fn await_view(&self, timeout: Option<Duration>) -> bool {
        // A completed waveform needs a second decode only for a beat level
        // not tried yet. Never hold a Job across a wait.
        let attempted = if timeout.is_none() {
            self.job.upgrade().and_then(|job| {
                let preview = job.preview.lock().ok()?;
                preview.as_ref().filter(|p| p.complete)?;
                Some(job.attempted.load(Ordering::Relaxed))
            })
        } else {
            None
        };
        let mut leases = self.demand.leases.lock().unwrap_or_else(|e| e.into_inner());
        let start = Instant::now();
        while self.active() {
            let beyond = attempted.and_then(|level| {
                let job = self.job.upgrade()?;
                Some((job.generation.load(Ordering::Relaxed), level))
            });
            if self.demand.always
                || leases.iter().any(|(id, expiry)| {
                    *expiry > Instant::now()
                        && beyond.is_none_or(|(generation, level)| {
                            beat_level(id, generation) > Some(level)
                        })
                })
            {
                return true;
            }
            leases = if let Some(limit) = timeout {
                let Some(left) = limit.checked_sub(start.elapsed()) else {
                    return false;
                };
                self.demand
                    .changed
                    .wait_timeout(leases, left)
                    .unwrap_or_else(|e| e.into_inner())
                    .0
            } else {
                self.demand
                    .changed
                    .wait(leases)
                    .unwrap_or_else(|e| e.into_inner())
            };
            #[cfg(test)]
            self.demand.wakes.fetch_add(1, Ordering::Relaxed);
        }
        false
    }

    /// The level open beat views ask for. A seek changes the generation and
    /// the view renews its lease a moment later, so allow for that gap.
    fn beat_level(&self) -> Option<usize> {
        loop {
            let job = self.job.upgrade()?;
            let level = self
                .demand
                .beat_level(job.generation.load(Ordering::Relaxed));
            let moved = job
                .rebound
                .lock()
                .is_ok_and(|at| at.is_some_and(|at| at.elapsed() < LEASE_HANDOVER));
            drop(job);
            if level.is_some() || !moved {
                return level;
            }
            thread::sleep(POLL);
        }
    }

    fn wait(&self) -> bool {
        self.wait_until_ready(true)
    }

    /// For the final analysis, which holds the shared song slot and the model:
    /// a pause leaves playback nothing to protect, so finish instead of waiting.
    fn wait_final(&self) -> bool {
        self.wait_until_ready(false)
    }

    fn wait_until_ready(&self, hold_paused: bool) -> bool {
        {
            let gate = self.gate.lock().unwrap();
            if gate.reclaimed || gate.timed_out {
                return false;
            }
        }
        // A drained queue at natural EOF may never refill. Do not pin
        // the process-wide worker or its PCM indefinitely.
        // Parked (no visible consumer, or setting off) is not an underrun:
        // keep the thread asleep without spending the 30 s refill budget.
        // A pause is not one either; giving up then would lose the track's
        // look-ahead for good, because a job starts only one worker.
        #[cfg(test)]
        let refill = self.demand.refill_limit.unwrap_or(REFILL_LIMIT);
        #[cfg(not(test))]
        let refill = REFILL_LIMIT;
        let mut start = Instant::now();
        while self.active() {
            if !self.permitted() {
                #[cfg(test)]
                let limit = self.demand.idle_limit.unwrap_or(RECLAIM_AFTER);
                #[cfg(not(test))]
                let limit = RECLAIM_AFTER;
                if !self.await_view(Some(limit)) {
                    self.gate.lock().unwrap().reclaimed = true;
                    return false;
                }
                if !self.permitted() {
                    return false;
                } // setting disabled
                start = Instant::now();
                continue;
            }
            if self.paused() {
                if !hold_paused {
                    return true;
                }
                start = Instant::now();
                thread::sleep(PAUSED_POLL);
                continue;
            }
            if start.elapsed() >= refill {
                self.gate.lock().unwrap().timed_out = true;
                break;
            }
            if self.ready() {
                return true;
            }
            thread::sleep(POLL);
        }
        false
    }

    fn active(&self) -> bool {
        let Some(job) = self.job.upgrade() else {
            return false;
        };
        match job.session.get() {
            Some(session) => session.upgrade().is_some_and(|s| !s.cancelled()),
            None => !self.cancel.load(Ordering::Acquire),
        }
    }
}

pub(crate) fn advance_prefix(prefix: &AtomicU64, state: &stream_download::StreamState) {
    // On range seeks prefetch reports 0..position even for a sparse file.
    // Only trust the bytes just written until the downloader merges ranges.
    let range = match state.phase {
        stream_download::StreamPhase::Prefetching { chunk_size, .. } => {
            state.current_position.saturating_sub(chunk_size as u64)..state.current_position
        }
        _ => state.current_chunk.clone(),
    };
    if range.start <= prefix.load(Ordering::Acquire) {
        prefix.fetch_max(range.end, Ordering::Release);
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
                let read = self.file.read(&mut buf[..n])?;
                if read == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                return Ok(read);
            }
            thread::sleep(POLL);
        }
        Err(io::ErrorKind::TimedOut.into())
    }
}

// The downloader owns the named file. Only a weak reference survives
// reclamation, so opening a fresh cursor never follows a stale path.
use stream_download::storage::{temp::tempfile::NamedTempFile, StorageProvider};

#[derive(Clone, Default)]
pub(crate) struct PlaybackStorage(Arc<OnceLock<Weak<NamedTempFile>>>);
pub(crate) struct PlaybackFile(Arc<NamedTempFile>);
impl Read for PlaybackFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.as_file().read(buf)
    }
}
impl Seek for PlaybackFile {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.0.as_file().seek(pos)
    }
}
impl StorageProvider for PlaybackStorage {
    type Reader = BufReader<PlaybackFile>;
    type Writer = File;
    fn into_reader_writer(self, _: Option<u64>) -> io::Result<(Self::Reader, Self::Writer)> {
        let file = Arc::new(NamedTempFile::new()?);
        let writer = file.reopen()?;
        let _ = self.0.set(Arc::downgrade(&file));
        Ok((BufReader::new(PlaybackFile(file)), writer))
    }
}
impl PlaybackStorage {
    fn open(&self) -> Option<File> {
        self.0.get()?.upgrade()?.reopen().ok()
    }
}

pub(crate) fn start(
    job: Weak<Job>,
    storage: PlaybackStorage,
    length: Option<u64>,
    available: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
    reserve: Reserve,
) -> Option<thread::JoinHandle<()>> {
    demand().timer.get()?; // No parked worker without its cancellation relay.
    start_with(
        job,
        move || storage.open(),
        length,
        available,
        cancel,
        reserve,
        demand().clone(),
    )
}

pub(crate) fn start_with(
    job: Weak<Job>,
    mut open: impl FnMut() -> Option<File> + Send + 'static,
    length: Option<u64>,
    available: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
    reserve: Reserve,
    demand: Arc<Demand>,
) -> Option<thread::JoinHandle<()>> {
    let length = length.filter(|n| *n > 0 && *n <= MAX_ASSET_BYTES)?;
    worker(job, cancel, reserve, demand, move |owner, lowered| {
        let reader = Prefix {
            file: open()?,
            length,
            available: available.clone(),
            owner: owner.clone(),
        };
        decode(reader, lowered)
    })
}

pub fn lower_priority() -> bool {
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
        WARN.call_once(|| eprintln!("Stream analysis priority unavailable, using slower pacing"));
    }
    lowered
}

/// Marks the song as being worked on until its worker ends, however it ends.
struct Working(Weak<Job>);
impl Working {
    fn new(job: &Weak<Job>) -> Self {
        if let Some(job) = job.upgrade() {
            job.working.store(true, Ordering::Release);
        }
        Self(job.clone())
    }
}
impl Drop for Working {
    fn drop(&mut self) {
        if let Some(job) = self.0.upgrade() {
            job.working.store(false, Ordering::Release);
        }
    }
}

fn worker(
    job: Weak<Job>,
    cancel: Arc<AtomicBool>,
    reserve: Reserve,
    demand: Arc<Demand>,
    mut run: impl FnMut(&Owner, bool) -> Option<WholeTrackAnalysis> + Send + 'static,
) -> Option<thread::JoinHandle<()>> {
    // A decoder reopen may offer another start while the worker is parked.
    job.upgrade()?.wake.set(Arc::downgrade(&demand)).ok()?;
    let owner = Owner {
        job,
        cancel,
        reserve,
        gate: Default::default(),
        demand,
    };
    let working = Working::new(&owner.job);
    thread::Builder::new()
        .name("burrata-stream-ahead".into())
        .stack_size(8 << 20)
        .spawn(move || {
            let _working = working;
            let lowered = lower_priority();
            // Serialize the two PCM lanes even when tracks are rapidly skipped.
            static WORKER: Mutex<()> = Mutex::new(());
            'resume: loop {
                if !owner.await_view(None) {
                    return;
                }
                // Query physical memory on this low-priority worker, never
                // while the decoder is registering a playback source.
                let done = owner.job.upgrade().and_then(|j| {
                    let slot = j.preview.lock().ok()?;
                    Some(slot.as_ref().filter(|p| p.complete)?.beat_grid.clone())
                });
                if let (Some(grid), false) = (done, owner.demand.always) {
                    let Some(level) = owner.beat_level() else {
                        continue; // The view closed again.
                    };
                    if grid.is_some_and(|g| crate::beat_detection::sufficient(&g, level)) {
                        if !owner.attempted(level) {
                            return;
                        }
                        continue;
                    }
                }
                owner.gate.lock().unwrap().reclaimed = false;
                let worker = loop {
                    if !owner.wait() {
                        if owner.gate.lock().unwrap().reclaimed {
                            continue 'resume;
                        }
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
                let result = run(&owner, lowered);
                drop(worker);
                let Some(record) = result else {
                    if let Some(job) = owner
                        .job
                        .upgrade()
                        .filter(|job| job.remote_started.load(Ordering::Acquire))
                    {
                        job.unavailable.store(true, Ordering::Release);
                        return;
                    }
                    if owner.gate.lock().unwrap().reclaimed && owner.active() {
                        if let Some(job) = owner.job.upgrade() {
                            *job.preview.lock().unwrap() = None;
                        }
                        continue;
                    }
                    return;
                };
                if !owner.active() {
                    return;
                }
                if let Some(job) = owner.job.upgrade() {
                    if let Some(manager) = job.manager.upgrade() {
                        manager.complete_ahead(
                            job.generation.load(Ordering::Relaxed),
                            &job.source_id,
                            &record,
                        );
                    }
                    if let (Some(wave), Ok(mut slot)) = (record.waveform, job.preview.lock()) {
                        *slot = Some(Preview {
                            bins: wave.bins.into_iter().map(Some).collect(),
                            beat_grid: record.beat_grid,
                            complete: true,
                        });
                    }
                }
                // The local prefix can be reopened when a beat view asks for
                // more later. Never issue a second remote request.
                if owner.demand.always
                    || !owner.attempted(0)
                    || owner
                        .job
                        .upgrade()
                        .is_none_or(|job| job.remote_started.load(Ordering::Acquire))
                {
                    return;
                }
            }
        })
        .ok()
}

impl Owner {
    /// Record a tried beat level. False when no higher one is left to ask for.
    fn attempted(&self, level: usize) -> bool {
        self.job
            .upgrade()
            .is_some_and(|job| job.attempted.fetch_max(level, Ordering::Relaxed).max(level) < BEST)
    }
    fn pcm_limit(&self) -> usize {
        #[cfg(test)]
        if let Some(limit) = self.demand.pcm_limit {
            return limit;
        }
        ahead_pcm_limit()
    }

    /// Reserve this pass's PCM. Playback also keeps a fallback copy of what was
    /// heard, for the current song and a prepared next one, from the same
    /// budget. On a phone two copies of a song over 4:39 do not fit, so give up
    /// the fallback copies: this pass measures the same song, and sooner.
    fn admit(&self, capture: &mut WholeTrackCapture) -> Option<()> {
        let limit = self.pcm_limit();
        if capture.pcm_bytes() > limit {
            return None;
        }
        if capture.budget_pcm(limit).is_some() {
            return Some(());
        }
        // The next song's copy goes only if this song's own was not enough.
        for (next_song, patience) in [(false, 1), (true, 20)] {
            {
                let job = self.job.upgrade()?;
                if let Some(manager) = job.manager.upgrade() {
                    manager.release_fallback(
                        &job.resource,
                        next_song.then(|| job.generation.load(Ordering::Relaxed)),
                    );
                }
            }
            // The owning task frees its copy a moment later, and a song that
            // just ended keeps its copy until it has been measured.
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(patience) {
                if !self.wait() {
                    return None;
                }
                if capture.budget_pcm(limit).is_some() {
                    return Some(());
                }
                thread::sleep(POLL);
            }
        }
        None
    }

    fn media_hash(&self) -> Option<sha2::Sha256> {
        let job = self.job.upgrade()?;
        if matches!(&job.resource,AnalysisResource::Stream{provider,..} if matches!(provider.as_str(),"jellyfin"|"subsonic"))
        {
            Some(Default::default())
        } else {
            None
        }
    }
}

fn decode(reader: Prefix, lowered: bool) -> Option<WholeTrackAnalysis> {
    let owner = reader.owner.clone();
    // Clone the file handle only. Reading it before dropping the decoder
    // would move its cursor. Never seek the playback network reader.
    let copy = owner
        .media_hash()
        .and_then(|hash| Some((reader.file.try_clone().ok()?, hash)));
    let length = reader.length;
    let available = reader.available.clone();
    let mut decoder = build_native_decoder(BufReader::new(Box::new(reader)), Some(length)).ok()?;
    let failure = decoder.failure_handle();
    let rate = decoder.sample_rate().get();
    let channels = decoder.channels().get();
    if !(8000..=192000).contains(&rate) || channels > 8 {
        return None;
    }
    let mut progress = Progress::new(&owner, lowered)?;
    let mut pcm = Vec::with_capacity(1024 * channels as usize);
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
        progress.push(&pcm, rate, channels)?;
    }
    if !owner.wait()
        || available.load(Ordering::Acquire) < length
        || failure.is_some_and(|f| f.lock().map_or(true, |v| v.is_some()))
    {
        return None;
    }
    drop(decoder);
    let hash = copy.and_then(|(mut file, mut hash)| {
        file.rewind().ok()?;
        let mut left = length;
        let mut buf = [0u8; 65536];
        while left > 0 {
            if !owner.wait() {
                return None;
            }
            let n = left.min(buf.len() as u64) as usize;
            file.read_exact(&mut buf[..n]).ok()?;
            sha2::Digest::update(&mut hash, &buf[..n]);
            left -= n as u64;
        }
        Some(hash)
    });
    progress.finish(rate, hash)
}

struct Progress<'a> {
    owner: &'a Owner,
    lowered: bool,
    generation: u64,
    capture: WholeTrackCapture,
    frames: u64,
    publish: f64,
    estimate: f64,
    grid: Option<BeatGridMeasurement>,
    /// Beats of this source from another device: shown at once, and kept unless
    /// the view asks for more.
    synced: Option<BeatGridMeasurement>,
}

impl<'a> Progress<'a> {
    fn new(owner: &'a Owner, lowered: bool) -> Option<Self> {
        let job = owner.job.upgrade()?;
        let (generation, duration, resource) = (
            job.generation.load(Ordering::Relaxed),
            job.duration,
            job.resource.clone(),
        );
        let synced = job
            .manager
            .upgrade()
            .filter(|m| m.beat_grid_enabled())
            .and_then(|m| m.synced_grid(job.audio.get()?, duration));
        drop(job);
        let rounded = duration.fract() == 0.0;
        let mut capture = if rounded {
            WholeTrackCapture::new_with_rounded_duration(generation, resource, duration, 0.0, true)
        } else {
            WholeTrackCapture::new_with_waveform(generation, resource, duration, 0.0)
        }
        .ok()?;
        owner.admit(&mut capture)?;
        Some(Self {
            owner,
            lowered,
            generation,
            capture,
            frames: 0,
            publish: 1.,
            estimate: 8.,
            grid: synced.clone(),
            synced,
        })
    }
    fn push(&mut self, pcm: &[f32], rate: u32, channels: u16) -> Option<()> {
        let owner = self.owner;
        let generation = self.generation;
        self.frames += (pcm.len() / channels as usize) as u64;
        let end = self.frames as f64 / rate as f64;
        self.capture
            .push(PcmBatch {
                generation,
                sample_rate: rate,
                channels,
                end_position_seconds: end,
                interleaved: pcm,
            })
            .ok()?;
        if end >= self.estimate && self.grid.is_none() && self.estimate <= 32.0 {
            if !owner.wait() {
                return None;
            }
            self.capture.set_beat_grid(owner.beat_grid_enabled());
            self.grid = self.capture.preview_grid(&|| owner.wait());
            if !owner.wait() {
                return None;
            }
            self.estimate *= 2.0;
            self.publish = end;
        }
        if end >= self.publish {
            let mut preview = Preview {
                bins: self.capture.preview_bins()?,
                beat_grid: self.grid.clone(),
                complete: false,
            };
            let job = owner.job.upgrade()?;
            let mut slot = job.preview.lock().ok()?;
            // Do not erase queued playback peaks while the worker catches up.
            if let Some(old) = slot.take() {
                for (bin, queued) in preview.bins.iter_mut().zip(old.bins) {
                    if bin.is_none() {
                        *bin = queued;
                    }
                }
            }
            *slot = Some(preview);
            self.publish = end + 1.0;
        }
        if self.lowered {
            thread::yield_now();
        } else {
            thread::sleep(Duration::from_millis(2));
        }

        Some(())
    }
    fn finish(mut self, rate: u32, hash: Option<sha2::Sha256>) -> Option<WholeTrackAnalysis> {
        let end = self.frames as f64 / rate as f64;
        self.capture.set_beat_grid(self.owner.beat_grid_enabled());
        let owner = self.owner;
        let level = owner.beat_level();
        let uses_model = owner
            .job
            .upgrade()
            .and_then(|job| job.manager.upgrade())
            .is_some_and(|m| m.model_context().is_some());
        self.capture.model_context = level.filter(|level| uses_model && *level > LIGHT);
        // Recording metadata alone cannot prove identical timing. Only promote
        // measurements of a registered asset whose complete bytes match.
        let local = hash
            .and_then(|h| {
                let digest = format!("{:x}", sha2::Digest::finalize(h));
                self.owner
                    .job
                    .upgrade()?
                    .manager
                    .upgrade()?
                    .registered_analysis(&digest)
            })
            .filter(|r| (r.duration_seconds - end).abs() <= 0.05_f64.max(end * 0.001));
        let grid = local
            .as_ref()
            .and_then(|r| r.beat_grid.clone())
            .into_iter()
            .chain(self.synced.take())
            .filter(|g| g.validate(end).is_ok())
            .max_by_key(BeatGridMeasurement::model_frames)
            .filter(|g| {
                self.capture
                    .model_context
                    .is_none_or(|n| crate::beat_detection::sufficient(g, n))
            });
        // Another version of the recording that is only shifted saves the model run.
        let manager = owner.job.upgrade().and_then(|job| job.manager.upgrade());
        let audio = owner.job.upgrade().and_then(|job| job.audio.get().cloned());
        if let Some(m) = &manager {
            self.capture.reuse(m.store(), audio.as_ref());
        }
        // A request can arrive after this decoder took its initial snapshot.
        let clocked = manager
            .as_ref()
            .zip(audio.as_ref())
            .filter(|(m, a)| m.store().beat_clock(a).is_some());
        let grid = if let Some((m, audio)) = clocked {
            m.store()
                .synced_beats(audio, |d| (d - end).abs() <= 0.05_f64.max(end * 0.001))
                .filter(|g| {
                    g.validate(end).is_ok()
                        && self
                            .capture
                            .model_context
                            .is_none_or(|n| crate::beat_detection::sufficient(g, n))
                })
        } else {
            grid
        };
        let mut versions = None;
        let grid = grid.or_else(|| {
            let (limit, pcm) = self.capture.model_input()?;
            let new = Versions::new(manager.as_ref()?.store(), audio.as_ref()?, pcm);
            let moved = new
                .beats(pcm, limit, &|| owner.wait_final())
                .filter(|g| g.validate(end).is_ok());
            versions = moved.is_none().then_some(new);
            moved
        });
        if grid.is_some() {
            self.capture.set_beat_grid(false);
            self.capture.model_context = None;
        }
        let levels = self.capture.beat_levels();
        // A view that closes stops the model. That pass does not count, so the
        // view gets its beats when it opens again.
        let closed = AtomicBool::new(false);
        let light = owner.beat_grid_enabled();
        let mut record = self
            .capture
            .finish_with_view(
                end,
                chrono::Utc::now().to_rfc3339(),
                || owner.wait_final(),
                &|| {
                    let open = owner.beat_level() > Some(LIGHT);
                    if !open {
                        closed.store(true, Ordering::Relaxed);
                    }
                    open
                },
            )
            .ok()?;
        if !closed.load(Ordering::Relaxed) {
            owner.attempted(level.unwrap_or(0).max(usize::from(light)));
        }
        if let (Some(versions), Some(grid)) = (versions, &record.beat_grid) {
            versions.keep(record.duration_seconds, grid);
        }
        if let Some(grid) = grid {
            record.beat_grid = Some(grid);
            record.validate().ok()?;
        }
        if let Some(grid) = &mut record.beat_grid {
            grid.levels = levels;
        }
        if let Some(local) = local {
            record.bpm = local.bpm.or(record.bpm);
            record.key = local.key.or(record.key);
            record.validate().ok()?;
        }
        if let (Some(m), Some(audio)) = (&manager, &audio) {
            if clocked.is_some() {
                // The resolver may have identified the encoding after registration.
                record.resource = audio.clone();
            }
            let _ = m.store().offer_measurements(audio, &record);
        }
        Some(record)
    }
}

pub(crate) mod ffmpeg;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    // Existing fixtures exercise the decoder with demand always present.
    fn start(
        job: Weak<Job>,
        file: Option<File>,
        length: Option<u64>,
        available: Arc<AtomicU64>,
        cancel: Arc<AtomicBool>,
        reserve: Reserve,
    ) -> Option<thread::JoinHandle<()>> {
        let mut file = Some(file?);
        start_with(
            job,
            move || file.take(),
            length,
            available,
            cancel,
            reserve,
            Demand::always(),
        )
    }
    fn resource() -> AnalysisResource {
        AnalysisResource::Stream {
            recording_id: "fixture".into(),
            provider: "youtube".into(),
            source_identity_sha256: stream_source_identity_digest("youtube", "fixture").unwrap(),
            audio_variant_sha256: None,
            playback_only: false,
        }
    }

    /// The same source once its encoding is known.
    fn exact() -> AnalysisResource {
        let mut exact = resource();
        if let AnalysisResource::Stream {
            audio_variant_sha256,
            ..
        } = &mut exact
        {
            *audio_variant_sha256 = Some("d".repeat(64));
        }
        exact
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
                demand: Demand::always(),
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
            demand: Demand::always(),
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

    use axum::body::Bytes;
    use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

    #[derive(Debug)]
    struct Fixture {
        length: u64,
        chunks: UnboundedReceiver<Bytes>,
        seeks: UnboundedSender<u64>,
    }
    impl futures_util::Stream for Fixture {
        type Item = io::Result<Bytes>;
        fn poll_next(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Self::Item>> {
            self.chunks.poll_recv(cx).map(|item| item.map(Ok))
        }
    }
    impl stream_download::source::SourceStream for Fixture {
        type Params = Self;
        type StreamCreationError = std::convert::Infallible;
        async fn create(params: Self) -> Result<Self, Self::StreamCreationError> {
            Ok(params)
        }
        fn content_length(&self) -> Option<u64> {
            Some(self.length)
        }
        fn supports_seek(&self) -> bool {
            true
        }
        async fn seek_range(&mut self, start: u64, _: Option<u64>) -> io::Result<()> {
            self.seeks.send(start).unwrap();
            Ok(())
        }
        async fn reconnect(&mut self, _: u64) -> io::Result<()> {
            Err(io::ErrorKind::TimedOut.into())
        }
    }

    async fn downloader(
        length: u64,
        available: Arc<AtomicU64>,
    ) -> (
        stream_download::StreamDownload<PlaybackStorage>,
        File,
        UnboundedSender<Bytes>,
        UnboundedReceiver<u64>,
        UnboundedReceiver<u64>,
    ) {
        let storage = PlaybackStorage::default();
        let (tx, chunks) = unbounded_channel();
        let (seeks, rx) = unbounded_channel();
        let (progress, events) = unbounded_channel();
        let reader = stream_download::StreamDownload::from_stream(
            Fixture {
                length,
                chunks,
                seeks,
            },
            storage.clone(),
            stream_download::Settings::default()
                .prefetch_bytes(4)
                .on_progress(move |_, state, _| {
                    advance_prefix(&available, &state);
                    let _ = progress.send(state.current_position);
                }),
        )
        .await
        .unwrap();
        (reader, storage.open().unwrap(), tx, rx, events)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn downloader_short_reads_sparse_prefetch_and_cancellation() {
        let available = Arc::new(AtomicU64::new(0));
        let (mut playback, file, tx, mut seeks, mut progress) =
            downloader(100, available.clone()).await;
        let slots = Slots::default();
        slots.register(7, "fixture", resource(), 32., Weak::new(), None);
        let owner = parked_owner(Demand::always(), &slots);
        let mut prefix = Prefix {
            file,
            length: 100,
            available: available.clone(),
            owner: owner.clone(),
        };
        tx.send(Bytes::from_static(b"abcd")).unwrap();
        assert_eq!(progress.recv().await, Some(4));
        let mut buf = [0; 16];
        assert_eq!(prefix.read(&mut buf).unwrap(), 4);
        assert_eq!(&buf[..4], b"abcd");
        let seek = tokio::task::spawn_blocking(move || {
            playback.seek(SeekFrom::Start(64)).unwrap();
            playback
        });
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), seeks.recv())
                .await
                .unwrap(),
            Some(64)
        );
        tx.send(Bytes::from_static(b"tail")).unwrap();
        assert_eq!(progress.recv().await, Some(68));
        let sparse_end = available.load(Ordering::Acquire);
        tx.send(Bytes::from_static(b"!")).unwrap();
        let playback = seek.await.unwrap();
        assert_eq!(sparse_end, 4);
        let waiting = thread::spawn(move || prefix.read(&mut buf));
        thread::sleep(Duration::from_millis(50));
        assert!(!waiting.is_finished());
        owner.cancel.store(true, Ordering::Release);
        playback.cancellation_token().cancel();
        assert!(waiting.join().unwrap().is_err());
    }

    #[test]
    fn downloader_missing_bytes_are_not_clean_eof() {
        let storage = PlaybackStorage::default();
        let (_reader, _writer) = storage.clone().into_reader_writer(Some(100)).unwrap();
        let slots = Slots::default();
        slots.register(7, "fixture", resource(), 32., Weak::new(), None);
        let mut prefix = Prefix {
            file: storage.open().unwrap(),
            length: 100,
            available: Arc::new(AtomicU64::new(10)),
            owner: parked_owner(Demand::always(), &slots),
        };
        assert_eq!(
            prefix.read(&mut [0; 16]).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn growing_prefix_publishes_grid_before_eof_then_caches() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(crate::open_test_store(&dir.path().join("library.sqlite")).unwrap());
        let manager = ObservedAnalysis::new(store.clone());
        let slots = Slots::default();
        let variant = crate::stream_analysis::StreamAudioVariant {
            format_id: Some("wav".into()),
            codec: Some("pcm_s16le".into()),
            ..Default::default()
        };
        let audio = resource().with_stream_audio_variant(Some(&variant));
        slots.register(
            7,
            "fixture",
            audio.clone(),
            32.,
            Arc::downgrade(&manager),
            None,
        );
        let rate = 44100;
        let mut wav = crate::native_output::tests::pcm_wav(rate, 1, 32);
        for (i, sample) in wav[44..].chunks_exact_mut(2).enumerate() {
            let t = (i % (rate as usize / 2)) as f64 / rate as f64;
            let v = (30000. * (std::f64::consts::TAU * 80. * t).sin() * (-t / 0.04).exp()) as i16;
            sample.copy_from_slice(&v.to_le_bytes());
        }
        let length = wav.len() as u64;
        let available = Arc::new(AtomicU64::new(0));
        let (_reader, file, tx, _seeks, _events) = downloader(length, available.clone()).await;
        #[cfg(target_os = "linux")]
        let before = usage();
        let worker = start(
            slots.pending(7).unwrap(),
            Some(file),
            Some(length),
            available.clone(),
            Arc::default(),
            Arc::new(|| (500, 0, 0)),
        )
        .unwrap();
        let split = wav.len() * 2 / 3;
        for part in wav[..split].chunks(7919) {
            tx.send(Bytes::copy_from_slice(part)).unwrap();
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(45);
        loop {
            if let Some(preview) = slots.preview(7, 32.).filter(|p| p.beat_grid.is_some()) {
                assert!(!preview.complete);
                assert!(preview.bins[0].is_some() && preview.bins.last().unwrap().is_none());
                assert!(manager.cached_resource(&audio).is_none());
                break;
            }
            assert!(std::time::Instant::now() < deadline, "missing partial grid");
            thread::sleep(Duration::from_millis(25));
        }
        for part in wav[split..].chunks(4001) {
            tx.send(Bytes::copy_from_slice(part)).unwrap();
        }
        drop(tx);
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
            .cached_stream_media(&track, "youtube", "fixture", 32., Some(&variant))
            .unwrap();
        assert!(cached.beat_grid.is_some() && cached.waveform.is_some());
        let unresolved = replay
            .cached_stream_media(&track, "youtube", "fixture", 32., None)
            .unwrap();
        assert!(unresolved.beat_grid.is_none() && unresolved.waveform.is_some());
        slots.register(
            8,
            "fixture",
            audio,
            32.,
            Arc::downgrade(&replay),
            Some(&cached),
        );
        // The cached light grid is complete even though a future Accurate
        // lease can wake the parked worker to upgrade it.
        assert!(slots.pending(8).is_some());
        let preview = slots.preview(8, 32.).unwrap();
        assert!(preview.complete);
        assert_eq!(preview.beat_grid, cached.beat_grid);
    }

    #[test]
    fn stream_ahead_seek_keeps_worker_and_switches_reserve_and_cancellation() {
        let slots = Slots::default();
        slots.register(7, "fixture", resource(), 32., Weak::new(), None);
        let session = Arc::new(crate::native_output::DecoderSession::default());
        slots.bind_session(7, &session);
        let old = Arc::new(AtomicBool::new(false));
        session.bind(&old);
        let job = slots.pending(7).unwrap();
        let views = Arc::new(Demand::default());
        let worker = worker(
            job.clone(),
            old.clone(),
            Arc::new(|| (500, 0, 0)),
            views.clone(),
            |_, _| panic!("no demand"),
        )
        .unwrap();
        let next = Arc::new(AtomicBool::new(false));
        session.bind(&next);
        cancel_analysis(&old);
        slots.bind_session(9, &session);
        assert!(slots.pending(7).is_none());
        assert!(slots.pending(9).unwrap().ptr_eq(&job));
        let owner = Owner {
            job: job.clone(),
            cancel: old,
            demand: views.clone(),
            reserve: Arc::new(|| (500, 0, 0)),
            gate: Default::default(),
        };
        assert!(owner.active());
        assert!(!owner.ready(), "old queue reserve must not carry across");
        assert!(super::worker(
            job,
            next.clone(),
            owner.reserve.clone(),
            views.clone(),
            |_, _| None
        )
        .is_none());
        cancel_analysis(&next);
        assert!(!owner.active());
        views.set("test", true, Instant::now());
        worker.join().unwrap();
    }

    fn parked_owner(demand: Arc<Demand>, slots: &Slots) -> Owner {
        Owner {
            job: slots.pending(7).unwrap(),
            cancel: Arc::default(),
            reserve: Arc::new(|| (500, 0, 0)),
            gate: Default::default(),
            demand,
        }
    }

    #[test]
    fn beat_detection_reopens_cached_waveform_only_for_matching_view() {
        let slots = Slots::default();
        slots.register(7, "fixture", resource(), 32., Weak::new(), None);
        let demand = Arc::new(Demand::default());
        let owner = parked_owner(demand.clone(), &slots);
        *owner.job.upgrade().unwrap().preview.lock().unwrap() = Some(Preview {
            bins: vec![],
            beat_grid: None,
            complete: true,
        });
        demand.set("waveform", true, Instant::now());
        demand.set("beats-8-accurate-view", true, Instant::now());
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = thread::spawn(move || tx.send(owner.await_view(None)).unwrap());
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
        demand.set("beats-7-light-view", true, Instant::now());
        assert!(rx.recv_timeout(Duration::from_secs(3)).unwrap());
        worker.join().unwrap();
    }

    #[test]
    fn bounded_leases_expire_without_client_updates() {
        let registry = Demand::default();
        for id in 0..MAX_LEASES + 10 {
            registry.set(&id.to_string(), true, Instant::now());
        }
        assert_eq!(registry.leases.lock().unwrap().len(), MAX_LEASES);
        let registry = demand();
        registry.set(
            "short-test",
            true,
            Instant::now() - DEMAND_LEASE + Duration::from_millis(50),
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        while registry.leases.lock().unwrap().contains_key("short-test") {
            assert!(Instant::now() < deadline);
            thread::sleep(POLL);
        }
    }

    #[test]
    fn every_beat_level_is_read_from_the_id_the_ui_sends() {
        let app = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src/App.svelte"),
        )
        .unwrap();
        let id = app.split_once("clientId: `beats-").unwrap().1;
        let id = format!("beats-{}", id.split_once('`').unwrap().0);
        for (mode, level) in [
            ("off", None),
            ("light", Some(LIGHT)),
            ("balanced", Some(600)),
            ("accurate", Some(1000)),
        ] {
            let id = id
                .replace("${liveBpmGeneration}", "7")
                .replace("${beatDetectionMode}", mode)
                .replace("${beatClient}", "0f8fad5b-d9cb-46");
            assert!(!id.contains('$') && id.len() <= 64, "{id}");
            assert_eq!(beat_level(&id, 7), level, "{id}");
            assert_eq!(beat_level(&id, 77), None);
            let demand = Demand::default();
            demand.set(&id, true, Instant::now());
            demand.set("waveform", true, Instant::now());
            assert_eq!(demand.beat_level(7), level);
        }
    }

    #[test]
    fn a_pass_without_the_wanted_grid_is_not_repeated() {
        let slots = Slots::default();
        // No manager, so every pass falls back to the light method.
        slots.register(7, "fixture", resource(), 12., Weak::new(), None);
        let mut file = tempfile::NamedTempFile::new().unwrap();
        let wav = crate::native_output::tests::pcm_wav(44100, 1, 12);
        file.write_all(&wav).unwrap();
        let demand = Arc::new(Demand::default());
        demand.set("beats-7-balanced-view", true, Instant::now());
        let (tx, passes) = std::sync::mpsc::channel();
        let worker = start_with(
            slots.pending(7).unwrap(),
            move || {
                tx.send(()).unwrap();
                file.reopen().ok()
            },
            Some(wav.len() as u64),
            Arc::new(AtomicU64::new(wav.len() as u64)),
            Arc::default(),
            Arc::new(|| (500, 0, 0)),
            demand.clone(),
        )
        .unwrap();
        passes.recv_timeout(Duration::from_secs(60)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        while !slots.preview(7, 12.).is_some_and(|p| p.complete) {
            assert!(Instant::now() < deadline);
            thread::sleep(POLL);
        }
        demand.set("beats-7-balanced-other", true, Instant::now());
        assert!(passes.recv_timeout(Duration::from_secs(1)).is_err());
        assert!(!worker.is_finished());
        // A higher level gets one pass of its own, and nothing is above it.
        demand.set("beats-7-accurate-view", true, Instant::now());
        passes.recv_timeout(Duration::from_secs(60)).unwrap();
        worker.join().unwrap();
        assert!(passes.try_recv().is_err());
    }

    #[test]
    fn beats_from_another_device_are_shown_at_once_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(crate::open_test_store(&dir.path().join("library.sqlite")).unwrap());
        // Not what an analysis of this silence would say.
        let synced = BeatGridMeasurement {
            method: Some(BeatGridMeasurement::MODEL.into()),
            version: 4,
            first_beat_ms: 100.,
            beats_per_bar: 4,
            downbeat_offset_ms: None,
            downbeat_confidence: 0.,
            beat_count: 3,
            sections: vec![],
            beat_deltas_ms: vec![500, 500],
            levels: None,
        };
        store.offer_beats(&exact(), 12., &synced).unwrap();
        let manager = ObservedAnalysis::new(store);
        let slots = Slots::default();
        slots.register(
            7,
            "fixture",
            resource(),
            12.,
            Arc::downgrade(&manager),
            None,
        );
        slots.name_audio(7, exact());
        let demand = Arc::new(Demand::default());
        demand.set("beats-7-balanced-view", true, Instant::now());
        let owner = parked_owner(demand, &slots);
        let mut progress = Progress::new(&owner, true).unwrap();
        assert_eq!(progress.grid, Some(synced.clone()));
        for block in vec![0f32; 22050 * 12].chunks(22050) {
            progress.push(block, 22050, 1).unwrap();
        }
        let mut grid = progress.finish(22050, None).unwrap().beat_grid.unwrap();
        // Drawn from the audio here: they do not travel.
        assert_eq!(grid.levels.take().unwrap().values.len(), 12 * 45);
        assert_eq!(grid, synced);
    }

    #[test]
    fn beats_of_a_shifted_version_are_moved_without_the_model() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(crate::open_test_store(&dir.path().join("library.sqlite")).unwrap());
        let mut seed = 7u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1 << 23) as f32 - 1.
        };
        // 70 s of hits of random strength; the new version has 2 s of silence first.
        let mut known = vec![0f32; 22050 * 70];
        for hit in known.chunks_mut(22050 / 8) {
            let level = noise().max(0.);
            for (i, x) in hit.iter_mut().enumerate() {
                *x = 0.5 * level * noise() * (-(i as f32) / 500.).exp();
            }
        }
        let mut pcm = vec![0f32; 22050 * 2];
        pcm.extend(&known);
        // Recognisable beats that no analysis would give.
        let grid = BeatGridMeasurement {
            method: Some(BeatGridMeasurement::MODEL.into()),
            version: 3,
            first_beat_ms: 1000.,
            beats_per_bar: 4,
            downbeat_offset_ms: None,
            downbeat_confidence: 0.,
            beat_count: 3,
            sections: vec![],
            beat_deltas_ms: vec![7000, 50_000],
            levels: None,
        };
        let other = AnalysisResource::RegisteredAsset {
            asset_id: "asset".into(),
            recording_id: "fixture".into(),
            file_hash: "a".repeat(64),
        };
        Versions::new(&store, &other, &known).keep(70., &grid);
        let manager = ObservedAnalysis::new(store.clone());
        let slots = Slots::default();
        slots.register(
            7,
            "fixture",
            resource(),
            72.,
            Arc::downgrade(&manager),
            None,
        );
        slots.name_audio(7, exact());
        let demand = Arc::new(Demand::default());
        demand.set("beats-7-balanced-view", true, Instant::now());
        let owner = parked_owner(demand, &slots);
        let mut progress = Progress::new(&owner, true).unwrap();
        progress.estimate = 100.;
        for block in pcm.chunks(22050) {
            progress.push(block, 22050, 1).unwrap();
        }
        let moved = progress.finish(22050, None).unwrap().beat_grid.unwrap();
        assert!((moved.first_beat_ms - 3000.).abs() <= 5., "{moved:?}");
        assert_eq!(moved.beat_deltas_ms, [7000, 50_000]);
        // Moved beats are not a source for further versions.
        assert_eq!(store.beat_prints(&exact()).unwrap().len(), 1);
        assert!(store.beat_prints(&other).unwrap().is_empty());

        // The same matching print must not undo an explicit reset.
        let audio = exact();
        store.reset_beats(&audio, "tap", false).unwrap();
        assert!(Versions::new(&store, &audio, &pcm)
            .beats(&pcm, 600, &|| true)
            .is_none());
    }

    #[test]
    fn a_seek_during_analysis_keeps_the_model_grid() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(crate::open_test_store(&dir.path().join("library.sqlite")).unwrap());
        let manager = ObservedAnalysis::new(store);
        let slots = Slots::default();
        slots.register(
            7,
            "fixture",
            resource(),
            12.,
            Arc::downgrade(&manager),
            None,
        );
        let session = Arc::new(crate::native_output::DecoderSession::default());
        let cancel = Arc::new(AtomicBool::new(false));
        session.bind(&cancel);
        session.set_paused(true); // The final pass must not wait for this.
        slots.bind_session(7, &session);
        let demand = Arc::new(Demand::default());
        demand.set("beats-7-balanced-view", true, Instant::now());
        let owner = parked_owner(demand.clone(), &slots);
        let job = owner.job.upgrade().unwrap();
        let mut progress = Progress::new(&owner, true).unwrap();
        // Short batches would stop at the paused preview pass.
        progress.estimate = 100.;
        let pcm: Vec<f32> = (0..22050 * 12)
            .map(|i| match i % 11025 {
                j if j < 500 => (j as f32 * 0.7).sin() * (500 - j) as f32 / 500.,
                _ => 0.,
            })
            .collect();
        for block in pcm.chunks(2205) {
            progress.push(block, 22050, 1).unwrap();
        }
        slots.bind_session(9, &session);
        let view = thread::spawn(move || {
            demand.set("beats-7-balanced-view", false, Instant::now());
            thread::sleep(Duration::from_millis(300));
            demand.set("beats-9-balanced-view", true, Instant::now());
        });
        thread::sleep(Duration::from_millis(100));
        let record = progress.finish(22050, None).unwrap();
        view.join().unwrap();
        assert_eq!(job.attempted.load(Ordering::Relaxed), 600);
        // With too little free memory the light method stands in.
        if available_mib().is_none_or(|n| n > 700) {
            assert_eq!(record.beat_grid.unwrap().model_frames(), Some(600));
        }
    }

    #[test]
    fn the_final_pass_goes_on_while_paused() {
        let slots = Slots::default();
        slots.register(7, "fixture", resource(), 32., Weak::new(), None);
        let session = Arc::new(crate::native_output::DecoderSession::default());
        let cancel = Arc::new(AtomicBool::new(false));
        session.bind(&cancel);
        session.set_paused(true);
        slots.bind_session(7, &session);
        let owner = parked_owner(Demand::always(), &slots);
        let start = Instant::now();
        assert!(owner.wait_final());
        assert!(start.elapsed() < Duration::from_secs(1));
        cancel.store(true, Ordering::Release);
        assert!(!owner.wait_final());
    }

    #[test]
    fn a_pause_does_not_use_up_the_refill_budget() {
        let slots = Slots::default();
        slots.register(7, "fixture", resource(), 32., Weak::new(), None);
        let session = Arc::new(crate::native_output::DecoderSession::default());
        let cancel = Arc::new(AtomicBool::new(false));
        session.bind(&cancel);
        session.set_paused(true);
        slots.bind_session(7, &session);
        let demand = Arc::new(Demand {
            refill_limit: Some(Duration::from_millis(300)),
            ..Default::default()
        });
        demand.set("web", true, Instant::now());
        let owner = parked_owner(demand, &slots);
        let worker = thread::spawn(move || owner.wait());
        thread::sleep(Duration::from_millis(900));
        assert!(!worker.is_finished(), "gave up while paused");
        // Playing again with a queue that never refills still gives up.
        session.set_paused(false);
        assert!(!worker.join().unwrap());
    }

    #[test]
    fn demand_leases_are_per_client_and_expire() {
        let demand = Demand::default();
        let t0 = Instant::now();
        assert!(!demand.active(t0), "default is not active");
        demand.set("a", true, t0);
        demand.set("b", true, t0);
        demand.set("a", false, t0);
        assert!(demand.active(t0), "another client still shows a view");
        assert!(demand.active(t0 + DEMAND_LEASE - Duration::from_secs(1)));
        assert!(!demand.active(t0 + DEMAND_LEASE + Duration::from_secs(1)));
        demand.set("b", false, t0);
        assert!(!demand.active(t0));
    }

    #[test]
    fn worker_parks_without_demand_and_starts_mid_song_when_it_appears() {
        let slots = Slots::default();
        slots.register(7, "fixture", resource(), 32., Weak::new(), None);
        let demand = Arc::new(Demand::default());
        let owner = parked_owner(demand.clone(), &slots);
        let (tx, rx) = std::sync::mpsc::channel();
        let waiter = owner.clone();
        let worker = thread::spawn(move || tx.send(waiter.wait()).unwrap());
        assert!(
            rx.recv_timeout(Duration::from_millis(700)).is_err(),
            "must not start without demand"
        );
        demand.set("web", true, Instant::now());
        assert!(rx.recv_timeout(Duration::from_secs(3)).unwrap());
        worker.join().unwrap();
    }

    #[test]
    fn rr6_demand_dropping_pauses_and_cancel_still_ends_a_parked_worker() {
        let slots = Slots::default();
        slots.register(7, "fixture", resource(), 32., Weak::new(), None);
        let demand = demand().clone();
        demand.set("web", true, Instant::now());
        let owner = parked_owner(demand.clone(), &slots);
        assert!(owner.wait());
        demand.set("web", false, Instant::now());
        thread::sleep(PERMIT_REFRESH + Duration::from_millis(50));
        assert!(!owner.permitted());
        let cancel = owner.cancel.clone();
        let waiter = owner.clone();
        let worker = thread::spawn(move || waiter.wait());
        thread::sleep(Duration::from_millis(300));
        cancel_analysis(&cancel);
        let deadline = Instant::now() + Duration::from_secs(1);
        while !worker.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(worker.is_finished());
        assert!(!worker.join().unwrap());
    }

    #[test]
    fn idle_releases_capture_and_reopens_on_demand() {
        let slots = Slots::default();
        slots.register(7, "fixture", resource(), 32., Weak::new(), None);
        let storage = PlaybackStorage::default();
        let (_playback, mut writer) = storage.clone().into_reader_writer(None).unwrap();
        let wav = crate::native_output::tests::pcm_wav(44100, 1, 32);
        let end = wav.len() / 2;
        writer.write_all(&wav[..end]).unwrap();
        let demand = Arc::new(Demand {
            idle_limit: Some(Duration::from_millis(600)),
            ..Default::default()
        });
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = start_with(
            slots.pending(7).unwrap(),
            move || {
                tx.send(()).unwrap();
                storage.open()
            },
            Some(wav.len() as u64),
            Arc::new(AtomicU64::new(end as u64)),
            cancel.clone(),
            Arc::new(|| (500, 0, 0)),
            demand.clone(),
        )
        .unwrap();
        demand.set("view", true, Instant::now());
        rx.recv_timeout(Duration::from_secs(45)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        while slots.preview(7, 32.).is_none() {
            assert!(Instant::now() < deadline);
            thread::sleep(POLL);
        }
        let before = pcm_used_bytes();
        assert!(before > 0);
        demand.set("view", false, Instant::now());
        while slots.preview(7, 32.).is_some() {
            assert!(Instant::now() < deadline);
            thread::sleep(POLL);
        }
        let after = pcm_used_bytes();
        let wakes = demand.wakes.load(Ordering::Relaxed);
        // Run the former 100 ms parked cadence alongside the event waiter.
        let start = Instant::now();
        let mut polls = 0;
        while start.elapsed() < Duration::from_secs(1) {
            thread::sleep(Duration::from_millis(100));
            polls += 1;
        }
        let baseline = polls as f64 / start.elapsed().as_secs_f64();
        let delta = demand.wakes.load(Ordering::Relaxed) - wakes;
        eprintln!("PCM reserved {before} -> {after} bytes, idle wakes/s {baseline:.2} -> {delta}");
        assert_eq!(delta, 0);
        demand.set("view", true, Instant::now());
        rx.recv_timeout(Duration::from_secs(45)).unwrap();
        cancel.store(true, Ordering::Release);
        demand.wake();
        worker.join().unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stream_ahead_waveform_explains_absence() {
        let tap = crate::pcm_tap::PcmTap::new();
        let mut writer = tap.writer(7, 48000, 2);
        for i in 1..=9600 {
            writer.push_with_position(0.25, Some(i as f64 / 96000.));
        }
        let snapshot = tap.waveform_snapshot(7, 32., 200).unwrap();
        let response = |start| {
            let mut result = snapshot.clone();
            tap.ahead.attach(&mut result, start);
            serde_json::to_value(result).unwrap()
        };
        assert_eq!(response(0.)["aheadReason"], "not-eligible");
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(crate::open_test_store(&dir.path().join("library.sqlite")).unwrap());
        let manager = ObservedAnalysis::new(store.clone());
        tap.ahead.register(
            7,
            "fixture",
            resource(),
            34.,
            Arc::downgrade(&manager),
            None,
        );
        assert_eq!(response(0.)["aheadReason"], "duration-mismatch");
        tap.ahead.register(
            7,
            "fixture",
            resource(),
            32.,
            Arc::downgrade(&manager),
            None,
        );
        assert_eq!(response(1.)["aheadReason"], "not-eligible");
        let views = Demand::default();
        assert_eq!(tap.ahead.lookup(7, 0., 32., &views), Err("no-demand"));
        views.set("fixture", true, Instant::now());
        assert_eq!(tap.ahead.lookup(7, 0., 32., &views), Err("pending"));
        let mut settings = store.settings().unwrap();
        settings.analyze_streams_ahead = false;
        store.save_settings(&settings).unwrap();
        assert_eq!(response(0.)["aheadReason"], "disabled");
        assert!(response(0.).get("ahead").is_none());
    }

    #[test]
    fn setting_off_never_registers_a_pending_job() {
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
        assert!(slots.pending(7).is_some(), "on by default");
        let mut settings = store.settings().unwrap();
        settings.analyze_streams_ahead = false;
        store.save_settings(&settings).unwrap();
        assert!(slots.pending(7).is_none(), "off never starts look-ahead");
        settings.analyze_streams_ahead = true;
        store.save_settings(&settings).unwrap();
        assert!(slots.pending(7).is_some());
    }

    /// Beats of what is playing now are analysed only for a song that is not covered.
    #[test]
    fn only_beats_that_exist_or_still_come_cover_a_song() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(crate::open_test_store(&dir.path().join("library.sqlite")).unwrap());
        let manager = ObservedAnalysis::new(store.clone());
        let enable = |on| {
            let mut settings = store.settings().unwrap();
            settings.analyze_streams_ahead = on;
            store.save_settings(&settings).unwrap();
        };
        let slots = Slots::default();
        let views = Arc::new(Demand::default());
        let register = || {
            let manager = Arc::downgrade(&manager);
            slots.register(7, "fixture", resource(), 32., manager, None);
        };
        let covered = || slots.covers_for(7, &views);
        assert!(!covered(), "not registered");

        // Registered with the setting off: nothing ever starts.
        enable(false);
        register();
        views.set("beats-7-balanced-view", true, Instant::now());
        assert!(slots.pending(7).is_none() && !covered());

        // On: from the start of the worker. Switching it off later counts too.
        enable(true);
        assert!(!covered(), "no worker yet");
        let (end, ended) = std::sync::mpsc::channel::<()>();
        let (start, started) = std::sync::mpsc::channel::<()>();
        let working = worker(
            slots.pending(7).unwrap(),
            Arc::default(),
            Arc::new(|| (500, 0, 0)),
            views.clone(),
            move |_, _| {
                let _ = start.send(());
                let _ = ended.recv();
                None
            },
        )
        .unwrap();
        assert!(covered());
        // A worker still waiting for its turn ends when it sees the setting off.
        started.recv().unwrap();
        enable(false);
        assert!(!covered());
        enable(true);
        assert!(covered());
        // The pass fails.
        end.send(()).unwrap();
        working.join().unwrap();
        assert!(!covered());

        // A finished pass, with its worker waiting for a view that wants more.
        register();
        let job = slots.pending(7).unwrap();
        let _working = Working::new(&job);
        let finish = |beat_grid| {
            *job.upgrade().unwrap().preview.lock().unwrap() = Some(Preview {
                bins: vec![],
                beat_grid,
                complete: true,
            });
        };
        finish(None);
        assert!(covered(), "the open view has not been tried");
        let attempted = beat_level("beats-7-balanced-view", 7).unwrap();
        job.upgrade()
            .unwrap()
            .attempted
            .store(attempted, Ordering::Relaxed);
        assert!(!covered(), "waveform only");
        views.set("beats-7-accurate-view", true, Instant::now());
        assert!(covered(), "a better pass comes");
        views.set("beats-7-accurate-view", false, Instant::now());
        assert!(!covered());
        finish(Some(BeatGridMeasurement {
            method: None,
            version: 1,
            first_beat_ms: 0.,
            beats_per_bar: 4,
            downbeat_offset_ms: None,
            downbeat_confidence: 0.,
            beat_count: 3,
            sections: vec![],
            beat_deltas_ms: vec![500, 500],
            levels: None,
        }));
        assert!(covered());
        enable(false);
        assert!(covered(), "beats that exist stay");
    }

    /// A phone allows 64 MiB. Measured there: a 4:33 song got its whole
    /// waveform, a 5:34 song never did.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_phone_makes_room_for_a_song_of_over_five_minutes() {
        use burrata_core::models::{Candidate, Track};
        const PHONE: usize = 64 << 20;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(crate::open_test_store(&dir.path().join("library.sqlite")).unwrap());
        let manager = ObservedAnalysis::new(store);
        let tap = crate::pcm_tap::PcmTap::new();
        let play = |generation, id: &str, seconds| {
            let track = Track {
                id: id.into(),
                provider: "youtube".into(),
                ..Default::default()
            };
            let candidate = Candidate {
                id: track.id.clone(),
                provider: track.provider.clone(),
                ..Default::default()
            };
            manager.begin(
                tap.clone(),
                generation,
                &track,
                Some(&candidate),
                seconds,
                0.,
            );
        };
        play(7, "youtube:now", 334.);
        play(8, "youtube:next", 240.);
        let job = tap.ahead.pending(7).unwrap();
        let resource = job.upgrade().unwrap().resource.clone();
        let song = move |seconds| {
            WholeTrackCapture::new_with_waveform(7, resource.clone(), seconds, 0.).unwrap()
        };
        let mut capture = song(334.);
        assert!(
            capture.budget_pcm(PHONE).is_none(),
            "the fallback copies use the memory"
        );
        let owner = Owner {
            job,
            cancel: Arc::default(),
            reserve: Arc::new(|| (500, 0, 0)),
            gate: Default::default(),
            demand: Arc::new(Demand {
                always: true,
                pcm_limit: Some(PHONE),
                ..Default::default()
            }),
        };
        tokio::task::spawn_blocking(move || {
            // Too long even alone: nothing is given up for it.
            let used = pcm_used_bytes();
            assert!(used >= song(334.).pcm_bytes() + song(240.).pcm_bytes());
            assert!(owner.admit(&mut song(600.)).is_none());
            assert!(song(334.).budget_pcm(PHONE).is_none());
            assert!(owner.admit(&mut capture).is_some(), "no room was made");
        })
        .await
        .unwrap();
    }
}
