//! Minimal Lidarr v1 API client (API key in `X-Api-Key`, never echoed).
use super::{clean_base_url, describe_error, describe_status, http_client, ImportMode};
use serde::Serialize;
use serde_json::{json, Value};
use std::path::PathBuf;

const SERVICE: &str = "Lidarr";

#[derive(Clone)]
pub struct LidarrClient {
    http: reqwest::Client,
    base: String,
    key: String,
}

/// Where an album stands in Lidarr.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AlbumStanding {
    pub in_lidarr: bool,
    pub monitored: bool,
    /// Monitored and not fully present on disk.
    pub wanted: bool,
    pub album_id: Option<u64>,
    /// The album's MusicBrainz release group id (Lidarr's `foreignAlbumId`).
    pub release_group_id: Option<String>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub track_count: u64,
    pub track_file_count: u64,
}

impl LidarrClient {
    pub fn new(base_url: &str, api_key: &str) -> Result<Self, String> {
        if api_key.is_empty() {
            return Err("Enter a Lidarr API key".into());
        }
        Ok(Self {
            http: http_client()?,
            base: clean_base_url(SERVICE, base_url)?,
            key: api_key.to_owned(),
        })
    }

    async fn send(&self, request: reqwest::RequestBuilder) -> Result<Value, String> {
        let response = request
            .header("X-Api-Key", &self.key)
            .send()
            .await
            .map_err(|e| describe_error(SERVICE, &e))?;
        let status = response.status();
        if !status.is_success() {
            return Err(describe_status(SERVICE, status));
        }
        response
            .json()
            .await
            .map_err(|_| "Lidarr returned an invalid response".to_string())
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    pub async fn system_status(&self) -> Result<Value, String> {
        self.send(self.http.get(self.url("/api/v1/system/status")))
            .await
    }

    pub async fn root_folders(&self) -> Result<Value, String> {
        self.send(self.http.get(self.url("/api/v1/rootfolder")))
            .await
    }

    /// Whether Lidarr can see the folder `remote`: it appears in a listing of
    /// its parent (Lidarr's filesystem browser).
    pub async fn can_see_folder(&self, remote: &str) -> Result<bool, String> {
        let trimmed = remote.trim_end_matches('/');
        if trimmed.is_empty() {
            return Ok(true);
        }
        let parent = match trimmed.rsplit_once('/') {
            Some(("", _)) | None => "/",
            Some((parent, _)) => parent,
        };
        let listing = self
            .send(
                self.http
                    .get(self.url("/api/v1/filesystem"))
                    .query(&[("path", parent), ("includeFiles", "false")]),
            )
            .await?;
        Ok(listing["directories"].as_array().is_some_and(|dirs| {
            dirs.iter().any(|dir| {
                dir["path"]
                    .as_str()
                    .is_some_and(|path| path.trim_end_matches('/') == trimmed)
            })
        }))
    }

    /// Queue `DownloadedAlbumsScan` for `path`; returns the command id.
    pub async fn scan_downloaded_album(&self, path: &str, mode: ImportMode) -> Result<u64, String> {
        let body = json!({
            "name": "DownloadedAlbumsScan",
            "path": path,
            "importMode": mode.lidarr_value(),
        });
        let value = self
            .send(self.http.post(self.url("/api/v1/command")).json(&body))
            .await?;
        value
            .get("id")
            .and_then(Value::as_u64)
            .ok_or_else(|| "Lidarr did not return a command id".to_string())
    }

    /// `(status, message)` of a command; status is Lidarr's own word
    /// (queued, started, completed, failed, aborted, cancelled).
    pub async fn command(&self, id: u64) -> Result<(String, Option<String>), String> {
        let value = self
            .send(self.http.get(self.url(&format!("/api/v1/command/{id}"))))
            .await?;
        let status = value
            .get("status")
            .and_then(Value::as_str)
            .ok_or("Lidarr returned an invalid command status")?
            .to_ascii_lowercase();
        let message = value
            .get("message")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty())
            .map(str::to_owned);
        Ok((status, message))
    }

    fn standing(album: &Value) -> AlbumStanding {
        let id = album.get("id").and_then(Value::as_u64).filter(|id| *id > 0);
        let stats = &album["statistics"];
        let track_count = stats["totalTrackCount"].as_u64().unwrap_or(0);
        let track_file_count = stats["trackFileCount"].as_u64().unwrap_or(0);
        let monitored = id.is_some() && album["monitored"].as_bool().unwrap_or(false);
        AlbumStanding {
            in_lidarr: id.is_some(),
            monitored,
            wanted: monitored && track_file_count < track_count.max(1),
            album_id: id,
            release_group_id: album["foreignAlbumId"].as_str().map(str::to_owned),
            title: album["title"].as_str().map(str::to_owned),
            artist: album["artist"]["artistName"].as_str().map(str::to_owned),
            track_count,
            track_file_count,
        }
    }

    /// Look an album up by MusicBrainz release group id.
    pub async fn album_by_release_group(&self, id: &str) -> Result<AlbumStanding, String> {
        let list = self
            .send(
                self.http
                    .get(self.url("/api/v1/album"))
                    .query(&[("foreignAlbumId", id)]),
            )
            .await?;
        Ok(list
            .as_array()
            .and_then(|items| items.first())
            .map(Self::standing)
            .unwrap_or(AlbumStanding {
                in_lidarr: false,
                monitored: false,
                wanted: false,
                album_id: None,
                release_group_id: None,
                title: None,
                artist: None,
                track_count: 0,
                track_file_count: 0,
            }))
    }

    /// Free-text lookup; items Lidarr already holds carry a positive id.
    pub async fn album_lookup(&self, term: &str) -> Result<Vec<AlbumStanding>, String> {
        let list = self
            .send(
                self.http
                    .get(self.url("/api/v1/album/lookup"))
                    .query(&[("term", term)]),
            )
            .await?;
        Ok(list
            .as_array()
            .map(|items| items.iter().take(10).map(Self::standing).collect())
            .unwrap_or_default())
    }

    /// Paths of the files Lidarr holds for a release group (after an import).
    pub async fn imported_paths(&self, release_group_id: &str) -> Result<Vec<PathBuf>, String> {
        let list = self
            .send(
                self.http
                    .get(self.url("/api/v1/album"))
                    .query(&[("foreignAlbumId", release_group_id)]),
            )
            .await?;
        let Some(id) = list
            .as_array()
            .and_then(|items| items.first())
            .and_then(|album| album["id"].as_u64())
        else {
            return Ok(Vec::new());
        };
        let files = self
            .send(
                self.http
                    .get(self.url("/api/v1/trackfile"))
                    .query(&[("albumId", id.to_string())]),
            )
            .await?;
        Ok(files
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|f| f["path"].as_str())
                    .map(PathBuf::from)
                    .collect()
            })
            .unwrap_or_default())
    }
}
