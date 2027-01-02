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

/// No webview.
/// `window`: the app's own window answers backup checkpoints with its preferences.
/// `without_window`: see [`BackupHooks::without_window`].
pub fn hooks(
    window: bool,
    without_window: Option<Arc<dyn Fn() -> Option<serde_json::Value> + Send + Sync>>,
) -> BackupHooks {
    BackupHooks {
        app_version: env!("BURRATA_APP_VERSION"),
        headless: !window,
        without_window,
        enrichment_progress: Arc::new(burrata_service::playlist_enrichment::progress),
        preserve_connection: Arc::new(burrata_service::media_server::preserve_current_connection),
        ..BackupHooks::default()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn a_restore_keeps_the_media_server_connections() {
        let dir = tempfile::tempdir().unwrap();
        let open =
            |name: &str| burrata_engine::storage_open::open_store(&dir.path().join(name)).unwrap();
        let (current, staged) = (open("current.sqlite"), open("staged.sqlite"));
        let keys = ["jellyfin.connection.v1", "subsonic.connection.v1"];
        for key in keys {
            let connection = json!({"endpoint": "http://music.test", "username": "me",
                "account": "a", "visible": true, "allowFallback": false});
            current.set_json_preference(key, &connection).unwrap();
        }
        (super::hooks(false, None).preserve_connection)(&current, &staged).unwrap();
        for key in keys {
            let kept = staged.get_json_preference(key).unwrap().unwrap();
            assert_eq!(kept["endpoint"], "http://music.test", "{key}");
            assert_eq!(kept["visible"], true, "{key}");
        }
    }
}
