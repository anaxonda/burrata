//! Opt-in Android debug diagnostics for synchronous device-sync store work.
use std::{
    fs,
    sync::{
        atomic::{AtomicUsize, Ordering},
        OnceLock,
    },
    time::Instant,
};

type Reporter = fn(&'static str, u128, u64, u64);
static REPORT: OnceLock<Reporter> = OnceLock::new();
const MAX_REPORTS: usize = 128;
const MIN_LOGICAL_BYTES: u64 = 1024 * 1024;
static REPORTS: AtomicUsize = AtomicUsize::new(0);

pub fn enable_android_sync_io(report: Reporter) {
    let _ = REPORT.set(report);
}

#[derive(Clone, Copy)]
struct Counters {
    logical_bytes: u64,
    read_calls: u64,
}

impl Counters {
    fn current() -> Option<Self> {
        let io = fs::read_to_string("/proc/thread-self/io").ok()?;
        let mut logical_bytes = None;
        let mut read_calls = None;
        for line in io.lines() {
            let (key, value) = line.split_once(':')?;
            match key {
                "rchar" => logical_bytes = value.trim().parse().ok(),
                "syscr" => read_calls = value.trim().parse().ok(),
                _ => {}
            }
        }
        Some(Self {
            logical_bytes: logical_bytes?,
            read_calls: read_calls?,
        })
    }
}

/// Keep this guard in the synchronous store closure so both samples run on one thread.
pub(super) struct Sample {
    phase: &'static str,
    started: Instant,
    before: Counters,
    report: Reporter,
}

pub(super) fn sample(phase: &'static str) -> Option<Sample> {
    let report = *REPORT.get()?;
    if REPORTS.load(Ordering::Relaxed) >= MAX_REPORTS {
        return None;
    }
    Some(Sample {
        phase,
        before: Counters::current()?,
        started: Instant::now(),
        report,
    })
}

impl Drop for Sample {
    fn drop(&mut self) {
        let elapsed_us = self.started.elapsed().as_micros();
        let Some(after) = Counters::current() else {
            return;
        };
        let logical_bytes = after
            .logical_bytes
            .saturating_sub(self.before.logical_bytes);
        if logical_bytes < MIN_LOGICAL_BYTES
            || REPORTS
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                    (count < MAX_REPORTS).then_some(count + 1)
                })
                .is_err()
        {
            return;
        }
        let read_calls = after.read_calls.saturating_sub(self.before.read_calls);
        (self.report)(self.phase, elapsed_us, logical_bytes, read_calls);
    }
}
