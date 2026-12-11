//! Jellyfin "library changed" notification (admin API key, write-only).
use super::{clean_base_url, describe_error, describe_status, http_client};
use serde::Serialize;
use serde_json::json;
use std::path::PathBuf;

const SERVICE: &str = "Jellyfin";

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum NotifyMode {
    /// `POST /Library/Media/Updated` with the changed paths.
    Paths,
    /// `POST /Library/Refresh` (fallback or nothing path-specific to send).
    FullRefresh,
}

#[derive(Clone)]
pub struct JellyfinClient {
    http: reqwest::Client,
    base: String,
    key: String,
}

impl JellyfinClient {
    pub fn new(base_url: &str, api_key: &str) -> Result<Self, String> {
        if api_key.is_empty() {
            return Err("Enter a Jellyfin API key".into());
        }
        Ok(Self {
            http: http_client()?,
            base: clean_base_url(SERVICE, base_url)?,
            key: api_key.to_owned(),
        })
    }

    async fn post(&self, path: &str, body: Option<serde_json::Value>) -> Result<(), String> {
        let mut request = self
            .http
            .post(format!("{}{path}", self.base))
            .header("X-Emby-Token", &self.key);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request
            .send()
            .await
            .map_err(|e| describe_error(SERVICE, &e))?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(describe_status(SERVICE, response.status()))
        }
    }

    /// Tell Jellyfin the given paths changed; falls back to a full refresh.
    pub async fn notify(&self, paths: &[PathBuf]) -> Result<NotifyMode, String> {
        if !paths.is_empty() {
            let updates: Vec<_> = paths
                .iter()
                .map(|p| json!({"Path": p.to_string_lossy(), "UpdateType": "Created"}))
                .collect();
            if self
                .post("/Library/Media/Updated", Some(json!({"Updates": updates})))
                .await
                .is_ok()
            {
                return Ok(NotifyMode::Paths);
            }
        }
        self.post("/Library/Refresh", None).await?;
        Ok(NotifyMode::FullRefresh)
    }
}
