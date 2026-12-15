//! After-download pipeline: Lidarr import (albums) or extras folder (loose
//! tracks), then a Jellyfin notification, with status events.
use super::{
    load_settings, ConnectorSettings, ImportMode, JellyfinClient, LidarrClient, NotifyMode,
    JELLYFIN_CREDENTIAL, LIDARR_CREDENTIAL,
};
use crate::BoxFuture;
use burrata_core::event_sink::EventSink;
use burrata_core::safe_copy;
use burrata_providers::connections::ConnectionManager;
use burrata_store::storage::Store;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs,
    sync::atomic::{AtomicBool, Ordering},
};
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostDownloadEvent {
    pub job_ids: Vec<String>,
    pub job_id: String,
    /// Final files of the finished download.
    pub paths: Vec<PathBuf>,
    pub kind: DownloadKind,
    pub album: AlbumMeta,
    /// The user chose to import the recognized tracks of an incomplete album:
    /// hand them to Lidarr with its interactive import instead of the scan.
    #[serde(default)]
    pub manual_import: bool,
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

/// What a retry of the library handoff would do for a set of finished jobs.
#[derive(Debug, Default, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RetryPlan {
    pub rerun: Vec<String>,
    pub imported: Vec<String>,
    pub running: Vec<String>,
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
    serial: tokio::sync::Mutex<()>,
    stopping: AtomicBool,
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
            serial: Default::default(),
            stopping: AtomicBool::new(false),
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

    /// Whether a handoff is running right now.
    pub fn busy(&self) -> bool {
        self.serial.try_lock().is_err()
    }

    /// Sort finished jobs for a retry: those already imported, those whose handoff is still
    /// running, and those that can be handed off again. With `apply`, the failed attempt of
    /// the last group is forgotten so the next handoff starts from the file.
    pub fn plan_retry(&self, jobs: &[String], apply: bool) -> Result<RetryPlan, String> {
        let mut plan = RetryPlan::default();
        let mut resume = std::collections::BTreeSet::new();
        for job in jobs {
            let Some(row) = self.store.download_import(job)? else {
                return Err("This download was never queued for a library import".into());
            };
            if row["done"] == true {
                plan.imported.push(job.clone());
                continue;
            }
            if let Some(attempt) = row["attempt"].as_str() {
                let manifest = self
                    .store
                    .download_handoff(attempt)
                    .and_then(|text| {
                        serde_json::from_str::<Manifest>(&text).map_err(|e| e.to_string())
                    })
                    .map_err(|_| "Could not read the earlier handoff".to_string())?;
                if !manifest.terminal() {
                    plan.running.push(job.clone());
                    continue;
                }
                if manifest.settings.direct_library() {
                    resume.insert(job.clone());
                }
            }
            plan.rerun.push(job.clone());
        }
        if apply && plan.running.is_empty() && !self.busy() {
            for job in &plan.rerun {
                if !resume.contains(job) {
                    self.store.reset_download_import(job)?;
                }
            }
        }
        Ok(plan)
    }

    pub(crate) fn stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
    }

    async fn run(&self, event: PostDownloadEvent) -> PostDownloadOutcome {
        // One host holds the data-dir lease. Serialize all of its connector
        // attempts, including an album retry arriving during a previous poll.
        let _guard = self.serial.lock().await;
        let id = &event.job_id;
        let skipped = || Self::outcome(id, ImportStatus::Skipped, None, vec![], "disabled");
        if self.stopping.load(Ordering::SeqCst) {
            return skipped();
        }
        let settings = match load_settings(&self.store) {
            Ok(s) => s,
            Err(_) => return self.fail(id, "Could not read connector settings".into()),
        };
        if let Err(e) = super::validate_settings(&settings) {
            return self.fail(id, e);
        }
        let mut fresh = Vec::new();
        let mut attempts = std::collections::BTreeSet::new();
        for (i, path) in event.paths.iter().enumerate() {
            let job = event.job_ids.get(i).unwrap_or(id);
            let row = match self.store.download_import(job) {
                Ok(Some(row)) => row,
                Ok(None) => Value::Null,
                Err(_) => return self.fail(id, "Could not read the import queue".into()),
            };
            if row["done"] == true {
                continue;
            }
            if !row.is_null()
                && row["current"] != true
                && (settings.direct_library() || settings.retires_source())
            {
                return self.fail(
                    id,
                    "Import policy changed since publication. Files retained for review.".into(),
                );
            }
            if let Some(attempt) = row["attempt"].as_str() {
                attempts.insert(attempt.to_owned());
                continue;
            }
            let input = Input::new(job, path, &row);
            if input.queued
                && (settings.direct_library() || settings.retires_source())
                && (input.binding.is_none() || safe_copy::seal(&input.source).ok() != input.binding)
            {
                return self.fail(
                    id,
                    "Published file identity changed. Original retained.".into(),
                );
            }
            fresh.push(input);
        }
        let mut result = skipped();
        for attempt in attempts {
            let mut manifest = match self
                .store
                .download_handoff(&attempt)
                .and_then(|s| serde_json::from_str::<Manifest>(&s).map_err(|e| e.to_string()))
            {
                Ok(m) => m,
                Err(_) => return self.fail(id, "Could not recover import manifest".into()),
            };
            if manifest.settings != settings {
                return self.fail(
                    id,
                    "Import settings changed. Previous handoff retained for review.".into(),
                );
            }
            if event.manual_import && manifest.partial.is_some() {
                // The user chose to import what Lidarr recognized: submit
                // the interactive import for the files still staged.
                manifest.event.manual_import = true;
                manifest.partial = None;
                manifest.command = None;
                // The earlier handoff folder was retired with the refused
                // scan: stage the still-held originals afresh.
                manifest.scan = None;
                manifest.stage_root = None;
                for file in &mut manifest.files {
                    file.staged = None;
                    file.staged_id = None;
                    file.stage_cleanup = None;
                    file.confirmed = None;
                }
                manifest.phase = Phase::Preparing;
            }
            result = self.process(&mut manifest, event.manual_import).await;
            if !manifest.terminal() {
                return result;
            }
        }
        if !fresh.is_empty() {
            let mut m = Manifest::new(event, settings, fresh);
            result = self.process(&mut m, false).await;
        }
        result
    }

    async fn process(&self, m: &mut Manifest, manual_retry: bool) -> PostDownloadOutcome {
        let id = m.event.job_id.clone();
        let direct = m.settings.direct_library();
        let lidarr = !direct && m.settings.lidarr.enabled && m.event.kind == DownloadKind::Album;
        let extras =
            !direct && !m.settings.extras_folder.is_empty() && m.event.kind == DownloadKind::Track;
        if (lidarr || extras) && m.settings.retires_source() && !cfg!(target_os = "linux") {
            return self.fail(
                &id,
                "Verified Move requires exclusive file retirement support.".into(),
            );
        }
        if !direct && !lidarr && !extras && !m.settings.jellyfin.enabled {
            if m.save(&self.store, true).is_err() {
                return self.fail(&id, "Could not acknowledge the download".into());
            }
            return Self::outcome(&id, ImportStatus::Skipped, None, vec![], "disabled");
        }
        if let Err(e) = m.save(&self.store, false) {
            return self.fail(&id, e);
        }
        let mut notes = vec![];
        if (lidarr || extras) && m.settings.lidarr.import_mode == ImportMode::Copy {
            self.emit_status(
                &id,
                ImportStatus::Importing,
                Some("Copy keeps the original and requests a second library location."),
            );
        } else {
            self.emit_status(&id, ImportStatus::Importing, None);
        }
        if lidarr {
            if let Err(e) = self.import_with_lidarr(m).await {
                notes.push(e);
            }
        } else {
            m.phase = Phase::Completed;
        }
        // A failed or ambiguous command can have partially imported files.
        // Inspect the holdings even then, but authorize no deletion.
        let mut held = vec![];
        if lidarr && m.phase != Phase::Preparing {
            if let Ok(paths) = self.holdings(m).await {
                held = paths
            }
        }
        let mut paths = vec![];
        for i in 0..m.files.len() {
            let file = &m.files[i];
            let _lock = match &file.asset {
                Some(asset) => Some(burrata_providers::media::lock_asset_retag(asset).await),
                None => None,
            };
            let store = self.store.clone();
            let snapshot = m.clone();
            let candidates = held.clone();
            let checked = tokio::task::spawn_blocking(move || {
                reconcile_file(&store, &snapshot, i, &candidates, lidarr, extras)
            })
            .await;
            match checked {
                Ok(Ok(file)) => m.files[i] = file,
                Ok(Err(error)) if direct => {
                    notes.push(error);
                    m.files[i].unresolved = true;
                }
                _ => m.files[i].unresolved = true,
            }
            if let Err(error) = m.save(&self.store, false) {
                return self.fail(&id, error);
            }
            let file = &m.files[i];
            if let Some(path) = &file.confirmed {
                paths.push(path.clone())
            }
            if file.unresolved || file.cleanup_failed {
                paths.push(file.source.clone())
            }
        }
        paths.sort();
        paths.dedup();
        let unresolved = m.files.iter().filter(|f| f.unresolved).count();
        let cleanup = m.files.iter().filter(|f| f.cleanup_failed).count();
        if unresolved > 0 {
            notes.push(format!("Confirmed {} of {} files. {unresolved} unresolved. Originals retained where possible.",m.files.len()-unresolved,m.files.len()));
        }
        if cleanup > 0 {
            notes.push(format!(
                "Could not safely remove {cleanup} original(s). Check the import record."
            ))
        }
        // Lidarr refuses an album with missing tracks. When that is the only
        // reason, remember how many it recognized so the user can choose to
        // import them (never done on its own).
        if lidarr
            && !m.event.manual_import
            && m.phase == Phase::Completed
            && unresolved > 0
            && unresolved == m.files.len()
            && m.partial.is_none()
        {
            if let Some(count) = self.recognized_when_incomplete(m).await {
                m.partial = Some(count);
                notes.push(format!(
                    "Lidarr needs the whole album. {count} track(s) are recognized and can be imported on request."
                ));
            }
        }
        if m.terminal() && lidarr {
            let snapshot = m.clone();
            if !tokio::task::spawn_blocking(move || snapshot.clean_stage())
                .await
                .unwrap_or(false)
            {
                notes.push("Unverified handoff files retained for review.".into());
            }
        }
        if !m.interrupted_staging.is_empty() {
            notes.push("Interrupted staging directories retained for review.".into());
        }
        let mut status = if !notes.is_empty() {
            ImportStatus::Failed
        } else {
            ImportStatus::Available
        };
        let jellyfin = if direct {
            if status != ImportStatus::Available {
                "pending"
            } else if m.notified {
                "verified"
            } else {
                match self.verify_direct_visibility(m, manual_retry).await {
                    Ok(()) => "verified",
                    Err(error) => {
                        notes.push(error);
                        status = ImportStatus::Failed;
                        "failed"
                    }
                }
            }
        } else if m.notified {
            "notifiedFullRefresh"
        } else if m.settings.jellyfin.enabled && m.phase == Phase::Completed {
            match self.notify_jellyfin(&m.settings, &[]).await {
                Ok(NotifyMode::Paths) => "notified",
                Ok(NotifyMode::FullRefresh) => "notifiedFullRefresh",
                Err(e) => {
                    notes.push(e);
                    "failed"
                }
            }
        } else {
            "disabled"
        };
        m.notified = matches!(jellyfin, "notified" | "notifiedFullRefresh" | "verified");
        let done = m.phase == Phase::Completed && notes.is_empty();
        let mut message = (!notes.is_empty()).then(|| notes.join(" "));
        if !direct && message.is_none() && m.event.manual_import {
            message = Some(format!(
                "Imported {} track(s) of an incomplete album at your request.",
                m.files.len()
            ));
        }
        let outcome = Self::outcome(&id, status, message, paths, jellyfin);
        m.result = Some(json!(outcome));
        if let Err(e) = m.save(&self.store, done) {
            return self.fail(&id, e);
        }
        self.emit_status(&id, status, outcome.message.as_deref());
        outcome
    }

    fn fail(&self, id: &str, message: String) -> PostDownloadOutcome {
        self.emit_status(id, ImportStatus::Failed, Some(&message));
        Self::outcome(id, ImportStatus::Failed, Some(message), vec![], "disabled")
    }

    async fn holdings(&self, m: &Manifest) -> Result<Vec<PathBuf>, String> {
        let settings = &m.settings.lidarr;
        let client = LidarrClient::new(&settings.url, &self.secret(LIDARR_CREDENTIAL).await?)?;
        let group = match m
            .event
            .album
            .musicbrainz_release_group_id
            .clone()
            .filter(|s| !s.is_empty())
        {
            Some(group) => group,
            None => resolve_release_group(&client, &m.event.album)
                .await
                .ok_or("Unresolved album")?,
        };
        let roots = client.root_folders().await?;
        Ok(client
            .imported_paths(&group)
            .await?
            .into_iter()
            .filter_map(|remote| {
                let allowed = roots.as_array()?.iter().any(|r| {
                    r["accessible"] != false
                        && r["path"]
                            .as_str()
                            .is_some_and(|s| Path::new(s).is_absolute() && remote.starts_with(s))
                });
                let local = settings.to_local_path(&remote);
                if !allowed
                    || !remote.is_absolute()
                    || remote
                        .components()
                        .any(|p| matches!(p, Component::ParentDir))
                    || Path::new(&settings.to_lidarr_path(&local)) != remote
                    || temporary_path(&local)
                {
                    return None;
                }
                Some(local)
            })
            .collect())
    }

    async fn import_with_lidarr(&self, m: &mut Manifest) -> Result<(), String> {
        let key = self.secret(LIDARR_CREDENTIAL).await?;
        let client = LidarrClient::new(&m.settings.lidarr.url, &key)?;
        if m.phase == Phase::Preparing {
            // Lidarr imports only into an album it holds: add it, monitored, when it does not.
            if let Some(group) = ensure_album_in_lidarr(&client, &m.event.album).await? {
                m.event.album.musicbrainz_release_group_id = Some(group);
            }
            let mut snapshot = m.clone();
            let store = self.store.clone();
            let (updated, result) = tokio::task::spawn_blocking(move || {
                let result = snapshot.stage(&store);
                (snapshot, result)
            })
            .await
            .map_err(|_| "Staging worker stopped")?;
            *m = updated;
            result?;
        }
        if m.phase == Phase::Ready {
            let dir = m.scan.as_ref().ok_or("Missing scan path")?;
            let path = m.settings.lidarr.to_lidarr_path(dir);
            if m.settings.lidarr.to_local_path(Path::new(&path)) != *dir {
                return Err("Ambiguous scan mapping".into());
            }
            let snapshot = m.clone();
            if !tokio::task::spawn_blocking(move || snapshot.scan_is_exclusive())
                .await
                .unwrap_or(false)
            {
                return Err("Handoff changed before scan".into());
            }
            if self.stopping.load(Ordering::SeqCst) {
                return Err("Import checkpointed".into());
            }
            // A crash between POST and recording its id is indeterminate.
            // Never repeat the POST or remove these files in that state.
            m.phase = Phase::Submitting;
            m.save(&self.store, false)?;
            m.command = Some(if m.event.manual_import {
                client.manual_import(&path, ImportMode::Copy).await?
            } else {
                client
                    .scan_downloaded_album(&path, ImportMode::Copy)
                    .await?
            });
            m.phase = Phase::Polling;
            m.save(&self.store, false)?;
        }
        if m.phase == Phase::Submitting {
            return Err("Lidarr command identity is unknown. Handoff retained.".into());
        }
        if m.phase == Phase::Completed {
            return Ok(());
        }
        if m.phase == Phase::Failed {
            return Err("Lidarr import failed".into());
        }
        let command = m.command.ok_or("Missing command id")?;
        let started = tokio::time::Instant::now();
        loop {
            if self.stopping.load(Ordering::SeqCst) {
                return Err("Import checkpointed".into());
            }
            let (status, message) = client.command(command).await?;
            match status.as_str() {
                "completed" => {
                    m.phase = Phase::Completed;
                    return m.save(&self.store, false);
                }
                "failed" | "aborted" | "cancelled" => {
                    m.phase = Phase::Failed;
                    m.save(&self.store, false)?;
                    return Err(format!(
                        "Lidarr import {status} {}",
                        message.unwrap_or_default()
                    ));
                }
                _ => {}
            }
            if started.elapsed() >= self.poll.timeout {
                return Err("Lidarr import did not finish in time".into());
            }
            tokio::time::sleep(self.poll.interval).await;
        }
    }

    /// How many staged files Lidarr recognized, when it declined the folder
    /// only because the album is incomplete.
    async fn recognized_when_incomplete(&self, m: &Manifest) -> Option<usize> {
        let key = self.secret(LIDARR_CREDENTIAL).await.ok()?;
        let client = LidarrClient::new(&m.settings.lidarr.url, &key).ok()?;
        let dir = m.scan.as_ref()?;
        let path = m.settings.lidarr.to_lidarr_path(dir);
        let items = client.manual_import_items(&path).await.ok()?;
        super::lidarr::only_missing_tracks(&items)
    }

    async fn verify_direct_visibility(
        &self,
        m: &mut Manifest,
        manual_retry: bool,
    ) -> Result<(), String> {
        let deadline =
            tokio::time::Instant::now() + self.poll.timeout.min(Duration::from_secs(15 * 60));
        let key = self.secret(JELLYFIN_CREDENTIAL).await?;
        let client = JellyfinClient::new(&m.settings.jellyfin.url, &key)?;
        let root = Path::new(&m.settings.direct_library_folder);
        let mapped = !m.settings.jellyfin_library_folder.is_empty();
        let jellyfin_root = if mapped {
            Path::new(&m.settings.jellyfin_library_folder)
        } else {
            root
        };
        let mut pending = Vec::new();
        for file in &m.files {
            let path = file
                .confirmed
                .as_deref()
                .ok_or("Missing confirmed library path")?;
            let relative = path
                .strip_prefix(root)
                .map_err(|_| "Invalid Jellyfin library path")?;
            let asset = self
                .store
                .get_asset_by_id(file.asset.as_deref().ok_or("Missing downloaded asset")?)?
                .ok_or("Download is no longer registered")?;
            pending.push((asset.track.title, jellyfin_root.join(relative)));
        }
        let paths: Vec<_> = pending.iter().map(|(_, path)| path.clone()).collect();
        // An unmapped library has the same absolute path on both hosts.
        // Avoid a whole-library scan for each track of a mixed playlist.
        let waiting = "Waiting for Jellyfin to index the downloaded file";
        m.result = Some(json!(Self::outcome(
            &m.event.job_id,
            ImportStatus::Importing,
            Some(waiting.into()),
            m.files.iter().filter_map(|f| f.confirmed.clone()).collect(),
            "pending"
        )));
        m.save(&self.store, false)?;
        self.emit_status(&m.event.job_id, ImportStatus::Importing, Some(waiting));
        if manual_retry {
            // A late index needs receipt repair only, including old manifests that
            // did not checkpoint notifications. If the previous scan never found
            // the files, the owner's explicit retry requests one new scan.
            let mut missing = Vec::new();
            for (title, path) in pending {
                if !tokio::time::timeout_at(deadline, client.contains_audio(&title, &path))
                    .await
                    .map_err(|_| "Timed out waiting for Jellyfin to index the download")??
                {
                    missing.push((title, path));
                }
            }
            if missing.is_empty() {
                return Ok(());
            }
            pending = missing;
            m.visibility_notified = false;
            m.save(&self.store, false)?;
        }
        if !m.visibility_notified {
            tokio::time::timeout_at(deadline, client.notify(&paths))
                .await
                .map_err(|_| "Timed out waiting for Jellyfin to index the download")??;
            // Polling and restart recovery reuse this successful notification.
            // A failed notification remains false and can be retried explicitly.
            m.visibility_notified = true;
            m.save(&self.store, false)?;
        }
        let remaining = PollConfig {
            timeout: deadline.saturating_duration_since(tokio::time::Instant::now()),
            ..self.poll
        };
        wait_for_direct_visibility(pending, remaining, &self.stopping, |title, path| {
            let client = client.clone();
            async move { client.contains_audio(&title, &path).await }
        })
        .await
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

/// Wait for the already-published paths using the connector's bounded budget.
/// DownloadService runs post-download hooks in owned background tasks, after
/// transfer completion; these asynchronous waits never hold a transfer slot.
async fn wait_for_direct_visibility<F, Fut>(
    mut pending: Vec<(String, PathBuf)>,
    poll: PollConfig,
    stopping: &AtomicBool,
    mut contains: F,
) -> Result<(), String>
where
    F: FnMut(String, PathBuf) -> Fut,
    Fut: std::future::Future<Output = Result<bool, String>>,
{
    const MAX_DELAY: Duration = Duration::from_secs(30);
    const MAX_WAIT: Duration = Duration::from_secs(15 * 60);
    let deadline = tokio::time::Instant::now() + poll.timeout.min(MAX_WAIT);
    let mut delay = poll.interval.clamp(Duration::from_millis(1), MAX_DELAY);
    loop {
        if stopping.load(Ordering::SeqCst) {
            return Err("Jellyfin verification was interrupted".into());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err("Timed out waiting for Jellyfin to index the download".into());
        }
        let mut missing = Vec::new();
        for (title, path) in pending {
            if stopping.load(Ordering::SeqCst) {
                return Err("Jellyfin verification was interrupted".into());
            }
            if !tokio::time::timeout_at(deadline, contains(title.clone(), path.clone()))
                .await
                .map_err(|_| "Timed out waiting for Jellyfin to index the download")??
            {
                missing.push((title, path));
            }
        }
        if missing.is_empty() {
            return Ok(());
        }
        pending = missing;
        tokio::time::sleep_until((tokio::time::Instant::now() + delay).min(deadline)).await;
        delay = delay.saturating_mul(2).min(MAX_DELAY);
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

/// Make sure Lidarr holds the album, adding it (monitored, nothing searched) when it
/// does not. Returns the release group id, or `None` when the event has no album to look
/// up (the scan then goes ahead as before).
pub(crate) async fn ensure_album_in_lidarr(
    client: &LidarrClient,
    album: &AlbumMeta,
) -> Result<Option<String>, String> {
    let known = album
        .musicbrainz_release_group_id
        .clone()
        .filter(|id| !id.is_empty());
    if let Some(id) = &known {
        if client.album_by_release_group(id).await?.in_lidarr {
            return Ok(known);
        }
    }
    let (Some(artist), Some(title)) = (album.artist.as_deref(), album.album.as_deref()) else {
        return Ok(known);
    };
    let wanted = burrata_core::matching::normalize(title);
    let wanted_artist = burrata_core::matching::normalize(artist);
    let items = client
        .album_lookup_raw(&format!("{artist} {title}"))
        .await?;
    let found = items.iter().find(|item| {
        let same_title = item["title"]
            .as_str()
            .is_some_and(|t| burrata_core::matching::normalize(t) == wanted);
        let same_artist = item["artist"]["artistName"]
            .as_str()
            .is_some_and(|a| burrata_core::matching::normalize(a) == wanted_artist);
        let group_matches = known
            .as_deref()
            .is_none_or(|id| item["foreignAlbumId"].as_str() == Some(id));
        same_title && same_artist && group_matches
    });
    let Some(item) = found else {
        return if known.is_some() {
            Ok(known)
        } else {
            Err(format!(
                "Lidarr does not know the album {artist} - {title}, so it cannot import the download."
            ))
        };
    };
    let group = item["foreignAlbumId"].as_str().map(str::to_owned);
    if item["id"].as_u64().unwrap_or(0) == 0 {
        client.add_album(item).await?;
    }
    Ok(group.or(known))
}

fn emit_status(events: &dyn EventSink, job_id: &str, status: ImportStatus, message: Option<&str>) {
    let payload: Value = json!({"jobId": job_id, "status": status, "message": message});
    let _ = burrata_core::event_sink::try_emit(events, STATUS_EVENT, payload);
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
enum Phase {
    Preparing,
    Ready,
    Submitting,
    Polling,
    Completed,
    Failed,
}

#[derive(Clone, Serialize, Deserialize)]
struct Manifest {
    id: String,
    event: PostDownloadEvent,
    settings: ConnectorSettings,
    files: Vec<Input>,
    phase: Phase,
    scan: Option<PathBuf>,
    #[serde(default)]
    stage_root: Option<Identity>,
    #[serde(default)]
    interrupted_staging: Vec<PathBuf>,
    command: Option<u64>,
    result: Option<Value>,
    #[serde(default)]
    notified: bool,
    /// The path-specific change notification succeeded; indexing may still be pending.
    #[serde(default)]
    visibility_notified: bool,
    /// Files Lidarr recognized when it refused an incomplete album; the user
    /// may choose to import them.
    #[serde(default)]
    partial: Option<usize>,
}

type Identity = (u64, u64);

fn identity(path: &Path) -> Option<Identity> {
    let _meta = safe_copy::regular(path).ok()??;
    #[cfg(unix)]
    {
        Some(safe_copy::identity(&_meta))
    }
    #[cfg(not(unix))]
    {
        None
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Input {
    job: String,
    queued: bool,
    source: PathBuf,
    original: Option<Identity>,
    #[serde(default)]
    binding: Option<safe_copy::Seal>,
    #[serde(default)]
    retire: Option<safe_copy::Retirement>,
    #[serde(default)]
    survivor: Option<safe_copy::Seal>,
    #[serde(default)]
    stage_cleanup: Option<safe_copy::Retirement>,
    asset: Option<String>,
    hash: String,
    staged: Option<PathBuf>,
    staged_id: Option<Identity>,
    confirmed: Option<PathBuf>,
    target_id: Option<Identity>,
    kept: bool,
    unresolved: bool,
    cleanup_failed: bool,
}

impl Input {
    fn new(job: &str, path: &Path, row: &Value) -> Self {
        let queued = !row.is_null();
        let source = row["source"]
            .as_str()
            .map(PathBuf::from)
            .unwrap_or_else(|| path.into());
        Self {
            job: job.into(),
            queued,
            original: identity(&source),
            binding: serde_json::from_value(row["seal"].clone()).ok(),
            retire: None,
            survivor: None,
            stage_cleanup: None,
            asset: row["asset"].as_str().map(String::from),
            hash: row["hash"].as_str().unwrap_or_default().to_owned(),
            staged: None,
            staged_id: None,
            confirmed: None,
            target_id: None,
            source,
            kept: true,
            unresolved: true,
            cleanup_failed: false,
        }
    }
    fn verify_source(&mut self) -> Result<(), String> {
        if self.binding.is_some() && safe_copy::seal(&self.source).ok() != self.binding {
            return Err("Publication changed".into());
        }
        let hash = safe_copy::digest(&self.source)?;
        if self.hash.is_empty() {
            self.hash = hash;
            self.asset = None
        } else if hash != self.hash {
            return Err("Download content changed".into());
        }
        Ok(())
    }
    fn staged_ok(&self) -> bool {
        self.staged.as_ref().is_some_and(|p| {
            identity(p) == self.staged_id && safe_copy::digest(p).ok().as_ref() == Some(&self.hash)
        })
    }
}

impl Manifest {
    fn new(event: PostDownloadEvent, settings: ConnectorSettings, files: Vec<Input>) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            event,
            settings,
            files,
            phase: Phase::Preparing,
            scan: None,
            stage_root: None,
            interrupted_staging: Vec::new(),
            command: None,
            result: None,
            notified: false,
            visibility_notified: false,
            partial: None,
        }
    }
    fn save(&self, store: &Store, done: bool) -> Result<(), String> {
        let jobs = self
            .files
            .iter()
            .filter(|f| f.queued)
            .map(|f| f.job.as_str())
            .collect::<Vec<_>>();
        store
            .checkpoint_handoff(
                &self.id,
                &jobs,
                &serde_json::to_string(self).map_err(|_| "Invalid import manifest")?,
                done,
            )
            .map_err(|_| "Could not checkpoint import. Files retained.".into())
    }
    fn terminal(&self) -> bool {
        matches!(self.phase, Phase::Completed | Phase::Failed)
    }
    fn plan_stage(&mut self) -> Result<(), String> {
        let sources = self
            .files
            .iter()
            .map(|f| f.source.clone())
            .collect::<Vec<_>>();
        let dir = common_dir(&sources).ok_or("No common source directory")?;
        let base = if self.settings.lidarr.staging_folder.is_empty() {
            dir.as_path()
        } else {
            Path::new(&self.settings.lidarr.staging_folder)
        };
        let private = base.join(format!("burrata-handoff-{}", uuid::Uuid::new_v4()));
        if let Some(prior) = self.scan.take() {
            self.interrupted_staging.push(prior);
        }
        let scan = private.join(scan_folder_name(&dir, self.event.album.artist.as_deref()));
        for f in &mut self.files {
            f.staged = Some(
                scan.join(
                    f.source
                        .strip_prefix(&dir)
                        .map_err(|_| "Invalid album path")?,
                ),
            );
        }
        self.scan = Some(scan);
        Ok(())
    }
    fn stage(&mut self, store: &Store) -> Result<(), String> {
        for file in &mut self.files {
            file.verify_source()?;
        }
        let fresh = self.scan.is_none();
        if fresh {
            self.plan_stage()?;
            self.save(store, false)?;
        }
        let private = self
            .scan
            .as_deref()
            .and_then(Path::parent)
            .ok_or("Missing scan plan")?
            .to_owned();
        let base = private.parent().ok_or("Missing staging directory")?;
        if fresh {
            safe_copy::directory(base, true)?;
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder
                .create(&private)
                .map_err(|_| "Could not reserve private staging")?;
            safe_copy::sync_dir(base)?;
            self.stage_root = safe_copy::dir_id(&private).ok();
            self.save(store, false)?;
        } else if self.stage_root.is_none() || safe_copy::dir_id(&private).ok() != self.stage_root {
            return Err("Interrupted staging directory changed. Review required.".into());
        }
        for index in 0..self.files.len() {
            self.files[index].verify_source()?;
            let source = self.files[index].source.clone();
            let target = self.files[index]
                .staged
                .clone()
                .ok_or("Missing staging target")?;
            let hash = self.files[index].hash.clone();
            if target
                .try_exists()
                .map_err(|_| "Cannot inspect staged file")?
            {
                let ticket = self.files[index]
                    .stage_cleanup
                    .as_ref()
                    .ok_or("Unowned handoff path")?;
                if ticket.path != target
                    || ticket.owner != safe_copy::seal(&target)?
                    || ticket.hash != hash
                    || safe_copy::digest(&target)? != hash
                {
                    return Err("Interrupted handoff changed. Review required.".into());
                }
            } else {
                // Record the exact inode before linking. A crash on either side
                // of the link resumes this plan without allocating a new tree.
                let input = fs::File::open(&source).map_err(|_| "Missing handoff source")?;
                if !safe_copy::publish_checked(input, &target, &hash, |seal| {
                    self.files[index].stage_cleanup =
                        seal.map(|s| safe_copy::Retirement::new(&target, &hash, s));
                    self.save(store, false)
                })? {
                    return Err("Occupied handoff path".into());
                }
            }
            self.files[index].staged_id = identity(&target);
            self.save(store, false)?;
        }
        self.phase = Phase::Ready;
        self.save(store, false)
    }
    fn scan_is_exclusive(&self) -> bool {
        let Some(scan) = self.scan.as_ref() else {
            return false;
        };
        if self.stage_root.is_some()
            && scan.parent().and_then(|p| safe_copy::dir_id(p).ok()) != self.stage_root
        {
            return false;
        }
        if safe_copy::directory(scan, false).is_err() || !self.files.iter().all(Input::staged_ok) {
            return false;
        }
        let mut pending = vec![scan.clone()];
        while let Some(dir) = pending.pop() {
            let Ok(entries) = fs::read_dir(dir) else {
                return false;
            };
            for entry in entries {
                let Ok(entry) = entry else { return false };
                let Ok(kind) = entry.file_type() else {
                    return false;
                };
                let path = entry.path();
                if kind.is_dir()
                    && self
                        .files
                        .iter()
                        .any(|f| f.staged.as_ref().is_some_and(|p| p.starts_with(&path)))
                {
                    pending.push(path)
                } else if !kind.is_file()
                    || !self.files.iter().any(|f| f.staged.as_ref() == Some(&path))
                {
                    return false;
                }
            }
        }
        true
    }

    fn clean_stage(&self) -> bool {
        let Some(root) = self.scan.as_ref().and_then(|s| s.parent()) else {
            return false;
        };
        let mut clean = true;
        for file in &self.files {
            let Some(path) = file.staged.as_ref().filter(|p| p.starts_with(root)) else {
                return false;
            };
            let Some(ticket) = file.stage_cleanup.as_ref().filter(|t| &t.path == path) else {
                clean = false;
                continue;
            };
            let survivor = if file.kept {
                Some(&file.source)
            } else {
                file.confirmed.as_ref()
            };
            let Some(survivor) = survivor else {
                clean = false;
                continue;
            };
            if !root.try_exists().unwrap_or(true) {
                continue;
            }
            if !path
                .parent()
                .is_some_and(|p| p.try_exists().unwrap_or(true))
            {
                continue;
            }
            let retire_stage = || {
                #[cfg(target_os = "macos")]
                if self.settings.lidarr.import_mode == ImportMode::Copy && file.kept {
                    return discard_macos_stage_copy(
                        root,
                        self.stage_root,
                        ticket,
                        survivor,
                        &file.hash,
                    );
                }
                safe_copy::seal(survivor)
                    .and_then(|seal| ticket.retire(survivor, &file.hash, &seal))
            };
            if retire_stage().is_err() {
                clean = false;
                continue;
            }
            for parent in path.ancestors().skip(1).take_while(|p| p.starts_with(root)) {
                if fs::remove_dir(parent).is_err() {
                    break;
                }
            }
        }
        clean && !root.try_exists().unwrap_or(true)
    }
}

/// macOS lacks the exclusive leases used for retiring an original. A sealed
/// handoff copy in our private staging root is disposable once the untouched
/// original is verified durable. No source name is removed by this path.
#[cfg(any(target_os = "macos", all(test, unix)))]
fn discard_macos_stage_copy(
    root: &Path,
    root_identity: Option<Identity>,
    ticket: &safe_copy::Retirement,
    survivor: &Path,
    hash: &str,
) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;

    let stage_is_owned = || {
        root_identity.is_some()
            && safe_copy::dir_id(root).ok() == root_identity
            && fs::symlink_metadata(root).is_ok_and(|metadata| metadata.mode() & 0o777 == 0o700)
    };
    if !ticket.path.starts_with(root)
        || survivor.starts_with(root)
        || ticket.hash != hash
        || !stage_is_owned()
    {
        return Err("Unsafe handoff copy cleanup".into());
    }

    let proof = safe_copy::seal(survivor)?;
    if ticket.owner.same_inode(survivor) {
        return Err("Handoff copy aliases its survivor".into());
    }
    safe_copy::durable(survivor, hash)?;
    if safe_copy::seal(survivor)? != proof || !stage_is_owned() {
        return Err("Handoff stage or survivor changed".into());
    }

    // If an earlier attempt already unlinked the copy, finish its directory
    // sync after rechecking the survivor. A replacement still needs the seal.
    let parent = ticket.path.parent().ok_or("Missing handoff parent")?;
    match safe_copy::regular(&ticket.path)? {
        Some(_) => safe_copy::remove_staging_entry(&ticket.path, Some(&ticket.owner), hash),
        None => safe_copy::sync_dir(parent),
    }
}

#[cfg(all(test, unix))]
mod macos_stage_cleanup_tests {
    use super::*;

    #[test]
    fn owned_stage_copy_checks_survivor_and_is_retryable() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let root = base.join("stage");
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let staged = root.join("copy");
        let survivor = base.join("original");
        fs::write(&staged, b"content").unwrap();
        let hash = safe_copy::digest(&staged).unwrap();
        let root_identity = Some(safe_copy::dir_id(&root).unwrap());
        let ticket = safe_copy::Retirement::new(&staged, &hash, safe_copy::seal(&staged).unwrap());
        let cleanup = || discard_macos_stage_copy(&root, root_identity, &ticket, &survivor, &hash);

        assert!(cleanup().is_err());
        assert!(staged.is_file());
        fs::hard_link(&staged, &survivor).unwrap();
        assert!(cleanup().is_err());
        assert!(staged.is_file());
        fs::remove_file(&survivor).unwrap();
        fs::write(&survivor, b"changed").unwrap();
        assert!(cleanup().is_err());
        assert!(staged.is_file());
        fs::write(&survivor, b"content").unwrap();
        let replacement = root.join("replacement");
        fs::write(&replacement, b"content").unwrap();
        assert_ne!(
            safe_copy::identity(&fs::metadata(&replacement).unwrap()),
            safe_copy::identity(&fs::metadata(&staged).unwrap()),
        );
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(cleanup().is_err());
        assert!(staged.is_file());
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        cleanup().unwrap();
        cleanup().unwrap();
        assert!(!staged.exists());
        assert_eq!(fs::read(&survivor).unwrap(), b"content");

        fs::rename(replacement, &staged).unwrap();
        assert!(cleanup().is_err());
        assert!(staged.is_file());
    }
}

/// The folder name Lidarr scans. Lidarr identifies the artist from the folder
/// name first ("Unknown Artist" otherwise), so it is "Artist - Album": the
/// artist from the download's metadata, else the parent (artist) folder.
fn scan_folder_name(dir: &Path, artist: Option<&str>) -> String {
    let album = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "album".into());
    let artist = artist
        .map(str::to_owned)
        .or_else(|| {
            dir.parent()
                .and_then(Path::file_name)
                .map(|n| n.to_string_lossy().into_owned())
        })
        .unwrap_or_default();
    let artist = artist.replace(['/', '\\', '\0'], "-");
    let artist = artist.trim();
    if artist.is_empty() || album.to_lowercase().starts_with(&artist.to_lowercase()) {
        album
    } else {
        format!("{artist} - {album}")
    }
}

fn temporary_path(path: &Path) -> bool {
    path.components().any(|part| {
        let name = part.as_os_str().to_string_lossy();
        name.starts_with("burrata-handoff-") || name == ".burrata-staging"
    })
}

fn extra_target(m: &Manifest, file: &Input) -> Result<PathBuf, String> {
    let extras = Path::new(&m.settings.extras_folder);
    if file.source.starts_with(extras) {
        return Ok(file.source.clone());
    }
    let staging = &m.settings.lidarr.staging_folder;
    let relative = if !staging.is_empty() && file.source.starts_with(staging) {
        file.source
            .strip_prefix(staging)
            .map_err(|_| "Invalid extras path")?
    } else {
        Path::new(file.source.file_name().ok_or("Missing track name")?)
    };
    let wanted = extras.join(relative);
    if temporary_path(&wanted) {
        return Err("The extras destination is temporary".into());
    }
    safe_copy::directory(wanted.parent().ok_or("Missing extras directory")?, true)?;
    let stem = wanted
        .file_stem()
        .ok_or("Missing track name")?
        .to_string_lossy();
    let ext = wanted
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    for n in 1..=200 {
        let target = if n == 1 {
            wanted.clone()
        } else {
            wanted.with_file_name(format!("{stem} ({n}){ext}"))
        };
        if safe_copy::regular(&target)?.is_none()
            && safe_copy::copy(&file.source, &target, &file.hash)?
        {
            return Ok(target);
        }
        if safe_copy::digest(&target)? == file.hash {
            return Ok(target);
        }
    }
    Err("No free extras name".into())
}

fn direct_target(store: &Store, m: &Manifest, file: &Input) -> Result<PathBuf, String> {
    let root = Path::new(&m.settings.direct_library_folder);
    if !file.source.starts_with(root) || temporary_path(&file.source) {
        return Err("The download was not published in the configured music library".into());
    }
    if !file.queued || file.binding.is_none() || !registered(store, file, &file.source)? {
        return Err("The download is no longer owned by this import".into());
    }
    Ok(file.source.clone())
}

fn verified_pair(file: &Input, target: &Path) -> bool {
    file.original.is_some()
        && file.target_id.is_some()
        && file.original != file.target_id
        && safe_copy::digest(&file.source).ok().as_ref() == Some(&file.hash)
        && safe_copy::digest(target).ok().as_ref() == Some(&file.hash)
        && identity(&file.source) == file.original
        && identity(target) == file.target_id
}

fn registered(store: &Store, file: &Input, path: &Path) -> Result<bool, String> {
    let path = path.to_str().ok_or("Invalid download path")?;
    let job = store.get_job(&file.job)?;
    Ok(job.state == "completed"
        && job.output_path.as_deref() == Some(path)
        && store.get_asset_by_path(path)?.is_some_and(|a| {
            Some(&a.id) == file.asset.as_ref()
                && a.hash == file.hash
                && a.path == path
                && a.track.provenance["publicationJobId"] == file.job
        }))
}

fn reconcile_file(
    store: &Store,
    m: &Manifest,
    i: usize,
    held: &[PathBuf],
    lidarr: bool,
    extras: bool,
) -> Result<Input, String> {
    let mut file = m.files[i].clone();
    file.unresolved = true;
    file.cleanup_failed = false;
    // Crash after commit: never delete a name which may have since been reused.
    if let Some(path) = &file.confirmed {
        if file.asset.is_some()
            && registered(store, &file, path)?
            && safe_copy::digest(path)? == file.hash
        {
            file.kept = !matches!(safe_copy::regular(&file.source), Ok(None));
            if path != &file.source && m.settings.retires_source() {
                file.cleanup_failed = true;
                if let (Some(ticket), Some(seal)) = (&file.retire, &file.survivor) {
                    if ticket.retire(path, &file.hash, seal).is_ok() {
                        file.kept = false;
                        file.cleanup_failed = false;
                    }
                }
            }
            file.unresolved = false;
            return Ok(file);
        }
    }
    file.confirmed = None;
    file.target_id = None;
    file.verify_source()?;
    let target = if m.settings.direct_library() {
        direct_target(store, m, &file)?
    } else if extras {
        extra_target(m, &file)?
    } else if lidarr {
        let size = fs::metadata(&file.source)
            .map_err(|_| "Missing download")?
            .len();
        let Some(path) = held.iter().find(|p| {
            safe_copy::regular(p)
                .ok()
                .flatten()
                .is_some_and(|meta| meta.len() == size)
                && !m
                    .files
                    .iter()
                    .any(|f| f.source == **p || (f.original.is_some() && f.original == identity(p)))
                && safe_copy::digest(p).ok().as_ref() == Some(&file.hash)
        }) else {
            return Ok(file);
        };
        path.clone()
    } else {
        file.source.clone()
    };
    file.confirmed = Some(target.clone());
    file.target_id = identity(&target);
    file.unresolved = false;
    if target == file.source || !m.settings.retires_source() || m.phase != Phase::Completed {
        return Ok(file);
    }
    file.unresolved = true;
    let Some(asset) = &file.asset else {
        return Ok(file);
    };
    if !file.queued
        || file
            .source
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        || !registered(store, &file, &file.source)?
        || !verified_pair(&file, &target)
        || m.files
            .iter()
            .any(|f| f.original == file.target_id || f.staged_id == file.target_id)
    {
        return Ok(file);
    }
    let _permit = store.try_library_write()?;
    let owner = file.binding.clone().ok_or("Missing publication binding")?;
    if safe_copy::seal(&file.source)? != owner {
        return Err("Published source changed".into());
    }
    file.retire = Some(safe_copy::Retirement::new(&file.source, &file.hash, owner));
    file.survivor = Some(safe_copy::seal(&target)?);
    safe_copy::durable(&target, &file.hash)?;
    let mut intent = m.clone();
    intent.files[i] = file.clone();
    intent.save(store, false)?;
    if !verified_pair(&file, &target) {
        return Ok(file);
    }
    if store
        .commit_import_move(
            asset,
            &file.hash,
            file.source.to_str().ok_or("Invalid source")?,
            target.to_str().ok_or("Invalid destination")?,
            &file.job,
        )
        .is_err()
    {
        return Ok(file);
    }
    file.unresolved = false;
    file.cleanup_failed = true;
    if registered(store, &file, &target).unwrap_or(false)
        && file
            .retire
            .as_ref()
            .unwrap()
            .retire(&target, &file.hash, file.survivor.as_ref().unwrap())
            .is_ok()
    {
        file.kept = false;
        file.cleanup_failed = false;
    }
    Ok(file)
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

#[cfg(test)]
mod tests {
    #[tokio::test(start_paused = true)]
    async fn direct_visibility_accepts_a_late_index_with_bounded_backoff() {
        use super::*;
        let started = tokio::time::Instant::now();
        let mut observed = Vec::new();
        wait_for_direct_visibility(
            vec![("Fixture".into(), PathBuf::from("/music/fixture.flac"))],
            PollConfig::default(),
            &AtomicBool::new(false),
            |_, _| {
                let elapsed = started.elapsed().as_secs();
                observed.push(elapsed);
                std::future::ready(Ok(elapsed >= 80))
            },
        )
        .await
        .unwrap();
        // The former 45-second deadline loses this download. No real-time sleep
        // or real provider is used; after 30 seconds the interval remains capped.
        assert_eq!(observed, [0, 2, 6, 14, 30, 60, 90]);
        assert_eq!(started.elapsed(), Duration::from_secs(90));
    }

    #[tokio::test(start_paused = true)]
    async fn direct_visibility_times_out_and_interrupts_without_spinning() {
        use super::*;
        let started = tokio::time::Instant::now();
        let mut checks = 0;
        let result = wait_for_direct_visibility(
            vec![("Fixture".into(), PathBuf::from("/music/fixture.flac"))],
            PollConfig {
                interval: Duration::from_secs(2),
                timeout: Duration::from_secs(70),
            },
            &AtomicBool::new(false),
            |_, _| {
                checks += 1;
                std::future::ready(Ok(false))
            },
        )
        .await;
        assert!(result.unwrap_err().contains("Timed out"));
        assert_eq!(started.elapsed(), Duration::from_secs(70));
        assert_eq!(checks, 6);

        let stop = AtomicBool::new(false);
        let (result, ()) = tokio::join!(
            wait_for_direct_visibility(
                vec![("Fixture".into(), PathBuf::from("/music/fixture.flac"))],
                PollConfig::default(),
                &stop,
                |_, _| std::future::ready(Ok(false)),
            ),
            async {
                tokio::time::sleep(Duration::from_secs(5)).await;
                stop.store(true, Ordering::SeqCst);
            },
        );
        assert!(result.unwrap_err().contains("interrupted"));
        assert_eq!(started.elapsed(), Duration::from_secs(76));
    }

    #[tokio::test(start_paused = true)]
    async fn direct_visibility_budget_includes_an_unanswered_probe() {
        use super::*;
        let started = tokio::time::Instant::now();
        let result = wait_for_direct_visibility(
            vec![("Fixture".into(), PathBuf::from("/music/fixture.flac"))],
            PollConfig {
                interval: Duration::from_secs(2),
                timeout: Duration::from_secs(70),
            },
            &AtomicBool::new(false),
            |_, _| std::future::pending::<Result<bool, String>>(),
        )
        .await;
        assert!(result.unwrap_err().contains("Timed out"));
        assert_eq!(started.elapsed(), Duration::from_secs(70));
    }

    #[test]
    fn the_scan_folder_names_the_artist_for_lidarr() {
        use std::path::Path;
        let dir = Path::new("/music/Rita Payés/In New York (2019)");
        assert_eq!(
            super::scan_folder_name(dir, Some("Rita Payés")),
            "Rita Payés - In New York (2019)"
        );
        // Without metadata the artist folder above the album is used.
        assert_eq!(
            super::scan_folder_name(dir, None),
            "Rita Payés - In New York (2019)"
        );
        // A name that already starts with the artist is kept.
        assert_eq!(
            super::scan_folder_name(Path::new("/m/Rita Payés - In New York"), Some("Rita Payés")),
            "Rita Payés - In New York"
        );
        assert_eq!(super::scan_folder_name(Path::new("album"), None), "album");
    }

    use super::*;

    #[cfg(unix)]
    #[test]
    fn checked_pair_rejects_same_content_replacement_and_links() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let src = dir.join("source");
        let dst = dir.join("target");
        fs::write(&src, b"audio").unwrap();
        fs::write(&dst, b"audio").unwrap();
        let mut input = Input::new("job", &src, &Value::Null);
        input.verify_source().unwrap();
        input.target_id = identity(&dst);
        assert!(verified_pair(&input, &dst));
        fs::rename(&dst, dir.join("old")).unwrap();
        fs::write(&dst, b"audio").unwrap();
        assert!(!verified_pair(&input, &dst));
        fs::remove_file(&dst).unwrap();
        fs::hard_link(&src, &dst).unwrap();
        input.target_id = identity(&dst);
        assert!(!verified_pair(&input, &dst));
        fs::remove_file(&dst).unwrap();
        std::os::unix::fs::symlink(&src, &dst).unwrap();
        assert!(!verified_pair(&input, &dst));
        assert_eq!(fs::read(src).unwrap(), b"audio");
    }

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
