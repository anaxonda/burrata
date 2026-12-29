//! Narrow host seam for playback source resolution. The app implements it
//! with the pieces of the resolver's environment that live outside the
//! providers crate (media servers, playlist import parsing, public-catalog
//! discovery, the persistent failure log, restore-review pausing and the
//! managed YouTube helper). It is reached through
//! `AcquisitionManager::playback_host()`; nothing here is process-global.

use crate::{
    acquisition::AcquisitionManager,
    isrc_crosswalk::CrosswalkRecording,
    models::{Candidate, Settings, Track},
    playback_failure::FailureCategory,
    resolved_source::ResolvedSource,
    storage::Store,
};
use async_trait::async_trait;
use std::{future::Future, pin::Pin, sync::Arc};
use tokio::sync::watch;

/// A Subsonic or Jellyfin server as the resolver sees it.
#[async_trait]
pub trait MediaServerPlayback: Send + Sync {
    /// Reopen this service's own resolved lease, checking the active account.
    async fn open_lease(
        &self,
        input: &str,
        range: Option<&str>,
    ) -> Result<reqwest::Response, String>;
    /// Keep the lease for `input` from being evicted until the returned guard
    /// is dropped: a long sequential conversion makes no new request.
    fn pin_lease(&self, _input: &str) -> Option<Box<dyn std::any::Any + Send + Sync>> {
        None
    }
    /// Local, account-scoped metadata only. Hosts without a catalog opt out.
    fn match_visible(&self, _id: &str) -> bool {
        false
    }
    fn matching_tracks(&self, _title: &str) -> Vec<Track> {
        Vec::new()
    }
    async fn open_match(&self, _id: &str, _settings: &Settings) -> Option<(ResolvedSource, Track)> {
        None
    }
    fn fallback_track(&self, track: &Track) -> Option<Track>;
    async fn resolve(&self, track: &Track, settings: &Settings) -> Result<ResolvedSource, String>;
}

#[async_trait]
pub trait PlaybackSourcesHost: Send + Sync {
    /// True while restore review pauses background source preparation (and on
    /// storage errors, so automatic work fails closed).
    fn background_source_preparation_paused(&self, store: &Store) -> bool;

    /// Append to the bounded persistent failure log.
    fn record_failure(
        &self,
        track_id: &str,
        title: &str,
        operation_id: &str,
        category: FailureCategory,
        reason: &str,
    );

    /// The registered media-server service for a `subsonic` or `jellyfin` track.
    fn media_server(
        &self,
        acquisition: &AcquisitionManager,
        provider: &str,
    ) -> Option<Arc<dyn MediaServerPlayback>>;

    /// Resolve a previously reviewed portable playback identity (playlist sync).
    async fn resolve_portable_candidate(
        &self,
        store: &Store,
        acquisition: &AcquisitionManager,
        track: &Track,
        settings: &Settings,
        cancel: watch::Receiver<bool>,
    ) -> Result<Option<Candidate>, String>;

    async fn enrich_deezer_search_track(
        &self,
        track: &Track,
        deadline: tokio::time::Instant,
    ) -> Option<(Track, CrosswalkRecording)>;

    async fn find_deezer_release_recording(
        &self,
        track: &Track,
        deadline: tokio::time::Instant,
    ) -> Option<CrosswalkRecording>;

    /// Warm the managed YouTube helper while a provider search is in flight.
    /// `None` when no managed helper exists.
    fn ensure_youtube_provider(&self) -> Option<Pin<Box<dyn Future<Output = ()> + Send>>>;
}
