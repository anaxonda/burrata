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
