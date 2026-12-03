//! One process-local startup event. Fixed phase names and monotonic milliseconds.
use serde::Serialize;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex, OnceLock,
    },
    time::Instant,
};

static FIRST_IPC: AtomicBool = AtomicBool::new(false);
static PROCESS_START: OnceLock<Instant> = OnceLock::new();
static PHASES: Mutex<Phases> = Mutex::new(Phases {
    process_start: 0,
    storage_open: None,
    migrations: None,
    window_created: None,
    first_ipc_served: None,
    deferred_work_started: None,
});

#[derive(Clone, Copy)]
pub(crate) enum Phase {
    StorageOpen,
    Migrations,
    WindowCreated,
    FirstIpcServed,
    DeferredWorkStarted,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Phases {
    process_start: u64,
    storage_open: Option<u64>,
    migrations: Option<u64>,
    window_created: Option<u64>,
    first_ipc_served: Option<u64>,
    deferred_work_started: Option<u64>,
}

pub(crate) fn begin() {
    PROCESS_START.get_or_init(Instant::now);
}

pub(crate) fn mark(phase: Phase) {
    let Some(start) = PROCESS_START.get() else {
        return;
    };
    let elapsed = start.elapsed().as_millis().min(u64::MAX as u128) as u64;
    let Ok(mut phases) = PHASES.lock() else {
        return;
    };
    let slot = match phase {
        Phase::StorageOpen => &mut phases.storage_open,
        Phase::Migrations => &mut phases.migrations,
        Phase::WindowCreated => &mut phases.window_created,
        Phase::FirstIpcServed => &mut phases.first_ipc_served,
        Phase::DeferredWorkStarted => &mut phases.deferred_work_started,
    };
    slot.get_or_insert(elapsed);
}

pub(crate) fn mark_ipc_served() {
    if !FIRST_IPC.load(Ordering::Relaxed) && !FIRST_IPC.swap(true, Ordering::Relaxed) {
        mark(Phase::FirstIpcServed);
    }
}

/// Sample the same process-local monotonic origin used by all phase marks.
pub(crate) fn elapsed_ms() -> Option<f64> {
    PROCESS_START
        .get()
        .map(|start| start.elapsed().as_secs_f64() * 1_000.0)
}

pub(crate) fn snapshot() -> Option<Phases> {
    PROCESS_START.get()?;
    PHASES.lock().ok().map(|phases| *phases)
}
