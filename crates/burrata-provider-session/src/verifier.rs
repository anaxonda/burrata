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
    ops: crate::provider_ops::ProviderOps,
}

impl HttpVerifier {
    pub fn new(http: Arc<dyn Http>, now_ms: Arc<dyn Fn() -> u64 + Send + Sync>) -> Self {
        Self {
            http,
            now_ms,
            spotify: SpotifyVerifier::default(),
            ops: crate::provider_ops::ProviderOps::default(),
        }
    }

    /// Whether the shared Rust clients implement this operation.
    pub fn supports(provider: Provider, operation: &str, args: &serde_json::Value) -> bool {
        crate::provider_ops::ProviderOps::supports(provider, operation, args)
    }

    /// Run a playlist / search operation with the shared Rust clients (see `provider_ops`).
    pub async fn run_operation(
        &self,
        provider: Provider,
        operation: &str,
        args: &serde_json::Value,
        credential: &SecretString,
    ) -> Result<serde_json::Value, crate::spotify_read::ReadError> {
        self.ops
            .run(
                self.http.as_ref(),
                provider,
                operation,
                args,
                &credential.0,
                (self.now_ms)(),
            )
            .await
    }

    /// Create the verification playlist with the shared Rust clients.
    pub async fn create_verification_playlist(
        &self,
        provider: Provider,
        credential: &SecretString,
        account_id: &str,
        intent: Option<&str>,
    ) -> Result<serde_json::Value, crate::spotify_read::ReadError> {
        self.ops
            .create_verification_playlist(
                self.http.as_ref(),
                provider,
                &credential.0,
                account_id,
                intent,
                (self.now_ms)(),
            )
            .await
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
