//! Handler context: the Tauri-free services a command needs. The app builds
//! one from its own `Arc`s (cheap clones); a daemon builds the same struct.
//! Host-only capabilities (webview/UI bridge, AppState-only managers) are
//! reached through narrow traits that later groups add here, so a headless
//! host can leave them out and answer `UNSUPPORTED`.
use burrata_core::event_sink::EventSink;
use burrata_engine::{analysis::AnalysisManager, playback_history::PlaybackHistory};
use burrata_providers::{
    acquisition::AcquisitionManager, artists::ArtistService, connections::ConnectionManager,
};
use burrata_store::storage::Store;
use std::sync::Arc;

#[derive(Clone)]
pub struct ServiceCtx {
    /// Who is calling; decides whether results may carry host paths. Default `Remote`.
    pub caller: crate::tracks::CallerScope,
    pub store: Arc<Store>,
    pub acquisition: Arc<AcquisitionManager>,
    pub artists: Arc<ArtistService>,
    pub connections: Arc<ConnectionManager>,
    pub analysis: Arc<AnalysisManager>,
    pub history: Arc<PlaybackHistory>,
    pub events: Arc<dyn EventSink>,
    /// Serialises library/radio/download mutations; shared with the app's
    /// own (not yet migrated) mutation handlers.
    pub mutations: Arc<tokio::sync::Mutex<()>>,
    /// Remote playlist service, once the app (or daemon) has registered it.
    pub remote_playlists: Option<Arc<burrata_providers::remote_playlists::RemotePlaylistService>>,
    /// Registry of cancellable provider reads shared with the app.
    pub provider_reads:
        Option<Arc<burrata_providers::provider_read_requests::ProviderReadRequests>>,
    pub provider_session: Option<Arc<dyn crate::ProviderSessionHost>>,
    pub autotag: Option<Arc<dyn crate::AutoTagHost>>,
    pub browser: Option<Arc<dyn crate::BrowserHost>>,
    pub playlist_enrichment: Option<Arc<dyn crate::PlaylistEnrichmentHost>>,
    pub collection_imports: Option<Arc<dyn crate::CollectionImportHost>>,
    pub artist_links: Option<Arc<dyn crate::ArtistLinkHost>>,
    pub playlist_edit: Option<Arc<dyn crate::PlaylistEditHost>>,
    pub playlist_export: Option<Arc<dyn crate::PlaylistExportHost>>,
    pub release_downloads: Option<Arc<dyn crate::ReleaseDownloadHost>>,
    /// Host-side downloads: operations, destination and post-download hooks.
    pub downloads: Arc<crate::download_ops::DownloadService>,
    /// Long-lived discovery service (search sessions survive between calls);
    /// when absent each call builds a fresh one.
    pub discovery: Option<Arc<burrata_providers::discovery::DiscoveryService>>,
    /// Live webview bridge; absent on a headless host.
    pub ui_bridge: Option<Arc<dyn crate::UiBridge>>,
    pub youtube_support: Option<Arc<dyn crate::YouTubeSupportHost>>,
    /// Backups (create, schedule, restore); absent on hosts without a backup manager.
    pub backups: Option<Arc<crate::backups::BackupService>>,
    /// Music-folder roots and indexing; absent on hosts without folder browsing.
    pub directory_browser: Option<Arc<burrata_providers::directory_browser::DirectoryBrowser>>,
    /// Explicit analysis jobs (loudness, waveform, selected BPM/key).
    pub analysis_jobs: Option<Arc<crate::analysis_jobs::AnalysisJobs>>,
    /// Native playback engine, once the host has started it.
    pub playback: Option<Arc<burrata_engine::playback::PlaybackService>>,
    /// Device sync (links, hub relay, sealed connection secrets); absent where unsupported.
    pub device_sync: Option<Arc<crate::device_sync::DeviceSyncService>>,
    /// App-only playback seam (webview fallback, queued receipts, queue undo).
    pub playback_frontend: Option<Arc<dyn crate::PlaybackFrontend>>,
    /// The desktop app's live-playback checks; only its own in-process context has one.
    pub local_guard: Option<Arc<dyn crate::LocalPlaybackGuard>>,
    /// Connected Subsonic/Jellyfin servers; absent on hosts without a media-server session.
    pub server_library: Option<Arc<dyn crate::ServerLibraryHost>>,
    /// App-run background library work (sort-availability backfill).
    pub library_backfill: Option<Arc<dyn crate::LibraryBackfillHost>>,
    /// Short slices of a track's source for detection on hosts that do not play it themselves.
    pub source_slices: Option<Arc<dyn crate::SourceSliceHost>>,
    /// Hosts of the window-only tool groups (`handlers/{local_files,restored,companion,window}`).
    pub local_files: Option<Arc<dyn crate::handlers::LocalFilesHost>>,
    pub restored: Option<Arc<dyn crate::handlers::RestoredHost>>,
    pub companion: Option<Arc<dyn crate::handlers::CompanionHost>>,
    pub window_bridge: Option<Arc<dyn crate::handlers::WindowBridgeHost>>,
}

impl ServiceCtx {
    /// This context for a guest's work, tasks it starts included: downloads and lookups go
    /// without the host's Spotify and YouTube sign-ins.
    pub fn without_host_accounts(&self) -> Self {
        Self {
            acquisition: std::sync::Arc::new(self.acquisition.without_host_accounts()),
            ..self.clone()
        }
    }

    /// Stop every background worker the service layer owns (download
    /// operations and acquisition jobs together) and wait for them, leaving unfinished
    /// jobs `interrupted`. Hosts call this once on exit or when handing the
    /// store to another host, before releasing the data directory.
    pub async fn shutdown_workers(&self) {
        tokio::join!(self.downloads.shutdown(), self.acquisition.shutdown());
        if let Some(tags) = &self.autotag {
            tags.shutdown().await;
        }
        self.analysis.shutdown().await;
        if let Some(files) = &self.local_files {
            files.shutdown().await;
        }
    }

    /// Deliver a UI event through the sink.
    pub fn emit_event<T: serde::Serialize>(&self, event: &str, payload: T) -> Result<(), String> {
        burrata_core::event_sink::try_emit(self.events.as_ref(), event, payload)
    }

    /// Tell listeners the library changed.
    pub fn notify_library(&self) {
        let _ = self.emit_event(
            "automation-library-changed",
            serde_json::json!({"at":chrono::Utc::now().to_rfc3339()}),
        );
    }
}
