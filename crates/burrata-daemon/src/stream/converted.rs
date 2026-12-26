//! Converted audio with byte ranges, for `format=safari`.
//!
//! iOS and macOS media elements ask for byte ranges of a file with a known
//! length, which a live conversion cannot give. So the whole song is converted
//! once to AAC (MP4, index first) in `stream-tmp` and served from that file.
//!
//! * Requests for the same source share one conversion, including the ones
//!   that arrive while it runs.
//! * A conversion nobody waits for any more (the song was skipped) is stopped
//!   after [`ABANDON_GRACE`], which kills ffmpeg and frees its slot.
//! * Files count against the converted-download disk budget. At most
//!   [`MAX_FILES`] / [`MAX_BYTES`] are kept, each until it has been unused for
//!   [`IDLE_TTL`]; the oldest idle ones go first when room is needed. A file
//!   still being sent is deleted when that response ends.
//! * The cache holds no authorization: every request is authorized and planned
//!   before it looks here, and the key separates public-source plans (guests)
//!   from the owner's.
use super::{ffmpeg_args, input, permits, start_ffmpeg, Origin, Plan, StreamLimits, Target, CHUNK};
use crate::service::DaemonService;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};
use tokio::sync::{watch, OwnedSemaphorePermit};

const ABANDON_GRACE: Duration = Duration::from_secs(5);
const IDLE_TTL: Duration = Duration::from_secs(15 * 60);
const MAX_FILES: usize = 12;
const MAX_BYTES: u64 = 256 * 1024 * 1024;
/// How long a conversion waits for one of the transcode slots.
pub(super) const SLOT_WAIT: Duration = Duration::from_secs(20);
/// Least room reserved per conversion: durations from catalogues can be short.
const MIN_RESERVATION: u64 = 64 * 1024 * 1024;

/// A finished conversion. Deleted, and its disk budget returned, when the
/// cache and every response body have let go of it.
pub(super) struct Converted {
    pub(super) path: input::TempFile,
    len: u64,
    _budget: OwnedSemaphorePermit,
    /// Held as well when a guest asked for it: its share of the guests' half.
    guest_budget: Option<OwnedSemaphorePermit>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Failure {
    Busy,
    TooLarge,
    Live,
    Source,
}

type Outcome = Result<Arc<Converted>, Failure>;

struct Entry {
    serial: u64,
    done: watch::Receiver<Option<Outcome>>,
    file: Option<Arc<Converted>>,
    waiters: usize,
    used: Instant,
    task: Option<tokio::task::AbortHandle>,
}

#[derive(Default)]
struct Entries {
    by_key: HashMap<String, Entry>,
    next: u64,
}

impl Entries {
    /// Drop the least recently used finished file, a guest's before the host's. With
    /// `guests` only that kind: `Some(true)` never takes a file of the host's.
    fn evict_one(&mut self, guests: Option<bool>) -> bool {
        let oldest = self
            .by_key
            .iter()
            .filter_map(|(key, e)| Some((key, e, e.file.as_ref()?.guest_budget.is_some())))
            .filter(|(_, _, guest)| guests.is_none_or(|only| only == *guest))
            .min_by_key(|(_, e, guest)| (!*guest, e.used))
            .map(|(key, _, _)| key.clone());
        oldest.is_some_and(|key| self.by_key.remove(&key).is_some())
    }

    /// The host's files and guests' are kept to the limits apart, so that guests never
    /// push out the host's.
    fn trim(&mut self) {
        for guests in [false, true] {
            loop {
                let files = self
                    .by_key
                    .values()
                    .filter_map(|e| e.file.as_ref())
                    .filter(|f| f.guest_budget.is_some() == guests);
                let (count, bytes) = files.fold((0, 0), |(n, b), f| (n + 1, b + f.len));
                if (count <= MAX_FILES && bytes <= MAX_BYTES) || !self.evict_one(Some(guests)) {
                    break;
                }
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Cache(Mutex<Entries>);

impl Cache {
    fn lock(&self) -> std::sync::MutexGuard<'_, Entries> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Stop conversions nobody is waiting for any more, without the grace
    /// period: someone else needs their slot. A skipping listener must not
    /// meet the busy answer because of the songs they skipped.
    pub(super) fn drop_abandoned(&self) {
        self.lock().by_key.retain(|_, entry| {
            let abandoned = entry.waiters == 0 && entry.file.is_none();
            if let Some(task) = entry.task.as_ref().filter(|_| abandoned) {
                task.abort();
            }
            !abandoned
        });
    }

    /// Delete idle files until `budget` has `needed` permits (or none are left).
    pub(super) fn make_room(&self, budget: &tokio::sync::Semaphore, needed: u32) {
        while budget.available_permits() < needed as usize {
            if !self.lock().evict_one(None) {
                return;
            }
        }
    }

    /// [`Self::make_room`] for a guest: only guests' files are deleted.
    pub(super) fn make_guest_room(&self, budgets: [&tokio::sync::Semaphore; 2], needed: u32) {
        while budgets
            .iter()
            .any(|budget| budget.available_permits() < needed as usize)
        {
            if !self.lock().evict_one(Some(true)) {
                return;
            }
        }
    }

    /// The finished file for `key`, if there is one.
    pub(super) fn ready(&self, key: &str) -> Option<Arc<Converted>> {
        let mut entries = self.lock();
        let entry = entries.by_key.get_mut(key)?;
        entry.used = Instant::now();
        entry.file.clone()
    }

    /// The file for `key`, converting it (once, however many callers) if needed.
    pub(super) async fn get(
        self: &Arc<Self>,
        service: &Arc<DaemonService>,
        key: String,
        plan: &Plan,
        start: f64,
        guest: Option<String>,
    ) -> Outcome {
        let (mut done, _waiter) = {
            let mut entries = self.lock();
            let fresh = !entries.by_key.contains_key(&key);
            let pool = match guest {
                Some(_) => &service.stream.guest_transcodes,
                None => &service.stream.transcodes,
            };
            if fresh && pool.available_permits() == 0 {
                drop(entries);
                self.drop_abandoned();
                entries = self.lock();
            }
            if !entries.by_key.contains_key(&key) {
                entries.next += 1;
                let serial = entries.next;
                let (send, done) = watch::channel(None);
                // The task cannot finish before the entry exists: it has to
                // take this lock to publish its result.
                let task = tokio::spawn(run(
                    Arc::downgrade(self),
                    service.clone(),
                    key.clone(),
                    serial,
                    plan.clone(),
                    start,
                    guest,
                    send,
                ));
                entries.by_key.insert(
                    key.clone(),
                    Entry {
                        serial,
                        done,
                        file: None,
                        waiters: 0,
                        used: Instant::now(),
                        task: Some(task.abort_handle()),
                    },
                );
            }
            let entry = entries.by_key.get_mut(&key).expect("just inserted");
            entry.used = Instant::now();
            if let Some(file) = &entry.file {
                return Ok(file.clone());
            }
            entry.waiters += 1;
            let waiter = Waiter {
                cache: self.clone(),
                key: key.clone(),
                serial: entry.serial,
            };
            (entry.done.clone(), waiter)
        };
        let outcome = done.wait_for(Option::is_some).await;
        outcome
            .ok()
            .and_then(|value| value.clone())
            .unwrap_or(Err(Failure::Source))
    }
}

/// One request waiting for a running conversion.
struct Waiter {
    cache: Arc<Cache>,
    key: String,
    serial: u64,
}

impl Drop for Waiter {
    fn drop(&mut self) {
        {
            let mut entries = self.cache.lock();
            let Some(entry) = entries
                .by_key
                .get_mut(&self.key)
                .filter(|e| e.serial == self.serial)
            else {
                return;
            };
            entry.waiters -= 1;
            if entry.waiters > 0 || entry.file.is_some() {
                return;
            }
            entry.used = Instant::now();
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let (cache, key, serial) = (
            Arc::downgrade(&self.cache),
            std::mem::take(&mut self.key),
            self.serial,
        );
        runtime.spawn(async move {
            tokio::time::sleep(ABANDON_GRACE).await;
            let Some(cache) = cache.upgrade() else { return };
            let mut entries = cache.lock();
            let abandoned = entries.by_key.get(&key).is_some_and(|e| {
                e.serial == serial
                    && e.waiters == 0
                    && e.file.is_none()
                    && e.used.elapsed() >= ABANDON_GRACE
            });
            if abandoned {
                if let Some(task) = entries.by_key.remove(&key).and_then(|e| e.task) {
                    // Dropping the task kills ffmpeg and removes the file.
                    task.abort();
                }
            }
        });
    }
}

async fn run(
    cache: Weak<Cache>,
    service: Arc<DaemonService>,
    key: String,
    serial: u64,
    plan: Plan,
    start: f64,
    guest: Option<String>,
    send: watch::Sender<Option<Outcome>>,
) {
    let outcome = Box::pin(convert(&service.stream, &plan, start, guest.as_deref()))
        .await
        .map(Arc::new);
    drop(service);
    let Some(cache) = cache.upgrade() else { return };
    {
        let mut entries = cache.lock();
        match (&outcome, entries.by_key.get_mut(&key)) {
            (Ok(file), Some(entry)) if entry.serial == serial => {
                entry.file = Some(file.clone());
                entry.used = Instant::now();
                entry.task = None;
                entries.trim();
            }
            // A failure is not cached: the next request tries again.
            (Err(_), Some(entry)) if entry.serial == serial => {
                entries.by_key.remove(&key);
            }
            _ => {}
        }
    }
    let ok = outcome.is_ok();
    let _ = send.send(Some(outcome));
    // Only the entry and response bodies keep the file from here on.
    drop(send);
    if !ok {
        return;
    }
    let cache = {
        let weak = Arc::downgrade(&cache);
        drop(cache);
        weak
    };
    loop {
        let wait = {
            let Some(cache) = cache.upgrade() else { return };
            let mut entries = cache.lock();
            let Some(entry) = entries.by_key.get(&key).filter(|e| e.serial == serial) else {
                return;
            };
            let idle = entry.used.elapsed();
            if idle >= IDLE_TTL {
                entries.by_key.remove(&key);
                return;
            }
            IDLE_TTL - idle
        };
        tokio::time::sleep(wait).await;
    }
}

async fn convert(
    limits: &StreamLimits,
    plan: &Plan,
    start: f64,
    guest: Option<&str>,
) -> Result<Converted, Failure> {
    // A guest converts in the guests' slots, one at a time.
    let _slot = limits.converter(guest, true).await.ok_or(Failure::Busy)?;
    // 160 kbit/s is 20 kB a second.
    let estimate = plan
        .duration
        .filter(|d| d.is_finite() && *d > 0.0)
        .map_or(u64::MAX, |d| (d * 30_000.0) as u64);
    let limit = estimate
        .max(MIN_RESERVATION)
        .min(limits.output_cap)
        .min(limits.output_total);
    // As for downloads, a guest's file is smaller and comes out of the guests' half.
    let limit = if guest.is_some() {
        limit.min(limits.output_cap / 2)
    } else {
        limit
    };
    let mut guest_reservation = match guest {
        Some(_) => {
            limits
                .converted
                .make_guest_room([&limits.guest_output, &limits.output], permits(limit));
            let held = limits.guest_output.clone();
            Some(
                held.try_acquire_many_owned(permits(limit))
                    .map_err(|_| Failure::Busy)?,
            )
        }
        None => {
            limits.converted.make_room(&limits.output, permits(limit));
            None
        }
    };
    let mut reservation = limits
        .output
        .clone()
        .try_acquire_many_owned(permits(limit))
        .map_err(|_| Failure::Busy)?;
    let _ = tokio::fs::create_dir_all(&limits.tmp_dir).await;
    let temp =
        input::TempFile::create(&limits.tmp_dir, "play-", ".m4a").map_err(|_| Failure::Source)?;
    let output = temp.to_string_lossy().into_owned();
    let mut args = ffmpeg_args(plan, Target::Aac, start, &[], false, &output, None, false);
    let at = args.len() - 1;
    args.splice(
        at..at,
        ["-movflags", "+faststart", "-fs", &limit.to_string()].map(String::from),
    );
    let finished = tokio::time::timeout(limits.download_timeout, async {
        // `download`: the whole input, so a live source is refused.
        let (mut child, mut pump) = Box::pin(start_ffmpeg(limits, plan, args, false, true)).await?;
        if !child.child().wait().await.map_err(|_| ())?.success() {
            return Err(input::Refused::Failed);
        }
        pump.finish().await?;
        Ok(())
    })
    .await;
    let len = std::fs::metadata(&*temp).map_or(0, |m| m.len());
    match finished {
        Ok(Err(input::Refused::Indefinite)) => return Err(Failure::Live),
        // `-fs` stops with success a little before the limit.
        _ if len >= limit.saturating_sub(CHUNK as u64) => return Err(Failure::TooLarge),
        Ok(Ok(())) if len > 0 => {}
        _ => return Err(Failure::Source),
    }
    let kept = permits(len).min(permits(limit)) as usize;
    let budget = reservation.split(kept).ok_or(Failure::Source)?;
    let guest_budget = match guest_reservation.as_mut() {
        Some(held) => Some(held.split(kept).ok_or(Failure::Source)?),
        None => None,
    };
    Ok(Converted {
        path: temp,
        len,
        _budget: budget,
        guest_budget,
    })
}

/// What one converted file is made of. Provider URLs are not part of it: they
/// change on every resolution while the audio stays the same.
pub(super) async fn key(id: &str, public_only: bool, plan: &Plan, start: f64) -> String {
    let file = match &plan.origin {
        Origin::File(path) => tokio::fs::metadata(path).await.ok().map(|m| {
            let modified = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
            serde_json::json!([path, m.len(), modified.map(|d| d.as_nanos().to_string())])
        }),
        Origin::Http(_) => None,
    };
    let parts = serde_json::json!([
        id,
        public_only,
        format!("{start:.3}"),
        plan.range,
        plan.duration,
        plan.analysis_source_id,
        plan.beats,
        file,
    ]);
    format!("{:x}", Sha256::digest(parts.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::Semaphore;

    fn add(cache: &Cache, dir: &std::path::Path, budget: &Arc<Semaphore>, key: &str, guest: bool) {
        let file = Converted {
            path: input::TempFile::create(dir, "play-", ".m4a").unwrap(),
            len: 1,
            _budget: budget.clone().try_acquire_many_owned(1).unwrap(),
            guest_budget: guest.then(|| budget.clone().try_acquire_many_owned(1).unwrap()),
        };
        let entry = Entry {
            serial: 0,
            done: watch::channel(None).1,
            file: Some(Arc::new(file)),
            waiters: 0,
            used: Instant::now(),
            task: None,
        };
        cache.lock().by_key.insert(key.into(), entry);
    }

    #[test]
    fn a_guests_conversion_never_pushes_out_the_hosts_files() {
        let dir = tempfile::tempdir().unwrap();
        let budget = Arc::new(Semaphore::new(100));
        let full = Semaphore::new(0);
        let cache = Cache::default();
        add(&cache, dir.path(), &budget, "host", false);
        add(&cache, dir.path(), &budget, "guest", true);
        cache.make_guest_room([&full, &full], 1);
        assert!(cache.ready("host").is_some() && cache.ready("guest").is_none());
        for n in 0..=MAX_FILES {
            add(&cache, dir.path(), &budget, &format!("guest-{n}"), true);
        }
        cache.lock().trim();
        assert!(cache.ready("host").is_some(), "the host's file stays");
        assert_eq!(cache.lock().by_key.len(), MAX_FILES + 1);
        // The host may take a guest's room, a guest's before its own.
        add(&cache, dir.path(), &budget, "host-2", false);
        cache.lock().evict_one(None);
        assert!(cache.ready("host").is_some() && cache.ready("host-2").is_some());
    }
}
