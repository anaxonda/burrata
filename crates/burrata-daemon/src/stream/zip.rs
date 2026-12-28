//! Several songs as one zip file, for the web page.
//!
//! iOS shows a window of its own for every downloaded file, so an album is one file.
//!
//! * `POST /v1/zip` starts a job for the asking device, `GET /v1/zip/{id}` tells how far it is
//!   (and keeps it going), `DELETE` ends it. The finished file is an ordinary signed download
//!   link, of the id `zip:<job>`, so it obeys the same rules when a device is revoked.
//! * Every song goes through the handler of a single download, one after the other: the same
//!   checks at that moment, format, tags, rate limit and audit entry. A song that is refused or
//!   fails is named in a text file, by the words the page sent; the host's are not used.
//! * Songs are stored as they are. Their sizes are written back into the file, so no reader
//!   has to look for a data descriptor.
//! * A job may not get in the way of listening: it has a converter of its own, counts its
//!   requests apart from the player's, and leaves a guest half of the online songs per minute.
//! * The file lives in `stream-tmp`: deleted when the job is cancelled, fails, is left alone or
//!   was not fetched for [`Limits::keep`], and [`Limits::life`] after it was made at the latest
//!   (a transfer that is running may finish); when the device's permissions change; when the server
//!   stops, and at its next start.
use super::{
    content_disposition, error, guest_online_turn, input, parse_format, sanitize_part, serve_as,
    serve_file, Caller, FileGuard, Meta, StreamQuery, StreamSigner, StreamState, CHUNK,
    GUEST_ONLINE_SIGNS_PER_WINDOW, LOOPBACK_DEVICE,
};
use crate::{
    service::DaemonService,
    tokens::{Device, TokenStore},
};
use axum::{
    body::Body,
    http::{header, HeaderMap, Method, Response, StatusCode},
};
use futures_util::StreamExt;
use serde::Deserialize;
use std::{
    collections::HashMap,
    io::SeekFrom,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, MutexGuard,
    },
    time::{Duration, Instant},
};
use tokio::io::{AsyncSeekExt, AsyncWriteExt, BufWriter};

/// The id of a finished file's download link starts with this. No provider has the name.
pub(crate) const ID_PREFIX: &str = "zip:";
const LIST_NAME: &str = "Songs not included.txt";
const GB: u64 = 1024 * 1024 * 1024;
/// All files together where the system does not tell how much of the disk is free.
const UNKNOWN_DISK: u64 = GB;
/// How much is written between two looks at the free disk space.
const DISK_STEP: u64 = 8 * 1024 * 1024;

#[derive(Clone)]
pub(super) struct Limits {
    pub(super) songs: usize,
    /// One file, and all files on the disk together; guests' have at most half of that.
    pub(super) bytes: u64,
    pub(super) all_bytes: u64,
    /// Always left free on the disk.
    pub(super) reserve: u64,
    /// Jobs at once, and how many of them may be guests'.
    pub(super) running: usize,
    pub(super) guests: usize,
    /// A job nobody asks about ends after this.
    pub(super) idle: Duration,
    pub(super) total: Duration,
    /// How long a finished file waits to be fetched.
    pub(super) keep: Duration,
    /// How long it is there at all, however often it is fetched.
    pub(super) life: Duration,
    /// How long one song waits for a busy server.
    pub(super) patience: Duration,
    /// A song that sends nothing for this long has failed.
    pub(super) stall: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            songs: 200,
            bytes: 4 * GB,
            all_bytes: 8 * GB,
            reserve: 2 * GB,
            running: 3,
            guests: 2,
            // A phone that was locked for a moment comes back to its download.
            idle: Duration::from_secs(5 * 60),
            total: Duration::from_secs(2 * 60 * 60),
            keep: Duration::from_secs(5 * 60),
            life: Duration::from_secs(60 * 60),
            patience: Duration::from_secs(3 * 60),
            stall: Duration::from_secs(60),
        }
    }
}

/// How a song is named in the file; taken from the response of a single download.
#[derive(Clone)]
pub(super) struct SavedAs {
    pub(super) artist: String,
    pub(super) title: String,
    pub(super) extension: String,
}

#[derive(Deserialize, Clone, Copy, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum Kind {
    Album,
    Playlist,
    #[default]
    Tracks,
}

/// What the page asks for, in the order of the list.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Wanted {
    #[serde(default)]
    name: String,
    #[serde(default)]
    kind: Kind,
    format: Option<String>,
    tracks: Vec<WantedTrack>,
}

/// `title` and `artist` only name a song that could not be added.
#[derive(Deserialize)]
struct WantedTrack {
    id: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    artist: Option<String>,
}

/// Why there is no zip file, in words for the page.
#[derive(Clone, Debug)]
pub(crate) struct Problem {
    pub(crate) status: StatusCode,
    pub(crate) code: &'static str,
    pub(crate) message: String,
}

fn problem(status: StatusCode, code: &'static str, message: impl Into<String>) -> Problem {
    Problem {
        status,
        code,
        message: message.into(),
    }
}

fn size_words(bytes: u64) -> String {
    match bytes / GB {
        0 => format!("{} MB", bytes / (1024 * 1024)),
        gb => format!("{gb} GB"),
    }
}

fn no_room() -> Problem {
    problem(
        StatusCode::INSUFFICIENT_STORAGE,
        "NO_ROOM",
        "The server does not have enough free disk space for this zip file.",
    )
}

fn unwritable(_: std::io::Error) -> Problem {
    problem(
        StatusCode::INTERNAL_SERVER_ERROR,
        "WRITE_FAILED",
        "The server could not write the zip file.",
    )
}

/// Bytes of zip files on the disk, returned when dropped.
struct Space {
    used: Arc<Used>,
    guest: bool,
    held: u64,
}

/// Of everybody, and of guests.
#[derive(Default)]
struct Used {
    all: AtomicU64,
    guests: AtomicU64,
}

impl Space {
    fn take(&mut self, bytes: u64) {
        self.used.all.fetch_add(bytes, Ordering::SeqCst);
        if self.guest {
            self.used.guests.fetch_add(bytes, Ordering::SeqCst);
        }
        self.held += bytes;
    }

    fn give_back(&mut self, bytes: u64) {
        self.used.all.fetch_sub(bytes, Ordering::SeqCst);
        if self.guest {
            self.used.guests.fetch_sub(bytes, Ordering::SeqCst);
        }
        self.held -= bytes;
    }
}

impl Drop for Space {
    fn drop(&mut self) {
        self.give_back(self.held);
    }
}

/// A finished zip file; deleted when the job and every response have let go of it.
struct Finished {
    path: input::TempFile,
    name: String,
    len: u64,
    _space: Space,
}

enum Phase {
    Running,
    Ready(Arc<Finished>),
    Failed(Problem),
}

struct Job {
    owner: String,
    /// The device, and the state of its permissions when the job was started.
    device: Option<(String, u64)>,
    guest: bool,
    total: usize,
    done: usize,
    failed: usize,
    phase: Phase,
    /// When the page last asked about a running job, or the file was last being sent.
    seen: Instant,
    task: tokio::task::AbortHandle,
}

impl Drop for Job {
    fn drop(&mut self) {
        // Ends what the job is doing: the lookup, ffmpeg, and its temporary files.
        self.task.abort();
    }
}

#[derive(Default)]
struct Jobs {
    by_id: HashMap<String, Job>,
    closed: bool,
}

pub(crate) struct Zips {
    jobs: Mutex<Jobs>,
    dir: PathBuf,
    used: Arc<Used>,
    limits: Mutex<Limits>,
}

/// Whose jobs a caller may see: its device's.
fn owner(caller: &Caller) -> &str {
    caller
        .device
        .as_ref()
        .map_or(LOOPBACK_DEVICE, |device| device.id.as_str())
}

impl Caller {
    /// The device behind a zip file. Its songs are counted apart from what it plays.
    pub(crate) fn listener(id: String, device: Option<Device>) -> Self {
        Self {
            key: format!("zip:{id}"),
            device,
            owner_diagnostics: false,
        }
    }
}

impl Zips {
    pub(super) fn new(dir: PathBuf) -> Self {
        Self {
            jobs: Mutex::default(),
            dir,
            used: Arc::default(),
            limits: Mutex::new(Limits::default()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Jobs> {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn limits(&self) -> Limits {
        let limits = self.limits.lock().unwrap_or_else(|e| e.into_inner());
        limits.clone()
    }

    #[cfg(test)]
    pub(super) fn limit(&self, change: impl FnOnce(&mut Limits)) {
        change(&mut self.limits.lock().unwrap());
    }

    #[cfg(test)]
    pub(super) fn used(&self) -> u64 {
        self.used.all.load(Ordering::SeqCst)
    }

    /// Whether `more` bytes fit beside the other zip files and leave the reserve free.
    pub(super) fn has_room(&self, limits: &Limits, more: u64, guest: bool) -> bool {
        let free = burrata_providers::playback_util::free_bytes_available(&self.dir)
            .or_else(|| burrata_providers::playback_util::free_bytes_available(self.dir.parent()?));
        let all = match free {
            Some(_) => limits.all_bytes,
            None => limits.all_bytes.min(UNKNOWN_DISK),
        };
        self.used.all.load(Ordering::SeqCst) + more <= all
            && (!guest || self.used.guests.load(Ordering::SeqCst) + more <= all / 2)
            && free.is_none_or(|free| free >= limits.reserve.saturating_add(more))
    }

    /// How far a job is; asking keeps it going, but not a finished file: only fetching it does.
    /// `None`: not there, or another device's.
    pub(crate) fn progress(&self, id: &str, caller: &Caller) -> Option<serde_json::Value> {
        let mut jobs = self.lock();
        let job = jobs
            .by_id
            .get_mut(id)
            .filter(|job| job.owner == owner(caller))?;
        if matches!(job.phase, Phase::Running) {
            job.seen = Instant::now();
        }
        let mut answer =
            serde_json::json!({"total": job.total, "done": job.done, "failed": job.failed});
        match &job.phase {
            Phase::Running => answer["state"] = "running".into(),
            Phase::Ready(file) => {
                answer["state"] = "ready".into();
                answer["size"] = file.len.into();
            }
            Phase::Failed(problem) => {
                answer["state"] = "failed".into();
                answer["error"] =
                    serde_json::json!({"code": problem.code, "message": problem.message});
            }
        }
        Some(answer)
    }

    /// End a job and delete its file.
    pub(crate) fn cancel(&self, id: &str, caller: &Caller) {
        let mut jobs = self.lock();
        let own = |job: &Job| job.owner == owner(caller);
        if jobs.by_id.get(id).is_some_and(own) {
            jobs.by_id.remove(id);
        }
    }

    /// The server is ending. The tasks may not run again, so their files are deleted here.
    pub(super) fn close(&self) {
        {
            let mut jobs = self.lock();
            jobs.closed = true;
            jobs.by_id.clear();
        }
        for entry in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            if entry.file_name().to_string_lossy().starts_with("zip-") {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    fn step(&self, id: &str, done: usize, failed: usize) {
        if let Some(job) = self.lock().by_id.get_mut(id) {
            (job.done, job.failed) = (done, failed);
        }
    }

    /// The finished file, to the device it was made for.
    pub(super) async fn send(
        &self,
        id: &str,
        caller: &Caller,
        devices: &TokenStore,
        method: &Method,
        headers: &HeaderMap,
    ) -> Response<Body> {
        let file = self
            .lock()
            .by_id
            .get_mut(id)
            .and_then(|job| match &job.phase {
                Phase::Ready(file)
                    if job.owner == owner(caller) && unchanged(devices, &job.device) =>
                {
                    job.seen = Instant::now();
                    Some(file.clone())
                }
                _ => None,
            });
        let Some(file) = file else {
            return error(
                StatusCode::NOT_FOUND,
                "ZIP_GONE",
                "This zip file is no longer there. Try again.",
            );
        };
        let range = headers
            .get(header::RANGE)
            .and_then(|v| v.to_str().ok())
            .filter(|_| !headers.contains_key(header::IF_RANGE));
        let meta = Meta {
            duration: None,
            gain_db: None,
            start: 0.0,
            filename: None,
        };
        let (path, disposition) = (
            file.path.to_path_buf(),
            content_disposition("", &file.name, "zip"),
        );
        let guard: FileGuard = file;
        let mut response = serve_file(
            &path,
            "application/zip",
            "zip",
            range,
            *method == Method::HEAD,
            meta,
            Some(guard),
            true,
        )
        .await;
        if response.status().is_success() {
            let headers = response.headers_mut();
            headers.insert(header::CONTENT_DISPOSITION, disposition);
        }
        response
    }
}

/// Start a job, or say why not. A device's earlier job or file makes way for the new one.
pub(crate) fn start(
    service: Arc<DaemonService>,
    signer: Arc<StreamSigner>,
    caller: Caller,
    wanted: Wanted,
) -> Result<serde_json::Value, Problem> {
    let zips = service.stream.zips.clone();
    let limits = zips.limits();
    let total = wanted.tracks.len();
    let plain = |id: &str| !id.is_empty() && id.len() <= 300 && !id.chars().any(char::is_control);
    if total == 0
        || !wanted.tracks.iter().all(|track| plain(&track.id))
        || parse_format(wanted.format.as_deref()).is_none()
    {
        return Err(problem(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "There are no songs to download.",
        ));
    }
    if total > limits.songs {
        return Err(problem(
            StatusCode::PAYLOAD_TOO_LARGE,
            "TOO_MANY_SONGS",
            format!(
                "One zip file can hold {} songs, and this is {total}. Select fewer songs.",
                limits.songs
            ),
        ));
    }
    let denied = || {
        problem(
            StatusCode::FORBIDDEN,
            "TOKEN_SCOPE_DENIED",
            "The host has not allowed guest downloads.",
        )
    };
    let guest = caller.device.as_ref().is_some_and(Device::is_guest);
    let mut revision = None;
    if let Some(device) = &caller.device {
        revision = Some(
            signer
                .devices
                .transfer_revision(&device.id)
                .ok_or_else(denied)?,
        );
        // The same switch every song is checked for; said once instead of for each of them.
        let allowed = !guest
            || match signer.devices.listening_guest_permissions(&device.id) {
                Some(Some(permissions)) => permissions.save_to_device,
                Some(None) => true,
                None => false,
            };
        if !allowed || device.is_party_guest() {
            return Err(denied());
        }
    }
    if service.stream.admit(&caller.key).is_err() {
        return Err(problem(
            StatusCode::TOO_MANY_REQUESTS,
            "RATE_LIMITED",
            "Too many requests in a short time. Wait a moment.",
        ));
    }
    let mut jobs = zips.lock();
    let others = |only_guests: bool| {
        let running = |job: &&Job| {
            matches!(job.phase, Phase::Running)
                && job.owner != owner(&caller)
                && (!only_guests || job.guest)
        };
        jobs.by_id.values().filter(running).count()
    };
    if jobs.closed || others(false) >= limits.running || guest && others(true) >= limits.guests {
        return Err(problem(
            StatusCode::SERVICE_UNAVAILABLE,
            "BUSY",
            "The server is already making zip files for others. Try again in a few minutes.",
        ));
    }
    jobs.by_id.retain(|_, job| job.owner != owner(&caller));
    if !zips.has_room(&limits, 0, guest) {
        return Err(no_room());
    }
    let id = uuid::Uuid::new_v4().simple().to_string();
    let owner = owner(&caller).to_owned();
    let device = caller.device.as_ref().map(|d| d.id.clone()).zip(revision);
    // The job is in the list before its task can look for it: that takes this lock.
    let task = tokio::spawn(run(
        service.clone(),
        signer,
        caller,
        device.clone(),
        id.clone(),
        wanted,
        limits,
    ));
    let job = Job {
        owner,
        device,
        guest,
        total,
        done: 0,
        failed: 0,
        phase: Phase::Running,
        seen: Instant::now(),
        task: task.abort_handle(),
    };
    jobs.by_id.insert(id.clone(), job);
    Ok(serde_json::json!({"id": id, "state": "running", "total": total, "done": 0, "failed": 0}))
}

/// Whether the device is live and still has the permissions the job was started with.
fn unchanged(devices: &TokenStore, device: &Option<(String, u64)>) -> bool {
    device
        .as_ref()
        .is_none_or(|(id, revision)| devices.transfer_revision(id) == Some(*revision))
}

async fn run(
    service: Arc<DaemonService>,
    signer: Arc<StreamSigner>,
    caller: Caller,
    device: Option<(String, u64)>,
    id: String,
    wanted: Wanted,
    limits: Limits,
) {
    let zips = service.stream.zips.clone();
    let devices = signer.devices.clone();
    let tick = (limits.idle.min(limits.keep).min(limits.life) / 4).min(Duration::from_secs(1));
    let ended = async {
        loop {
            tokio::time::sleep(tick).await;
            if !unchanged(&devices, &device) {
                return problem(
                    StatusCode::FORBIDDEN,
                    "TOKEN_SCOPE_DENIED",
                    "The host changed what guests may do, so the download stopped. Try again.",
                );
            }
            let seen = zips.lock().by_id.get(&id).map(|job| job.seen);
            if seen.is_none_or(|seen| seen.elapsed() >= limits.idle) {
                return problem(
                    StatusCode::GONE,
                    "STOPPED",
                    "The page was away for too long, so the download stopped. Try again.",
                );
            }
        }
    };
    let state = StreamState {
        service,
        auth: Arc::new(|_| None),
        signer,
    };
    let work = Box::pin(make(state, &caller, &wanted, &zips, &id, &limits));
    let outcome = tokio::select! {
        biased;
        problem = ended => Err(problem),
        made = tokio::time::timeout(limits.total, work) => made.unwrap_or_else(|_| {
            Err(problem(
                StatusCode::GATEWAY_TIMEOUT,
                "TOO_SLOW",
                "Making the zip file took too long. Select fewer songs.",
            ))
        }),
    };
    {
        let mut jobs = zips.lock();
        let Some(job) = jobs.by_id.get_mut(&id) else {
            return;
        };
        job.phase = match outcome {
            Ok(file) => Phase::Ready(Arc::new(file)),
            Err(problem) => Phase::Failed(problem),
        };
        job.seen = Instant::now();
    }
    let ready = Instant::now();
    let zips = {
        let weak = Arc::downgrade(&zips);
        drop(zips);
        weak
    };
    loop {
        tokio::time::sleep(tick).await;
        let Some(zips) = zips.upgrade() else { return };
        let mut jobs = zips.lock();
        let Some(job) = jobs.by_id.get_mut(&id) else {
            return;
        };
        if matches!(&job.phase, Phase::Ready(file) if Arc::strong_count(file) > 1) {
            job.seen = Instant::now();
        }
        // A response that is being sent keeps the file until it is through.
        if job.seen.elapsed() >= limits.keep
            || ready.elapsed() >= limits.life
            || !unchanged(&devices, &device)
        {
            jobs.by_id.remove(&id);
            return;
        }
    }
}

/// What ends a song, or the whole file.
enum Stop {
    Song(&'static str),
    /// The song broke off; once more may help.
    Broken,
    Zip(Problem),
}

impl From<Problem> for Stop {
    fn from(problem: Problem) -> Self {
        Self::Zip(problem)
    }
}

const UNREADABLE: &str = "its audio could not be read";

/// Plain words for the answers of a single download. A refusal is the same for a song the
/// host has not shared and one that does not exist.
fn reason(code: &str) -> &'static str {
    match code {
        "TOKEN_SCOPE_DENIED" | "FORBIDDEN" => "not shared with you",
        "SOURCE_UNAVAILABLE" => "no source was found",
        "LOOKUP_TIMEOUT" => "finding it took too long",
        "TOO_LARGE" => "too large",
        "LIVE_SOURCE" => "a live station cannot be saved",
        "BUSY" | "RATE_LIMITED" => "the server was too busy",
        _ => UNREADABLE,
    }
}

async fn make(
    state: StreamState,
    caller: &Caller,
    wanted: &Wanted,
    zips: &Zips,
    id: &str,
    limits: &Limits,
) -> Result<Finished, Problem> {
    let _ = tokio::fs::create_dir_all(&zips.dir).await;
    let path = input::TempFile::create(&zips.dir, "zip-", ".zip").map_err(unwritable)?;
    let guest = caller.device.as_ref().is_some_and(Device::is_guest);
    let mut writer = Writer::new(&path, zips, limits, guest).await?;
    let total = wanted.tracks.len();
    let width = total.to_string().len().max(2);
    let mut failed = Vec::new();
    for (index, song) in wanted.tracks.iter().enumerate() {
        let number = format!("{:0width$}", index + 1);
        match add_song(&state, caller, wanted, song, &number, &mut writer).await {
            Ok(()) => {}
            Err(Stop::Zip(problem)) => return Err(problem),
            Err(Stop::Song(reason)) => failed.push((number, song, reason)),
            Err(Stop::Broken) => failed.push((number, song, UNREADABLE)),
        }
        zips.step(id, index + 1, failed.len());
    }
    if failed.len() == total {
        let first = failed[0].2;
        let why = if failed.iter().all(|(_, _, reason)| *reason == first) {
            format!(": {first}")
        } else {
            String::new()
        };
        let message = match total {
            1 => format!("The song could not be downloaded{why}."),
            _ => format!("None of the {total} songs could be downloaded{why}."),
        };
        return Err(problem(StatusCode::BAD_GATEWAY, "ALL_FAILED", message));
    }
    if !failed.is_empty() {
        // Windows and iOS take a text without this mark for another alphabet.
        let mut text = String::from("\u{feff}These songs could not be added:\r\n\r\n");
        for (number, song, reason) in failed {
            let part = |text: &Option<String>| {
                let text = clean(text.as_deref().unwrap_or_default());
                text.chars().take(200).collect::<String>()
            };
            let name = joined(&part(&song.artist), &part(&song.title));
            text += &format!("{number} {name}: {reason}\r\n");
        }
        writer.begin(LIST_NAME).await?;
        writer.write(text.as_bytes()).await?;
        writer.end().await?;
    }
    let (len, space) = writer.finish().await?;
    let name = clean(&wanted.name);
    Ok(Finished {
        path,
        name: if name.is_empty() {
            "Songs".into()
        } else {
            name
        },
        len,
        _space: space,
    })
}

/// Fetch one song like a single download and store it.
async fn add_song(
    state: &StreamState,
    caller: &Caller,
    wanted: &Wanted,
    song: &WantedTrack,
    number: &str,
    writer: &mut Writer<'_>,
) -> Result<(), Stop> {
    let limits = writer.limits;
    let guest = caller.device.as_ref().filter(|device| device.is_guest());
    let guest = guest.filter(|_| crate::guest_access::is_guest_online_song(&song.id));
    let (mut waited, mut broken) = (Duration::ZERO, false);
    loop {
        if let Some(guest) = guest {
            // The other half stays for what the guest plays meanwhile.
            while !guest_online_turn(&guest.id, GUEST_ONLINE_SIGNS_PER_WINDOW / 2) {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
        let query = StreamQuery {
            format: wanted.format.clone(),
            zip: true,
            ..Default::default()
        };
        let response = Box::pin(serve_as(
            state.clone(),
            caller.clone(),
            false,
            song.id.clone(),
            query,
            Method::GET,
            HeaderMap::new(),
            true,
        ))
        .await;
        if !response.status().is_success() {
            let retry = response.headers().get(header::RETRY_AFTER);
            let retry = retry.and_then(|v| v.to_str().ok()?.parse().ok());
            let code = error_code(response).await;
            if matches!(code.as_str(), "BUSY" | "RATE_LIMITED") && waited < limits.patience {
                let wait = Duration::from_secs(retry.unwrap_or(5).clamp(1, 60));
                tokio::time::sleep(wait).await;
                waited += wait;
                continue;
            }
            return Err(Stop::Song(reason(&code)));
        }
        let Some(saved) = response.extensions().get::<SavedAs>().cloned() else {
            return Err(Stop::Song(UNREADABLE));
        };
        writer
            .begin(&entry_name(number, wanted.kind, &saved))
            .await?;
        match copy(response, writer).await {
            Ok(()) => return Ok(writer.end().await?),
            Err(Stop::Broken) if !broken => broken = true,
            Err(stop @ Stop::Zip(_)) => return Err(stop),
            Err(stop) => {
                writer.drop_entry().await?;
                return Err(stop);
            }
        }
        writer.drop_entry().await?;
    }
}

async fn copy(response: Response<Body>, writer: &mut Writer<'_>) -> Result<(), Stop> {
    let length = whole_length(&response)?;
    let stall = writer.limits.stall;
    let mut body = response.into_body().into_data_stream();
    let mut read = 0;
    loop {
        match tokio::time::timeout(stall, body.next()).await {
            Ok(Some(Ok(bytes))) => {
                read += bytes.len() as u64;
                writer.write(&bytes).await?;
            }
            Ok(None) if read > 0 && length.is_none_or(|length| length == read) => return Ok(()),
            _ => return Err(Stop::Broken),
        }
    }
}

/// The length an answer promises. One that is only a part of the song is not taken.
fn whole_length(response: &Response<Body>) -> Result<Option<u64>, Stop> {
    let text = |name| response.headers().get(name).and_then(|v| v.to_str().ok());
    let length = text(header::CONTENT_LENGTH).and_then(|v| v.parse::<u64>().ok());
    if response.status() != StatusCode::PARTIAL_CONTENT {
        return Ok(length);
    }
    let whole = text(header::CONTENT_RANGE)
        .and_then(|v| v.strip_prefix("bytes 0-")?.split_once('/'))
        .and_then(|(last, total)| Some((last.parse::<u64>().ok()?, total.parse::<u64>().ok()?)))
        .filter(|(last, total)| last + 1 == *total);
    whole.map(|(_, total)| Some(total)).ok_or(Stop::Broken)
}

async fn error_code(response: Response<Body>) -> String {
    let body = axum::body::to_bytes(response.into_body(), CHUNK).await;
    let body: Option<serde_json::Value> = body
        .ok()
        .and_then(|body| serde_json::from_slice(&body).ok());
    let code = body
        .as_ref()
        .and_then(|body| body["error"]["code"].as_str());
    code.unwrap_or_default().to_owned()
}

/// A part of a file name for iOS, macOS and Windows. Marks that change the reading direction
/// or cannot be seen could make a name look like another one.
fn clean(text: &str) -> String {
    let hidden = |c: &char| matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}');
    let text: String = text.chars().filter(|c| !hidden(c)).collect();
    sanitize_part(&text)
}

fn joined(artist: &str, title: &str) -> String {
    match (artist.is_empty(), title.is_empty()) {
        (true, true) => "Unknown song".into(),
        (false, true) => artist.into(),
        (true, false) => title.into(),
        (false, false) => format!("{artist} - {title}"),
    }
}

/// `01 Title.m4a` in an album, `01 Artist - Title.m4a` elsewhere. The number makes it unique.
fn entry_name(number: &str, kind: Kind, saved: &SavedAs) -> String {
    let artist = match kind {
        Kind::Album => String::new(),
        _ => clean(&saved.artist),
    };
    let mut name = format!("{number} {}", joined(&artist, &clean(&saved.title)));
    // File systems allow 255 bytes.
    let mut end = name.len().min(180);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name.truncate(end);
    format!("{}.{}", name.trim_end(), clean(&saved.extension))
}

// ------------------------------------------------------------------ the file

const CRC: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut n = 0;
    while n < 256 {
        let (mut c, mut bit) = (n as u32, 0);
        while bit < 8 {
            c = if c & 1 == 1 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            bit += 1;
        }
        table[n] = c;
        n += 1;
    }
    table
};

struct Entry {
    name: String,
    at: u64,
    crc: u32,
    len: u64,
}

/// Writes stored entries one after the other. Positions and counts that do not fit the
/// classic fields go into zip64 records; one song never does, a file is limited to 4 GB.
pub(super) struct Writer<'a> {
    file: BufWriter<tokio::fs::File>,
    zips: &'a Zips,
    limits: &'a Limits,
    space: Space,
    at: u64,
    entries: Vec<Entry>,
    /// Written since the last look at the free disk space.
    unchecked: u64,
    /// From this position on zip64 is used.
    pub(super) zip64_from: u64,
    /// DOS time and date of every entry.
    stamp: [u8; 4],
}

fn dos_stamp(now: chrono::NaiveDateTime) -> [u8; 4] {
    use chrono::{Datelike, Timelike};
    let year = now.year().clamp(1980, 2107) as u32 - 1980;
    let date = (year << 9 | now.month() << 5 | now.day()) as u16;
    let time = (now.hour() << 11 | now.minute() << 5 | now.second() / 2) as u16;
    let (time, date) = (time.to_le_bytes(), date.to_le_bytes());
    [time[0], time[1], date[0], date[1]]
}

impl<'a> Writer<'a> {
    pub(super) async fn new(
        path: &Path,
        zips: &'a Zips,
        limits: &'a Limits,
        guest: bool,
    ) -> Result<Self, Problem> {
        let file = tokio::fs::OpenOptions::new().write(true).open(path).await;
        Ok(Self {
            file: BufWriter::with_capacity(4 * CHUNK, file.map_err(unwritable)?),
            zips,
            limits,
            space: Space {
                used: zips.used.clone(),
                guest,
                held: 0,
            },
            at: 0,
            entries: Vec::new(),
            unchecked: DISK_STEP,
            zip64_from: u32::MAX as u64,
            stamp: dos_stamp(chrono::Local::now().naive_local()),
        })
    }

    /// Tests: go on behind a hole, as if so much had been written before.
    #[cfg(test)]
    pub(super) async fn skip_to(&mut self, at: u64) {
        self.file.seek(SeekFrom::Start(at)).await.unwrap();
        self.at = at;
    }

    async fn put(&mut self, bytes: &[u8]) -> Result<(), Problem> {
        let more = bytes.len() as u64;
        if self.at + more > self.limits.bytes {
            return Err(problem(
                StatusCode::PAYLOAD_TOO_LARGE,
                "TOO_LARGE",
                format!(
                    "These songs are more than {} together. Select fewer songs.",
                    size_words(self.limits.bytes)
                ),
            ));
        }
        self.unchecked += more;
        if self.unchecked >= DISK_STEP {
            self.unchecked = 0;
            if !self.zips.has_room(self.limits, more, self.space.guest) {
                return Err(no_room());
            }
        }
        self.space.take(more);
        self.file.write_all(bytes).await.map_err(unwritable)?;
        self.at += more;
        Ok(())
    }

    pub(super) async fn begin(&mut self, name: &str) -> Result<(), Problem> {
        let entry = Entry {
            name: name.to_owned(),
            at: self.at,
            crc: u32::MAX,
            len: 0,
        };
        let mut head = b"PK\x03\x04".to_vec();
        head.extend(20u16.to_le_bytes());
        head.extend(Entry::FLAGS);
        head.extend(self.stamp);
        // Checksum and sizes follow in `end`.
        head.extend([0; 12]);
        head.extend((name.len() as u16).to_le_bytes());
        head.extend([0; 2]);
        head.extend(name.as_bytes());
        self.entries.push(entry);
        self.put(&head).await
    }

    pub(super) async fn write(&mut self, bytes: &[u8]) -> Result<(), Problem> {
        self.put(bytes).await?;
        if let Some(entry) = self.entries.last_mut() {
            entry.len += bytes.len() as u64;
            for byte in bytes {
                entry.crc = CRC[((entry.crc ^ *byte as u32) & 0xFF) as usize] ^ (entry.crc >> 8);
            }
        }
        Ok(())
    }

    pub(super) async fn end(&mut self) -> Result<(), Problem> {
        let Some(entry) = self.entries.last_mut() else {
            return Ok(());
        };
        entry.crc = !entry.crc;
        let (at, sums) = (entry.at + 14, entry.sums());
        let patched = async {
            self.file.seek(SeekFrom::Start(at)).await?;
            self.file.write_all(&sums).await?;
            self.file.seek(SeekFrom::Start(self.at)).await
        };
        patched.await.map(|_| ()).map_err(unwritable)
    }

    /// Take back the entry that was begun.
    pub(super) async fn drop_entry(&mut self) -> Result<(), Problem> {
        let Some(entry) = self.entries.pop() else {
            return Ok(());
        };
        let taken = self.at - entry.at;
        self.at = entry.at;
        let cut = async {
            self.file.seek(SeekFrom::Start(entry.at)).await?;
            self.file.get_mut().set_len(entry.at).await
        };
        cut.await.map_err(unwritable)?;
        self.space.give_back(taken);
        Ok(())
    }

    /// Write the list of entries; the length of the whole file.
    async fn finish(mut self) -> Result<(u64, Space), Problem> {
        let start = self.at;
        let count = self.entries.len() as u64;
        for entry in std::mem::take(&mut self.entries) {
            let far = entry.at >= self.zip64_from;
            let mut head = b"PK\x01\x02".to_vec();
            // Made on Unix, for the file mode below.
            head.extend([45, 3]);
            head.extend(if far { 45u16 } else { 20 }.to_le_bytes());
            head.extend(Entry::FLAGS);
            head.extend(self.stamp);
            head.extend(entry.sums());
            head.extend((entry.name.len() as u16).to_le_bytes());
            head.extend(if far { 12u16 } else { 0 }.to_le_bytes());
            head.extend([0; 6]);
            head.extend((0o100644u32 << 16).to_le_bytes());
            let at = if far { u32::MAX } else { entry.at as u32 };
            head.extend(at.to_le_bytes());
            head.extend(entry.name.as_bytes());
            if far {
                head.extend([1, 0, 8, 0]);
                head.extend(entry.at.to_le_bytes());
            }
            self.put(&head).await?;
        }
        let size = self.at - start;
        let mut tail = Vec::new();
        let far = start >= self.zip64_from || count >= u16::MAX as u64;
        if far {
            let at = self.at;
            tail.extend(b"PK\x06\x06");
            tail.extend(44u64.to_le_bytes());
            tail.extend([45, 3, 45, 0]);
            tail.extend([0; 8]);
            for value in [count, count, size, start] {
                tail.extend(value.to_le_bytes());
            }
            tail.extend(b"PK\x06\x07");
            tail.extend([0; 4]);
            tail.extend(at.to_le_bytes());
            tail.extend(1u32.to_le_bytes());
        }
        tail.extend(b"PK\x05\x06");
        tail.extend([0; 4]);
        let short = if far { u16::MAX } else { count as u16 };
        tail.extend(short.to_le_bytes());
        tail.extend(short.to_le_bytes());
        let size = if far { u32::MAX } else { size as u32 };
        let start = if far { u32::MAX } else { start as u32 };
        tail.extend(size.to_le_bytes());
        tail.extend(start.to_le_bytes());
        tail.extend([0; 2]);
        self.put(&tail).await?;
        self.file.flush().await.map_err(unwritable)?;
        Ok((self.at, self.space))
    }
}

impl Entry {
    /// Names are UTF-8, content is stored.
    const FLAGS: [u8; 4] = [0, 8, 0, 0];

    fn sums(&self) -> [u8; 12] {
        let mut sums = [0; 12];
        sums[..4].copy_from_slice(&self.crc.to_le_bytes());
        sums[4..8].copy_from_slice(&(self.len as u32).to_le_bytes());
        sums[8..].copy_from_slice(&(self.len as u32).to_le_bytes());
        sums
    }
}

#[cfg(test)]
pub(super) async fn finish(writer: Writer<'_>) -> u64 {
    writer.finish().await.unwrap().0
}

#[cfg(test)]
pub(super) fn name_of(number: &str, album: bool, artist: &str, title: &str) -> String {
    let saved = SavedAs {
        artist: artist.into(),
        title: title.into(),
        extension: "m4a".into(),
    };
    entry_name(
        number,
        if album { Kind::Album } else { Kind::Tracks },
        &saved,
    )
}
