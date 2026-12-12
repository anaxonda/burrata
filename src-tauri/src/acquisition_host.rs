//! App implementation of the acquisition host seam: playback ownership,
//! auto-tagging, analysis queueing, recognition and the AAC transport live in
//! this crate; acquisition itself sits in `burrata-providers`.
use crate::{
    analysis::AnalysisManager,
    autotag::AutoTagger,
    models::{LocalAsset, ReplacementDisposition, Track},
    playback_sources::SourceTrace,
    recording_match::MatchLevel,
    storage::Store,
};
use async_trait::async_trait;
use burrata_providers::{
    acquisition::AcquisitionManager,
    acquisition_host::{
        AcquisitionHost, ExplicitAac, ExplicitAacFailure, PlaybackOwnership, StagedVerification,
    },
    isrc_crosswalk::CrosswalkRecording,
    media::KeyAnalyzer,
    playback_sources_host::{MediaServerPlayback, PlaybackSourcesHost},
    trace_sink::TraceHandle,
};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};
use tauri::Manager;
use tokio::sync::watch;

/// Subsonic and Jellyfin share one service type, so each is registered under
/// its own wrapper.
pub(crate) struct SubsonicService(pub(crate) Arc<crate::subsonic::Service>);
pub(crate) struct JellyfinService(pub(crate) Arc<crate::subsonic::Service>);

pub(crate) fn media_server_service(
    acquisition: &AcquisitionManager,
    provider: &str,
) -> Option<Arc<crate::subsonic::Service>> {
    match provider {
        "subsonic" => acquisition
            .app_service::<SubsonicService>()
            .map(|service| service.0.clone()),
        "jellyfin" => acquisition
            .app_service::<JellyfinService>()
            .map(|service| service.0.clone()),
        _ => None,
    }
}

pub(crate) fn monochrome_playback_service(
    acquisition: &AcquisitionManager,
) -> Option<Arc<crate::monochrome_playback::MonochromePlaybackService>> {
    acquisition.app_service::<crate::monochrome_playback::MonochromePlaybackService>()
}

#[async_trait]
impl MediaServerPlayback for crate::subsonic::Service {
    async fn open_lease(
        &self,
        input: &str,
        range: Option<&str>,
    ) -> Result<reqwest::Response, String> {
        self.open_resolved_lease(input, range).await
    }

    fn pin_lease(&self, input: &str) -> Option<Box<dyn std::any::Any + Send + Sync>> {
        self.pin_resolved_lease(input)
    }

    fn fallback_track(&self, track: &Track) -> Option<Track> {
        crate::subsonic::Service::fallback_track(self, track)
    }
    async fn resolve(
        &self,
        track: &Track,
        settings: &crate::models::Settings,
    ) -> Result<crate::playback_sources::ResolvedSource, String> {
        crate::subsonic::Service::resolve(self, track, settings).await
    }
}

/// The playback resolver's app-side environment (see `PlaybackSourcesHost`).
pub struct AppPlaybackSourcesHost;

#[async_trait]
impl PlaybackSourcesHost for AppPlaybackSourcesHost {
    fn background_source_preparation_paused(&self, store: &Store) -> bool {
        crate::restore_work_policy::is_paused(
            store,
            crate::restore_work_policy::AutomaticWorkKind::BackgroundSourcePreparation,
        )
    }

    fn record_failure(
        &self,
        track_id: &str,
        title: &str,
        operation_id: &str,
        category: crate::playback_failure::FailureCategory,
        reason: &str,
    ) {
        crate::failure_log::record(track_id, title, operation_id, category, reason);
    }

    fn media_server(
        &self,
        acquisition: &AcquisitionManager,
        provider: &str,
    ) -> Option<Arc<dyn MediaServerPlayback>> {
        media_server_service(acquisition, provider)
            .map(|service| service as Arc<dyn MediaServerPlayback>)
    }

    async fn resolve_portable_candidate(
        &self,
        store: &Store,
        acquisition: &AcquisitionManager,
        track: &Track,
        settings: &crate::models::Settings,
        cancel: watch::Receiver<bool>,
    ) -> Result<Option<crate::models::Candidate>, String> {
        crate::playlist_sync::resolve_portable_playback_candidate(
            store,
            acquisition,
            track,
            settings,
            cancel,
        )
        .await
    }

    async fn enrich_deezer_search_track(
        &self,
        track: &Track,
        deadline: tokio::time::Instant,
    ) -> Option<(Track, CrosswalkRecording)> {
        crate::discovery::enrich_deezer_search_track(track, deadline).await
    }

    async fn find_deezer_release_recording(
        &self,
        track: &Track,
        deadline: tokio::time::Instant,
    ) -> Option<CrosswalkRecording> {
        crate::discovery::find_deezer_release_recording(track, deadline).await
    }

    fn ensure_youtube_provider(
        &self,
    ) -> Option<std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>> {
        let support = crate::youtube_support::global()?;
        Some(Box::pin(async move {
            let _ = support.ensure_provider().await;
        }))
    }
}

pub struct AppAcquisitionHost {
    /// Absent for headless diagnostics: no playback ownership, no runtime hop.
    app: Option<tauri::AppHandle>,
    analysis: Mutex<Option<Arc<AnalysisManager>>>,
    autotag: Mutex<Option<Arc<AutoTagger>>>,
}

impl AppAcquisitionHost {
    pub fn new(app: tauri::AppHandle) -> Arc<Self> {
        Arc::new(Self {
            app: Some(app),
            analysis: Mutex::new(None),
            autotag: Mutex::new(None),
        })
    }

    /// Host for diagnostics and examples that have no running application.
    pub fn headless() -> Arc<Self> {
        Arc::new(Self {
            app: None,
            analysis: Mutex::new(None),
            autotag: Mutex::new(None),
        })
    }

    pub fn set_analysis_manager(&self, analysis: Arc<AnalysisManager>) {
        if let Ok(mut slot) = self.analysis.lock() {
            *slot = Some(analysis);
        }
    }

    pub fn set_autotag_manager(&self, manager: Arc<AutoTagger>) {
        if let Ok(mut slot) = self.autotag.lock() {
            *slot = Some(manager);
        }
    }
}

struct AppPlaybackOwnership(tauri::AppHandle);

impl AppPlaybackOwnership {
    fn state(&self) -> Option<tauri::State<'_, crate::AppState>> {
        self.0.try_state::<crate::AppState>()
    }
}

impl PlaybackOwnership for AppPlaybackOwnership {
    fn recording_in_use(&self, recording_id: &str) -> Result<bool, String> {
        match self.state() {
            Some(state) => state.playback.recording_in_use(recording_id),
            None => Ok(false),
        }
    }
    fn subscribe(&self) -> watch::Receiver<serde_json::Value> {
        match self.state() {
            Some(state) => state.playback.subscribe(),
            None => watch::channel(serde_json::Value::Null).1,
        }
    }
    fn commit_background_upgrade(
        &self,
        asset: &LocalAsset,
        disposition: &ReplacementDisposition,
    ) -> Result<LocalAsset, String> {
        self.state()
            .ok_or("Playback ownership is unavailable")?
            .playback
            .commit_background_upgrade(asset, disposition)
    }
}

#[async_trait]
impl StagedVerification for crate::staged_recognition::StagedRecognition {
    async fn recheck(
        &self,
        store: &Store,
        requested: &Track,
        source: &Track,
        path: &Path,
        queued_consent: bool,
        cancel: &watch::Receiver<bool>,
    ) -> Result<(), String> {
        crate::staged_recognition::StagedRecognition::recheck(
            self,
            store,
            requested,
            source,
            path,
            queued_consent,
            cancel,
        )
        .await
    }
}

#[async_trait]
impl AcquisitionHost for AppAcquisitionHost {
    fn key_analyzer(&self) -> Arc<dyn KeyAnalyzer> {
        crate::key_analyzer::native()
    }

    fn spawn(&self, task: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>) {
        tauri::async_runtime::spawn(task);
    }

    fn new_source_trace(&self) -> TraceHandle {
        Arc::new(SourceTrace::new(None, None, None))
    }

    fn playback_ownership(&self) -> Option<Arc<dyn PlaybackOwnership>> {
        let app = self.app.as_ref()?;
        app.try_state::<crate::AppState>()?;
        Some(Arc::new(AppPlaybackOwnership(app.clone())))
    }

    fn stamp_registered_asset_fingerprint(
        &self,
        store: &Store,
        asset: &mut LocalAsset,
    ) -> Result<bool, String> {
        crate::directory_browser::stamp_registered_asset_fingerprint(store, asset)
    }

    fn queue_autotag(&self, asset_id: &str) {
        if let Ok(slot) = self.autotag.lock() {
            if let Some(manager) = slot.as_ref() {
                let _ = manager.queue_new_download(asset_id);
            }
        }
    }

    fn queue_analysis(&self, asset_ids: Vec<String>) {
        if let Ok(slot) = self.analysis.lock() {
            if let Some(analysis) = slot.as_ref() {
                let _ = analysis.queue(Some(asset_ids), false);
            }
        }
    }

    async fn verify_staged_file(
        &self,
        store: &Store,
        requested: &Track,
        source: &Track,
        owned: &tempfile::TempDir,
        path: &Path,
        queued_consent: bool,
        level: MatchLevel,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Box<dyn StagedVerification>, String> {
        let recognition = crate::staged_recognition::verify_staged_file(
            store,
            requested,
            source,
            owned,
            path,
            queued_consent,
            level,
            cancel,
        )
        .await?;
        Ok(Box::new(recognition))
    }

    fn playback_sources(&self) -> Arc<dyn PlaybackSourcesHost> {
        Arc::new(AppPlaybackSourcesHost)
    }

    async fn resolve_explicit_aac(
        &self,
        video_id: &str,
        budget_ms: u64,
        cancel: watch::Receiver<bool>,
    ) -> Result<ExplicitAac, ExplicitAacFailure> {
        crate::youtube_direct_experiment::resolve_explicit_aac(video_id, budget_ms, cancel)
            .await
            .map(|direct| ExplicitAac {
                audio: direct.audio,
                valid_until_unix_ms: direct.valid_until_unix_ms,
            })
            .map_err(|failure| ExplicitAacFailure {
                code: failure.code,
                stage: failure.stage,
            })
    }
}

/// Test manager wired to the app's real host (staged recognition, fingerprints),
/// matching pre-split app test behaviour. Providers-crate tests use the stub host.
#[cfg(test)]
pub(crate) fn playback_test_manager(
    store: Arc<Store>,
    connections: Arc<burrata_providers::connections::ConnectionManager>,
) -> burrata_providers::acquisition::AcquisitionManager {
    burrata_providers::acquisition::AcquisitionManager::new_for_diagnostics(
        AppAcquisitionHost::headless(),
        store,
        connections,
    )
}

#[cfg(test)]
pub(crate) fn event_test_manager(
    events: Arc<dyn burrata_core::event_sink::EventSink>,
    store: Arc<Store>,
    connections: Arc<burrata_providers::connections::ConnectionManager>,
) -> burrata_providers::acquisition::AcquisitionManager {
    burrata_providers::acquisition::AcquisitionManager::new(
        AppAcquisitionHost::headless(),
        events,
        store,
        connections,
    )
}
