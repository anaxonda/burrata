//! Headless implementations of the host seams the lower crates define.
//!
//! The desktop app answers these with webview, auto-tagger and playback-owner
//! state. A daemon has none of that, so each seam answers "not available" in
//! the shape the library expects (no fingerprint stamp, no tagger queue,
//! staged recognition unavailable, no media servers) rather than failing.
use async_trait::async_trait;
use burrata_core::{
    models::{Candidate, DownloadJob, LocalAsset, Settings, Track},
    playback_failure::FailureCategory,
    recording_match::{MatchAssessment, MatchLevel},
};
use burrata_engine::{
    analysis::{AnalysisHost, AnalysisManager},
    host::{EngineHost, NativeAudioTransport},
    playback::PlaybackService,
};
use burrata_providers::{
    acquisition::AcquisitionManager,
    acquisition_host::{
        AcquisitionHost, ExplicitAac, ExplicitAacFailure, PlaybackOwnership, StagedVerification,
    },
    isrc_crosswalk::CrosswalkRecording,
    media::KeyAnalyzer,
    playback_sources_host::{MediaServerPlayback, PlaybackSourcesHost},
    trace_sink::{SourceTraceSink, TraceHandle},
};
use burrata_store::storage::Store;
use std::{
    path::Path,
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::sync::watch;

/// Acquisition seam of the daemon. Finished downloads are queued
/// for analysis and auto-tagging on the daemon's own managers.
///
/// TODO (step T): staged recognition (`verify_staged_file`) and the YouTube
/// explicit-AAC transport are app-side.
pub struct HeadlessAcquisitionHost {
    pub analysis: Arc<AnalysisManager>,
    pub autotag: Option<Arc<dyn burrata_service::AutoTagHost>>,
    /// This host's own playback engine, set once it runs; it is built after this host and owns it.
    pub playback: Arc<std::sync::OnceLock<Weak<PlaybackService>>>,
}

/// A background lossless upgrade never replaces the file this host is playing.
struct EngineOwnership(Arc<PlaybackService>);

impl PlaybackOwnership for EngineOwnership {
    fn recording_in_use(&self, recording_id: &str) -> Result<bool, String> {
        self.0.recording_in_use(recording_id)
    }
    fn subscribe(&self) -> watch::Receiver<serde_json::Value> {
        self.0.subscribe()
    }
    fn commit_background_upgrade(
        &self,
        asset: &LocalAsset,
        job: &DownloadJob,
    ) -> Result<LocalAsset, String> {
        self.0.commit_background_upgrade(asset, job)
    }
}

#[async_trait]
impl AcquisitionHost for HeadlessAcquisitionHost {
    fn playback_ownership(&self) -> Option<Arc<dyn PlaybackOwnership>> {
        let playback = self.playback.get()?.upgrade()?;
        Some(Arc::new(EngineOwnership(playback)))
    }
    fn key_analyzer(&self) -> Arc<dyn KeyAnalyzer> {
        burrata_engine::key_analyzer::native()
    }
    fn new_source_trace(&self) -> TraceHandle {
        Arc::new(HeadlessTrace)
    }
    fn stamp_registered_asset_fingerprint(
        &self,
        _: &Store,
        _: &mut LocalAsset,
    ) -> Result<bool, String> {
        Ok(false)
    }
    fn queue_autotag(&self, asset_id: &str) {
        // Same call as the app host. Ineligible or paused assets are simply
        // not queued; a failure leaves the file untagged but registered.
        if let Some(autotag) = &self.autotag {
            let _ = autotag.queue_new_download(asset_id);
        }
    }
    fn queue_analysis(&self, asset_ids: Vec<String>) {
        // Same call as the app host: new assets, no force (already analysed
        // ones are skipped). A failure only means the files are analysed by
        // the next library-wide run.
        let _ = self.analysis.queue(Some(asset_ids), false);
    }
    async fn verify_staged_file(
        &self,
        _: &Store,
        _: &Track,
        _: &Track,
        _: &tempfile::TempDir,
        _: &Path,
        _: bool,
        _: MatchLevel,
        _: &watch::Receiver<bool>,
    ) -> Result<Box<dyn StagedVerification>, String> {
        Err("Staged recognition is unavailable in the headless daemon".into())
    }
    fn playback_sources(&self) -> Arc<dyn PlaybackSourcesHost> {
        Arc::new(HeadlessSourcesHost { public: false })
    }
    async fn resolve_explicit_aac(
        &self,
        _: &str,
        _: u64,
        _: watch::Receiver<bool>,
    ) -> Result<ExplicitAac, ExplicitAacFailure> {
        Err(ExplicitAacFailure {
            code: "HOST_UNAVAILABLE",
            stage: "host",
        })
    }
}

/// No owner callbacks, acquisition jobs, credentials, playback or failure journal.
pub(crate) struct PublicHost;

#[async_trait]
impl AcquisitionHost for PublicHost {
    fn key_analyzer(&self) -> Arc<dyn KeyAnalyzer> {
        burrata_engine::key_analyzer::native()
    }
    fn new_source_trace(&self) -> TraceHandle {
        Arc::new(HeadlessTrace)
    }
    fn stamp_registered_asset_fingerprint(
        &self,
        _: &Store,
        _: &mut LocalAsset,
    ) -> Result<bool, String> {
        Ok(false)
    }
    fn queue_autotag(&self, _: &str) {}
    fn queue_analysis(&self, _: Vec<String>) {}
    async fn verify_staged_file(
        &self,
        _: &Store,
        _: &Track,
        _: &Track,
        _: &tempfile::TempDir,
        _: &Path,
        _: bool,
        _: MatchLevel,
        _: &watch::Receiver<bool>,
    ) -> Result<Box<dyn StagedVerification>, String> {
        Err("Staged recognition is unavailable in the headless daemon".into())
    }
    fn playback_sources(&self) -> Arc<dyn PlaybackSourcesHost> {
        Arc::new(HeadlessSourcesHost { public: true })
    }
    async fn resolve_explicit_aac(
        &self,
        _: &str,
        _: u64,
        _: watch::Receiver<bool>,
    ) -> Result<ExplicitAac, ExplicitAacFailure> {
        Err(ExplicitAacFailure {
            code: "HOST_UNAVAILABLE",
            stage: "host",
        })
    }
}

/// Playback resolver environment: nothing paused, the connected media servers, no
/// playlist-sync candidates, no Deezer enrichment, no managed YouTube helper.
pub struct HeadlessSourcesHost {
    public: bool,
}

#[async_trait]
impl PlaybackSourcesHost for HeadlessSourcesHost {
    fn background_source_preparation_paused(&self, _: &Store) -> bool {
        false
    }
    fn record_failure(
        &self,
        track_id: &str,
        title: &str,
        operation_id: &str,
        category: FailureCategory,
        reason: &str,
    ) {
        if self.public {
            return;
        }
        // The same bounded persistent log the desktop keeps, behind `list_recent_failures`.
        burrata_engine::failure_log::record(track_id, title, operation_id, category, reason);
    }
    fn media_server(
        &self,
        acquisition: &AcquisitionManager,
        provider: &str,
    ) -> Option<Arc<dyn MediaServerPlayback>> {
        if self.public {
            return None;
        }
        burrata_service::media_server::media_server_service(acquisition, provider)
            .map(|service| service as Arc<dyn MediaServerPlayback>)
    }
    async fn resolve_portable_candidate(
        &self,
        _: &Store,
        _: &AcquisitionManager,
        _: &Track,
        _: &Settings,
        _: watch::Receiver<bool>,
    ) -> Result<Option<Candidate>, String> {
        Ok(None)
    }
    async fn enrich_deezer_search_track(
        &self,
        _: &Track,
        _: tokio::time::Instant,
    ) -> Option<(Track, CrosswalkRecording)> {
        None
    }
    async fn find_deezer_release_recording(
        &self,
        _: &Track,
        _: tokio::time::Instant,
    ) -> Option<CrosswalkRecording> {
        None
    }
    fn ensure_youtube_provider(
        &self,
    ) -> Option<std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>> {
        None
    }
}

/// Source-trace sink that records nothing.
pub struct HeadlessTrace;

impl SourceTraceSink for HeadlessTrace {
    fn event(&self, _: &'static str, _: &str, _: serde_json::Value) {}
    fn remember_fresh_exact_catalog_track(&self, _: &Track, _: Track) -> bool {
        false
    }
    fn remember_fresh_exact_alias_track(&self, _: &Track, _: Track) -> bool {
        false
    }
    fn event_scoped(&self, _: &'static str, _: serde_json::Value) {}
    fn is_enabled(&self) -> bool {
        false
    }
    fn exact_release_projection(&self) -> bool {
        false
    }
    fn alternate_youtube_client(&self) -> bool {
        false
    }
    fn skip_youtube_forbidden_retry(&self) -> bool {
        false
    }
    fn elapsed_ms(&self) -> u128 {
        0
    }
    fn can_spend_extraction_for(&self, _: &str) -> bool {
        true
    }
    fn try_spend_extraction_for(&self, _: &str) -> bool {
        true
    }
    fn isrc_crosswalk_query(&self, _: &Track) -> Option<String> {
        None
    }
    fn lastfm_catalog_retrieval_query(&self) -> Option<String> {
        None
    }
    fn playback_release_retrieval_query(&self, _: &Track) -> Option<String> {
        None
    }
    fn provider_search_timeout(&self, _: &str) -> Option<Duration> {
        None
    }
    fn remember_lastfm_catalog_leads(&self, _: &Track, _: &[Candidate]) {}
    fn verified_search_titles(&self) -> Vec<String> {
        Vec::new()
    }
    fn record_resolved_assessment(&self, _: &str, _: &MatchAssessment) {}
    fn with_event_provider(&self, _: &str) -> TraceHandle {
        Arc::new(HeadlessTrace)
    }
    fn with_shared_lookup(&self, _: uuid::Uuid) -> TraceHandle {
        Arc::new(HeadlessTrace)
    }
    fn resolution_id(&self) -> uuid::Uuid {
        uuid::Uuid::nil()
    }
    fn fresh_exact_alias_track(&self, _: &Track) -> Option<Track> {
        None
    }
    fn to_handle(&self) -> TraceHandle {
        Arc::new(HeadlessTrace)
    }
}

/// Automatic analysis is always allowed: the daemon has no restore-review
/// pause (the app's `restore_work_policy` is app-side; TODO step T).
pub struct HeadlessAnalysisHost;

impl AnalysisHost for HeadlessAnalysisHost {
    fn automatic_analysis_allowed(&self, _: &Store) -> bool {
        true
    }
}

/// Engine host without a webview: no buffered-audio relay. Artwork is cached
/// in `DATA_DIR/artwork` by the same logic the desktop app uses, so the
/// daemon's `/v1/assets/artwork` route can serve it.
pub struct HeadlessEngineHost {
    pub data_dir: std::path::PathBuf,
}

impl EngineHost for HeadlessEngineHost {
    fn native_audio_transport(&self) -> Option<Arc<dyn NativeAudioTransport>> {
        None
    }
    fn cache_artwork(
        &self,
        url: String,
    ) -> futures_util::future::BoxFuture<'static, Result<String, String>> {
        let directory = self.data_dir.join("artwork");
        Box::pin(async move {
            burrata_providers::artwork_cache::cache_url(&directory, &url)
                .await
                .map(|path| path.to_string_lossy().into_owned())
        })
    }
}

/// The daemon's managed yt-dlp: state under `<data dir>/youtube-support`, and
/// also registered process-wide so downloads and playback use the managed copy.
pub fn youtube_support(
    data_dir: &Path,
) -> burrata_providers::youtube_support::YouTubeSupportManager {
    use burrata_providers::tools;
    let yt = tools::bundled_executable("yt-dlp")
        .unwrap_or_else(|| tools::executable("system:yt-dlp", "yt-dlp"));
    let node = tools::bundled_executable("node")
        .or_else(|| Some(tools::executable("system:node", "node")));
    let packaged = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("youtube-support/bgutil")));
    let helper = packaged
        .as_ref()
        .map(|dir| dir.join("server/build/main.js"))
        .filter(|path| path.is_file());
    let plugin = packaged
        .as_ref()
        .map(|dir| dir.join("plugin"))
        .filter(|path| path.is_dir());
    let manager = burrata_providers::youtube_support::YouTubeSupportManager::new(
        data_dir.join("youtube-support"),
        yt,
        node,
        helper,
        plugin,
    );
    // The first daemon in a process owns the process-wide slot; a later one
    // (tests) keeps its own manager for its tools.
    let _ = burrata_providers::youtube_support::initialize_global(manager.clone());
    manager
}
