//! Transport seam through which provider readers reach signed-in provider
//! sessions (browser companion or managed webview). Implemented app-side.

use serde_json::Value;
use std::sync::{atomic::AtomicBool, Arc};

#[async_trait::async_trait]
pub trait ProviderTransport: Send + Sync {
    fn provider_operations_supported(&self) -> bool;
    /// The external companion's protocol can deliver either provider's
    /// requests, including public YouTube reads without an account. Managed
    /// transports with separate provider readiness override this check.
    fn provider_operations_supported_for(&self, provider: &str) -> bool {
        matches!(provider, "spotify" | "youtube") && self.provider_operations_supported()
    }
    fn provider_session_revision(&self) -> Option<u64> {
        None
    }
    fn native_write_sync_enabled(&self) -> bool {
        false
    }
    async fn provider_operation(
        &self,
        provider: &str,
        operation: &str,
        args: Value,
    ) -> Result<Value, String>;
    async fn provider_operation_cancellable(
        &self,
        provider: &str,
        operation: &str,
        args: Value,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<Value, String>;
}
