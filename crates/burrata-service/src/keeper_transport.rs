//! `ProviderTransport` over the shared `SessionKeeper` and the Rust provider clients, for hosts
//! with no Node worker and no browser companion (the headless server, Android). It is the same
//! seam the desktop's remote-playlist code uses, so playlist import, search and reviewed sync run
//! identical code on every platform.
use burrata_provider_session::keeper::SessionKeeper;
use burrata_provider_session::keeper::Verifier;
use burrata_provider_session::traits::Provider;
use burrata_provider_session::verifier::HttpVerifier;
use burrata_providers::provider_transport::ProviderTransport;
use serde_json::Value;
use std::sync::{atomic::AtomicBool, Arc};

pub struct KeeperTransport {
    keeper: Arc<SessionKeeper>,
    ops: Arc<HttpVerifier>,
}

impl KeeperTransport {
    pub fn new(keeper: Arc<SessionKeeper>, ops: Arc<HttpVerifier>) -> Self {
        Self { keeper, ops }
    }

    async fn run(&self, provider: &str, operation: &str, args: Value) -> Result<Value, String> {
        let which = Provider::parse(provider).ok_or("Unsupported remote playlist provider")?;
        let (credential, _account) = self
            .keeper
            .export_for_sync(which)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("Sign in to this provider first")?;
        if matches!(operation, "status" | "connect") {
            let verified = self.ops.verify(which, &credential).await.map_err(|_| {
                "SIGN_IN_REQUIRED: The provider did not accept the session. Sign in again."
                    .to_owned()
            })?;
            return Ok(verified.identity_json());
        }
        let args = host_args(which, operation, args);
        if !HttpVerifier::supports(which, operation, &args) {
            return Err(format!(
                "UNSUPPORTED: {operation} is not available on this host yet"
            ));
        }
        self.ops
            .run_operation(which, operation, &args, &credential)
            .await
            .map_err(|e| format!("{}: {}", e.code, e.message))
    }
}

/// The shared callers send a page `limit` with `getPlaylist`. YouTube's
/// continuation tokens fix the page size, so the Rust client takes none, and
/// this host has no other worker to fall back to.
fn host_args(provider: Provider, operation: &str, mut args: Value) -> Value {
    if provider == Provider::Youtube && operation == "getPlaylist" {
        if let Some(map) = args.as_object_mut() {
            map.remove("limit");
        }
    }
    args
}

#[async_trait::async_trait]
impl ProviderTransport for KeeperTransport {
    fn provider_operations_supported(&self) -> bool {
        [Provider::Spotify, Provider::Youtube]
            .into_iter()
            .any(|p| self.keeper.account(p).ok().flatten().is_some())
    }

    fn provider_operations_supported_for(&self, provider: &str) -> bool {
        Provider::parse(provider).is_some_and(|p| self.keeper.account(p).ok().flatten().is_some())
    }

    fn provider_session_revision(&self) -> Option<u64> {
        Some(self.keeper.revision())
    }

    fn native_write_sync_enabled(&self) -> bool {
        true
    }

    async fn provider_operation(
        &self,
        provider: &str,
        operation: &str,
        args: Value,
    ) -> Result<Value, String> {
        self.run(provider, operation, args).await
    }

    async fn provider_operation_cancellable(
        &self,
        provider: &str,
        operation: &str,
        args: Value,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<Value, String> {
        let work = self.run(provider, operation, args);
        let Some(cancel) = cancel else {
            return work.await;
        };
        let watch = async {
            while !cancel.load(std::sync::atomic::Ordering::SeqCst) {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        };
        tokio::select! {
            result = work => result,
            _ = watch => Err("Provider request was cancelled".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn youtube_playlists_open_with_the_callers_page_limit() {
        for limit in [30, 100] {
            let args = serde_json::json!({"playlistId": "PL1234567890", "limit": limit});
            let args = host_args(Provider::Youtube, "getPlaylist", args);
            assert!(HttpVerifier::supports(
                Provider::Youtube,
                "getPlaylist",
                &args
            ));
        }
        let kept = serde_json::json!({"playlistId": "x", "limit": 30});
        assert_eq!(
            host_args(Provider::Spotify, "getPlaylist", kept.clone()),
            kept
        );
    }
}
