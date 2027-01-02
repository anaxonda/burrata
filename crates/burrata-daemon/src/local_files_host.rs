//! The daemon's side of the window's local-file tools (`handlers/local_files`): startup problems,
//! the playlist folder watcher and the playlist enrichment job, each running once.
use burrata_core::event_sink::EventSink;
use burrata_engine::{playback_history::PlaybackHistory, playlist_watch::PlaylistWatcher};
use burrata_providers::acquisition::AcquisitionManager;
use burrata_service::{handlers::LocalFilesHost, media_server, BoxFuture};
use burrata_store::storage::Store;
use serde_json::Value;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::task::JoinHandle;

#[derive(Default)]
struct Workers {
    stopped: bool,
    starting: Option<JoinHandle<()>>,
    watcher: Option<PlaylistWatcher>,
    enrichment: Option<JoinHandle<()>>,
}

pub struct DaemonLocalFiles {
    subsonic: Arc<media_server::Service>,
    diagnostics: Mutex<Vec<String>>,
    workers: Arc<Mutex<Workers>>,
}

impl DaemonLocalFiles {
    pub fn new(subsonic: Arc<media_server::Service>) -> Self {
        Self {
            subsonic,
            diagnostics: Default::default(),
            workers: Default::default(),
        }
    }

    /// Remember a problem of this start for the window to show.
    pub fn note(&self, issue: &str) {
        if let Ok(mut diagnostics) = self.diagnostics.lock() {
            diagnostics.push(issue.to_owned());
        }
    }

    /// Watch the playlist folders and fill in playlist songs, as the desktop app does. Call once,
    /// after startup file recovery.
    pub fn start_workers(
        self: &Arc<Self>,
        events: Arc<dyn EventSink>,
        store: Arc<Store>,
        history: Arc<PlaybackHistory>,
        acquisition: Arc<AcquisitionManager>,
    ) {
        let Ok(mut workers) = self.workers.lock() else {
            return;
        };
        if workers.stopped || workers.starting.is_some() {
            return;
        }
        workers.enrichment = Some(tokio::spawn(burrata_service::playlist_enrichment::run(
            acquisition,
        )));
        // Registering a large music folder takes a while: off the async workers.
        let host = Arc::downgrade(self);
        workers.starting = Some(tokio::task::spawn_blocking(move || {
            let started = PlaylistWatcher::start(events, store, history);
            let Some(host) = host.upgrade() else {
                return;
            };
            match started {
                Ok(watcher) => {
                    let Ok(mut workers) = host.workers.lock() else {
                        return;
                    };
                    if workers.stopped {
                        drop(workers);
                        drop(watcher);
                    } else {
                        workers.watcher = Some(watcher);
                    }
                }
                Err(error) => host.note(&error),
            }
        }));
    }
}

impl LocalFilesHost for DaemonLocalFiles {
    fn diagnostics(&self) -> Vec<String> {
        self.diagnostics
            .lock()
            .map(|diagnostics| diagnostics.clone())
            .unwrap_or_default()
    }

    fn playlist_watcher_running(&self) -> bool {
        self.workers.lock().is_ok_and(|workers| {
            !workers.stopped
                && workers
                    .watcher
                    .as_ref()
                    .is_some_and(PlaylistWatcher::is_running)
        })
    }

    fn download_dir(&self) -> Option<PathBuf> {
        dirs::download_dir()
    }

    fn seed_subsonic(&self, path: Option<PathBuf>) -> BoxFuture<'_, Result<Value, String>> {
        Box::pin(async move {
            let status = self.subsonic.import_strawberry(path).await?;
            serde_json::to_value(status).map_err(|error| error.to_string())
        })
    }

    fn shutdown(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let (starting, enrichment) = match self.workers.lock() {
                Ok(mut workers) => {
                    workers.stopped = true;
                    (workers.starting.take(), workers.enrichment.take())
                }
                Err(_) => return,
            };
            if let Some(enrichment) = enrichment {
                enrichment.abort();
                let _ = enrichment.await;
            }
            if let Some(starting) = starting {
                let _ = starting.await;
            }
            let watcher = self
                .workers
                .lock()
                .ok()
                .and_then(|mut workers| workers.watcher.take());
            let _ = tokio::task::spawn_blocking(move || drop(watcher)).await;
        })
    }
}
