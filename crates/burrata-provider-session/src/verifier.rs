//! The shared `Verifier`: Spotify and YouTube checks over an `Http` seam, identical on the
//! desktop, the headless server and Android. No Node worker is involved.
use crate::http::Http;
use crate::keeper::{Verified, Verifier, VerifyError};
use crate::spotify_verify::SpotifyVerifier;
use crate::traits::Provider;
use crate::validate::{SecretString, YoutubeSession};
use std::sync::Arc;

pub struct HttpVerifier {
    http: Arc<dyn Http>,
    now_ms: Arc<dyn Fn() -> u64 + Send + Sync>,
    spotify: SpotifyVerifier,
}

impl HttpVerifier {
    pub fn new(http: Arc<dyn Http>, now_ms: Arc<dyn Fn() -> u64 + Send + Sync>) -> Self {
        Self {
            http,
            now_ms,
            spotify: SpotifyVerifier::default(),
        }
    }

    /// With the system clock.
    pub fn with_system_clock(http: Arc<dyn Http>) -> Self {
        Self::new(
            http,
            Arc::new(|| {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0)
            }),
        )
    }
}

#[async_trait::async_trait]
impl Verifier for HttpVerifier {
    async fn verify(
        &self,
        provider: Provider,
        credential: &SecretString,
    ) -> Result<Verified, VerifyError> {
        let now = (self.now_ms)();
        match provider {
            Provider::Spotify => self
                .spotify
                .verify(self.http.as_ref(), &credential.0, now)
                .await
                .map(Verified::account),
            Provider::Youtube => {
                let session: YoutubeSession =
                    serde_json::from_str(&credential.0).map_err(|_| VerifyError::Rejected)?;
                let verified =
                    crate::youtube_verify::verify(self.http.as_ref(), &session, now).await?;
                let json = serde_json::to_string(&verified.session).map_err(|_| {
                    VerifyError::Unavailable("could not prepare the session".into())
                })?;
                Ok(Verified {
                    account_id: verified.account_id,
                    credential: Some(SecretString(json)),
                })
            }
        }
    }
}
