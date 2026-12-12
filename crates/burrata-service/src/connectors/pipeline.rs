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
        let mut note: Option<String> = None;
        if lidarr_wanted {
            match self.import_with_lidarr(&settings, &event).await {
                Ok(imported) => {
                    library_paths = imported.paths.unwrap_or_else(|| event.paths.clone());
                    library_paths.extend(imported.kept);
                    note = imported.note;
                }
                Err(message) => return self.fail(&id, message),
            }
        } else if extras_wanted {
            match place_extras(&self.store, &settings, &event.paths).await {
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
        self.emit_status(&id, ImportStatus::Available, note.as_deref());
        Self::outcome(&id, ImportStatus::Available, note, library_paths, jellyfin)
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

    /// Hand the album to Lidarr. In Move mode with a hand-over copy, an
    /// original is deleted only once Lidarr is shown to hold an identical
    /// file and the library record points at it; anything unconfirmed stays
    /// where it is and is reported.
    async fn import_with_lidarr(
        &self,
        settings: &ConnectorSettings,
        event: &PostDownloadEvent,
    ) -> Result<LidarrImport, String> {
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
        let held: Vec<PathBuf> = match found.as_deref() {
            Some(group) => client.imported_paths(group).await.unwrap_or_default(),
            None => Vec::new(),
        };
        let delete_originals = staged.is_some() && settings.lidarr.import_mode == ImportMode::Move;
        let reconciled = reconcile_originals(
            &self.store,
            &settings.lidarr,
            &event.paths,
            &held,
            delete_originals,
        )
        .await;
        let note = (!reconciled.kept.is_empty()).then(|| {
            format!(
                "Lidarr confirmed {} of {} files; the other {} stay in the download folder",
                event.paths.len() - reconciled.kept.len(),
                event.paths.len(),
                reconciled.kept.len()
            )
        });
        Ok(LidarrImport {
            paths: (!held.is_empty()).then_some(held),
            kept: reconciled.kept,
            note,
        })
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

struct LidarrImport {
    /// Where Lidarr holds the album, when it could be resolved.
    paths: Option<Vec<PathBuf>>,
    /// Originals that were not confirmed as imported and were left in place.
    kept: Vec<PathBuf>,
    note: Option<String>,
}

struct Reconciled {
    kept: Vec<PathBuf>,
}

async fn hash_of(path: PathBuf) -> Option<String> {
    tokio::task::spawn_blocking(move || burrata_core::file_identity::hash_file(&path).ok())
        .await
        .ok()
        .flatten()
}

/// Match each original against the files Lidarr holds by content. A match
/// moves the library record to Lidarr's copy; when `delete_originals` the
/// original is removed only after that. Originals without a confirmed match
/// (and, in delete mode, every one whose record could not be moved) are
/// returned as kept.
async fn reconcile_originals(
    store: &Store,
    lidarr: &super::LidarrSettings,
    originals: &[PathBuf],
    held: &[PathBuf],
    delete_originals: bool,
) -> Reconciled {
    let mut held_files: Vec<(PathBuf, u64, Option<String>)> = Vec::new();
    for remote in held {
        let local = lidarr.to_local_path(remote);
        if let Ok(meta) = tokio::fs::metadata(&local).await {
            if meta.is_file() {
                held_files.push((local, meta.len(), None));
            }
        }
    }
    let mut kept = Vec::new();
    for original in originals {
        let asset = store
            .get_asset_by_path(&original.to_string_lossy())
            .ok()
            .flatten();
        let original_exists = tokio::fs::metadata(original).await.is_ok();
        let hash = match &asset {
            Some(asset) if !asset.hash.is_empty() => Some(asset.hash.clone()),
            _ if original_exists => hash_of(original.clone()).await,
            _ => None,
        };
        let size = tokio::fs::metadata(original).await.ok().map(|m| m.len());
        let mut confirmed: Option<PathBuf> = None;
        if let Some(hash) = &hash {
            for (path, len, cached) in held_files.iter_mut() {
                if size.is_some_and(|size| size != *len) {
                    continue;
                }
                if cached.is_none() {
                    *cached = Some(hash_of(path.clone()).await.unwrap_or_default());
                }
                if cached.as_deref() == Some(hash.as_str()) {
                    confirmed = Some(path.clone());
                    break;
                }
            }
        }
        let mut relocated = confirmed.is_some();
        if let (Some(target), Some(asset)) = (&confirmed, &asset) {
            relocated = store
                .commit_download_move(
                    &asset.id,
                    &asset.hash,
                    &original.to_string_lossy(),
                    &target.to_string_lossy(),
                )
                .is_ok();
        }
        if delete_originals {
            if relocated && original_exists {
                let _ = tokio::fs::remove_file(original).await;
            } else if !relocated && original_exists {
                kept.push(original.clone());
            }
        }
    }
    Reconciled { kept }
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
/// relative to the staging folder when the file is under it. Nothing already
/// in the extras folder is ever replaced: a different file with the same name
/// gets a numbered name, an identical one is reused. A source is removed only
/// after its copy is verified and its library record points at the copy.
async fn place_extras(
    store: &Store,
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
        let wanted = extras.join(relative);
        if let Some(parent) = wanted.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| format!("Could not create the extras folder: {}", e.kind()))?;
        }
        let target = publish_without_replacing(source, &wanted).await?;
        if settings.lidarr.import_mode == ImportMode::Move {
            let moved = match store.get_asset_by_path(&source.to_string_lossy()) {
                Ok(Some(asset)) => store
                    .commit_download_move(
                        &asset.id,
                        &asset.hash,
                        &source.to_string_lossy(),
                        &target.to_string_lossy(),
                    )
                    .map_err(|error| {
                        let (burrata_store::storage::DownloadMoveCommitError::Rejected(m)
                        | burrata_store::storage::DownloadMoveCommitError::Uncertain(m)) = error;
                        format!("Could not update the library record: {m}")
                    }),
                _ => Ok(()),
            };
            match moved {
                Ok(()) => {
                    let _ = tokio::fs::remove_file(source).await;
                }
                // The copy is in place but the record still names the source:
                // keep the source so the library entry stays playable.
                Err(message) => return Err(message),
            }
        }
        placed.push(target);
    }
    Ok(placed)
}

/// Copy `source` to `wanted` (or `wanted` with " (2)", " (3)", ... before the
/// extension) without replacing anything, verifying the bytes. An existing
/// file with identical content is reused. Returns the final path.
async fn publish_without_replacing(source: &Path, wanted: &Path) -> Result<PathBuf, String> {
    let source_hash = hash_of(source.to_path_buf())
        .await
        .ok_or("Could not read the downloaded file")?;
    let stem = wanted
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let extension = wanted
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()));
    for attempt in 1..=200u32 {
        let candidate = if attempt == 1 {
            wanted.to_path_buf()
        } else {
            wanted.with_file_name(format!(
                "{stem} ({attempt}){}",
                extension.as_deref().unwrap_or("")
            ))
        };
        // Reserve the name atomically; an existing file is never opened for
        // writing.
        match tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
            .await
        {
            Ok(file) => {
                drop(file);
                let copied = tokio::fs::copy(source, &candidate).await;
                let verified = copied.is_ok()
                    && hash_of(candidate.clone()).await.as_deref() == Some(source_hash.as_str());
                if !verified {
                    let _ = tokio::fs::remove_file(&candidate).await;
                    return Err("Could not write a verified copy to the extras folder".into());
                }
                return Ok(candidate);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                if hash_of(candidate.clone()).await.as_deref() == Some(source_hash.as_str()) {
                    return Ok(candidate);
                }
            }
            Err(error) => {
                return Err(format!(
                    "Could not write to the extras folder: {}",
                    error.kind()
                ))
            }
        }
    }
    Err("Could not find a free name in the extras folder".into())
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
