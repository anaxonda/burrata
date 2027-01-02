//! The daemon's playback control: [`PlaybackFrontend`] over the native
//! [`PlaybackService`].
//!
//! The engine owns the queue and the session. It restores them from the
//! daemon's own store (`burrata.sqlite`) at startup and checkpoints after
//! every change, exactly as the desktop app's native session does, so a
//! restarted daemon resumes with the same queue (paused). Audio goes to the
//! daemon machine's default output device. Playback state events reach the
//! [`EventBus`] through [`PlaybackEvents`], with local paths and signed or
//! private URLs removed.
//!
//! The speakers as an output target for clients (`speakers_*` tools) are
//! offered when the config allows it and an output device exists.
//!
//! Not provided: queued-playback receipts (`play_tracks_queued`,
//! `get_playback_operation`, `cancel_playback_operation`) and playing
//! unsaved remote tracks (a Spotify lookup needs a provider session); both
//! answer `UNSUPPORTED` / a missing-track error.
use burrata_core::event_sink::EventSink;
use burrata_engine::playback::PlaybackService;
use burrata_service::{
    tracks::{strip_native_playback_fields, CallerScope},
    BoxFuture, CommandError, ErrorCode, PlaybackFrontend, SpeakerInfo,
};
use burrata_store::storage::Store;
use serde_json::{json, Value};
use std::sync::Arc;

/// Event sink between the engine and the bus: the engine's own state
/// events carry the full queue with local file paths, so they are cleaned
/// before any API client can read them.
pub struct PlaybackEvents {
    pub downstream: Arc<dyn EventSink>,
    /// The window's copy, uncleaned. Nothing is copied while no window listens.
    pub window: crate::window_access::RawPlayback,
}

impl PlaybackEvents {
    fn tell_window(&self, event: &str, payload: &Value) {
        if self.window.receiver_count() > 0 && event.starts_with("native-playback-") {
            let _ = self
                .window
                .send(Arc::new((event.to_owned(), payload.clone())));
        }
    }
}

impl EventSink for PlaybackEvents {
    fn emit_json(&self, event: &str, payload: Value) {
        self.tell_window(event, &payload);
        self.downstream.emit_json(event, clean(event, payload));
    }
    fn try_emit_json(&self, event: &str, payload: Value) -> Result<(), String> {
        self.tell_window(event, &payload);
        self.downstream.try_emit_json(event, clean(event, payload))
    }
}

fn clean(event: &str, mut payload: Value) -> Value {
    if event.starts_with("native-playback-") {
        strip_native_playback_fields(&mut payload);
    }
    payload
}

/// The frontend of a daemon without a local audio output (`--no-speakers`,
/// `--no-playback`, no engine): every playback command is refused with the
/// reason instead of playing on the server's own speakers.
pub struct NoOutputPlayback {
    speakers: SpeakerInfo,
}

impl NoOutputPlayback {
    pub fn new(speakers: SpeakerInfo) -> Arc<Self> {
        Arc::new(Self { speakers })
    }

    fn refusal(&self) -> CommandError {
        let reason = self
            .speakers
            .reason
            .as_deref()
            .unwrap_or("The server has no audio output");
        CommandError::new(
            ErrorCode::Unsupported,
            format!(
                "This server has no audio output, so it cannot play or queue audio: {reason}. Play in a browser or the Burrata app instead."
            ),
        )
    }
}

impl PlaybackFrontend for NoOutputPlayback {
    fn speakers(&self) -> SpeakerInfo {
        self.speakers.clone()
    }
    fn playback(
        &self,
        _action: &str,
        _track_ids: Vec<String>,
        _mode: Option<String>,
        _position: Option<f64>,
        _volume: Option<f64>,
    ) -> BoxFuture<'_, Result<Value, CommandError>> {
        let error = self.refusal();
        Box::pin(async move { Err(error) })
    }
    fn set_pause_after(
        &self,
        _target: burrata_service::PauseAfterTarget,
    ) -> BoxFuture<'_, Result<Value, CommandError>> {
        let error = self.refusal();
        Box::pin(async move { Err(error) })
    }
    fn playback_snapshot_page(&self, _offset: usize, _limit: usize) -> Value {
        json!({
            "status": "stopped",
            "nativeEnabled": false,
            "outputAvailable": false,
            "reason": self.speakers.reason,
            "queue": [],
            "queueLength": 0,
        })
    }
    fn queued_play_tracks(
        &self,
        _operation_id: String,
        _track_ids: Vec<String>,
    ) -> BoxFuture<'_, Result<Value, CommandError>> {
        let error = self.refusal();
        Box::pin(async move { Err(error) })
    }
    fn queued_playback_status(&self, operation_id: &str) -> Value {
        json!({"operationId":operation_id,"status":"unknown_or_expired"})
    }
    fn cancel_queued_playback(
        &self,
        _operation_id: String,
    ) -> BoxFuture<'_, Result<Value, CommandError>> {
        let error = self.refusal();
        Box::pin(async move { Err(error) })
    }
    fn queue_tracks(
        &self,
        _track_ids: Vec<String>,
        _mode: Option<String>,
        _origin: &'static str,
    ) -> BoxFuture<'_, Result<Value, CommandError>> {
        let error = self.refusal();
        Box::pin(async move { Err(error) })
    }
    fn restore_queue(&self, _token: String) -> BoxFuture<'_, Result<Value, CommandError>> {
        let error = self.refusal();
        Box::pin(async move { Err(error) })
    }
    fn snapshot_queue(&self) -> BoxFuture<'_, Result<Value, CommandError>> {
        let error = self.refusal();
        Box::pin(async move { Err(error) })
    }
    fn restore_queue_snapshot(
        &self,
        _snapshot_id: String,
        _resume: Option<bool>,
    ) -> BoxFuture<'_, Result<Value, CommandError>> {
        let error = self.refusal();
        Box::pin(async move { Err(error) })
    }
}

pub struct DaemonPlayback {
    service: Arc<PlaybackService>,
    store: Arc<Store>,
    speakers: SpeakerInfo,
}

/// Whether clients may use this machine's speakers, and why not. Pure so the
/// reasons are testable without an audio device.
pub fn speaker_availability(enabled: bool, device: bool, server_name: &str) -> SpeakerInfo {
    let reason = if !enabled {
        Some("The server speakers are turned off (--no-speakers or --no-playback, or \"speakers\": false in daemon.json)")
    } else if !device {
        Some("The server has no audio output device")
    } else {
        None
    };
    SpeakerInfo {
        available: reason.is_none(),
        reason: reason.map(str::to_owned),
        server_name: server_name.to_owned(),
        own_device: None,
    }
}

/// A short name for this machine, shown as "<name> speakers".
pub fn server_name() -> String {
    std::env::var("HOSTNAME")
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .map(|host| host.trim().to_owned())
        .filter(|host| !host.is_empty() && host.len() < 64 && !host.contains(char::is_control))
        .unwrap_or_else(|| "Burrata server".into())
}

impl DaemonPlayback {
    pub fn new(
        service: Arc<PlaybackService>,
        store: Arc<Store>,
        speakers: SpeakerInfo,
    ) -> Arc<Self> {
        Arc::new(Self {
            service,
            store,
            speakers,
        })
    }

    /// Saved tracks only; a missing id is the engine's own missing-track error.
    fn tracks(&self, ids: &[String]) -> Result<Vec<burrata_core::models::Track>, CommandError> {
        if ids.len() > 500 {
            return Err(CommandError::invalid_argument(
                "At most 500 tracks can be requested",
            ));
        }
        ids.iter()
            .map(|id| {
                self.store
                    .get_track(id)
                    .map_err(CommandError::failed)?
                    .ok_or_else(|| {
                        CommandError::new(
                            ErrorCode::NotFound,
                            format!("Track {id} is not in the library"),
                        )
                    })
            })
            .collect()
    }
}

fn unsupported(what: &str) -> CommandError {
    CommandError::new(
        ErrorCode::Unsupported,
        format!("{what} is not available in the headless daemon"),
    )
}

fn clean_result(result: Result<Value, String>) -> Result<Value, CommandError> {
    let mut value = result.map_err(CommandError::failed)?;
    if !CallerScope::current().shows_host_paths() {
        strip_native_playback_fields(&mut value);
    }
    Ok(value)
}

impl PlaybackFrontend for DaemonPlayback {
    fn speakers(&self) -> SpeakerInfo {
        self.speakers.clone()
    }

    fn playback(
        &self,
        action: &str,
        track_ids: Vec<String>,
        mode: Option<String>,
        position: Option<f64>,
        volume: Option<f64>,
    ) -> BoxFuture<'_, Result<Value, CommandError>> {
        let action = action.to_owned();
        Box::pin(async move {
            let tracks = if matches!(action.as_str(), "play" | "queue") && !track_ids.is_empty() {
                Some(self.tracks(&track_ids)?)
            } else {
                None
            };
            clean_result(
                self.service
                    .execute_resolved(&action, tracks, mode, position, volume)
                    .await,
            )
        })
    }

    fn set_pause_after(
        &self,
        target: burrata_service::PauseAfterTarget,
    ) -> BoxFuture<'_, Result<Value, CommandError>> {
        Box::pin(async move { clean_result(self.service.execute(target.command()).await) })
    }

    fn playback_snapshot_page(&self, offset: usize, limit: usize) -> Value {
        let mut snapshot = self.service.snapshot_page(offset, limit);
        strip_native_playback_fields(&mut snapshot);
        snapshot
    }

    fn queued_play_tracks(
        &self,
        _operation_id: String,
        _track_ids: Vec<String>,
    ) -> BoxFuture<'_, Result<Value, CommandError>> {
        Box::pin(async { Err(unsupported("Queued playback receipts")) })
    }

    fn queued_playback_status(&self, operation_id: &str) -> Value {
        json!({"operationId":operation_id,"status":"unknown_or_expired"})
    }

    fn cancel_queued_playback(
        &self,
        _operation_id: String,
    ) -> BoxFuture<'_, Result<Value, CommandError>> {
        Box::pin(async { Err(unsupported("Queued playback receipts")) })
    }

    fn queue_tracks(
        &self,
        track_ids: Vec<String>,
        mode: Option<String>,
        origin: &'static str,
    ) -> BoxFuture<'_, Result<Value, CommandError>> {
        Box::pin(async move {
            if track_ids.is_empty() {
                return Err(CommandError::invalid_argument(
                    "trackIds must name at least one track",
                ));
            }
            let tracks = self.tracks(&track_ids)?;
            clean_result(
                self.service
                    .queue_tracks(tracks, mode.as_deref().unwrap_or("append"), origin)
                    .await,
            )
        })
    }

    fn restore_queue(&self, token: String) -> BoxFuture<'_, Result<Value, CommandError>> {
        Box::pin(async move { clean_result(self.service.restore_queue(&token).await) })
    }

    fn snapshot_queue(&self) -> BoxFuture<'_, Result<Value, CommandError>> {
        Box::pin(async move { self.service.snapshot_queue().map_err(CommandError::failed) })
    }

    fn restore_queue_snapshot(
        &self,
        snapshot_id: String,
        resume: Option<bool>,
    ) -> BoxFuture<'_, Result<Value, CommandError>> {
        Box::pin(async move {
            clean_result(
                self.service
                    .restore_queue_snapshot(&snapshot_id, resume)
                    .await,
            )
        })
    }
}
