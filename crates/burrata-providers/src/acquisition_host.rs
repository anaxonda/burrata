//! Narrow host seam for acquisition. The app implements it with its playback
//! engine, auto-tagger, analysis queue and recognition code; headless callers
//! supply a host that does none of that. Passed explicitly to
//! `AcquisitionManager`; nothing here is process-global.

use crate::{
    media::KeyAnalyzer,
    models::{LocalAsset, ReplacementDisposition, Track},
    preview_audio::PreviewAudio,
    recording_match::MatchLevel,
    storage::Store,
};
use async_trait::async_trait;
use std::{path::Path, sync::Arc};
use tokio::sync::watch;

/// Playback state the Soulseek upgrade watches must respect. Present only when
/// a playback engine exists.
pub trait PlaybackOwnership: Send + Sync {
    fn recording_in_use(&self, recording_id: &str) -> Result<bool, String>;
    fn subscribe(&self) -> watch::Receiver<serde_json::Value>;
    fn commit_background_upgrade(
        &self,
        asset: &LocalAsset,
        disposition: &ReplacementDisposition,
    ) -> Result<LocalAsset, String>;
}

/// A staged-file recognition that must be re-checked right before publication.
#[async_trait]
pub trait StagedVerification: Send + Sync {
    async fn recheck(
        &self,
        store: &Store,
        requested: &Track,
        source: &Track,
        path: &Path,
        queued_consent: bool,
        cancel: &watch::Receiver<bool>,
    ) -> Result<(), String>;
}

/// Fixed-format AAC transport of an already verified YouTube source.
pub struct ExplicitAac {
    pub audio: PreviewAudio,
    pub valid_until_unix_ms: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct ExplicitAacFailure {
    pub code: &'static str,
    pub stage: &'static str,
}

#[async_trait]
pub trait AcquisitionHost: Send + Sync {
    fn key_analyzer(&self) -> Arc<dyn KeyAnalyzer>;

    /// Run a background task on the host's async runtime. The app routes this
    /// through Tauri's runtime, which may be entered from outside Tokio's context.
    fn spawn(&self, task: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>) {
        tokio::spawn(task);
    }

    /// A fresh trace for work that no playback request owns (background verification).
    fn new_source_trace(&self) -> crate::trace_sink::TraceHandle;

    /// `None` when there is no playback engine (diagnostics, headless).
    fn playback_ownership(&self) -> Option<Arc<dyn PlaybackOwnership>> {
        None
    }

    /// Record the directory-browser fingerprint for an asset published into a
    /// browsing root. Returns whether the asset was stamped.
    fn stamp_registered_asset_fingerprint(
        &self,
        store: &Store,
        asset: &mut LocalAsset,
    ) -> Result<bool, String>;

    /// Hand a freshly downloaded asset to the auto-tagger, if one is running.
    fn queue_autotag(&self, asset_id: &str);

    /// Queue analysis of freshly downloaded assets, if an analysis manager is running.
    fn queue_analysis(&self, asset_ids: Vec<String>);

    #[allow(clippy::too_many_arguments)]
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
    ) -> Result<Box<dyn StagedVerification>, String>;

    /// The playback resolver's app-side environment.
    fn playback_sources(&self) -> Arc<dyn crate::playback_sources_host::PlaybackSourcesHost>;

    async fn resolve_explicit_aac(
        &self,
        video_id: &str,
        budget_ms: u64,
        cancel: watch::Receiver<bool>,
    ) -> Result<ExplicitAac, ExplicitAacFailure>;
}
