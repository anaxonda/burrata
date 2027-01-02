//! A background thread that can be asked to end between two steps of its work, so that a host
//! can wait for every writer before it gives its library up.
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// What the work asks between its steps. The default is never stopped.
#[derive(Clone, Default)]
pub struct Stop(Arc<AtomicBool>);

impl Stop {
    pub fn requested(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    /// Pause on the worker's own thread; `false` means end now.
    pub fn sleep(&self, duration: Duration) -> bool {
        let until = Instant::now() + duration;
        while !self.requested() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return true;
            }
            std::thread::park_timeout(left);
        }
        false
    }
}

/// Dropping it leaves the thread running.
pub struct Worker {
    stop: Stop,
    thread: JoinHandle<()>,
}

impl Worker {
    pub fn spawn(name: &str, work: impl FnOnce(&Stop) + Send + 'static) -> std::io::Result<Self> {
        let stop = Stop::default();
        let seen = stop.clone();
        let thread = std::thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || work(&seen))?;
        Ok(Self { stop, thread })
    }

    /// Blocks until the thread has ended.
    pub fn stop_and_wait(self) {
        self.stop.0.store(true, Ordering::Release);
        self.thread.thread().unpark();
        let _ = self.thread.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sleeping_worker_ends_at_once_and_is_waited_for() {
        let ended = Arc::new(AtomicBool::new(false));
        let seen = ended.clone();
        let worker = Worker::spawn("test", move |stop| {
            while stop.sleep(Duration::from_secs(3600)) {}
            seen.store(true, Ordering::SeqCst);
        })
        .unwrap();
        worker.stop_and_wait();
        assert!(ended.load(Ordering::SeqCst));
    }
}
