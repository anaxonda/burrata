//! Remote playlists in a player that has a window: the player's own sign-in where it can do
//! the operation, else the browser companion, which lives in the window's process. The player
//! stays the only writer of the library; the window only carries the request to the provider.
use crate::window_host::DaemonWindow;
use burrata_providers::provider_transport::ProviderTransport;
use burrata_service::{handlers::WindowBridgeHost, ErrorCode};
use serde_json::{json, Value};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

/// The request the window answers with its companion (or managed page) session.
const REQUEST: &str = "companion.providerOperation";
const ANSWER_WITHIN: Duration = Duration::from_secs(120);

pub(crate) struct CompanionTransport {
    signed_in: Arc<dyn ProviderTransport>,
    window: Arc<DaemonWindow>,
}

impl CompanionTransport {
    pub(crate) fn new(signed_in: Arc<dyn ProviderTransport>, window: Arc<DaemonWindow>) -> Self {
        Self { signed_in, window }
    }

    async fn ask(&self, provider: &str, operation: &str, args: Value) -> Result<Value, String> {
        let change = changes(operation);
        self.window
            .ask_app(
                REQUEST,
                json!({"provider":provider,"operation":operation,"args":args}),
                ANSWER_WITHIN,
            )
            .await
            .map_err(|error| match (error.code, change) {
                // No window, or no single one to ask: nothing was sent.
                (ErrorCode::Unsupported, true) => "Open Burrata to change this playlist".into(),
                (ErrorCode::Unsupported, false) => {
                    "Open Burrata to use the browser extension".into()
                }
                // Sent, and the answer is lost: the provider may have carried it out.
                _ if change => format!("{}. Check the playlist before trying again", error.message),
                _ => error.message,
            })
    }
}

/// Whether the operation may change something at the provider; unknown ones count.
fn changes(operation: &str) -> bool {
    !(matches!(operation, "status" | "connect" | "search" | "listPlaylists")
        || operation.starts_with("get"))
}

#[async_trait::async_trait]
impl ProviderTransport for CompanionTransport {
    /// True without an open window too, so that a request reaches the answer that says to
    /// open Burrata.
    fn provider_operations_supported(&self) -> bool {
        true
    }

    fn provider_operations_supported_for(&self, provider: &str) -> bool {
        matches!(provider, "spotify" | "youtube")
            && (self.signed_in.provider_operations_supported_for(provider)
                || self.window.has_companion())
    }

    fn provider_session_revision(&self) -> Option<u64> {
        self.signed_in.provider_session_revision()
    }

    fn native_write_sync_enabled(&self) -> bool {
        // Asked for Spotify only.
        self.signed_in.provider_operations_supported_for("spotify")
            && self.signed_in.native_write_sync_enabled()
    }

    async fn provider_operation(
        &self,
        provider: &str,
        operation: &str,
        args: Value,
    ) -> Result<Value, String> {
        self.provider_operation_cancellable(provider, operation, args, None)
            .await
    }

    async fn provider_operation_cancellable(
        &self,
        provider: &str,
        operation: &str,
        args: Value,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<Value, String> {
        if self.signed_in.provider_operations_supported_for(provider) {
            let result = self
                .signed_in
                .provider_operation_cancellable(provider, operation, args.clone(), cancel.clone())
                .await;
            match result {
                // What the player's own clients cannot do, refused before sending anything.
                Err(error) if error.starts_with("UNSUPPORTED:") => {}
                result => return result,
            }
        }
        let asked = self.ask(provider, operation, args);
        let Some(cancel) = cancel else {
            return asked.await;
        };
        let cancelled = async {
            while !cancel.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        };
        // Dropping the request tells the window to give it up.
        tokio::select! {
            result = asked => result,
            _ = cancelled => Err("Provider request was cancelled".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct SignedOut;
    #[async_trait::async_trait]
    impl ProviderTransport for SignedOut {
        fn provider_operations_supported(&self) -> bool {
            false
        }
        async fn provider_operation(&self, _: &str, _: &str, _: Value) -> Result<Value, String> {
            panic!("signed out")
        }
        async fn provider_operation_cancellable(
            &self,
            _: &str,
            _: &str,
            _: Value,
            _: Option<Arc<AtomicBool>>,
        ) -> Result<Value, String> {
            panic!("signed out")
        }
    }

    fn transport(dir: &std::path::Path) -> (Arc<DaemonWindow>, Arc<CompanionTransport>) {
        let store = burrata_store::storage::Store::open(
            &dir.join("burrata.sqlite"),
            Arc::new(burrata_store::hooks::NoopStoreHooks),
        )
        .unwrap();
        let window = Arc::new(DaemonWindow::new(Arc::new(store), None, dir.to_owned()));
        let transport = Arc::new(CompanionTransport::new(Arc::new(SignedOut), window.clone()));
        (window, transport)
    }

    #[tokio::test]
    async fn operations_are_offered_while_the_window_has_an_extension() {
        let dir = tempfile::tempdir().unwrap();
        let (window, transport) = transport(dir.path());
        let attached = window.attach();
        assert!(!transport.provider_operations_supported_for("spotify"));
        window.companion_connected(true);
        assert!(transport.provider_operations_supported_for("spotify"));
        drop(attached);
        assert!(!transport.provider_operations_supported_for("spotify"));
    }

    #[tokio::test]
    async fn without_a_window_a_change_says_to_open_burrata() {
        let dir = tempfile::tempdir().unwrap();
        let (_window, transport) = transport(dir.path());
        let refused = transport
            .provider_operation("spotify", "applySyncPreview", json!({}))
            .await;
        assert_eq!(
            refused,
            Err("Open Burrata to change this playlist".to_owned())
        );
    }

    #[tokio::test]
    async fn a_window_that_goes_away_in_the_middle_ends_the_request() {
        let dir = tempfile::tempdir().unwrap();
        let (window, transport) = transport(dir.path());
        let mut attached = window.attach();
        let call = tokio::spawn(async move {
            transport
                .provider_operation("spotify", "moveTracks", json!({}))
                .await
        });
        let request = attached.requests.recv().await.unwrap();
        assert_eq!(request["payload"]["kind"], REQUEST);
        drop(attached);
        let error = tokio::time::timeout(Duration::from_secs(5), call)
            .await
            .expect("no hang")
            .unwrap()
            .unwrap_err();
        assert!(error.contains("Check the playlist"), "{error}");
    }

    #[tokio::test]
    async fn the_windows_answer_is_the_result() {
        let dir = tempfile::tempdir().unwrap();
        let (window, transport) = transport(dir.path());
        let mut attached = window.attach();
        let call = tokio::spawn(async move {
            transport
                .provider_operation("youtube", "listPlaylists", json!({}))
                .await
        });
        let request = attached.requests.recv().await.unwrap();
        let id = request["payload"]["requestId"].as_str().unwrap();
        window.app_replied(id, Ok(json!({"playlists":[]})));
        assert_eq!(call.await.unwrap(), Ok(json!({"playlists":[]})));
    }
}
