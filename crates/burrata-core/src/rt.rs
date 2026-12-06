//! Spawn helpers over the application's single async runtime.
//!
//! The app installs its runtime handle once at startup with [`set_handle`]
//! (Tauri's async runtime handle). Spawns then go to that runtime, exactly as
//! `tauri::async_runtime::spawn` did. Without an installed handle (tests,
//! standalone tools) they fall back to `tokio::spawn`, which requires the
//! caller to be inside a Tokio runtime. This module never creates a runtime.

use std::future::Future;
use std::sync::OnceLock;
use tokio::runtime::Handle;
use tokio::task::JoinHandle;

static HANDLE: OnceLock<Handle> = OnceLock::new();

/// Installs the application's runtime handle. Returns false if one was
/// already installed (the first handle stays).
pub fn set_handle(handle: Handle) -> bool {
    HANDLE.set(handle).is_ok()
}

pub fn spawn<F>(future: F) -> JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    match HANDLE.get() {
        Some(handle) => handle.spawn(future),
        None => tokio::spawn(future),
    }
}

pub fn spawn_blocking<F, R>(func: F) -> JoinHandle<R>
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    match HANDLE.get() {
        Some(handle) => handle.spawn_blocking(func),
        None => tokio::task::spawn_blocking(func),
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn falls_back_to_the_current_runtime_without_a_handle() {
        let value = super::spawn(async { 7 }).await.unwrap();
        assert_eq!(value, 7);
        let blocking = super::spawn_blocking(|| 9).await.unwrap();
        assert_eq!(blocking, 9);
    }
}
