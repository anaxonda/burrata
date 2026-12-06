//! App-only playback seams. Native playback is a plain `PlaybackService`
//! (reachable as `ServiceCtx::playback`); the webview player fallback, queued
//! playback receipts and queue undo/snapshot bookkeeping depend on the
//! frontend and live behind this trait, implemented by the app. A headless
//! host leaves it out and the playback tools answer `UNSUPPORTED`.
use crate::{BoxFuture, CommandError};
use serde_json::Value;

pub trait PlaybackFrontend: Send + Sync {
    /// Execute a transport/queue action on the active engine (native, or the
    /// webview player when native playback is off).
    fn playback(
        &self,
        action: &str,
        track_ids: Vec<String>,
        mode: Option<String>,
        position: Option<f64>,
        volume: Option<f64>,
    ) -> BoxFuture<'_, Result<Value, CommandError>>;
    /// Paged playback state snapshot (native or webview-published).
    fn playback_snapshot_page(&self, offset: usize, limit: usize) -> Value;
    fn queued_play_tracks(
        &self,
        operation_id: String,
        track_ids: Vec<String>,
    ) -> BoxFuture<'_, Result<Value, CommandError>>;
    fn queued_playback_status(&self, operation_id: &str) -> Value;
    fn cancel_queued_playback(
        &self,
        operation_id: String,
    ) -> BoxFuture<'_, Result<Value, CommandError>>;
    fn queue_tracks(
        &self,
        track_ids: Vec<String>,
        mode: Option<String>,
        origin: &'static str,
    ) -> BoxFuture<'_, Result<Value, CommandError>>;
    fn restore_queue(&self, token: String) -> BoxFuture<'_, Result<Value, CommandError>>;
    fn snapshot_queue(&self) -> BoxFuture<'_, Result<Value, CommandError>>;
    fn restore_queue_snapshot(
        &self,
        snapshot_id: String,
        resume: Option<bool>,
    ) -> BoxFuture<'_, Result<Value, CommandError>>;
}
