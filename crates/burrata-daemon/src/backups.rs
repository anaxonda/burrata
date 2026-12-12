//! Backups on the daemon: the restore host (a staged restore is applied by
//! the next start, so "restart" ends the process with a distinct status for
//! its supervisor) and the backup manager's headless hooks.
use burrata_core::event_sink::EventSink;
use burrata_engine::backup_manager::{BackupHooks, RestoreHost};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use tokio::sync::Notify;

/// Exit status of a daemon that stopped so a staged restore can be applied.
pub const RESTART_EXIT_CODE: u8 = 75;

#[derive(Default)]
pub struct RestartSignal {
    requested: AtomicBool,
    notify: Notify,
}

impl RestartSignal {
    pub fn requested(&self) -> bool {
        self.requested.load(Ordering::SeqCst)
    }

    /// Resolves once a restart has been requested.
    pub async fn wait(&self) {
        loop {
            let notified = self.notify.notified();
            if self.requested() {
                return;
            }
            notified.await;
        }
    }

    pub fn request(&self) {
        self.requested.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }
}

pub struct DaemonRestoreHost {
    pub events: Arc<dyn EventSink>,
    pub signal: Arc<RestartSignal>,
}

impl RestoreHost for DaemonRestoreHost {
    fn events(&self) -> Arc<dyn EventSink> {
        self.events.clone()
    }

    fn restart(&self) {
        self.signal.request();
    }
}

/// No webview, no media-server connection to carry over, no enrichment worker.
pub fn hooks() -> BackupHooks {
    BackupHooks {
        app_version: env!("BURRATA_APP_VERSION"),
        headless: true,
        ..BackupHooks::default()
    }
}
