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

pub(crate) fn snapshot() -> Option<Phases> {
    PROCESS_START.get()?;
    PHASES.lock().ok().map(|phases| *phases)
}

const READINESS_PHASES: [&str; 17] = [
    "shell.mounted",
    "hydration",
    "hydration.preferences",
    "hydration.playbackRead",
    "hydration.playbackApply",
    "lifecycle.begin",
    "playback.migrate",
    "playback.nativeInit",
    "listener.layout",
    "listener.queue",
    "listener.queueCancel",
    "listener.search",
    "listener.panel",
    "listener.navigation",
    "listener.identify",
    "listener.identifyCancel",
    "ready.ipc",
];
static READINESS_ENABLED: OnceLock<bool> = OnceLock::new();
static READINESS: Mutex<[Option<&'static str>; READINESS_PHASES.len()]> =
    Mutex::new([None; READINESS_PHASES.len()]);

fn readiness_enabled() -> bool {
    *READINESS_ENABLED.get_or_init(|| {
        std::env::var("BURRATA_READINESS_DIAGNOSTIC").is_ok_and(|value| value == "1")
    })
}

pub(crate) fn readiness_init_script() -> &'static str {
    if readiness_enabled() {
        "if(window===window.top)Object.defineProperty(window,'__BURRATA_READINESS_DIAGNOSTIC__',{value:true});"
    } else {
        ""
    }
}

pub(crate) fn record_readiness(phase: &str, status: &str) {
    if !readiness_enabled() {
        return;
    }
    let Some(index) = READINESS_PHASES.iter().position(|name| *name == phase) else {
        return;
    };
    let status = match status {
        "started" => "started",
        "passed" => "passed",
        "refused" => "refused",
        _ => return,
    };
    if let Ok(mut phases) = READINESS.lock() {
        // Preserve the first terminal observation and ignore delayed starts.
        if matches!(phases[index], None | Some("started")) {
            phases[index] = Some(status);
        }
    }
}

pub(crate) fn readiness_snapshot() -> Option<std::collections::BTreeMap<&'static str, &'static str>> {
    if !readiness_enabled() {
        return None;
    }
    let phases = READINESS.lock().ok()?;
    Some(
        READINESS_PHASES
            .into_iter()
            .zip(phases.iter().copied())
            .filter_map(|(phase, status)| status.map(|status| (phase, status)))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    // The opt-in is process-local, so exercise both values in fresh test processes.
    #[test]
    fn readiness_source_gate() {
        match std::env::var("BURRATA_READINESS_TEST_CHILD").as_deref() {
            Ok("disabled") => {
                assert!(readiness_init_script().is_empty());
                record_readiness("shell.mounted", "passed");
                assert!(readiness_snapshot().is_none());
            }
            Ok("enabled") => {
                assert!(readiness_init_script().contains("window===window.top"));
                assert!(readiness_snapshot().unwrap().is_empty());
                record_readiness("unexpected-phase", "passed");
                record_readiness("shell.mounted", "unexpected-status");
                assert!(readiness_snapshot().unwrap().is_empty());
                record_readiness("shell.mounted", "passed");
                record_readiness("hydration", "started");
                assert_eq!(readiness_snapshot().unwrap()["hydration"], "started");
                record_readiness("hydration", "refused");
                record_readiness("hydration", "started");
                record_readiness("hydration", "passed");
                assert_eq!(
                    readiness_snapshot().unwrap(),
                    std::collections::BTreeMap::from([
                        ("hydration", "refused"),
                        ("shell.mounted", "passed"),
                    ])
                );
            }
            _ => {
                for (case, setting) in [("disabled", "0"), ("enabled", "1")] {
                    let result = Command::new(std::env::current_exe().unwrap())
                        .args(["--exact", "startup_phases::tests::readiness_source_gate"])
                        .env("BURRATA_READINESS_TEST_CHILD", case)
                        .env("BURRATA_READINESS_DIAGNOSTIC", setting)
                        .output()
                        .unwrap();
                    assert!(
                        result.status.success()
                            && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
                        "readiness subprocess {case} did not pass: {}",
                        String::from_utf8_lossy(&result.stdout)
                    );
                }
            }
        }
    }
}
