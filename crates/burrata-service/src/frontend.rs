//! App-only playback seams. Native playback is a plain `PlaybackService`
//! (reachable as `ServiceCtx::playback`); the webview player fallback, queued
//! playback receipts and queue undo/snapshot bookkeeping depend on the
//! frontend and live behind this trait, implemented by the app. A headless
//! host leaves it out and the playback tools answer `UNSUPPORTED`.
use crate::{BoxFuture, CommandError};
use serde_json::Value;

/// Whether this host's own speakers can take over a client's session
/// (step U6). Only the headless daemon says yes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeakerInfo {
    pub available: bool,
    /// Why the speakers cannot be used (shown in place of the option).
    pub reason: Option<String>,
    pub server_name: String,
    /// Set when the client is looking at the device it runs on (the Android app's embedded
    /// daemon): the label for this output, e.g. "This phone". Clients show it instead of
    /// "<server> speakers" and need no separate "this device" choice.
    pub own_device: Option<String>,
}

impl SpeakerInfo {
    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self {
            available: false,
            reason: Some(reason.into()),
            server_name: String::new(),
            own_device: None,
        }
    }
}

/// A current-track request must still name the active occurrence when the
/// engine holds the command lock. Explicit queue selections survive reorders.
pub enum PauseAfterTarget {
    Current(String),
    Entry(String),
    Clear,
}

impl PauseAfterTarget {
    pub fn command(self) -> Value {
        match self {
            Self::Current(id) => serde_json::json!({
                "action":"pause_after", "entryId":id, "expectedEntryId":id
            }),
            Self::Entry(id) => serde_json::json!({"action":"pause_after", "entryId":id}),
            Self::Clear => serde_json::json!({"action":"pause_after", "entryId":null}),
        }
    }
}

pub trait PlaybackFrontend: Send + Sync {
    /// The speaker output target (default: not offered).
    fn speakers(&self) -> SpeakerInfo {
        SpeakerInfo::unavailable("This host plays on its own speakers")
    }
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
    /// Set a one-shot marker on a specific queue occurrence, or clear it.
    fn set_pause_after(
        &self,
        target: PauseAfterTarget,
    ) -> BoxFuture<'_, Result<Value, CommandError>>;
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
