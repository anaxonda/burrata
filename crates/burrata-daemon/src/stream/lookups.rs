//! Lookups of exact YouTube songs that are under way.
//!
//! A slow computer can need longer to find a song's address than a request should wait. The
//! request is then answered with "taking too long", but the lookup goes on until
//! [`LOOKUP_BUDGET`] and its result is kept, so asking again joins it instead of starting the
//! extractor once more. It stops when its listeners closed their requests, or, after it
//! outlived them, when they have another song looked up.
use super::PlanError;
use std::{
    collections::HashMap,
    future::Future,
    sync::{Mutex, MutexGuard},
    time::Duration,
};
use tokio::sync::watch;

/// How long a request waits for a lookup.
#[cfg(not(test))]
pub(super) const LOOKUP_WAIT: Duration = Duration::from_secs(30);
/// How long a lookup may take, whoever waits for it.
#[cfg(not(test))]
pub(super) const LOOKUP_BUDGET: Duration = Duration::from_secs(75);
// Hosted Windows runners are slow.
#[cfg(test)]
pub(super) const LOOKUP_WAIT: Duration = Duration::from_secs(if cfg!(windows) { 12 } else { 4 });
#[cfg(test)]
pub(super) const LOOKUP_BUDGET: Duration = Duration::from_secs(if cfg!(windows) { 36 } else { 12 });
/// Lookups at one time; guests' own have a smaller limit where they are made.
const MAX_LOOKUPS: usize = 32;

type Outcome<T> = Result<T, PlanError>;

struct Running<T> {
    serial: u64,
    song: String,
    done: watch::Receiver<Option<Outcome<T>>>,
    waiters: usize,
    /// Listeners whose request was answered before the lookup ended.
    expected: Vec<String>,
    task: tokio::task::AbortHandle,
}

impl<T> Running<T> {
    fn abandoned(&self) -> bool {
        self.waiters == 0 && self.expected.is_empty()
    }
}

struct State<T> {
    running: HashMap<String, Running<T>>,
    serial: u64,
    closed: bool,
}

pub(super) struct Lookups<T>(Mutex<State<T>>);

impl<T> Default for Lookups<T> {
    fn default() -> Self {
        Self(Mutex::new(State {
            running: HashMap::new(),
            serial: 0,
            closed: false,
        }))
    }
}

impl<T> Lookups<T> {
    fn lock(&self) -> MutexGuard<'_, State<T>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// One request waiting for a lookup.
struct Waiter<'a, T> {
    lookups: &'a Lookups<T>,
    key: &'a str,
    serial: u64,
    /// Set when the request is answered while the lookup goes on.
    stays: Option<&'a str>,
}

impl<T> Drop for Waiter<'_, T> {
    fn drop(&mut self) {
        let mut state = self.lookups.lock();
        let entry = state.running.get_mut(self.key);
        let Some(entry) = entry.filter(|entry| entry.serial == self.serial) else {
            return;
        };
        entry.waiters -= 1;
        if let Some(listener) = self
            .stays
            .filter(|who| !entry.expected.iter().any(|e| e == who))
        {
            entry.expected.push(listener.to_owned());
        }
        if entry.abandoned() {
            entry.task.abort();
            state.running.remove(self.key);
        }
    }
}

impl<T: Clone + Send + Sync + 'static> Lookups<T> {
    /// The result of the lookup `key` of `song` for `listener`: the one under way, or `work`
    /// started on `pool`. `None`: not found within `wait`; the lookup goes on.
    pub(super) async fn find<F>(
        &self,
        key: &str,
        song: &str,
        listener: &str,
        wait: Duration,
        pool: &tokio::runtime::Runtime,
        work: impl FnOnce() -> F,
    ) -> Option<Outcome<T>>
    where
        F: Future<Output = Outcome<T>> + Send + 'static,
    {
        let (mut done, mut waiter) = {
            let mut state = self.lock();
            // The listener went on to another song.
            state.running.retain(|_, entry| {
                if entry.song != song {
                    entry.expected.retain(|who| who != listener);
                }
                if entry.abandoned() {
                    entry.task.abort();
                }
                !entry.abandoned()
            });
            // One that has just ended is asked for afresh: its plan would have been kept.
            state
                .running
                .retain(|_, entry| entry.done.borrow().is_none());
            if !state.running.contains_key(key) {
                if state.closed || state.running.len() >= MAX_LOOKUPS {
                    return Some(Err(super::busy()));
                }
                state.serial += 1;
                let (send, done) = watch::channel(None);
                let work = work();
                let task = pool.spawn(async move {
                    let found = tokio::time::timeout(LOOKUP_BUDGET, work).await;
                    send.send_replace(Some(found.unwrap_or_else(|_| Err(super::too_slow(None)))));
                });
                let entry = Running {
                    serial: state.serial,
                    song: song.to_owned(),
                    done,
                    waiters: 0,
                    expected: Vec::new(),
                    task: task.abort_handle(),
                };
                state.running.insert(key.to_owned(), entry);
            }
            let entry = state.running.get_mut(key)?;
            entry.waiters += 1;
            entry.expected.retain(|who| who != listener);
            let waiter = Waiter {
                lookups: self,
                key,
                serial: entry.serial,
                stays: None,
            };
            (entry.done.clone(), waiter)
        };
        let ended = tokio::time::timeout(wait, done.wait_for(Option::is_some)).await;
        let ended = ended.map(|found| found.map(|found| found.clone()));
        match ended {
            Ok(Ok(found)) => found,
            Ok(Err(_)) => Some(Err(super::unavailable())),
            Err(_) => {
                waiter.stays = Some(listener);
                None
            }
        }
    }

    pub(super) fn is_closed(&self) -> bool {
        self.lock().closed
    }

    /// Stop everything; the server is ending.
    pub(super) fn close(&self) {
        let mut state = self.lock();
        state.closed = true;
        for (_, entry) in state.running.drain() {
            entry.task.abort();
        }
    }

    #[cfg(test)]
    pub(super) fn running(&self) -> usize {
        let state = self.lock();
        let open = |entry: &&Running<T>| entry.done.borrow().is_none();
        state.running.values().filter(open).count()
    }
}
