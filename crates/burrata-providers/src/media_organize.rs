//! Copy-based organization of managed downloads and recovery of interrupted moves.
use super::*;
use crate::models::{
    AudioFacts, Candidate, Chapter, DownloadLayout, DownloadPlaylistContext, LocalAsset, Settings,
    Track,
};
use crate::{storage::DownloadMoveCommitError, Store};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex as StdMutex, OnceLock},
};
use uuid::Uuid;

pub use burrata_core::download_organize::OrganizeEntry;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OrganizePreview {
    /// Canonical root used to generate both groups of paths in this preview.
    #[serde(skip)]
    pub root: PathBuf,
    rows: Vec<DownloadMovePreview>,
    undo_rows: Vec<DownloadMovePreview>,
}

pub fn preview(
    store: &Store,
    settings: &Settings,
    is_playing: impl Fn(&LocalAsset) -> bool,
) -> Result<OrganizePreview, String> {
    let root = canonical_root(settings)?;
    let assets = store.list_assets()?;
    let jobs = store.list_jobs()?;
    let mut playlists = HashMap::new();
    let mut active = std::collections::HashSet::new();
    for job in jobs {
        if crate::storage::download_move_job_is_active(&job.state) {
            active.insert(job.id.clone());
        }
        if let Some(playlist) = job.playlist_context {
            playlists.insert(job.id, playlist);
        }
    }
    let mut blocked = HashMap::new();
    for asset in &assets {
        let Some(job) = asset.track.provenance["publicationJobId"].as_str() else {
            continue;
        };
        if active.contains(job) {
            blocked.insert(asset.id.as_str(), DownloadMoveStatus::DownloadActive);
        } else if is_playing(asset) {
            blocked.insert(asset.id.as_str(), DownloadMoveStatus::Playing);
        }
    }
    let mut rows = preview_download_moves_for_layout(
        settings,
        &assets,
        settings.download_layout,
        &playlists,
        true,
    )?;
    for row in &mut rows {
        if row.status == DownloadMoveStatus::Ready {
            if let Some(status) = blocked.remove(row.asset_id.as_str()) {
                row.status = status;
            }
        }
    }
    let assets_by_id: HashMap<_, _> = assets
        .iter()
        .map(|asset| (asset.id.as_str(), asset))
        .collect();
    let assets_by_path: std::collections::HashSet<_> =
        assets.iter().map(|asset| asset.path.as_str()).collect();
    let undo_rows = store
        .last_download_organize_entries(root.to_string_lossy().as_ref())?
        .into_iter()
        .map(|entry| {
            let request = entry.request;
            let source = Path::new(&request.destination_path);
            let target = Path::new(&request.source_path);
            let asset = assets_by_id
                .get(request.asset_id.as_str())
                .filter(|asset| asset.path == request.destination_path && asset.hash == entry.hash);
            let status =
                if asset.is_none() || !source.starts_with(&root) || !target.starts_with(&root) {
                    DownloadMoveStatus::MissingOrUnsafeSource
                } else if file_is_missing(source) {
                    DownloadMoveStatus::MissingSource
                } else if !regular_confined_file(&root, source) {
                    DownloadMoveStatus::MissingOrUnsafeSource
                } else if !target
                    .parent()
                    .is_some_and(|parent| download_move_parent_is_safe(&root, parent))
                {
                    DownloadMoveStatus::UnsafeDestination
                } else if !file_is_missing(target) {
                    DownloadMoveStatus::DestinationOccupied
                } else if assets_by_path.contains(request.source_path.as_str()) {
                    DownloadMoveStatus::DestinationRegistered
                } else if let Some(asset) = asset {
                    if asset.track.provenance["publicationJobId"]
                        .as_str()
                        .is_some_and(|job| active.contains(job))
                    {
                        DownloadMoveStatus::DownloadActive
                    } else if is_playing(asset) {
                        DownloadMoveStatus::Playing
                    } else {
                        DownloadMoveStatus::Ready
                    }
                } else {
                    DownloadMoveStatus::MissingOrUnsafeSource
                };
            DownloadMovePreview {
                asset_id: request.asset_id,
                source_path: request.destination_path,
                destination_path: Some(request.source_path),
                status,
            }
        })
        .collect();
    Ok(OrganizePreview {
        root,
        rows,
        undo_rows,
    })
}

fn canonical_root(settings: &Settings) -> Result<PathBuf, String> {
    if settings.music_directory.trim().is_empty() {
        return Err("Choose a music directory before organizing downloads".into());
    }
    let root = fs::canonicalize(&settings.music_directory).map_err(|error| error.to_string())?;
    if !root.is_dir() {
        return Err("The configured music directory is not a directory".into());
    }
    Ok(root)
}

#[derive(Clone, Copy)]
enum MovePhase {
    CopyFlushed,
    CopyPublished,
    DatabaseCommitted,
}

enum MoveResult {
    Moved,
    CleanupPending(String),
    Busy,
    Cancelled,
}

struct MovePaths {
    stage: PathBuf,
    source: PathBuf,
    target: PathBuf,
    source_proof: PathBuf,
    copy: PathBuf,
    target_proof: PathBuf,
}

fn journal_root(root: &Path) -> PathBuf {
    root.join(".burrata-staging").join("organize-moves")
}

impl MovePaths {
    fn new(root: &Path, id: Uuid, entry: &OrganizeEntry) -> Result<Self, String> {
        if Path::new(&entry.root) != root {
            return Err("The organize log belongs to a different music directory".into());
        }
        let journal = DownloadMoveJournal {
            request: entry.request.clone(),
            hash: entry.hash.clone(),
        };
        let (source, target) = verify_download_move_paths(root, &journal)?;
        let prefix = format!(".burrata-organize-{id}");
        Ok(Self {
            stage: journal_root(root).join(id.to_string()),
            source_proof: source.with_file_name(format!("{prefix}.source")),
            copy: target.with_file_name(format!("{prefix}.copy")),
            target_proof: target.with_file_name(format!("{prefix}.proof")),
            source,
            target,
        })
    }

    fn cleanup(&self) -> Result<(), String> {
        for path in [&self.copy, &self.target_proof, &self.source_proof] {
            remove_stage_file(path)?;
        }
        sync_move_directory(self.source.parent().unwrap())?;
        sync_move_directory(self.target.parent().unwrap())?;
        remove_stage_file(&self.stage.join("organize.json"))?;
        fs::remove_dir(&self.stage).map_err(|error| error.to_string())?;
        sync_move_directory(self.stage.parent().unwrap())
    }
}

fn remove_stage_file(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

fn write_journal(stage: &Path, entry: &OrganizeEntry) -> Result<(), String> {
    let mut temp = tempfile::NamedTempFile::new_in(stage).map_err(|error| error.to_string())?;
    serde_json::to_writer(temp.as_file_mut(), entry).map_err(|error| error.to_string())?;
    temp.as_file()
        .sync_all()
        .map_err(|error| error.to_string())?;
    temp.persist_noclobber(stage.join("organize.json"))
        .map_err(|error| error.to_string())?;
    sync_move_directory(stage)
}

fn same_regular_file(root: &Path, path: &Path, proof: &Path) -> bool {
    regular_confined_file(root, path)
        && regular_confined_file(root, proof)
        && same_file::is_same_file(path, proof).unwrap_or(false)
}

fn file_is_missing(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

fn copy_verified(
    input: &mut File,
    output: &mut File,
    hash: &str,
    cancel: &AtomicBool,
) -> Result<bool, String> {
    let mut bytes = vec![0; 256 * 1024];
    let mut digest = Sha256::new();
    loop {
        if cancel.load(Ordering::Acquire) {
            return Ok(false);
        }
        let len = input.read(&mut bytes).map_err(|error| error.to_string())?;
        if len == 0 {
            break;
        }
        output
            .write_all(&bytes[..len])
            .map_err(|error| error.to_string())?;
        digest.update(&bytes[..len]);
    }
    if !format!("{:x}", digest.finalize()).eq_ignore_ascii_case(hash) {
        return Err("The download file changed after registration".into());
    }
    output
        .set_permissions(
            input
                .metadata()
                .map_err(|error| error.to_string())?
                .permissions(),
        )
        .map_err(|error| error.to_string())?;
    output.sync_all().map_err(|error| error.to_string())?;
    Ok(true)
}

fn apply(
    store: &Store,
    root: &Path,
    entry: &OrganizeEntry,
    cancel: &AtomicBool,
    busy: impl Fn() -> bool,
    checkpoint: impl Fn(MovePhase),
) -> Result<MoveResult, String> {
    let _guard = DOWNLOAD_MOVE_LOCK
        .lock()
        .map_err(|error| error.to_string())?;
    let _permit = store.try_library_write()?;
    if cancel.load(Ordering::Acquire) {
        return Ok(MoveResult::Cancelled);
    }
    if busy() {
        return Ok(MoveResult::Busy);
    }
    let request = &entry.request;
    store.preflight_download_move(
        &request.asset_id,
        &entry.hash,
        &request.source_path,
        &request.destination_path,
    )?;
    let id = Uuid::new_v4();
    let paths = MovePaths::new(root, id, entry)?;
    if !regular_confined_file(root, &paths.source) || !file_is_missing(&paths.target) {
        return Err("The source or destination changed after preview".into());
    }
    create_confined_directory(root, paths.target.parent().unwrap())?;
    create_confined_directory(root, &paths.stage)?;
    write_journal(&paths.stage, entry)?;
    sync_move_ancestors(paths.stage.parent().unwrap(), root)?;

    let prepared = (|| -> Result<MoveResult, String> {
        fs::hard_link(&paths.source, &paths.source_proof).map_err(|error| error.to_string())?;
        if !same_regular_file(root, &paths.source, &paths.source_proof) {
            return Err("The original download changed during the move".into());
        }
        sync_move_directory(paths.source.parent().unwrap())?;
        let mut input = File::open(&paths.source_proof).map_err(|error| error.to_string())?;
        let mut temp = tempfile::Builder::new()
            .prefix(paths.copy.file_name().unwrap())
            .rand_bytes(0)
            .tempfile_in(paths.target.parent().unwrap())
            .map_err(|error| error.to_string())?;
        if !copy_verified(&mut input, temp.as_file_mut(), &entry.hash, cancel)? {
            return Ok(MoveResult::Cancelled);
        }
        checkpoint(MovePhase::CopyFlushed);
        if cancel.load(Ordering::Acquire) {
            return Ok(MoveResult::Cancelled);
        }
        if busy() {
            return Ok(MoveResult::Busy);
        }
        if !same_regular_file(root, &paths.source, &paths.source_proof) {
            return Err("The original download changed during the move".into());
        }
        fs::hard_link(temp.path(), &paths.target_proof).map_err(|error| error.to_string())?;
        sync_move_directory(paths.target.parent().unwrap())?;
        temp.persist_noclobber(&paths.target)
            .map_err(|error| error.to_string())?;
        sync_move_ancestors(paths.target.parent().unwrap(), root)?;
        Ok(MoveResult::Moved)
    })();
    if !matches!(prepared, Ok(MoveResult::Moved)) {
        // Even a failed publication may have created the destination before
        // failing to sync it. Reconcile it under the same recovery rules.
        if same_regular_file(root, &paths.target, &paths.target_proof) {
            return Err("The staged move needs recovery".into());
        }
        paths.cleanup()?;
        return prepared;
    }
    checkpoint(MovePhase::CopyPublished);
    if cancel.load(Ordering::Acquire) {
        rollback(root, &paths, entry)?;
        return Ok(MoveResult::Cancelled);
    }
    if busy() {
        rollback(root, &paths, entry)?;
        return Ok(MoveResult::Busy);
    }
    match finish(store, root, &paths, entry, busy, checkpoint) {
        Ok(()) => Ok(MoveResult::Moved),
        Err(error) => {
            // The move still counts when only post-commit cleanup is pending.
            let moved = store
                .get_asset_by_id(&request.asset_id)?
                .is_some_and(|asset| {
                    asset.path == request.destination_path && asset.hash == entry.hash
                });
            if moved {
                Ok(MoveResult::CleanupPending(error))
            } else {
                Err(error)
            }
        }
    }
}

fn rollback(root: &Path, paths: &MovePaths, entry: &OrganizeEntry) -> Result<(), String> {
    if !same_regular_file(root, &paths.source, &paths.source_proof)
        || hash_file(&paths.source)? != entry.hash
    {
        return Err("The original download changed; the staged copy was kept for review".into());
    }
    if same_regular_file(root, &paths.target, &paths.target_proof) {
        fs::remove_file(&paths.target).map_err(|error| error.to_string())?;
        sync_move_directory(paths.target.parent().unwrap())?;
    }
    paths.cleanup()
}

fn finish(
    store: &Store,
    root: &Path,
    paths: &MovePaths,
    entry: &OrganizeEntry,
    busy: impl Fn() -> bool,
    checkpoint: impl Fn(MovePhase),
) -> Result<(), String> {
    let request = &entry.request;
    let registered = store
        .get_asset_by_id(&request.asset_id)?
        .ok_or("The moved download is no longer registered")?;
    let committed = registered.path == request.destination_path && registered.hash == entry.hash;
    let owned_target = same_regular_file(root, &paths.target, &paths.target_proof);
    if !regular_confined_file(root, &paths.target)
        || hash_file(&paths.target)? != entry.hash
        || (!committed && !owned_target)
    {
        return Err("The organize destination could not be verified".into());
    }
    if !committed {
        match store.commit_download_move_with_log(
            &request.asset_id,
            &entry.hash,
            &request.source_path,
            &request.destination_path,
            Some(entry),
        ) {
            Ok(()) => {}
            Err(DownloadMoveCommitError::Rejected(error)) => {
                rollback(root, paths, entry)?;
                return Err(error);
            }
            Err(DownloadMoveCommitError::Uncertain(error)) => {
                return Err(format!("Organize move needs recovery: {error}"))
            }
        }
    }
    checkpoint(MovePhase::DatabaseCommitted);
    if busy() {
        return Err("The original is still in use. Cleanup will be retried.".into());
    }
    if same_regular_file(root, &paths.source, &paths.source_proof)
        && hash_file(&paths.source)? == entry.hash
    {
        fs::remove_file(&paths.source).map_err(|error| error.to_string())?;
        sync_move_directory(paths.source.parent().unwrap())?;
    }
    // A changed occupant at the original location belongs to the user.
    paths.cleanup()
}

pub fn recover(
    store: &Store,
    root: &Path,
    is_playing: impl Fn(&LocalAsset) -> bool,
) -> Result<Vec<String>, String> {
    let _guard = DOWNLOAD_MOVE_LOCK
        .lock()
        .map_err(|error| error.to_string())?;
    let _permit = store.try_library_write()?;
    let dir = journal_root(root);
    if !download_move_parent_is_safe(root, &dir) {
        return Err("The organize journal directory is unsafe".into());
    }
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.to_string()),
    };
    let mut errors = Vec::new();
    for directory in entries {
        let result = (|| -> Result<(), String> {
            let directory = directory.map_err(|error| error.to_string())?;
            let Ok(id) = directory.file_name().to_string_lossy().parse::<Uuid>() else {
                return Ok(());
            };
            let journal = directory.path().join("organize.json");
            if !directory
                .file_type()
                .map_err(|error| error.to_string())?
                .is_dir()
                || file_is_missing(&journal)
            {
                return Ok(());
            }
            let metadata = fs::symlink_metadata(&journal).map_err(|error| error.to_string())?;
            if !metadata.is_file() || metadata.len() > 16 * 1024 {
                return Err("Invalid organize journal".into());
            }
            let entry: OrganizeEntry =
                serde_json::from_slice(&fs::read(journal).map_err(|error| error.to_string())?)
                    .map_err(|error| error.to_string())?;
            // Live work takes this guard before the move mutex. Recovery
            // already holds the move mutex, so it may only try the guard.
            let _retag_guard = asset_retag_mutex(&entry.request.asset_id)
                .try_lock_owned()
                .map_err(|_| "A pending organize move is being retagged")?;
            let paths = MovePaths::new(root, id, &entry)?;
            let asset = store
                .get_asset_by_id(&entry.request.asset_id)?
                .ok_or("The moved download is no longer registered")?;
            if is_playing(&asset) {
                return Err("A pending organize move is currently playing".into());
            }
            if asset.path == entry.request.source_path
                && asset.hash == entry.hash
                && !same_regular_file(root, &paths.target, &paths.target_proof)
                && regular_confined_file(root, &paths.source)
                && hash_file(&paths.source)? == entry.hash
            {
                return paths.cleanup();
            }
            finish(store, root, &paths, &entry, || is_playing(&asset), |_| ())
        })();
        if let Err(error) = result {
            errors.push(error);
        }
    }
    Ok(errors)
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OrganizeProgress {
    id: Uuid,
    undo: bool,
    running: bool,
    cancelled: bool,
    total: usize,
    moved: usize,
    skipped: usize,
    issues: Vec<String>,
}

struct ActiveJob {
    progress: OrganizeProgress,
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
pub struct OrganizeJobs(
    StdMutex<Option<ActiveJob>>,
    StdMutex<Option<tokio::task::JoinHandle<()>>>,
    AtomicBool,
);

impl OrganizeJobs {
    fn update(&self, f: impl FnOnce(&mut OrganizeProgress)) {
        if let Ok(mut job) = self.0.lock() {
            if let Some(job) = job.as_mut() {
                f(&mut job.progress);
            }
        }
    }
}

fn active_download(store: &Store, asset: &LocalAsset) -> bool {
    asset.track.provenance["publicationJobId"]
        .as_str()
        .and_then(|id| store.get_job(id).ok())
        .is_some_and(|job| crate::storage::download_move_job_is_active(&job.state))
}

/// Whether a playback snapshot shows `asset` as the current track.
pub fn snapshot_plays_asset(snapshot: &serde_json::Value, asset: &LocalAsset) -> bool {
    if !matches!(
        snapshot["status"].as_str(),
        Some("playing" | "paused" | "buffering" | "resolving")
    ) {
        return false;
    }
    if let Some(id) = snapshot["quality"]["assetId"].as_str() {
        return id == asset.id;
    }
    snapshot["track"]["assetId"].as_str() == Some(asset.id.as_str())
        || snapshot["track"]["localPath"].as_str() == Some(asset.path.as_str())
        || snapshot["trackId"].as_str() == Some(asset.track.id.as_str())
        || snapshot["track"]["id"].as_str() == Some(asset.track.id.as_str())
}

/// Whether an asset is playing now. The host supplies it (the desktop reads
/// its playback snapshot, the daemon its playback service).
pub type PlayingProbe = Arc<dyn Fn(&LocalAsset) -> bool + Send + Sync>;

/// What a batch needs from its host.
#[derive(Clone)]
pub struct OrganizeHost {
    pub store: Arc<Store>,
    pub events: Arc<dyn burrata_core::event_sink::EventSink>,
    pub is_playing: PlayingProbe,
    /// Grant a webview read access to a file that was just moved (a no-op
    /// on a headless host).
    pub allow_asset_file: Arc<dyn Fn(&Path) + Send + Sync>,
}

impl OrganizeJobs {
    /// Preview of what organizing would move and what undo would restore.
    pub async fn preview(host: &OrganizeHost) -> Result<OrganizePreview, String> {
        let store = host.store.clone();
        let is_playing = host.is_playing.clone();
        tokio::task::spawn_blocking(move || preview(&store, &store.settings()?, |a| is_playing(a)))
            .await
            .map_err(|error| error.to_string())?
    }

    /// Start a batch in the background; one runs at a time.
    pub fn start(
        self: &Arc<Self>,
        host: OrganizeHost,
        selection: Option<Vec<DownloadMoveRequest>>,
        undo: bool,
    ) -> Result<OrganizeProgress, String> {
        let mut worker = self.1.lock().map_err(|e| e.to_string())?;
        if self.2.load(Ordering::Acquire) {
            return Err("Organization is stopping".into());
        }
        let jobs = self.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = OrganizeProgress {
            id: Uuid::new_v4(),
            undo,
            running: true,
            cancelled: false,
            total: selection.as_ref().map_or(0, Vec::len),
            moved: 0,
            skipped: 0,
            issues: Vec::new(),
        };
        {
            let mut active = jobs.0.lock().map_err(|error| error.to_string())?;
            if active.as_ref().is_some_and(|job| job.progress.running) {
                return Err("A download organization is already running".into());
            }
            *active = Some(ActiveJob {
                progress: progress.clone(),
                cancel: cancel.clone(),
            });
        }
        let id = progress.id;
        *worker = Some(tokio::spawn(async move {
            if let Err(error) = run_batch(&host, &jobs, &cancel, id, selection, undo).await {
                jobs.update(|progress| progress.issues.push(error));
            }
            jobs.update(|progress| {
                progress.cancelled = cancel.load(Ordering::Acquire);
                progress.running = false;
            });
        }));
        Ok(progress)
    }

    pub async fn shutdown(&self) {
        self.2.store(true, Ordering::Release);
        let worker = self.1.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(active) = self.0.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            active.cancel.store(true, Ordering::Release);
        }
        if let Some(worker) = worker {
            let _ = worker.await;
        }
    }

    /// Progress of the latest batch.
    pub fn status(&self) -> Result<Option<OrganizeProgress>, String> {
        let active = self.0.lock().map_err(|error| error.to_string())?;
        Ok(active.as_ref().map(|job| job.progress.clone()))
    }

    /// Ask the batch `id` to stop after the current file.
    pub fn cancel(&self, id: Uuid) -> Result<(), String> {
        let active = self.0.lock().map_err(|error| error.to_string())?;
        if let Some(job) = active.as_ref().filter(|job| job.progress.id == id) {
            job.cancel.store(true, Ordering::Release);
        }
        Ok(())
    }
}

pub fn recover_current(
    store: &Store,
    is_playing: &dyn Fn(&LocalAsset) -> bool,
) -> Result<Vec<String>, String> {
    let settings = store.settings()?;
    if settings.music_directory.trim().is_empty() {
        return Ok(Vec::new());
    }
    let root = match fs::canonicalize(&settings.music_directory) {
        Ok(root) => root,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.to_string()),
    };
    recover(store, &root, |asset| is_playing(asset))
}

fn batch_plan(
    store: &Store,
    id: Uuid,
    selection: Option<Vec<DownloadMoveRequest>>,
    undo: bool,
) -> Result<(PathBuf, Vec<OrganizeEntry>, usize), String> {
    let settings = store.settings()?;
    let root = canonical_root(&settings)?;
    let root_text = root.to_string_lossy().into_owned();
    if undo {
        let mut entries = store.last_download_organize_entries(&root_text)?;
        for entry in &mut entries {
            entry.undo = true;
            std::mem::swap(
                &mut entry.request.source_path,
                &mut entry.request.destination_path,
            );
        }
        return Ok((root, entries, 0));
    }
    let selection = selection.ok_or("Preview the download moves before applying")?;
    let plan = preview(store, &settings, |_| false)?;
    let rows: HashMap<_, _> = plan
        .rows
        .into_iter()
        .map(|row| (row.asset_id.clone(), row))
        .collect();
    let mut seen = std::collections::HashSet::new();
    let mut entries = Vec::new();
    let mut skipped = 0;
    for request in selection {
        if !seen.insert(request.asset_id.clone()) {
            continue;
        }
        let eligible = rows.get(&request.asset_id).is_some_and(|row| {
            matches!(
                row.status,
                DownloadMoveStatus::Ready | DownloadMoveStatus::DownloadActive
            ) && row.source_path == request.source_path
                && row.destination_path.as_deref() == Some(request.destination_path.as_str())
        });
        if !eligible {
            skipped += 1;
            continue;
        }
        let Some(asset) = store.get_asset_by_id(&request.asset_id)? else {
            skipped += 1;
            continue;
        };
        entries.push(OrganizeEntry {
            batch_id: id,
            root: root_text.clone(),
            request,
            undo: false,
            hash: asset.hash,
        });
    }
    Ok((root, entries, skipped))
}

fn emit_asset_facts_updated(
    events: &dyn burrata_core::event_sink::EventSink,
    asset_id: &impl Serialize,
) {
    burrata_core::event_sink::emit(events, "asset-facts-updated", asset_id);
}

fn emit_sort_availability_updated(events: &dyn burrata_core::event_sink::EventSink) {
    burrata_core::event_sink::emit(events, "sort-availability-updated", &());
}

async fn run_batch(
    host: &OrganizeHost,
    jobs: &OrganizeJobs,
    cancel: &Arc<AtomicBool>,
    id: Uuid,
    selection: Option<Vec<DownloadMoveRequest>>,
    undo: bool,
) -> Result<(), String> {
    let store = host.store.clone();
    let events = host.events.as_ref();
    let _batch_permit = store.try_library_write()?;
    let planner_store = store.clone();
    let planner_playing = host.is_playing.clone();
    let (root, entries, skipped) = tokio::task::spawn_blocking(move || {
        let recovery = recover_current(&planner_store, &*planner_playing)?;
        if let Some(error) = recovery.into_iter().next() {
            return Err(format!(
                "Finish recovering the previous organize move first. {error}"
            ));
        }
        batch_plan(&planner_store, id, selection, undo)
    })
    .await
    .map_err(|error| error.to_string())??;
    jobs.update(|progress| {
        progress.total = entries.len() + skipped;
        progress.skipped = skipped;
        if skipped > 0 {
            progress
                .issues
                .push("Some sources or destinations changed after preview.".into());
        }
    });

    let mut retry = Vec::new();
    let mut entries = entries.into_iter();
    let mut retrying = false;
    let mut cleanup_pending = false;
    loop {
        if cancel.load(Ordering::Acquire) {
            break;
        }
        let Some(entry) = entries.next() else {
            if retrying || retry.is_empty() {
                break;
            }
            retrying = true;
            entries = std::mem::take(&mut retry).into_iter();
            continue;
        };
        let asset_id = entry.request.asset_id.clone();
        let move_store = store.clone();
        let move_playing = host.is_playing.clone();
        let move_root = root.clone();
        let move_cancel = cancel.clone();
        let result = tokio::task::spawn_blocking(move || {
            let result = (|| {
                let Ok(_guard) = asset_retag_mutex(&entry.request.asset_id).try_lock_owned() else {
                    return Ok(MoveResult::Busy);
                };
                let current_root = canonical_root(&move_store.settings()?)?;
                if current_root != move_root {
                    return Err("The music directory changed while organizing downloads".into());
                }
                let asset = move_store
                    .get_asset_by_id(&entry.request.asset_id)?
                    .ok_or("The download is no longer registered")?;
                apply(
                    &move_store,
                    &move_root,
                    &entry,
                    &move_cancel,
                    || move_playing(&asset) || active_download(&move_store, &asset),
                    |_| (),
                )
            })();
            (entry, result)
        })
        .await
        .map_err(|error| error.to_string())?;
        let (entry, result) = result;
        match result {
            Ok(result @ (MoveResult::Moved | MoveResult::CleanupPending(_))) => {
                (host.allow_asset_file)(Path::new(&entry.request.destination_path));
                emit_asset_facts_updated(events, &asset_id);
                jobs.update(|progress| {
                    progress.moved += 1;
                    if let MoveResult::CleanupPending(error) = result {
                        cleanup_pending = true;
                        if progress.issues.len() < 20 {
                            progress.issues.push(error);
                        }
                    }
                });
            }
            Ok(MoveResult::Busy) if !retrying => retry.push(entry),
            Ok(MoveResult::Cancelled) => break,
            Ok(MoveResult::Busy) => jobs.update(|progress| {
                progress.skipped += 1;
                if progress.issues.len() < 20 {
                    progress
                        .issues
                        .push("A download is still playing, downloading or being retagged.".into());
                }
            }),
            Err(error) => jobs.update(|progress| {
                progress.skipped += 1;
                if progress.issues.len() < 20 {
                    progress.issues.push(error);
                }
            }),
        }
    }
    if cleanup_pending {
        let playing = host.is_playing.clone();
        let recovery = tokio::task::spawn_blocking(move || recover_current(&store, &*playing))
            .await
            .map_err(|error| error.to_string())??;
        jobs.update(|progress| {
            if let Some(error) = recovery.into_iter().next() {
                progress.issues.push(format!(
                    "An original remains in place for recovery. {error}"
                ));
            }
        });
    }
    emit_sort_availability_updated(events);
    Ok(())
}

#[cfg(test)]
mod tests {
    #[derive(Default)]
    struct Recording(std::sync::Mutex<Vec<(String, serde_json::Value)>>);
    impl burrata_core::event_sink::EventSink for Recording {
        fn emit_json(&self, event: &str, payload: serde_json::Value) {
            self.0.lock().unwrap().push((event.to_owned(), payload));
        }
    }

    #[test]
    fn organize_events_go_through_sink() {
        let sink = Recording::default();
        super::emit_asset_facts_updated(&sink, &"asset-1");
        super::emit_sort_availability_updated(&sink);
        assert_eq!(
            *sink.0.lock().unwrap(),
            vec![
                (
                    "asset-facts-updated".to_owned(),
                    serde_json::json!("asset-1")
                ),
                (
                    "sort-availability-updated".to_owned(),
                    serde_json::Value::Null
                ),
            ]
        );
    }

    use super::*;

    fn fixture(root: &Path) -> (Store, OrganizeEntry) {
        let store = crate::test_support::open_store(&root.join("fixture.sqlite")).unwrap();
        let source = root.join("Band - Song.flac");
        fs::write(&source, b"registered audio").unwrap();
        let asset: LocalAsset = serde_json::from_value(serde_json::json!({
            "id": "registered", "recordingId": "catalog:track",
            "path": source, "hash": hash_file(&source).unwrap(),
            "sourceCodec": "flac", "finalCodec": "flac", "processing": "fixture",
            "track": Track {
                id: "catalog:track".into(), provider: "catalog".into(), provider_id: "track".into(),
                title: "Song".into(), artist: "Band".into(), album: Some("Album".into()),
                provenance: serde_json::json!({"publicationJobId":"job"}),
                ..Track::default()
            },
        }))
        .unwrap();
        store.save_asset(&asset).unwrap();
        let entry = OrganizeEntry {
            batch_id: Uuid::new_v4(),
            root: root.to_string_lossy().into_owned(),
            request: DownloadMoveRequest {
                asset_id: asset.id,
                source_path: asset.path,
                destination_path: root
                    .join("Band/Album/01 - Song.flac")
                    .to_string_lossy()
                    .into_owned(),
            },
            undo: false,
            hash: asset.hash,
        };
        (store, entry)
    }

    #[test]
    fn f3_organize_crash_worker() {
        let Ok(mode) = std::env::var("BURRATA_F3_FIXTURE_CRASH") else {
            return;
        };
        let root = PathBuf::from(std::env::var_os("BURRATA_F3_FIXTURE_ROOT").unwrap());
        let store = crate::test_support::open_store(&root.join("fixture.sqlite")).unwrap();
        let entry: OrganizeEntry =
            serde_json::from_slice(&fs::read(root.join("fixture.json")).unwrap()).unwrap();
        let _ = apply(
            &store,
            &root,
            &entry,
            &AtomicBool::new(false),
            || false,
            |phase| {
                if matches!(
                    (mode.as_str(), phase),
                    ("copied", MovePhase::CopyFlushed)
                        | ("published", MovePhase::CopyPublished)
                        | ("committed", MovePhase::DatabaseCommitted)
                ) {
                    std::process::exit(86);
                }
            },
        )
        .unwrap();
        panic!("fixture must exit at its crash checkpoint");
    }

    #[test]
    fn f3_interrupted_organize_keeps_a_valid_path_at_each_boundary() {
        for (mode, committed_after_recovery) in
            [("copied", false), ("published", true), ("committed", true)]
        {
            let directory = tempfile::tempdir().unwrap();
            let root = fs::canonicalize(directory.path()).unwrap();
            let (store, entry) = fixture(&root);
            fs::write(
                root.join("fixture.json"),
                serde_json::to_vec(&entry).unwrap(),
            )
            .unwrap();
            drop(store);
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "media::organize::tests::f3_organize_crash_worker",
                ])
                .env("BURRATA_F3_FIXTURE_CRASH", mode)
                .env("BURRATA_F3_FIXTURE_ROOT", &root)
                .output()
                .unwrap();
            assert_eq!(
                child.status.code(),
                Some(86),
                "{mode}: {}",
                String::from_utf8_lossy(&child.stdout)
            );
            let store = crate::test_support::open_store(&root.join("fixture.sqlite")).unwrap();
            let before = store
                .get_asset_by_id(&entry.request.asset_id)
                .unwrap()
                .unwrap();
            assert_eq!(
                hash_file(Path::new(&before.path)).unwrap(),
                entry.hash,
                "{mode}"
            );
            assert!(Path::new(&entry.request.source_path).is_file(), "{mode}");
            assert!(
                recover(&store, &root, |_| false).unwrap().is_empty(),
                "{mode}"
            );
            let after = store
                .get_asset_by_id(&entry.request.asset_id)
                .unwrap()
                .unwrap();
            let expected = if committed_after_recovery {
                &entry.request.destination_path
            } else {
                &entry.request.source_path
            };
            assert_eq!(&after.path, expected, "{mode}");
            assert_eq!(
                hash_file(Path::new(&after.path)).unwrap(),
                entry.hash,
                "{mode}"
            );
            assert_eq!(
                Path::new(&entry.request.source_path).is_file(),
                !committed_after_recovery,
                "{mode}"
            );
            assert_eq!(
                store
                    .last_download_organize_entries(&entry.root)
                    .unwrap()
                    .len(),
                if committed_after_recovery { 1 } else { 0 },
                "{mode}"
            );
            assert!(
                recover(&store, &root, |_| false).unwrap().is_empty(),
                "{mode}"
            );
        }
    }

    #[test]
    fn f3_preview_and_cancel_preserve_the_original() {
        let directory = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(directory.path()).unwrap();
        let (store, entry) = fixture(&root);
        let mut settings = Settings {
            music_directory: entry.root.clone(),
            download_layout: DownloadLayout::LidarrJellyfin,
            ..Settings::default()
        };
        let planned = preview(&store, &settings, |_| true).unwrap();
        assert_eq!(planned.rows[0].status, DownloadMoveStatus::Playing);
        assert_eq!(
            planned.rows[0].destination_path.as_deref(),
            Some(entry.request.destination_path.as_str())
        );
        settings.download_layout = DownloadLayout::Flat;
        let flat = preview(&store, &settings, |_| false).unwrap();
        assert_eq!(flat.rows[0].status, DownloadMoveStatus::AlreadyOrganized);

        let cancel = AtomicBool::new(false);
        assert!(matches!(
            apply(
                &store,
                &root,
                &entry,
                &cancel,
                || false,
                |phase| {
                    if matches!(phase, MovePhase::CopyFlushed) {
                        cancel.store(true, Ordering::Release);
                    }
                }
            ),
            Ok(MoveResult::Cancelled)
        ));
        assert!(Path::new(&entry.request.source_path).is_file());
        assert!(!Path::new(&entry.request.destination_path).exists());
        assert!(store
            .last_download_organize_entries(&entry.root)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn f3_undo_leaves_an_occupied_original_alone_and_can_retry() {
        let directory = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(directory.path()).unwrap();
        let (store, entry) = fixture(&root);
        let cancel = AtomicBool::new(false);
        assert!(matches!(
            apply(&store, &root, &entry, &cancel, || false, |_| ()),
            Ok(MoveResult::Moved)
        ));
        let mut undo = store
            .last_download_organize_entries(&entry.root)
            .unwrap()
            .pop()
            .unwrap();
        undo.undo = true;
        std::mem::swap(
            &mut undo.request.source_path,
            &mut undo.request.destination_path,
        );
        fs::write(&undo.request.destination_path, b"unregistered occupant").unwrap();
        assert!(apply(&store, &root, &undo, &cancel, || false, |_| ()).is_err());
        assert_eq!(
            fs::read(&undo.request.destination_path).unwrap(),
            b"unregistered occupant"
        );
        assert_eq!(
            store
                .last_download_organize_entries(&entry.root)
                .unwrap()
                .len(),
            1
        );
        fs::remove_file(&undo.request.destination_path).unwrap();
        assert!(matches!(
            apply(&store, &root, &undo, &cancel, || false, |_| ()),
            Ok(MoveResult::Moved)
        ));
        assert_eq!(
            fs::read(&undo.request.destination_path).unwrap(),
            b"registered audio"
        );
        assert!(!Path::new(&undo.request.source_path).exists());
        assert!(store
            .last_download_organize_entries(&entry.root)
            .unwrap()
            .is_empty());
    }
}
