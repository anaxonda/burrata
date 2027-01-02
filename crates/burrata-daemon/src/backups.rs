//! Backups on the daemon: the restore host (a staged restore is applied by
//! the next start, so "restart" ends the process with a distinct status for
//! its supervisor) and the backup manager's headless hooks.
use crate::window_host::DaemonWindow;
use burrata_core::event_sink::EventSink;
use burrata_engine::backup_manager::{BackupHooks, BackupManager, RestoreHost};
use burrata_service::handlers::WindowBridgeHost as _;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Weak,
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

/// The app's library behind a window. The schedule runs from the first window on: a player no
/// window ever reached has no preferences, and its backups could push out complete ones. Each
/// page that is ready hands its preferences over, for backups made after its window is gone.
pub(crate) fn follow_window(
    window: &Arc<DaemonWindow>,
    manager: Weak<BackupManager>,
    events: Arc<dyn EventSink>,
) {
    let (schedules, sink) = (manager.clone(), events.clone());
    window.when_first_attached(move || {
        if let Some(manager) = schedules.upgrade() {
            manager.start_scheduler(sink);
        }
    });
    let held = Arc::downgrade(window);
    window.when_page_ready(move || {
        let (manager, events, window) = (manager.clone(), events.clone(), held.clone());
        tokio::task::spawn_blocking(move || {
            // A page still loading its stored state does not answer yet.
            for _ in 0..3 {
                let (Some(manager), Some(window)) = (manager.upgrade(), window.upgrade()) else {
                    return;
                };
                match manager.page_preferences(events.as_ref()) {
                    Ok(preferences) => {
                        if let Err(error) = window.keep_preferences(&preferences) {
                            eprintln!("burrata-daemon: {}", error.message);
                        }
                        return;
                    }
                    Err(_) => std::thread::sleep(std::time::Duration::from_secs(5)),
                }
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn made_up(dir: &std::path::Path) -> (Arc<BackupManager>, Arc<DaemonWindow>) {
        let store = Arc::new(
            burrata_engine::storage_open::open_store(&dir.join("library.sqlite")).unwrap(),
        );
        let history = Arc::new(
            burrata_engine::playback_history::PlaybackHistory::open_with_barrier(
                &dir.join("history.sqlite"),
                store.library_write_barrier(),
            )
            .unwrap(),
        );
        let window = Arc::new(DaemonWindow::new(store.clone(), None, dir.to_path_buf()));
        let manager = Arc::new(BackupManager::new(dir.to_path_buf(), store, history));
        (manager, window)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_schedule_starts_with_the_first_window_and_its_page_hands_preferences_over() {
        let dir = tempfile::tempdir().unwrap();
        let (manager, window) = made_up(dir.path());
        follow_window(&window, Arc::downgrade(&manager), window.clone());
        assert!(!manager.scheduling(), "no window has reached this player");
        let mut attached = window.attach();
        assert!(manager.scheduling());
        window.page_ready(&json!({"ready": true}));
        let asked = attached.requests.recv().await.unwrap();
        assert_eq!(asked["name"], "backup-checkpoint-request");
        let response = serde_json::from_value(json!({
            "requestId": asked["payload"]["requestId"],
            "frontendPreferences": {"burrata.waveform-enabled.v1": true, "made-up": "no"},
        }))
        .unwrap();
        manager.submit_frontend_checkpoint(response).unwrap();
        // The window crashes: what it handed over at the start is there.
        drop(attached);
        for _ in 0..100 {
            if window.left_behind() != Some(json!({})) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(
            window.left_behind(),
            Some(json!({"burrata.waveform-enabled.v1": true}))
        );
    }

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
