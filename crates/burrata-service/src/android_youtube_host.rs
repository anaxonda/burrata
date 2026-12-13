//! [`YouTubeSupportHost`](crate::YouTubeSupportHost) for the Android app: the managed yt-dlp
//! zipapp (launcher in nativeLibraryDir), same panel and fields as the desktop manager.
use crate::BoxFuture;
use burrata_providers::android_ytdlp::AndroidYtdlp;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

pub struct AndroidYouTubeSupport {
    ytdlp: Arc<AndroidYtdlp>,
}

impl AndroidYouTubeSupport {
    pub fn new(ytdlp: Arc<AndroidYtdlp>) -> Self {
        Self { ytdlp }
    }

    fn client() -> Result<reqwest::Client, String> {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .build()
            .map_err(|e| e.to_string())
    }

    async fn status_value(&self) -> Value {
        let active = self.ytdlp.active_version();
        let probe = self.ytdlp.health_check().await;
        let (checked, message) = match self.ytdlp.last_update() {
            Some((at, m)) => (Some(at), Some(m)),
            None => (None, None),
        };
        json!({
            "bundledVersion": null,
            "managedVersion": active,
            "activeVersion": active,
            "activeSource": "managed",
            "updateAvailable": null,
            "latestVersion": null,
            "lastCheckedAtMs": checked,
            "lastCheckMessage": message,
            "autoUpdate": self.ytdlp.auto_update(),
            "autoUpdateMessage": self.ytdlp.previous_version().map(|v| format!("Previous version kept for rollback: {v}")),
            "suspectOutdated": false,
            "recommendedUpdate": "recommended",
            "advancedUpdate": "nightly",
            "provider": {
                "version": active.clone().unwrap_or_default(),
                "available": probe.is_ok(),
                "helperRunning": false,
                "message": match &probe {
                    Ok(v) => format!("yt-dlp {v} runs on this phone."),
                    Err(e) => e.clone(),
                },
            },
        })
    }
}

impl crate::YouTubeSupportHost for AndroidYouTubeSupport {
    fn status(&self) -> BoxFuture<'_, Result<Value, String>> {
        Box::pin(async move { Ok(self.status_value().await) })
    }

    fn check_update<'a>(&'a self, channel: &'a str) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move {
            // The phone follows the official release; checking is the same download-and-verify
            // step, which only installs when the release differs from the active one.
            let result = self.ytdlp.update_and_note(&Self::client()?).await;
            Ok(match result {
                Ok(Some(v)) => json!({"channel": channel, "version": v, "publishedAt": null,
                    "available": false, "message": format!("Updated to {v}.")}),
                Ok(None) => json!({"channel": channel, "version": self.ytdlp.active_version(),
                    "publishedAt": null, "available": false, "message": "yt-dlp is up to date."}),
                Err(e) => json!({"channel": channel, "version": null, "publishedAt": null,
                    "available": false, "message": e}),
            })
        })
    }

    fn update<'a>(&'a self, _channel: &'a str) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move {
            self.ytdlp.update_and_note(&Self::client()?).await?;
            Ok(self.status_value().await)
        })
    }

    fn rollback_plan(&self) -> Result<Value, String> {
        let from = self
            .ytdlp
            .active_version()
            .ok_or("No managed yt-dlp is active")?;
        let to = self
            .ytdlp
            .previous_version()
            .ok_or("No previous yt-dlp version is available")?;
        Ok(json!({"from": from, "to": to}))
    }

    fn rollback(&self) -> BoxFuture<'_, Result<Value, String>> {
        Box::pin(async move {
            self.ytdlp.rollback()?;
            self.ytdlp
                .note_update_result("Rolled back to the previous version.");
            Ok(self.status_value().await)
        })
    }

    fn diagnose<'a>(&'a self, _url: Option<&'a str>) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move {
            let status = self.status_value().await;
            Ok(json!({"status": status}))
        })
    }

    fn set_auto_update(&self, enabled: bool) -> BoxFuture<'_, Result<Value, String>> {
        Box::pin(async move {
            self.ytdlp.set_auto_update(enabled);
            Ok(self.status_value().await)
        })
    }
}
