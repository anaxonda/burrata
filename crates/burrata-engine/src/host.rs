//! What the playback engine needs from its host application.
//!
//! The desktop app implements [`EngineHost`] over Tauri; the engine never names
//! Tauri or the app's state types. Only control-plane calls go through the host
//! (never the PCM hot loop).

use burrata_core::audio_source::AudioSource;
use burrata_providers::playback_sources::PlaybackDeadline;
use futures_util::future::BoxFuture;
use std::sync::Arc;
use tokio::sync::watch;

/// Re-resolves a buffered native source when its upstream stream expires.
pub type NativeSourceRefresh = Arc<
    dyn Fn(
            PlaybackDeadline,
            watch::Receiver<bool>,
        ) -> BoxFuture<'static, Result<AudioSource, String>>
        + Send
        + Sync,
>;

/// Opaque capability for one pinned native audio relay session. Dropping the
/// last reference releases the session. `Debug` must not reveal the URL token.
pub trait BufferedAudioLease: Send + Sync + std::fmt::Debug {
    fn loopback_url(&self) -> &str;
}

/// Loopback relay that buffers a remote stream for the native decoder.
pub trait NativeAudioTransport: Send + Sync {
    fn register_native_buffered_input<'a>(
        &'a self,
        generation: u64,
        track_id: &'a str,
        source: &'a AudioSource,
        refresh: NativeSourceRefresh,
        deadline: PlaybackDeadline,
        cancel: watch::Receiver<bool>,
    ) -> BoxFuture<'a, Result<Arc<dyn BufferedAudioLease>, String>>;
}

pub trait EngineHost: Send + Sync + 'static {
    /// The webview audio relay, or `None` before application state exists.
    fn native_audio_transport(&self) -> Option<Arc<dyn NativeAudioTransport>>;
    /// Cache artwork for `url` under the app data directory, allow the webview
    /// to read it, and return the cached file path.
    fn cache_artwork(&self, url: String) -> BoxFuture<'static, Result<String, String>>;
    /// Resolves the media server's own cover for a Jellyfin or Subsonic track
    /// into a locally cached image file (never a token-bearing URL). `Ok(None)`
    /// means the server has no image for the track.
    fn server_track_artwork(
        &self,
        _track_id: String,
    ) -> BoxFuture<'static, Result<Option<String>, String>> {
        Box::pin(async { Ok(None) })
    }
}
