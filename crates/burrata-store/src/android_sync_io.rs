//! Opt-in Android debug diagnostics for synchronous device-sync store work.
use std::{
    cell::Cell,
    fs,
    marker::PhantomData,
    rc::Rc,
    sync::{
        atomic::{AtomicUsize, Ordering},
        OnceLock,
    },
    time::Instant,
};

type Reporter = fn(&'static str, u128, u64, u64);
static REPORT: OnceLock<Reporter> = OnceLock::new();
const MAX_OUTER_REPORTS: usize = 80;
const MAX_DETAIL_REPORTS: usize = 48;
const MIN_LOGICAL_BYTES: u64 = 1024 * 1024;
static OUTER_REPORTS: AtomicUsize = AtomicUsize::new(0);
static DETAIL_REPORTS: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static COLLECT_DETAIL: Cell<bool> = const { Cell::new(false) };
}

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
pub struct Sample {
    phase: &'static str,
    started: Instant,
    before: Counters,
    report: Reporter,
    detail: bool,
    previous_detail: Option<bool>,
    _thread_bound: PhantomData<Rc<()>>,
}

pub fn sample(phase: &'static str) -> Option<Sample> {
    start_sample(phase, false, false)
}

/// Only the first round collects the local snapshot. Other rounds keep the
/// parent measurement, without spending the separate detail budget.
pub fn sample_initiator(first: bool) -> Option<Sample> {
    start_sample("initiator_collect_select", false, first)
}

pub(crate) fn sample_collect_detail(phase: &'static str) -> Option<Sample> {
    REPORT.get()?;
    if !COLLECT_DETAIL.get() {
        return None;
    }
    start_sample(phase, true, false)
}

fn budget(detail: bool) -> (&'static AtomicUsize, usize) {
    if detail {
        (&DETAIL_REPORTS, MAX_DETAIL_REPORTS)
    } else {
        (&OUTER_REPORTS, MAX_OUTER_REPORTS)
    }
}

fn start_sample(phase: &'static str, detail: bool, enable_detail: bool) -> Option<Sample> {
    let report = *REPORT.get()?;
    let (reports, max_reports) = budget(detail);
    if reports.load(Ordering::Relaxed) >= max_reports {
        return None;
    }
    let before = Counters::current()?;
    Some(Sample {
        phase,
        before,
        started: Instant::now(),
        report,
        detail,
        previous_detail: enable_detail.then(|| COLLECT_DETAIL.replace(true)),
        _thread_bound: PhantomData,
    })
}

impl Drop for Sample {
    fn drop(&mut self) {
        if let Some(previous) = self.previous_detail {
            COLLECT_DETAIL.set(previous);
        }
        let elapsed_us = self.started.elapsed().as_micros();
        let Some(after) = Counters::current() else {
            return;
        };
        let logical_bytes = after
            .logical_bytes
            .saturating_sub(self.before.logical_bytes);
        let (reports, max_reports) = budget(self.detail);
        if (!self.detail && logical_bytes < MIN_LOGICAL_BYTES)
            || reports
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                    (count < max_reports).then_some(count + 1)
                })
                .is_err()
        {
            return;
        }
        let read_calls = after.read_calls.saturating_sub(self.before.read_calls);
        (self.report)(self.phase, elapsed_us, logical_bytes, read_calls);
    }
}
