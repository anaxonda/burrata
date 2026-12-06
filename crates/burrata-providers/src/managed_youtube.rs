//! Seam between acquisition and the app's managed YouTube provider support
//! (bundled yt-dlp, the BgUtils helper and its readiness gate). The concrete
//! manager stays in the app; acquisition only sees this trait. The process
//! slot that used to live in the app's `youtube_support` is held here.

use crate::trace_sink::TraceHandle;
use async_trait::async_trait;
use std::{
    any::Any,
    ffi::OsString,
    path::PathBuf,
    sync::{Arc, OnceLock},
};

/// One yt-dlp invocation's managed provider arguments. Dropping it without
/// calling `complete` marks the helper use abandoned.
pub trait ProviderInvocationHandle: Send {
    fn args(&self) -> &[OsString];
    fn complete(&mut self);
}

pub type ProviderInvocation = Box<dyn ProviderInvocationHandle>;

#[async_trait]
pub trait ManagedYoutube: Send + Sync + 'static {
    fn as_any(&self) -> &dyn Any;
    fn active_executable(&self) -> PathBuf;
    fn helper_temp_root(&self) -> PathBuf;
    fn provider_assets_incomplete(&self) -> bool;
    async fn provider_invocation(&self) -> Result<ProviderInvocation, String>;
    async fn playback_provider_invocation(
        &self,
        deadline: tokio::time::Instant,
        cancel: tokio::sync::watch::Receiver<bool>,
        trace: Option<TraceHandle>,
    ) -> Result<ProviderInvocation, String>;
}

static GLOBAL: OnceLock<Arc<dyn ManagedYoutube>> = OnceLock::new();

pub fn initialize_global(manager: Arc<dyn ManagedYoutube>) -> Result<(), String> {
    GLOBAL
        .set(manager)
        .map_err(|_| "YouTube support manager was initialized twice".into())
}

pub fn global() -> Option<&'static dyn ManagedYoutube> {
    GLOBAL.get().map(|manager| manager.as_ref())
}

pub fn active_executable() -> PathBuf {
    GLOBAL
        .get()
        .map(|manager| manager.active_executable())
        .unwrap_or_else(|| PathBuf::from("yt-dlp"))
}
