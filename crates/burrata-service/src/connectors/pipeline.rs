//! After-download pipeline: Lidarr import (albums) or extras folder (loose
//! tracks), then a Jellyfin notification, with status events.
use super::{
    load_settings, ConnectorSettings, ImportMode, JellyfinClient, LidarrClient, NotifyMode,
    JELLYFIN_CREDENTIAL, LIDARR_CREDENTIAL,
};
use crate::BoxFuture;
use burrata_core::event_sink::EventSink;
use burrata_providers::connections::ConnectionManager;
use burrata_store::storage::Store;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};

/// Event name for server-download status transitions.
pub const STATUS_EVENT: &str = "server-download-status";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum DownloadKind {
    Album,
    Track,
}

/// Album metadata the importer needs; the release group id lets Lidarr's
/// result be found again afterwards.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlbumMeta {
    pub artist: Option<String>,
    pub album: Option<String>,
    pub musicbrainz_release_group_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PostDownloadEvent {
    pub job_id: String,
    /// Final files of the finished download.
    pub paths: Vec<PathBuf>,
    pub kind: DownloadKind,
    pub album: AlbumMeta,
}

/// Status of a server-side download. `Queued` and `Downloading` belong to the
/// download job system; the connector emits the rest.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ImportStatus {
    Queued,
    Downloading,
    Importing,
    Available,
    Failed,
    /// Nothing is configured for this download; no calls were made.
    Skipped,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PostDownloadOutcome {
    pub job_id: String,
    pub status: ImportStatus,
    pub message: Option<String>,
    /// Where the files ended up, when known.
    pub library_paths: Vec<PathBuf>,
    /// `notified`, `notifiedFullRefresh`, `failed`, `disabled`.
    pub jellyfin: &'static str,
}

/// Called by the download host when a server-side download finishes.
pub trait PostDownloadHook: Send + Sync {
    fn on_download_finished<'a>(
        &'a self,
        event: PostDownloadEvent,
    ) -> BoxFuture<'a, PostDownloadOutcome>;
}

#[derive(Debug, Clone, Copy)]
pub struct PollConfig {
    pub interval: Duration,
    pub timeout: Duration,
}

impl Default for PollConfig {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(2),
            timeout: Duration::from_secs(15 * 60),
        }
    }
}

pub struct LibraryConnector {
    store: Arc<Store>,
    connections: Arc<ConnectionManager>,
    events: Arc<dyn EventSink>,
    poll: PollConfig,
}

impl LibraryConnector {
    pub fn new(
        store: Arc<Store>,
        connections: Arc<ConnectionManager>,
        events: Arc<dyn EventSink>,
    ) -> Self {
        Self {
            store,
            connections,
            events,
            poll: PollConfig::default(),
        }
    }

    pub fn with_poll(mut self, poll: PollConfig) -> Self {
        self.poll = poll;
        self
    }

    /// Emit a status event (also used by the host for queued/downloading).
    pub fn emit_status(&self, job_id: &str, status: ImportStatus, message: Option<&str>) {
        emit_status(self.events.as_ref(), job_id, status, message);
    }

    async fn secret(&self, name: &'static str) -> Result<String, String> {
        let connections = self.connections.clone();
        tokio::task::spawn_blocking(move || connections.credential(name))
            .await
            .map_err(|_| "Credential lookup failed".to_string())??
            .ok_or_else(|| format!("No {name} API key is saved"))
    }

    fn outcome(
        job_id: &str,
        status: ImportStatus,
        message: Option<String>,
        library_paths: Vec<PathBuf>,
        jellyfin: &'static str,
    ) -> PostDownloadOutcome {
        PostDownloadOutcome {
            job_id: job_id.to_owned(),
            status,
            message,
            library_paths,
            jellyfin,
        }
    }

    async fn run(&self, event: PostDownloadEvent) -> PostDownloadOutcome {
        let id = event.job_id.clone();
        let settings = match load_settings(&self.store) {
            Ok(s) => s,
            Err(_) => {
                return self.fail(&id, "Could not read the connector settings".into());
            }
        };
        let lidarr_wanted = settings.lidarr.enabled && event.kind == DownloadKind::Album;
        let extras_wanted = event.kind == DownloadKind::Track && !settings.extras_folder.is_empty();
        let jellyfin_wanted = settings.jellyfin.enabled;
        if event.paths.is_empty() || !(lidarr_wanted || extras_wanted || jellyfin_wanted) {
            return Self::outcome(&id, ImportStatus::Skipped, None, Vec::new(), "disabled");
        }
        self.emit_status(&id, ImportStatus::Importing, None);

        let mut library_paths = event.paths.clone();
        if lidarr_wanted {
            match self.import_with_lidarr(&settings, &event).await {
                Ok(paths) => library_paths = paths.unwrap_or_else(|| event.paths.clone()),
                Err(message) => return self.fail(&id, message),
            }
        } else if extras_wanted {
            match place_extras(&settings, &event.paths).await {
                Ok(paths) => library_paths = paths,
                Err(message) => return self.fail(&id, message),
            }
        }

        let jellyfin = if jellyfin_wanted {
            match self.notify_jellyfin(&settings, &library_paths).await {
                Ok(NotifyMode::Paths) => "notified",
                Ok(NotifyMode::FullRefresh) => "notifiedFullRefresh",
                Err(message) => {
                    // The files are in place; the library just was not told.
                    emit_status(
                        self.events.as_ref(),
                        &id,
                        ImportStatus::Available,
                        Some(&message),
                    );
                    return Self::outcome(
                        &id,
                        ImportStatus::Available,
                        Some(message),
                        library_paths,
                        "failed",
                    );
                }
            }
        } else {
            "disabled"
        };
        self.emit_status(&id, ImportStatus::Available, None);
        Self::outcome(&id, ImportStatus::Available, None, library_paths, jellyfin)
    }

    fn fail(&self, id: &str, message: String) -> PostDownloadOutcome {
        self.emit_status(id, ImportStatus::Failed, Some(&message));
        Self::outcome(
            id,
            ImportStatus::Failed,
            Some(message),
            Vec::new(),
            "disabled",
        )
    }

    /// Returns the paths Lidarr now holds for the album when they can be
    /// resolved, otherwise `None`.
    async fn import_with_lidarr(
        &self,
        settings: &ConnectorSettings,
        event: &PostDownloadEvent,
    ) -> Result<Option<Vec<PathBuf>>, String> {
        let key = self.secret(LIDARR_CREDENTIAL).await?;
        let client = LidarrClient::new(&settings.lidarr.url, &key)?;
        let dir = common_dir(&event.paths).ok_or("The download has no folder to import")?;
        // Files outside the staging folder are copied into it first, so Lidarr
        // reads them from a folder both sides can see.
        let staged = stage_for_lidarr(&settings.lidarr, &dir, &event.paths, &event.job_id).await?;
        let scan_dir = staged.as_ref().map(|s| s.scan_dir.clone()).unwrap_or(dir);
        let scan_path = settings.lidarr.to_lidarr_path(&scan_dir);
        let finished = self
            .run_lidarr_scan(&client, &scan_path, settings.lidarr.import_mode)
            .await;
        if let Some(staged) = &staged {
            // Our copy is only a hand-over: it goes whatever happened, except
            // when Lidarr may still be reading it (timeout).
            if !matches!(&finished, Err(e) if e.contains("did not finish in time")) {
                let _ = tokio::fs::remove_dir_all(&staged.job_dir).await;
            }
            if finished.is_ok() && settings.lidarr.import_mode == ImportMode::Move {
                for path in &event.paths {
                    let _ = tokio::fs::remove_file(path).await;
                }
            }
        }
        finished?;
        // Without a release group on the track, ask Lidarr which album it
        // now holds under the artist and album names.
        let found = match event
            .album
            .musicbrainz_release_group_id
            .as_deref()
            .filter(|g| !g.is_empty())
        {
            Some(group) => Some(group.to_owned()),
            None => resolve_release_group(&client, &event.album).await,
        };
        let Some(group) = found.as_deref() else {
            return Ok(None);
        };
        // Best effort: where the files landed, so Jellyfin gets exact paths.
        match client.imported_paths(group).await {
            Ok(paths) if !paths.is_empty() => Ok(Some(paths)),
            _ => Ok(None),
        }
    }

    /// Queue the scan and wait for Lidarr to finish it.
    async fn run_lidarr_scan(
        &self,
        client: &LidarrClient,
        path: &str,
        mode: ImportMode,
    ) -> Result<(), String> {
        let command = client.scan_downloaded_album(path, mode).await?;
        let started = tokio::time::Instant::now();
        loop {
            let (status, message) = client.command(command).await?;
            match status.as_str() {
                "completed" => return Ok(()),
                "failed" | "aborted" | "cancelled" => {
                    return Err(match message {
                        Some(message) => format!("Lidarr import {status}: {message}"),
                        None => format!("Lidarr import {status}"),
                    })
                }
                _ => {}
            }
            if started.elapsed() >= self.poll.timeout {
                return Err("Lidarr import did not finish in time".into());
            }
            tokio::time::sleep(self.poll.interval).await;
        }
    }

    async fn notify_jellyfin(
        &self,
        settings: &ConnectorSettings,
        paths: &[PathBuf],
    ) -> Result<NotifyMode, String> {
        let key = self.secret(JELLYFIN_CREDENTIAL).await?;
        let client = JellyfinClient::new(&settings.jellyfin.url, &key)?;
        client.notify(paths).await
    }
}

impl PostDownloadHook for LibraryConnector {
    fn on_download_finished<'a>(
        &'a self,
        event: PostDownloadEvent,
    ) -> BoxFuture<'a, PostDownloadOutcome> {
        Box::pin(self.run(event))
    }
}

/// The release group Lidarr knows an album by, found from the artist and
/// album names. Only an album Lidarr already holds with the same title counts.
pub(crate) async fn resolve_release_group(
    client: &LidarrClient,
    album: &AlbumMeta,
) -> Option<String> {
    let (artist, title) = (album.artist.as_deref()?, album.album.as_deref()?);
    let wanted = burrata_core::matching::normalize(title);
    client
        .album_lookup(&format!("{artist} {title}"))
        .await
        .ok()?
        .into_iter()
        .filter(|item| item.in_lidarr)
        .find(|item| {
            item.title
                .as_deref()
                .is_some_and(|t| burrata_core::matching::normalize(t) == wanted)
        })
        .and_then(|item| item.release_group_id)
}

fn emit_status(events: &dyn EventSink, job_id: &str, status: ImportStatus, message: Option<&str>) {
    let payload: Value = json!({"jobId": job_id, "status": status, "message": message});
    let _ = burrata_core::event_sink::try_emit(events, STATUS_EVENT, payload);
}

struct StagedAlbum {
    /// Hand-over folder for this job, removed afterwards.
    job_dir: PathBuf,
    /// The album folder inside it, which Lidarr is told to scan.
    scan_dir: PathBuf,
}

/// Copy an album into the configured staging folder when it is not already
/// there. `None` when no staging folder is set or the album is already in it.
async fn stage_for_lidarr(
    lidarr: &super::LidarrSettings,
    dir: &Path,
    paths: &[PathBuf],
    job_id: &str,
) -> Result<Option<StagedAlbum>, String> {
    if lidarr.staging_folder.is_empty() {
        return Ok(None);
    }
    let staging = Path::new(&lidarr.staging_folder);
    if dir.starts_with(staging) {
        return Ok(None);
    }
    let safe_job: String = job_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    let album_name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "album".into());
    let job_dir = staging.join(format!("burrata-{safe_job}"));
    let scan_dir = job_dir.join(&album_name);
    let result: Result<(), String> = async {
        for source in paths {
            let relative: PathBuf = source
                .strip_prefix(dir)
                .map_err(|_| "A downloaded file is outside the album folder".to_string())?
                .components()
                .filter(|c| matches!(c, Component::Normal(_)))
                .collect();
            let target = scan_dir.join(&relative);
            if let Some(parent) = target.parent() {
                tokio::fs::create_dir_all(parent).await.map_err(|e| {
                    format!("Could not create the Lidarr staging folder: {}", e.kind())
                })?;
            }
            tokio::fs::copy(source, &target).await.map_err(|e| {
                format!(
                    "Could not copy into the Lidarr staging folder: {}",
                    e.kind()
                )
            })?;
        }
        Ok(())
    }
    .await;
    if let Err(error) = result {
        let _ = tokio::fs::remove_dir_all(&job_dir).await;
        return Err(error);
    }
    Ok(Some(StagedAlbum { job_dir, scan_dir }))
}

/// Deepest folder containing every path.
fn common_dir(paths: &[PathBuf]) -> Option<PathBuf> {
    let mut dirs = paths.iter().map(|p| p.parent().unwrap_or(p));
    let mut common: Vec<Component> = dirs.next()?.components().collect();
    for dir in dirs {
        let parts: Vec<Component> = dir.components().collect();
        let keep = common
            .iter()
            .zip(&parts)
            .take_while(|(a, b)| a == b)
            .count();
        common.truncate(keep);
    }
    let dir: PathBuf = common.into_iter().collect();
    (!dir.as_os_str().is_empty()).then_some(dir)
}

/// Move or copy loose tracks into the extras folder, keeping the layout
/// relative to the staging folder when the file is under it.
async fn place_extras(
    settings: &ConnectorSettings,
    paths: &[PathBuf],
) -> Result<Vec<PathBuf>, String> {
    let extras = Path::new(&settings.extras_folder);
    let staging = (!settings.lidarr.staging_folder.is_empty())
        .then(|| Path::new(&settings.lidarr.staging_folder));
    let mut placed = Vec::new();
    for source in paths {
        let relative: PathBuf = staging
            .and_then(|s| source.strip_prefix(s).ok())
            .unwrap_or_else(|| Path::new(source.file_name().unwrap_or_default()))
            .components()
            .filter(|c| matches!(c, Component::Normal(_)))
            .collect();
        if relative.as_os_str().is_empty() {
            return Err("A downloaded file has no usable name".into());
        }
        let target = extras.join(relative);
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| format!("Could not create the extras folder: {}", e.kind()))?;
        }
        let moving = settings.lidarr.import_mode == ImportMode::Move;
        let done = if moving && tokio::fs::rename(source, &target).await.is_ok() {
            true
        } else {
            tokio::fs::copy(source, &target)
                .await
                .map_err(|e| format!("Could not write to the extras folder: {}", e.kind()))?;
            if moving {
                let _ = tokio::fs::remove_file(source).await;
            }
            true
        };
        debug_assert!(done);
        placed.push(target);
    }
    Ok(placed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_dir_is_the_album_folder() {
        let paths = vec![
            PathBuf::from("/stage/A/B/CD1/1.flac"),
            PathBuf::from("/stage/A/B/CD2/1.flac"),
        ];
        assert_eq!(common_dir(&paths).unwrap(), PathBuf::from("/stage/A/B"));
        assert_eq!(
            common_dir(&[PathBuf::from("/stage/A/B/1.flac")]).unwrap(),
            PathBuf::from("/stage/A/B")
        );
    }
}
