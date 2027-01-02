//! Native relay registration for the Monochrome resolver: registers an accepted
//! encrypted resource with the webview audio transport's bounded relay.
use burrata_core::audio_source::{AudioSource, CencDecryptionKey, EncryptedMp4Audio};
use burrata_providers::{
    monochrome_playback::MonochromeResourceRegistrar, monochrome_resolver::EphemeralMediaKey,
    playback_util::PlaybackDeadline,
};
use std::{path::PathBuf, sync::Arc};
use tokio::sync::watch;

pub(crate) struct NativeRelayRegistrar {
    transport: Arc<crate::webview_audio_transport::WebviewAudioTransport>,
}

impl NativeRelayRegistrar {
    pub(crate) fn new(
        transport: Arc<crate::webview_audio_transport::WebviewAudioTransport>,
    ) -> Self {
        Self { transport }
    }
}

#[async_trait::async_trait]
impl MonochromeResourceRegistrar for NativeRelayRegistrar {
    async fn register_cenc(
        &self,
        generation: u64,
        track_id: &str,
        remote_url: &str,
        media_key: EphemeralMediaKey,
        ffmpeg: PathBuf,
        deadline: PlaybackDeadline,
        cancel: watch::Receiver<bool>,
    ) -> Result<AudioSource, String> {
        let key = CencDecryptionKey::from_hex(media_key.expose_for_transport())?;
        let lease = self
            .transport
            .register_native_cenc_input(generation, track_id, remote_url, &[], deadline, cancel)
            .await?;
        let input = lease.loopback_url().to_owned();
        Ok(AudioSource {
            input,
            ffmpeg,
            headers: vec![],
            decoder_hint: None,
            cenc: Some(EncryptedMp4Audio::with_registered_lease(key, lease)),
            transport: Default::default(),
        })
    }
}

/// The relay of a player without the app's own server. Its loopback listener is open only while
/// a Monochrome track is being prepared or a decoder holds one, and only the decoder learns its
/// address.
#[cfg(not(target_os = "android"))]
pub(crate) fn for_player() -> Arc<dyn MonochromeResourceRegistrar> {
    Arc::new(PlayerRelay::new(std::time::Duration::from_secs(5)))
}

#[cfg(not(target_os = "android"))]
struct PlayerRelay {
    relay: NativeRelayRegistrar,
    open: Arc<tokio::sync::Mutex<Listening>>,
    /// How often an open listener looks whether it is still needed.
    look: std::time::Duration,
}

#[cfg(not(target_os = "android"))]
#[derive(Default)]
struct Listening {
    /// Closes the listener; `None` when there is none.
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    /// Held by each registration under way.
    preparing: Arc<()>,
}

#[cfg(not(target_os = "android"))]
impl PlayerRelay {
    fn new(look: std::time::Duration) -> Self {
        Self {
            relay: NativeRelayRegistrar::new(
                crate::webview_audio_transport::WebviewAudioTransport::new(),
            ),
            open: Default::default(),
            look,
        }
    }

    /// Open the listener if it is closed. It stays open at least while the result is held.
    async fn listen(&self) -> Result<Arc<()>, String> {
        let mut listening = self.open.lock().await;
        if listening.stop.is_none() {
            let failed = |_| "Audio transport unavailable".to_owned();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .map_err(failed)?;
            let address = listener.local_addr().map_err(failed)?;
            let router =
                burrata_daemon::local_http::protect(self.relay.transport.router(), address);
            let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
            tokio::spawn(burrata_daemon::local_http::serve(listener, router, async {
                let _ = stopped.await;
            }));
            self.relay
                .transport
                .set_base_url(format!("http://{address}"));
            listening.stop = Some(stop);
            tokio::spawn(close_when_unused(
                self.open.clone(),
                self.relay.transport.clone(),
                self.look,
            ));
        }
        Ok(listening.preparing.clone())
    }
}

#[cfg(not(target_os = "android"))]
async fn close_when_unused(
    open: Arc<tokio::sync::Mutex<Listening>>,
    transport: Arc<crate::webview_audio_transport::WebviewAudioTransport>,
    look: std::time::Duration,
) {
    loop {
        tokio::time::sleep(look).await;
        let mut listening = open.lock().await;
        if Arc::strong_count(&listening.preparing) == 1 && !transport.has_native_sessions() {
            if let Some(stop) = listening.stop.take() {
                let _ = stop.send(());
            }
            return;
        }
    }
}

#[cfg(not(target_os = "android"))]
#[async_trait::async_trait]
impl MonochromeResourceRegistrar for PlayerRelay {
    async fn register_cenc(
        &self,
        generation: u64,
        track_id: &str,
        remote_url: &str,
        media_key: EphemeralMediaKey,
        ffmpeg: PathBuf,
        deadline: PlaybackDeadline,
        cancel: watch::Receiver<bool>,
    ) -> Result<AudioSource, String> {
        let _preparing = self.listen().await?;
        self.relay
            .register_cenc(
                generation, track_id, remote_url, media_key, ffmpeg, deadline, cancel,
            )
            .await
    }
}

#[cfg(all(test, not(target_os = "android")))]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn the_players_relay_listens_only_while_it_is_needed() {
        let relay = PlayerRelay::new(Duration::from_millis(20));
        let address = |relay: &PlayerRelay| {
            let url = relay.relay.transport.base_url().unwrap();
            url.trim_start_matches("http://").to_owned()
        };
        let preparing = relay.listen().await.unwrap();
        let first = address(&relay);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(tokio::net::TcpStream::connect(&first).await.is_ok());
        drop(preparing);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(tokio::net::TcpStream::connect(&first).await.is_err());
        // The next track opens it again.
        let _preparing = relay.listen().await.unwrap();
        assert!(tokio::net::TcpStream::connect(address(&relay))
            .await
            .is_ok());
    }
}
