//! Handler context: the Tauri-free services a command needs. The app builds
//! one from its own `Arc`s (cheap clones); a daemon builds the same struct.
//! Host-only capabilities (webview/UI bridge, AppState-only managers) are
//! reached through narrow traits that later groups add here, so a headless
//! host can leave them out and answer `UNSUPPORTED`.
use burrata_engine::{analysis::AnalysisManager, playback_history::PlaybackHistory};
use burrata_providers::{
    acquisition::AcquisitionManager, artists::ArtistService, connections::ConnectionManager,
};
use burrata_store::storage::Store;
use std::sync::Arc;

#[derive(Clone)]
pub struct ServiceCtx {
    pub store: Arc<Store>,
    pub acquisition: Arc<AcquisitionManager>,
    pub artists: Arc<ArtistService>,
    pub connections: Arc<ConnectionManager>,
    pub analysis: Arc<AnalysisManager>,
    pub history: Arc<PlaybackHistory>,
}
