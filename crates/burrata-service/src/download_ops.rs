//! Server-side downloads: single enqueue with source choice, album and
//! playlist operations, and the hook other services attach to finished
//! downloads.
//!
//! An *operation* is one album or playlist download. It resolves a source for
//! every track (the client's pick, or the best acceptable one per the user's
//! acquisition preferences), enqueues the jobs, reports progress on the event
//! stream (`download-operation`), and can be cancelled or retried. The jobs
//! themselves are ordinary download jobs; an operation only groups them.
//!
//! Every download names its destination. `server` downloads run where the
//! service runs (the daemon); `device` is the client-local download of the
//! desktop app and phone. The choice is recorded in the job's track
//! provenance (`downloadDestination`) so UIs can show it.
use crate::{
    connectors::{
        AlbumMeta, DownloadKind, ImportStatus, LibraryConnector, PostDownloadEvent,
        PostDownloadHook,
    },
    download_pick::{self, SourceOps},
    support::safe_job,
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_core::{
    event_sink::EventSink,
    models::{
        Candidate, DownloadJob, DownloadPlaylistContext, DownloadRequest, ReplacementDisposition,
        Settings, Track,
    },
    recording_match::MatchAssessment,
};
use burrata_providers::{
    acquisition::{AcquisitionProvider, DownloadWatchRequest},
    playback_util::PlaybackDeadline,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};
use tokio::sync::watch;

pub const DESTINATION_SERVER: &str = "server";
pub const DESTINATION_DEVICE: &str = "device";
/// Event name of operation progress on the event stream.
pub const OPERATION_EVENT: &str = "download-operation";
/// Provenance keys recording where and why a job was queued.
pub const PROVENANCE_DESTINATION: &str = "downloadDestination";
/// The host the job ran on, recorded when it was queued.
pub const PROVENANCE_HOST: &str = "downloadHost";
/// The paired device that asked a server to download (its device name).
pub const PROVENANCE_REQUESTED_BY: &str = "requestedBy";

/// Keep the Downloads list tidy: a short while after start and then daily,
/// drop the list entries of finished downloads older than the host's setting
/// (default 7 days; 0 = never). Entries only: files and library records stay.
pub fn spawn_finished_cleanup(store: &Arc<burrata_store::storage::Store>) {
    // A weak handle: the cleanup never keeps a stopped host's database open.
    let store = Arc::downgrade(store);
    let _ = std::thread::Builder::new()
        .name("download-list-cleanup".into())
        .spawn(move || {
            std::thread::sleep(Duration::from_secs(20));
            while let Some(live) = store.upgrade() {
                if let Ok(settings) = live.settings() {
                    let _ =
                        live.clear_finished_download_records(settings.download_clear_finished_days);
                }
                drop(live);
                std::thread::sleep(Duration::from_secs(24 * 60 * 60));
            }
        });
}

/// This host's name, as the daemon reports it as its server name.
pub fn host_name() -> String {
    std::env::var("HOSTNAME")
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .map(|host| host.trim().to_owned())
        .filter(|host| !host.is_empty() && host.len() < 64 && !host.contains(char::is_control))
        .unwrap_or_else(|| "this device".into())
}
pub const PROVENANCE_OPERATION: &str = "downloadOperationId";

const MAX_TRACKS: usize = 500;
const MAX_OPERATIONS: usize = 50;
const MAX_RUNNING: usize = 8;
/// Operations still matching, downloading or waiting for a source. They are
/// never evicted, so new ones are refused beyond this; restored ones are all
/// kept.
const MAX_UNFINISHED: usize = 200;
const NOTIFIED_MEMORY: usize = 4096;
/// Extra matching passes for tracks skipped because slskd was off the Soulseek
/// server, and the pause before each (3 x 5 min covers a 15 minute outage).
const SESSION_RETRY_PASSES: u32 = 3;
#[cfg(not(test))]
const SESSION_RETRY_DELAY: Duration = Duration::from_secs(300);
#[cfg(test)]
const SESSION_RETRY_DELAY: Duration = Duration::from_millis(20);

fn is_soulseek_down_reason(reason: &str) -> bool {
    let r = reason.to_lowercase();
    r.contains("not connected to the soulseek server")
        || r.contains("http 409")
        || r.contains("http 500")
}

/// A transfer with no progress for this long is replaced by the next-best
/// source (a different uploader).
#[cfg(not(test))]
const STALL_AFTER: Duration = Duration::from_secs(600);
#[cfg(test)]
const STALL_AFTER: Duration = Duration::from_millis(50);
const MAX_FAILOVERS: u32 = 2;
/// After this long with finished tracks and others still waiting, an album
/// asks whether to import what is ready.
#[cfg(not(test))]
const ALBUM_PROMPT_AFTER: Duration = Duration::from_secs(1800);
#[cfg(test)]
const ALBUM_PROMPT_AFTER: Duration = Duration::from_millis(50);

/// Tracks each transfer's progress to find the ones that stand still.
#[derive(Default)]
struct StallWatch {
    seen: std::collections::HashMap<String, (f64, std::time::Instant)>,
}

impl StallWatch {
    /// Record `progress` for `job`; true when it has not moved for `after`.
    fn stalled(
        &mut self,
        job: &str,
        progress: f64,
        now: std::time::Instant,
        after: Duration,
    ) -> bool {
        let entry = self.seen.entry(job.to_owned()).or_insert((progress, now));
        if (entry.0 - progress).abs() > f64::EPSILON {
            *entry = (progress, now);
            return false;
        }
        now.duration_since(entry.1) >= after
    }
    fn forget(&mut self, job: &str) {
        self.seen.remove(job);
    }
}

/// The job reads of an operation monitor (a seam so tests can count them).
trait JobReads {
    fn batch(&self, ids: &[&str]) -> Result<HashMap<String, DownloadJob>, String>;
    fn one(&self, id: &str) -> Result<Option<DownloadJob>, String>;
}

impl JobReads for burrata_store::storage::Store {
    fn batch(&self, ids: &[&str]) -> Result<HashMap<String, DownloadJob>, String> {
        self.get_jobs_if_exist(ids)
    }
    fn one(&self, id: &str) -> Result<Option<DownloadJob>, String> {
        self.get_job_if_exists(id)
    }
}

/// What one monitor tick saw, from a single read of the operation's jobs.
#[derive(Default)]
struct Tick {
    jobs: HashMap<String, DownloadJob>,
    /// Completed jobs, one entry per track that has one.
    done: Vec<DownloadJob>,
    downloading: Vec<String>,
    active: bool,
}

fn observe_jobs(reads: &impl JobReads, inner: &OpInner) -> Tick {
    let ids: Vec<&str> = inner
        .tracks
        .iter()
        .filter_map(|t| t.job_id.as_deref())
        .collect();
    // One undecodable row fails the whole batch; read one by one then, so the
    // other jobs are still followed.
    let jobs = reads.batch(&ids).unwrap_or_else(|_| {
        ids.iter()
            .filter_map(|id| reads.one(id).ok().flatten())
            .map(|job| (job.id.clone(), job))
            .collect()
    });
    let mut tick = Tick::default();
    for job in ids.iter().filter_map(|id| jobs.get(*id)) {
        if job.state == "downloading" {
            tick.downloading.push(job.id.clone());
        }
        if job.state == "completed" {
            tick.done.push(job.clone());
        } else if !job_terminal(&job.state) {
            tick.active = true;
        }
    }
    tick.jobs = jobs;
    tick
}

/// Queued, automatically picked jobs that the snapshot shows standing still.
/// Each still has to pass [`revalidate_stalled`] before it is replaced.
fn stalled_in_snapshot(
    inner: &OpInner,
    jobs: &HashMap<String, DownloadJob>,
    watch: &mut StallWatch,
    now: std::time::Instant,
) -> Vec<(usize, String)> {
    inner
        .tracks
        .iter()
        .enumerate()
        .filter(|(_, t)| {
            t.pick.is_none()
                && t.state == track_state::QUEUED
                && t.watch_id.is_none()
                && t.failovers < MAX_FAILOVERS
        })
        .filter_map(|(index, t)| {
            let id = t.job_id.as_deref()?;
            let job = jobs.get(id)?;
            if job_terminal(&job.state) {
                watch.forget(id);
                return None;
            }
            watch
                .stalled(id, job.progress, now, STALL_AFTER)
                .then(|| (index, id.to_owned()))
        })
        .collect()
}

/// Read a stalled job again right before replacing it: it may have finished or
/// moved since the snapshot.
fn revalidate_stalled(
    reads: &impl JobReads,
    id: &str,
    watch: &mut StallWatch,
    now: std::time::Instant,
) -> Option<DownloadJob> {
    let job = reads.one(id).ok().flatten()?;
    if job_terminal(&job.state) {
        watch.forget(id);
        return None;
    }
    watch
        .stalled(id, job.progress, now, STALL_AFTER)
        .then_some(job)
}

/// Whether a track skipped with `reason` should be matched again once slskd
/// is back on the Soulseek server.
fn rematch_after_session_loss(state: &str, reason: Option<&str>) -> bool {
    state == track_state::SKIPPED && reason.is_some_and(is_soulseek_down_reason)
}

const WEB_SEARCH_BUDGET: Duration = Duration::from_secs(22);
const MONITOR_INTERVAL: Duration = Duration::from_millis(500);

/// Why a track of an operation is where it is.
mod track_state {
    pub const PENDING: &str = "pending";
    pub const MATCHING: &str = "matching";
    pub const QUEUED: &str = "queued";
    pub const COMPLETED: &str = "completed";
    pub const WATCHING: &str = "watching";
    pub const SKIPPED: &str = "skipped";
    pub const FAILED: &str = "failed";
    pub const CANCELLED: &str = "cancelled";
}

fn intern_state(state: &str) -> &'static str {
    [
        track_state::PENDING,
        track_state::MATCHING,
        track_state::QUEUED,
        track_state::COMPLETED,
        track_state::WATCHING,
        track_state::SKIPPED,
        track_state::FAILED,
        track_state::CANCELLED,
    ]
    .into_iter()
    .find(|known| *known == state)
    .unwrap_or(track_state::FAILED)
}

fn job_terminal(state: &str) -> bool {
    matches!(state, "completed" | "failed" | "cancelled" | "interrupted")
}

fn job_retryable(state: &str) -> bool {
    matches!(state, "failed" | "cancelled" | "interrupted")
}

struct OpTrack {
    track: Track,
    pick: Option<Candidate>,
    state: &'static str,
    job_id: Option<String>,
    watch_id: Option<String>,
    reason: Option<String>,
    provider: Option<String>,
    /// Uploaders whose transfer stalled for this track; a rematch skips them.
    avoid: Vec<String>,
    /// Times a stalled transfer was replaced by another source.
    failovers: u32,
}

struct OpInner {
    tracks: Vec<OpTrack>,
    /// A worker is currently matching/queueing tracks.
    matching: bool,
    cancelled: bool,
    cancel: Option<watch::Sender<bool>>,
    /// Since when an album has finished tracks while others still wait (the
    /// clock for asking whether to import what is ready).
    ready_since: Option<std::time::Instant>,
}

/// Whether an operation still has work to do, which keeps it in the list.
fn unfinished(op: &Arc<Operation>) -> bool {
    // A poisoned operation is kept, never treated as finished.
    let Ok(inner) = op.inner.lock() else {
        return true;
    };
    inner.matching
        || inner.tracks.iter().any(|t| {
            matches!(
                t.state,
                track_state::QUEUED
                    | track_state::WATCHING
                    | track_state::PENDING
                    | track_state::MATCHING
            )
        })
}

fn unfinished_count(operations: &VecDeque<Arc<Operation>>) -> usize {
    operations.iter().filter(|op| unfinished(op)).count()
}

fn admit_unfinished(operations: &VecDeque<Arc<Operation>>) -> Result<(), CommandError> {
    if unfinished_count(operations) < MAX_UNFINISHED {
        return Ok(());
    }
    Err(CommandError::new(
        ErrorCode::Busy,
        format!(
            "{MAX_UNFINISHED} downloads are still in progress or waiting for a source; \
             cancel some or wait for them to finish before starting another"
        ),
    ))
}

/// Whether a worker may start matching, for a new operation (`op` is `None`)
/// or a retried one. Call with the operations lock held until the operation is
/// marked as matching. `settle` records what finished unobserved.
fn admit_worker(
    operations: &VecDeque<Arc<Operation>>,
    op: Option<&Arc<Operation>>,
    settle: impl Fn(&Arc<Operation>),
) -> Result<(), CommandError> {
    if unfinished_count(operations) >= MAX_UNFINISHED {
        // A watch can finish with no monitor left to record it.
        for op in operations.iter().filter(|op| unfinished(op)) {
            settle(op);
        }
    }
    // One that is still unfinished already has its place.
    if op.is_none_or(|op| !unfinished(op)) {
        admit_unfinished(operations)?;
    }
    let running = operations
        .iter()
        .filter(|op| op.inner.lock().map(|i| i.matching).unwrap_or(false))
        .count();
    if running >= MAX_RUNNING {
        return Err(CommandError::new(
            ErrorCode::Busy,
            "Too many downloads are being matched; wait for one to finish",
        ));
    }
    Ok(())
}

/// Request parameters shared by every track of an operation.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationParams {
    pub output_profile: String,
    pub playlist_context: Option<DownloadPlaylistContext>,
    pub source_provider: Option<String>,
    /// Pick sources for tracks without a client pick.
    pub auto: bool,
}

struct Operation {
    id: String,
    /// Start order, kept across restarts.
    seq: i64,
    kind: &'static str,
    name: String,
    destination: &'static str,
    created_at: String,
    signature: String,
    params: OperationParams,
    /// Started by a guest: its work never uses the host's sign-ins, after a restart either.
    withhold_accounts: bool,
    inner: Mutex<OpInner>,
}

/// The input of one track of an operation.
pub struct OperationTrack {
    pub track: Track,
    pub pick: Option<Candidate>,
}

pub struct NewOperation {
    pub id: Option<String>,
    pub kind: &'static str,
    pub name: String,
    pub tracks: Vec<OperationTrack>,
    pub params: OperationParams,
    pub signature: String,
}

pub struct DownloadService {
    destination: &'static str,
    /// Organize-downloads batches (one at a time) and the previews they apply.
    pub organize: Arc<burrata_providers::media::organize::OrganizeJobs>,
    pub organize_previews: Mutex<
        Vec<(
            String,
            Vec<burrata_core::download_organize::DownloadMoveRequest>,
        )>,
    >,
    operations: Mutex<VecDeque<Arc<Operation>>>,
    hooks: RwLock<Vec<Arc<dyn PostDownloadHook>>>,
    connector: RwLock<Option<Arc<LibraryConnector>>>,
    notified: Mutex<(HashSet<String>, VecDeque<String>)>,
    /// Set by [`DownloadService::shutdown`]: workers stop without marking
    /// their operation cancelled, so it resumes on the next start.
    stopping: std::sync::atomic::AtomicBool,
    /// Worker tasks; the flag is set (under the same lock) by shutdown, after
    /// which no worker can be registered or spawned.
    workers: Mutex<(bool, Vec<tokio::task::JoinHandle<()>>)>,
}

impl DownloadService {
    /// `destination` is where this host's downloads end up: `server` for the
    /// daemon, `device` for the desktop app.
    pub fn new(destination: &'static str) -> Arc<Self> {
        Arc::new(Self {
            destination,
            organize: Arc::default(),
            organize_previews: Mutex::new(Vec::new()),
            operations: Mutex::new(VecDeque::new()),
            hooks: RwLock::new(Vec::new()),
            connector: RwLock::new(None),
            notified: Mutex::new((HashSet::new(), VecDeque::new())),
            stopping: std::sync::atomic::AtomicBool::new(false),
            workers: Mutex::new((false, Vec::new())),
        })
    }

    /// Stop every operation worker and wait until each task has finished,
    /// leaving the operations as they are persisted (an unfinished one is
    /// restored on the next start). There is no timeout: a worker is never
    /// left running detached. Signal acquisition concurrently.
    pub async fn shutdown(&self) {
        self.stopping
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let handles = match self.workers.lock() {
            Ok(mut workers) => {
                workers.0 = true;
                std::mem::take(&mut workers.1)
            }
            Err(_) => Vec::new(),
        };
        if let Ok(connector) = self.connector.read() {
            if let Some(connector) = connector.as_ref() {
                connector.stop()
            }
        }
        if let Ok(operations) = self.operations.lock() {
            for op in operations.iter() {
                if let Ok(inner) = op.inner.lock() {
                    if let Some(tx) = &inner.cancel {
                        tx.send_replace(true);
                    }
                }
            }
        }
        self.organize.shutdown().await;
        for handle in handles {
            let _ = handle.await;
        }
    }

    /// Test seam: register a task the way an operation worker is registered.
    #[cfg(test)]
    pub(crate) fn register_worker_for_test(&self, handle: tokio::task::JoinHandle<()>) {
        if let Ok(mut workers) = self.workers.lock() {
            workers.1.push(handle);
        }
    }

    pub fn destination(&self) -> &'static str {
        self.destination
    }

    /// Resolve the `destination` argument. The host downloads to its own
    /// destination only; the other one is the client's own download path.
    pub fn check_destination(&self, requested: Option<&str>) -> Result<&'static str, CommandError> {
        match requested {
            None => Ok(self.destination),
            Some(value) if value == self.destination => Ok(self.destination),
            // A desktop shared on the network is the "server" of the phone or
            // browser using it: "on the server" means this host's own library.
            Some(DESTINATION_SERVER) if self.destination == DESTINATION_DEVICE => {
                Ok(self.destination)
            }
            Some(DESTINATION_SERVER) | Some(DESTINATION_DEVICE) => {
                Err(CommandError::invalid_argument(format!(
                    "This host downloads to the {}. A download to the {} is made by the client itself.",
                    self.destination,
                    if self.destination == DESTINATION_SERVER {
                        "device"
                    } else {
                        "server"
                    }
                )))
            }
            Some(_) => Err(CommandError::invalid_argument(
                "destination must be server or device",
            )),
        }
    }

    /// Attach a post-download hook (the shared `connectors::PostDownloadHook`).
    pub fn add_hook(&self, hook: Arc<dyn PostDownloadHook>) {
        if let Ok(mut hooks) = self.hooks.write() {
            hooks.push(hook);
        }
    }

    /// Register the library connector: it receives finished downloads and
    /// emits the `server-download-status` queued/downloading transitions.
    pub fn set_connector(&self, connector: Arc<LibraryConnector>) {
        self.add_hook(connector.clone());
        if let Ok(mut slot) = self.connector.write() {
            *slot = Some(connector);
        }
    }

    pub(crate) fn emit_job_status(&self, job_id: &str, status: ImportStatus) {
        if let Ok(slot) = self.connector.read() {
            if let Some(connector) = slot.as_ref() {
                connector.emit_status(job_id, status, None);
            }
        }
    }

    /// Remember `key`; false when it was already seen.
    fn first_time(&self, key: String) -> bool {
        let Ok(mut notified) = self.notified.lock() else {
            return false;
        };
        if !notified.0.insert(key.clone()) {
            return false;
        }
        notified.1.push_back(key);
        while notified.1.len() > NOTIFIED_MEMORY {
            if let Some(old) = notified.1.pop_front() {
                notified.0.remove(&old);
            }
        }
        true
    }

    fn album_operation(&self, job: &DownloadJob) -> Option<Arc<Operation>> {
        let id = job.track.provenance[PROVENANCE_OPERATION].as_str()?;
        self.find(id).filter(|op| op.kind == "album")
    }

    /// The handoff event of `retry_download_import`: unlike a normal download, it imports the
    /// recognized tracks of a partly present album, because the user asked for it.
    fn retry_event(jobs: &[&DownloadJob], kind: DownloadKind) -> PostDownloadEvent {
        let mut event = Self::event_for(jobs, kind);
        event.manual_import = true;
        event
    }

    fn event_for(jobs: &[&DownloadJob], kind: DownloadKind) -> PostDownloadEvent {
        let first = jobs[0];
        PostDownloadEvent {
            manual_import: false,
            job_id: first.id.clone(),
            job_ids: jobs
                .iter()
                .filter(|j| j.output_path.is_some())
                .map(|j| j.id.clone())
                .collect(),
            paths: jobs
                .iter()
                .filter_map(|job| job.output_path.as_deref().map(std::path::PathBuf::from))
                .collect(),
            kind,
            album: AlbumMeta {
                artist: Some(first.track.artist.clone()).filter(|a| !a.is_empty()),
                album: first.track.album.clone().filter(|a| !a.is_empty()),
                musicbrainz_release_group_id: release_group_id(&first.track.provenance),
            },
        }
    }

    fn run_hooks(&self, event: PostDownloadEvent) {
        let hooks: Vec<Arc<dyn PostDownloadHook>> =
            self.hooks.read().map(|h| h.clone()).unwrap_or_default();
        if hooks.is_empty() {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let Ok(mut workers) = self.workers.lock() else {
            return;
        };
        if workers.0 {
            return;
        }
        workers.1.retain(|h| !h.is_finished());
        for hook in hooks {
            let event = event.clone();
            workers.1.push(handle.spawn(async move {
                hook.on_download_finished(event).await;
            }));
        }
    }

    /// Run the hooks for a completed job, once per job. Tracks of an album
    /// operation are held back and handed over together (kind Album) by the
    /// operation monitor once the album is done.
    pub fn job_finished(&self, job: &DownloadJob) {
        if job.state != "completed" || !self.first_time(job.id.clone()) {
            return;
        }
        if self.album_operation(job).is_some() {
            return;
        }
        // Linked singles and playlist entries are independent Lidarr imports.
        let kind = if job.track.provider == "linked-recording" {
            DownloadKind::Album
        } else {
            DownloadKind::Track
        };
        self.run_hooks(Self::event_for(&[job], kind));
    }

    /// An event sink that forwards to `inner` and runs the post-download
    /// hooks when a `download-progress` event reports a completed job. Hand
    /// it to the acquisition manager so every download is covered, whoever
    /// queued it.
    pub fn event_tap(self: &Arc<Self>, inner: Arc<dyn EventSink>) -> Arc<dyn EventSink> {
        Arc::new(DownloadEventTap {
            inner,
            service: self.clone(),
        })
    }

    /// Load the operations saved by an earlier run. Tracks that were still
    /// being matched are matched again; the rest keep their state (their jobs
    /// were closed by the download queue's own restart handling, so they show
    /// as failed or interrupted and can be retried).
    pub fn restore(self: &Arc<Self>, ctx: &ServiceCtx) -> usize {
        let saved = match ctx.store.list_download_operations() {
            Ok(saved) => saved,
            Err(_) => return 0,
        };
        let mut restored = 0;
        for (id, seq, payload) in saved {
            let Ok(saved) = serde_json::from_str::<SavedOperation>(&payload) else {
                let _ = ctx.store.delete_download_operation(&id);
                continue;
            };
            let mut indices = Vec::new();
            let tracks: Vec<OpTrack> = saved
                .tracks
                .into_iter()
                .enumerate()
                .map(|(index, t)| {
                    let mut state = intern_state(&t.state);
                    if matches!(state, track_state::PENDING | track_state::MATCHING) {
                        if saved.cancelled {
                            state = track_state::CANCELLED;
                        } else {
                            state = track_state::PENDING;
                            indices.push(index);
                        }
                    }
                    OpTrack {
                        track: t.track,
                        pick: t.pick,
                        state,
                        job_id: t.job_id,
                        watch_id: t.watch_id,
                        reason: t.reason,
                        provider: t.provider,
                        avoid: Vec::new(),
                        failovers: 0,
                    }
                })
                .collect();
            let op = Arc::new(Operation {
                id: saved.id,
                seq,
                kind: if saved.kind == "track" {
                    "track"
                } else if saved.kind == "album" {
                    "album"
                } else {
                    "playlist"
                },
                name: saved.name,
                destination: self.destination,
                created_at: saved.created_at,
                signature: saved.signature,
                params: saved.params,
                withhold_accounts: saved.withhold_accounts,
                inner: Mutex::new(OpInner {
                    matching: !indices.is_empty(),
                    tracks,
                    cancelled: saved.cancelled,
                    cancel: None,
                    ready_since: None,
                }),
            });
            if let Ok(mut operations) = self.operations.lock() {
                if operations.iter().any(|existing| existing.id == op.id) {
                    continue;
                }
                operations.push_back(op.clone());
            }
            restored += 1;
            reconcile(ctx, &op);
            if !indices.is_empty() {
                self.spawn_worker(ctx.clone(), op, indices);
            }
        }
        // The completion outbox also covers a final publication after the
        // operation monitor exited. Never replay historical completed jobs.
        let mut albums = std::collections::BTreeMap::<String, Vec<DownloadJob>>::new();
        if let Ok(pending) = ctx.store.pending_download_imports() {
            for id in pending {
                let Ok(job) = ctx.store.get_job(&id) else {
                    continue;
                };
                if let Some(op) = self.album_operation(&job) {
                    albums.entry(op.id.clone()).or_default().push(job);
                } else if job.track.provenance["downloadOperationKind"] == "album" {
                    albums
                        .entry(
                            job.track.provenance[PROVENANCE_OPERATION]
                                .as_str()
                                .unwrap_or(&id)
                                .to_owned(),
                        )
                        .or_default()
                        .push(job);
                } else {
                    self.job_finished(&job);
                }
            }
        }
        for (_, jobs) in albums {
            self.run_hooks(Self::event_for(
                &jobs.iter().collect::<Vec<_>>(),
                DownloadKind::Album,
            ));
        }
        restored
    }

    /// Take up again the operations whose interrupted transfers the host resumed after a restart:
    /// their tracks count as queued and the end of the operation is announced and handed over.
    pub fn follow_resumed(self: &Arc<Self>, ctx: &ServiceCtx) {
        let operations: Vec<_> = match self.operations.lock() {
            Ok(operations) => operations.iter().cloned().collect(),
            Err(_) => return,
        };
        for op in operations {
            let Ok(mut inner) = op.inner.lock() else {
                continue;
            };
            let mut resumed = false;
            for entry in &mut inner.tracks {
                let running = entry.state == track_state::FAILED
                    && entry
                        .job_id
                        .as_deref()
                        .and_then(|id| ctx.store.get_job_if_exists(id).ok().flatten())
                        // It can also have finished by now.
                        .is_some_and(|job| job.state == "completed" || !job_terminal(&job.state));
                if running {
                    entry.state = track_state::QUEUED;
                    entry.reason = None;
                    resumed = true;
                }
            }
            // An operation still matching watches its queued tracks when that is done.
            let follow = resumed && !inner.cancelled && !inner.matching;
            drop(inner);
            if follow {
                self.spawn_worker(ctx.clone(), op, Vec::new());
            }
        }
    }

    fn find(&self, id: &str) -> Option<Arc<Operation>> {
        self.operations
            .lock()
            .ok()?
            .iter()
            .find(|op| op.id == id)
            .cloned()
    }

    /// Start an operation. Returns it and whether an identical earlier
    /// request with the same id was reused.
    pub fn start(
        self: &Arc<Self>,
        ctx: &ServiceCtx,
        new: NewOperation,
    ) -> Result<(String, bool), CommandError> {
        if new.tracks.is_empty() {
            return Err(CommandError::invalid_argument(
                "There are no tracks to download",
            ));
        }
        if new.tracks.len() > MAX_TRACKS {
            return Err(CommandError::invalid_argument(format!(
                "At most {MAX_TRACKS} tracks can be downloaded in one operation"
            )));
        }
        let id = new.id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        if self.stopping.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(CommandError::failed("Downloads are stopping"));
        }
        let mut operations = self
            .operations
            .lock()
            .map_err(|_| CommandError::failed("Download operations are unavailable"))?;
        if let Some(existing) = operations.iter().find(|op| op.id == id) {
            if existing.signature == new.signature {
                return Ok((id, true));
            }
            return Err(CommandError::new(
                ErrorCode::IdempotencyConflict,
                "operationId was already used for a different download request",
            ));
        }
        admit_worker(&operations, None, |op| reconcile(ctx, op))?;
        let indices: Vec<usize> = (0..new.tracks.len()).collect();
        let op = Arc::new(Operation {
            id: id.clone(),
            seq: chrono::Utc::now().timestamp_micros(),
            kind: new.kind,
            name: new.name,
            destination: self.destination,
            created_at: chrono::Utc::now().to_rfc3339(),
            signature: new.signature,
            params: new.params,
            withhold_accounts: ctx.acquisition.withholds_host_accounts(),
            inner: Mutex::new(OpInner {
                tracks: new
                    .tracks
                    .into_iter()
                    .map(|t| OpTrack {
                        track: download_caller(t.track),
                        pick: t.pick,
                        state: track_state::PENDING,
                        job_id: None,
                        watch_id: None,
                        reason: None,
                        provider: None,
                        avoid: Vec::new(),
                        failovers: 0,
                    })
                    .collect(),
                matching: true,
                cancelled: false,
                cancel: None,
                ready_since: None,
            }),
        });
        operations.push_back(op.clone());
        // Forget the oldest finished operations beyond the cap.
        while operations.len() > MAX_OPERATIONS {
            let drop_at = operations
                .iter()
                .position(|o| Arc::strong_count(o) == 1 && !unfinished(o));
            match drop_at {
                Some(index) => {
                    if let Some(old) = operations.remove(index) {
                        let _ = ctx.store.delete_download_operation(&old.id);
                    }
                }
                None => break,
            }
        }
        drop(operations);
        persist(ctx, &op);
        self.spawn_worker(ctx.clone(), op, indices);
        Ok((id, false))
    }

    fn spawn_worker(self: &Arc<Self>, ctx: ServiceCtx, op: Arc<Operation>, indices: Vec<usize>) {
        // Register under the lock shutdown closes: a worker is either refused
        // here or seen (and joined) by shutdown.
        let Ok(mut workers) = self.workers.lock() else {
            return;
        };
        if workers.0 {
            return;
        }
        let (tx, rx) = watch::channel(false);
        if let Ok(mut inner) = op.inner.lock() {
            if inner.cancelled {
                inner.matching = false;
                return;
            }
            inner.matching = true;
            if let Some(previous) = inner.cancel.replace(tx) {
                previous.send_replace(true);
            }
        }
        let service = self.clone();
        let ctx = if op.withhold_accounts {
            ctx.without_host_accounts()
        } else {
            ctx
        };
        workers.1.retain(|handle| !handle.is_finished());
        // The worker acts for whoever asked; a restored job has only what its songs recorded.
        let marks = crate::handlers::CallerMarks::capture();
        workers.1.push(tokio::spawn(async move {
            let _ = marks
                .scope(Box::pin(async move {
                    service.run(ctx, op, indices, rx).await;
                    Ok(Value::Null)
                }))
                .await;
        }));
    }

    async fn run(
        self: Arc<Self>,
        ctx: ServiceCtx,
        op: Arc<Operation>,
        indices: Vec<usize>,
        cancel: watch::Receiver<bool>,
    ) {
        self.emit(&ctx, &op, None);
        let settings = match ctx.store.settings() {
            Ok(settings) => settings,
            Err(error) => {
                self.fail_all(&ctx, &op, &indices, &error);
                return;
            }
        };
        let providers = download_pick::provider_order(
            &settings,
            op.params.source_provider.as_deref(),
            ctx.acquisition.bandcamp_playback_enabled(),
        );
        let avoid: std::collections::HashMap<String, Vec<String>> = op
            .inner
            .lock()
            .map(|inner| {
                indices
                    .iter()
                    .filter(|&&i| !inner.tracks[i].avoid.is_empty())
                    .map(|&i| {
                        (
                            inner.tracks[i].track.id.clone(),
                            inner.tracks[i].avoid.clone(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let ops = CtxSourceOps::new(&ctx, settings.clone(), cancel.clone()).avoiding(avoid.clone());

        // One Soulseek folder can serve a whole album: ask once for an
        // assignment per track (an optimisation; ordinary per-track search
        // remains the fallback).
        let mut album_assignments = std::collections::HashMap::new();
        if op.params.auto && providers.iter().any(|p| p == "slskd") {
            let wanted: Vec<Track> = op
                .inner
                .lock()
                .map(|inner| {
                    indices
                        .iter()
                        .filter(|&&i| inner.tracks[i].pick.is_none())
                        .filter(|&&i| {
                            inner.tracks[i].track.provider != burrata_providers::relisten::PROVIDER
                        })
                        .map(|&i| inner.tracks[i].track.clone())
                        .collect()
                })
                .unwrap_or_default();
            if download_pick::same_album(&wanted) {
                if let Ok(assignments) = ctx
                    .acquisition
                    .find_soulseek_album_candidates(&wanted, cancel.clone())
                    .await
                {
                    for assignment in assignments {
                        let skipped =
                            avoid.get(&assignment.track_id).is_some_and(|users| {
                                assignment.candidate.uploader.as_deref().is_some_and(|u| {
                                    users.iter().any(|a| a.eq_ignore_ascii_case(u))
                                })
                            });
                        if !skipped {
                            album_assignments.insert(assignment.track_id, assignment.candidate);
                        }
                    }
                }
            }
        }

        let mut todo = indices.clone();
        let mut pass = 0;
        'passes: loop {
            for &index in &todo {
                if *cancel.borrow() {
                    break 'passes;
                }
                let (track, pick) = {
                    let Ok(mut inner) = op.inner.lock() else {
                        return;
                    };
                    let entry = &mut inner.tracks[index];
                    if entry.state != track_state::PENDING {
                        continue;
                    }
                    entry.state = track_state::MATCHING;
                    (entry.track.clone(), entry.pick.clone())
                };
                self.emit(&ctx, &op, Some(index));

                let outcome = match pick {
                    // Its own tape is the only source; nothing is searched.
                    _ if track.provider == burrata_providers::relisten::PROVIDER => Ok((
                        burrata_providers::relisten::download::candidate(&track),
                        true,
                    )),
                    _ if track.provider == burrata_providers::archive78::PROVIDER => Err(
                        Outcome::Skipped(burrata_providers::archive78::DOWNLOAD_REFUSED.into()),
                    ),
                    Some(candidate) => Ok((candidate, true)),
                    None if !op.params.auto => Err(Outcome::Skipped(
                        "A source choice is required for this track".into(),
                    )),
                    None => {
                        // Artist aliases make the match policy as tolerant as the
                        // app's; an unreachable lookup only means fewer aliases.
                        let _ = prepare_identity(&ctx, &track, cancel.clone()).await;
                        let resolution = download_pick::resolve_source(
                            &ops,
                            &track,
                            &providers,
                            linked_source(&track),
                            album_assignments.get(&track.id).cloned(),
                            settings.soulseek_wait_for_source,
                        )
                        .await;
                        match resolution.candidate {
                            Some(candidate) => Ok((candidate, false)),
                            None if resolution.waiting_for_soulseek => Err(Outcome::Waiting),
                            None => Err(Outcome::Skipped(skip_reason(&resolution.failures))),
                        }
                    }
                };
                if *cancel.borrow() {
                    break 'passes;
                }
                let result = match outcome {
                    Ok((candidate, explicit)) => {
                        let provider = candidate.provider.clone();
                        match enqueue_job(
                            &ctx,
                            &settings,
                            track.clone(),
                            candidate,
                            explicit,
                            EnqueueOptions {
                                destination: op.destination,
                                operation_id: Some(&op.id),
                                output_profile: &op.params.output_profile,
                                playlist_context: op.params.playlist_context.clone(),
                                ..EnqueueOptions::default()
                            },
                        )
                        .await
                        {
                            Ok(job) => (
                                track_state::QUEUED,
                                Some(job.id),
                                None,
                                Some(provider),
                                None,
                            ),
                            Err(error) => (track_state::FAILED, None, Some(error), None, None),
                        }
                    }
                    Err(Outcome::Waiting) => {
                        let watch = ctx
                            .acquisition
                            .subscribe_download_watch(
                                DownloadWatchRequest {
                                    track: track.clone(),
                                    output_profile: op.params.output_profile.clone(),
                                    playlist_context: op.params.playlist_context.clone(),
                                    requires_lossless: false,
                                },
                                &settings,
                                &op.id,
                            )
                            .await;
                        match watch {
                            Ok(watch) => (
                                track_state::WATCHING,
                                None,
                                Some("Waiting for a Soulseek source".to_owned()),
                                None,
                                Some(watch.id),
                            ),
                            Err(error) => (track_state::FAILED, None, Some(error), None, None),
                        }
                    }
                    Err(Outcome::Skipped(reason)) => {
                        (track_state::SKIPPED, None, Some(reason), None, None)
                    }
                };
                // The cancellation snapshot and this assignment share the lock.
                // Whichever loses the race is responsible for a late job/watch.
                let late = if let Ok(mut inner) = op.inner.lock() {
                    if inner.cancelled {
                        true
                    } else {
                        let entry = &mut inner.tracks[index];
                        entry.state = result.0;
                        entry.job_id = result.1.clone();
                        entry.reason = result.2;
                        entry.provider = result.3;
                        entry.watch_id = result.4.clone();
                        false
                    }
                } else {
                    true
                };
                if late {
                    if let Some(id) = result.1 {
                        let _ = ctx.acquisition.cancel(&id).await;
                    }
                    if let Some(id) = result.4 {
                        let _ = ctx
                            .acquisition
                            .unsubscribe_download_watch(&id, &op.id)
                            .await;
                    }
                    break 'passes;
                }
                self.emit(&ctx, &op, Some(index));
            }
            // slskd loses its Soulseek session now and then (a VPN blip). Tracks
            // skipped for that reason are matched again, a bounded number of times.
            if pass >= SESSION_RETRY_PASSES || *cancel.borrow() {
                break;
            }
            let again: Vec<usize> = op
                .inner
                .lock()
                .map(|inner| {
                    todo.iter()
                        .copied()
                        .filter(|&i| {
                            rematch_after_session_loss(
                                inner.tracks[i].state,
                                inner.tracks[i].reason.as_deref(),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            if again.is_empty() {
                break;
            }
            pass += 1;
            let mut waiting = cancel.clone();
            tokio::select! {
                _ = tokio::time::sleep(SESSION_RETRY_DELAY) => {}
                _ = waiting.changed() => {}
            }
            if *cancel.borrow() {
                break;
            }
            if let Ok(mut inner) = op.inner.lock() {
                for &i in &again {
                    inner.tracks[i].state = track_state::PENDING;
                    inner.tracks[i].reason = None;
                }
            }
            todo = again;
        }

        let cancelled = *cancel.borrow();
        if let Ok(mut inner) = op.inner.lock() {
            inner.matching = false;
            if cancelled && !self.stopping.load(std::sync::atomic::Ordering::SeqCst) {
                for entry in &mut inner.tracks {
                    if matches!(entry.state, track_state::PENDING | track_state::MATCHING) {
                        entry.state = track_state::CANCELLED;
                    }
                }
            }
        }
        self.emit(&ctx, &op, None);
        self.monitor(&ctx, &op, cancel).await;
    }

    /// Watch the queued jobs until they all finish (or the operation is
    /// cancelled), running hooks for completed ones and announcing the end.
    async fn monitor(
        self: &Arc<Self>,
        ctx: &ServiceCtx,
        op: &Arc<Operation>,
        cancel: watch::Receiver<bool>,
    ) {
        let mut last = String::new();
        let mut watch = StallWatch::default();
        loop {
            let (tick, followed) = match op.inner.lock() {
                Ok(mut inner) => {
                    let followed = follow_watches(ctx, &mut inner);
                    (observe_jobs(ctx.store.as_ref(), &inner), followed)
                }
                Err(_) => (Tick::default(), false),
            };
            for id in &tick.downloading {
                if self.first_time(format!("dl:{id}")) {
                    self.emit_job_status(id, ImportStatus::Downloading);
                }
            }
            for job in &tick.done {
                self.job_finished(job);
            }
            let active = tick.active;
            let done = &tick.done;
            // A transfer that stands still is replaced by the next-best source.
            if active && !*cancel.borrow() {
                let replaced = self
                    .fail_over_stalled(ctx, op, &tick.jobs, &mut watch)
                    .await;
                if !replaced.is_empty() {
                    self.emit(ctx, op, None);
                    // A new worker matches them again and takes over the watch.
                    self.spawn_worker(ctx.clone(), op.clone(), replaced);
                    return;
                }
            }
            if let Ok(mut inner) = op.inner.lock() {
                inner.ready_since = if op.kind == "album" && active && !done.is_empty() {
                    inner
                        .ready_since
                        .or_else(|| Some(std::time::Instant::now()))
                } else {
                    None
                };
            }
            if !active && !*cancel.borrow() && op.kind == "album" && !done.is_empty() {
                let refs: Vec<&DownloadJob> = done.iter().collect();
                if self.first_time(format!("album:{}:{}", op.id, refs.len())) {
                    self.run_hooks(Self::event_for(&refs, DownloadKind::Album));
                }
            }
            let (snapshot, changed) = match op.inner.lock() {
                Ok(mut inner) => project_jobs(&mut inner, &tick.jobs, |inner, jobs| {
                    format!("{}|{}", op_state_in(inner, jobs), counts(inner, jobs))
                }),
                Err(_) => Default::default(),
            };
            if changed || followed {
                persist(ctx, op);
            }
            if snapshot != last {
                last = snapshot;
                self.emit(ctx, op, None);
            }
            if !active
                || self.stopping.load(std::sync::atomic::Ordering::SeqCst)
                || *cancel.borrow()
                || cancel.has_changed().is_err()
            {
                break;
            }
            tokio::time::sleep(MONITOR_INTERVAL).await;
        }
        self.emit(ctx, op, None);
    }

    /// Cancel transfers that made no progress for [`STALL_AFTER`] and reset
    /// their tracks to be matched again, avoiding the stalled uploader. Returns
    /// the track indices to rematch. Client-picked tracks are left alone.
    async fn fail_over_stalled(
        &self,
        ctx: &ServiceCtx,
        op: &Arc<Operation>,
        jobs: &HashMap<String, DownloadJob>,
        watch: &mut StallWatch,
    ) -> Vec<usize> {
        if !op.params.auto {
            return Vec::new();
        }
        let now = std::time::Instant::now();
        let candidates = op
            .inner
            .lock()
            .map(|inner| stalled_in_snapshot(&inner, jobs, watch, now))
            .unwrap_or_default();
        let mut replaced = Vec::new();
        for (index, id) in candidates {
            let Some(job) = revalidate_stalled(ctx.store.as_ref(), &id, watch, now) else {
                continue;
            };
            // The next-best source is another uploader.
            let uploader = job.candidate.uploader.clone();
            if ctx.acquisition.cancel(&id).await.is_err() {
                continue;
            }
            watch.forget(&id);
            if let Ok(mut inner) = op.inner.lock() {
                let entry = &mut inner.tracks[index];
                if let Some(user) = uploader {
                    entry.avoid.push(user);
                }
                entry.failovers += 1;
                entry.state = track_state::PENDING;
                entry.job_id = None;
                entry.reason = None;
                entry.provider = None;
                replaced.push(index);
            }
        }
        replaced
    }

    fn fail_all(&self, ctx: &ServiceCtx, op: &Arc<Operation>, indices: &[usize], error: &str) {
        if let Ok(mut inner) = op.inner.lock() {
            inner.matching = false;
            for &i in indices {
                inner.tracks[i].state = track_state::FAILED;
                inner.tracks[i].reason = Some(error.to_owned());
            }
        }
        self.emit(ctx, op, None);
    }

    fn emit(&self, ctx: &ServiceCtx, op: &Arc<Operation>, track_index: Option<usize>) {
        persist(ctx, op);
        let payload = operation_status(ctx, op, false, track_index);
        let _ = ctx.emit_event(OPERATION_EVENT, payload);
    }

    /// Full status of one operation.
    pub fn status(&self, ctx: &ServiceCtx, id: &str) -> Result<Value, CommandError> {
        let op = self.find(id).ok_or_else(|| {
            CommandError::new(ErrorCode::NotFound, "Download operation was not found")
        })?;
        Ok(status_full(ctx, &op))
    }

    /// Whether the operation still has work to do, waiting for a source included.
    pub fn is_unfinished(&self, ctx: &ServiceCtx, id: &str) -> bool {
        self.find(id).is_some_and(|op| {
            reconcile(ctx, &op);
            unfinished(&op)
        })
    }

    pub fn linked_operations(&self, ctx: &ServiceCtx) -> Vec<Value> {
        let ops: Vec<_> = self
            .operations
            .lock()
            .map(|o| o.iter().rev().cloned().collect())
            .unwrap_or_default();
        let mut results = Vec::new();
        for op in ops {
            let linked = op.inner.lock().is_ok_and(|inner| {
                inner
                    .tracks
                    .first()
                    .is_some_and(|entry| entry.track.provider == "linked-recording")
            });
            if !linked {
                continue;
            }
            let mut result = status_full(ctx, &op);
            let Some(rows) = result["tracks"].as_array_mut() else {
                continue;
            };
            let Ok(inner) = op.inner.lock() else { continue };
            for (row, entry) in rows.iter_mut().zip(&inner.tracks) {
                let t = &entry.track;
                row["recording"] = json!({
                    "title": t.title, "artist": t.artist, "version": t.version, "album": t.album,
                    "isrc": t.isrc, "durationSeconds": t.duration_seconds,
                    "recordingId": t.provenance["recordingId"]
                });
                // Do not forward raw provider failures or paths to the linked client:
                // only a small vocabulary of reasons the client can explain.
                row["reasonCode"] =
                    linked_reason_code_from_row(row).map_or(Value::Null, |c| json!(c));
                row["reason"] = Value::Null;
                if row["job"].is_object() {
                    row["job"]["error"] = Value::Null;
                }
            }
            results.push(result);
            if results.len() == 50 {
                break;
            }
        }
        results
    }

    /// Summaries of every known operation, newest first.
    pub fn list(&self, ctx: &ServiceCtx) -> Vec<Value> {
        let ops: Vec<Arc<Operation>> = self
            .operations
            .lock()
            .map(|o| o.iter().rev().cloned().collect())
            .unwrap_or_default();
        ops.iter().map(|op| status_summary(ctx, op)).collect()
    }

    /// Stop matching, cancel unfinished jobs and watches, and mark the rest
    /// cancelled. Finished downloads stay.
    pub async fn cancel(&self, ctx: &ServiceCtx, id: &str) -> Result<Value, CommandError> {
        let op = self.find(id).ok_or_else(|| {
            CommandError::new(ErrorCode::NotFound, "Download operation was not found")
        })?;
        let (jobs, watches) = {
            let mut inner = op
                .inner
                .lock()
                .map_err(|_| CommandError::failed("Operation state is unavailable"))?;
            inner.cancelled = true;
            if let Some(tx) = &inner.cancel {
                tx.send_replace(true);
            }
            let jobs: Vec<String> = inner
                .tracks
                .iter()
                .filter_map(|t| t.job_id.clone())
                .collect();
            let watches: Vec<String> = inner
                .tracks
                .iter()
                .filter(|t| t.state == track_state::WATCHING)
                .filter_map(|t| t.watch_id.clone())
                .collect();
            for entry in &mut inner.tracks {
                if matches!(entry.state, track_state::PENDING | track_state::MATCHING) {
                    entry.state = track_state::CANCELLED;
                    entry.reason = Some("Cancelled".into());
                }
            }
            (jobs, watches)
        };
        for job_id in jobs {
            if let Ok(Some(job)) = ctx.store.get_job_if_exists(&job_id) {
                if !job_terminal(&job.state) {
                    let _ = ctx.acquisition.cancel(&job_id).await;
                }
            }
        }
        for watch_id in watches {
            let _ = ctx
                .acquisition
                .unsubscribe_download_watch(&watch_id, &op.id)
                .await;
        }
        if let Ok(mut inner) = op.inner.lock() {
            for entry in &mut inner.tracks {
                if entry.state == track_state::WATCHING {
                    entry.state = track_state::CANCELLED;
                }
            }
        }
        self.emit(ctx, &op, None);
        Ok(status_full(ctx, &op))
    }

    /// Hand finished downloads to the library connector again (Lidarr add-album and scan, then
    /// Jellyfin) when their earlier handoff failed or never ran. Idempotent: an already imported
    /// download is reported, not repeated, and a handoff that is still running is refused.
    pub async fn retry_import(
        &self,
        ctx: &ServiceCtx,
        job_id: Option<&str>,
        operation_id: Option<&str>,
        dry_run: bool,
    ) -> Result<Value, CommandError> {
        let ids: Vec<String> = match (job_id, operation_id) {
            (Some(job), None) => vec![job.to_owned()],
            (None, Some(op_id)) => {
                let op = self.find(op_id).ok_or_else(|| {
                    CommandError::new(ErrorCode::NotFound, "Download operation was not found")
                })?;
                let inner = op
                    .inner
                    .lock()
                    .map_err(|_| CommandError::failed("Operation state unavailable"))?;
                inner
                    .tracks
                    .iter()
                    .filter_map(|t| t.job_id.clone())
                    .collect()
            }
            _ => return Err(CommandError::invalid_argument("Give jobId or operationId")),
        };
        let connector = self
            .connector
            .read()
            .ok()
            .and_then(|slot| slot.clone())
            .ok_or_else(|| CommandError::failed("This host has no library connector"))?;
        let mut jobs = Vec::new();
        for id in &ids {
            let job = ctx
                .store
                .get_job_if_exists(id)
                .map_err(CommandError::failed)?
                .ok_or_else(|| CommandError::new(ErrorCode::NotFound, "Download was not found"))?;
            if job.state == "completed" && job.output_path.is_some() {
                jobs.push(job);
            }
        }
        if jobs.is_empty() {
            return Err(CommandError::failed(
                "Only a finished download with its file can be imported again",
            ));
        }
        let job_ids: Vec<String> = jobs.iter().map(|job| job.id.clone()).collect();
        let plan = connector
            .plan_retry(&job_ids, !dry_run)
            .map_err(CommandError::failed)?;
        if !plan.running.is_empty() || (!dry_run && connector.busy()) {
            return Err(CommandError::failed(
                "A library import is already running for this download; wait for it to finish",
            ));
        }
        if dry_run || plan.rerun.is_empty() {
            return Ok(json!({"plan": plan, "retried": false}));
        }
        let rerun: Vec<&DownloadJob> = jobs
            .iter()
            .filter(|job| plan.rerun.contains(&job.id))
            .collect();
        let kind = if rerun.iter().any(|job| {
            job.track.provider == "linked-recording" || self.album_operation(job).is_some()
        }) {
            DownloadKind::Album
        } else {
            DownloadKind::Track
        };
        // An explicit retry is the user's request: import the recognized tracks even when the
        // album is only partly here (a single downloaded track).
        let event = Self::retry_event(&rerun, kind);
        let outcome = connector.on_download_finished(event).await;
        Ok(json!({"plan": plan, "retried": true, "result": outcome}))
    }

    /// Answer "7 of 10 ready": `importNow` cancels the transfers still waiting,
    /// so the finished tracks are handed to Lidarr; `keepWaiting` asks again later.
    pub async fn resolve_album_import(
        &self,
        ctx: &ServiceCtx,
        id: &str,
        action: &str,
    ) -> Result<Value, CommandError> {
        let op = self.find(id).ok_or_else(|| {
            CommandError::new(ErrorCode::NotFound, "Download operation was not found")
        })?;
        if action == "importRecognized" {
            return self.import_recognized(ctx, &op).await;
        }
        let jobs: Vec<String> = {
            let mut inner = op
                .inner
                .lock()
                .map_err(|_| CommandError::failed("Operation state unavailable"))?;
            if inner.ready_since.is_none() {
                return Err(CommandError::failed(
                    "This album is not waiting on a decision",
                ));
            }
            match action {
                "keepWaiting" => {
                    inner.ready_since = Some(std::time::Instant::now());
                    Vec::new()
                }
                "importNow" => inner
                    .tracks
                    .iter()
                    .filter(|t| t.state == track_state::QUEUED)
                    .filter_map(|t| t.job_id.clone())
                    .collect(),
                _ => {
                    return Err(CommandError::invalid_argument(
                        "action must be importNow or keepWaiting",
                    ))
                }
            }
        };
        for job_id in jobs {
            if let Ok(Some(job)) = ctx.store.get_job_if_exists(&job_id) {
                if !job_terminal(&job.state) {
                    let _ = ctx.acquisition.cancel(&job_id).await;
                }
            }
        }
        self.emit(ctx, &op, None);
        Ok(status_full(ctx, &op))
    }

    /// The user chose to import the tracks Lidarr recognized in an incomplete
    /// album. Only offered once Lidarr declined the album for missing tracks.
    async fn import_recognized(
        &self,
        ctx: &ServiceCtx,
        op: &Arc<Operation>,
    ) -> Result<Value, CommandError> {
        let ids: Vec<String> = op
            .inner
            .lock()
            .map_err(|_| CommandError::failed("Operation state unavailable"))?
            .tracks
            .iter()
            .filter(|t| t.state == track_state::COMPLETED)
            .filter_map(|t| t.job_id.clone())
            .collect();
        let jobs: Vec<DownloadJob> = ids
            .iter()
            .filter_map(|id| ctx.store.get_job_if_exists(id).ok().flatten())
            .filter(|j| j.state == "completed")
            .collect();
        let offered = jobs.iter().any(|job| {
            ctx.store
                .download_import(&job.id)
                .ok()
                .flatten()
                .and_then(|import| import["attempt"].as_str().map(str::to_owned))
                .and_then(|attempt| ctx.store.download_handoff(&attempt).ok())
                .and_then(|m| serde_json::from_str::<Value>(&m).ok())
                .is_some_and(|m| m["partial"].as_u64().is_some())
        });
        if jobs.is_empty() || !offered {
            return Err(CommandError::failed(
                "Lidarr has not offered to import part of this album",
            ));
        }
        let refs: Vec<&DownloadJob> = jobs.iter().collect();
        let mut event = Self::event_for(&refs, DownloadKind::Album);
        event.manual_import = true;
        self.run_hooks(event);
        self.emit(ctx, op, None);
        Ok(status_full(ctx, op))
    }

    /// What a retry would redo, as `(track index, action)`.
    fn retry_plan(&self, ctx: &ServiceCtx, op: &Arc<Operation>) -> Vec<(usize, &'static str)> {
        let Ok(inner) = op.inner.lock() else {
            return Vec::new();
        };
        inner
            .tracks
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| match entry.state {
                track_state::SKIPPED | track_state::FAILED | track_state::CANCELLED
                    if entry.job_id.is_none() =>
                {
                    Some((index, "match"))
                }
                track_state::QUEUED | track_state::FAILED | track_state::CANCELLED => entry
                    .job_id
                    .as_deref()
                    .and_then(|id| ctx.store.get_job_if_exists(id).ok().flatten())
                    .filter(|job| job_retryable(&job.state))
                    .map(|_| (index, "retry")),
                _ => None,
            })
            .collect()
    }

    /// Preview of [`DownloadService::retry`].
    pub fn retry_preview(&self, ctx: &ServiceCtx, id: &str) -> Result<Value, CommandError> {
        let op = self.find(id).ok_or_else(|| {
            CommandError::new(ErrorCode::NotFound, "Download operation was not found")
        })?;
        let plan = self.retry_plan(ctx, &op);
        Ok(json!({
            "operationId": op.id,
            "tracks": plan.iter().map(|(index, action)| json!({"index": index, "action": action})).collect::<Vec<_>>(),
        }))
    }

    /// Redo what did not finish: re-match tracks without a job (skipped,
    /// failed, cancelled) and retry failed/cancelled jobs.
    pub async fn retry(
        self: &Arc<Self>,
        ctx: &ServiceCtx,
        id: &str,
    ) -> Result<Value, CommandError> {
        let op = self.find(id).ok_or_else(|| {
            CommandError::new(ErrorCode::NotFound, "Download operation was not found")
        })?;
        if op.inner.lock().map(|i| i.matching).unwrap_or(false) {
            return Err(CommandError::new(
                ErrorCode::Busy,
                "The operation is still matching tracks",
            ));
        }
        let plan = self.retry_plan(ctx, &op);
        if plan.is_empty() {
            return Err(CommandError::failed(
                "Nothing in this operation can be retried",
            ));
        }
        {
            // Held until the operation is marked, so racing calls keep the limits.
            let operations = self
                .operations
                .lock()
                .map_err(|_| CommandError::failed("Download operations are unavailable"))?;
            admit_worker(&operations, Some(&op), |op| reconcile(ctx, op))?;
            let mut inner = op
                .inner
                .lock()
                .map_err(|_| CommandError::failed("Operation state unavailable"))?;
            if inner.matching || self.stopping.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(CommandError::failed("Operation busy or stopping"));
            }
            inner.cancelled = false;
            inner.matching = true;
            // A retry by someone who may not spend keeps it so; the mark only ever adds.
            for entry in &mut inner.tracks {
                entry.track = download_caller(std::mem::take(&mut entry.track));
            }
            if let Some(tx) = &inner.cancel {
                tx.send_replace(true);
            }
        }
        let mut rematch = Vec::new();
        for (index, action) in plan {
            if op.inner.lock().is_ok_and(|inner| inner.cancelled) {
                break;
            }
            if action == "match" {
                if let Ok(mut inner) = op.inner.lock() {
                    let entry = &mut inner.tracks[index];
                    entry.state = track_state::PENDING;
                    entry.reason = None;
                }
                rematch.push(index);
                continue;
            }
            let job_id = op
                .inner
                .lock()
                .ok()
                .and_then(|i| i.tracks[index].job_id.clone());
            let Some(job_id) = job_id else { continue };
            let retried =
                crate::shared::retry_download(&ctx.acquisition, &ctx.store, &job_id).await;
            if op.inner.lock().is_ok_and(|inner| inner.cancelled) {
                if let Ok(job) = retried {
                    let _ = ctx.acquisition.cancel(&job.id).await;
                }
                break;
            }
            if let Ok(mut inner) = op.inner.lock() {
                let entry = &mut inner.tracks[index];
                match retried {
                    Ok(job) => {
                        entry.state = track_state::QUEUED;
                        entry.job_id = Some(job.id);
                        entry.reason = None;
                    }
                    Err(error) => {
                        entry.state = track_state::FAILED;
                        entry.reason = Some(error);
                    }
                }
            }
        }
        self.spawn_worker(ctx.clone(), op.clone(), rematch);
        self.emit(ctx, &op, None);
        Ok(status_full(ctx, &op))
    }

    /// Plan of a request, with no network. Used by `dryRun`.
    pub fn plan(
        &self,
        ctx: &ServiceCtx,
        kind: &str,
        name: &str,
        tracks: &[OperationTrack],
        params: &OperationParams,
    ) -> Value {
        let settings = ctx.store.settings().unwrap_or_default();
        let providers = download_pick::provider_order(
            &settings,
            params.source_provider.as_deref(),
            ctx.acquisition.bandcamp_playback_enabled(),
        );
        json!({
            "kind": kind,
            "name": name,
            "destination": self.destination,
            "outputProfile": params.output_profile,
            "providers": providers,
            "autoPick": params.auto,
            "tracks": tracks.iter().enumerate().map(|(index, t)| json!({
                "index": index,
                "trackId": t.track.id,
                "artist": t.track.artist,
                "title": t.track.title,
                "source": if t.pick.is_some() { "pick" } else if params.auto { "auto" } else { "needsChoice" },
            })).collect::<Vec<_>>(),
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedTrack {
    track: Track,
    pick: Option<Candidate>,
    state: String,
    job_id: Option<String>,
    watch_id: Option<String>,
    reason: Option<String>,
    provider: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedOperation {
    id: String,
    kind: String,
    name: String,
    created_at: String,
    signature: String,
    params: OperationParams,
    #[serde(default)]
    withhold_accounts: bool,
    cancelled: bool,
    tracks: Vec<SavedTrack>,
}

/// Save the operation so it survives a restart of the host.
fn persist(ctx: &ServiceCtx, op: &Arc<Operation>) {
    let Ok(inner) = op.inner.lock() else { return };
    let saved = SavedOperation {
        id: op.id.clone(),
        kind: op.kind.to_owned(),
        name: op.name.clone(),
        created_at: op.created_at.clone(),
        signature: op.signature.clone(),
        params: op.params.clone(),
        withhold_accounts: op.withhold_accounts,
        cancelled: inner.cancelled,
        tracks: inner
            .tracks
            .iter()
            .map(|t| SavedTrack {
                track: t.track.clone(),
                pick: t.pick.clone(),
                state: t.state.to_owned(),
                job_id: t.job_id.clone(),
                watch_id: t.watch_id.clone(),
                reason: t.reason.clone(),
                provider: t.provider.clone(),
            })
            .collect(),
    };
    if let Ok(payload) = serde_json::to_string(&saved) {
        let _ = ctx.store.save_download_operation(&op.id, op.seq, &payload);
    }
}

enum Outcome {
    Waiting,
    Skipped(String),
}

fn skip_reason(failures: &[String]) -> String {
    let tail: Vec<&str> = failures
        .iter()
        .rev()
        .take(3)
        .rev()
        .map(String::as_str)
        .collect();
    if tail.is_empty() {
        "no suitable source found".into()
    } else {
        tail.join("; ")
    }
}

/// The audio source a track already points at (an imported or saved audio
/// search row), tried before searching.
fn linked_source(track: &Track) -> Option<Candidate> {
    serde_json::from_value(track.provenance.get("audioCandidate")?.clone()).ok()
}

/// Bring the per-track state in line with its job: a queued track whose job
/// has ended is completed, failed (with the job's reason) or cancelled, so an
/// operation never keeps showing `queued` for work that is over. Returns
/// whether anything changed.
fn reconcile_inner(inner: &mut OpInner, jobs: &[Option<DownloadJob>]) -> bool {
    let mut changed = false;
    for (entry, job) in inner.tracks.iter_mut().zip(jobs) {
        if entry.state != track_state::QUEUED {
            continue;
        }
        let Some(job) = job else { continue };
        match job.state.as_str() {
            // The scheduler may not yet have moved the watch back to waiting.
            "failed" | "interrupted" if entry.watch_id.is_some() => {
                entry.state = track_state::WATCHING;
                entry.job_id = None;
                entry.reason = None;
            }
            "completed" => {
                entry.state = track_state::COMPLETED;
                entry.reason = None;
            }
            "cancelled" => {
                entry.state = track_state::CANCELLED;
                entry.reason = Some(job.error.clone().unwrap_or_else(|| "Cancelled".into()));
            }
            "failed" => {
                entry.state = track_state::FAILED;
                entry.reason = Some(
                    job.error
                        .clone()
                        .filter(|e| !e.trim().is_empty())
                        .unwrap_or_else(|| "The download failed".into()),
                );
            }
            "interrupted" => {
                entry.state = track_state::FAILED;
                entry.reason = Some(
                    job.error
                        .clone()
                        .filter(|e| !e.trim().is_empty())
                        .unwrap_or_else(|| {
                            "Interrupted by a restart; retry the operation to resume".into()
                        }),
                );
            }
            _ => continue,
        }
        changed = true;
    }
    changed
}

/// A queued track whose job record no longer exists has nothing left to wait
/// for. Only for jobs read successfully while holding the operation lock: an
/// unread job is not a removed one.
fn drop_removed_jobs(inner: &mut OpInner, found: &HashMap<String, DownloadJob>) -> bool {
    let mut changed = false;
    for entry in &mut inner.tracks {
        if entry.state == track_state::QUEUED
            && entry.watch_id.is_none()
            && entry
                .job_id
                .as_deref()
                .is_some_and(|id| !found.contains_key(id))
        {
            entry.state = track_state::CANCELLED;
            entry.job_id = None;
            entry.reason = Some("The download record was removed".into());
            changed = true;
        }
    }
    changed
}

/// A queued job is one attempt. Keep following its watch until the request ends.
fn follows_watch(t: &OpTrack) -> bool {
    t.watch_id.is_some() && matches!(t.state, track_state::WATCHING | track_state::QUEUED)
}

fn follow_watches(ctx: &ServiceCtx, inner: &mut OpInner) -> bool {
    if !inner.tracks.iter().any(follows_watch) {
        return false;
    }
    let Ok(watches) = ctx.acquisition.list_download_watches() else {
        return false;
    };
    apply_watches(inner, &watches)
}

fn apply_watches(
    inner: &mut OpInner,
    watches: &[burrata_providers::acquisition::DownloadWatch],
) -> bool {
    let mut changed = false;
    for entry in inner.tracks.iter_mut().filter(|t| follows_watch(t)) {
        let Some(watch) = entry
            .watch_id
            .as_deref()
            .and_then(|id| watches.iter().find(|w| w.id == id))
        else {
            continue;
        };
        let (state, job_id) = match (watch.state.as_str(), watch.job_id.as_ref()) {
            ("completed", id) => (track_state::COMPLETED, id),
            ("cancelled", _) => (track_state::CANCELLED, None),
            ("queued", Some(id)) => (track_state::QUEUED, Some(id)),
            _ => (track_state::WATCHING, None),
        };
        if entry.state != state || entry.job_id.as_ref() != job_id {
            entry.state = state;
            entry.job_id = job_id.cloned();
            entry.reason = (state == track_state::CANCELLED).then(|| "Cancelled".into());
            changed = true;
        }
    }
    changed
}

fn with_operation_jobs<T>(
    ctx: &ServiceCtx,
    op: &Arc<Operation>,
    project: impl FnOnce(&OpInner, &[Option<DownloadJob>]) -> T,
) -> Option<T> {
    let mut inner = op.inner.lock().ok()?;
    let followed = follow_watches(ctx, &mut inner);
    // Acquisition can commit independently of the operation lock. Observe
    // each job once, then use that same state for both summary and track rows.
    let ids: Vec<&str> = inner
        .tracks
        .iter()
        .filter_map(|entry| entry.job_id.as_deref())
        .collect();
    let read = ctx.store.get_jobs_if_exist(&ids);
    let complete = read.is_ok();
    let found = read.unwrap_or_default();
    let removed = complete && drop_removed_jobs(&mut inner, &found);
    let (result, reconciled) = project_jobs(&mut inner, &found, project);
    drop(inner);
    if reconciled || followed || removed {
        persist(ctx, op);
    }
    Some(result)
}

/// Reconcile the tracks with already-read jobs and project the result. Also
/// returns whether a track changed (and so needs saving).
fn project_jobs<T>(
    inner: &mut OpInner,
    found: &HashMap<String, DownloadJob>,
    project: impl FnOnce(&OpInner, &[Option<DownloadJob>]) -> T,
) -> (T, bool) {
    let mut jobs = inner
        .tracks
        .iter()
        .map(|entry| {
            entry
                .job_id
                .as_deref()
                // Tracks sharing one job each see it.
                .and_then(|id| found.get(id).cloned())
        })
        .collect::<Vec<_>>();
    let changed = reconcile_inner(inner, &jobs);
    // Do not project an abandoned attempt into the current operation summary.
    for (entry, job) in inner.tracks.iter().zip(&mut jobs) {
        if entry.state == track_state::WATCHING
            || (entry.state == track_state::COMPLETED
                && job.as_ref().is_some_and(|j| j.state != "completed"))
        {
            *job = None;
        }
    }
    (project(inner, &jobs), changed)
}

fn reconcile(ctx: &ServiceCtx, op: &Arc<Operation>) {
    with_operation_jobs(ctx, op, |_, _| ());
}

fn counts(inner: &OpInner, jobs: &[Option<DownloadJob>]) -> Value {
    let mut by_state = std::collections::BTreeMap::<&str, usize>::new();
    let mut downloading = 0usize;
    let mut completed = 0usize;
    let mut job_failed = 0usize;
    let mut interrupted = 0usize;
    for (entry, job) in inner.tracks.iter().zip(jobs) {
        *by_state.entry(entry.state).or_default() += 1;
        if job.is_none() && entry.state == track_state::COMPLETED {
            // The job's list entry was retired after it finished; the track keeps the outcome.
            completed += 1;
        }
        if let Some(job) = job {
            match job.state.as_str() {
                "completed" => completed += 1,
                "interrupted" => {
                    interrupted += 1;
                    job_failed += 1;
                }
                s if job_terminal(s) => job_failed += 1,
                _ => downloading += 1,
            }
        }
    }
    json!({
        "requested": inner.tracks.len(),
        "pending": by_state.get(track_state::PENDING).copied().unwrap_or(0)
            + by_state.get(track_state::MATCHING).copied().unwrap_or(0),
        "queued": by_state.get(track_state::QUEUED).copied().unwrap_or(0),
        "watching": by_state.get(track_state::WATCHING).copied().unwrap_or(0),
        "skipped": by_state.get(track_state::SKIPPED).copied().unwrap_or(0),
        "failed": by_state.get(track_state::FAILED).copied().unwrap_or(0),
        "cancelled": by_state.get(track_state::CANCELLED).copied().unwrap_or(0),
        "downloading": downloading,
        "completed": completed,
        "jobFailed": job_failed,
        // Jobs stopped by a restart or shutdown (also counted in `jobFailed`
        // and shown as `failed` tracks); retrying the operation resumes them.
        "interrupted": interrupted,
    })
}

/// matching | downloading | completed | partial | failed | cancelled
fn op_state_in(inner: &OpInner, jobs: &[Option<DownloadJob>]) -> &'static str {
    if inner.matching {
        return "matching";
    }
    let mut active = false;
    let mut completed = 0usize;
    for (entry, job) in inner.tracks.iter().zip(jobs) {
        match job {
            Some(job) if job.state == "completed" => completed += 1,
            Some(job) if !job_terminal(&job.state) => active = true,
            Some(_) => {}
            // The job's list entry was retired after it finished; the track keeps the outcome.
            None if entry.state == track_state::COMPLETED => completed += 1,
            None => {}
        }
    }
    if inner.cancelled && !active {
        return "cancelled";
    }
    if active
        || inner
            .tracks
            .iter()
            .any(|t| t.state == track_state::QUEUED && follows_watch(t))
    {
        return "downloading";
    }
    if completed == inner.tracks.len() {
        "completed"
    } else if completed > 0
        || inner
            .tracks
            .iter()
            .any(|t| t.state == track_state::WATCHING)
    {
        "partial"
    } else {
        "failed"
    }
}

fn status_summary(ctx: &ServiceCtx, op: &Arc<Operation>) -> Value {
    operation_status(ctx, op, false, None)
}

/// For an album with finished tracks and others still waiting: how many are
/// ready, and whether it has waited long enough to ask the user whether to
/// import what is ready ("7 of 10 ready: Import now / Keep waiting").
fn album_import(inner: &OpInner, counts: &Value) -> Value {
    let Some(since) = inner.ready_since else {
        return Value::Null;
    };
    let n = |key: &str| counts[key].as_u64().unwrap_or(0);
    json!({
        "ready": n("completed"),
        "waiting": n("queued") + n("downloading") + n("pending"),
        "total": inner.tracks.len(),
        "decisionNeeded": since.elapsed() >= ALBUM_PROMPT_AFTER,
    })
}

/// Attach the persisted library handoff verdict to one operation track row.
/// Only the status fields are exposed: the full manifest carries private host paths.
fn attach_import_verdict(
    store: &burrata_store::storage::Store,
    row: &mut Value,
    job_id: Option<&str>,
    manifests: &mut std::collections::HashMap<String, Value>,
) {
    let Some(job_id) = job_id else { return };
    let Ok(Some(import)) = store.download_import(job_id) else {
        return;
    };
    row["importDone"] = import["done"].clone();
    let Some(attempt) = import["attempt"].as_str() else {
        return;
    };
    let manifest = manifests.entry(attempt.to_owned()).or_insert_with(|| {
        store
            .download_handoff(attempt)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .unwrap_or_default()
    });
    row["importStatus"] = manifest["result"]["status"].clone();
    row["jellyfin"] = manifest["result"]["jellyfin"].clone();
    // How many tracks Lidarr recognized when it declined an
    // incomplete album; the user may choose to import them.
    row["importPartial"] = manifest["partial"].clone();
}

fn status_full(ctx: &ServiceCtx, op: &Arc<Operation>) -> Value {
    operation_status(ctx, op, true, None)
}

fn operation_status(
    ctx: &ServiceCtx,
    op: &Arc<Operation>,
    include_tracks: bool,
    track_index: Option<usize>,
) -> Value {
    with_operation_jobs(ctx, op, |inner, jobs| {
        let counts = counts(inner, jobs);
        let album_import = album_import(inner, &counts);
        let mut value = json!({
            "operationId": op.id,
            "kind": op.kind,
            "name": op.name,
            "destination": op.destination,
            "createdAt": op.created_at,
            "state": op_state_in(inner, jobs),
            "counts": counts,
            "albumImport": album_import,
        });
        if let Some((index, entry)) = track_index.and_then(|i| inner.tracks.get(i).map(|t| (i, t)))
        {
            value["track"] = json!({
                "index": index,
                "trackId": entry.track.id,
                "state": entry.state,
                "jobId": entry.job_id,
                "reason": entry.reason,
            });
        }
        if include_tracks {
            let mut manifests = std::collections::HashMap::new();
            value["tracks"] = Value::Array(
                inner
                    .tracks
                    .iter()
                    .zip(jobs)
                    .enumerate()
                    .map(|(index, (entry, job))| {
                        let job_state_interrupted =
                            job.as_ref().is_some_and(|job| job.state == "interrupted");
                        let job = job.as_ref().map(|job| {
                        json!({"state": job.state, "progress": job.progress, "error": job.error})
                    });
                        let mut row = json!({
                            "index": index,
                            "trackId": entry.track.id,
                            "artist": entry.track.artist,
                            "title": entry.track.title,
                            "state": entry.state,
                            "provider": entry.provider,
                            "jobId": entry.job_id,
                            "watchId": entry.watch_id,
                            "reason": entry.reason,
                            "interrupted": job_state_interrupted,
                            "job": job,
                        });
                        attach_import_verdict(
                            &ctx.store,
                            &mut row,
                            entry.job_id.as_deref(),
                            &mut manifests,
                        );
                        row
                    })
                    .collect(),
            );
        }
        value
    })
    .unwrap_or_else(|| json!({"operationId": op.id, "state": "unknown"}))
}

struct DownloadEventTap {
    inner: Arc<dyn EventSink>,
    service: Arc<DownloadService>,
}

impl EventSink for DownloadEventTap {
    fn emit_json(&self, event: &str, payload: Value) {
        if event == "download-progress" && payload["state"] == "completed" {
            if let Ok(job) = serde_json::from_value::<DownloadJob>(payload.clone()) {
                self.service.job_finished(&job);
            }
        }
        self.inner.emit_json(event, payload);
    }

    fn try_emit_json(&self, event: &str, payload: Value) -> Result<(), String> {
        if event == "download-progress" && payload["state"] == "completed" {
            if let Ok(job) = serde_json::from_value::<DownloadJob>(payload.clone()) {
                self.service.job_finished(&job);
            }
        }
        self.inner.try_emit_json(event, payload)
    }
}

/// [`SourceOps`] over the real providers.
pub struct CtxSourceOps {
    ctx: ServiceCtx,
    settings: Settings,
    cancel: watch::Receiver<bool>,
    /// Soulseek uploaders to skip, by track id (stalled transfers).
    avoid: std::collections::HashMap<String, Vec<String>>,
}

impl CtxSourceOps {
    pub fn new(ctx: &ServiceCtx, settings: Settings, cancel: watch::Receiver<bool>) -> Self {
        Self {
            ctx: ctx.clone(),
            settings,
            cancel,
            avoid: Default::default(),
        }
    }

    pub fn avoiding(mut self, avoid: std::collections::HashMap<String, Vec<String>>) -> Self {
        self.avoid = avoid;
        self
    }
}

/// Keep the caller's spending restrictions when the download moves to a worker.
pub(crate) fn download_caller(mut track: Track) -> Track {
    if !crate::dispatch::may_spend()
        || burrata_store::storage::is_non_owner_call()
        || !crate::device_sync::CALLER
            .try_with(|caller| caller.owner)
            .unwrap_or(true)
    {
        if !track.provenance.is_object() {
            track.provenance = json!({});
        }
        track.provenance["guestDownload"] = json!(true);
    }
    track
}

/// Drop candidates uploaded by a user in `avoid`.
fn without_uploaders(mut candidates: Vec<Candidate>, avoid: &[String]) -> Vec<Candidate> {
    candidates.retain(|c| {
        c.uploader
            .as_deref()
            .is_none_or(|user| !avoid.iter().any(|a| a.eq_ignore_ascii_case(user)))
    });
    candidates
}

impl SourceOps for CtxSourceOps {
    fn soulseek_help<'a>(
        &'a self,
        track: &'a Track,
        rows: Vec<Candidate>,
    ) -> BoxFuture<'a, Option<Candidate>> {
        Box::pin(async move {
            burrata_providers::playback_sources::ai_match::soulseek::automatic(
                &self.ctx.acquisition,
                track,
                rows,
                &self.settings,
                false,
                self.avoid
                    .get(&track.id)
                    .map(Vec::as_slice)
                    .unwrap_or_default(),
                self.cancel.clone(),
            )
            .await
        })
    }

    fn find<'a>(
        &'a self,
        track: &'a Track,
        provider: &'a str,
    ) -> BoxFuture<'a, Result<Vec<Candidate>, String>> {
        Box::pin(async move {
            if provider == "slskd" {
                let found = self
                    .ctx
                    .acquisition
                    .find_candidates(track, &[provider.to_owned()], &self.settings)
                    .await?;
                Ok(match self.avoid.get(&track.id) {
                    Some(avoid) => without_uploaders(found, avoid),
                    None => found,
                })
            } else {
                self.ctx
                    .acquisition
                    .find_download_candidates_with_cached_aliases(
                        track,
                        provider,
                        &self.settings,
                        self.cancel.clone(),
                        PlaybackDeadline::after(WEB_SEARCH_BUDGET),
                    )
                    .await
            }
        })
    }

    fn inspect<'a>(
        &'a self,
        track: &'a Track,
        candidate: &'a Candidate,
    ) -> BoxFuture<'a, Result<Candidate, String>> {
        Box::pin(async move {
            self.ctx
                .acquisition
                .inspect_formats(track, candidate, &self.settings)
                .await
        })
    }

    fn assess(&self, track: &Track, candidate: &Candidate) -> Result<MatchAssessment, String> {
        burrata_providers::download_verification::assess_with_saved_matching_settings(
            &self.ctx.store,
            track,
            candidate,
        )
    }

    fn cancelled(&self) -> bool {
        *self.cancel.borrow()
    }
}

/// The MusicBrainz release group a track belongs to, from whichever
/// provenance field a catalog, MusicBrainz lookup or embedded tag filled.
pub fn release_group_id(provenance: &Value) -> Option<String> {
    [
        &provenance["musicbrainzReleaseGroupId"],
        &provenance["releaseGroupId"],
        &provenance["catalog"]["releaseGroupId"],
        &provenance["embeddedIdentifiers"]["musicbrainzReleaseGroupId"],
    ]
    .into_iter()
    .filter_map(Value::as_str)
    .find(|id| burrata_store::spotify_mb_crosswalk::valid_mbid(id))
    .map(str::to_ascii_lowercase)
}

/// Record the release group under `musicbrainzReleaseGroupId` so Lidarr and
/// Jellyfin lookups can use it.
pub fn stamp_release_group_id(track: &mut Track) {
    if !track.provenance.is_object() {
        return;
    }
    if let Some(id) = release_group_id(&track.provenance) {
        track.provenance["musicbrainzReleaseGroupId"] = json!(id);
    }
}

/// Warm the artist-alias cache for `track` so the match policy can accept a
/// credit that differs by alias, as the app does before it matches a download.
pub async fn prepare_identity(
    ctx: &ServiceCtx,
    track: &Track,
    cancel: watch::Receiver<bool>,
) -> Result<(), String> {
    let trace = burrata_providers::playback_sources::SourceTrace::new(None, None, None);
    burrata_providers::artist_alias_lookup::prepare_download_match_identity(
        &ctx.acquisition,
        track,
        cancel,
        &trace,
    )
    .await
}

/// Deezer API root; tests point it at a local fake.
fn deezer_api_base() -> String {
    std::env::var("BURRATA_DEEZER_API_BASE")
        .ok()
        .filter(|base| !base.trim().is_empty())
        .unwrap_or_else(|| "https://api.deezer.com".into())
}

fn leading_number(name: &str) -> Option<u32> {
    let stem = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let digits: String = stem.chars().take_while(char::is_ascii_digit).collect();
    let number = digits.parse::<u32>().ok()?;
    let rest = stem[digits.len()..].trim_start();
    // "03 - Title", "03. Title", "03 Title" -- not "1979" or "7 rings".
    ((1..=999).contains(&number)
        && digits.len() <= 3
        && (rest.starts_with(['-', '.', '_']) || digits.len() == 2))
        .then_some(number)
}

/// A track number the source itself states, without a network call.
fn candidate_track_number(candidate: &Candidate) -> Option<u32> {
    let meta = candidate.source_metadata.as_ref()?;
    for value in [
        &meta["trackNumber"],
        &meta["track_number"],
        &meta["pageMetadata"]["metadata"]["trackNumber"],
    ] {
        if let Some(n) = value.as_u64().filter(|n| (1..=999).contains(n)) {
            return Some(n as u32);
        }
    }
    None
}

/// Give a track without a number its real one, so the published file is not
/// named `01 - ...` for every track of an album. Order of trust: what the
/// source states, the Soulseek file name, then Deezer's own track record.
/// Best effort: on failure the track is left as it was.
pub async fn fill_track_number(track: &mut Track, candidate: &Candidate) {
    if track.track_number.is_some_and(|n| n > 0) {
        return;
    }
    let mut found = candidate_track_number(candidate);
    if found.is_none() {
        if let Some(burrata_core::models::CandidateSource::Soulseek { filename, .. }) =
            &candidate.source
        {
            found = leading_number(filename);
        }
    }
    if found.is_none() && track.provider == "deezer" && !track.provider_id.is_empty() {
        let url = format!("{}/track/{}", deezer_api_base(), track.provider_id);
        if let Ok(client) = reqwest::Client::builder()
            .timeout(Duration::from_secs(6))
            .build()
        {
            if let Ok(response) = client.get(url).send().await {
                if let Ok(body) = response.json::<Value>().await {
                    found = body["track_position"]
                        .as_u64()
                        .filter(|n| (1..=999).contains(n))
                        .map(|n| n as u32);
                    if track.disc_number.is_none() {
                        track.disc_number = body["disk_number"]
                            .as_u64()
                            .filter(|n| (1..=99).contains(n))
                            .map(|n| n as u32);
                    }
                }
            }
        }
    }
    if let Some(number) = found {
        track.track_number = Some(number);
    }
}

/// How one job is queued.
#[derive(Default)]
pub struct EnqueueOptions<'a> {
    pub destination: &'a str,
    pub operation_id: Option<&'a str>,
    pub output_profile: &'a str,
    pub playlist_context: Option<DownloadPlaylistContext>,
    pub format_id: Option<String>,
    pub chapter_ids: Option<Vec<String>>,
    pub disposition: Option<ReplacementDisposition>,
}

async fn await_track_number(
    lookup: impl std::future::Future<Output = ()>,
    mut signal: watch::Receiver<bool>,
) -> Result<(), String> {
    if *signal.borrow() {
        return Err("Cancelled".into());
    }
    tokio::select! {
        biased;
        _=signal.changed()=>Err("Cancelled".into()),
        _=lookup=>if *signal.borrow(){Err("Cancelled".into())}else{Ok(())}
    }
}

/// Queue one download job. `explicit` marks a source the user chose, which
/// the downloader treats as the user's own choice.
pub async fn enqueue_job(
    ctx: &ServiceCtx,
    settings: &Settings,
    mut track: Track,
    candidate: Candidate,
    explicit: bool,
    options: EnqueueOptions<'_>,
) -> Result<DownloadJob, String> {
    if track.provider == burrata_providers::archive78::PROVIDER {
        return Err(burrata_providers::archive78::DOWNLOAD_REFUSED.into());
    }
    // Any other file would be a different recording from the tape.
    if track.provider == burrata_providers::relisten::PROVIDER
        && candidate.provider != burrata_providers::relisten::PROVIDER
    {
        return Err(burrata_providers::relisten::playback::NOT_A_SOURCE.into());
    }
    if !track.provenance.is_object() {
        track.provenance = json!({});
    }
    stamp_release_group_id(&mut track);
    track.provenance[PROVENANCE_DESTINATION] = json!(options.destination);
    track.provenance[PROVENANCE_HOST] = json!(host_name());
    // What was asked for, so the list can name the job even when the track
    // later loses its title (a bare source, a renamed file).
    for (key, value) in [
        ("requestedTitle", &track.title),
        ("requestedArtist", &track.artist),
    ] {
        if !value.trim().is_empty() && track.provenance.get(key).is_none() {
            track.provenance[key] = json!(value.trim());
        }
    }
    // A server records which paired device asked, so its owner can see who
    // queued what. Local callers (the server's own UI) are the owner.
    if options.destination == DESTINATION_SERVER {
        if let Ok(name) = crate::device_sync::CALLER.try_with(|caller| caller.name.clone()) {
            let name = name.trim();
            if !name.is_empty() && name.len() < 128 && !name.contains(char::is_control) {
                track.provenance[PROVENANCE_REQUESTED_BY] = json!(name);
            }
        }
    }
    if let Some(id) = options.operation_id {
        let op = ctx.downloads.find(id).ok_or("Download operation expired")?;
        let signal = op
            .inner
            .lock()
            .map_err(|_| "Operation unavailable")?
            .cancel
            .as_ref()
            .ok_or("Operation has stopped")?
            .subscribe();
        await_track_number(fill_track_number(&mut track, &candidate), signal).await?;
        if op
            .inner
            .lock()
            .map_err(|_| "Operation unavailable")?
            .cancelled
            || ctx
                .downloads
                .stopping
                .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err("Cancelled".into());
        }
        track.provenance[PROVENANCE_OPERATION] = json!(id);
        track.provenance["downloadOperationKind"] = json!(op.kind);
    } else {
        fill_track_number(&mut track, &candidate).await;
    }
    if explicit {
        track.provenance["userSelectedSource"] = json!(true);
    }
    if let Some(provenance) = track.provenance.as_object_mut() {
        provenance.remove("directLibraryPublication");
    }
    let mut settings = settings.clone();
    if ctx.downloads.destination == DESTINATION_SERVER {
        let connectors = crate::connectors::load_settings(&ctx.store)?;
        if connectors.direct_library() {
            let library = std::path::Path::new(&connectors.direct_library_folder);
            // Keep staging under the same root the daemon scans for recovery on startup.
            burrata_core::safe_copy::directory(library, false)
                .map_err(|_| "The direct music library folder does not exist or is linked")?;
            if std::path::Path::new(&settings.music_directory) != library {
                return Err(
                    "Set the server music directory to the direct library folder first".into(),
                );
            }
            if !matches!(options.output_profile, "" | "source") {
                return Err("Direct library downloads use one file in the source format".into());
            }
            track.provenance["directLibraryPublication"] = json!(true);
            settings.download_layout = burrata_core::models::DownloadLayout::LidarrJellyfin;
        }
    }
    let request = DownloadRequest {
        track,
        candidate,
        format_id: options.format_id,
        output_profile: if options.output_profile.is_empty() {
            "source".into()
        } else {
            options.output_profile.to_owned()
        },
        disposition: options.disposition.unwrap_or_default(),
        chapter_ids: options.chapter_ids,
        playlist_context: options.playlist_context,
    };
    let job = ctx.acquisition.enqueue(request, settings).await?;
    ctx.downloads.emit_job_status(&job.id, ImportStatus::Queued);
    Ok(job)
}

/// The name a download shows, never blank: the track title, else "artist –
/// title" as requested, else the file or source name, else "Untitled recording".
pub fn job_title(job: &DownloadJob) -> String {
    let clean = |value: &str| value.trim().to_owned();
    let text = |value: &Value| value.as_str().map(clean).unwrap_or_default();
    let title = clean(&job.track.title);
    if !title.is_empty() {
        return title;
    }
    let requested_title = text(&job.track.provenance["requestedTitle"]);
    let artist = {
        let own = clean(&job.track.artist);
        if own.is_empty() {
            text(&job.track.provenance["requestedArtist"])
        } else {
            own
        }
    };
    match (artist.is_empty(), requested_title.is_empty()) {
        (false, false) => return format!("{artist} \u{2013} {requested_title}"),
        (true, false) => return requested_title,
        _ => {}
    }
    let file_name = |raw: &str| {
        raw.split(['?', '#'])
            .next()
            .unwrap_or_default()
            .rsplit(['/', '\\'])
            .find(|part| !part.trim().is_empty())
            .map(clean)
            .unwrap_or_default()
    };
    [
        job.output_path
            .as_deref()
            .map(file_name)
            .unwrap_or_default(),
        file_name(&job.candidate.title),
        file_name(&job.candidate.url),
    ]
    .into_iter()
    .find(|name| !name.is_empty())
    .unwrap_or_else(|| "Untitled recording".to_owned())
}

/// A job as a tool returns it, with where it was queued.
pub fn job_json(job: DownloadJob) -> Value {
    let title = job_title(&job);
    // Whether a finished download's file is still where it was put.
    let file_missing = job.state == "completed"
        && job
            .output_path
            .as_deref()
            .is_some_and(|path| !std::path::Path::new(path).is_file());
    let mut value = safe_job(job);
    value["title"] = json!(title);
    let requested_by = value["track"]["provenance"][PROVENANCE_REQUESTED_BY].clone();
    if requested_by.as_str().is_some_and(|name| !name.is_empty()) {
        value["requestedBy"] = requested_by;
    }
    // Only what was recorded: a job with no destination is not claimed by any server.
    let destination = value["track"]["provenance"][PROVENANCE_DESTINATION].clone();
    if !destination.is_null() {
        value["destination"] = destination.clone();
    }
    let host = value["track"]["provenance"][PROVENANCE_HOST].clone();
    if !host.is_null() {
        value["host"] = host.clone();
        if destination == "server" {
            value["server"] = host;
        }
    }
    if file_missing {
        value["fileMissing"] = json!(true);
    }
    value
}

#[cfg(test)]
mod job_json_tests {
    use super::*;

    pub(super) fn job(state: &str, output: Option<&str>, provenance: Value) -> DownloadJob {
        let mut job: DownloadJob = serde_json::from_value(json!({
            "id": "j1", "track": {"id": "t", "provider": "library", "providerId": "t", "sourceUrl": "",
                "artist": "A", "title": "T", "favorite": false, "provenance": provenance},
            "candidate": {"id": "c", "provider": "youtube", "url": "https://x.test/v", "title": "T", "formats": [], "permission": "unknown", "confidence": "review", "score": 0.5, "reasons": [], "official": false},
            "state": state, "progress": 100.0, "error": null, "outputPath": output,
            "createdAt": "2026-12-13T00:00:00Z", "outputProfile": "source"
        }))
        .unwrap();
        job.output_path = output.map(str::to_owned);
        job
    }

    #[test]
    fn only_a_retry_asks_to_import_a_partly_present_album() {
        let one = job("completed", None, json!({}));
        assert!(!DownloadService::event_for(&[&one], DownloadKind::Album).manual_import);
        assert!(DownloadService::retry_event(&[&one], DownloadKind::Album).manual_import);
    }

    #[test]
    fn a_download_is_never_blank_and_server_jobs_name_who_asked() {
        let named = |mutate: &dyn Fn(&mut DownloadJob)| {
            let mut job = job("queued", None, json!({}));
            job.track.title = String::new();
            job.track.artist = String::new();
            job.candidate.title = String::new();
            job.candidate.url = String::new();
            mutate(&mut job);
            job_json(job)["title"].as_str().unwrap().to_owned()
        };
        assert_eq!(named(&|j| j.track.title = " Song ".into()), "Song");
        assert_eq!(
            named(&|j| {
                j.track.artist = "Band".into();
                j.track.provenance = json!({"requestedTitle": "Tune"});
            }),
            "Band \u{2013} Tune"
        );
        assert_eq!(
            named(&|j| j.track.provenance = json!({"requestedArtist": "A", "requestedTitle": "T"})),
            "A \u{2013} T"
        );
        assert_eq!(
            named(&|j| j.output_path = Some("/music/x/01 Track.flac".into())),
            "01 Track.flac"
        );
        assert_eq!(
            named(&|j| j.candidate.url = "https://x.test/files/clip.mp3?token=1".into()),
            "clip.mp3"
        );
        assert_eq!(named(&|_| {}), "Untitled recording");
        let asked = job_json(job(
            "queued",
            None,
            json!({"downloadDestination": "server", "requestedBy": "Laptop"}),
        ));
        assert_eq!(asked["requestedBy"], "Laptop");
        assert!(job_json(job("queued", None, json!({})))
            .get("requestedBy")
            .is_none());
    }

    #[test]
    fn a_job_reports_only_what_was_recorded_and_whether_its_file_is_still_there() {
        let dir = tempfile::tempdir().unwrap();
        let present = dir.path().join("a.flac");
        std::fs::write(&present, b"x").unwrap();
        // No recorded destination: nothing is claimed for any server.
        let bare = job_json(job("completed", present.to_str(), json!({})));
        assert!(bare.get("destination").is_none() && bare.get("server").is_none());
        assert!(bare.get("fileMissing").is_none());
        // Recorded on a server: its name and host come back.
        let on_server = job_json(job(
            "completed",
            present.to_str(),
            json!({"downloadDestination": "server", "downloadHost": "junco"}),
        ));
        assert_eq!(
            (
                on_server["destination"].clone(),
                on_server["server"].clone(),
                on_server["host"].clone()
            ),
            (json!("server"), json!("junco"), json!("junco"))
        );
        // A device download names its host but no server.
        let device = job_json(job(
            "completed",
            present.to_str(),
            json!({"downloadDestination": "device", "downloadHost": "phone"}),
        ));
        assert!(device.get("server").is_none());
        assert_eq!(device["host"], "phone");
        // A completed job whose file is gone is flagged; one still running is not.
        let gone = dir.path().join("gone.flac");
        assert_eq!(
            job_json(job("completed", gone.to_str(), json!({})))["fileMissing"],
            true
        );
        assert!(job_json(job("downloading", gone.to_str(), json!({})))
            .get("fileMissing")
            .is_none());
    }
}

#[cfg(test)]
mod persisted_import_tests {
    use super::*;
    use burrata_store::storage::Store;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(
            &dir.path().join("library.sqlite"),
            Arc::new(burrata_store::hooks::NoopStoreHooks),
        )
        .unwrap();
        store.enable_download_imports().unwrap();
        (dir, store)
    }

    fn completed_job(id: &str, output: &str) -> DownloadJob {
        serde_json::from_value(json!({
            "id": id,
            "track": {
                "id": "library:t", "provider": "library", "providerId": "t", "sourceUrl": "",
                "artist": "A", "title": "T", "favorite": false, "provenance": {}
            },
            "candidate": {
                "id": "c", "provider": "youtube", "url": "https://x.test/v", "title": "T",
                "formats": [], "permission": "unknown", "confidence": "review",
                "score": 0.5, "reasons": [], "official": false
            },
            "state": "completed", "progress": 100.0, "error": null, "outputPath": output,
            "createdAt": "2026-12-13T00:00:00Z", "outputProfile": "source"
        }))
        .unwrap()
    }

    #[test]
    fn exposes_persisted_import_verdict_without_host_paths() {
        let (dir, store) = store();
        let audio = dir.path().join("track.flac");
        std::fs::write(&audio, b"x").unwrap();
        let job = completed_job("job-done", audio.to_str().unwrap());
        store.save_job(&job).unwrap();
        let manifest = json!({
            "id": "attempt-1",
            "phase": "Completed",
            "result": {
                "jobId": "job-done",
                "status": "available",
                "message": "Confirmed 1 of 1 files.",
                "libraryPaths": ["/home/private/Music/Artist/Album/01 - Track.flac"],
                "jellyfin": "verified"
            },
            "partial": null
        });
        store
            .checkpoint_handoff("attempt-1", &["job-done"], &manifest.to_string(), true)
            .unwrap();
        let mut row = json!({});
        let mut manifests = std::collections::HashMap::new();
        attach_import_verdict(&store, &mut row, Some("job-done"), &mut manifests);
        assert_eq!(row["importStatus"], "available");
        assert_eq!(row["jellyfin"], "verified");
        assert_eq!(row["importDone"], true);
        assert_eq!(row["importPartial"], Value::Null);
        assert!(!row.to_string().contains("/home/private"));
    }

    #[test]
    fn reports_a_pending_handoff_and_leaves_other_rows_alone() {
        let (dir, store) = store();
        let audio = dir.path().join("pending.flac");
        std::fs::write(&audio, b"x").unwrap();
        let job = completed_job("job-pending", audio.to_str().unwrap());
        store.save_job(&job).unwrap();
        let mut row = json!({"trackId": "t"});
        let mut manifests = std::collections::HashMap::new();
        attach_import_verdict(&store, &mut row, Some("job-pending"), &mut manifests);
        assert_eq!(row["importDone"], false);
        assert!(row.get("importStatus").is_none());
        assert!(row.get("jellyfin").is_none());

        let mut missing = json!({"trackId": "t"});
        attach_import_verdict(&store, &mut missing, Some("no-such-job"), &mut manifests);
        assert_eq!(missing, json!({"trackId": "t"}));
    }
}

#[cfg(test)]
mod release_group_tests {
    use super::*;

    const GROUP: &str = "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";

    #[test]
    fn release_group_comes_from_whichever_field_the_source_filled() {
        for provenance in [
            json!({"musicbrainzReleaseGroupId": GROUP}),
            json!({"releaseGroupId": GROUP.to_uppercase()}),
            json!({"catalog": {"releaseGroupId": GROUP}}),
            json!({"embeddedIdentifiers": {"musicbrainzReleaseGroupId": GROUP}}),
        ] {
            assert_eq!(release_group_id(&provenance).as_deref(), Some(GROUP));
        }
        assert_eq!(release_group_id(&json!({"releaseGroupId": "nope"})), None);
        assert_eq!(release_group_id(&json!({})), None);
        assert_eq!(release_group_id(&Value::Null), None);
    }

    #[test]
    fn stamping_fills_the_key_lidarr_lookups_read() {
        let mut track = Track::default();
        track.provenance = json!({"catalogProvider": "musicbrainz", "releaseGroupId": GROUP});
        stamp_release_group_id(&mut track);
        assert_eq!(track.provenance["musicbrainzReleaseGroupId"], GROUP);
        let event_group = release_group_id(&track.provenance);
        assert_eq!(event_group.as_deref(), Some(GROUP));

        let mut unknown = Track::default();
        unknown.provenance = json!({"catalogProvider": "discogs"});
        stamp_release_group_id(&mut unknown);
        assert!(unknown
            .provenance
            .get("musicbrainzReleaseGroupId")
            .is_none());
    }
}

#[cfg(test)]
mod shutdown_tests {
    use super::*;

    #[tokio::test]
    async fn cancel_during_metadata_lookup_never_reaches_admission() {
        let (tx, rx) = watch::channel(false);
        let (started, gate) = tokio::sync::oneshot::channel();
        let lookup = async move {
            started.send(()).unwrap();
            std::future::pending::<()>().await
        };
        let task = tokio::spawn(await_track_number(lookup, rx));
        gate.await.unwrap();
        tx.send_replace(true);
        assert_eq!(task.await.unwrap().unwrap_err(), "Cancelled");
    }

    #[tokio::test]
    async fn shutdown_waits_for_the_actual_post_download_hook() {
        struct Blocked(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);
        impl PostDownloadHook for Blocked {
            fn on_download_finished<'a>(
                &'a self,
                event: PostDownloadEvent,
            ) -> BoxFuture<'a, crate::connectors::PostDownloadOutcome> {
                Box::pin(async move {
                    self.0.notify_one();
                    self.1.notified().await;
                    crate::connectors::PostDownloadOutcome {
                        job_id: event.job_id,
                        status: ImportStatus::Skipped,
                        message: None,
                        library_paths: vec![],
                        jellyfin: "disabled",
                    }
                })
            }
        }
        let service = DownloadService::new(DESTINATION_SERVER);
        let hook = Arc::new(Blocked(Arc::default(), Arc::default()));
        service.add_hook(hook.clone());
        service.run_hooks(PostDownloadEvent {
            manual_import: false,
            job_id: "one".into(),
            job_ids: vec![],
            paths: vec![],
            kind: DownloadKind::Album,
            album: AlbumMeta::default(),
        });
        hook.0.notified().await;
        let worker = tokio::spawn(async move { service.shutdown().await });
        tokio::task::yield_now().await;
        assert!(!worker.is_finished());
        hook.1.notify_one();
        worker.await.unwrap();
    }

    #[tokio::test]
    async fn waiting_for_an_index_does_not_block_other_transfer_completion_hooks() {
        struct Waiting {
            entered: tokio::sync::mpsc::UnboundedSender<String>,
            release: Arc<tokio::sync::Semaphore>,
        }
        impl PostDownloadHook for Waiting {
            fn on_download_finished<'a>(
                &'a self,
                event: PostDownloadEvent,
            ) -> BoxFuture<'a, crate::connectors::PostDownloadOutcome> {
                Box::pin(async move {
                    self.entered.send(event.job_id.clone()).unwrap();
                    let permit = self.release.acquire().await.unwrap();
                    permit.forget();
                    crate::connectors::PostDownloadOutcome {
                        job_id: event.job_id,
                        status: ImportStatus::Available,
                        message: None,
                        library_paths: vec![],
                        jellyfin: "verified",
                    }
                })
            }
        }
        let service = DownloadService::new(DESTINATION_SERVER);
        let (entered, mut received) = tokio::sync::mpsc::unbounded_channel();
        let release = Arc::new(tokio::sync::Semaphore::new(0));
        service.add_hook(Arc::new(Waiting {
            entered,
            release: release.clone(),
        }));
        for id in ["first-completed-transfer", "second-completed-transfer"] {
            service.run_hooks(PostDownloadEvent {
                manual_import: false,
                job_id: id.into(),
                job_ids: vec![],
                paths: vec![],
                kind: DownloadKind::Track,
                album: AlbumMeta::default(),
            });
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(1), received.recv())
                    .await
                    .unwrap()
                    .as_deref(),
                Some(id)
            );
        }
        // Both transfers have handed off while neither index check has finished.
        release.add_permits(2);
        service.shutdown().await;
    }

    #[tokio::test]
    async fn shutdown_joins_a_slow_worker_instead_of_detaching_it() {
        let service = DownloadService::new(DESTINATION_SERVER);
        let (release, gate) = tokio::sync::oneshot::channel::<()>();
        let finished = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done = finished.clone();
        service.register_worker_for_test(tokio::spawn(async move {
            let _ = gate.await;
            tokio::time::sleep(Duration::from_millis(100)).await;
            done.store(true, std::sync::atomic::Ordering::SeqCst);
        }));
        let stopper = service.clone();
        let stopping = tokio::spawn(async move { stopper.shutdown().await });
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!stopping.is_finished());
        release.send(()).unwrap();
        stopping.await.unwrap();
        assert!(finished.load(std::sync::atomic::Ordering::SeqCst));
        // Once closed, no worker is admitted.
        assert!(service.workers.lock().unwrap().0);
    }
}

#[cfg(test)]
mod destination_tests {
    use super::*;

    #[test]
    fn desktop_host_treats_on_the_server_as_its_own_library() {
        let desktop = DownloadService::new(DESTINATION_DEVICE);
        assert_eq!(desktop.check_destination(Some("server")).unwrap(), "device");
        assert_eq!(desktop.check_destination(Some("device")).unwrap(), "device");
        assert!(desktop.check_destination(Some("cloud")).is_err());
        let daemon = DownloadService::new(DESTINATION_SERVER);
        assert!(daemon.check_destination(Some("device")).is_err());
    }
}

/// Prefer the operation-level reason, falling back to the stored job error.
/// The caller maps this to a small safe vocabulary and clears the source fields.
fn linked_failure_reason(row: &Value) -> Option<&str> {
    row["reason"]
        .as_str()
        .filter(|reason| !reason.trim().is_empty())
        .or_else(|| {
            row["job"]["error"]
                .as_str()
                .filter(|reason| !reason.trim().is_empty())
        })
}

fn linked_reason_code_from_row(row: &Value) -> Option<&'static str> {
    let reason = linked_failure_reason(row)?.trim().to_lowercase();
    linked_reason_code(&reason)
}

/// The small vocabulary of failure reasons a linked client may be told.
fn linked_reason_code(reason_lowercase: &str) -> Option<&'static str> {
    let r = reason_lowercase;
    if is_soulseek_down_reason(r) {
        Some("soulseekDown")
    } else if r.contains("no suitable source") {
        Some("noSource")
    } else if r.contains("timed out") || r.contains("timedout") {
        Some("timeout")
    } else if r == "expected an absolute directory without traversal" {
        Some("invalidDirectory")
    } else {
        None
    }
}

#[cfg(test)]
mod linked_reason_tests {
    use super::{linked_failure_reason, linked_reason_code, linked_reason_code_from_row};
    use serde_json::json;

    #[test]
    fn provider_failures_map_to_a_small_vocabulary() {
        assert_eq!(
            linked_reason_code("slskd: slskd is not connected to the soulseek server right now"),
            Some("soulseekDown")
        );
        assert_eq!(
            linked_reason_code("slskd returned http 409 conflict for post /api/v0/searches"),
            Some("soulseekDown")
        );
        assert_eq!(
            linked_reason_code("slskd: no suitable source found"),
            Some("noSource")
        );
        assert_eq!(linked_reason_code("the wait timed out"), Some("timeout"));
        assert_eq!(
            linked_reason_code("expected an absolute directory without traversal"),
            Some("invalidDirectory")
        );
        assert_eq!(
            linked_reason_code("expected an absolute directory without traversal: /secret/path"),
            None
        );
        assert_eq!(linked_reason_code("/home/x/secret path failed"), None);
    }

    #[test]
    fn linked_failure_reason_falls_back_to_job_error_without_overriding_reason() {
        let row = json!({"reason": null, "job": {"error": "Expected an absolute directory without traversal"}});
        assert_eq!(
            linked_failure_reason(&row),
            Some("Expected an absolute directory without traversal")
        );
        assert_eq!(linked_reason_code_from_row(&row), Some("invalidDirectory"));
        let row = json!({"reason": "specific reason", "job": {"error": "/secret/path"}});
        assert_eq!(linked_failure_reason(&row), Some("specific reason"));
        assert_eq!(linked_reason_code_from_row(&row), None);
        let row = json!({"reason": "  ", "job": {"error": "  "}});
        assert_eq!(linked_failure_reason(&row), None);
        assert_eq!(linked_reason_code_from_row(&row), None);
    }
}

#[cfg(test)]
mod session_retry_tests {
    use super::*;

    #[test]
    fn only_tracks_skipped_for_a_lost_soulseek_session_are_matched_again() {
        let down =
            "slskd: slskd is not connected to the Soulseek server right now; try again shortly";
        let conflict = "slskd: slskd returned HTTP 409 Conflict for POST /api/v0/searches";
        assert!(rematch_after_session_loss(track_state::SKIPPED, Some(down)));
        assert!(rematch_after_session_loss(
            track_state::SKIPPED,
            Some(conflict)
        ));
        assert!(!rematch_after_session_loss(
            track_state::SKIPPED,
            Some("slskd: no suitable source found")
        ));
        assert!(!rematch_after_session_loss(track_state::QUEUED, Some(down)));
        assert!(!rematch_after_session_loss(track_state::SKIPPED, None));
    }
}

#[cfg(test)]
mod failover_tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn a_transfer_without_progress_stalls_and_any_progress_resets_the_clock() {
        let mut watch = StallWatch::default();
        let start = Instant::now();
        let after = Duration::from_secs(600);
        assert!(
            !watch.stalled("job", 0.0, start, after),
            "first sight is not a stall"
        );
        assert!(!watch.stalled("job", 0.0, start + Duration::from_secs(599), after));
        assert!(watch.stalled("job", 0.0, start + Duration::from_secs(600), after));
        // Progress starts the clock again.
        assert!(!watch.stalled("job", 0.4, start + Duration::from_secs(900), after));
        assert!(!watch.stalled("job", 0.4, start + Duration::from_secs(1499), after));
        assert!(watch.stalled("job", 0.4, start + Duration::from_secs(1500), after));
        watch.forget("job");
        assert!(!watch.stalled("job", 0.4, start + Duration::from_secs(1600), after));
    }

    #[test]
    fn the_next_best_source_is_another_uploader() {
        let candidate = |user: &str| Candidate {
            uploader: Some(user.to_owned()),
            ..Candidate::default()
        };
        let all = vec![
            candidate("okmackay"),
            candidate("Other"),
            Candidate::default(),
        ];
        let kept = without_uploaders(all, &["OKMackay".to_owned()]);
        let names: Vec<_> = kept.iter().map(|c| c.uploader.clone()).collect();
        assert_eq!(names, vec![Some("Other".to_owned()), None]);
        assert_eq!(without_uploaders(vec![candidate("a")], &[]).len(), 1);
    }

    #[test]
    fn a_slskd_500_is_retried_like_a_lost_session() {
        assert!(is_soulseek_down_reason(
            "slskd: slskd returned HTTP 500 Internal Server Error for POST /api/v0/searches"
        ));
        assert!(!is_soulseek_down_reason("slskd: no suitable source found"));
    }
}

#[cfg(test)]
mod operation_state_tests {
    use super::*;

    fn op_track(state: &'static str, job_id: Option<&str>, watch_id: Option<&str>) -> OpTrack {
        OpTrack {
            track: serde_json::from_value(json!({
                "id": "t", "provider": "library", "providerId": "t", "sourceUrl": "",
                "artist": "A", "title": "T", "favorite": false, "provenance": {}
            }))
            .unwrap(),
            pick: None,
            state,
            job_id: job_id.map(str::to_owned),
            watch_id: watch_id.map(str::to_owned),
            reason: None,
            provider: None,
            avoid: Vec::new(),
            failovers: 0,
        }
    }

    fn inner(tracks: Vec<OpTrack>) -> OpInner {
        OpInner {
            tracks,
            matching: false,
            cancelled: false,
            cancel: None,
            ready_since: None,
        }
    }

    fn watch(state: &str, job_id: Option<&str>) -> burrata_providers::acquisition::DownloadWatch {
        serde_json::from_value(json!({
            "id": "w1",
            "request": {"track": {"id": "t", "provider": "library", "providerId": "t", "sourceUrl": "",
                "artist": "A", "title": "T", "favorite": false, "provenance": {}}, "outputProfile": "source"},
            "kind": "op:o1", "state": state, "nextCheck": 0, "lastChecked": null, "revision": 1,
            "jobId": job_id, "targetAssetId": null, "expectedHash": null,
            "musicDirectory": "/m", "layout": "flat", "matchingLevel": "balanced"
        }))
        .unwrap()
    }

    #[derive(Default)]
    struct CountingReads {
        jobs: std::cell::RefCell<HashMap<String, DownloadJob>>,
        batches: std::cell::Cell<usize>,
        singles: std::cell::Cell<usize>,
        batch_fails: bool,
    }

    impl JobReads for CountingReads {
        fn batch(&self, ids: &[&str]) -> Result<HashMap<String, DownloadJob>, String> {
            self.batches.set(self.batches.get() + 1);
            if self.batch_fails {
                return Err("undecodable row".into());
            }
            let jobs = self.jobs.borrow();
            Ok(ids
                .iter()
                .filter_map(|id| jobs.get(*id).map(|j| ((*id).to_owned(), j.clone())))
                .collect())
        }
        fn one(&self, id: &str) -> Result<Option<DownloadJob>, String> {
            self.singles.set(self.singles.get() + 1);
            Ok(self.jobs.borrow().get(id).cloned())
        }
    }

    impl CountingReads {
        fn put(&self, id: &str, state: &str, progress: f64) {
            let mut job = job_json_tests::job(state, None, json!({}));
            job.id = id.into();
            job.progress = progress;
            self.jobs.borrow_mut().insert(id.into(), job);
        }
    }

    fn large_operation(reads: &CountingReads) -> OpInner {
        inner(
            (0..500)
                .map(|i| {
                    let id = format!("j{i}");
                    let state = if i == 499 { "downloading" } else { "completed" };
                    reads.put(&id, state, 10.0);
                    op_track(track_state::QUEUED, Some(&id), None)
                })
                .collect(),
        )
    }

    #[test]
    fn a_monitor_tick_reads_a_large_operation_once() {
        let reads = CountingReads::default();
        let mut op = large_operation(&reads);
        let mut watch = StallWatch::default();
        let now = std::time::Instant::now();
        let tick = observe_jobs(&reads, &op);
        assert!(stalled_in_snapshot(&op, &tick.jobs, &mut watch, now).is_empty());
        let (state, changed) = project_jobs(&mut op, &tick.jobs, op_state_in);
        assert_eq!((reads.batches.get(), reads.singles.get()), (1, 0));
        assert_eq!(tick.done.len(), 499);
        assert_eq!(tick.downloading, ["j499"]);
        assert!(tick.active && changed);
        assert_eq!(state, "downloading");
    }

    #[test]
    fn only_a_stalled_job_is_read_again_before_it_is_replaced() {
        let reads = CountingReads::default();
        let op = large_operation(&reads);
        let mut watch = StallWatch::default();
        let start = std::time::Instant::now();
        let tick = observe_jobs(&reads, &op);
        stalled_in_snapshot(&op, &tick.jobs, &mut watch, start);
        let later = start + STALL_AFTER;
        assert_eq!(
            stalled_in_snapshot(&op, &tick.jobs, &mut watch, later),
            [(499, "j499".to_owned())]
        );
        assert_eq!(reads.singles.get(), 0);
        assert!(revalidate_stalled(&reads, "j499", &mut watch, later).is_some());
        assert_eq!(reads.singles.get(), 1);
        // It moved or finished after the snapshot: it is left alone.
        reads.put("j499", "downloading", 11.0);
        assert!(revalidate_stalled(&reads, "j499", &mut watch, later).is_none());
        reads.put("j499", "completed", 100.0);
        assert!(revalidate_stalled(&reads, "j499", &mut watch, later + STALL_AFTER).is_none());
    }

    #[test]
    fn a_failed_batch_read_still_follows_the_readable_jobs() {
        let reads = CountingReads {
            batch_fails: true,
            ..CountingReads::default()
        };
        reads.put("j1", "downloading", 1.0);
        let op = inner(vec![
            op_track(track_state::QUEUED, Some("j1"), None),
            op_track(track_state::QUEUED, Some("unreadable"), None),
        ]);
        let tick = observe_jobs(&reads, &op);
        assert!(tick.active);
        assert_eq!(tick.downloading, ["j1"]);
    }

    fn operation(state: &'static str) -> Arc<Operation> {
        Arc::new(Operation {
            id: "o".into(),
            seq: 0,
            kind: "track",
            name: String::new(),
            destination: DESTINATION_SERVER,
            created_at: String::new(),
            signature: String::new(),
            params: OperationParams {
                output_profile: "source".into(),
                playlist_context: None,
                source_provider: None,
                auto: true,
            },
            withhold_accounts: false,
            inner: Mutex::new(inner(vec![op_track(state, None, Some("w1"))])),
        })
    }

    #[test]
    fn unfinished_operations_are_admitted_only_up_to_the_limit() {
        let mut operations: VecDeque<_> = (0..MAX_OPERATIONS)
            .map(|_| operation(track_state::COMPLETED))
            .collect();
        let mut refused = None;
        for _ in 0..MAX_UNFINISHED + 100 {
            match admit_unfinished(&operations) {
                Ok(()) => operations.push_back(operation(track_state::WATCHING)),
                Err(error) => refused = Some(error),
            }
        }
        // Finished operations do not count; waiting ones are bounded and kept.
        assert_eq!(unfinished_count(&operations), MAX_UNFINISHED);
        assert_eq!(operations.len(), MAX_OPERATIONS + MAX_UNFINISHED);
        let message = format!("{:?}", refused.expect("the limit refuses"));
        assert!(
            message.contains("still in progress or waiting"),
            "{message}"
        );
        // A finished one frees a place.
        operations.pop_back();
        assert!(admit_unfinished(&operations).is_ok());
    }

    #[test]
    fn a_retry_is_admitted_like_a_new_download() {
        let mut operations: VecDeque<_> = (0..MAX_UNFINISHED)
            .map(|_| operation(track_state::WATCHING))
            .collect();
        let failed = operation(track_state::FAILED);
        operations.push_back(failed.clone());
        assert!(admit_worker(&operations, Some(&failed), |_| ()).is_err());
        // Retrying one that still holds its place is allowed.
        let waiting = operations[0].clone();
        assert!(admit_worker(&operations, Some(&waiting), |_| ()).is_ok());
        for op in operations.iter().take(MAX_RUNNING) {
            op.inner.lock().unwrap().matching = true;
        }
        assert!(admit_worker(&operations, Some(&operations[MAX_RUNNING]), |_| ()).is_err());
    }

    #[test]
    fn a_queued_track_whose_job_was_removed_frees_its_place() {
        let op = operation(track_state::QUEUED);
        {
            let mut inner = op.inner.lock().unwrap();
            inner.tracks = vec![
                op_track(track_state::QUEUED, Some("gone"), None),
                op_track(track_state::QUEUED, Some("watched-gone"), Some("w1")),
            ];
            assert!(drop_removed_jobs(&mut inner, &HashMap::new()));
            assert_eq!(inner.tracks[0].state, track_state::CANCELLED);
            assert!(inner.tracks[0].job_id.is_none());
            // A watched one is left to its watch.
            assert_eq!(inner.tracks[1].state, track_state::QUEUED);
            inner.tracks.truncate(1);
        }
        assert!(!unfinished(&op));
    }

    #[test]
    fn a_completed_download_stays_completed_after_its_job_record_is_cleaned_up() {
        let done = inner(vec![op_track(track_state::COMPLETED, Some("j1"), None)]);
        assert_eq!(op_state_in(&done, &[None]), "completed");
        assert_eq!(counts(&done, &[None])["completed"], 1);
        let album = inner(vec![
            op_track(track_state::COMPLETED, Some("j1"), None),
            op_track(track_state::COMPLETED, Some("j2"), None),
        ]);
        assert_eq!(op_state_in(&album, &[None, None]), "completed");
        let failed = inner(vec![op_track(track_state::FAILED, None, None)]);
        assert_eq!(op_state_in(&failed, &[None]), "failed");
    }

    #[test]
    fn watch_regression_completed_with_retired_job() {
        let mut op = inner(vec![op_track(track_state::WATCHING, None, Some("w1"))]);
        assert!(apply_watches(&mut op, &[watch("completed", Some("gone"))]));
        reconcile_inner(&mut op, &[None]);
        assert_eq!(op.tracks[0].state, track_state::COMPLETED);
        assert_eq!(counts(&op, &[None])["completed"], 1);
    }

    #[test]
    fn watch_regression_retry_then_new_source() {
        for state in ["failed", "interrupted"] {
            let mut op = inner(vec![op_track(track_state::WATCHING, None, Some("w1"))]);
            apply_watches(&mut op, &[watch("queued", Some("j1"))]);
            reconcile_inner(
                &mut op,
                &[Some(job_json_tests::job(state, None, json!({})))],
            );
            assert_eq!(op.tracks[0].state, track_state::WATCHING);
            assert!(op.tracks[0].job_id.is_none());
            apply_watches(&mut op, &[watch("queued", Some("j2"))]);
            assert_eq!(op.tracks[0].job_id.as_deref(), Some("j2"));
            assert_eq!(op_state_in(&op, &[None]), "downloading");
            assert!(apply_watches(&mut op, &[watch("waiting", None)]));
            assert_eq!(op.tracks[0].state, track_state::WATCHING);
            assert!(op.tracks[0].job_id.is_none());
        }
    }

    #[test]
    fn a_waiting_track_follows_its_watch_to_the_job_it_queued() {
        let mut op = inner(vec![op_track(track_state::WATCHING, None, Some("w1"))]);
        assert!(!apply_watches(&mut op, &[watch("waiting", None)]));
        assert_eq!(op.tracks[0].state, track_state::WATCHING);
        assert!(apply_watches(&mut op, &[watch("queued", Some("j9"))]));
        assert_eq!(op.tracks[0].state, track_state::QUEUED);
        assert_eq!(op.tracks[0].job_id.as_deref(), Some("j9"));
        let mut cancelled = inner(vec![op_track(track_state::WATCHING, None, Some("w1"))]);
        assert!(apply_watches(&mut cancelled, &[watch("cancelled", None)]));
        assert_eq!(cancelled.tracks[0].state, track_state::CANCELLED);
        let mut retired = inner(vec![op_track(track_state::WATCHING, None, Some("w1"))]);
        assert!(apply_watches(&mut retired, &[watch("completed", None)]));
        assert_eq!(retired.tracks[0].state, track_state::COMPLETED);
    }
}
