//! [`YouTubeSupportHost`](crate::YouTubeSupportHost) over the managed yt-dlp
//! updater, for the desktop app (the process-wide manager) and the daemon
//! (its own manager).
use crate::BoxFuture;
use burrata_providers::youtube_support::{global, YouTubeSupportManager};
use serde_json::Value;

#[derive(Clone, Default)]
pub struct ManagedYouTubeSupport {
    /// `None` uses the process-wide manager.
    manager: Option<YouTubeSupportManager>,
}

impl ManagedYouTubeSupport {
    /// The process-wide manager (initialised by the host at startup).
    pub fn global() -> Self {
        Self::default()
    }

    pub fn of(manager: YouTubeSupportManager) -> Self {
        Self {
            manager: Some(manager),
        }
    }

    fn manager(&self) -> Result<YouTubeSupportManager, String> {
        match &self.manager {
            Some(manager) => Ok(manager.clone()),
            None => global()
                .cloned()
                .ok_or_else(|| "YouTube support is not initialized".to_string()),
        }
    }
}

fn json<T: serde::Serialize>(value: T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

impl crate::YouTubeSupportHost for ManagedYouTubeSupport {
    fn status(&self) -> BoxFuture<'_, Result<Value, String>> {
        Box::pin(async move { json(self.manager()?.status().await) })
    }

    fn check_update<'a>(&'a self, channel: &'a str) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move {
            let manager = self.manager()?;
            let check = match channel {
                "recommended" => manager.check_recommended_update().await,
                "stable" => manager.check_stable_update().await?,
                _ => manager.check_advanced_update().await?,
            };
            json(check)
        })
    }

    fn update<'a>(&'a self, channel: &'a str) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move {
            let manager = self.manager()?;
            let status = match channel {
                "recommended" => manager.update_recommended().await,
                "stable" => manager.update_stable(|_| {}).await,
                _ => manager.update_advanced(|_| {}).await,
            }?;
            json(status)
        })
    }

    fn update_with_progress<'a>(
        &'a self,
        channel: &'a str,
        progress: &'a (dyn Fn(Value) + Send + Sync),
    ) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move {
            let manager = self.manager()?;
            let report = |step| {
                if let Ok(value) = serde_json::to_value(step) {
                    progress(value);
                }
            };
            let status = match channel {
                "recommended" => manager.update_recommended().await,
                "stable" => manager.update_stable(report).await,
                _ => manager.update_advanced(report).await,
            }?;
            json(status)
        })
    }

    fn rollback_plan(&self) -> Result<Value, String> {
        json(self.manager()?.rollback_plan()?)
    }

    fn rollback(&self) -> BoxFuture<'_, Result<Value, String>> {
        Box::pin(async move { json(self.manager()?.rollback().await?) })
    }

    fn diagnose<'a>(&'a self, url: Option<&'a str>) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move { json(self.manager()?.diagnose_url(url).await) })
    }

    fn set_auto_update(&self, enabled: bool) -> BoxFuture<'_, Result<Value, String>> {
        Box::pin(async move {
            let manager = self.manager()?;
            manager.set_auto_update(enabled);
            json(manager.status().await)
        })
    }
}
