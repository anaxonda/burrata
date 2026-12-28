//! Small async client for an already configured slskd daemon.
//!
//! Credentials are supplied by the caller and are only held in memory for the
//! lifetime of this client. This module never starts or configures a daemon.
use burrata_core::safe_copy;
use reqwest::{header, Client, Response, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, OnceLock},
    time::Duration,
};
use uuid::Uuid;

pub use crate::recording_filename::validate_remote_path;
pub use crate::recording_filename::verified_filename_observations;
use crate::recording_filename::{audio_extension, filename_observations};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_DIRECTORY_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MAX_DIRECTORY_FILES: usize = 10_000;

#[derive(Debug, Clone)]
pub struct SlskdClient {
    subfolder: crate::connections::DownloadSubfolder,
    base_url: String,
    client: Client,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchRequest {
    pub id: String,
    pub search_text: String,
    pub search_timeout: u32,
    pub response_limit: u32,
    pub file_limit: u32,
    pub filter_responses: bool,
    pub minimum_response_file_count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedFolder {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub alias: String,
    #[serde(default)]
    pub local_path: String,
    #[serde(default)]
    pub remote_path: String,
    #[serde(default)]
    pub files: u64,
    #[serde(default)]
    pub directories: u64,
    #[serde(default)]
    pub excluded: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedShareFolder {
    pub id: String,
    pub alias: String,
    pub directory_path: String,
}

/// Replace daemon-generated IDs for shares created by the managed settings
/// controls, so UI remove actions pass the corresponding configuration ID.
pub fn associate_managed_share_ids(shares: &mut [SharedFolder], managed: &[ManagedShareFolder]) {
    for share in shares {
        if let Some(folder) = managed.iter().find(|folder| {
            let marker = format!("/burrata-shares/{}", folder.id);
            share.local_path.trim_end_matches('/').ends_with(&marker) || share.alias == folder.alias
        }) {
            share.id = folder.id.clone();
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteFile {
    pub filename: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub bit_rate: Option<u32>,
    #[serde(default)]
    pub length: Option<f64>,
    #[serde(default)]
    pub attributes: Vec<RemoteAttribute>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteDirectory {
    #[serde(default)]
    name: String,
    #[serde(default)]
    file_count: Option<usize>,
    #[serde(default)]
    files: Vec<RemoteFile>,
    #[serde(default)]
    is_complete: Option<bool>,
    #[serde(default)]
    complete: Option<bool>,
    #[serde(default)]
    is_partial: Option<bool>,
    #[serde(default)]
    partial: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DirectoryContentsRequest<'a> {
    directory: &'a str,
}

#[derive(Debug, Clone)]
pub struct DirectoryAudioCandidates {
    pub candidates: Vec<crate::models::Candidate>,
    /// True when the exact directory response was complete and all supported
    /// audio rows fit within the local result cap.
    pub complete: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteAttribute {
    pub attribute: Option<String>,
    pub value: Option<Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResponse {
    pub username: String,
    #[serde(default)]
    pub files: Vec<RemoteFile>,
    #[serde(default)]
    pub has_free_upload_slot: Option<bool>,
    #[serde(default)]
    pub queue_length: Option<u32>,
    #[serde(default)]
    pub upload_speed: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchStatus {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub is_complete: Option<bool>,
    #[serde(default)]
    pub responses: Vec<SearchResponse>,
    /// Some slskd versions expose these counters before their response rows
    /// become visible from the dedicated `/responses` endpoint.
    #[serde(default)]
    pub response_count: Option<usize>,
    #[serde(default)]
    pub file_count: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct EnqueueBatchRequest<'a> {
    id: &'a str,
    search_id: Option<&'a str>,
    username: &'a str,
    files: [EnqueueBatchFile<'a>; 1],
    options: EnqueueBatchOptions<'a>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct EnqueueBatchFile<'a> {
    filename: &'a str,
    size: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct EnqueueBatchOptions<'a> {
    destination: &'a str,
    external_id: &'a str,
}

/// How long a search waits for slskd to reconnect to the Soulseek server.
const SESSION_WAIT: std::time::Duration = std::time::Duration::from_secs(45);
/// Shown when slskd is not connected to the Soulseek server (a transient,
/// retryable condition).
pub const SOULSEEK_DISCONNECTED: &str =
    "slskd is not connected to the Soulseek server right now; try again shortly";

impl SlskdClient {
    pub fn new(base_url: &str, api_key: &str) -> Result<Self, String> {
        let parsed = url::Url::parse(base_url.trim()).map_err(|_| "Invalid slskd URL")?;
        if !matches!(parsed.scheme(), "http" | "https")
            || parsed.host_str().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || !parsed.query().is_none()
            || !parsed.fragment().is_none()
        {
            return Err("slskd URL must be an HTTP(S) origin without credentials or query".into());
        }
        if parsed.scheme() != "https" && !is_private_host(&parsed) {
            return Err("Use HTTPS for a slskd server outside your home network or tailnet".into());
        }
        if api_key.trim().is_empty() {
            return Err("slskd API key is not configured".into());
        }
        let mut headers = header::HeaderMap::new();
        let key =
            header::HeaderValue::from_str(api_key.trim()).map_err(|_| "Invalid slskd API key")?;
        headers.insert("X-API-Key", key);
        let client = Client::builder()
            .default_headers(headers)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|e| format!("Cannot create slskd HTTP client: {e}"))?;
        Ok(Self {
            subfolder: Default::default(),
            base_url: parsed.as_str().trim_end_matches('/').to_owned(),
            client,
        })
    }

    pub(crate) fn with_subfolder(mut self, folder: crate::connections::DownloadSubfolder) -> Self {
        self.subfolder = folder;
        self
    }

    /// slskd's own completed-files directory (`directories.downloads`), as it
    /// reports it. Unavailable (older server, key without option access) is not an error.
    async fn reported_downloads_dir(&self) -> Option<String> {
        let response = self
            .response(self.client.get(self.endpoint("options")))
            .await
            .ok()?;
        let options: Value = response.json().await.ok()?;
        let dir = options.pointer("/directories/downloads")?.as_str()?.trim();
        (!dir.is_empty()).then(|| dir.to_owned())
    }

    /// The local folder that directly holds this client's batch folders: the
    /// folder where slskd keeps completed files (which can be a `complete`
    /// child of the configured downloads folder), then the download subfolder.
    /// Bind, location, recovery and purge must all use this one answer.
    pub(crate) async fn batch_parent(&self, downloads: &Path) -> Result<PathBuf, String> {
        let reported = self.reported_downloads_dir().await;
        self.subfolder
            .local_root(&completed_root(downloads, reported.as_deref()))
    }

    fn endpoint(&self, path: &str) -> String {
        format!("{}/api/v0/{path}", self.base_url)
    }

    async fn response(&self, request: reqwest::RequestBuilder) -> Result<Response, String> {
        let request = request
            .build()
            .map_err(|e| format!("Invalid slskd request: {e}"))?;
        let operation = format!("{} {}", request.method(), request.url().path());
        let response = self
            .client
            .execute(request)
            .await
            .map_err(|e| format!("slskd request failed for {operation}: {e}"))?;
        if response.status().is_success() || response.status() == StatusCode::NOT_MODIFIED {
            return Ok(response);
        }
        let status = response.status();
        // Keep body text bounded and avoid returning request headers or API keys.
        Err(format!("slskd returned HTTP {status} for {operation}"))
    }

    /// Read-only API-key check; does not start or mutate a Soulseek search.
    pub async fn check_connection(&self) -> Result<(), String> {
        let response = self
            .response(self.client.get(self.endpoint("application/version")))
            .await?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(format!("slskd returned HTTP {}", response.status()))
        }
    }

    /// Read the daemon's configured local shares. The public slskd API exposes
    /// listing and scanning, but not directory add/remove operations.
    pub async fn shared_folders(&self) -> Result<Vec<SharedFolder>, String> {
        let response = self
            .response(self.client.get(self.endpoint("shares")))
            .await?;
        let value: Value = response
            .json()
            .await
            .map_err(|e| format!("Invalid slskd shares response: {e}"))?;
        let local = value
            .get("local")
            .and_then(Value::as_array)
            .or_else(|| value.as_array())
            .ok_or("Invalid slskd shares response: local shares are missing")?;
        local
            .iter()
            .map(|share| {
                Ok(SharedFolder {
                    id: share["id"].as_str().unwrap_or_default().to_owned(),
                    alias: share["alias"].as_str().unwrap_or_default().to_owned(),
                    local_path: share["localPath"].as_str().unwrap_or_default().to_owned(),
                    remote_path: share["remotePath"].as_str().unwrap_or_default().to_owned(),
                    files: share["files"].as_u64().unwrap_or(0),
                    directories: share["directories"].as_u64().unwrap_or(0),
                    excluded: share["isExcluded"].as_bool().unwrap_or(false),
                })
            })
            .collect()
    }

    /// Rescan the shares already configured in slskd. This never adds paths.
    pub async fn rescan_shared_folders(&self) -> Result<(), String> {
        let response = self
            .response(self.client.put(self.endpoint("shares")))
            .await?;
        let _ = response.bytes().await;
        Ok(())
    }

    /// Whether slskd is connected and logged in to the Soulseek server.
    pub async fn soulseek_session_up(&self) -> bool {
        let Ok(response) = self
            .response(self.client.get(self.endpoint("application")))
            .await
        else {
            return false;
        };
        let value: Value = response.json().await.unwrap_or(Value::Null);
        value["server"]["isConnected"].as_bool().unwrap_or(false)
            && value["server"]["isLoggedIn"].as_bool().unwrap_or(false)
    }

    /// Poll until the Soulseek session is up or `wait` passes.
    async fn wait_for_soulseek_session(&self, wait: std::time::Duration) -> bool {
        let deadline = std::time::Instant::now() + wait;
        loop {
            if self.soulseek_session_up().await {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        }
    }

    pub async fn start_search(&self, query: &str, timeout_seconds: u32) -> Result<String, String> {
        let query = query.trim();
        if query.is_empty() || query.chars().count() > 500 {
            return Err("Search query must contain 1 to 500 characters".into());
        }
        let id = Uuid::new_v4().to_string();
        let mut request = SearchRequest {
            id,
            search_text: query.to_owned(),
            // The API documents seconds, but affected upstream versions interpret
            // this field as milliseconds. Convert to ms so normal searches persist.
            search_timeout: timeout_seconds.clamp(5, 120).saturating_mul(1_000),
            response_limit: 100,
            file_limit: 10_000,
            filter_responses: true,
            minimum_response_file_count: 1,
        };
        let response = match self
            .response(self.client.post(self.endpoint("searches")).json(&request))
            .await
        {
            Err(error) if error.contains("HTTP 409") => {
                // slskd answers 409 when its Soulseek session is down. Wait for
                // it to reconnect and retry once; otherwise say so plainly.
                if !self.wait_for_soulseek_session(SESSION_WAIT).await {
                    return Err(SOULSEEK_DISCONNECTED.into());
                }
                // slskd keeps the refused search under its id and rejects a second one with it.
                request.id = Uuid::new_v4().to_string();
                self.response(self.client.post(self.endpoint("searches")).json(&request))
                    .await?
            }
            other => other?,
        };
        // Search may return a full object or no body depending on slskd release;
        // our client-generated GUID remains the durable polling key.
        let _ = response.bytes().await;
        Ok(request.id)
    }

    pub async fn search_status(&self, id: &str) -> Result<SearchStatus, String> {
        validate_guid(id)?;
        let response = self
            .response(
                self.client
                    .get(self.endpoint(&format!("searches/{id}?includeResponses=true"))),
            )
            .await?;
        response
            .json()
            .await
            .map_err(|e| format!("Invalid slskd search status: {e}"))
    }

    pub async fn search_responses(&self, id: &str) -> Result<Vec<SearchResponse>, String> {
        validate_guid(id)?;
        let response = self
            .response(
                self.client
                    .get(self.endpoint(&format!("searches/{id}/responses"))),
            )
            .await?;
        let value: Value = response
            .json()
            .await
            .map_err(|e| format!("Invalid slskd search results: {e}"))?;
        decode_search_responses(value)
    }

    /// Read audio candidates in one exact remote directory. The endpoint lists
    /// that directory only; child directories remain separate browse targets.
    pub async fn directory_audio_candidates(
        &self,
        username: &str,
        directory: &str,
    ) -> Result<DirectoryAudioCandidates, String> {
        let username = validate_remote_username(username)?.to_owned();
        let normalized_directory = validate_remote_directory(directory)?;
        let encoded_username =
            url::form_urlencoded::byte_serialize(username.as_bytes()).collect::<String>();
        let response = self
            .response(
                self.client
                    .post(self.endpoint(&format!("users/{encoded_username}/directory")))
                    .json(&DirectoryContentsRequest {
                        // The peer locator is opaque. Validation uses a
                        // normalized copy, but the API request must preserve
                        // the exact spelling supplied by the remote result.
                        directory,
                    }),
            )
            .await?;
        let mut body = Vec::new();
        let mut response = response;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "Could not read slskd directory listing".to_string())?
        {
            if body.len().saturating_add(chunk.len()) > MAX_DIRECTORY_RESPONSE_BYTES {
                return Err("slskd directory listing exceeds the response size limit".into());
            }
            body.extend_from_slice(&chunk);
        }
        let value: Value = serde_json::from_slice(&body)
            .map_err(|_| "Invalid slskd directory listing response".to_string())?;
        directory_candidates_from_response(&username, &normalized_directory, value)
    }

    pub async fn cancel_search(&self, id: &str) -> Result<(), String> {
        validate_guid(id)?;
        let _ = self
            .response(self.client.put(self.endpoint(&format!("searches/{id}"))))
            .await?;
        Ok(())
    }

    pub async fn delete_search(&self, id: &str) -> Result<(), String> {
        validate_guid(id)?;
        let _ = self
            .response(self.client.delete(self.endpoint(&format!("searches/{id}"))))
            .await?;
        Ok(())
    }

    /// Queue one exact remote path. `batch_id` can be the Burrata job ID so a
    /// restart/retry can reconcile against slskd's persisted transfer batch.
    pub async fn enqueue_download(
        &self,
        batch_id: &str,
        search_id: Option<&str>,
        username: &str,
        filename: &str,
        size: u64,
    ) -> Result<Value, String> {
        validate_guid(batch_id)?;
        if let Some(search_id) = search_id {
            validate_guid(search_id)?;
        }
        validate_remote_path(filename)?;
        audio_extension(filename)?;
        if size == 0 || size > 2 * 1024 * 1024 * 1024 {
            return Err("Selected Soulseek file has an invalid size".into());
        }
        let body = EnqueueBatchRequest {
            id: batch_id,
            search_id,
            username,
            files: [EnqueueBatchFile { filename, size }],
            options: EnqueueBatchOptions {
                destination: &self.subfolder.destination(batch_id),
                external_id: batch_id,
            },
        };
        let response = self
            .response(
                self.client
                    .post(self.endpoint("transfers/downloads/batches"))
                    .json(&body),
            )
            .await?;
        response
            .json()
            .await
            .map_err(|e| format!("Invalid slskd enqueue response: {e}"))
    }

    pub async fn download_batch(&self, batch_id: &str) -> Result<Value, String> {
        validate_guid(batch_id)?;
        self.response(
            self.client
                .get(self.endpoint(&format!("transfers/downloads/batches/{batch_id}"))),
        )
        .await?
        .json()
        .await
        .map_err(|e| format!("Invalid slskd batch response: {e}"))
    }

    pub async fn download_status(
        &self,
        username: &str,
        transfer_id: &str,
    ) -> Result<Value, String> {
        validate_guid(transfer_id)?;
        let username =
            url::form_urlencoded::byte_serialize(username.as_bytes()).collect::<String>();
        self.response(
            self.client
                .get(self.endpoint(&format!("transfers/downloads/{username}/{transfer_id}"))),
        )
        .await?
        .json()
        .await
        .map_err(|e| format!("Invalid slskd transfer status: {e}"))
    }

    pub async fn queue_position(&self, username: &str, transfer_id: &str) -> Result<u64, String> {
        validate_guid(transfer_id)?;
        let username =
            url::form_urlencoded::byte_serialize(username.as_bytes()).collect::<String>();
        self.response(self.client.get(self.endpoint(&format!(
            "transfers/downloads/{username}/{transfer_id}/position"
        ))))
        .await?
        .json()
        .await
        .map_err(|_| "Peer did not return a queue position".into())
    }

    /// Reattach active/successful batches. A terminal failed batch cannot be
    /// restarted by polling it, or by POSTing the same (conflicting) batch ID.
    pub async fn prepare_retry(
        &self,
        source: &mut crate::models::CandidateSource,
    ) -> Result<(), String> {
        let crate::models::CandidateSource::Soulseek {
            batch_id,
            transfer_id,
            search_id,
            ..
        } = source;
        *search_id = None;
        let Some(id) = batch_id.as_deref() else {
            return Ok(());
        };
        let restart = match self.download_batch(id).await {
            Ok(batch) => batch_needs_new_attempt(&batch),
            Err(error) if error.contains("HTTP 404") => true,
            Err(error) => return Err(error),
        };
        if restart {
            *batch_id = Some(Uuid::new_v4().to_string());
            *transfer_id = None;
        }
        Ok(())
    }

    pub async fn cancel_download(&self, username: &str, transfer_id: &str) -> Result<(), String> {
        validate_guid(transfer_id)?;
        let username =
            url::form_urlencoded::byte_serialize(username.as_bytes()).collect::<String>();
        let _ = self
            .response(self.client.delete(self.endpoint(&format!(
                "transfers/downloads/{username}/{transfer_id}?remove=true"
            ))))
            .await?;
        Ok(())
    }
}

fn validate_remote_username(username: &str) -> Result<&str, String> {
    let username = username.trim();
    if username.is_empty()
        || username.len() > 128
        || username
            .chars()
            .any(|character| character.is_control() || matches!(character, '/' | '\\' | '\0'))
    {
        return Err("Invalid Soulseek peer username".into());
    }
    Ok(username)
}

fn validate_remote_directory(directory: &str) -> Result<String, String> {
    let directory = directory.trim().replace('\\', "/");
    if directory.is_empty()
        || directory.len() > 2_048
        || crate::recording_filename::validate_remote_path(&directory).is_err()
        || directory.split('/').any(|part| part == ".")
    {
        return Err("Invalid Soulseek remote directory".into());
    }
    Ok(directory)
}

fn directory_candidates_from_response(
    username: &str,
    requested_directory: &str,
    value: Value,
) -> Result<DirectoryAudioCandidates, String> {
    let directory_rows = value
        .as_array()
        .or_else(|| value.get("directories").and_then(Value::as_array));
    let (mut files, reported_count, source_directory, reported_complete) =
        if let Some(rows) = directory_rows {
            let requested = requested_directory.replace('\\', "/");
            let requested_basename = requested.rsplit('/').next().unwrap_or(&requested);
            let row = rows
                .iter()
                .filter_map(|row| serde_json::from_value::<RemoteDirectory>(row.clone()).ok())
                .find(|row| {
                    let name = row.name.replace('\\', "/").trim_end_matches('/').to_owned();
                    name == requested || (rows.len() == 1 && name == requested_basename)
                })
                .ok_or("slskd did not return the requested remote directory")?;
            let normalized_name = row.name.replace('\\', "/").trim_end_matches('/').to_owned();
            let source_directory = if normalized_name != requested {
                requested_directory.to_owned()
            } else {
                row.name.clone()
            };
            let reported_complete = directory_response_complete(&row);
            (
                row.files,
                row.file_count,
                source_directory,
                reported_complete,
            )
        } else {
            let row: RemoteDirectory = serde_json::from_value(value)
                .map_err(|_| "Invalid slskd directory listing response".to_string())?;
            let name = row.name.replace('\\', "/").trim_end_matches('/').to_owned();
            let requested = requested_directory
                .replace('\\', "/")
                .trim_end_matches('/')
                .to_owned();
            if !name.is_empty() && name != requested {
                return Err("slskd returned a different remote directory".into());
            }
            let source_directory = if row.name.is_empty() {
                requested_directory.to_owned()
            } else {
                row.name.clone()
            };
            let reported_complete = directory_response_complete(&row);
            (
                row.files,
                row.file_count,
                source_directory,
                reported_complete,
            )
        };

    let mut complete = reported_count.is_none_or(|count| count == files.len())
        && reported_complete.unwrap_or(true);
    if files.len() > MAX_DIRECTORY_FILES {
        files.truncate(MAX_DIRECTORY_FILES);
        complete = false;
    }
    let requested_key = requested_directory.replace('\\', "/");
    let source_directory = source_directory.trim_end_matches(['/', '\\']);
    let mut direct_files = Vec::with_capacity(files.len().min(MAX_DIRECTORY_FILES));
    for mut file in files {
        let path = file.filename.replace('\\', "/");
        let full_path = if !path.contains('/') {
            let separator = if source_directory.contains('\\') {
                '\\'
            } else {
                '/'
            };
            format!("{source_directory}{separator}{}", file.filename)
        } else {
            file.filename.clone()
        };
        if crate::recording_filename::validate_remote_path(&full_path).is_err()
            || crate::recording_filename::remote_parent_directory_key(&full_path).as_deref()
                != Some(requested_key.as_str())
        {
            continue;
        }
        file.filename = full_path;
        direct_files.push(file);
    }
    let supported_audio_count = direct_files
        .iter()
        .filter(|file| {
            crate::recording_filename::audio_extension(&file.filename).is_ok()
                && file.size > 0
                && file.size <= 2 * 1024 * 1024 * 1024
        })
        .count();
    if supported_audio_count > 500 {
        complete = false;
    }
    let response = SearchResponse {
        username: username.to_owned(),
        files: direct_files,
        has_free_upload_slot: None,
        queue_length: None,
        upload_speed: None,
    };
    let mut candidates = candidates_from_responses(&[response], "");
    for candidate in &mut candidates {
        if let Some(crate::models::CandidateSource::Soulseek { search_id, .. }) =
            candidate.source.as_mut()
        {
            *search_id = None;
        }
    }
    Ok(DirectoryAudioCandidates {
        candidates,
        complete,
    })
}

fn directory_response_complete(directory: &RemoteDirectory) -> Option<bool> {
    let explicitly_partial = directory.is_partial == Some(true)
        || directory.partial == Some(true)
        || directory.is_complete == Some(false)
        || directory.complete == Some(false);
    if explicitly_partial {
        Some(false)
    } else if directory.is_complete == Some(true) || directory.complete == Some(true) {
        Some(true)
    } else {
        None
    }
}

#[derive(Debug, Clone)]
pub struct ManagedSharePaths {
    pub root: PathBuf,
    pub compose: PathBuf,
    pub config: PathBuf,
}

pub static MANAGED_SHARE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

pub fn managed_share_paths() -> Result<ManagedSharePaths, String> {
    // Same baked checkout root as before the move: this crate lives at
    // `<root>/crates/burrata-providers`, the app at `<root>/src-tauri`.
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .ok_or("Managed slskd deployment directory is unavailable")?
        .join("deploy/slskd");
    let paths = ManagedSharePaths {
        compose: root.join("compose.yaml"),
        config: root.join("data/slskd.yml"),
        root,
    };
    if !paths.compose.is_file() || !paths.config.is_file() {
        return Err(
            "The managed local slskd deployment is not installed in this application directory"
                .into(),
        );
    }
    Ok(paths)
}

pub fn managed_share_controls_available() -> bool {
    managed_share_paths().is_ok()
}

/// Avoid ever editing the local managed deployment for a remote or otherwise
/// configured slskd service.
pub fn is_managed_slskd_connection(base_url: &str, downloads_path: &str) -> bool {
    let Ok(url) = url::Url::parse(base_url.trim()) else {
        return false;
    };
    if url.scheme() != "http"
        || !matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "::1"))
        || url.port().unwrap_or(80) != 5030
        || !matches!(url.path(), "" | "/")
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return false;
    }
    let Ok(paths) = managed_share_paths() else {
        return false;
    };
    let Ok(expected) = fs::canonicalize(paths.root.join("data/downloads")) else {
        return false;
    };
    let Ok(actual) = fs::canonicalize(downloads_path) else {
        return false;
    };
    actual == expected
}

pub fn list_managed_share_folders() -> Result<Vec<ManagedShareFolder>, String> {
    let _guard = MANAGED_SHARE_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .map_err(|_| "Managed slskd share settings lock poisoned")?;
    let paths = managed_share_paths()?;
    let config = fs::read_to_string(&paths.config)
        .map_err(|e| format!("Cannot read managed slskd share settings: {e}"))?;
    let compose = fs::read_to_string(&paths.compose)
        .map_err(|e| format!("Cannot read managed slskd deployment: {e}"))?;
    managed_shares_from_text(&config, &compose)
}

/// Add one explicitly selected host directory to this repository's managed
/// slskd instance. It is mounted read-only and remains opt-in.
pub fn add_managed_share_folder(directory_path: &str) -> Result<Vec<ManagedShareFolder>, String> {
    let _guard = MANAGED_SHARE_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .map_err(|_| "Managed slskd share settings lock poisoned")?;
    let paths = managed_share_paths()?;
    let selected = Path::new(directory_path.trim());
    if !selected.is_absolute() {
        return Err("Choose an absolute folder path to share".into());
    }
    let canonical =
        fs::canonicalize(selected).map_err(|e| format!("Cannot access selected folder: {e}"))?;
    if !canonical.is_dir() || canonical.parent().is_none() {
        return Err(
            "The selected path must be a directory; filesystem roots cannot be shared".into(),
        );
    }
    validate_managed_share_path(&canonical, &paths)?;
    let directory_path = canonical
        .to_str()
        .ok_or("Selected folder path is not valid Unicode")?
        .to_owned();
    let id = managed_share_id(&canonical);
    let old_config = fs::read_to_string(&paths.config)
        .map_err(|e| format!("Cannot read managed slskd share settings: {e}"))?;
    let old_compose = fs::read_to_string(&paths.compose)
        .map_err(|e| format!("Cannot read managed slskd deployment: {e}"))?;
    let mut current = managed_shares_from_text(&old_config, &old_compose)?;
    if current.iter().any(|share| share.id == id) {
        return Ok(current);
    }
    let alias = next_share_alias(&current, &old_config)?;
    let (new_config, new_compose) =
        add_share_texts(&old_config, &old_compose, &id, &alias, &directory_path)?;
    apply_managed_share_texts(&paths, &old_config, &old_compose, &new_config, &new_compose)?;
    current.push(ManagedShareFolder {
        id,
        alias,
        directory_path,
    });
    Ok(current)
}

/// Remove only a share created by Burrata from the managed configuration.
/// The original host directory and its contents are never modified.
pub fn remove_managed_share_folder(share_id: &str) -> Result<Vec<ManagedShareFolder>, String> {
    if share_id.len() != 16 || !share_id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("Invalid managed share ID".into());
    }
    let _guard = MANAGED_SHARE_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .map_err(|_| "Managed slskd share settings lock poisoned")?;
    let paths = managed_share_paths()?;
    let old_config = fs::read_to_string(&paths.config)
        .map_err(|e| format!("Cannot read managed slskd share settings: {e}"))?;
    let old_compose = fs::read_to_string(&paths.compose)
        .map_err(|e| format!("Cannot read managed slskd deployment: {e}"))?;
    let current = managed_shares_from_text(&old_config, &old_compose)?;
    if !current.iter().any(|share| share.id == share_id) {
        return Err("Managed share was not found".into());
    }
    let (new_config, new_compose) = remove_share_texts(&old_config, &old_compose, share_id)?;
    apply_managed_share_texts(&paths, &old_config, &old_compose, &new_config, &new_compose)?;
    managed_shares_from_text(&new_config, &new_compose)
}

fn managed_share_id(path: &Path) -> String {
    let digest = Sha256::digest(path.to_string_lossy().as_bytes());
    digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn validate_managed_share_path(canonical: &Path, paths: &ManagedSharePaths) -> Result<(), String> {
    let managed_data = fs::canonicalize(paths.root.join("data"))
        .map_err(|e| format!("Cannot validate managed slskd data directory: {e}"))?;
    let downloads = fs::canonicalize(paths.root.join("data/downloads"))
        .map_err(|e| format!("Cannot validate managed slskd downloads directory: {e}"))?;
    if managed_data.starts_with(canonical) {
        return Err("The selected folder contains the managed slskd configuration or credentials and cannot be shared".into());
    }
    if canonical.starts_with(&managed_data) && !canonical.starts_with(&downloads) {
        return Err("Only the explicitly selected slskd downloads folder may be shared from its private data directory".into());
    }
    Ok(())
}

fn next_share_alias(shares: &[ManagedShareFolder], config: &str) -> Result<String, String> {
    let configured = configured_share_aliases(config)?;
    let mut suffix = 1;
    loop {
        let alias = format!("Shared {suffix}");
        if !shares
            .iter()
            .any(|share| share.alias.eq_ignore_ascii_case(&alias))
            && !configured
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&alias))
        {
            return Ok(alias);
        }
        suffix += 1;
    }
}

fn configured_share_aliases(config: &str) -> Result<Vec<String>, String> {
    let (lines, directories_at, list_end) = share_directory_lines(config)?;
    let mut aliases = Vec::new();
    for line in &lines[directories_at + 1..list_end] {
        let Some(raw) = line.trim().strip_prefix("- ") else {
            continue;
        };
        let value = unquote_yaml_scalar(raw);
        let value = value.trim_start_matches(['!', '-']);
        let alias = if let Some((alias, _)) = value.split_once(']') {
            alias.trim_start_matches('[').to_owned()
        } else {
            value
                .rsplit(['/', '\\'])
                .find(|component| !component.is_empty())
                .unwrap_or(value)
                .to_owned()
        };
        if !alias.is_empty() {
            aliases.push(alias);
        }
    }
    Ok(aliases)
}

fn yaml_scalar(value: &str) -> Result<String, String> {
    if value.chars().any(char::is_control) {
        return Err("Folder path contains unsupported control characters".into());
    }
    serde_json::to_string(value).map_err(|e| format!("Cannot encode folder path: {e}"))
}

fn unquote_yaml_scalar(value: &str) -> String {
    let value = value.trim();
    if let Ok(value) = serde_json::from_str::<String>(value) {
        return value;
    }
    if value.starts_with('\'') && value.ends_with('\'') && value.len() >= 2 {
        return value[1..value.len() - 1].replace("''", "'");
    }
    value.to_owned()
}

fn share_directory_lines(text: &str) -> Result<(Vec<String>, usize, usize), String> {
    let lines = text.lines().map(str::to_owned).collect::<Vec<_>>();
    let shares_at = lines
        .iter()
        .position(|line| line == "shares:")
        .ok_or("Managed slskd YAML has no top-level shares section")?;
    let section_end = (shares_at + 1..lines.len())
        .find(|index| {
            let line = lines[*index].as_str();
            !line.trim().is_empty() && !line.starts_with(' ') && !line.starts_with('#')
        })
        .unwrap_or(lines.len());
    let directories_at = (shares_at + 1..section_end)
        .find(|index| lines[*index] == "  directories:" || lines[*index] == "  directories: []")
        .ok_or("Managed slskd YAML has no shares.directories list")?;
    let list_start = directories_at + 1;
    let list_end = (list_start..section_end)
        .find(|index| {
            let line = lines[*index].as_str();
            !line.trim().is_empty() && !line.starts_with("    ") && !line.starts_with("  #")
        })
        .unwrap_or(section_end);
    Ok((lines, directories_at, list_end))
}

fn managed_shares_from_text(
    config: &str,
    compose: &str,
) -> Result<Vec<ManagedShareFolder>, String> {
    let (lines, directories_at, list_end) = share_directory_lines(config)?;
    let mut entries = Vec::new();
    for line in &lines[directories_at + 1..list_end] {
        let Some(raw) = line.trim().strip_prefix("- ") else {
            continue;
        };
        let value = unquote_yaml_scalar(raw);
        let Some(path) = value.split_once("]/burrata-shares/") else {
            continue;
        };
        let (alias, id) = (path.0.trim_start_matches('['), path.1);
        let id = id.trim_matches('/');
        if id.len() != 16 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            continue;
        }
        let directory_path = compose_mount_source(compose, id).unwrap_or_default();
        entries.push(ManagedShareFolder {
            id: id.into(),
            alias: alias.into(),
            directory_path,
        });
    }
    Ok(entries)
}

fn add_share_texts(
    config: &str,
    compose: &str,
    id: &str,
    alias: &str,
    directory_path: &str,
) -> Result<(String, String), String> {
    let mut config_lines = config.lines().map(str::to_owned).collect::<Vec<_>>();
    let (config_lines_found, directories_at, list_end) = share_directory_lines(config)?;
    let _ = config_lines_found;
    if config_lines[directories_at].trim_end().ends_with("[]") {
        config_lines[directories_at] = "  directories:".into();
    }
    let entry = format!(
        "    - {}",
        yaml_scalar(&format!("[{alias}]/burrata-shares/{id}"))?
    );
    config_lines.insert(list_end, entry);
    let mut new_config = config_lines.join("\n");
    if config.ends_with('\n') {
        new_config.push('\n');
    }

    let encoded_path = yaml_scalar(directory_path)?;
    let mut compose_lines = compose.lines().map(str::to_owned).collect::<Vec<_>>();
    let service_at = compose_lines
        .iter()
        .position(|line| line == "  slskd:")
        .ok_or("Managed slskd Compose service is missing")?;
    let service_end = (service_at + 1..compose_lines.len())
        .find(|index| {
            compose_lines[*index].starts_with("  ")
                && !compose_lines[*index].starts_with("    ")
                && !compose_lines[*index].trim().is_empty()
        })
        .unwrap_or(compose_lines.len());
    if !compose_lines[service_at..service_end]
        .iter()
        .any(|line| line.trim() == "container_name: burrata-slskd")
    {
        return Err("Compose service is not the managed burrata-slskd instance".into());
    }
    let volumes_at = (service_at + 1..service_end)
        .find(|index| compose_lines[*index].trim() == "volumes:")
        .ok_or("Managed slskd Compose file has no volume list for the service")?;
    let data_mount = (volumes_at + 1..service_end)
        .find(|index| compose_lines[*index].trim() == "- ./data:/app")
        .ok_or("Managed slskd Compose file no longer has its expected /app data mount")?;
    if data_mount < volumes_at {
        return Err("Managed slskd Compose file has no volume list for the service".into());
    }
    compose_lines.splice(
        data_mount + 1..data_mount + 1,
        [
            "      - type: bind".to_owned(),
            format!("        source: {encoded_path}"),
            format!("        target: /burrata-shares/{id}"),
            "        read_only: true".to_owned(),
        ],
    );
    let mut new_compose = compose_lines.join("\n");
    if compose.ends_with('\n') {
        new_compose.push('\n');
    }
    Ok((new_config, new_compose))
}

fn remove_share_texts(config: &str, compose: &str, id: &str) -> Result<(String, String), String> {
    let mut config_lines = config.lines().map(str::to_owned).collect::<Vec<_>>();
    let (lines, directories_at, list_end) = share_directory_lines(config)?;
    let marker = format!("/burrata-shares/{id}");
    let matching = (directories_at + 1..list_end)
        .find(|index| {
            unquote_yaml_scalar(lines[*index].trim().strip_prefix("- ").unwrap_or(""))
                .ends_with(&marker)
        })
        .ok_or("Managed share entry is missing from slskd configuration")?;
    config_lines.remove(matching);
    let mut new_config = config_lines.join("\n");
    if config.ends_with('\n') {
        new_config.push('\n');
    }

    let mut compose_lines = compose.lines().map(str::to_owned).collect::<Vec<_>>();
    let target = format!("target: /burrata-shares/{id}");
    let target_at = compose_lines
        .iter()
        .position(|line| line.trim() == target)
        .ok_or("Managed read-only folder mount is missing from Compose configuration")?;
    let block_start = (0..target_at)
        .rev()
        .find(|index| compose_lines[*index].trim() == "- type: bind")
        .ok_or("Managed folder mount has an unexpected Compose format")?;
    let block_end = (target_at + 1..compose_lines.len())
        .find(|index| {
            let line = compose_lines[*index].as_str();
            !line.starts_with("        ") && !line.trim().is_empty()
        })
        .unwrap_or(compose_lines.len());
    if block_end - block_start != 4 || compose_lines[block_end - 1].trim() != "read_only: true" {
        return Err(
            "Managed folder mount has an unexpected Compose shape; refusing to edit it".into(),
        );
    }
    compose_lines.drain(block_start..block_end);
    let mut new_compose = compose_lines.join("\n");
    if compose.ends_with('\n') {
        new_compose.push('\n');
    }
    Ok((new_config, new_compose))
}

fn compose_mount_source(compose: &str, id: &str) -> Option<String> {
    let lines = compose.lines().collect::<Vec<_>>();
    let target = format!("target: /burrata-shares/{id}");
    let target_at = lines.iter().position(|line| line.trim() == target)?;
    let source = lines[..target_at]
        .iter()
        .rev()
        .find_map(|line| line.trim().strip_prefix("source: "))?;
    Some(unquote_yaml_scalar(source))
}

pub fn apply_managed_share_texts(
    paths: &ManagedSharePaths,
    old_config: &str,
    old_compose: &str,
    new_config: &str,
    new_compose: &str,
) -> Result<(), String> {
    apply_managed_share_texts_with(
        paths,
        old_config,
        old_compose,
        new_config,
        new_compose,
        || run_managed_compose(paths),
    )
}

fn apply_managed_share_texts_with<F>(
    paths: &ManagedSharePaths,
    old_config: &str,
    old_compose: &str,
    new_config: &str,
    new_compose: &str,
    mut apply_service: F,
) -> Result<(), String>
where
    F: FnMut() -> Result<(), String>,
{
    write_managed_file(&paths.compose, new_compose)?;
    if let Err(error) = write_managed_file(&paths.config, new_config) {
        return Err(match restore_managed_file(&paths.compose, old_compose) {
            Ok(()) => error,
            Err(_) => format!("{error}; restoring the previous Compose file also failed; inspect the private settings backup before restarting the service"),
        });
    }
    match apply_service() {
        Ok(()) => Ok(()),
        Err(error) => {
            let compose_restored = restore_managed_file(&paths.compose, old_compose).is_ok();
            let config_restored = restore_managed_file(&paths.config, old_config).is_ok();
            if !compose_restored || !config_restored {
                return Err(format!(
                    "{error}; restoring the previous settings files failed; the service was not restarted again. Inspect the private settings backups before retrying"
                ));
            }
            if apply_service().is_ok() {
                Err(format!(
                    "{error}; the prior settings and running service were restored"
                ))
            } else {
                Err(format!(
                    "{error}; the files were restored, but Docker Compose could not reapply the previous service configuration"
                ))
            }
        }
    }
}

fn run_managed_compose(paths: &ManagedSharePaths) -> Result<(), String> {
    use std::process::Stdio;
    let mut child = Command::new("docker")
        .args(["compose", "-f"])
        .arg(&paths.compose)
        .args(["up", "-d", "--force-recreate", "slskd"])
        .current_dir(&paths.root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Docker Compose could not be started".to_string())?;
    let deadline = std::time::Instant::now() + Duration::from_secs(120);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                return Err(format!(
                    "Docker Compose could not apply the managed slskd change (exit {})",
                    status.code().unwrap_or(-1)
                ));
            }
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(
                    "Docker Compose timed out while applying the managed slskd change".into(),
                );
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Could not check the managed slskd service restart".into());
            }
        }
    }
}

fn write_managed_file(path: &Path, content: &str) -> Result<(), String> {
    let backup = path.with_extension("burrata-backup");
    fs::copy(path, &backup)
        .map_err(|e| format!("Cannot create private backup for managed settings: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&backup, fs::Permissions::from_mode(0o600))
            .map_err(|e| e.to_string())?;
    }
    let temporary = path.with_extension(format!("burrata-tmp-{}", Uuid::new_v4()));
    let permissions = fs::metadata(path)
        .map_err(|e| format!("Cannot inspect managed settings permissions: {e}"))?
        .permissions();
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(|e| format!("Cannot write managed settings safely: {e}"))?;
        file.set_permissions(permissions)
            .map_err(|e| format!("Cannot preserve managed settings permissions: {e}"))?;
        file.write_all(content.as_bytes())
            .and_then(|_| file.sync_all())
            .map_err(|e| format!("Cannot flush managed settings: {e}"))?;
        fs::rename(&temporary, path)
            .map_err(|e| format!("Cannot atomically update managed settings: {e}"))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn restore_managed_file(path: &Path, content: &str) -> Result<(), String> {
    let temporary = path.with_extension(format!("burrata-restore-{}", Uuid::new_v4()));
    let permissions = fs::metadata(path).map_err(|e| e.to_string())?.permissions();
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(|e| e.to_string())?;
        file.set_permissions(permissions)
            .map_err(|e| e.to_string())?;
        file.write_all(content.as_bytes())
            .and_then(|_| file.sync_all())
            .map_err(|e| e.to_string())?;
        fs::rename(&temporary, path).map_err(|e| e.to_string())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Where slskd puts finished files, given the folder Burrata is configured with
/// and slskd's reported `directories.downloads`. The configured folder is used
/// as is, unless slskd's completed folder is named differently (for example
/// `complete`) and exists as a real directory inside it.
pub(crate) fn completed_root(downloads: &Path, reported: Option<&str>) -> PathBuf {
    let reported = reported.map(|r| r.replace('\\', "/"));
    let name = reported.as_deref().and_then(|r| {
        Path::new(r.trim_end_matches('/'))
            .file_name()
            .map(|n| n.to_owned())
    });
    if let Some(name) = name {
        if downloads.file_name() != Some(name.as_os_str()) {
            let nested = downloads.join(&name);
            if nested.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                return nested;
            }
        }
    }
    downloads.to_owned()
}

fn validate_guid(id: &str) -> Result<(), String> {
    Uuid::parse_str(id)
        .map(|_| ())
        .map_err(|_| "Invalid slskd operation ID".into())
}

pub async fn wait_for_batch_file(
    client: &SlskdClient,
    batch_id: &str,
    username: &str,
    source: &crate::models::CandidateSource,
    downloads_root: &std::path::Path,
    staging: &std::path::Path,
    cancel: &mut tokio::sync::watch::Receiver<bool>,
    progress: impl FnMut(f64, Option<String>, &str, &crate::models::SoulseekProgress),
) -> Result<std::path::PathBuf, String> {
    let never = std::sync::atomic::AtomicBool::new(false);
    wait_for_batch_file_stoppable(
        client,
        batch_id,
        username,
        source,
        downloads_root,
        staging,
        cancel,
        &never,
        progress,
    )
    .await
    .map(|transfer| transfer.path)
}

/// Like [`wait_for_batch_file`]. `host_stopping` marks a cancel signal that
/// comes from the host shutting down rather than from the user: the transfer
/// is then left in slskd (keeping its queue position) instead of removed.
pub struct VerifiedTransfer {
    pub path: PathBuf,
    pub hash: String,
    file: std::fs::File,
    held_seal: Option<safe_copy::Seal>,
    receipt: TransferReceipt,
}

impl VerifiedTransfer {
    pub fn process(mut self, target: &Path, store: Option<&crate::Store>) -> Result<(), String> {
        if safe_copy::seal(&self.path).ok() != self.held_seal
            || safe_copy::digest(&self.path)? != self.hash
            || !safe_copy::publish_checked(&mut self.file, target, &self.hash, |owner| {
                if let Some(store) = store {
                    let ticket = safe_copy::Retirement::new(
                        target,
                        &self.hash,
                        owner.ok_or("Missing processing identity")?,
                    );
                    store.register_scratch(&self.receipt.batch, &ticket)?;
                }
                Ok(())
            })?
        {
            return Err("Processing transfer changed or target occupied".into());
        }
        Ok(())
    }
    pub fn bind(&self, store: &crate::Store, job: &str, root: &Path) -> Result<(), String> {
        let record = &self.receipt;
        let (Some(remote), Some(expected), Some(transfer)) =
            (&record.original, &record.owner, &record.transfer)
        else {
            return Ok(());
        };
        if !remote.starts_with(root.join(&record.batch))
            || safe_copy::seal(remote).as_ref() != Ok(expected)
            || safe_copy::seal(&self.path).ok() != self.held_seal
        {
            return Err("Transfer changed before processing".into());
        }
        // A matching digest does not authorize removing another occupant
        // of the recovery path. Only the inode checkpointed before link does.
        let held = self.held_seal.as_ref().ok_or("Missing recovery identity")?;
        let (proof, _, digest) = recovery_proof(&self.path, held, &record.hash)?;
        if safe_copy::regular(&proof)?.is_none() || safe_copy::digest(&proof)? != digest {
            return Err("Unverified recovery copy retained for review".into());
        }
        let original = safe_copy::Retirement::new(remote, &record.hash, expected.clone());
        let recovery = safe_copy::Retirement::new(
            &self.path,
            &record.hash,
            self.held_seal
                .clone()
                .ok_or("Cannot verify recovery ownership")?,
        );
        let evidence =
            serde_json::to_string(&(transfer, original, recovery)).map_err(|e| e.to_string())?;
        store.bind_transfer(job, &record.batch, &evidence)
    }
}

fn validate_completed(
    batch: &Value,
    id: Option<&str>,
    peer: &str,
    filename: &str,
    size: u64,
) -> Result<String, String> {
    let [transfer] = batch_transfers(batch) else {
        return Err("Ambiguous completed transfer".into());
    };
    let actual = transfer["id"].as_str().ok_or("Missing transfer identity")?;
    validate_guid(actual)?;
    let name = transfer
        .get("filename")
        .or_else(|| transfer.get("fileName"))
        .and_then(Value::as_str);
    let user = transfer
        .get("username")
        .or_else(|| transfer.get("userName"))
        .and_then(Value::as_str);
    if id.is_some_and(|expected| expected != actual)
        || user != Some(peer)
        || name != Some(filename)
        || transfer["size"].as_u64() != Some(size)
        || transfer["bytesTransferred"]
            .as_u64()
            .is_some_and(|n| n != size)
    {
        return Err(
            "Completed transfer conflicts with submission. Review the retained batch.".into(),
        );
    }
    Ok(actual.into())
}

pub async fn wait_for_batch_file_stoppable(
    client: &SlskdClient,
    batch_id: &str,
    username: &str,
    source: &crate::models::CandidateSource,
    downloads_root: &std::path::Path,
    staging: &std::path::Path,
    cancel: &mut tokio::sync::watch::Receiver<bool>,
    host_stopping: &std::sync::atomic::AtomicBool,
    mut progress: impl FnMut(f64, Option<String>, &str, &crate::models::SoulseekProgress),
) -> Result<VerifiedTransfer, String> {
    use crate::models::CandidateSource::Soulseek;
    use tokio::time::Instant;

    let (filename, expected_size) = match source {
        Soulseek {
            filename,
            size_bytes,
            ..
        } => (filename, *size_bytes),
    };
    validate_remote_path(filename)?;
    validate_guid(batch_id)?;
    let Soulseek {
        username: peer,
        batch_id: recorded,
        ..
    } = source;
    if username != peer || recorded.as_deref().is_some_and(|id| id != batch_id) {
        return Err("Soulseek batch identity changed".into());
    }
    let root = &client.batch_parent(downloads_root).await?;
    let Soulseek {
        transfer_id: requested,
        ..
    } = source;
    if !*cancel.borrow() {
        if let Some(path) = recover_transfer(
            root,
            staging,
            batch_id,
            username,
            filename,
            expected_size,
            None,
        )
        .await?
        {
            if *cancel.borrow() {
                return Err("Cancelled".into());
            }
            if requested.is_some() && requested != &path.receipt.transfer {
                return Err("Receipt transfer identity changed".into());
            }
            progress(
                90.0,
                path.receipt.transfer.clone(),
                "downloading",
                &Default::default(),
            );
            return Ok(path);
        }
    }
    let mut deadline = Instant::now() + Duration::from_secs(60 * 60);
    let mut last_percent = -1.0;
    let mut transfer_id = match source {
        Soulseek { transfer_id, .. } => transfer_id.clone(),
    };
    let mut enqueued = transfer_id.is_some()
        || locate_completed_source(root, batch_id, filename, expected_size)
            .await?
            .is_some();
    let mut request_deadline = Instant::now() + Duration::from_secs(120);
    let mut next_queue_check = Instant::now();
    let mut details = crate::models::SoulseekProgress::default();
    let mut last_byte_progress = Instant::now();
    let mut last_bytes = 0;
    loop {
        if *cancel.borrow() {
            if let Some(id) = transfer_id.as_deref() {
                if !host_stopping.load(std::sync::atomic::Ordering::SeqCst) {
                    let _ = client.cancel_download(username, id).await;
                }
            }
            return Err("Cancelled".into());
        }
        if !enqueued {
            if Instant::now() >= request_deadline {
                return Err("slskd could not establish a transfer batch within two minutes".into());
            }
            // Retrying an already submitted job is idempotent: reuse its job ID
            // as the batch ID, then reconcile the extant batch on conflict.
            match client
                .enqueue_download(
                    batch_id,
                    match source {
                        Soulseek { search_id, .. } => search_id.as_deref(),
                    },
                    username,
                    filename,
                    expected_size,
                )
                .await
            {
                Ok(response) => {
                    validate_enqueue_response(&response)?;
                    if batch_transfers(&response).len() != 1 {
                        return Err("Ambiguous submitted batch".into());
                    }
                    transfer_id = extract_transfer_id(&response);
                    validate_guid(transfer_id.as_deref().ok_or("Transfer identity missing")?)?;
                    enqueued = true;
                    progress(0.0, transfer_id.clone(), "queued", &details);
                }
                Err(error) if error.contains("HTTP 409") => enqueued = true,
                Err(error) if error.contains("HTTP 429") => {
                    tokio::time::sleep(Duration::from_millis(600)).await;
                    continue;
                }
                Err(error) => return Err(error),
            }
            if *cancel.borrow() {
                if let Some(id) = transfer_id.as_deref() {
                    if !host_stopping.load(std::sync::atomic::Ordering::SeqCst) {
                        let _ = client.cancel_download(username, id).await;
                    }
                }
                return Err("Cancelled".into());
            }
        }
        let batch = match client.download_batch(batch_id).await {
            Ok(batch) => batch,
            Err(error) if error.contains("HTTP 404") => {
                if locate_completed_source(root, batch_id, filename, expected_size)
                    .await?
                    .is_some()
                {
                    return Err(format!("Unconfirmed local batch {batch_id} retained for review after remote removal. Inspect the batch in the configured downloads folder."));
                }
                enqueued = false;
                transfer_id = None;
                tokio::time::sleep(Duration::from_millis(700)).await;
                continue;
            }
            Err(error) => return Err(error),
        };
        let transfers = batch
            .pointer("/batch/transfers")
            .or_else(|| batch.get("transfers"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let (complete, failed, percent, mut state) = summarize_transfers(&transfers);
        if *cancel.borrow() {
            // A completed response is no longer outstanding work. Do not
            // request removal or touch the batch even on explicit cancel.
            if complete {
                return Err("Cancelled".into());
            }
            continue;
        }
        if transfers.is_empty() {
            if let Some(error) = enqueue_failure(&batch) {
                return Err(error);
            }
            if Instant::now() >= request_deadline {
                return Err("slskd returned an empty batch; no file was queued".into());
            }
        } else {
            request_deadline = Instant::now() + Duration::from_secs(120);
        }
        // A remote queue is healthy waiting, not a stalled download. Also keep
        // monitoring slow transfers as long as bytes continue arriving.
        if state == "waiting_for_peer" || state == "queued" || percent > last_percent {
            deadline = Instant::now() + Duration::from_secs(60 * 60);
        }
        last_percent = percent;
        if complete {
            validate_completed(
                &batch,
                transfer_id.as_deref(),
                username,
                filename,
                expected_size,
            )?;
        }
        if !transfers.is_empty() {
            let observed = extract_transfer_id(&batch).ok_or("Missing transfer identity")?;
            validate_guid(&observed)?;
            if transfers.len() != 1 || transfer_id.as_ref().is_some_and(|id| id != &observed) {
                return Err("Transfer identity changed; retained for review".into());
            }
            // A conflict or a GET alone cannot grant permission to DELETE
            // another peer's transfer.
            if transfer_id.is_none() {
                let mut identity = batch.clone();
                if !complete {
                    // Bytes transferred is progress, not the submitted size.
                    let item = if identity.get("batch").is_some() {
                        &mut identity["batch"]["transfers"][0]
                    } else {
                        &mut identity["transfers"][0]
                    };
                    if let Some(item) = item.as_object_mut() {
                        item.remove("bytesTransferred");
                    }
                }
                validate_completed(&identity, None, username, filename, expected_size)?;
                transfer_id = Some(observed);
            }
        }
        update_transfer_details(&mut details, &transfers);
        if details.bytes_received > last_bytes {
            last_byte_progress = Instant::now();
            details.last_progress_at = Some(chrono::Utc::now().to_rfc3339());
        }
        last_bytes = details.bytes_received;
        state = transfer_phase(&state, last_byte_progress.elapsed()).into();
        if state == "waiting_for_peer" && !failed && Instant::now() >= next_queue_check {
            next_queue_check = Instant::now() + Duration::from_secs(300);
            if let Some(id) = transfer_id.as_deref() {
                let result = tokio::select! {
                    result = tokio::time::timeout(Duration::from_secs(5), client.queue_position(username, id)) => result,
                    _ = cancel.changed() => { continue; },
                };
                details.queue_checked_at = Some(chrono::Utc::now().to_rfc3339());
                match result {
                    Ok(Ok(position)) => {
                        details.queue_position = Some(position);
                        details.queue_error = None;
                    }
                    _ => {
                        details.queue_error = Some("Peer did not answer the queue check".into());
                    }
                }
            }
        }
        progress(
            percent.clamp(0.0, 90.0),
            transfer_id.clone(),
            &state,
            &details,
        );
        if failed {
            return Err(transfer_failure(&transfers));
        }
        if complete {
            if *cancel.borrow() {
                return Err("Cancelled".into());
            }
            let result = recover_transfer(
                root,
                staging,
                batch_id,
                username,
                filename,
                expected_size,
                transfer_id.as_deref(),
            )
            .await?;
            if *cancel.borrow() {
                return Err("Cancelled".into());
            }
            return result
                .ok_or_else(|| "slskd completed the transfer but its file is missing".into());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "Timed out waiting for slskd transfer ({state}); the queued transfer remains in slskd. Choose another peer or cancel it in slskd."
            ));
        }
        let poll_interval =
            if state == "waiting_for_peer" || state == "queued" || state == "stalled" {
                Duration::from_secs(5)
            } else {
                Duration::from_millis(700)
            };
        tokio::select! {
            _ = tokio::time::sleep(poll_interval) => {},
            changed = cancel.changed() => {
                if changed.is_ok() && *cancel.borrow() {
                    if let Some(id) = transfer_id.as_deref() {
                        if !host_stopping.load(std::sync::atomic::Ordering::SeqCst) {
                            let _ = client.cancel_download(username, id).await;
                        }
                    }
                    return Err("Cancelled".into());
                }
            }
        }
    }
}

/// The completed file and its batch folder. `Ok(None)` when the batch folder
/// or the file is simply not there (moved earlier); any other problem, such as
/// a batch folder outside the downloads root, is an error.
async fn locate_completed_source(
    root: &Path,
    batch_id: &str,
    filename: &str,
    expected_size: u64,
) -> Result<Option<(PathBuf, PathBuf)>, String> {
    // The mount was validated by local_root. The optional prefix may
    // first appear when slskd finishes a transfer.
    if !root
        .try_exists()
        .map_err(|_| "Cannot inspect slskd downloads folder")?
    {
        return Ok(None);
    }
    safe_copy::directory(root, false)?;
    if batch_id.is_empty()
        || !batch_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err("Invalid batch name".into());
    }
    let batch_root = root.join(batch_id);
    match tokio::fs::symlink_metadata(&batch_root).await {
        Ok(m) if m.is_dir() => {}
        Ok(_) => {
            return Err("slskd batch directory is linked or outside the downloads folder".into())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("Cannot inspect slskd batch: {}", e.kind())),
    }
    Ok(find_completed_file(&batch_root, filename, expected_size)
        .await?
        .map(|source| (source, batch_root)))
}

#[derive(Serialize, Deserialize, PartialEq, Debug)]
struct TransferReceipt {
    #[serde(default)]
    transfer: Option<String>,
    #[serde(default)]
    original: Option<PathBuf>,
    #[serde(default)]
    owner: Option<safe_copy::Seal>,
    batch: String,
    peer: String,
    filename: String,
    size: u64,
    hash: String,
}

fn read_record(path: &Path) -> Result<Option<TransferReceipt>, String> {
    if safe_copy::regular(path)?.is_none() {
        return Ok(None);
    }
    let bytes = fs::read(path).map_err(|_| "Cannot read transfer receipt")?;
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| "Invalid transfer receipt".into())
}

fn publish_record(path: &Path, record: &TransferReceipt) -> Result<(), String> {
    let bytes = serde_json::to_vec(record).map_err(|e| e.to_string())?;
    let digest = format!("{:x}", Sha256::digest(&bytes));
    if !safe_copy::publish(&bytes[..], path, &digest)?
        && read_record(path)?.as_ref() != Some(record)
    {
        return Err("Conflicting transfer receipt".into());
    }
    Ok(())
}

/// This directory is never used for processing, verification, or fallback.
/// It survives a missing remote batch, failed recognition and user cancel.
pub(crate) fn transfer_root(music: &str) -> PathBuf {
    Path::new(music).join(".burrata-staging/transfers")
}

pub(crate) async fn recover_before_retry(
    root: &Path,
    music: &str,
    source: &crate::models::CandidateSource,
) -> Result<bool, String> {
    let crate::models::CandidateSource::Soulseek {
        batch_id,
        username,
        filename,
        size_bytes,
        ..
    } = source;
    let Some(id) = batch_id else { return Ok(false) };
    validate_guid(id)?;
    validate_remote_path(filename)?;
    let recovered = recover_transfer(
        root,
        &transfer_root(music),
        id,
        username,
        filename,
        *size_bytes,
        None,
    )
    .await?
    .is_some();
    Ok(recovered
        || locate_completed_source(root, id, filename, *size_bytes)
            .await?
            .is_some())
}

fn recovery_proof(
    staged: &Path,
    seal: &safe_copy::Seal,
    hash: &str,
) -> Result<(PathBuf, Vec<u8>, String), String> {
    let bytes = serde_json::to_vec(&(seal, hash)).map_err(|_| "Invalid recovery identity")?;
    let digest = format!("{:x}", Sha256::digest(&bytes));
    Ok((
        staged.with_file_name(format!("copy-{digest}.json")),
        bytes,
        digest,
    ))
}

/// No destructive take. A durable intent can finish either side of the
/// publication boundary even when the remote command has been forgotten.
async fn recover_transfer(
    root: &Path,
    staging: &Path,
    batch: &str,
    peer: &str,
    filename: &str,
    size: u64,
    completed: Option<&str>,
) -> Result<Option<VerifiedTransfer>, String> {
    let source = locate_completed_source(root, batch, filename, size)
        .await?
        .map(|p| p.0);
    let dir = staging.join(batch);
    let extension = audio_extension(filename)?.to_ascii_lowercase();
    let expected = TransferReceipt {
        transfer: completed.map(str::to_owned),
        original: source.clone(),
        owner: source.as_deref().and_then(|p| safe_copy::seal(p).ok()),
        batch: batch.into(),
        peer: peer.into(),
        filename: filename.into(),
        size,
        hash: String::new(),
    };
    tokio::task::spawn_blocking(move || {
        safe_copy::directory(&dir, true)?;
        let staged = dir.join(format!("source.{extension}"));
        let intent = dir.join("intent.json");
        let committed = dir.join("receipt.json");
        let prior = read_record(&intent)?;
        let receipt = read_record(&committed)?;
        let present = safe_copy::regular(&staged)?;
        let mut record = expected;
        if let Some(old) = prior {
            if record.transfer.is_some() && record.transfer != old.transfer {
                return Err("Transfer mismatch".into());
            }
            record.transfer = old.transfer.clone();
            record.owner = old.owner.clone();
            record.original = old.original.clone();
            record.hash = old.hash.clone();
            if record != old || receipt.as_ref().is_some_and(|r| r != &record) {
                return Err("Conflicting transfer identity".into());
            }
        } else {
            if receipt.is_some() || present.is_some() {
                return Err("Unclaimed staged transfer retained".into());
            }
            if record.transfer.is_none() {
                return Ok(None);
            }
            let Some(path) = &source else { return Ok(None) };
            record.hash = safe_copy::digest(path)?;
            publish_record(&intent, &record)?;
        }
        if let Some(path) = &source {
            if safe_copy::digest(path)? != record.hash {
                return Err("Batch and staged transfer disagree".into());
            }
        }
        if present.is_none() {
            let src = source
                .as_ref()
                .ok_or("Transfer intent has no remaining audio")?;
            let input = fs::File::open(src).map_err(|_| "Cannot open original transfer")?;
            if !safe_copy::publish_checked(input, &staged, &record.hash, |owner| {
                if let Some(owner) = owner {
                    let (path, bytes, digest) = recovery_proof(&staged, &owner, &record.hash)?;
                    if !safe_copy::publish(bytes.as_slice(), &path, &digest)?
                        && safe_copy::digest(&path)? != digest
                    {
                        return Err("Conflicting recovery identity".into());
                    }
                }
                Ok(())
            })? {
                return Err("Occupied recovery name".into());
            }
        }
        if safe_copy::regular(&staged)?.is_none_or(|m| m.len() != size)
            || safe_copy::digest(&staged)? != record.hash
        {
            return Err("Staged transfer changed".into());
        }
        if let Some(seal) = safe_copy::seal(&staged).ok() {
            let (path, _, digest) = recovery_proof(&staged, &seal, &record.hash)?;
            if record.owner.is_some()
                && (safe_copy::regular(&path)?.is_none() || safe_copy::digest(&path)? != digest)
            {
                return Err("Recovery identity changed. Review the retained transfer.".into());
            }
        }
        if receipt.is_none() {
            publish_record(&committed, &record)?
        }
        Ok(Some(VerifiedTransfer {
            file: fs::File::open(&staged).map_err(|_| "Could not hold transfer")?,
            held_seal: safe_copy::seal(&staged).ok(),
            path: staged,
            hash: record.hash.clone(),
            receipt: record,
        }))
    })
    .await
    .map_err(|_| "Transfer staging worker stopped")?
}

/// Called before announcing completion and again under the startup lease.
/// No automatic expiry. A disagreement is persisted and retried only against
/// the original proof, never against whatever now occupies a name.
pub async fn resume_purges(
    store: &crate::Store,
    settings: &crate::models::Settings,
    only: Option<&str>,
) -> Result<(), String> {
    let mut blocked = None;
    for (job, batch, evidence, survivor, mut step) in store.pending_purges(only)? {
        let result = purge_attempt(
            store,
            settings,
            only.is_none(),
            &job,
            &batch,
            &evidence,
            &survivor,
            &mut step,
        )
        .await;
        if let Err(error) = result {
            store.checkpoint_purge(&batch, step, Some(&error))?;
            blocked = Some(error);
        }
    }
    blocked.map_or(Ok(()), Err)
}

async fn purge_attempt(
    store: &crate::Store,
    settings: &crate::models::Settings,
    lock: bool,
    job: &str,
    batch: &str,
    evidence: &str,
    survivor: &str,
    step: &mut u32,
) -> Result<(), String> {
    let (transfer, original, recovery): (String, safe_copy::Retirement, safe_copy::Retirement) =
        serde_json::from_str(evidence).map_err(|_| "Invalid transfer evidence")?;
    let (asset, path, hash, seal): (String, String, String, safe_copy::Seal) =
        serde_json::from_str(survivor).map_err(|_| "Invalid survivor proof")?;
    let _lock = if lock {
        Some(crate::media::lock_asset_retag(&asset).await)
    } else {
        None
    };
    let target = Path::new(&path);
    let submission = store.transfer_submission(batch)?;
    let root = Path::new(submission["root"].as_str().ok_or("Missing transfer root")?);
    // Where slskd kept the batch: below the downloads folder (its completed
    // folder and download subfolder). Older receipts have no such record.
    let batch_parent = submission["batchParent"].as_str().map_or(root, Path::new);
    let music = Path::new(&settings.music_directory);
    if submission["job"] != job
        || !batch_parent.starts_with(root)
        || submission["batch"] != batch
        || submission["rootId"] != serde_json::json!(safe_copy::dir_id(root)?)
        || submission["music"] != serde_json::json!(music)
        || submission["musicId"] != serde_json::json!(safe_copy::dir_id(music)?)
        || !original.path.starts_with(batch_parent.join(batch))
        || store.get_json_preference("connections")?.is_some_and(|c| {
            c["slskd"]["downloadsPath"]
                .as_str()
                .is_some_and(|p| Path::new(p) != root)
        })
    {
        return Err("Download root changed; retained for review".into());
    }
    // A verified Move can transfer the lease to a managed location
    // on a different volume. Only the Move transaction writes its
    // new seal, asset revision and survivor together.
    let relocated = store.get_asset_by_id(&asset)?.is_some_and(|a| {
        a.track.provenance["fileRevision"].is_string()
            && a.track.provenance["publicationSeal"] == serde_json::json!(seal)
            && a.path == path
            && a.hash == hash
    });
    if (!target.starts_with(&settings.music_directory) && !relocated)
        || target.starts_with(Path::new(&settings.music_directory).join(".burrata-staging"))
        || !recovery
            .path
            .starts_with(transfer_root(&settings.music_directory).join(batch))
        || original.hash != recovery.hash
    {
        return Err("Download roots or receipt changed".into());
    }
    for ticket in [&original, &recovery].into_iter().skip(*step as usize) {
        let current = store.get_job(job)?;
        let registered_output = if current.output_profile == "mp3" {
            match current.output_path.as_deref() {
                Some(output) => store.get_asset_by_path(output)?.is_some_and(|a| {
                    a.track.provenance["derivedFromAssetId"] == asset
                        && a.track.provenance["exportJobId"] == job
                }),
                None => false,
            }
        } else {
            current.output_path.as_deref() == Some(path.as_str())
        };
        if !matches!(&current.candidate.source,Some(crate::models::CandidateSource::Soulseek{batch_id:Some(b),transfer_id:Some(t),username,filename,size_bytes,..})
                    if b==batch && t==&transfer && submission["peer"]==*username && submission["filename"]==*filename && submission["size"]==*size_bytes)
                    || current.state!="completed" || !registered_output ||
                    !store.get_asset_by_id(&asset)?.is_some_and(|a|a.path==path && a.hash==hash && a.track.provenance["publicationJobId"]==job)
                    || store.get_asset_by_path(ticket.path.to_str().ok_or("Invalid transfer name")?)?.is_some()
                    || store.list_jobs()?.iter().any(|j|j.id!=job && (j.output_path.as_deref()==ticket.path.to_str() ||
                        matches!(&j.candidate.source,Some(crate::models::CandidateSource::Soulseek{batch_id:Some(id),..}) if id==batch))){
                    return Err("Download registration or ownership changed".into())
                }
        safe_copy::durable(target, &hash)?;
        if safe_copy::seal(target)? != seal {
            return Err("Library file changed".into());
        }
        if ticket
            .path
            .try_exists()
            .map_err(|_| "Cannot inspect transfer")?
        {
            if safe_copy::digest(&ticket.path)? != ticket.hash {
                return Err("Transfer was edited".into());
            }
            if ticket.hash != hash {
                crate::media::same_audio(&ticket.path, target, settings).await?;
            }
        } else if ticket.hash != hash
            && ticket
                .quarantine()
                .join("claimed")
                .try_exists()
                .map_err(|_| "Cannot inspect claim")?
        {
            crate::media::same_audio(&ticket.quarantine().join("claimed"), target, settings)
                .await?;
        }
        // An async media probe cannot confer ownership after a
        // concurrent edit or replacement of either database row.
        if !store
            .get_asset_by_id(&asset)?
            .is_some_and(|a| a.path == path && a.hash == hash)
            || store.get_job(job)?.output_path != current.output_path
        {
            return Err("Download changed during verification".into());
        }
        if *step == 0 {
            safe_copy::durable(&recovery.path, &recovery.hash)?;
            if safe_copy::seal(&recovery.path)? != recovery.owner {
                return Err("Recovery file changed".into());
            }
        } else {
            for scratch in store.transfer_scratch(batch)? {
                let parent = scratch.path.parent().ok_or("Invalid attempt")?;
                if parent.parent() != Some(music.join(".burrata-staging").as_path())
                    || scratch.hash != recovery.hash
                    || scratch.path == recovery.path
                {
                    return Err("Unexpected attempt path".into());
                }
                if parent.try_exists().map_err(|_| "Cannot inspect attempt")? {
                    scratch.retire(target, &hash, &seal)?;
                    let _ = fs::remove_dir(parent);
                }
            }
        }
        ticket.retire(target, &hash, &seal)?;
        *step += 1;
        store.checkpoint_purge(batch, *step, None)?;
    }
    Ok(())
}

fn transfer_phase(state: &str, without_bytes: Duration) -> &str {
    if state == "downloading" && without_bytes >= Duration::from_secs(120) {
        "stalled"
    } else {
        state
    }
}

fn batch_transfers(batch: &Value) -> &[Value] {
    batch
        .pointer("/batch/transfers")
        .or_else(|| batch.get("transfers"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

fn batch_needs_new_attempt(batch: &Value) -> bool {
    let transfers = batch_transfers(batch);
    if transfers.is_empty() {
        return true;
    }
    let (_, failed, _, _) = summarize_transfers(transfers);
    failed
}

fn bounded_message(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_control())
        .take(300)
        .collect()
}

fn enqueue_failure(response: &Value) -> Option<String> {
    response
        .get("failures")
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())
        .map(|items| {
            format!(
                "slskd could not enqueue the file: {}",
                items
                    .iter()
                    .filter_map(|item| item.get("message").and_then(Value::as_str))
                    .take(3)
                    .map(bounded_message)
                    .collect::<Vec<_>>()
                    .join("; ")
            )
        })
}

fn validate_enqueue_response(response: &Value) -> Result<(), String> {
    if let Some(error) = enqueue_failure(response) {
        return Err(error);
    }
    if batch_transfers(response).is_empty() {
        return Err("slskd accepted the request but did not queue a file".into());
    }
    Ok(())
}

fn transfer_failure(transfers: &[Value]) -> String {
    let message = transfers
        .iter()
        .filter_map(|t| t.get("exception").and_then(Value::as_str))
        .find(|s| !s.is_empty());
    let state = transfers
        .iter()
        .filter_map(|t| t.get("state").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("; ");
    format!(
        "slskd transfer failed ({}): {}",
        bounded_message(&state),
        bounded_message(message.unwrap_or("Peer did not complete the transfer"))
    )
}

fn update_transfer_details(details: &mut crate::models::SoulseekProgress, transfers: &[Value]) {
    let Some(transfer) = transfers.first() else {
        return;
    };
    details.bytes_received = transfer
        .get("bytesTransferred")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    details.speed_bytes_per_second = transfer
        .get("averageSpeed")
        .and_then(Value::as_f64)
        .filter(|s| s.is_finite() && *s >= 0.0)
        .unwrap_or(0.0);
    details.attempts = transfer
        .get("attempts")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    details.next_attempt_at = transfer
        .get("nextAttemptAt")
        .and_then(Value::as_str)
        .map(str::to_owned);
    details.daemon_state = transfer
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .into();
    if let Some(position) = transfer.get("placeInQueue").and_then(Value::as_u64) {
        details.queue_position = Some(position);
    }
}

fn extract_transfer_id(batch: &Value) -> Option<String> {
    let transfers = batch
        .pointer("/batch/transfers")
        .or_else(|| batch.get("transfers"))?
        .as_array()?;
    transfers
        .first()?
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn summarize_transfers(transfers: &[Value]) -> (bool, bool, f64, String) {
    if transfers.is_empty() {
        return (false, false, 0.0, "queued".into());
    }
    let mut complete = true;
    let mut failed = false;
    let mut percent = 0.0;
    let mut states = Vec::new();
    for transfer in transfers {
        let state = transfer
            .get("state")
            .or_else(|| transfer.get("status"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !state.is_empty() && !states.contains(&state) {
            states.push(state.clone());
        }
        // "Completed" is a terminal category, not proof of successful receipt.
        // slskd also returns "Completed, TimedOut" and "Completed, Cancelled".
        let done = matches!(
            state.as_str(),
            "complete" | "completed" | "succeeded" | "finished"
        ) || state.split(',').any(|part| part.trim() == "succeeded");
        let retry_pending = transfer
            .get("nextAttemptAt")
            .or_else(|| transfer.get("next_attempt_at"))
            .is_some_and(|next| !next.is_null());
        let unsuccessful = state.contains("fail")
            || state.contains("cancel")
            || state.contains("reject")
            || state.contains("timedout")
            || state.contains("timed out")
            || state.contains("error")
            || (state.contains("completed") && !done);
        failed |= unsuccessful && !retry_pending;
        complete &= done;
        percent += transfer
            .get("percentComplete")
            .or_else(|| transfer.get("percent_complete"))
            .and_then(Value::as_f64)
            .unwrap_or(if done { 100.0 } else { 0.0 });
    }
    let state = if complete {
        "completed".to_owned()
    } else if states
        .iter()
        .any(|s| s.contains("queued") && s.contains("remote"))
    {
        "waiting_for_peer".to_owned()
    } else if states.iter().any(|s| s.contains("queued")) {
        "queued".to_owned()
    } else if states.iter().any(|s| {
        s.contains("transferring")
            || s.contains("downloading")
            || s.contains("inprogress")
            || s.contains("in progress")
    }) {
        "downloading".to_owned()
    } else if failed {
        "failed".to_owned()
    } else {
        "waiting_for_peer".to_owned()
    };
    (
        complete,
        failed,
        percent / transfers.len() as f64 * 0.9,
        state,
    )
}

async fn find_completed_file(
    directory: &std::path::Path,
    remote_filename: &str,
    expected_size: u64,
) -> Result<Option<std::path::PathBuf>, String> {
    use tokio::fs;
    let expected = remote_basename(remote_filename).ok_or("Invalid Soulseek filename")?;
    let mut found = None;
    let mut pending = vec![directory.to_path_buf()];
    while let Some(current) = pending.pop() {
        let mut entries = fs::read_dir(&current)
            .await
            .map_err(|e| format!("Cannot inspect slskd completed directory: {e}"))?;
        while let Some(entry) = entries.next_entry().await.map_err(|e| e.to_string())? {
            let path = entry.path();
            let kind = entry.file_type().await.map_err(|e| e.to_string())?;
            if kind.is_symlink() {
                return Err("Unexpected link in transfer batch".into());
            }
            if kind.is_dir() {
                pending.push(path);
            } else if entry.file_name().to_str() == Some(expected) {
                if !kind.is_file()
                    || entry.metadata().await.map_err(|e| e.to_string())?.len() != expected_size
                    || found.is_some()
                {
                    return Err("Conflicting file in transfer batch".into());
                }
                found = Some(path);
            }
        }
    }
    Ok(found)
}

/// Soulseek shares can report Windows-style paths even when slskd stores the
/// completed file under a POSIX directory. Keep the original path for API
/// requests, but compare only its final component when locating the local file.
fn remote_basename(path: &str) -> Option<&str> {
    path.rsplit(['/', '\\'])
        .next()
        .filter(|part| !part.is_empty())
}

/// Convert remote peer results into review-required choices. Peer-provided
/// names and tags are unverified, so this never marks a result as an exact ID.
pub fn candidates_from_responses(
    responses: &[SearchResponse],
    search_id: &str,
) -> Vec<crate::models::Candidate> {
    let mut candidates = Vec::new();
    for response in responses {
        for file in &response.files {
            if candidates.len() >= 500 {
                return candidates;
            }
            let extension = file
                .filename
                .rsplit_once('.')
                .map(|(_, ext)| ext.to_ascii_lowercase())
                .unwrap_or_default();
            if ![
                "mp3", "flac", "m4a", "aac", "ogg", "opus", "wav", "aiff", "wma",
            ]
            .contains(&extension.as_str())
            {
                continue;
            }
            if crate::slskd::validate_remote_path(&file.filename).is_err()
                || file.size == 0
                || file.size > 2 * 1024 * 1024 * 1024
            {
                continue;
            }
            let stem = file
                .filename
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(&file.filename)
                .rsplit_once('.')
                .map(|(stem, _)| stem)
                .unwrap_or(&file.filename)
                .to_owned();
            let filename_observations = filename_observations(&file.filename, &stem);
            let mut digest = Sha256::new();
            digest.update(response.username.as_bytes());
            digest.update([0]);
            digest.update(file.filename.as_bytes());
            let digest = digest.finalize();
            let stable_id = format!("slskd:{}", hex_digest(&digest));
            let availability = match response.has_free_upload_slot {
                Some(true) => "availability:free-upload-slot",
                Some(false) => "availability:queued-remotely",
                None => "availability:unknown",
            };
            let mut reasons = vec![
                "Peer filename and metadata are unverified; review before downloading".into(),
                availability.into(),
            ];
            if let Some(queue) = response.queue_length {
                reasons.push(format!("availability:queue-length:{queue}"));
            }
            if let Some(speed) = response.upload_speed {
                reasons.push(format!("availability:upload-speed:{speed}"));
            }
            let lossless = matches!(extension.as_str(), "flac" | "wav" | "aiff");
            let bitrate = file
                .bit_rate
                .or_else(|| file_attribute_bitrate(file, &["bitrate", "bit_rate"]));
            let sample_rate = file_attribute_sample_rate(file, &["samplerate", "sample_rate"]);
            let bit_depth = file_attribute_u32(file, &["bitdepth", "bit_depth", "bits_per_sample"]);
            let channels = file_attribute_u32(file, &["channels", "channel_count"]);
            candidates.push(crate::models::Candidate {
                source_metadata: Some(serde_json::json!({
                    "sourceMetadataOrigin": "slskdFilename",
                    "filenameObservations": filename_observations,
                })),
                id: stable_id,
                provider: "slskd".into(),
                url: String::new(),
                title: stem,
                uploader: Some(response.username.clone()),
                duration_seconds: file.length,
                formats: vec![crate::models::AudioFormat {
                    id: extension.clone(),
                    codec: extension.clone(),
                    extension,
                    bitrate: bitrate.map(f64::from),
                    sample_rate,
                    bit_depth,
                    channels,
                    size_bytes: Some(file.size),
                    lossless,
                }],
                permission: "unknown".into(),
                confidence: "review".into(),
                score: 0.0,
                reasons,
                source: Some(crate::models::CandidateSource::Soulseek {
                    username: response.username.clone(),
                    filename: file.filename.clone(),
                    size_bytes: file.size,
                    bitrate_kbps: bitrate,
                    search_id: Some(search_id.to_owned()),
                    batch_id: None,
                    transfer_id: None,
                }),
                ..Default::default()
            });
        }
    }
    candidates
}

fn file_attribute_u32(file: &RemoteFile, names: &[&str]) -> Option<u32> {
    file.attributes.iter().find_map(|attribute| {
        let name = attribute.attribute.as_deref()?.to_ascii_lowercase();
        if !names.contains(&name.as_str()) {
            return None;
        }
        let value = attribute.value.as_ref()?;
        let number = value.as_f64().or_else(|| {
            value
                .as_str()?
                .split_whitespace()
                .next()?
                .parse::<f64>()
                .ok()
        })?;
        (number.is_finite() && number > 0.0 && number <= u32::MAX as f64)
            .then_some(number.round() as u32)
    })
}

fn file_attribute_sample_rate(file: &RemoteFile, names: &[&str]) -> Option<u32> {
    file.attributes.iter().find_map(|attribute| {
        let name = attribute.attribute.as_deref()?.to_ascii_lowercase();
        if !names.contains(&name.as_str()) {
            return None;
        }
        let value = attribute.value.as_ref()?;
        let raw = value.as_str().unwrap_or_default().to_ascii_lowercase();
        let rate = value
            .as_f64()
            .or_else(|| raw.split_whitespace().next()?.parse::<f64>().ok())?;
        if !rate.is_finite() || rate <= 0.0 {
            return None;
        }
        // Soulseek peers commonly report kHz (44.1/48) or Hz (44100/48000).
        let hz = if rate < 1000.0 || raw.contains("khz") {
            rate * 1000.0
        } else {
            rate
        };
        (hz <= u32::MAX as f64).then_some(hz.round() as u32)
    })
}

fn file_attribute_bitrate(file: &RemoteFile, names: &[&str]) -> Option<u32> {
    file.attributes.iter().find_map(|attribute| {
        let name = attribute.attribute.as_deref()?.to_ascii_lowercase();
        if !names.contains(&name.as_str()) {
            return None;
        }
        let value = attribute.value.as_ref()?;
        let raw = value.as_str().unwrap_or_default().to_ascii_lowercase();
        let mut rate = value
            .as_f64()
            .or_else(|| raw.split_whitespace().next()?.parse::<f64>().ok())?;
        if raw.contains("bps") && !raw.contains("kbps") {
            rate /= 1000.0;
        } else if !raw.contains("bps") && rate >= 10_000.0 {
            rate /= 1000.0;
        }
        (rate.is_finite() && rate > 0.0 && rate <= u32::MAX as f64).then_some(rate.round() as u32)
    })
}

fn hex_digest(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Plain HTTP is fine for a server the owner runs at home: loopback, a LAN,
/// CGNAT (Tailscale) or ULA address, or a name only a private network
/// resolves (.local, .lan, .home.arpa, .internal, .ts.net, a bare hostname).
/// Anything else (a public address or domain) needs HTTPS for the API key.
fn is_private_host(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => private_ip(std::net::IpAddr::V4(ip)),
        Some(url::Host::Ipv6(ip)) => private_ip(std::net::IpAddr::V6(ip)),
        Some(url::Host::Domain(host)) => {
            let host = host.trim_end_matches('.').to_ascii_lowercase();
            is_loopback_host(&host)
                || !host.contains('.')
                || [".local", ".lan", ".home.arpa", ".internal", ".ts.net"]
                    .iter()
                    .any(|suffix| host.ends_with(suffix))
        }
        None => false,
    }
}

fn private_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(ip) => {
            let [first, second, ..] = ip.octets();
            ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || (first == 100 && (64..128).contains(&second))
        }
        std::net::IpAddr::V6(ip) => {
            if let Some(mapped) = ip.to_ipv4_mapped() {
                return private_ip(mapped.into());
            }
            ip.is_loopback()
                || ip.octets()[0] & 0xfe == 0xfc
                || (ip.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host.ends_with(".localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

fn decode_search_responses(value: Value) -> Result<Vec<SearchResponse>, String> {
    let value = if let Some(responses) = value.get("responses") {
        responses.clone()
    } else {
        value
    };
    let array = value
        .as_array()
        .ok_or("slskd search results are not a response array")?;
    array
        .iter()
        .filter_map(|item| {
            let response = item.get("response").unwrap_or(item);
            serde_json::from_value::<SearchResponse>(response.clone()).ok()
        })
        .collect::<Vec<_>>()
        .pipe(Ok)
}

trait Pipe: Sized {
    fn pipe<T>(self, f: impl FnOnce(Self) -> T) -> T {
        f(self)
    }
}
impl<T> Pipe for T {}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn cancel_while_completed_batch_get_is_in_flight_leaves_audio_untouched() {
        use axum::{routing::get, Json, Router};
        let temp = tempfile::tempdir().unwrap();
        let batch = Uuid::new_v4().to_string();
        let stage = temp.path().join("stage");
        let dir = temp.path().join(&batch);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("x.flac");
        let original = path.clone();
        let (tx, mut rx) = tokio::sync::watch::channel(false);
        let app=Router::new().route("/api/v0/transfers/downloads/batches/{id}",get(move||{
            fs::write(&path,b"audio").unwrap();
            tx.send_replace(true);
            async{Json(serde_json::json!({"batch":{"transfers":[{"state":"Completed, Succeeded","percentComplete":100.0}]}}))}
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = SlskdClient::new(
            &format!("http://{}", listener.local_addr().unwrap()),
            "fake-example",
        )
        .unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let source = crate::models::CandidateSource::Soulseek {
            username: "peer".into(),
            filename: "x.flac".into(),
            size_bytes: 5,
            bitrate_kbps: None,
            search_id: None,
            batch_id: Some(batch.clone()),
            transfer_id: Some(Uuid::new_v4().to_string()),
        };
        let result = wait_for_batch_file(
            &client,
            &batch,
            "peer",
            &source,
            temp.path(),
            &stage,
            &mut rx,
            |_, _, _, _| {},
        )
        .await;
        assert_eq!(result.unwrap_err(), "Cancelled");
        assert_eq!(fs::read(original).unwrap(), b"audio");
        assert!(!stage.join(batch).join("source.flac").exists());
        server.abort();
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn purge_requires_registration_and_recovers_each_claim_across_two_restarts() {
        for cut in 0..=4 {
            let tmp = tempfile::tempdir().unwrap();
            let db = tmp.path().join("db.sqlite");
            let store = crate::test_support::open_store(&db).unwrap();
            let music = tmp.path().join("music");
            let settings = crate::models::Settings {
                music_directory: music.display().to_string(),
                ..Default::default()
            };
            let batch = Uuid::new_v4().to_string();
            let remote = tmp.path().join("batches").join(&batch);
            let transfer = transfer_root(&settings.music_directory).join(&batch);
            fs::create_dir_all(&remote).unwrap();
            fs::create_dir_all(&transfer).unwrap();
            let sibling = remote.join("sibling");
            fs::write(&sibling, b"foreign").unwrap();
            let original = remote.join("song.wav");
            let recovery = transfer.join("source.wav");
            let target = music.join("published.wav");
            for path in [&original, &recovery, &target] {
                fs::write(path, b"audio").unwrap();
            }
            let hash = safe_copy::digest(&target).unwrap();
            let track = crate::models::Track {
                id: "fixture:song".into(),
                provider: "fixture".into(),
                provider_id: "song".into(),
                title: "Song".into(),
                artist: "Artist".into(),
                provenance: serde_json::json!({"publicationJobId":"job"}),
                ..Default::default()
            };
            let candidate = crate::models::Candidate {
                provider: "slskd".into(),
                source: Some(crate::models::CandidateSource::Soulseek {
                    username: "peer".into(),
                    filename: "song.wav".into(),
                    size_bytes: 5,
                    bitrate_kbps: None,
                    search_id: None,
                    batch_id: Some(batch.clone()),
                    transfer_id: Some(batch.clone()),
                }),
                ..Default::default()
            };
            let mut job:crate::models::DownloadJob=serde_json::from_value(serde_json::json!({"id":"job","state":"failed","progress":0.0,"createdAt":"","outputProfile":"source","track":track,"candidate":candidate})).unwrap();
            store.save_job(&job).unwrap();
            let asset = crate::models::LocalAsset {
                id: "asset".into(),
                recording_id: track.id.clone(),
                path: target.display().to_string(),
                hash: hash.clone(),
                track,
                source_codec: "wav".into(),
                final_codec: "wav".into(),
                source_bitrate: None,
                final_bitrate: None,
                sample_rate: None,
                channels: None,
                bit_depth: None,
                duration_seconds: None,
                size_bytes: None,
                bitrate_origin: None,
                processing: "preserved".into(),
            };
            let ticket = |path: &Path| {
                safe_copy::Retirement::new(path, &hash, safe_copy::seal(path).unwrap())
            };
            let scratch = music.join(".burrata-staging/attempt-fixture/source.wav");
            fs::create_dir_all(scratch.parent().unwrap()).unwrap();
            fs::write(&scratch, b"audio").unwrap();
            store.register_scratch(&batch, &ticket(&scratch)).unwrap();
            let first = ticket(&original);
            let last = ticket(&recovery);
            store
                .begin_transfer("job", &batch, &serde_json::json!({"job":"job","batch":batch,"peer":"peer","filename":"song.wav","size":5,
                    "root":remote.parent().unwrap(),"rootId":safe_copy::dir_id(remote.parent().unwrap()).unwrap(),
                    "music":music,"musicId":safe_copy::dir_id(&music).unwrap()}).to_string(), true)
                .unwrap();
            store
                .bind_transfer(
                    "job",
                    &batch,
                    &serde_json::to_string(&(&batch, &first, &last)).unwrap(),
                )
                .unwrap();
            resume_purges(&store, &settings, None).await.unwrap();
            assert!(original.exists() && recovery.exists());
            job.state = "completed".into();
            job.output_path = Some(asset.path.clone());
            store.complete_download(&job, &asset).unwrap();
            if cut == 0 {
                let saved = tmp.path().join("previous-root");
                fs::rename(remote.parent().unwrap(), &saved).unwrap();
                fs::create_dir_all(&remote).unwrap();
                fs::write(&original, b"audio").unwrap();
                assert!(resume_purges(&store, &settings, None).await.is_err());
                assert_eq!(fs::read(&original).unwrap(), b"audio");
                assert_eq!(fs::read(&recovery).unwrap(), b"audio");
                fs::rename(remote.parent().unwrap(), tmp.path().join("other-root")).unwrap();
                fs::rename(saved, remote.parent().unwrap()).unwrap();
                fs::write(&target, b"edits").unwrap();
                assert!(resume_purges(&store, &settings, None).await.is_err());
                assert!(original.exists() && recovery.exists());
                fs::write(&target, b"audio").unwrap();
            }
            for (n, ticket) in [&first, &last].into_iter().enumerate() {
                if cut > 2 * n {
                    use std::os::unix::fs::DirBuilderExt;
                    fs::DirBuilder::new()
                        .mode(0o700)
                        .create(ticket.quarantine())
                        .unwrap();
                    let captured = ticket.quarantine().join("claimed");
                    fs::rename(&ticket.path, &captured).unwrap();
                    if cut > 2 * n + 1 {
                        fs::remove_file(captured).unwrap();
                        if cut > 2 * n + 2 {
                            // A durable step follows unlink, rmdir and parent sync.
                            fs::remove_dir(ticket.quarantine()).unwrap();
                            safe_copy::sync_dir(ticket.path.parent().unwrap()).unwrap();
                            store
                                .checkpoint_purge(&batch, (n + 1) as u32, None)
                                .unwrap();
                        }
                    }
                }
            }
            drop(store);
            for _ in 0..2 {
                let store = crate::test_support::open_store(&db).unwrap();
                resume_purges(&store, &settings, None).await.unwrap();
                assert!(store.pending_purges(None).unwrap().is_empty());
                assert!(!scratch.exists());
                assert_eq!(store.transfer_review("job").unwrap()[0]["status"], "purged");
                assert!(
                    !original.exists()
                        && !recovery.exists()
                        && !first.quarantine().exists()
                        && !last.quarantine().exists()
                );
                assert_eq!(fs::read(&sibling).unwrap(), b"foreign");
                assert_eq!(safe_copy::digest(&target).unwrap(), hash);
            }
        }
    }
    #[tokio::test]
    async fn completed_transfer_requires_exact_identity_and_preserves_processing_digest() {
        let id = Uuid::new_v4().to_string();
        let mut batch = serde_json::json!({"transfers":[{"id":id,"username":"peer","filename":"a/x.flac","size":5}]});
        assert!(validate_completed(&batch, Some(&id), "peer", "a/x.flac", 5).is_ok());
        assert!(validate_completed(&batch, Some("different"), "peer", "a/x.flac", 5).is_err());
        assert!(validate_completed(&batch, Some(&id), "peer", "b/x.flac", 5).is_err());
        batch["transfers"][0]["username"] = serde_json::json!("other");
        assert!(validate_completed(&batch, Some(&id), "peer", "a/x.flac", 5).is_err());
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("downloads");
        let stage = tmp.path().join("stage");
        fs::create_dir_all(root.join(&id)).unwrap();
        fs::write(root.join(&id).join("x.flac"), b"audio").unwrap();
        let held = recover_transfer(&root, &stage, &id, "peer", "a/x.flac", 5, Some(&id))
            .await
            .unwrap()
            .unwrap();
        fs::write(&held.path, b"other").unwrap();
        let out = tmp.path().join("processing");
        assert!(held.process(&out, None).is_err());
        assert!(!out.exists());
    }
    #[tokio::test]
    async fn forgotten_batch_without_receipt_stays_available_for_review() {
        let tmp = tempfile::tempdir().unwrap();
        let id = Uuid::new_v4().to_string();
        let root = tmp.path().join("downloads");
        fs::create_dir_all(root.join(&id)).unwrap();
        let path = root.join(&id).join("x.flac");
        fs::write(&path, b"audio").unwrap();
        let app = axum::Router::new().route(
            "/api/v0/transfers/downloads/batches/{id}",
            axum::routing::get(|| async { axum::http::StatusCode::NOT_FOUND }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = SlskdClient::new(
            &format!("http://{}", listener.local_addr().unwrap()),
            "fake-example",
        )
        .unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let source = crate::models::CandidateSource::Soulseek {
            username: "peer".into(),
            filename: "x.flac".into(),
            size_bytes: 5,
            bitrate_kbps: None,
            search_id: None,
            batch_id: Some(id.clone()),
            transfer_id: Some(id.clone()),
        };
        let (_tx, mut rx) = tokio::sync::watch::channel(false);
        let error = wait_for_batch_file(
            &client,
            &id,
            "peer",
            &source,
            &root,
            &tmp.path().join("stage"),
            &mut rx,
            |_, _, _, _| {},
        )
        .await
        .unwrap_err();
        assert!(error.contains(&id) && error.contains("review"));
        assert_eq!(fs::read(path).unwrap(), b"audio");
        server.abort();
    }
    #[tokio::test]
    async fn receipt_recovery_checks_content_identity_and_both_locations() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("downloads");
        let stage = temp.path().join("stage");
        let id = Uuid::new_v4().to_string();
        let batch = root.join(&id);
        fs::create_dir_all(&batch).unwrap();
        let original = batch.join("x.flac");
        fs::write(&original, b"audio").unwrap();
        let staged = recover_transfer(&root, &stage, &id, "peer", "x.flac", 5, Some(&id))
            .await
            .unwrap()
            .unwrap()
            .path;
        let source = crate::models::CandidateSource::Soulseek {
            username: "peer".into(),
            filename: "x.flac".into(),
            size_bytes: 5,
            bitrate_kbps: None,
            search_id: None,
            batch_id: Some(id.clone()),
            transfer_id: None,
        };
        let client = SlskdClient::new("http://127.0.0.1:1", "fake-example").unwrap();
        let (tx, rx) = tokio::sync::watch::channel(false);
        let wait = || {
            let mut cancel = rx.clone();
            let args = (&client, &id, &source, &root, &stage);
            async move {
                wait_for_batch_file(
                    args.0,
                    args.1,
                    "peer",
                    args.2,
                    args.3,
                    args.4,
                    &mut cancel,
                    |_, _, _, _| {},
                )
                .await
            }
        };
        assert_eq!(wait().await.unwrap(), staged);
        #[cfg(unix)]
        {
            let prior = staged.with_extension("prior");
            fs::rename(&staged, &prior).unwrap();
            fs::write(&staged, b"audio").unwrap();
            assert!(wait().await.is_err());
            assert_eq!(fs::read(&staged).unwrap(), b"audio");
            fs::remove_file(&staged).unwrap();
            fs::rename(prior, &staged).unwrap();
        }
        assert!(
            recover_transfer(&root, &stage, &id, "another", "x.flac", 5, None)
                .await
                .is_err()
        );
        fs::write(&staged, b"other").unwrap();
        assert!(wait().await.is_err());
        fs::write(&staged, b"audio").unwrap();
        for bytes in [b"other".as_slice(), b"x"] {
            fs::write(&original, bytes).unwrap();
            assert!(wait().await.is_err());
            assert_eq!(fs::read(&original).unwrap(), bytes);
        }
        fs::remove_file(&original).unwrap();
        assert_eq!(wait().await.unwrap(), staged);
        tx.send_replace(true);
        assert_eq!(wait().await.unwrap_err(), "Cancelled");
        tx.send_replace(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            fs::remove_dir(&batch).unwrap();
            symlink(temp.path(), &batch).unwrap();
            assert!(wait().await.is_err());
            fs::remove_file(&batch).unwrap();
            let real = temp.path().join("saved");
            fs::rename(&stage, &real).unwrap();
            symlink(real, &stage).unwrap();
            assert!(wait().await.is_err());
        }
    }

    #[tokio::test]
    async fn a_missing_batch_is_none_but_an_escaping_one_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        assert!(
            super::locate_completed_source(&root, "gone", "x\\01.flac", 5)
                .await
                .unwrap()
                .is_none()
        );
        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(outside.path(), root.join("escape")).unwrap();
            let error = super::locate_completed_source(&root, "escape", "x\\01.flac", 5)
                .await
                .unwrap_err();
            assert!(error.contains("outside"), "{error}");
        }
    }

    #[tokio::test]
    async fn durable_intent_recovers_before_and_after_copy_without_remote_batch() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("downloads");
        let stage = transfer_root(temp.path().to_str().unwrap());
        let id = Uuid::new_v4().to_string();
        let dir = stage.join(&id);
        fs::create_dir_all(root.join(&id)).unwrap();
        fs::create_dir_all(&dir).unwrap();
        let src = root.join(&id).join("x.flac");
        fs::write(&src, b"audio").unwrap();
        let record = TransferReceipt {
            transfer: None,
            original: None,
            owner: None,
            batch: id.clone(),
            peer: "peer".into(),
            filename: "x.flac".into(),
            size: 5,
            hash: safe_copy::digest(&src).unwrap(),
        };
        publish_record(&dir.join("intent.json"), &record).unwrap();
        let source = crate::models::CandidateSource::Soulseek {
            username: "peer".into(),
            filename: "x.flac".into(),
            size_bytes: 5,
            bitrate_kbps: None,
            search_id: None,
            batch_id: Some(id.clone()),
            transfer_id: None,
        };
        let recover = || recover_before_retry(&root, temp.path().to_str().unwrap(), &source);
        assert!(recover().await.unwrap());
        let receipt = dir.join("receipt.json");
        fs::remove_file(&receipt).unwrap();
        assert_eq!(fs::read(&src).unwrap(), b"audio");
        assert!(recover().await.unwrap());
        assert_eq!(read_record(&receipt).unwrap(), Some(record));
        #[cfg(unix)]
        {
            fs::remove_file(&receipt).unwrap();
            std::os::unix::fs::symlink(&src, &receipt).unwrap();
            assert!(recover().await.is_err());
            assert_eq!(fs::read(src).unwrap(), b"audio");
        }
    }
    use super::*;

    #[test]
    fn managed_share_text_changes_are_read_only_aliases_and_reversible() {
        let config = "soulseek:\n  username: secret-placeholder\nshares:\n  directories:\n    - \"[Shared 1]/app/manual-share\"\n";
        let compose = "services:\n  slskd:\n    container_name: burrata-slskd\n    volumes:\n      - ./data:/app\n    environment:\n      SLSKD_REMOTE_CONFIGURATION: \"false\"\n";
        let id = "0123456789abcdef";
        assert_eq!(next_share_alias(&[], config).unwrap(), "Shared 2");
        let (added_config, added_compose) =
            add_share_texts(config, compose, id, "Shared 2", "/home/test/My Music").unwrap();
        assert!(added_config.contains("/app/manual-share"));
        assert!(added_config.contains("[Shared 2]/burrata-shares/0123456789abcdef"));
        assert!(added_compose.contains("source: \"/home/test/My Music\""));
        assert!(added_compose.contains("target: /burrata-shares/0123456789abcdef"));
        assert!(added_compose.contains("read_only: true"));
        let shares = managed_shares_from_text(&added_config, &added_compose).unwrap();
        assert_eq!(shares.len(), 1);
        assert_eq!(shares[0].directory_path, "/home/test/My Music");
        assert_eq!(shares[0].alias, "Shared 2");

        let (removed_config, removed_compose) =
            remove_share_texts(&added_config, &added_compose, id).unwrap();
        assert!(removed_config.contains("/app/manual-share"));
        assert!(!removed_config.contains("/burrata-shares/0123456789abcdef"));
        assert_eq!(removed_compose, compose);
    }

    #[test]
    fn managed_share_config_refuses_unexpected_shapes_and_invalid_ids() {
        assert!(add_share_texts(
            "shares:\n  directories: []\n",
            "services:\n  slskd:\n    container_name: other\n    volumes:\n      - ./data:/app\n",
            "0123456789abcdef",
            "Shared 1",
            "/music",
        )
        .is_err());
        assert!(remove_managed_share_folder("../../credentials").is_err());
    }

    #[test]
    fn managed_share_path_validation_protects_config_ancestors_and_private_data() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("deploy/slskd");
        let data = root.join("data");
        let downloads = data.join("downloads");
        let incomplete = data.join("incomplete");
        std::fs::create_dir_all(&downloads).unwrap();
        std::fs::create_dir_all(&incomplete).unwrap();
        let paths = ManagedSharePaths {
            root: root.clone(),
            compose: root.join("compose.yaml"),
            config: data.join("slskd.yml"),
        };
        let canonical_root = std::fs::canonicalize(&root).unwrap();
        let canonical_data = std::fs::canonicalize(&data).unwrap();
        let canonical_downloads = std::fs::canonicalize(&downloads).unwrap();
        let canonical_incomplete = std::fs::canonicalize(&incomplete).unwrap();
        assert!(validate_managed_share_path(&canonical_root, &paths).is_err());
        assert!(validate_managed_share_path(&canonical_data, &paths).is_err());
        assert!(validate_managed_share_path(&canonical_incomplete, &paths).is_err());
        assert!(validate_managed_share_path(&canonical_downloads, &paths).is_ok());
    }

    #[test]
    fn managed_share_settings_restore_files_when_compose_apply_fails() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().to_path_buf();
        let compose_path = root.join("compose.yaml");
        let config_path = root.join("slskd.yml");
        let old_compose = "services:\n  slskd:\n    container_name: burrata-slskd\n";
        let old_config = "shares:\n  directories: []\n";
        std::fs::write(&compose_path, old_compose).unwrap();
        std::fs::write(&config_path, old_config).unwrap();
        let paths = ManagedSharePaths {
            root,
            compose: compose_path.clone(),
            config: config_path.clone(),
        };
        let attempts = AtomicUsize::new(0);
        let result = apply_managed_share_texts_with(
            &paths,
            old_config,
            old_compose,
            "shares:\n  directories:\n    - \"[Shared 1]/burrata-shares/0123456789abcdef\"\n",
            "services:\n  slskd:\n    container_name: burrata-slskd\n    volumes:\n      - /music:/burrata-shares/0123456789abcdef:ro\n",
            || {
                if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                    Err("mock compose apply failed".into())
                } else {
                    Ok(())
                }
            },
        );
        assert!(result
            .unwrap_err()
            .contains("prior settings and running service were restored"));
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        assert_eq!(std::fs::read_to_string(compose_path).unwrap(), old_compose);
        assert_eq!(std::fs::read_to_string(config_path).unwrap(), old_config);
    }

    #[test]
    fn managed_settings_do_not_claim_restoration_or_restart_after_file_restore_failure() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().to_path_buf();
        let compose = root.join("compose.yaml");
        let config = root.join("slskd.yml");
        std::fs::write(&compose, "old compose").unwrap();
        std::fs::write(&config, "old config").unwrap();
        let paths = ManagedSharePaths {
            root,
            compose: compose.clone(),
            config: config.clone(),
        };
        let mut attempts = 0;
        let error = apply_managed_share_texts_with(
            &paths,
            "old config",
            "old compose",
            "new config",
            "new compose",
            || {
                attempts += 1;
                std::fs::remove_file(&compose).unwrap();
                Err("mock apply failure".into())
            },
        )
        .unwrap_err();
        assert_eq!(attempts, 1);
        assert!(error.contains("restoring the previous settings files failed"));
        assert!(!error.contains("were restored"));
        assert_eq!(std::fs::read_to_string(config).unwrap(), "old config");
        assert_eq!(
            std::fs::read_to_string(compose.with_extension("burrata-backup")).unwrap(),
            "old compose"
        );
    }

    #[tokio::test]
    async fn shared_folder_list_and_rescan_use_documented_slskd_endpoints() {
        use axum::{routing::get, Json, Router};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::net::TcpListener;

        let scans = std::sync::Arc::new(AtomicUsize::new(0));
        let app = Router::new().route(
            "/api/v0/shares",
            get(|| async {
                Json(serde_json::json!({"local":[{
                    "id":"share-1", "alias":"Music", "localPath":"/music",
                    "remotePath":"Music", "files":23, "directories":4, "isExcluded":false
                }]}))
            })
            .put({
                let scans = scans.clone();
                move || {
                    scans.fetch_add(1, Ordering::SeqCst);
                    async { axum::http::StatusCode::NO_CONTENT }
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = SlskdClient::new(&format!("http://{address}"), "mock-api-key").unwrap();
        let shares = client.shared_folders().await.unwrap();
        assert_eq!(shares.len(), 1);
        assert_eq!(shares[0].local_path, "/music");
        assert_eq!(shares[0].files, 23);
        client.rescan_shared_folders().await.unwrap();
        assert_eq!(scans.load(Ordering::SeqCst), 1);
        server.abort();
    }

    #[tokio::test]
    async fn directory_browse_posts_the_exact_opaque_peer_locator() {
        use axum::{routing::post, Json, Router};
        use std::sync::{Arc, Mutex};
        use tokio::net::TcpListener;

        let observed = Arc::new(Mutex::new(None::<Value>));
        let app = Router::new().route(
            "/api/v0/users/peer/directory",
            post({
                let observed = observed.clone();
                move |Json(body): Json<Value>| {
                    let observed = observed.clone();
                    async move {
                        *observed.lock().unwrap() = Some(body);
                        Json(serde_json::json!({
                            "name":r"shared\L’Impératrice\Odyssée",
                            "fileCount":1,
                            "files":[{"filename":"01 - Agitations tropicales.flac","size":4096}]
                        }))
                    }
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = SlskdClient::new(&format!("http://{address}"), "mock-api-key").unwrap();
        let exact_locator = r"shared\L’Impératrice\Odyssée";
        let listing = client
            .directory_audio_candidates("peer", exact_locator)
            .await
            .unwrap();

        assert_eq!(
            observed.lock().unwrap().as_ref().unwrap()["directory"],
            exact_locator
        );
        assert_eq!(listing.candidates.len(), 1);
        assert_eq!(
            listing.candidates[0]
                .source
                .as_ref()
                .and_then(|source| match source {
                    crate::models::CandidateSource::Soulseek { filename, .. } => {
                        Some(filename.as_str())
                    }
                }),
            Some(r"shared\L’Impératrice\Odyssée\01 - Agitations tropicales.flac")
        );
        server.abort();
    }

    #[tokio::test]
    async fn failed_retry_creates_new_batch_and_reports_queue_and_http_200_rejection() {
        use axum::{
            extract::Path,
            routing::{delete, get, post},
            Json, Router,
        };
        use std::sync::{Arc, Mutex};
        let old = "00000000-0000-0000-0000-000000000010";
        let tid = "00000000-0000-0000-0000-000000000011";
        let posted = Arc::new(Mutex::new(Vec::<Value>::new()));
        let reject = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let app = Router::new()
            .route("/api/v0/transfers/downloads/batches/{id}", get(move |Path(id): Path<String>| async move {
                Json(serde_json::json!({"batch":{"transfers":[{"id":tid,"state":if id == old { "Completed, Errored" } else { "Queued, Remotely" },"exception":"Application shut down","attempts":1}]}}))
            }))
            .route("/api/v0/transfers/downloads/batches", post({
                let posted = posted.clone(); let reject = reject.clone();
                move |Json(body): Json<Value>| {
                    posted.lock().unwrap().push(body);
                    let rejected = reject.load(std::sync::atomic::Ordering::SeqCst);
                    async move { Json(if rejected {
                        serde_json::json!({"batch":{"transfers":[]},"failures":[{"message":"File is already queued"}]})
                    } else { serde_json::json!({"batch":{"transfers":[{"id":tid}]}}) }) }
                }
            }))
            .route("/api/v0/transfers/downloads/peer/{id}/position", get(|| async { Json(17u64) }))
            .route("/api/v0/transfers/downloads/peer/{id}", delete(|| async { axum::http::StatusCode::NO_CONTENT }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = SlskdClient::new(
            &format!("http://{}", listener.local_addr().unwrap()),
            "test-key",
        )
        .unwrap()
        .with_subfolder(
            crate::connections::DownloadSubfolder::try_from("test//albums/".to_owned()).unwrap(),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut source = crate::models::CandidateSource::Soulseek {
            username: "peer".into(),
            filename: "Music\\Track.flac".into(),
            size_bytes: 100,
            bitrate_kbps: None,
            search_id: None,
            batch_id: Some(old.into()),
            transfer_id: Some(tid.into()),
        };
        client.prepare_retry(&mut source).await.unwrap();
        let crate::models::CandidateSource::Soulseek {
            batch_id,
            transfer_id,
            ..
        } = &source;
        let new_id = batch_id.clone().unwrap();
        assert_ne!(new_id, old);
        assert!(transfer_id.is_none());
        let temp = tempfile::tempdir().unwrap();
        let (tx, mut cancel) = tokio::sync::watch::channel(false);
        let mut observed = None;
        let error = wait_for_batch_file(
            &client,
            &new_id,
            "peer",
            &source,
            temp.path(),
            temp.path(),
            &mut cancel,
            |_, _, state, details| {
                if state == "waiting_for_peer" {
                    observed = Some(details.clone());
                    tx.send(true).unwrap();
                }
            },
        )
        .await
        .unwrap_err();
        assert_eq!(error, "Cancelled");
        assert_eq!(observed.unwrap().queue_position, Some(17));
        assert_eq!(posted.lock().unwrap()[0]["id"], new_id);
        assert_eq!(
            posted.lock().unwrap()[0]["options"]["destination"],
            format!("test/albums/{new_id}")
        );
        assert_eq!(posted.lock().unwrap()[0]["options"]["externalId"], new_id);
        assert_eq!(
            posted.lock().unwrap()[0]["files"][0]["filename"],
            "Music\\Track.flac"
        );
        reject.store(true, std::sync::atomic::Ordering::SeqCst);
        let (_tx, mut cancel) = tokio::sync::watch::channel(false);
        let error = tokio::time::timeout(
            Duration::from_secs(2),
            wait_for_batch_file(
                &client,
                &new_id,
                "peer",
                &source,
                temp.path(),
                temp.path(),
                &mut cancel,
                |_, _, _, _| {},
            ),
        )
        .await
        .unwrap()
        .unwrap_err();
        assert!(error.contains("File is already queued"), "{error}");
        server.abort();
    }

    #[test]
    fn retry_reconciles_active_success_and_pending_retry_without_new_submission() {
        for state in ["Queued, Remotely", "InProgress", "Completed, Succeeded"] {
            assert!(!batch_needs_new_attempt(
                &serde_json::json!({"batch":{"transfers":[{"state":state}]}})
            ));
        }
        assert!(!batch_needs_new_attempt(
            &serde_json::json!({"transfers":[{"state":"Completed, TimedOut","nextAttemptAt":"2026-10-13T20:00:00Z"}]})
        ));
        for state in [
            "Completed, Errored",
            "Completed, TimedOut",
            "Completed, Cancelled",
        ] {
            assert!(batch_needs_new_attempt(
                &serde_json::json!({"transfers":[{"state":state}]})
            ));
        }
        assert!(batch_needs_new_attempt(
            &serde_json::json!({"transfers":[]})
        ));
    }

    #[test]
    fn telemetry_filters_invalid_speed_and_keeps_failure_reason() {
        let transfers = vec![
            serde_json::json!({"state":"Completed, Errored","exception":"Application shut down","bytesTransferred":123,"averageSpeed":-1,"attempts":3}),
        ];
        let mut details = crate::models::SoulseekProgress::default();
        update_transfer_details(&mut details, &transfers);
        assert_eq!(details.bytes_received, 123);
        assert_eq!(details.speed_bytes_per_second, 0.0);
        assert_eq!(details.attempts, 3);
        assert!(transfer_failure(&transfers).contains("Application shut down"));
        assert!(validate_enqueue_response(&serde_json::json!({"batch":{"transfers":[]}})).is_err());
    }

    #[test]
    fn stalled_transfer_is_distinct_from_a_slow_transfer_or_remote_wait() {
        assert_eq!(
            transfer_phase("downloading", Duration::from_secs(119)),
            "downloading"
        );
        assert_eq!(
            transfer_phase("downloading", Duration::from_secs(120)),
            "stalled"
        );
        assert_eq!(
            transfer_phase("waiting_for_peer", Duration::from_secs(3600)),
            "waiting_for_peer"
        );
        assert_eq!(transfer_phase("downloading", Duration::ZERO), "downloading");
    }

    #[test]
    fn remote_paths_reject_traversal_and_allow_normal_share_paths() {
        assert!(validate_remote_path("House/Artist - Track.flac").is_ok());
        assert!(validate_remote_path("../private.mp3").is_err());
        assert!(validate_remote_path("House/../../private.mp3").is_err());
        assert!(validate_remote_path("/absolute.mp3").is_err());
    }

    #[test]
    fn response_shapes_decode_flat_and_wrapped_items() {
        let response = serde_json::json!({"username":"peer","files":[{"filename":"A/B.mp3","size":12,"bitRate":320,"length":200}]});
        let flat = decode_search_responses(serde_json::json!([response.clone()])).unwrap();
        assert_eq!(flat[0].username, "peer");
        assert_eq!(flat[0].files[0].bit_rate, Some(320));
        let wrapped =
            decode_search_responses(serde_json::json!({"responses":[{"response":response}]}))
                .unwrap();
        assert_eq!(wrapped[0].files[0].size, 12);
    }

    #[test]
    fn directory_listing_keeps_exact_peer_path_and_marks_capped_results() {
        let listing = directory_candidates_from_response(
            "peer-account",
            "Music/Artist/Album",
            serde_json::json!([{
                "name": "Music\\Artist\\Album",
                "fileCount": 2,
                "files": [
                    {"filename":"01 - Song.flac","size":4000,"bitRate":900,"length":180},
                    {"filename":"cover.jpg","size":1000}
                ]
            }]),
        )
        .unwrap();
        assert!(listing.complete);
        assert_eq!(listing.candidates.len(), 1);
        assert_eq!(listing.candidates[0].provider, "slskd");
        assert_eq!(
            listing.candidates[0]
                .source
                .as_ref()
                .and_then(|source| match source {
                    crate::models::CandidateSource::Soulseek {
                        filename,
                        search_id,
                        ..
                    } => {
                        assert!(search_id.is_none());
                        Some(filename.as_str())
                    }
                }),
            Some(r"Music\Artist\Album\01 - Song.flac")
        );
        assert_eq!(
            listing.candidates[0].uploader.as_deref(),
            Some("peer-account")
        );

        let partial = directory_candidates_from_response(
            "peer-account",
            "Music/Artist/Album",
            serde_json::json!({
                "name":"Music/Artist/Album",
                "fileCount":2,
                "files":[{"filename":"01 - Song.flac","size":4000}]
            }),
        )
        .unwrap();
        assert!(!partial.complete);

        let flagged_partial = directory_candidates_from_response(
            "peer-account",
            "Music/Artist/Album",
            serde_json::json!({
                "name":r"Music\Artist\Album",
                "fileCount":1,
                "files":[{"filename":"01 - Song.flac","size":4000}],
                "isComplete":true,
                "partial":true
            }),
        )
        .unwrap();
        assert!(!flagged_partial.complete);
        assert_eq!(flagged_partial.candidates.len(), 1);
    }

    #[test]
    fn directory_listing_rejects_path_traversal_and_wrong_directory() {
        assert!(validate_remote_username("peer/account").is_err());
        assert!(validate_remote_directory("Music/../private").is_err());
        assert!(directory_candidates_from_response(
            "peer-account",
            "Music/Artist/Album",
            serde_json::json!([{"name":"Music/Other/Album","files":[]}]),
        )
        .is_err());
        assert!(directory_candidates_from_response(
            "peer-account",
            "Music/Artist/Album",
            serde_json::json!({
                "name":"Music/Other/Album",
                "files":[]
            }),
        )
        .is_err());

        let slash_variant = directory_candidates_from_response(
            "peer-account",
            "Music/Artist/Album",
            serde_json::json!({
                "name":r"Music\Artist\Album",
                "files":[{"filename":"01 - Song.flac","size":4000}]
            }),
        )
        .unwrap();
        assert_eq!(slash_variant.candidates.len(), 1);
    }

    #[test]
    fn directory_listing_caps_audio_candidates_and_marks_incomplete() {
        let files = (0..501)
            .map(|index| {
                serde_json::json!({
                    "filename":format!("Track {index:03}.flac"),
                    "size":4000
                })
            })
            .collect::<Vec<_>>();
        let listing = directory_candidates_from_response(
            "peer-account",
            "Music/Artist/Album",
            serde_json::json!({
                "name":"Music/Artist/Album",
                "fileCount":501,
                "files":files
            }),
        )
        .unwrap();
        assert_eq!(listing.candidates.len(), 500);
        assert!(!listing.complete);
    }

    #[test]
    fn daemon_url_needs_no_setup_on_a_home_network_but_https_elsewhere() {
        for ok in [
            "http://localhost:5030",
            "http://192.168.1.4:5030",
            "http://10.0.0.2:5030",
            "http://172.20.1.1:5030",
            "http://100.101.102.103:5030",
            "http://[fd7a:115c:a1e0::1]:5030",
            "http://nas:5030",
            "http://nas.local:5030",
            "http://box.tail1234.ts.net:5030",
            "https://slskd.example:5030",
        ] {
            assert!(SlskdClient::new(ok, "test-key").is_ok(), "{ok}");
        }
        for bad in [
            "http://8.8.8.8:5030",
            "http://slskd.example:5030",
            "http://100.128.0.1:5030",
            "http://[2001:db8::1]:5030",
        ] {
            assert!(SlskdClient::new(bad, "test-key").is_err(), "{bad}");
        }
    }

    #[test]
    fn older_web_candidates_deserialize_without_typed_source() {
        let candidate: crate::models::Candidate = serde_json::from_value(serde_json::json!({
            "id":"youtube:abc",
            "provider":"youtube",
            "url":"https://www.youtube.com/watch?v=abc",
            "title":"Track",
            "formats":[],
            "permission":"unknown",
            "confidence":"review",
            "score":0.4,
            "reasons":[],
            "official":false
        }))
        .unwrap();
        assert!(candidate.source.is_none());
    }

    #[test]
    fn candidate_identity_is_stable_and_uploader_is_not_promoted_to_artist() {
        let responses = vec![SearchResponse {
            username: "peer-account".into(),
            has_free_upload_slot: Some(true),
            queue_length: Some(3),
            upload_speed: Some(12_000),
            files: vec![RemoteFile {
                filename: "House/Artist Name - Night Drive.flac".into(),
                size: 4_000,
                bit_rate: Some(900),
                length: Some(180.0),
                attributes: vec![],
            }],
        }];
        let first = candidates_from_responses(&responses, "00000000-0000-0000-0000-000000000001");
        let second = candidates_from_responses(&responses, "00000000-0000-0000-0000-000000000001");
        assert_eq!(first[0].id, second[0].id);
        assert_eq!(first[0].provider, "slskd");
        assert_eq!(first[0].title, "Artist Name - Night Drive");
        assert_eq!(
            first[0].source_metadata.as_ref().unwrap()["sourceMetadataOrigin"],
            "slskdFilename"
        );
        assert_eq!(
            first[0].source_metadata.as_ref().unwrap()["filenameObservations"]["normalizedTitle"],
            "Artist Name - Night Drive"
        );
        assert_eq!(first[0].uploader.as_deref(), Some("peer-account"));
        assert_eq!(first[0].confidence, "review");
        assert!(first[0]
            .reasons
            .iter()
            .any(|r| r == "availability:free-upload-slot"));
        assert!(first[0]
            .reasons
            .iter()
            .any(|r| r == "availability:queue-length:3"));
        assert!(matches!(
            first[0].source.as_ref(),
            Some(crate::models::CandidateSource::Soulseek { .. })
        ));
    }

    #[test]
    fn terminal_timeout_is_not_mistaken_for_a_completed_download() {
        for state in [
            "Completed, TimedOut",
            "Completed, Errored",
            "Completed, Cancelled",
            "Completed, Rejected",
        ] {
            let (complete, failed, _, phase) =
                summarize_transfers(&[serde_json::json!({"state": state})]);
            assert!(!complete, "{state}");
            assert!(failed, "{state}");
            assert_eq!(phase, "failed");
        }
        let (complete, failed, _, phase) =
            summarize_transfers(&[serde_json::json!({"state": "Completed, Succeeded"})]);
        assert!(complete);
        assert!(!failed);
        assert_eq!(phase, "completed");
    }

    #[test]
    fn daemon_retry_is_left_to_slskd_instead_of_reported_as_final_failure() {
        let (complete, failed, _, phase) = summarize_transfers(&[serde_json::json!({
            "state": "Completed, TimedOut", "nextAttemptAt": "2026-10-13T19:00:00Z"
        })]);
        assert!(!complete);
        assert!(!failed);
        assert_eq!(phase, "waiting_for_peer");
    }

    #[test]
    fn remote_basename_accepts_windows_and_posix_share_paths() {
        assert_eq!(remote_basename("Folder/01 song.mp3"), Some("01 song.mp3"));
        assert_eq!(remote_basename(r"Folder\01 song.mp3"), Some("01 song.mp3"));
        assert_eq!(
            remote_basename(r"Folder\Nested/01 song.mp3"),
            Some("01 song.mp3")
        );
        assert_eq!(remote_basename("Folder/"), None);
    }

    #[test]
    fn transfer_summary_surfaces_remote_queue_and_terminal_states() {
        let queued = summarize_transfers(&[serde_json::json!({
            "state":"Queued, Remotely", "percentComplete":0
        })]);
        assert_eq!(queued, (false, false, 0.0, "waiting_for_peer".into()));
        let active = summarize_transfers(&[serde_json::json!({
            "state":"InProgress", "percentComplete":25
        })]);
        assert_eq!(active.3, "downloading");
        let done = summarize_transfers(&[serde_json::json!({
            "state":"Succeeded", "percentComplete":100
        })]);
        assert_eq!(done.0, true);
        assert_eq!(done.3, "completed");
    }

    #[tokio::test]
    async fn a_search_refused_while_slskd_is_off_the_soulseek_server_retries_after_it_reconnects() {
        use axum::{http::StatusCode, routing::get, routing::post, Json, Router};
        use serde_json::json;
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc, Mutex,
        };
        use tokio::net::TcpListener;

        let posts = Arc::new(AtomicUsize::new(0));
        let ids = Arc::new(Mutex::new(Vec::<String>::new()));
        let app = Router::new()
            .route(
                "/api/v0/searches",
                post({
                    let posts = posts.clone();
                    let ids = ids.clone();
                    move |Json(body): Json<serde_json::Value>| {
                        ids.lock()
                            .unwrap()
                            .push(body["id"].as_str().unwrap().to_owned());
                        let posts = posts.clone();
                        async move {
                            if posts.fetch_add(1, Ordering::SeqCst) == 0 {
                                (StatusCode::CONFLICT, Json(json!({})))
                            } else {
                                (StatusCode::OK, Json(json!({"state":"InProgress"})))
                            }
                        }
                    }
                }),
            )
            .route(
                "/api/v0/application",
                get(|| async { Json(json!({"server":{"isConnected":true,"isLoggedIn":true}})) }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = SlskdClient::new(&format!("http://{address}"), "mock-api-key").unwrap();
        let id = client.start_search("Artist Title", 10).await.unwrap();
        assert_eq!(posts.load(Ordering::SeqCst), 2, "one refusal, one retry");
        let ids = ids.lock().unwrap().clone();
        assert_ne!(
            ids[0], ids[1],
            "slskd refuses a second search with the same id"
        );
        assert_eq!(id, ids[1]);
        server.abort();
    }

    #[tokio::test]
    async fn search_start_poll_responses_cancel_and_delete_use_slskd_api_contract() {
        use axum::{
            extract::Path,
            routing::{get, post},
            Json, Router,
        };
        use serde_json::{json, Value};
        use std::sync::{Arc, Mutex};
        use tokio::net::TcpListener;

        let observed_request = Arc::new(Mutex::new(None::<Value>));
        let observed_cancel = Arc::new(Mutex::new(Vec::<String>::new()));
        let observed_delete = Arc::new(Mutex::new(Vec::<String>::new()));
        let app = Router::new()
            .route(
                "/api/v0/searches",
                post({
                    let observed = observed_request.clone();
                    move |Json(body): Json<Value>| {
                        let observed = observed.clone();
                        async move {
                            *observed.lock().unwrap() = Some(body);
                            Json(json!({"state":"InProgress"}))
                        }
                    }
                }),
            )
            .route(
                "/api/v0/searches/{id}",
                get(|Path(id): Path<String>| async move {
                    Json(json!({"id":id,"state":"InProgress","isComplete":false,"responseCount":2,"fileCount":7}))
                })
                .put({
                    let observed = observed_cancel.clone();
                    move |Path(id): Path<String>| {
                        let observed = observed.clone();
                        async move {
                            observed.lock().unwrap().push(id);
                            axum::http::StatusCode::NO_CONTENT
                        }
                    }
                })
                .delete({
                    let observed = observed_delete.clone();
                    move |Path(id): Path<String>| {
                        let observed = observed.clone();
                        async move {
                            observed.lock().unwrap().push(id);
                            axum::http::StatusCode::NO_CONTENT
                        }
                    }
                }),
            )
            .route(
                "/api/v0/searches/{id}/responses",
                get(|Path(_id): Path<String>| async move {
                    Json(json!([{"username":"peer","files":[{"filename":"Album/Artist - Track.flac","size":4096,"bitRate":320,"length":210.0}]}]))
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let client = SlskdClient::new(&format!("http://{address}"), "mock-api-key").unwrap();
        let id = client.start_search("Artist Track", 30).await.unwrap();
        let status = client.search_status(&id).await.unwrap();
        assert_eq!(status.is_complete, Some(false));
        assert_eq!(status.response_count, Some(2));
        assert_eq!(status.file_count, Some(7));
        let responses = client.search_responses(&id).await.unwrap();
        assert_eq!(responses[0].username, "peer");
        assert_eq!(responses[0].files[0].bit_rate, Some(320));
        client.cancel_search(&id).await.unwrap();
        client.delete_search(&id).await.unwrap();

        let request = observed_request.lock().unwrap().clone().unwrap();
        assert_eq!(request["id"], id);
        assert_eq!(request["searchText"], "Artist Track");
        assert_eq!(request["searchTimeout"], 30_000);
        assert_eq!(request["responseLimit"], 100);
        assert_eq!(request["fileLimit"], 10_000);
        assert_eq!(*observed_cancel.lock().unwrap(), vec![id.clone()]);
        assert_eq!(*observed_delete.lock().unwrap(), vec![id]);
        server.abort();
    }

    #[test]
    fn completed_root_follows_the_folder_slskd_reports() {
        let tmp = tempfile::tempdir().unwrap();
        let downloads = tmp.path().join("downloads");
        fs::create_dir_all(&downloads).unwrap();
        let reported = format!("{}/complete", downloads.display());
        // No `complete` folder yet, nothing reported, or the same folder: unchanged.
        assert_eq!(completed_root(&downloads, Some(&reported)), downloads);
        assert_eq!(completed_root(&downloads, None), downloads);
        fs::create_dir_all(downloads.join("complete")).unwrap();
        assert_eq!(completed_root(&downloads, None), downloads);
        assert_eq!(
            completed_root(
                &downloads,
                Some(&format!("{}/downloads", tmp.path().display()))
            ),
            downloads
        );
        // slskd keeps finished files in `complete`: that is the root.
        assert_eq!(
            completed_root(&downloads, Some(&reported)),
            downloads.join("complete")
        );
        assert_eq!(
            completed_root(&downloads, Some("C:\\slskd\\complete\\")),
            downloads.join("complete")
        );
        // The configured folder already is slskd's completed folder.
        assert_eq!(
            completed_root(&downloads.join("complete"), Some(&reported)),
            downloads.join("complete")
        );
    }

    /// The completed file is bound, located and purged under the same root:
    /// the downloads folder, its optional slskd `complete` folder, then the subfolder.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn completed_transfer_binds_under_subfolder_and_complete_root() {
        use axum::{routing::get, Json, Router};
        for (subfolder, complete) in [
            ("", false),
            ("burrata-test", false),
            ("burrata-test", true),
            ("", true),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let downloads = tmp.path().join("downloads");
            let base = if complete {
                downloads.join("complete")
            } else {
                downloads.clone()
            };
            let batch = Uuid::new_v4().to_string();
            let parent = base.join(subfolder);
            fs::create_dir_all(parent.join(&batch)).unwrap();
            fs::write(parent.join(&batch).join("x.flac"), b"audio").unwrap();
            let transfer = Uuid::new_v4().to_string();
            let body = serde_json::json!({"batch":{"transfers":[{"id":transfer,"filename":"Music\\x.flac","username":"peer","size":5,"bytesTransferred":5,"state":"Completed, Succeeded","percentComplete":100.0}]}});
            let reported = base.display().to_string();
            let app =
                Router::new()
                    .route(
                        "/api/v0/transfers/downloads/batches/{id}",
                        get(move || {
                            let body = body.clone();
                            async move { Json(body) }
                        }),
                    )
                    .route(
                        "/api/v0/options",
                        get(move || {
                            let reported = reported.clone();
                            async move {
                                Json(serde_json::json!({"directories":{"downloads":reported}}))
                            }
                        }),
                    );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let client = SlskdClient::new(
                &format!("http://{}", listener.local_addr().unwrap()),
                "fake-example",
            )
            .unwrap()
            .with_subfolder(
                crate::connections::DownloadSubfolder::try_from(subfolder.to_owned()).unwrap(),
            );
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            assert_eq!(client.batch_parent(&downloads).await.unwrap(), parent);
            let source = crate::models::CandidateSource::Soulseek {
                username: "peer".into(),
                filename: "Music\\x.flac".into(),
                size_bytes: 5,
                bitrate_kbps: None,
                search_id: None,
                batch_id: Some(batch.clone()),
                transfer_id: Some(transfer.clone()),
            };
            let music = tmp.path().join("music");
            fs::create_dir_all(&music).unwrap();
            let staging = transfer_root(&music.display().to_string());
            let (_tx, mut cancel) = tokio::sync::watch::channel(false);
            let never = std::sync::atomic::AtomicBool::new(false);
            let verified = wait_for_batch_file_stoppable(
                &client,
                &batch,
                "peer",
                &source,
                &downloads,
                &staging,
                &mut cancel,
                &never,
                |_, _, _, _| {},
            )
            .await
            .unwrap();
            let store = crate::test_support::open_store(&tmp.path().join("db.sqlite")).unwrap();
            store
                .begin_transfer("job", &batch, &serde_json::json!({"job":"job","batch":batch,"root":downloads,"batchParent":parent}).to_string(), true)
                .unwrap();
            if !subfolder.is_empty() || complete {
                // The configured folder alone is not where slskd put the file.
                assert_eq!(
                    verified.bind(&store, "job", &downloads).unwrap_err(),
                    "Transfer changed before processing"
                );
            }
            verified.bind(&store, "job", &parent).unwrap();
            server.abort();
        }
    }
}
