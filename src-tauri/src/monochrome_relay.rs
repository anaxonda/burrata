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

/// The relay of a player without the app's own server: its loopback listener starts with the
/// first Monochrome track, and only the decoder learns its address.
#[cfg(not(target_os = "android"))]
pub(crate) fn for_player() -> Arc<dyn MonochromeResourceRegistrar> {
    Arc::new(PlayerRelay {
        relay: NativeRelayRegistrar::new(
            crate::webview_audio_transport::WebviewAudioTransport::new(),
        ),
        served: Default::default(),
    })
}

#[cfg(not(target_os = "android"))]
struct PlayerRelay {
    relay: NativeRelayRegistrar,
    served: tokio::sync::OnceCell<()>,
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
        self.served
            .get_or_try_init(|| async {
                let failed = |_| "Audio transport unavailable".to_owned();
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                    .await
                    .map_err(failed)?;
                let address = listener.local_addr().map_err(failed)?;
                let router =
                    burrata_daemon::local_http::protect(self.relay.transport.router(), address);
                tokio::spawn(burrata_daemon::local_http::serve(
                    listener,
                    router,
                    std::future::pending(),
                ));
                self.relay
                    .transport
                    .set_base_url(format!("http://{address}"));
                Ok::<_, String>(())
            })
            .await?;
        self.relay
            .register_cenc(
                generation, track_id, remote_url, media_key, ffmpeg, deadline, cancel,
            )
            .await
    }
}
