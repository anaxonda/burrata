//! `GET /v1/stream/{trackId}` and `GET /v1/stream/{trackId}/download`: the
//! daemon resolves a track's playable source with the playback resolver (the
//! same policy as the native engine: a registered local file first, else the
//! provider stream) and hands the audio to the client.
//!
//! * The client never sees a provider URL or a filesystem path. Provider URLs
//!   are often bound to the daemon's IP, so they are always proxied (or read by
//!   ffmpeg on the daemon), never redirected to.
//! * Direct pass-through: MP3, FLAC, Opus (Ogg or WebM) and AAC (MP4) sources
//!   are streamed as they are with the right `Content-Type`. Local files and
//!   upstream HTTP sources honour a single `Range` (206, `Content-Range`).
//! * Everything else (WAV, ALAC, Vorbis, unknown containers, encrypted
//!   sources are refused) and every chapter excerpt is transcoded with the
//!   resolver's ffmpeg to Opus in WebM (default) or AAC in fragmented MP4
//!   (`?format=aac`). Such a live transcode has no byte ranges
//!   (`Accept-Ranges: none`); to seek, the client restarts the request with
//!   `?start=<seconds>` (relative to the track or chapter start). The applied
//!   offset is echoed in `X-Burrata-Start`. For pass-through sources `start`
//!   is ignored (`X-Burrata-Start: 0`): use `Range`. That includes
//!   `format=aac` on a source that already is AAC (MP4/M4A) and `format=opus`
//!   on an Opus source: they are streamed as they are (`Accept-Ranges:
//!   bytes`, whole file, `start` ignored), not re-encoded. Only a source in
//!   another codec family is transcoded, and only that response has
//!   `Accept-Ranges: none` and honours `start`. A converted or
//!   tagged download writes a size-capped temp file first and then serves it
//!   whole (`Accept-Ranges: none`: each conversion differs byte for byte, so
//!   ranges of separate requests would not describe one file).
//! * `?format=safari` (the web client on iOS and macOS Safari, which need byte
//!   ranges): AAC (MP4), MP3 and FLAC sources pass through; anything else,
//!   and every chapter excerpt, is converted once to an AAC file and served
//!   with ranges, a length and `start` applied (see [`converted`]). The first
//!   response waits for the whole conversion. A live radio station has no
//!   length, so for stations `safari` means exactly `aac`. A `safari` download
//!   keeps MP3, FLAC and AAC (MP4) sources and converts the rest to M4A.
//! * Chapters: a track with a playback range is served as that range only
//!   (ffmpeg `-ss`/`-t`), unless the resolved source is already a saved
//!   excerpt file of exactly that chapter.
//! * Limits: at most [`MAX_TRANSCODES`] concurrent ffmpeg children for the host and
//!   [`GUEST_TRANSCODES`] more for guests, one each (a `safari`
//!   conversion and a download wait up to 20 s for one, a live pipe gets 503 +
//!   `Retry-After` beyond that), a per-caller request window (429), ffmpeg is
//!   killed when the client disconnects, download temp files live in
//!   `<data>/stream-tmp` and are removed with the response (stale ones are
//!   swept at start).
//! * Several songs as one file: see [`zip`]. Its link is a download link of the id `zip:<job>`.
//! * `?format=safari-opus`: the same for a Safari that reports it plays Opus;
//!   Opus (Ogg or WebM) sources then pass through as well. The web client
//!   falls back to `safari` for a song that does not start.
//! * Headers: `X-Burrata-Duration` (seconds, when known), `X-Burrata-Start`,
//!   `X-Burrata-Gain-Db` (track loudness gain when a verified measurement
//!   exists). Query: `format=auto|source|opus|aac|safari|safari-opus`, `start=<s>`, download only
//!   `tags=0|1`.
//! * Browsers: cookie sessions (owner and guest) are accepted for these GET
//!   and HEAD requests (nothing here changes state; `SameSite=Strict` and the
//!   same-origin rule apply). An `<audio>` element cannot send headers, so a
//!   session also mints short-lived signed links with `POST /v1/stream/sign`
//!   (see [`StreamSigner`]): HMAC over track, device, kind and expiry, valid
//!   for one hour and only while the device token is still live.
#[cfg(test)]
mod concert_tests;
mod converted;
mod input;
mod lookups;
#[cfg(test)]
mod remote_tests;
pub(crate) mod web_beats;
pub(crate) mod zip;
use crate::{service::DaemonService, tokens::Device};
use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{header, HeaderMap, HeaderValue, Method, Response, StatusCode},
    routing::get,
    Router,
};
use burrata_core::{
    models::Track,
    playback_failure::{self, FailureCategory, ProviderAttemptSummary},
};
use burrata_providers::tools::ToolChild;
use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use hmac::{Hmac, Mac};
use input::{PumpGuard, Remote};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    path::{Path as FsPath, PathBuf},
    pin::Pin,
    process::Stdio,
    sync::{Arc, Mutex},
    task::{Context, Poll},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt},
    process::{ChildStdout, Command},
    sync::{OwnedSemaphorePermit, Semaphore},
};
use tokio_util::io::ReaderStream;

/// Converters at once for the host and its devices.
pub const MAX_TRANSCODES: usize = 2;
/// Converters at once for guests, apart from the host's and one each.
pub const GUEST_TRANSCODES: usize = 2;
pub fn conversion_max() -> usize {
    std::thread::available_parallelism()
        .map_or(GUEST_TRANSCODES, usize::from)
        .clamp(GUEST_TRANSCODES, 32)
}

struct Capacity {
    current: usize,
    target: usize,
}
/// Stations guests listen to at once, one each. They never end, so they take no song's converter.
const GUEST_STATIONS: usize = 3;
/// How long a station the directory does not know is not asked for again.
const MISSING_STATION_TTL: Duration = Duration::from_secs(60);
const MISSING_STATIONS_MAX: usize = 256;
/// Stream and download requests per caller per [`WINDOW`].
pub const REQUESTS_PER_WINDOW: u32 = 240;
pub const WINDOW: Duration = Duration::from_secs(60);
const CHUNK: usize = 64 * 1024;
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(45);
const FIRST_BYTE_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(20 * 60);
/// One converted download may write this much; all of them together are held
/// to [`DOWNLOAD_BUDGET`] from the moment ffmpeg starts until the response
/// body (and with it the temp file) is dropped.
const DOWNLOAD_OUTPUT_CAP: u64 = 512 * 1024 * 1024;
const DOWNLOAD_BUDGET: u64 = 1024 * 1024 * 1024;
const TMP_DIR: &str = "stream-tmp";

/// Let browser streams use the direct YouTube resolver (the same first route as a
/// foreground native start). Off by default: a headless server keeps its yt-dlp-first
/// behaviour. The Android app turns it on because it ships no standalone yt-dlp binary.
static DIRECT_YOUTUBE_STREAMS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub fn set_direct_youtube_streams(enabled: bool) {
    DIRECT_YOUTUBE_STREAMS.store(enabled, std::sync::atomic::Ordering::Relaxed);
}

impl StreamLimits {
    /// A converter for `guest`, or for the host when `None`. A download waits its turn; a
    /// live pipe answers at once (the player retries).
    async fn converter(&self, guest: Option<&str>, wait: bool) -> Option<Slot> {
        let each = guest.map(|id| self.one_each(id));
        let take = async {
            let (pool, one) = match each {
                Some(each) => (
                    &self.guest_transcodes,
                    Some(each.acquire_owned().await.ok()?),
                ),
                None => (&self.transcodes, None),
            };
            Some(Slot {
                _slot: Some(pool.clone().acquire_owned().await.ok()?),
                capacity: guest.map(|_| self.capacity.clone()),
                _each: one,
            })
        };
        let limit = if wait {
            converted::SLOT_WAIT
        } else {
            Duration::ZERO
        };
        tokio::time::timeout(limit, take).await.ok().flatten()
    }

    // Retire busy slots as their songs finish. Never replace the pool under waiters.
    fn resize_guest_pool(&self, target: usize) {
        let mut size = self.capacity.lock().unwrap_or_else(|e| e.into_inner());
        size.target = target;
        if target > size.current {
            self.guest_transcodes.add_permits(target - size.current);
            size.current = target;
        } else if size.current > target {
            let remove = size.current - target;
            size.current -= self.guest_transcodes.forget_permits(remove);
        }
    }

    fn one_each(&self, id: &str) -> Arc<Semaphore> {
        let mut each = self.guest_each.lock().unwrap_or_else(|e| e.into_inner());
        each.retain(|key, slot| key == id || Arc::strong_count(slot) > 1);
        each.entry(id.to_owned())
            .or_insert_with(|| Arc::new(Semaphore::new(1)))
            .clone()
    }

    /// The converter for a station `guest` listens to, apart from those for songs.
    fn station_converter(&self, guest: &str) -> Option<Slot> {
        let each = self.one_each(&format!("station {guest}"));
        Some(Slot {
            capacity: None,
            _each: Some(each.try_acquire_owned().ok()?),
            _slot: Some(self.guest_stations.clone().try_acquire_owned().ok()?),
        })
    }

    fn missing_stations(&self) -> std::sync::MutexGuard<'_, HashMap<String, Instant>> {
        let mut missing = self
            .missing_stations
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        missing.retain(|_, at| at.elapsed() < MISSING_STATION_TTL);
        missing
    }

    /// The public directory's entry of a station.
    async fn directory_station(
        &self,
        station_id: &str,
    ) -> Result<burrata_core::radio_types::RadioStation, PlanError> {
        if !burrata_providers::radio::is_directory_station_id(station_id)
            || self.missing_stations().contains_key(station_id)
        {
            return Err(unavailable());
        }
        #[cfg(not(test))]
        let found = burrata_providers::radio::directory_station(station_id).await;
        #[cfg(test)]
        let found = {
            let mut directory = self.directory.lock().unwrap();
            directory.1 += 1;
            Ok::<_, String>(directory.0.get(station_id).cloned())
        };
        let found = found
            .map_err(|_| unavailable())?
            .filter(|station| station.id == station_id);
        if found.is_none() {
            let mut missing = self.missing_stations();
            if missing.len() >= MISSING_STATIONS_MAX {
                missing.clear();
            }
            missing.insert(station_id.to_owned(), Instant::now());
        }
        found.ok_or_else(unavailable)
    }
}

/// Budget permits (KiB, rounded up) for `bytes`.
fn permits(bytes: u64) -> u32 {
    (bytes / 1024 + 1).min(u32::MAX as u64) as u32
}

/// Who is asking (rate-limit key and, for network devices, audit identity).
#[derive(Clone)]
pub struct Caller {
    pub key: String,
    pub device: Option<Device>,
    owner_diagnostics: bool,
}

/// Checks the same credentials as `/v1/call` for this listener.
pub type Authorizer = Arc<dyn Fn(&HeaderMap) -> Option<Caller> + Send + Sync>;

/// Shared limits and helpers, owned by the [`DaemonService`].
pub struct StreamLimits {
    guest_devices: std::sync::OnceLock<std::sync::Weak<crate::tokens::TokenStore>>,
    pub(crate) beats: Arc<web_beats::Jobs>,
    transcodes: Arc<Semaphore>,
    guest_transcodes: Arc<Semaphore>,
    capacity: Arc<Mutex<Capacity>>,
    guest_stations: Arc<Semaphore>,
    /// The one converter for songs of zip files, so that none of them takes a player's.
    zip_transcodes: Arc<Semaphore>,
    /// One converter per guest, and one for a station.
    guest_each: Mutex<HashMap<String, Arc<Semaphore>>>,
    /// Guests' converted files together: half of the disk budget.
    guest_output: Arc<Semaphore>,
    per_window: u32,
    windows: Mutex<HashMap<String, (Instant, u32)>>,
    tmp_dir: PathBuf,
    policy: crate::net_policy::NetPolicy,
    first_byte_timeout: Duration,
    download_timeout: Duration,
    /// Disk budget for converted downloads, in KiB permits: a download holds
    /// `output_cap` of it until its response body is dropped.
    output: Arc<Semaphore>,
    output_cap: u64,
    output_total: u64,
    /// Converted files served with ranges (`format=safari`).
    converted: Arc<converted::Cache>,
    /// Recently resolved plans, so the probe, the stream request and a
    /// repeat play do not each re-resolve the source over a slow upstream.
    plans: [Mutex<HashMap<String, KeptPlan>>; 2],
    /// Downloads of several songs as one file.
    pub(crate) zips: Arc<zip::Zips>,
    /// What the save windows of home-screen apps are waiting for.
    pub(crate) save_tickets: crate::save_window::Tickets,
    /// Lookups under way of exact YouTube songs.
    lookups: lookups::Lookups<(Track, Plan)>,
    /// How long a fixture's lookup takes, and how many were begun and finished.
    #[cfg(test)]
    slow: Mutex<(Duration, usize, usize)>,
    /// What each real lookup was for.
    #[cfg(test)]
    purposes: Mutex<Vec<Purpose>>,
    /// Stations the directory did not know a moment ago.
    missing_stations: Mutex<HashMap<String, Instant>>,
    /// The public directory of a test, and how often it was asked.
    #[cfg(test)]
    directory: Mutex<(
        HashMap<String, burrata_core::radio_types::RadioStation>,
        usize,
    )>,
}

impl StreamLimits {
    /// The server is ending: no lookup or zip file outlives it.
    pub(crate) fn close(&self) {
        self.zips.close();
        self.lookups.close();
    }

    pub fn new(data_dir: &FsPath) -> Self {
        Self::with_limits(data_dir, MAX_TRANSCODES, REQUESTS_PER_WINDOW)
    }

    pub fn with_limits(data_dir: &FsPath, transcodes: usize, per_window: u32) -> Self {
        let tmp_dir = data_dir.join(TMP_DIR);
        let _ = std::fs::remove_dir_all(&tmp_dir);
        Self {
            transcodes: Arc::new(Semaphore::new(transcodes)),
            guest_transcodes: Arc::new(Semaphore::new(GUEST_TRANSCODES)),
            guest_devices: Default::default(),
            capacity: Arc::new(Mutex::new(Capacity {
                current: GUEST_TRANSCODES,
                target: GUEST_TRANSCODES,
            })),
            guest_stations: Arc::new(Semaphore::new(GUEST_STATIONS)),
            zip_transcodes: Arc::new(Semaphore::new(1)),
            guest_each: Mutex::default(),
            guest_output: Arc::new(Semaphore::new((DOWNLOAD_BUDGET / 2 / 1024) as usize)),
            per_window,
            windows: Mutex::new(HashMap::new()),
            zips: Arc::new(zip::Zips::new(tmp_dir.clone())),
            save_tickets: Default::default(),
            tmp_dir,
            policy: crate::net_policy::NetPolicy::default(),
            first_byte_timeout: FIRST_BYTE_TIMEOUT,
            download_timeout: DOWNLOAD_TIMEOUT,
            output: Arc::new(Semaphore::new((DOWNLOAD_BUDGET / 1024) as usize)),
            output_cap: DOWNLOAD_OUTPUT_CAP,
            output_total: DOWNLOAD_BUDGET,
            converted: Default::default(),
            beats: Arc::new(web_beats::Jobs::new(data_dir.join(TMP_DIR))),
            plans: Default::default(),
            lookups: Default::default(),
            #[cfg(test)]
            slow: Default::default(),
            #[cfg(test)]
            purposes: Default::default(),
            missing_stations: Default::default(),
            #[cfg(test)]
            directory: Default::default(),
        }
    }

    /// Tests: total bytes of converted downloads on disk, and the most one
    /// download may write.
    pub fn with_output_budget(mut self, total: u64, each: u64) -> Self {
        self.output = Arc::new(Semaphore::new((total / 1024) as usize));
        self.output_cap = each;
        self.output_total = total;
        self
    }

    /// Replace the destination policy (tests inject a fake resolver).
    pub fn with_policy(mut self, policy: crate::net_policy::NetPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Count one request; the seconds to wait when the window is full.
    fn admit(&self, key: &str) -> Result<(), u64> {
        let now = Instant::now();
        let mut windows = self.windows.lock().unwrap();
        if windows.len() > 1024 {
            windows.retain(|_, (start, _)| now.duration_since(*start) < WINDOW);
        }
        let entry = windows.entry(key.to_owned()).or_insert((now, 0));
        if now.duration_since(entry.0) >= WINDOW {
            *entry = (now, 0);
        }
        if entry.1 >= self.per_window {
            return Err((WINDOW - now.duration_since(entry.0)).as_secs().max(1));
        }
        entry.1 += 1;
        Ok(())
    }

    fn plans(&self, id: &str) -> std::sync::MutexGuard<'_, HashMap<String, KeptPlan>> {
        self.plans[usize::from(id.starts_with("true"))]
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    fn cached_plan(&self, id: &str) -> Option<KeptPlan> {
        let mut plans = self.plans(id);
        let kept = plans.get(id)?;
        if kept.until > Instant::now() {
            return Some(kept.clone());
        }
        plans.remove(id);
        None
    }

    /// `stamp`: what the choice of this source depended on ([`source_stamp`]). Only with one
    /// can a plan be kept as long as its address is valid.
    #[cfg(test)]
    fn remember_plan(&self, id: &str, track: &Track, plan: &Plan, stamp: Option<Stamp>) {
        self.remember_plan_for(id, track, plan, stamp, None);
    }

    fn remember_plan_for(
        &self,
        id: &str,
        track: &Track,
        plan: &Plan,
        stamp: Option<Stamp>,
        guest_listener: Option<String>,
    ) {
        let keep = match (&stamp, &plan.origin) {
            _ if burrata_store::storage::is_temporary_station(&track.provenance) => {
                Duration::from_secs(15)
            }
            (Some(_), Origin::Http(Remote::Web { url, radio, .. })) if !radio => {
                address_ttl(url, chrono::Utc::now().timestamp())
            }
            _ => PLAN_TTL,
        };
        let now = Instant::now();
        let mut plans = self.plans(id);
        if plans.len() >= PLAN_CACHE_MAX && !plans.contains_key(id) {
            plans.retain(|_, kept| kept.until > now);
            if plans.len() >= PLAN_CACHE_MAX {
                let oldest = plans.iter().min_by_key(|(_, kept)| kept.at);
                if let Some(oldest) = oldest.map(|(key, _)| key.clone()) {
                    plans.remove(&oldest);
                }
            }
        }
        let kept = KeptPlan {
            guest_listener,
            at: now,
            until: now + keep,
            track: track.clone(),
            plan: plan.clone(),
            stamp,
        };
        plans.insert(id.to_owned(), kept);
    }

    /// Forget the plan with an address the site refused, unless a new one took its place.
    fn forget_plan(&self, id: &str, address: &str) {
        self.plans(id).retain(|key, kept| {
            let aac = kept.plan.aac.as_ref().map(|aac| aac.0.as_str());
            key != id || ![kept.plan.address(), aac].contains(&Some(address))
        });
    }

    fn without_aac(&self, id: &str) {
        if let Some(kept) = self.plans(id).get_mut(id) {
            kept.plan.aac = None;
        }
    }

    /// The plan of `id` was just used with success and is about to be used again.
    fn extend_plan(&self, id: &str) {
        if let Some(kept) = self.plans(id).get_mut(id) {
            kept.until = kept.until.max(Instant::now() + PLAN_TTL);
        }
    }

    /// Transcodes currently running (for tests and diagnostics).
    pub fn active_transcodes(&self, max: usize) -> usize {
        max - self.transcodes.available_permits().min(max)
    }
}

#[derive(Clone)]
struct KeptPlan {
    guest_listener: Option<String>,
    at: Instant,
    until: Instant,
    track: Track,
    plan: Plan,
    stamp: Option<Stamp>,
}

/// Lifetime of a signed stream link.
pub const SIGNED_TTL: Duration = Duration::from_secs(60 * 60);
const SIGN_CONTEXT: &str = "burrata-stream-v1";
/// Device id signed for callers that hold a loopback discovery token.
pub const LOOPBACK_DEVICE: &str = "loopback";

/// Mints and checks signed stream links (`?dev=&exp=&sig=`). The signature
/// covers the track, the device and whether it is the download variant, so a
/// link cannot be re-targeted; `format` and `start` stay free so a player can
/// seek a transcode without asking for a new link.
pub struct StreamSigner {
    key: Vec<u8>,
    devices: Arc<crate::tokens::TokenStore>,
}

impl StreamSigner {
    pub fn new(key: Vec<u8>, devices: Arc<crate::tokens::TokenStore>) -> Self {
        Self { key, devices }
    }

    pub(crate) fn for_lan_guests(devices: Arc<crate::tokens::TokenStore>) -> Self {
        let mut key = Vec::with_capacity(32);
        key.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
        key.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
        Self::new(key, devices)
    }

    pub(crate) fn devices(&self) -> &crate::tokens::TokenStore {
        &self.devices
    }

    fn mac(&self, id: &str, device: &str, download: bool, exp: u64) -> Hmac<Sha256> {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.key).expect("HMAC accepts any key");
        for part in [
            SIGN_CONTEXT,
            if download { "download" } else { "stream" },
            id,
            device,
            &exp.to_string(),
        ] {
            mac.update(part.as_bytes());
            mac.update(b"\n");
        }
        mac
    }

    /// The relative URL for `id`, valid until `now + SIGNED_TTL`.
    pub fn sign(&self, id: &str, device: &str, download: bool, now: u64) -> String {
        let exp = now + SIGNED_TTL.as_secs();
        let sig: String = self
            .mac(id, device, download, exp)
            .finalize()
            .into_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let encoded: String = url::form_urlencoded::byte_serialize(id.as_bytes()).collect();
        let tail = if download { "/download" } else { "" };
        format!("/v1/stream/{encoded}{tail}?dev={device}&exp={exp}&sig={sig}")
    }

    fn verify(
        &self,
        id: &str,
        query: &StreamQuery,
        download: bool,
        now: u64,
    ) -> Result<Caller, SignedRefusal> {
        let (Some(device), Some(exp), Some(sig)) = (
            query.dev.as_deref(),
            query
                .exp
                .as_deref()
                .and_then(|text| text.parse::<u64>().ok()),
            query.sig.as_deref(),
        ) else {
            return Err(SignedRefusal::Invalid);
        };
        let provided: Option<Vec<u8>> = (sig.len() % 2 == 0 && sig.is_ascii())
            .then(|| {
                (0..sig.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&sig[i..i + 2], 16).ok())
                    .collect()
            })
            .flatten();
        let provided = provided.ok_or(SignedRefusal::Invalid)?;
        self.mac(id, device, download, exp)
            .verify_slice(&provided)
            .map_err(|_| SignedRefusal::Invalid)?;
        if exp < now {
            return Err(SignedRefusal::Expired);
        }
        if exp > now + SIGNED_TTL.as_secs() + 60 {
            return Err(SignedRefusal::Invalid);
        }
        if device == LOOPBACK_DEVICE {
            return Ok(Caller {
                key: "loopback:signed".into(),
                owner_diagnostics: false,
                device: None,
            });
        }
        // Revoking (or expiring) the device ends its links at once.
        if self.devices.paused(device) {
            return Err(SignedRefusal::Closed);
        }
        let device = self.devices.lookup(device).ok_or(SignedRefusal::Invalid)?;
        Ok(Caller {
            owner_diagnostics: false,
            key: format!("device:{}", device.id),
            device: Some(device),
        })
    }
}

enum SignedRefusal {
    Closed,
    Expired,
    Invalid,
}

#[derive(Clone)]
struct StreamState {
    service: Arc<DaemonService>,
    auth: Authorizer,
    signer: Arc<StreamSigner>,
}

pub fn router(service: Arc<DaemonService>, auth: Authorizer, signer: Arc<StreamSigner>) -> Router {
    Router::new()
        .route("/v1/stream/{id}", get(stream_handler))
        .route("/v1/stream/{id}/download", get(download_handler))
        .with_state(StreamState {
            service,
            auth,
            signer,
        })
}

/// Download links and nothing else: a request without a valid signature is refused.
pub(crate) fn signed_download_router(
    service: Arc<DaemonService>,
    signer: Arc<StreamSigner>,
) -> Router {
    Router::new()
        .route("/v1/stream/{id}/download", get(download_handler))
        .with_state(StreamState {
            service,
            auth: Arc::new(|_| None),
            signer,
        })
}

#[derive(Deserialize, Default)]
struct StreamQuery {
    format: Option<String>,
    start: Option<String>,
    tags: Option<String>,
    /// A download: make the file ready and say so, instead of sending it.
    prepare: Option<String>,
    /// Which kind of source the page was told about (`source_tag`): nothing else is sent.
    src: Option<String>,
    /// A song for a zip file; never from a request.
    #[serde(skip)]
    zip: bool,
    dev: Option<String>,
    exp: Option<String>,
    sig: Option<String>,
}

impl StreamQuery {
    fn preparing(&self) -> bool {
        matches!(self.prepare.as_deref(), Some("1") | Some("true"))
    }
}

async fn stream_handler(
    State(state): State<StreamState>,
    Path(id): Path<String>,
    Query(query): Query<StreamQuery>,
    method: Method,
    headers: HeaderMap,
) -> Response<Body> {
    serve(state, id, query, method, headers, false).await
}

async fn download_handler(
    State(state): State<StreamState>,
    Path(id): Path<String>,
    Query(query): Query<StreamQuery>,
    method: Method,
    headers: HeaderMap,
) -> Response<Body> {
    if query.preparing() {
        return prepare_download(state, id, query, headers).await;
    }
    serve(state, id, query, method, headers, true).await
}

/// How long a preparation may stay silent. Browsers give up on a request that says nothing
/// for a minute (Safari), proxies often sooner.
const PREPARE_BEAT: Duration = Duration::from_secs(10);

/// Do everything the download link needs, with the same checks, and answer `{"ok":true}` once
/// it can be followed: the converted file then waits in the cache, a source that is passed
/// through has been opened. A failure is the link's own error answer. When it takes longer the
/// answer starts with spaces, and only its JSON tells a failure. Leaving the request stops it.
async fn prepare_download(
    state: StreamState,
    id: String,
    query: StreamQuery,
    headers: HeaderMap,
) -> Response<Body> {
    let mut work = Box::pin(async move {
        let response = serve(state, id, query, Method::GET, headers, true).await;
        if !response.status().is_success() {
            return response;
        }
        Response::builder()
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::CACHE_CONTROL, "no-store")
            .body(Body::from(r#"{"ok":true}"#))
            .expect("prepared")
    });
    if let Ok(response) = tokio::time::timeout(PREPARE_BEAT, &mut work).await {
        return response;
    }
    let body = futures_util::stream::unfold(Some(work), |work| async move {
        let mut work = work?;
        let step = match tokio::time::timeout(PREPARE_BEAT, &mut work).await {
            Ok(response) => (
                axum::body::to_bytes(response.into_body(), CHUNK).await,
                None,
            ),
            Err(_) => (Ok(Bytes::from_static(b" ")), Some(work)),
        };
        Some(step)
    });
    Response::builder()
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "no-store")
        // Compression would hold the spaces back.
        .header(header::CONTENT_ENCODING, "identity")
        .body(Body::from_stream(body))
        .expect("preparing")
}

// ---------------------------------------------------------------- responses

fn error(status: StatusCode, code: &str, message: &str) -> Response<Body> {
    error_details(status, code, message, None)
}

fn error_details(
    status: StatusCode,
    code: &str,
    message: &str,
    diagnostics: Option<serde_json::Value>,
) -> Response<Body> {
    let mut body = serde_json::json!({"ok":false,"error":{"code":code,"message":message}});
    if let Some(details) = diagnostics {
        body["error"]["diagnostics"] = details;
    }
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(body.to_string()))
        .expect("error response")
}

fn base_headers(builder: axum::http::response::Builder) -> axum::http::response::Builder {
    builder
        .header(header::CACHE_CONTROL, "private, no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
}

// ----------------------------------------------------------------- the plan

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Container {
    Mp3,
    Flac,
    OggOpus,
    Mp4Aac,
    WebmOpus,
}

impl Container {
    fn content_type(self) -> &'static str {
        match self {
            Container::Mp3 => "audio/mpeg",
            Container::Flac => "audio/flac",
            Container::OggOpus => "audio/ogg",
            Container::Mp4Aac => "audio/mp4",
            Container::WebmOpus => "audio/webm",
        }
    }
    fn extension(self) -> &'static str {
        match self {
            Container::Mp3 => "mp3",
            Container::Flac => "flac",
            Container::OggOpus => "opus",
            Container::Mp4Aac => "m4a",
            Container::WebmOpus => "webm",
        }
    }
    /// Which transcode family the container already is.
    fn family(self) -> Option<Target> {
        match self {
            Container::OggOpus | Container::WebmOpus => Some(Target::Opus),
            Container::Mp4Aac => Some(Target::Aac),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    Opus,
    Aac,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
enum Format {
    Auto,
    Source,
    Opus,
    Aac,
    Safari,
    /// A Safari that also says it plays Opus: nothing playable is converted.
    SafariOpus,
}

impl Format {
    /// Converted output must be served with byte ranges.
    fn ranged(self) -> bool {
        matches!(self, Format::Safari | Format::SafariOpus)
    }
}

pub(crate) fn known_format(format: Option<&str>) -> bool {
    parse_format(format).is_some()
}

fn parse_format(value: Option<&str>) -> Option<Format> {
    match value.map(str::to_ascii_lowercase).as_deref() {
        None | Some("") | Some("auto") => Some(Format::Auto),
        Some("source") | Some("original") => Some(Format::Source),
        Some("opus") | Some("webm") => Some(Format::Opus),
        Some("aac") | Some("mp4") | Some("m4a") => Some(Format::Aac),
        Some("safari") => Some(Format::Safari),
        Some("safari-opus") => Some(Format::SafariOpus),
        _ => None,
    }
}

fn codec_is_aac(codec: &str) -> bool {
    let codec = codec.to_ascii_lowercase();
    codec.contains("aac") || codec.contains("mp4a.40") || codec == "m4a"
}

fn codec_is_opus(codec: &str) -> bool {
    codec.to_ascii_lowercase().contains("opus")
}

/// Browser-playable container of a local file from its first bytes and the
/// registered codec (MP4/WebM need the codec: both can hold other audio).
fn classify_head(head: &[u8], codec: Option<&str>) -> Option<Container> {
    if head.starts_with(b"ID3") || (head.len() > 1 && head[0] == 0xFF && head[1] & 0xE0 == 0xE0) {
        return Some(Container::Mp3);
    }
    if head.starts_with(b"fLaC") {
        return Some(Container::Flac);
    }
    if head.starts_with(b"OggS") {
        return head
            .windows(8)
            .take(128)
            .any(|window| window == b"OpusHead")
            .then_some(Container::OggOpus);
    }
    if head.len() >= 8 && &head[4..8] == b"ftyp" {
        return codec.filter(|c| codec_is_aac(c)).map(|_| Container::Mp4Aac);
    }
    if head.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        return codec
            .filter(|c| codec_is_opus(c))
            .map(|_| Container::WebmOpus);
    }
    None
}

/// Browser-playable container of an HTTP source from the resolver's hint.
fn classify_hint(mime: Option<&str>, codec: Option<&str>) -> Option<Container> {
    let mime = mime?.split(';').next()?.trim().to_ascii_lowercase();
    match mime.as_str() {
        "audio/mpeg" | "audio/mp3" => Some(Container::Mp3),
        "audio/flac" | "audio/x-flac" => Some(Container::Flac),
        "audio/ogg" | "application/ogg" => codec
            .filter(|c| codec_is_opus(c))
            .map(|_| Container::OggOpus),
        "audio/mp4" | "audio/x-m4a" => codec.filter(|c| codec_is_aac(c)).map(|_| Container::Mp4Aac),
        "audio/webm" => codec
            .filter(|c| codec_is_opus(c))
            .map(|_| Container::WebmOpus),
        _ => None,
    }
}

#[derive(Clone)]
enum Origin {
    File(PathBuf),
    Http(Remote),
}

#[derive(Clone)]
struct Plan {
    beats: Option<burrata_core::analysis_model::AnalysisResource>,
    analysis_source_id: Option<String>,
    origin: Origin,
    ffmpeg: PathBuf,
    direct: Option<Container>,
    /// Chapter bounds within the source, in seconds.
    range: Option<(f64, f64)>,
    duration: Option<f64>,
    gain_db: Option<f64>,
    /// The online source chosen, to have its address looked up again.
    candidate: Option<Arc<burrata_core::models::Candidate>>,
    /// The AAC version the same source offers next to an Opus one: address and headers.
    aac: Option<Arc<(String, Vec<(String, String)>)>>,
}

impl Plan {
    /// Found through the song's album only.
    fn from_album(&self) -> bool {
        use burrata_providers::{album_fallback, playback_sources::ai_match};
        self.candidate.as_deref().is_some_and(|candidate| {
            album_fallback::is_album_match(candidate) && !ai_match::is_ai_match(candidate)
        })
    }

    /// The plan for the source's AAC version, where it has one and the song is whole.
    fn as_aac(mut self) -> Self {
        let playable = direct_for_format(self.direct, Format::Safari).is_some();
        if playable || self.range.is_some() {
            return self;
        }
        if let (Some(aac), Origin::Http(Remote::Web { url, headers, .. })) =
            (self.aac.take(), &mut self.origin)
        {
            (*url, *headers) = (*aac).clone();
            self.direct = Some(Container::Mp4Aac);
            self.beats = None;
            self.analysis_source_id = None;
        }
        self
    }

    /// The address of an online song. Not a station's, which does not expire, nor a server's.
    fn address(&self) -> Option<&str> {
        match &self.origin {
            Origin::Http(Remote::Web {
                url, radio: false, ..
            }) => Some(url),
            _ => None,
        }
    }

    /// What a page is told about the source: the unverified upload, for a match by album with the
    /// playlist or video and the part of it, or that it is no such one.
    fn source_tag(&self) -> String {
        use burrata_providers::album_fallback;
        let Some(chosen) = self.candidate.as_deref() else {
            return "rules".into();
        };
        if unverified_facts(chosen).is_none() {
            return "rules".into();
        }
        let hash = |text: &str| format!("{:x}", Sha256::digest(text.as_bytes()))[..16].to_owned();
        match album_fallback::album_source(chosen).filter(|_| self.from_album()) {
            Some(source) => {
                let part = serde_json::json!([chosen.id, source["id"], self.range]);
                format!("album-{}", hash(&part.to_string()))
            }
            None => hash(&chosen.id),
        }
    }

    /// Fit to be heard, but nobody proved it to be the song: the AI's choice, for example.
    fn playback_only(&self) -> bool {
        self.candidate
            .as_deref()
            .is_some_and(burrata_providers::radio_song::is_playback_only)
    }

    fn analysis_id(&self, guest: bool, transcoded: bool, mime: &str) -> Option<String> {
        if guest || self.range.is_some() {
            return None;
        }
        let id = self.analysis_source_id.as_ref()?;
        if !transcoded {
            return Some(id.clone());
        }
        let form = if mime == "audio/mp4" {
            "aac-160"
        } else {
            "opus-128"
        };
        Some(format!(
            "{:x}",
            Sha256::digest(format!("web-v1/{id}/{form}").as_bytes())
        ))
    }
}

pub(crate) use burrata_providers::playback_purpose::Purpose;

/// Why there is no plan, as the answer to send. Shared by all who waited for the same lookup.
#[derive(Clone)]
struct PlanError {
    status: StatusCode,
    code: &'static str,
    message: &'static str,
    diagnostics: Option<serde_json::Value>,
}

impl PlanError {
    fn new(status: StatusCode, code: &'static str, message: &'static str) -> Self {
        Self {
            status,
            code,
            message,
            diagnostics: None,
        }
    }

    fn with_matching_notice(mut self) -> Self {
        self.code = "AI_MATCHING_UNAVAILABLE";
        self.message = "No playable source is available for this track. AI matching isn't available right now.";
        self
    }

    fn response(self) -> Response<Body> {
        let mut response = error_details(self.status, self.code, self.message, self.diagnostics);
        let spotify_lookup = self.code.starts_with("SPOTIFY_");
        if self.status == StatusCode::SERVICE_UNAVAILABLE && !spotify_lookup {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
        }
        // A HEAD probe has no body. Keep the reason for the host in get_connections.
        if self.status == StatusCode::SERVICE_UNAVAILABLE
            || self.code == "AI_MATCHING_UNAVAILABLE"
            || spotify_lookup
        {
            response
                .headers_mut()
                .insert(ERROR_CODE, HeaderValue::from_static(self.code));
        }
        response
    }
}

/// Names why an answer is 503.
pub(crate) const ERROR_CODE: &str = "x-burrata-error";

fn unavailable() -> PlanError {
    resolution_error(false, FailureCategory::Unknown, &[])
}

/// Too many online songs are being looked up at once. Unlike a missing source, this is worth a retry.
fn busy() -> PlanError {
    PlanError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "BUSY",
        "The server is busy. Try again in a moment.",
    )
}

/// Every converter for guests' stations is taken. The player retries, then names the reason.
fn stations_busy() -> PlanError {
    PlanError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "STATIONS_BUSY",
        "Too many radio stations are playing for guests. Try again in a moment.",
    )
}

/// There is something to listen to, but nothing that is known to be the song.
fn not_verified() -> PlanError {
    PlanError::new(
        StatusCode::NOT_FOUND,
        "SOURCE_UNAVAILABLE",
        "No verified source of this track was found, so it cannot be downloaded",
    )
}

/// The lookup ran out of time, which says nothing about the song.
fn too_slow(diagnostics: Option<serde_json::Value>) -> PlanError {
    PlanError {
        diagnostics,
        ..PlanError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "LOOKUP_TIMEOUT",
            "Finding this song is taking too long. Try again in a moment.",
        )
    }
}

fn resolution_error(
    owner: bool,
    reason: FailureCategory,
    attempts: &[ProviderAttemptSummary],
) -> PlanError {
    // Parallel fallback can finish out of order. Prefer the last attempt
    // explaining the final failure, and never echo a track ID or raw error.
    let attempt = attempts
        .iter()
        .rev()
        .find(|a| a.category == reason)
        .or_else(|| attempts.last());
    let details = owner.then(|| {
        serde_json::json!({
            "reason": reason,
            "provider": attempt.map(|a| a.provider),
            "attempts": attempts,
        })
    });
    let gone = |a: &ProviderAttemptSummary| {
        use FailureCategory::*;
        matches!(
            a.category,
            SourceUnavailable | SourcePrivate | SourceDeleted
        )
    };
    if reason == FailureCategory::Timeout && !attempts.iter().any(gone) {
        return too_slow(details);
    }
    PlanError {
        diagnostics: details,
        ..PlanError::new(
            StatusCode::NOT_FOUND,
            "SOURCE_UNAVAILABLE",
            "No playable source is available for this track",
        )
    }
}

/// How long a resolved plan is reused. Short: upstream URLs and leases expire.
const PLAN_TTL: Duration = Duration::from_secs(90);
/// The same for an online song whose address says how long it is valid, at most.
const ADDRESS_TTL_MAX: Duration = Duration::from_secs(60 * 60);
/// An address is not reused this shortly before it expires.
const ADDRESS_MARGIN: Duration = Duration::from_secs(5 * 60);
const PLAN_CACHE_MAX: usize = 64;

/// How long an online song's address is reused: until shortly before the expiry it names.
fn address_ttl(address: &str, now: i64) -> Duration {
    let expiries: Vec<String> = url::Url::parse(address)
        .map(|url| {
            url.query_pairs()
                .filter(|(name, _)| name == "expire")
                .map(|(_, value)| value.into_owned())
                .collect()
        })
        .unwrap_or_default();
    let [expiry] = expiries.as_slice() else {
        return PLAN_TTL;
    };
    let Ok(expiry) = expiry.parse::<i64>() else {
        return PLAN_TTL;
    };
    let left = Duration::from_secs(expiry.saturating_sub(now).max(0) as u64);
    left.saturating_sub(ADDRESS_MARGIN)
        .max(left.min(PLAN_TTL))
        .min(ADDRESS_TTL_MAX)
}

/// First what the owner chose, then what the lookup itself may have added to.
type Stamp = [String; 2];

/// Everything of the owner's that decides which source a song plays from. A plan
/// kept for long is only used while this has not changed: another choice of source, a new local
/// file, a changed setting or sign-in counts at once.
async fn source_stamp(service: &Arc<DaemonService>, id: &str, public_only: bool) -> Option<Stamp> {
    let quality = format!("{:?}", burrata_core::audio_quality::current_target());
    if public_only {
        // Public plans depend on the AI switch, never the owner's private rejections.
        let store = service.ctx.store.clone();
        return tokio::task::spawn_blocking(move || {
            let enabled = store.playback_settings().ok()?.ai_matching.enabled;
            Some([quality, enabled.to_string()])
        })
        .await
        .ok()?;
    }
    let service = service.clone();
    let id = id.to_owned();
    tokio::task::spawn_blocking(move || {
        use burrata_providers::verified_source::identity_key;
        let store = &service.ctx.store;
        let track = store.get_track(&id).ok()?;
        let verified = match &track {
            Some(track) => store.verified_source_record(&identity_key(track)).ok()?,
            None => None,
        };
        let sessions = ["youtube", "soundcloud", "bandcamp", "monochrome"].map(|provider| {
            let stamp = service.ctx.acquisition.playback_provider_stamp(provider);
            stamp.ok().map(|stamp| stamp.expected)
        });
        let found = serde_json::json!([
            verified.map(|v| [
                v["current"]["itemId"].clone(),
                v["current"]["stale"].clone()
            ]),
            track.as_ref().map(|t| &t.isrc),
        ]);
        let chosen = serde_json::json!([
            quality,
            store.playback_settings().ok()?,
            store.user_chosen_playback_source(&id).ok()?,
            track
                .as_ref()
                .and_then(|t| burrata_providers::album_fallback::playing_from(store, t)),
            store.ai_match_record(&id).ok()?["rejected"],
            sessions,
            track.map(|t| serde_json::json!([
                t.provider,
                t.provider_id,
                t.source_url,
                t.local_path,
                t.local_availability,
                t.asset_id,
                t.playback_range,
            ])),
        ]);
        Some([chosen, found].map(|part| format!("{:x}", Sha256::digest(part.to_string()))))
    })
    .await
    .ok()
    .flatten()
}

/// New online sign requests a guest may make per window; serving a signed link is not counted.
const GUEST_ONLINE_SIGNS_PER_WINDOW: usize = 60;
/// Directory lookups of stations a guest may cause per window.
const GUEST_STATION_LOOKUPS_PER_WINDOW: usize = 20;
const GUEST_ONLINE_WINDOW: Duration = Duration::from_secs(60);
/// Spotify lookups one guest can cause per window. Above what asking and signing allow together,
/// so it only ever stops repeated serving of songs no longer cached.
const GUEST_SPOTIFY_LOOKUPS_PER_WINDOW: usize = 2 * GUEST_ONLINE_SIGNS_PER_WINDOW + 1;

/// Count one Spotify song a guest asks the details of.
pub(crate) fn guest_spotify_ask(device_id: &str) -> bool {
    guest_online_turn(
        &format!("spotify-ask:{device_id}"),
        GUEST_ONLINE_SIGNS_PER_WINDOW,
    )
}

/// The public details of a Spotify song, as `get_remote_track` finds them, kept for a while.
async fn public_spotify_track(
    ctx: &burrata_service::ServiceCtx,
    device_id: &str,
    id: &str,
) -> Result<Track, Refused> {
    use burrata_providers::remote_playlists::GuestSpotifyLookupFailure;

    let (store, key) = (ctx.store.clone(), id.to_owned());
    let cached = tokio::task::spawn_blocking(move || store.guest_spotify_track(&key))
        .await
        .map_err(|_| Refused::TryAgain)?
        .map_err(|_| Refused::TryAgain)?;
    if let Some(track) = cached {
        return Ok(track);
    }
    if !guest_online_turn(
        &format!("spotify-lookup:{device_id}"),
        GUEST_SPOTIFY_LOOKUPS_PER_WINDOW,
    ) {
        return Err(Refused::Spotify(GuestSpotifyLookupFailure::GuestLimit));
    }
    let service = ctx
        .remote_playlists
        .clone()
        .ok_or(Refused::Spotify(GuestSpotifyLookupFailure::Unavailable))?;
    let item = id.strip_prefix("spotify:").ok_or(Refused::NotAllowed)?;
    let found = tokio::time::timeout(
        Duration::from_secs(10),
        service.get_public_spotify_track(item),
    )
    .await
    .map_err(|_| Refused::Spotify(GuestSpotifyLookupFailure::Timeout))?
    .map_err(|error| Refused::Spotify(GuestSpotifyLookupFailure::classify(&error)))?;
    let store = ctx.store.clone();
    tokio::task::spawn_blocking(move || store.cache_guest_spotify_track(&found))
        .await
        .map_err(|_| Refused::TryAgain)?
        .ok()
        .filter(|track| track.id == id)
        .ok_or(Refused::Spotify(GuestSpotifyLookupFailure::Unavailable))
}

/// A song no guest has looked up: looked up on the public internet by its id, whatever the host has.
async fn public_online_track(
    ctx: &burrata_service::ServiceCtx,
    device_id: &str,
    id: &str,
) -> Result<Track, Refused> {
    use burrata_providers::relisten::{playback, Relisten, PROVIDER};
    let (store, key) = (ctx.store.clone(), id.to_owned());
    let known = tokio::task::spawn_blocking(move || store.public_catalog_track(&key))
        .await
        .map_err(|_| Refused::NotAllowed)?
        .map_err(|_| Refused::NotAllowed)?;
    if let Some(track) = known {
        return Ok(track);
    }
    // A concert song is asked from the concert archive.
    let concert = id
        .split_once(':')
        .filter(|(provider, _)| *provider == PROVIDER)
        .map(|(_, item)| item);
    if concert.is_none() && !burrata_providers::discovery::public_id_lookup(id) {
        return Err(Refused::NotAllowed);
    }
    if !guest_online_turn(
        &format!("id-lookup:{device_id}"),
        GUEST_ONLINE_SIGNS_PER_WINDOW,
    ) {
        return Err(Refused::TryAgain);
    }
    let found = if let Some(item) = concert {
        let relisten = Relisten::shared().map_err(|_| Refused::NotAllowed)?;
        tokio::time::timeout(
            Duration::from_secs(10),
            playback::public_track(relisten, item),
        )
        .await
        .map_err(|_| Refused::TryAgain)?
        .ok_or(Refused::NotAllowed)?
    } else {
        tokio::time::timeout(
            Duration::from_secs(10),
            burrata_providers::discovery::public_track_by_id(id),
        )
        .await
        .map_err(|_| Refused::TryAgain)?
        .map_err(|_| Refused::TryAgain)?
        .ok_or(Refused::NotAllowed)?
    };
    let store = ctx.store.clone();
    tokio::task::spawn_blocking(move || store.cache_guest_lookup(&found))
        .await
        .map_err(|_| Refused::TryAgain)?
        .map_err(|_| Refused::TryAgain)
}

/// Rate-limit how many public online tracks one guest can have the host resolve and proxy.
fn guest_online_budget(device_id: &str, signing: bool) -> bool {
    !signing || guest_online_turn(device_id, GUEST_ONLINE_SIGNS_PER_WINDOW)
}

/// Count a song a guest asks to save, by the rule of `/v1/stream/sign`: an online one the host
/// has not shared. False: too many in this window.
pub(crate) async fn count_saved_song(
    ctx: &burrata_service::ServiceCtx,
    devices: &crate::tokens::TokenStore,
    device: Option<&crate::tokens::Device>,
    id: &str,
) -> bool {
    let Some(guest) = device.filter(|device| device.is_guest()) else {
        return true;
    };
    if !crate::guest_access::is_guest_online_song(id) {
        return true;
    }
    match devices.listening_guest_permissions(&guest.id) {
        // The older policy without switches: signing does not count these either.
        Some(None) => return true,
        Some(Some(perms)) if guest_has_shared_listing(ctx, &perms, id).await => return true,
        _ => {}
    }
    guest_online_budget(&guest.id, true)
}

/// Count one online song of a guest, unless `limit` were counted in this window already.
fn guest_online_turn(device_id: &str, limit: usize) -> bool {
    use std::collections::{HashMap, VecDeque};
    static SIGNS: std::sync::OnceLock<Mutex<HashMap<String, VecDeque<std::time::Instant>>>> =
        std::sync::OnceLock::new();
    let mut map = SIGNS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let now = std::time::Instant::now();
    if map.len() > 512 {
        map.retain(|_, times| {
            times
                .back()
                .is_some_and(|t| now.duration_since(*t) < GUEST_ONLINE_WINDOW)
        });
    }
    let times = map.entry(device_id.to_owned()).or_default();
    while times
        .front()
        .is_some_and(|t| now.duration_since(*t) >= GUEST_ONLINE_WINDOW)
    {
        times.pop_front();
    }
    if times.len() >= limit {
        return false;
    }
    times.push_back(now);
    true
}

/// Public search never confers playlist edit rights or access to local artwork.
pub(crate) struct StreamGrant {
    pub track: Option<Track>,
    pub public_only: bool,
}
impl StreamGrant {
    pub fn shared(self) -> Option<Track> {
        self.track.filter(|_| !self.public_only)
    }
}

/// Why a guest's stream is not authorized.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refused {
    NotAllowed,
    /// A lookup could not be made just now, which says nothing about the permission.
    TryAgain,
    Spotify(burrata_providers::remote_playlists::GuestSpotifyLookupFailure),
}

impl Refused {
    pub(crate) fn response(self) -> Response<Body> {
        use burrata_providers::remote_playlists::GuestSpotifyLookupFailure;
        match self {
            Self::NotAllowed => error(
                StatusCode::FORBIDDEN,
                "TOKEN_SCOPE_DENIED",
                "the host has not allowed guests to play or keep this track",
            ),
            Self::TryAgain => busy().response(),
            Self::Spotify(reason) => PlanError::new(
                if reason == GuestSpotifyLookupFailure::TrackUnavailable {
                    StatusCode::NOT_FOUND
                } else {
                    StatusCode::SERVICE_UNAVAILABLE
                },
                reason.code(),
                reason.message(),
            )
            .response(),
        }
    }
}

/// [`authorize_guest_stream`], plus the party rule: a song only guests queued is
/// served from its public source while the library is not shared, never from the
/// host's file. A song the host queued plays as before.
pub(crate) async fn authorize_stream(
    ctx: &burrata_service::ServiceCtx,
    devices: &crate::tokens::TokenStore,
    party: &crate::party::Party,
    device: Option<&crate::tokens::Device>,
    id: &str,
    download: bool,
    signing: bool,
) -> Result<StreamGrant, Refused> {
    if download {
        return authorize_guest_stream(ctx, devices, device, id, true, signing).await;
    }
    let starter = device.is_some_and(|d| {
        d.is_guest()
            && !d.is_party_guest()
            && party.starter_stream(d, id)
            && devices
                .guest_permissions(&d.id)
                .is_some_and(|p| p.can_start_party)
    });
    if starter && crate::party::party_shares(ctx, &crate::party::current_settings(ctx), id) {
        return Ok(StreamGrant {
            track: None,
            public_only: false,
        });
    }
    let Some(guest) =
        device.filter(|d| starter || (d.is_party_guest() && party.guest_only(ctx, id)))
    else {
        return authorize_guest_stream(ctx, devices, device, id, download, signing).await;
    };
    if !crate::guest_access::is_online_stream_id(id) || !guest_online_budget(&guest.id, signing) {
        return Err(Refused::NotAllowed);
    }
    let track = public_online_track(ctx, &guest.id, id).await?;
    Ok(StreamGrant {
        track: Some(track),
        public_only: true,
    })
}

pub(crate) fn download_allowed(
    devices: &crate::tokens::TokenStore,
    device: &crate::tokens::Device,
) -> bool {
    !device.is_party_guest()
        && (!device.is_guest()
            || match devices.listening_guest_permissions(&device.id) {
                Some(Some(permissions)) => permissions.save_to_device,
                Some(None) => true,
                None => false,
            })
}

pub(crate) async fn authorize_guest_stream(
    ctx: &burrata_service::ServiceCtx,
    devices: &crate::tokens::TokenStore,
    device: Option<&crate::tokens::Device>,
    id: &str,
    download: bool,
    signing: bool,
) -> Result<StreamGrant, Refused> {
    if download && device.is_some_and(|d| d.is_party_guest()) {
        return Err(Refused::NotAllowed);
    }
    let Some(device) = device.filter(|d| d.is_guest() && !d.is_party_guest()) else {
        return Ok(StreamGrant {
            track: None,
            public_only: false,
        });
    };
    let Some(perms) = devices
        .listening_guest_permissions(&device.id)
        .ok_or(Refused::NotAllowed)?
    else {
        return Ok(StreamGrant {
            track: None,
            public_only: false,
        });
    };
    // A station of the public directory is the same for every guest, whether the host saved it or not.
    if crate::guest_access::may_stream_station(&perms, id, download) {
        if let Some(shared) = id.strip_prefix("radio:shared:") {
            let rows = burrata_providers::radio::shared_stations(&ctx.store)
                .map_err(|_| Refused::NotAllowed)?;
            if !rows
                .iter()
                .any(|s| s.id.strip_prefix("shared:") == Some(shared))
            {
                return Err(Refused::NotAllowed);
            }
        }
        return guest_online_budget(&device.id, signing)
            .then(|| StreamGrant {
                track: Some(directory_station_track(id)),
                public_only: true,
            })
            .ok_or(Refused::NotAllowed);
    }
    if id.starts_with("radio:") {
        return Err(Refused::NotAllowed);
    }
    // Apply legacy playlist selections at sign time too. Signing must not
    // resolve an arbitrary private listing before serve-time authorization.
    let scope = explicit_scope(&perms);
    let spotify_online = crate::guest_access::may_stream_spotify(&perms, id, download);
    let (track, public_only) = match explicit_guest_stream_track(ctx, &scope, id, download).await {
        Ok(track) => (track, false),
        // Not a shared listing: a public online result still plays on the guest's own device.
        // So does a public Spotify song, by matching it to public audio.
        Err(())
            if crate::guest_access::may_stream_online(&perms, id, download) || spotify_online =>
        {
            if !guest_online_budget(&device.id, signing) {
                return Err(if spotify_online {
                    Refused::Spotify(
                        burrata_providers::remote_playlists::GuestSpotifyLookupFailure::GuestLimit,
                    )
                } else {
                    Refused::NotAllowed
                });
            }
            let track = if spotify_online {
                public_spotify_track(ctx, &device.id, id).await?
            } else {
                public_online_track(ctx, &device.id, id).await?
            };
            (track, true)
        }
        Err(()) => return Err(Refused::NotAllowed),
    };
    if devices.listening_guest_permissions(&device.id).flatten() != Some(perms) {
        return Err(Refused::NotAllowed);
    }
    Ok(StreamGrant {
        track: Some(track),
        public_only,
    })
}

/// A directory station as a guest's track: its ID and nothing of the host's.
fn directory_station_track(id: &str) -> Track {
    Track {
        id: id.to_owned(),
        provider: "radio".into(),
        provider_id: id.trim_start_matches("radio:").to_owned(),
        title: "Radio station".into(),
        artist: "Internet Radio".into(),
        ..Track::default()
    }
}

/// Which of the songs a guest's browser remembers (its history and likes) this guest may still hear,
/// each with the listing when the host has one to give. The ids are used for this answer and not
/// stored. None: not a listening guest. Only reads: nothing is resolved, fetched or counted.
pub(crate) async fn guest_record_visibility(
    ctx: &burrata_service::ServiceCtx,
    devices: &crate::tokens::TokenStore,
    device: &Device,
    ids: &[String],
) -> Option<Vec<(String, Option<Track>)>> {
    let perms = devices.listening_guest_permissions(&device.id).flatten()?;
    let scope = explicit_scope(&perms);
    let store = ctx.store.clone();
    let acquisition = ctx.acquisition.clone();
    let asked = ids.to_vec();
    let checked = perms.clone();
    // One job for all of them: hundreds of ids must not be hundreds of jobs.
    let visible = tokio::task::spawn_blocking(move || {
        asked
            .into_iter()
            .filter_map(|id| {
                let server = id.split_once(':').map_or("", |(provider, _)| provider);
                if checked.shares_media_server(server) {
                    // Only the current account's cached copy: the stored listing may carry the
                    // host's own edits or belong to another account, and the server is not asked.
                    let listing =
                        burrata_service::media_server::media_server_service(&acquisition, server)
                            .and_then(|service| service.cached_track(&id).ok().flatten());
                    return Some((id, listing));
                }
                if let Some(Ok(Some(track))) = scope
                    .library_access
                    .as_ref()
                    .map(|access| shared_store_listing(&store, access, &id))
                {
                    return (track.id == id).then_some((id, Some(track)));
                }
                // No listing for Spotify: a cached one would show what others have asked for.
                if crate::guest_access::may_stream_spotify(&checked, &id, false) {
                    return Some((id, None));
                }
                if crate::guest_access::may_stream_station(&checked, &id, false)
                    || crate::guest_access::may_stream_online(&checked, &id, false)
                {
                    let listing = store.public_catalog_track(&id).ok().flatten();
                    return Some((id, listing));
                }
                None
            })
            .collect()
    })
    .await
    .ok()?;
    (devices.listening_guest_permissions(&device.id).flatten()? == perms).then_some(visible)
}

/// The host's stored listing of a song in its shared library or a shared playlist.
fn shared_store_listing(
    store: &burrata_store::storage::Store,
    access: &crate::guest_access::GuestLibraryAccess,
    id: &str,
) -> Result<Option<Track>, String> {
    use crate::guest_access::Reach;

    if access.saved_library {
        if let Some(track) = store.get_library_track(id)? {
            return Ok(Some(track));
        }
    }
    let shared = match access.playlists.mode {
        Reach::None => false,
        Reach::Selected => {
            store.track_in_shared_playlists(id, Some(&access.playlists.playlists))?
        }
        Reach::All => store.track_in_shared_playlists(id, None)?,
    };
    if shared {
        store.get_track(id)
    } else {
        Ok(None)
    }
}

/// Whether the host shared this exact listing with the guest (never a public
/// online fallback). Resolves and fetches nothing.
pub(crate) async fn guest_has_shared_listing(
    ctx: &burrata_service::ServiceCtx,
    perms: &crate::guest_access::GuestPermissions,
    id: &str,
) -> bool {
    guest_shared_listing(ctx, perms, id).await.is_some()
}

/// The host's row for a listing shared with this guest.
pub(crate) async fn guest_shared_listing(
    ctx: &burrata_service::ServiceCtx,
    perms: &crate::guest_access::GuestPermissions,
    id: &str,
) -> Option<Track> {
    explicit_guest_stream_track(ctx, &explicit_scope(perms), id, false)
        .await
        .ok()
}

/// Recheck the live grant at dispatch, including tracks queued for later native playback.
/// Do not consume another online lookup or fetch the listing again.
pub(crate) fn install_guest_ai_gate(
    service: &Arc<DaemonService>,
    devices: &Arc<crate::tokens::TokenStore>,
) {
    let weak = Arc::downgrade(service);
    let devices = Arc::downgrade(devices);
    let _ = service.stream.guest_devices.set(devices.clone());
    service
        .ctx
        .store
        .set_guest_ai_gate(Arc::new(move |id, song, queued| {
            let service = weak.upgrade()?;
            if service.stream.lookups.is_closed()
                || service
                    .share_manager
                    .get()
                    .is_some_and(|manager| !manager.sharing_active())
            {
                return None;
            }
            let devices = devices.upgrade()?;
            let device = devices.lookup(id)?;
            let party = &service.party;
            let ctx = &service.ctx;
            let allowed = if device.is_party_guest() {
                party.ai_allowed(id) && party.stream_allowed(ctx, &device, song)
            } else {
                let p = devices.listening_guest_permissions(id)??;
                if !p.ai_matching {
                    return None;
                }
                if party.starter_stream(&device, song) {
                    p.can_start_party && party.ai_allowed(id)
                } else {
                    // Only party members may queue on the host.
                    if queued {
                        return None;
                    }
                    crate::guest_access::may_stream_online(&p, song, false)
                        || crate::guest_access::may_stream_spotify(&p, song, false)
                        || shared_store_listing(&ctx.store, p.library_access.as_ref()?, song)
                            .ok()?
                            .is_some()
                }
            };
            allowed.then(|| {
                devices
                    .guest_policy()
                    .and_then(|p| p.daily_ai_requests)
                    .unwrap_or(u32::MAX)
            })
        }));
}

/// Legacy playlist selections, expressed as explicit library access.
fn explicit_scope(
    perms: &crate::guest_access::GuestPermissions,
) -> crate::guest_access::GuestPermissions {
    let mut scope = perms.clone();
    if scope.library_access.is_none() {
        scope.library_access = Some(crate::guest_access::GuestLibraryAccess {
            saved_library: perms.shares_saved_library(),
            playlists: perms.library.clone(),
            ..Default::default()
        });
    }
    scope
}

/// Check explicit guest scopes before any stream planning, including on a
/// signed request. The playlist grant covers the exact occurrence listing.
pub(crate) async fn explicit_guest_stream_track(
    ctx: &burrata_service::ServiceCtx,
    perms: &crate::guest_access::GuestPermissions,
    id: &str,
    download: bool,
) -> Result<Track, ()> {
    let access = perms.library_access.as_ref().ok_or(())?;
    if download && !perms.save_to_device {
        return Err(());
    }
    let store = ctx.store.clone();
    let access = access.clone();
    let listing = id.to_owned();
    let track =
        tokio::task::spawn_blocking(move || shared_store_listing(&store, &access, &listing))
            .await
            .map_err(|_| ())?
            .map_err(|_| ())?;
    if let Some(track) = track {
        return (track.id == id).then_some(track).ok_or(());
    }

    let (provider, _) = id.split_once(':').ok_or(())?;
    if !perms.shares_media_server(provider) {
        return Err(());
    }
    let server =
        burrata_service::media_server::media_server_service(&ctx.acquisition, provider).ok_or(())?;
    // This resolver validates the canonical item ID and the currently
    // configured account. A stale Store listing alone is insufficient.
    tokio::time::timeout(Duration::from_secs(5), server.catalog_track(id))
        .await
        .map_err(|_| ())?
        .map_err(|_| ())?
        .filter(|track| track.id == id && track.provider == provider)
        .ok_or(())
}

/// A plan made while lower quality was allowed is not reused once "Skip lower
/// quality" applies: resolving again refuses lossy online sources and still
/// plays the owner's files, media servers and radio. The part before the first
/// `:` never holds anything of the ID, so no ID can name another one's plan.
fn plan_key(
    public_only: bool,
    id: &str,
    target: burrata_core::audio_quality::QualityTarget,
) -> String {
    let skip = target.fallback == burrata_core::audio_quality::QualityFallback::Skip
        && target.wants_lossless();
    format!("{public_only}{}:{id}", if skip { "-lossless" } else { "" })
}

/// The plan an earlier request made, if it still answers this one.
async fn kept_plan(
    service: &Arc<DaemonService>,
    key: &str,
    id: &str,
    entitled_track: Option<&Track>,
    public_only: bool,
    guest_listener: Option<&str>,
) -> Option<(Track, Plan)> {
    // A shared station can change address without changing its id.
    if id.starts_with("radio:shared:") {
        return None;
    }
    let hit = service.stream.cached_plan(key)?;
    // Ordinary matches also exclude uploads this listener marked as the wrong song.
    if hit.plan.candidate.is_some() && hit.guest_listener.as_deref() != guest_listener {
        return None;
    }
    let cached = &hit.track;
    let same = entitled_track.is_none_or(|track| {
        (!public_only || cached == track)
            && cached.id == track.id
            && cached.provider == track.provider
            && cached.provider_id == track.provider_id
            && cached.source_url == track.source_url
    });
    if !same {
        return None;
    }
    if hit.plan.from_album() && !public_only {
        // A refusal counts at once. A better source found meanwhile counts from the next play on
        // ([`forget_outdated`]): the rest of this one comes from where it began.
        let (store, track) = (service.ctx.store.clone(), hit.track.clone());
        let candidate = hit.plan.candidate.clone()?;
        let used = tokio::task::spawn_blocking(move || {
            burrata_providers::album_fallback::still_used(&store, &track, &candidate)
        });
        if !used.await.unwrap_or(false) {
            return None;
        }
        let choices = |stamp: &Option<Stamp>| stamp.as_ref().map(|stamp| stamp[0].clone());
        let current = hit.stamp.is_none()
            || choices(&hit.stamp) == choices(&source_stamp(service, id, public_only).await);
        return current.then_some((hit.track, hit.plan));
    }
    let current = hit.stamp.is_none() || hit.stamp == source_stamp(service, id, public_only).await;
    current.then_some((hit.track, hit.plan))
}

/// A play begins: what was found through the song's album gives way to a source verified since.
async fn forget_outdated(service: &Arc<DaemonService>, key: &str, id: &str, public_only: bool) {
    let Some(kept) = service.stream.cached_plan(key) else {
        return;
    };
    if kept.plan.from_album()
        && (kept.stamp.is_none() || kept.stamp != source_stamp(service, id, public_only).await)
    {
        service.stream.plans(key).remove(key);
    }
}

fn owner_directory_station(
    id: &str,
    public_only: bool,
    guest: bool,
    purpose: Purpose,
) -> Option<&str> {
    if public_only
        || guest
        || !matches!(purpose, Purpose::OwnerListens | Purpose::OwnerWithoutAsking)
    {
        return None;
    }
    crate::guest_access::directory_station(id)
}

async fn plan_for(
    service: &Arc<DaemonService>,
    id: &str,
    owner: bool,
    entitled_track: Option<Track>,
    public_only: bool,
    guest: bool,
    listener: &str,
    patient: bool,
    purpose: Purpose,
) -> Result<(Track, Plan), PlanError> {
    if public_only && entitled_track.is_none() {
        return Err(unavailable());
    }
    // Never satisfy an online guest request from an owner plan (which can
    // point to a saved file or an authenticated media server).
    let key = plan_key(
        public_only,
        id,
        burrata_core::audio_quality::current_target(),
    );
    let entitled = entitled_track.as_ref();
    let guest_listener = guest.then_some(listener);
    let owner_directory = owner_directory_station(id, public_only, guest, purpose);
    if let Some(hit) = kept_plan(service, &key, id, entitled, public_only, guest_listener).await {
        // What only plays is looked up again for a download. A verified source found then takes
        // its place, for listening too.
        let temporary_station = burrata_store::storage::is_temporary_station(&hit.0.provenance);
        if (!temporary_station || owner_directory.is_some())
            && (purpose != Purpose::Download || !hit.1.playback_only())
        {
            return Ok(hit);
        }
    }
    if let Some(station) = crate::guest_access::directory_station(id).filter(|_| public_only) {
        if service.stream.missing_stations().contains_key(station) {
            return Err(unavailable());
        }
        let turn = format!("station {listener}");
        if !guest_online_turn(&turn, GUEST_STATION_LOOKUPS_PER_WINDOW) {
            return Err(busy());
        }
    }
    // Both listeners (including embedded hosts with an externally managed
    // runtime) use these two workers only for cold stream planning. The
    // 32 MiB stack is the known-good debug size from the download reproducer.
    static PLANNER: std::sync::OnceLock<std::io::Result<tokio::runtime::Runtime>> =
        std::sync::OnceLock::new();
    // Async network waits yield, but synchronous resolver polls and blocking
    // jobs can still occupy both workers. Reserve a separate pool for guests.
    static GUEST_PLANNER: std::sync::OnceLock<std::io::Result<tokio::runtime::Runtime>> =
        std::sync::OnceLock::new();
    let pool = if guest { &GUEST_PLANNER } else { &PLANNER };
    let pool = pool
        .get_or_init(|| {
            let stack = 32 * 1024 * 1024;
            #[cfg(test)]
            let stack = std::env::var("BURRATA_TEST_PLANNER_STACK")
                .ok()
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(stack);
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .max_blocking_threads(16)
                .thread_name("stream-planner")
                .thread_stack_size(stack)
                .enable_all()
                .build()
        })
        .as_ref()
        .map_err(|_| unavailable())?;
    let before = source_stamp(service, id, public_only).await;
    let budget = exact_video(id).then_some(lookups::LOOKUP_BUDGET);
    let shared = budget.is_some().then(|| {
        // Everything the result depends on, and who may be told what about a failure.
        let entitled = serde_json::to_string(&entitled_track).unwrap_or_default();
        let parts =
            serde_json::json!([key, owner, guest, entitled, before, format!("{purpose:?}")]);
        format!("{:x}", Sha256::digest(parts.to_string()))
    });
    let lookup = {
        let (service, id) = (service.clone(), id.to_owned());
        let guest_listener = guest_listener.map(str::to_owned);
        let listener = listener.strip_prefix("device:").map(str::to_owned);
        let purpose = if guest && listener.is_none() && purpose != Purpose::Download {
            Purpose::Other
        } else {
            purpose
        };
        async move {
            let lookup = Box::pin(plan_uncached(
                &service,
                &id,
                owner,
                entitled_track,
                public_only,
                guest,
                listener.clone(),
                budget,
                purpose,
            ));
            let planned = match (guest, listener, purpose) {
                (true, Some(device), Purpose::GuestListens | Purpose::GuestWithoutAsking) => {
                    burrata_providers::playback_sources::ai_match::guest_stream(
                        device,
                        service.ctx.acquisition.clone(),
                        lookup,
                    )
                    .await?
                }
                _ => lookup.await?,
            };
            let stamp = if planned.1.address().is_some() {
                // A choice made while the song was looked up is not in the plan.
                source_stamp(&service, &id, public_only)
                    .await
                    .filter(|now| before.is_some_and(|before| before[0] == now[0]))
            } else {
                None
            };
            let (track, plan) = &planned;
            service
                .stream
                .remember_plan_for(&key, track, plan, stamp, guest_listener);
            Ok(planned)
        }
    };
    if let Some(shared) = shared {
        let wait = if patient {
            lookups::LOOKUP_BUDGET
        } else {
            lookups::LOOKUP_WAIT
        };
        let lookups = &service.stream.lookups;
        return lookups
            .find(&shared, id, listener, wait, pool, || lookup)
            .await
            .unwrap_or_else(|| Err(too_slow(None)));
    }
    let task = pool.spawn(lookup);
    // A dropped request must still cancel the resolver and its child processes.
    struct Cancel(tokio::task::AbortHandle);
    impl Drop for Cancel {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let _cancel = Cancel(task.abort_handle());
    task.await.map_err(|_| unavailable())?
}

/// A listing that is one YouTube video.
fn exact_video(id: &str) -> bool {
    id.strip_prefix("youtube:").is_some_and(|video| {
        let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
        video.len() == 11 && video.bytes().all(plain)
    })
}

/// How a request had its song looked up, to do it again when the address found is refused.
#[derive(Clone)]
struct Lookup {
    id: String,
    owner: bool,
    entitled_track: Option<Track>,
    public_only: bool,
    guest: bool,
    /// Whose request it is.
    listener: String,
    /// The request can stay open for as long as a lookup may take.
    patient: bool,
    purpose: Purpose,
    /// A copy for Apple's apps: the song's own AAC version instead of its Opus one.
    aac: bool,
}

impl Lookup {
    async fn plan(&self, service: &Arc<DaemonService>) -> Result<(Track, Plan), PlanError> {
        let (track, plan) = Box::pin(plan_for(
            service,
            &self.id,
            self.owner,
            self.entitled_track.clone(),
            self.public_only,
            self.guest,
            &self.listener,
            self.patient,
            self.purpose,
        ))
        .await?;
        Ok((track, if self.aac { plan.as_aac() } else { plan }))
    }

    fn key(&self) -> String {
        let target = burrata_core::audio_quality::current_target();
        plan_key(self.public_only, &self.id, target)
    }

    /// Let a reader of `plan` look the address up again when a later piece is refused.
    fn renewable(&self, service: &Arc<DaemonService>, mut plan: Plan) -> Plan {
        let found = plan.clone();
        if let Origin::Http(Remote::Web {
            radio: false,
            hls: false,
            renew,
            ..
        }) = &mut plan.origin
        {
            let (lookup, service) = (self.clone(), Arc::downgrade(service));
            *renew = Some(input::Renewal(Arc::new(move |refused| {
                let (lookup, service, found) = (lookup.clone(), service.clone(), found.clone());
                Box::pin(async move {
                    let (_, plan) = lookup
                        .again(&service.upgrade()?, &found, &refused)
                        .await
                        .ok()?;
                    // In the middle of a file only the very same kind of audio can go on.
                    let same = plan.source_tag() == found.source_tag()
                        && plan.direct == found.direct
                        && plan.range == found.range
                        && plan.analysis_source_id == found.analysis_source_id;
                    match plan.origin {
                        Origin::Http(remote) if same => Some(remote),
                        _ => None,
                    }
                })
            })));
        }
        plan
    }

    /// Look the song up again because its address `refused` did not work.
    async fn again(
        &self,
        service: &Arc<DaemonService>,
        plan: &Plan,
        refused: &str,
    ) -> Result<(Track, Plan), PlanError> {
        service.stream.forget_plan(&self.key(), refused);
        if let Some(candidate) = plan.candidate.clone().filter(|_| !self.public_only) {
            let service = service.clone();
            // The resolver keeps signed addresses of its own.
            let _ = tokio::task::spawn_blocking(move || {
                if let Ok(settings) = service.ctx.store.playback_settings() {
                    let resolver = &service.ctx.acquisition;
                    resolver.invalidate_preview_audio(&candidate, &settings);
                }
            })
            .await;
        }
        self.plan(service).await
    }
}

/// What the browser needs before it starts: whether seeking restarts the
/// stream, the duration and the content type. Resolving it also warms the plan
/// cache, so the stream request that follows starts without resolving again.
pub struct StreamProbe {
    pub(crate) beats: Option<web_beats::Song>,
    pub analysis_source_id: Option<String>,
    pub transcoded: bool,
    pub duration: Option<f64>,
    pub mime_type: &'static str,
    /// The upload that plays without being verified as the song, and who found it.
    pub unverified: Option<serde_json::Value>,
    /// Goes into the link, so that another source is not played under this one's name.
    pub source_tag: String,
}

pub(crate) async fn probe(
    service: &Arc<DaemonService>,
    id: &str,
    format: Option<&str>,
    owner: bool,
    entitled_track: Option<Track>,
    public_only: bool,
    guest: bool,
    listener: &str,
    purpose: Purpose,
) -> Result<StreamProbe, Response<Body>> {
    let Some(format) = parse_format(format) else {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "format must be auto, source, opus, aac, safari or safari-opus",
        ));
    };
    let target = burrata_core::audio_quality::current_target();
    forget_outdated(service, &plan_key(public_only, id, target), id, public_only).await;
    let (_, plan) = Box::pin(plan_for(
        service,
        id,
        owner,
        entitled_track,
        public_only,
        guest,
        listener,
        false,
        purpose,
    ))
    .await
    .map_err(PlanError::response)?;
    let format = format_for_plan(format, &plan);
    let direct = direct_for_format(plan.direct, format);
    // `converted`: the audio differs from the source. `transcoded`: it also
    // has no byte ranges.
    let (converted, transcoded, mime_type) = match (direct, format) {
        (Some(container), _) => (false, false, container.content_type()),
        (None, Format::Safari | Format::SafariOpus) => (true, false, "audio/mp4"),
        (None, Format::Aac) if is_station(&plan) => (true, true, LIVE_AAC),
        (None, Format::Aac) => (true, true, "audio/mp4"),
        (None, _) => (true, true, "audio/webm"),
    };
    Ok(StreamProbe {
        beats: web_beats::Song::from_plan(&plan, format),
        analysis_source_id: plan.analysis_id(guest, converted, mime_type),
        transcoded,
        duration: plan.duration,
        mime_type,
        unverified: plan.candidate.as_deref().and_then(unverified_facts),
        source_tag: plan.source_tag(),
    })
}

// A catalog request can play a server copy. The lease belongs to the resolving service.
fn lease_provider<'a>(requested: &'a str, quality: &'a serde_json::Value) -> &'a str {
    match quality["provider"].as_str() {
        Some(provider @ ("jellyfin" | "subsonic")) => provider,
        _ => requested,
    }
}

/// What a page needs to name an upload nobody verified, and to refuse it: the AI's choice or the
/// album's. No address of the audio.
fn unverified_facts(candidate: &burrata_core::models::Candidate) -> Option<serde_json::Value> {
    use burrata_providers::{album_fallback, playback_sources::ai_match, radio_song};
    let short = |text: &str| text.chars().take(300).collect::<String>();
    let mut origin = serde_json::json!({ radio_song::PLAYBACK_ONLY_KEY: true });
    let other_version = candidate
        .source_metadata
        .as_ref()
        .and_then(|metadata| burrata_core::other_version::guest_notice(&metadata["matching"]));
    if let Some(notice) = other_version {
        origin["matching"] = notice;
    } else if ai_match::is_ai_match(candidate) {
        origin["aiMatched"] = serde_json::json!(true);
    } else {
        let source = album_fallback::album_source(candidate)?;
        origin[album_fallback::METADATA] = source.clone();
    }
    Some(serde_json::json!({
        "id": short(&candidate.id),
        "provider": short(&candidate.provider),
        "title": short(&candidate.title),
        "uploader": candidate.uploader.as_deref().map(short),
        "url": short(&candidate.url),
        "sourceMetadata": origin,
    }))
}

/// A cold public plan has no reference to the owner's resolver inputs.
/// A fresh database and manager also isolate in-memory candidate, failure,
/// access and signed-URL caches. The bounded public plan cache is separate.
struct PublicResolver {
    acquisition: burrata_providers::acquisition::AcquisitionManager,
    store: Arc<burrata_store::storage::Store>,
    _dir: tempfile::TempDir,
}

impl PublicResolver {
    fn new(
        track: &Track,
        matching: Option<&burrata_store::storage::Store>,
    ) -> Result<Self, String> {
        use burrata_providers::connections::{ConnectionManager, MemoryCredentialStore};
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let store = Arc::new(burrata_store::storage::Store::open(
            &dir.path().join("catalog.sqlite"),
            crate::hooks::store_hooks(),
        )?);
        store.cache_missing_tracks(std::slice::from_ref(track))?;
        // Apply the same search rules and deadline without copying paths or account settings.
        if let Some(server) = matching {
            let host = server.playback_settings()?;
            if host.ai_matching.enabled {
                let mut settings = store.settings()?;
                settings.playback_startup_timeout_seconds = host.playback_startup_timeout_seconds;
                settings.matching_level = host.matching_level;
                settings.flexible_matching = host.flexible_matching;
                settings.preferred_streaming_source = host.preferred_streaming_source;
                settings.streaming_fallback_enabled = host.streaming_fallback_enabled;
                settings.streaming_fallback_sources = host.streaming_fallback_sources;
                settings.ai_matching = host.ai_matching;
                store.save_settings(&settings)?;
            }
        }
        let connections = Arc::new(ConnectionManager::with_keyring(
            store.clone(),
            MemoryCredentialStore::new(),
        ));
        let acquisition = burrata_providers::acquisition::AcquisitionManager::new_for_diagnostics(
            Arc::new(crate::hosts::PublicHost),
            store.clone(),
            connections,
        );
        Ok(Self {
            acquisition,
            store,
            _dir: dir,
        })
    }
}

static PUBLIC_SLOTS: Semaphore = Semaphore::const_new(4);

async fn listener_resolver(
    service: &Arc<DaemonService>,
    track: &Track,
    public_only: bool,
    guest: bool,
    listener: Option<String>,
    purpose: Purpose,
) -> Result<
    (
        Option<PublicResolver>,
        burrata_providers::acquisition::AcquisitionManager,
    ),
    PlanError,
> {
    let ctx = &service.ctx;
    let isolated = if public_only {
        let listing = track.clone();
        let matching = matches!(purpose, Purpose::GuestListens | Purpose::GuestWithoutAsking)
            .then(|| ctx.store.clone());
        Some(
            tokio::task::spawn_blocking(move || PublicResolver::new(&listing, matching.as_deref()))
                .await
                .map_err(|_| unavailable())?
                .map_err(|_| unavailable())?,
        )
    } else {
        None
    };
    // Keep private libraries and account operations outside the public resolver.
    let shared = guest.then(|| ctx.acquisition.without_host_accounts());
    let acquisition = match (&isolated, &shared) {
        (Some(public), _) => &public.acquisition,
        (None, Some(shared)) => shared,
        (None, None) => ctx.acquisition.as_ref(),
    };
    let catalog = listener
        .filter(|_| guest && matches!(purpose, Purpose::GuestListens | Purpose::GuestWithoutAsking))
        .and_then(|id| {
            let devices = service.stream.guest_devices.get()?.upgrade()?;
            let revision = devices.transfer_revision(&id)?;
            let grant = devices.listening_guest_permissions(&id)??;
            let spotify = (grant.spotify >= crate::guest_access::SpotifyAccess::Matching)
                .then(|| ctx.remote_playlists.clone())
                .flatten();
            Some(acquisition.with_guest_catalog(
                ctx.connections.clone(),
                spotify,
                grant.connected_services,
                Arc::new(move || devices.transfer_revision(&id) == Some(revision)),
            ))
        });
    let acquisition = catalog.unwrap_or_else(|| acquisition.clone());
    Ok((isolated, acquisition))
}

pub(crate) async fn guest_youtube_link(
    service: &Arc<DaemonService>,
    track: &Track,
    public_only: bool,
    device: String,
) -> Result<serde_json::Value, ()> {
    let _permit = if public_only {
        Some(PUBLIC_SLOTS.try_acquire().map_err(|_| ())?)
    } else {
        None
    };
    let purpose = Purpose::GuestListens;
    let (isolated, manager) = listener_resolver(
        service,
        track,
        public_only,
        true,
        Some(device.clone()),
        purpose,
    )
    .await
    .map_err(|_| ())?;
    let store = isolated
        .as_ref()
        .map_or(service.ctx.store.as_ref(), |public| public.store.as_ref());
    burrata_providers::playback_sources::ai_match::guest_stream(
        device,
        service.ctx.acquisition.clone(),
        burrata_providers::playback_sources::youtube_link::resolve(store, &manager, track, purpose),
    )
    .await
    .map_err(|_| ())
}

async fn plan_uncached(
    service: &Arc<DaemonService>,
    id: &str,
    owner: bool,
    entitled_track: Option<Track>,
    public_only: bool,
    guest: bool,
    listener: Option<String>,
    budget: Option<Duration>,
    purpose: Purpose,
) -> Result<(Track, Plan), PlanError> {
    let ctx = &service.ctx;
    let store = ctx.store.clone();
    let owned_id = id.to_owned();
    if let Some(station_id) = owner_directory_station(id, public_only, guest, purpose) {
        let store = store.clone();
        let saved_id = station_id.to_owned();
        let saved = tokio::task::spawn_blocking(move || {
            burrata_providers::radio::get_radio_stations_saved(&store)
                .map(|stations| stations.iter().any(|station| station.id == saved_id))
        })
        .await
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())?;
        if !saved {
            let station = service.stream.directory_station(station_id).await?;
            let settings = ctx.store.playback_settings().map_err(|_| unavailable())?;
            let ffmpeg = burrata_providers::tools::executable(&settings.ffmpeg_path, "ffmpeg");
            let mut track = burrata_service::support::radio_station_track(&station);
            track.provenance["temporaryRadio"] = true.into();
            let plan = directory_station_plan(&service.stream.policy, station, ffmpeg);
            return Ok((track, plan));
        }
    }
    // A radio station is not a catalog listing until a native play caches it;
    // a browser signs `radio:<id>` directly, so rebuild it from the saved
    // station list (the same track `play_radio_station` caches).
    let track = if let Some(track) = entitled_track {
        track
    } else {
        tokio::task::spawn_blocking(move || {
            if let Some(track) = store.get_track(&owned_id).map_err(|_| ())? {
                return Ok(Some(track));
            }
            let Some(station_id) = owned_id.strip_prefix("radio:") else {
                return Ok(None);
            };
            let stations =
                burrata_providers::radio::get_radio_stations_saved(&store).map_err(|_| ())?;
            Ok::<_, ()>(
                stations
                    .iter()
                    .find(|station| station.id == station_id)
                    .map(burrata_service::support::radio_station_track),
            )
        })
        .await
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())?
        .ok_or_else(|| PlanError::new(StatusCode::NOT_FOUND, "NOT_FOUND", "No such track"))?
    };
    let _permit = if public_only {
        Some(
            tokio::time::timeout(Duration::from_secs(10), PUBLIC_SLOTS.acquire())
                .await
                .map_err(|_| busy())?
                .map_err(|_| unavailable())?,
        )
    } else {
        None
    };
    if public_only
        && (crate::guest_access::directory_station(id).is_some() || id.starts_with("radio:shared:"))
    {
        let station = if let Some(station_id) = crate::guest_access::directory_station(id) {
            service.stream.directory_station(station_id).await?
        } else {
            burrata_providers::radio::shared_stations(&ctx.store)
                .map_err(|_| unavailable())?
                .into_iter()
                .find(|s| Some(s.id.as_str()) == id.strip_prefix("radio:"))
                .ok_or_else(unavailable)?
        };
        let settings = ctx.store.playback_settings().map_err(|_| unavailable())?;
        let ffmpeg = burrata_providers::tools::executable(&settings.ffmpeg_path, "ffmpeg");
        let plan = directory_station_plan(&service.stream.policy, station, ffmpeg);
        return Ok((track, plan));
    }
    let (isolated, manager) =
        listener_resolver(service, &track, public_only, guest, listener, purpose).await?;
    let resolver_store = isolated
        .as_ref()
        .map_or(ctx.store.as_ref(), |public| public.store.as_ref());
    let acquisition = &manager;
    #[cfg(test)]
    if public_only {
        if let Some(kept) = service.stream.cached_plan(&format!("fixture:{id}")) {
            let (expected, plan) = (kept.track, kept.plan);
            assert_eq!(track, expected);
            // Check the actual store chosen at the extraction boundary.
            assert_eq!(resolver_store.recording_id(id).unwrap(), id);
            assert_eq!(resolver_store.library_counts().unwrap().0, 0);
            assert!(resolver_store
                .user_chosen_playback_source(id)
                .unwrap()
                .is_none());
            assert!(resolver_store.verified_source_record(id).unwrap().is_none());
            assert!(resolver_store
                .get_track(id)
                .unwrap()
                .unwrap()
                .local_path
                .is_none());
            let delay = {
                let mut slow = service.stream.slow.lock().unwrap();
                slow.1 += 1;
                slow.0
            };
            tokio::time::sleep(delay).await;
            service.stream.slow.lock().unwrap().2 += 1;
            if plan.duration == Some(-1.0) {
                return Err(unavailable());
            }
            return Ok((track, plan));
        }
    }
    let mut track = track;
    if let Err(reason) = burrata_providers::chapter_hydration::hydrate_chapter_range(&mut track) {
        return Err(resolution_error(
            owner,
            playback_failure::classify(&reason).category,
            &[],
        ));
    }
    // Kept alive for the resolver; cancelled never (the request future is
    // dropped instead when the client disconnects).
    let (_cancel_tx, cancel) = tokio::sync::watch::channel(false);
    if std::env::var_os("BURRATA_ROUTE_LOG").is_some() {
        // Why the direct YouTube route can or cannot be used (no URLs, no secrets).
        eprintln!(
            "burrata-daemon: stream {id}: route provider={} direct_enabled={} daemon_trace={}",
            track.provider,
            burrata_providers::playback_sources::direct_youtube_enabled(),
            DIRECT_YOUTUBE_STREAMS.load(std::sync::atomic::Ordering::Relaxed)
        );
    }
    let attempts = Arc::new(Mutex::new(Vec::new()));
    let purpose = match purpose {
        Purpose::Download => Purpose::Download,
        Purpose::GuestListens | Purpose::GuestWithoutAsking if guest => purpose,
        _ if guest || public_only => Purpose::Other,
        purpose => purpose,
    };
    #[cfg(test)]
    service.stream.purposes.lock().unwrap().push(purpose);
    let evidence = Arc::new(Mutex::new(
        playback_failure::PlaybackStartupEvidence::default(),
    ));
    let mut archive_refused = false;
    let resolved = tokio::time::timeout(
        budget.unwrap_or(RESOLVE_TIMEOUT),
        burrata_providers::playback_sources::resolve_for_stream(
            resolver_store,
            acquisition,
            &track,
            cancel,
            (!public_only && DIRECT_YOUTUBE_STREAMS.load(std::sync::atomic::Ordering::Relaxed))
                .then(|| format!("daemon-stream:{id}")),
            attempts.clone(),
            evidence.clone(),
            public_only,
            purpose,
            // It ends by itself shortly before it is stopped, and then says why.
            budget.map(|budget| budget.saturating_sub(Duration::from_secs(3))),
        ),
    )
    .await
    .map_err(|_| FailureCategory::Timeout)
    .and_then(|result| {
        result.map_err(|reason| {
            archive_refused = purpose == Purpose::Download
                && reason == burrata_providers::relisten::playback::AUDIO_FORBIDDEN;
            playback_failure::classify(&reason).category
        })
    })
    .map_err(|reason| {
        if archive_refused {
            return PlanError::new(
                StatusCode::FORBIDDEN,
                "ARCHIVE_REFUSED",
                burrata_providers::relisten::playback::ARCHIVE_REFUSED,
            );
        }
        let attempts = attempts.lock().unwrap_or_else(|e| e.into_inner());
        let error = resolution_error(owner, reason, &attempts);
        if evidence.lock().is_ok_and(|e| e.ai_matching_unavailable) {
            error.with_matching_notice()
        } else {
            error
        }
    })?;
    let playback_only = resolved
        .candidate
        .as_ref()
        .is_some_and(burrata_providers::radio_song::is_playback_only);
    if purpose == Purpose::Download && playback_only {
        return Err(not_verified());
    }
    if public_only
        && (!resolved.source.is_http()
            || resolved.origin
                == burrata_providers::resolved_source::ResolvedSourceOrigin::MediaServer
            || resolved.quality["assetId"].is_string()
            || resolved.station.is_some())
    {
        return Err(unavailable());
    }
    if resolved.source.cenc.is_some() {
        return Err(PlanError::new(
            StatusCode::NOT_IMPLEMENTED,
            "UNSUPPORTED_SOURCE",
            "This source is encrypted and cannot be streamed to a remote client",
        ));
    }
    let source = &resolved.source;
    let hint = source.decoder_hint.as_ref();
    let quality_codec = resolved.quality["codec"].as_str().map(str::to_owned);
    let codec = hint.and_then(|hint| hint.codec.clone()).or(quality_codec);

    // Chapter excerpt: serve only the range unless the source already is a
    // saved excerpt file.
    let mut range = track
        .playback_range
        .as_ref()
        .map(|range| (range.start_time, range.end_time))
        // A song that plays from its part of a full-album video.
        .or_else(|| {
            burrata_providers::album_fallback::section_range(resolved.candidate.as_ref(), None)
                .map(|range| (range.start_time, range.end_time))
        });
    let asset_id = resolved.quality["assetId"].as_str().map(str::to_owned);
    let mut gain_db = None;
    let mut asset_resource = None;
    if let Some(asset_id) = asset_id.clone() {
        let store = ctx.store.clone();
        let asset = tokio::task::spawn_blocking(move || store.get_asset_by_id(&asset_id))
            .await
            .ok()
            .and_then(Result::ok)
            .flatten();
        if let Some(asset) = asset {
            if asset.track.playback_range.is_some() || asset.track.provenance["chapter"].is_object()
            {
                range = None;
            }
            if range.is_none() {
                gain_db = loudness_gain_db(&ctx.store, &asset);
                asset_resource = Some(
                    burrata_core::analysis_model::AnalysisResource::RegisteredAsset {
                        asset_id: asset.id,
                        recording_id: asset.recording_id,
                        file_hash: asset.hash,
                    },
                );
            }
        }
    }

    // A streamed (not locally stored) source: apply a stored passive
    // measurement or the provider's loudness hint, same policy as the engine.
    if !public_only
        && gain_db.is_none()
        && range.is_none()
        && asset_id.is_none()
        && resolved.station.is_none()
    {
        let store = ctx.store.clone();
        let lookup_track = track.clone();
        let candidate = resolved.candidate.clone();
        let quality = resolved.quality.clone();
        gain_db = tokio::task::spawn_blocking(move || {
            burrata_engine::stream_loudness::resolved_browser_gain_db(
                &store,
                &lookup_track,
                candidate.as_ref(),
                &quality,
            )
        })
        .await
        .ok()
        .flatten();
    }

    let (origin, direct) = if source.is_http() {
        // A concert tape comes without a content type; its codec names the file, which is
        // then passed on as it is and not converted.
        let tape = match codec.as_deref() {
            Some("flac") => Some("audio/flac"),
            Some("mp3") => Some("audio/mpeg"),
            _ => None,
        }
        .filter(|_| track.provider == "relisten");
        let mime = hint.and_then(|h| h.mime_type.as_deref()).or(tape);
        let direct = classify_hint(mime, codec.as_deref());
        let remote = if resolved.origin
            == burrata_providers::resolved_source::ResolvedSourceOrigin::MediaServer
        {
            let server = ctx
                .acquisition
                .playback_host()
                .media_server(
                    &ctx.acquisition,
                    lease_provider(&track.provider, &resolved.quality),
                )
                .ok_or_else(unavailable)?;
            Remote::Lease {
                server,
                input: source.input.clone(),
            }
        } else {
            // Only the saved station returned by the resolver supplies this
            // scoped grant. Track metadata and provider URLs never do.
            let station = resolved
                .station
                .as_ref()
                .filter(|s| s.stream_url == source.input);
            let policy = match station {
                Some(station) => station_policy(&service.stream.policy, station),
                None => service.stream.policy.clone().for_source(source.transport),
            };
            Remote::Web {
                url: source.input.clone(),
                headers: source.headers.clone(),
                policy,
                radio: station.is_some(),
                hls: hint
                    .and_then(|h| h.mime_type.as_deref())
                    .is_some_and(input::playlist_mime),
                renew: None,
            }
        };
        (Origin::Http(remote), direct)
    } else {
        let path = PathBuf::from(source.input.trim_start_matches("file://"));
        let head = read_head(&path).await.ok_or_else(unavailable)?;
        let direct = classify_head(&head, codec.as_deref());
        (Origin::File(path), direct)
    };
    let duration = match range {
        Some((start, end)) => Some(end - start),
        None => resolved.duration.or(track.duration_seconds),
    };
    let beats = if resolved.station.is_some() || range.is_some() || track.provider == "radio" {
        None
    } else if matches!(origin, Origin::File(_)) {
        asset_resource
    } else {
        use burrata_engine::observed_analysis::{resource_for_variant, server_identity};
        let server = server_identity(&resolved.quality);
        resource_for_variant(
            &track,
            server.as_ref().or(resolved.candidate.as_ref()),
            burrata_core::analysis_model::StreamAudioVariant::from_resolver_quality(
                &resolved.quality,
            )
            .as_ref(),
        )
    };
    Ok((
        track,
        Plan {
            beats,
            analysis_source_id: resolved.quality["analysisSourceId"]
                .as_str()
                .filter(|id| id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()))
                .map(str::to_owned),
            origin,
            ffmpeg: source.ffmpeg.clone(),
            direct: if range.is_some() { None } else { direct },
            range,
            duration,
            gain_db,
            aac: burrata_providers::acquisition::aac_version(&source.input)
                .map(|audio| Arc::new((audio.url, audio.headers))),
            candidate: resolved.candidate.map(Arc::new),
        },
    ))
}

/// How a guest hears a directory station: like a saved one, but from public addresses only. The
/// host saved nothing here, so no address on its network is trusted.
fn directory_station_plan(
    policy: &crate::net_policy::NetPolicy,
    station: burrata_core::radio_types::RadioStation,
    ffmpeg: PathBuf,
) -> Plan {
    Plan {
        beats: None,
        analysis_source_id: None,
        origin: Origin::Http(Remote::Web {
            url: station.stream_url,
            headers: Vec::new(),
            policy: if station.id.starts_with("shared:") {
                policy.clone().shared_station()
            } else {
                policy.clone().directory_station()
            },
            radio: true,
            hls: false,
            renew: None,
        }),
        ffmpeg,
        direct: None,
        range: None,
        duration: None,
        gain_db: None,
        candidate: None,
        aac: None,
    }
}

/// What a resolver-selected saved station may reach beyond public addresses.
/// The owner's own stations get their host (any port: an HLS origin beside the
/// Icecast port); a built-in station or a community-catalog (Radio Browser)
/// entry gets at most its exact origin, never the host's other ports.
fn station_policy(
    policy: &crate::net_policy::NetPolicy,
    station: &burrata_core::radio_types::RadioStation,
) -> crate::net_policy::NetPolicy {
    let builtin = burrata_providers::radio::get_radio_stations()
        .into_iter()
        .any(|s| s.id == station.id && s.stream_url == station.stream_url);
    // Trust derives from the server-validated id prefix, never the serialized flag.
    if station.id.starts_with("custom:") {
        policy.clone().for_station(&station.stream_url)
    } else if builtin {
        policy.clone()
    } else {
        policy.clone().for_catalog_station(&station.stream_url)
    }
}

async fn read_head(path: &FsPath) -> Option<Vec<u8>> {
    let mut file = tokio::fs::File::open(path).await.ok()?;
    let mut head = vec![0u8; 256];
    let mut filled = 0;
    while filled < head.len() {
        let read = file.read(&mut head[filled..]).await.ok()?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    head.truncate(filled);
    Some(head)
}

/// Track loudness gain towards the user's target, when a verified whole-file
/// measurement exists (works even when playback normalisation is off).
fn loudness_gain_db(
    store: &burrata_store::storage::Store,
    asset: &burrata_core::models::LocalAsset,
) -> Option<f64> {
    use burrata_engine::{
        loudness::{AudioRange, LoudnessResourceIdentity, NormalizationMode},
        loudness_manager::{
            cached_record, decide_for_measurements, load_settings, LoudnessStatusKind,
        },
    };
    let resource = LoudnessResourceIdentity::track(&asset.id, &asset.hash, AudioRange::WHOLE_FILE);
    let record = cached_record(store, &resource, None).ok().flatten()?;
    let mut settings = load_settings(store).unwrap_or_default();
    settings.mode = NormalizationMode::Track;
    let status = decide_for_measurements(&settings, Some(&record), None, None);
    (status.status == LoudnessStatusKind::Applied && status.applied_gain_db.is_finite())
        .then_some(status.applied_gain_db)
}

// --------------------------------------------------------------- the handler

async fn serve(
    state: StreamState,
    id: String,
    query: StreamQuery,
    method: Method,
    headers: HeaderMap,
    download: bool,
) -> Response<Body> {
    let caller = if query.sig.is_some() {
        let now = chrono::Utc::now().timestamp().max(0) as u64;
        match state.signer.verify(&id, &query, download, now) {
            Ok(caller) => caller,
            Err(SignedRefusal::Closed) => {
                return error(
                    StatusCode::FORBIDDEN,
                    "GUEST_SHARING_CLOSED",
                    "Guest sharing is closed",
                )
            }
            Err(SignedRefusal::Expired) => {
                return error(
                    StatusCode::FORBIDDEN,
                    "LINK_EXPIRED",
                    "this link has expired",
                )
            }
            Err(SignedRefusal::Invalid) => {
                return error(StatusCode::FORBIDDEN, "FORBIDDEN", "invalid link")
            }
        }
    } else {
        match (state.auth)(&headers) {
            Some(caller) => caller,
            None => {
                let token = match headers.get(header::AUTHORIZATION) {
                    Some(value) => value
                        .to_str()
                        .ok()
                        .and_then(|v| v.strip_prefix("Bearer "))
                        .map(str::to_owned),
                    None if crate::web::same_origin(&headers) => {
                        crate::web::session_cookie(&headers)
                    }
                    None => None,
                };
                if token.is_some_and(|t| state.signer.devices.closed_token(&t, false)) {
                    return error(
                        StatusCode::FORBIDDEN,
                        "GUEST_SHARING_CLOSED",
                        "Guest sharing is closed",
                    );
                }
                return error(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", "Unauthorized");
            }
        }
    };
    let signed = query.sig.is_some();
    serve_as(state, caller, signed, id, query, method, headers, download).await
}

/// [`serve`] for a caller already known: every check of the song itself.
#[allow(clippy::too_many_arguments)]
async fn serve_as(
    state: StreamState,
    caller: Caller,
    signed: bool,
    id: String,
    query: StreamQuery,
    method: Method,
    headers: HeaderMap,
    download: bool,
) -> Response<Body> {
    if caller.device.as_ref().is_some_and(|d| d.is_guest()) {
        crate::guest_activity::note();
    }
    // Signed links and ordinary sessions must both belong to a live guest.
    if let Some(device) = &caller.device {
        if device.is_party_guest() && !state.service.party.touch(&device.id) {
            return if signed {
                error(StatusCode::FORBIDDEN, "FORBIDDEN", "invalid link")
            } else {
                error(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", "Unauthorized")
            };
        }
    }
    // ZIP retrieval also goes through here, before per-track authorization.
    if download
        && caller
            .device
            .as_ref()
            .is_some_and(|d| !download_allowed(&state.signer.devices, d))
    {
        return error(
            StatusCode::FORBIDDEN,
            "TOKEN_SCOPE_DENIED",
            "The host has not allowed guest downloads.",
        );
    }
    // A party guest streams queued tracks only (any track while the host
    // shares the library), whether by session or by signed link.
    if caller.device.as_ref().is_some_and(|device| {
        device.is_party_guest()
            && !state
                .service
                .party
                .stream_allowed(&state.service.ctx, device, &id)
    }) {
        return error(
            StatusCode::FORBIDDEN,
            "TOKEN_SCOPE_DENIED",
            "party guests can stream tracks in the party queue only",
        );
    }
    let device = caller.device.clone();
    let devices = state.signer.devices.clone();
    let revision = device
        .as_ref()
        .and_then(|d| devices.transfer_revision(&d.id));
    let prepare = Box::pin(serve_authorized(
        state, caller, id, query, method, headers, download,
    ));
    let Some(device) = device else {
        return prepare.await;
    };
    let denied = || {
        error(
            StatusCode::FORBIDDEN,
            "TOKEN_SCOPE_DENIED",
            "Guest permissions changed",
        )
    };
    let Some(revision) = revision else {
        return denied();
    };
    let response = tokio::select! {
        biased;
        _=devices.wait_transfer_change(&device.id,revision)=>return denied(),
        response=prepare=>response,
    };
    if devices.transfer_revision(&device.id) != Some(revision) {
        return denied();
    }
    end_on_revoke(response, devices, device.id, revision)
}

/// Ends the body of an in-flight response with an error the moment the
/// device is revoked (or expires), so the connection is dropped mid-stream
/// instead of finishing the track. Dropping the stream stops ffmpeg too.
fn end_on_revoke(
    response: Response<Body>,
    devices: Arc<crate::tokens::TokenStore>,
    device_id: String,
    revision: u64,
) -> Response<Body> {
    if !response.status().is_success() {
        return response;
    }
    let (parts, body) = response.into_parts();
    let watcher: Pin<Box<dyn std::future::Future<Output = ()> + Send>> =
        Box::pin(async move { devices.wait_transfer_change(&device_id, revision).await });
    let stream = futures_util::stream::unfold(
        (body.into_data_stream(), Some(watcher)),
        |(mut data, mut watcher)| async move {
            let revoked = watcher.as_mut()?;
            tokio::select! {
                biased;
                _ = revoked => Some((
                    Err(std::io::Error::new(
                        std::io::ErrorKind::ConnectionAborted,
                        "device revoked",
                    )),
                    (data, None),
                )),
                chunk = data.next() => {
                    let chunk = chunk?;
                    Some((chunk.map_err(std::io::Error::other), (data, watcher)))
                }
            }
        },
    );
    Response::from_parts(parts, Body::from_stream(stream))
}

async fn serve_authorized(
    state: StreamState,
    caller: Caller,
    id: String,
    query: StreamQuery,
    method: Method,
    headers: HeaderMap,
    download: bool,
) -> Response<Body> {
    let service = state.service;
    if caller.device.as_ref().is_some_and(|d| d.is_guest()) {
        let target = state
            .signer
            .devices
            .guest_policy()
            .and_then(|p| p.guest_conversions)
            .unwrap_or(GUEST_TRANSCODES);
        service
            .stream
            .resize_guest_pool(target.clamp(1, conversion_max()));
    }
    if let Err(wait) = service.stream.admit(&caller.key) {
        let mut response = error(
            StatusCode::TOO_MANY_REQUESTS,
            "RATE_LIMITED",
            "Too many streaming requests; slow down",
        );
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from(wait));
        return response;
    }
    if let Some(zip) = id.strip_prefix(zip::ID_PREFIX).filter(|_| download) {
        return service
            .stream
            .zips
            .send(zip, &caller, &state.signer.devices, &method, &headers)
            .await;
    }
    let Some(format) = parse_format(query.format.as_deref()) else {
        return error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "format must be auto, source, opus, aac, safari or safari-opus",
        );
    };
    let start = match query.start.as_deref() {
        None | Some("") => 0.0,
        Some(text) => match text.parse::<f64>() {
            Ok(value) if value.is_finite() && (0.0..=86_400.0).contains(&value) => value,
            _ => {
                return error(
                    StatusCode::BAD_REQUEST,
                    "INVALID_ARGUMENT",
                    "start must be seconds between 0 and 86400",
                )
            }
        },
    };
    let entitled_track = match authorize_stream(
        &service.ctx,
        &state.signer.devices,
        &service.party,
        caller.device.as_ref(),
        &id,
        download,
        false,
    )
    .await
    {
        Ok(track) => track,
        Err(refusal) => return refusal.response(),
    };
    let StreamGrant {
        track: entitled_track,
        public_only,
    } = entitled_track;
    let mut lookup = Lookup {
        id: id.clone(),
        owner: caller.owner_diagnostics,
        entitled_track,
        public_only,
        guest: caller.device.as_ref().is_some_and(Device::is_guest),
        listener: caller.key.clone(),
        patient: download && (query.preparing() || query.zip),
        purpose: match download {
            true => Purpose::Download,
            false if caller.device.as_ref().is_some_and(Device::is_guest) => {
                if query.sig.is_some() {
                    Purpose::GuestWithoutAsking
                } else {
                    Purpose::GuestListens
                }
            }
            false => Purpose::of_listener(
                caller.owner_diagnostics || caller.device.as_ref().is_some_and(owner_diagnostics),
                caller.owner_diagnostics,
            ),
        },
        aac: download && format.ranged(),
    };
    let (mut track, mut plan) = match lookup.plan(&service).await {
        Ok(planned) => planned,
        Err(refusal) => return refusal.response(),
    };
    let preparing = download && query.preparing();
    if let Some(device) = caller.device.as_ref().filter(|_| !preparing) {
        service.remote_audit.record(
            device,
            if download {
                "stream_download"
            } else {
                "stream"
            },
            false,
            "OK",
            false,
        );
    }
    let request = Request {
        service: &service,
        caller: &caller,
        id: &id,
        public_only,
        format,
        start,
        tags: match query.tags.as_deref() {
            Some("1") | Some("true") => Some(true),
            Some("0") | Some("false") => Some(false),
            _ => None,
        },
        headers: &headers,
        head_only: method == Method::HEAD,
        download,
        preparing,
        zip: query.zip,
        source: query.src.as_deref(),
    };
    let began = Instant::now();
    let renewable = lookup.renewable(&service, plan.clone());
    let mut response = Box::pin(respond(&request, track.clone(), renewable)).await;
    // An address that expired, or a site that failed once: look the song up again and try once
    // more, a download from the ordinary version then. Not after a conversion that ran into its
    // time limit.
    if response.status() == StatusCode::BAD_GATEWAY
        && began.elapsed() < service.stream.download_timeout / 2
    {
        if let Some(refused) = plan.address().map(str::to_owned) {
            lookup.aac = false;
            if let Ok(again) = lookup.again(&service, &plan, &refused).await {
                (track, plan) = again;
                let renewable = lookup.renewable(&service, plan.clone());
                response = Box::pin(respond(&request, track, renewable)).await;
                if preparing && response.status().is_success() {
                    // The link that follows must not start with the version that failed.
                    service.stream.without_aac(&lookup.key());
                }
            }
        }
    }
    if preparing && response.status().is_success() {
        // The conversion may have outlasted the plan, and the link follows at once.
        service.stream.extend_plan(&lookup.key());
    }
    let capture =
        (!download && !request.head_only && start == 0. && matches!(plan.origin, Origin::Http(_)))
            .then(|| web_beats::Song::from_plan(&plan, format_for_plan(format, &plan)))
            .flatten();
    if let Some(song) = capture {
        let device = caller
            .device
            .as_ref()
            .map_or(LOOPBACK_DEVICE, |d| d.id.as_str());
        return service.stream.beats.capture(device, &song, response);
    }
    response
}

/// One authorized request for audio.
struct Request<'a> {
    service: &'a Arc<DaemonService>,
    caller: &'a Caller,
    id: &'a str,
    public_only: bool,
    format: Format,
    start: f64,
    tags: Option<bool>,
    headers: &'a HeaderMap,
    head_only: bool,
    download: bool,
    preparing: bool,
    /// The song goes into a zip file.
    zip: bool,
    /// What the page was told about the source.
    source: Option<&'a str>,
}

async fn respond(request: &Request<'_>, track: Track, plan: Plan) -> Response<Body> {
    let &Request {
        service,
        caller,
        id,
        public_only,
        format,
        start,
        tags,
        headers,
        head_only,
        download,
        preparing,
        zip,
        source,
    } = request;
    if zip && is_station(&plan) {
        return conversion_failure(converted::Failure::Live);
    }
    // Checked where the file is made as well, whatever way the plan came.
    if download && plan.playback_only() {
        return not_verified().response();
    }
    // The page would go on naming the source it asked for: it gets a new link instead.
    if !download && source.is_some_and(|told| told != plan.source_tag()) {
        return PlanError::new(
            StatusCode::CONFLICT,
            "SOURCE_CHANGED",
            "This track plays from another source now; ask for a new link",
        )
        .response();
    }
    // A guest's copy is not named or tagged with an address the host imported.
    let mut track = track;
    if caller.device.as_ref().is_some_and(Device::is_guest) {
        if let Some(host) = burrata_service::tracks::bare_url_host(&track.title) {
            track.title = host;
        }
    }
    // Pass-through when the source already plays in browsers and the client
    // did not ask for the other codec family.
    let format = match format_for_plan(format, &plan) {
        // Apple's own apps cannot open Opus: a saved copy never is.
        Format::SafariOpus if download => Format::Safari,
        other => other,
    };
    let direct = direct_for_format(plan.direct, format);
    let mut meta = Meta {
        duration: plan.duration,
        // A guest hears no loudness the host measured for its own copy of a server's song.
        // Decided here, per request: the plan is cached for every caller.
        gain_db: plan.gain_db.filter(|_| {
            !(caller.device.as_ref().is_some_and(|d| d.is_guest())
                && matches!(track.provider.as_str(), "jellyfin" | "subsonic"))
        }),
        start: 0.0,
        filename: None,
    };
    if download {
        meta.filename = Some((track.artist.clone(), track.title.clone()));
    }
    // Remux public guest downloads into the existing bounded temporary file.
    let wants_tags = tags.unwrap_or_else(|| {
        caller.device.as_ref().is_some_and(|d| d.is_guest())
            && crate::guest_access::is_guest_online_song(&id)
            && matches!(plan.origin, Origin::Http(_))
    });
    // A source that ignores `Range` cannot be passed through to Safari.
    let passthrough = match direct {
        Some(container) if !(download && wants_tags) => {
            let response = Box::pin(serve_direct(
                &plan,
                container,
                headers,
                head_only,
                meta.clone(),
            ))
            .await;
            let ignored_range = format.ranged()
                && !head_only
                && headers.contains_key(header::RANGE)
                && !headers.contains_key(header::IF_RANGE)
                && response.status() == StatusCode::OK;
            (!ignored_range).then_some((container, response))
        }
        _ => None,
    };
    match passthrough {
        Some((container, mut response)) => {
            if head_only && !download && response.status().is_success() {
                if let Some(value) = plan
                    .analysis_id(
                        caller.device.as_ref().is_some_and(Device::is_guest),
                        false,
                        container.content_type(),
                    )
                    .and_then(|id| id.parse().ok())
                {
                    response
                        .headers_mut()
                        .insert("x-burrata-analysis-id", value);
                }
            }
            response
        }
        None => {
            let guest = caller.device.as_ref().filter(|d| d.is_guest());
            let guest = guest.map(|d| d.id.clone());
            let ranged = format.ranged() && !download;
            let target = match (format, direct) {
                (Format::Aac, _) | (Format::Safari | Format::SafariOpus, None) => Target::Aac,
                (_, Some(container)) => container.family().unwrap_or(Target::Opus),
                _ => Target::Opus,
            };
            meta.start = start;
            if !ranged && !download {
                return Box::pin(transcode(
                    &service.stream,
                    plan,
                    target,
                    head_only,
                    meta,
                    guest.as_deref(),
                ))
                .await;
            }
            let analysis = plan.analysis_id(guest.is_some(), true, "audio/mp4");
            let save = download.then(|| converted::Save {
                preparing,
                zip,
                ..save_job(&track, target, direct, tags)
            });
            let job = converted::Job { plan, start, save };
            let mut response = Box::pin(serve_converted(
                service,
                id,
                public_only,
                &job,
                headers,
                head_only,
                meta,
                guest,
            ))
            .await;
            if head_only && ranged && response.status().is_success() {
                if let Some(value) = analysis.and_then(|id| id.parse().ok()) {
                    response
                        .headers_mut()
                        .insert("x-burrata-analysis-id", value);
                }
            }
            response
        }
    }
}

/// A converted live station: plain AAC frames (ADTS). iPhone Safari plays an endless one without
/// byte ranges, but refuses fragmented MP4 without them (measured on iOS 27.2).
const LIVE_AAC: &str = "audio/aac";

fn is_station(plan: &Plan) -> bool {
    matches!(plan.origin, Origin::Http(Remote::Web { radio: true, .. }))
}

/// A live station has no end to convert to a file: `safari` means `aac` there.
fn format_for_plan(format: Format, plan: &Plan) -> Format {
    match format {
        Format::Safari | Format::SafariOpus if is_station(plan) => Format::Aac,
        other => other,
    }
}

/// The pass-through container to serve for the requested `format`: `auto` and
/// `source` keep any browser-playable source; `opus` and `aac` keep only a
/// source already in that codec family (an AAC source with `format=aac` is
/// streamed as is, with byte ranges and without a `start` offset); `safari`
/// keeps what Safari decodes by itself; anything else is transcoded.
fn direct_for_format(direct: Option<Container>, format: Format) -> Option<Container> {
    direct.filter(|container| match format {
        Format::Auto | Format::Source | Format::SafariOpus => true,
        Format::Opus => container.family() == Some(Target::Opus),
        Format::Aac => container.family() == Some(Target::Aac),
        Format::Safari => matches!(
            container,
            Container::Mp3 | Container::Flac | Container::Mp4Aac
        ),
    })
}

#[derive(Clone)]
struct Meta {
    duration: Option<f64>,
    gain_db: Option<f64>,
    start: f64,
    /// `(artist, title)` of a download.
    filename: Option<(String, String)>,
}

fn apply_meta(
    mut builder: axum::http::response::Builder,
    meta: &Meta,
    extension: &str,
) -> axum::http::response::Builder {
    if let Some(duration) = meta.duration.filter(|d| d.is_finite() && *d > 0.0) {
        let remaining = (duration - meta.start).max(0.0);
        builder = builder.header("x-burrata-duration", format!("{remaining:.3}"));
    }
    builder = builder.header("x-burrata-start", format!("{:.3}", meta.start));
    if let Some(gain) = meta.gain_db {
        builder = builder.header("x-burrata-gain-db", format!("{gain:.2}"));
    }
    if let Some((artist, title)) = &meta.filename {
        builder = builder
            .header(
                header::CONTENT_DISPOSITION,
                content_disposition(artist, title, extension),
            )
            .extension(zip::SavedAs {
                artist: artist.clone(),
                title: title.clone(),
                extension: extension.to_owned(),
            });
    }
    builder
}

// ------------------------------------------------------------- pass-through

async fn serve_direct(
    plan: &Plan,
    container: Container,
    headers: &HeaderMap,
    head_only: bool,
    meta: Meta,
) -> Response<Body> {
    let range = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .filter(|_| !headers.contains_key(header::IF_RANGE));
    match &plan.origin {
        Origin::File(path) => {
            serve_file(
                path,
                container.content_type(),
                container.extension(),
                range,
                head_only,
                meta,
                None,
                true,
            )
            .await
        }
        Origin::Http(remote) => {
            let save = meta.filename.is_some();
            let upstream =
                match tokio::time::timeout(FIRST_BYTE_TIMEOUT, remote.direct(range, save)).await {
                    Ok(Ok(input::Direct::Whole(response))) => response,
                    Ok(Ok(input::Direct::Pieces(span))) => {
                        let mut builder = base_headers(Response::builder())
                            .status(span.status())
                            .header(header::CONTENT_TYPE, container.content_type())
                            .header(header::ACCEPT_RANGES, "bytes")
                            .header(header::CONTENT_LENGTH, span.length());
                        if let Some(range) = span.content_range() {
                            builder = builder.header(header::CONTENT_RANGE, range);
                        }
                        builder = apply_meta(builder, &meta, container.extension());
                        let body = if head_only {
                            Body::empty()
                        } else {
                            Body::from_stream(span.stream())
                        };
                        return builder.body(body).expect("proxy response");
                    }
                    _ => return bad_gateway(),
                };
            let status = upstream.status().as_u16();
            if !(status == 200 || status == 206 || status == 416) {
                return bad_gateway();
            }
            let mut builder = base_headers(Response::builder())
                .status(status)
                .header(header::CONTENT_TYPE, container.content_type())
                .header(header::ACCEPT_RANGES, "bytes");
            for name in [header::CONTENT_LENGTH, header::CONTENT_RANGE] {
                if let Some(value) = upstream.headers().get(&name) {
                    builder = builder.header(name, value.clone());
                }
            }
            builder = apply_meta(builder, &meta, container.extension());
            let body = if head_only {
                Body::empty()
            } else {
                Body::from_stream(upstream.bytes_stream())
            };
            builder.body(body).expect("proxy response")
        }
    }
}

fn bad_gateway() -> Response<Body> {
    error(
        StatusCode::BAD_GATEWAY,
        "SOURCE_FAILED",
        "The audio source could not be read",
    )
}

/// One parsed `Range` header: `None` means serve the whole file.
#[derive(Debug, PartialEq, Eq)]
enum ByteRange {
    Whole,
    Part(u64, u64),
    Unsatisfiable,
}

fn parse_range(header: Option<&str>, len: u64) -> ByteRange {
    let Some(spec) = header.and_then(|h| h.trim().strip_prefix("bytes=")) else {
        return ByteRange::Whole;
    };
    if spec.contains(',') {
        return ByteRange::Whole;
    }
    let Some((from, to)) = spec.split_once('-') else {
        return ByteRange::Whole;
    };
    let (from, to) = (from.trim(), to.trim());
    let range = if from.is_empty() {
        let Ok(suffix) = to.parse::<u64>() else {
            return ByteRange::Whole;
        };
        if suffix == 0 || len == 0 {
            return ByteRange::Unsatisfiable;
        }
        (len.saturating_sub(suffix), len - 1)
    } else {
        let Ok(first) = from.parse::<u64>() else {
            return ByteRange::Whole;
        };
        let last = if to.is_empty() {
            len.saturating_sub(1)
        } else {
            match to.parse::<u64>() {
                Ok(last) => last.min(len.saturating_sub(1)),
                Err(_) => return ByteRange::Whole,
            }
        };
        if first >= len || last < first {
            return ByteRange::Unsatisfiable;
        }
        (first, last)
    };
    ByteRange::Part(range.0, range.1)
}

/// Keeps a temp file alive for as long as the response body.
struct Guarded<S> {
    inner: S,
    _guard: Option<FileGuard>,
}

/// Whatever must live as long as the file is being sent.
type FileGuard = Arc<dyn std::any::Any + Send + Sync>;

/// A converter slot, from the host's pool or the guests'.
struct Slot {
    _slot: Option<OwnedSemaphorePermit>,
    capacity: Option<Arc<Mutex<Capacity>>>,
    _each: Option<OwnedSemaphorePermit>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Some(capacity) = &self.capacity {
            let mut size = capacity.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(slot) = self._slot.take() {
                if size.current > size.target {
                    size.current -= 1;
                    slot.forget();
                }
            }
        }
    }
}

impl<S: Stream + Unpin> Stream for Guarded<S> {
    type Item = S::Item;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.inner).poll_next(cx)
    }
}

async fn serve_file(
    path: &FsPath,
    content_type: &str,
    extension: &str,
    range: Option<&str>,
    head_only: bool,
    meta: Meta,
    guard: Option<FileGuard>,
    ranges: bool,
) -> Response<Body> {
    let range = range.filter(|_| ranges);
    let Ok(mut file) = tokio::fs::File::open(path).await else {
        return error(
            StatusCode::NOT_FOUND,
            "SOURCE_UNAVAILABLE",
            "The audio file is missing",
        );
    };
    let Ok(len) = file.metadata().await.map(|m| m.len()) else {
        return bad_gateway();
    };
    let (status, first, count, content_range) = match parse_range(range, len) {
        ByteRange::Whole => (StatusCode::OK, 0, len, None),
        ByteRange::Part(first, last) => (
            StatusCode::PARTIAL_CONTENT,
            first,
            last - first + 1,
            Some(format!("bytes {first}-{last}/{len}")),
        ),
        ByteRange::Unsatisfiable => {
            return base_headers(Response::builder())
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{len}"))
                .body(Body::empty())
                .expect("416");
        }
    };
    let mut builder = base_headers(Response::builder())
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::ACCEPT_RANGES, if ranges { "bytes" } else { "none" })
        .header(header::CONTENT_LENGTH, count);
    if let Some(content_range) = content_range {
        builder = builder.header(header::CONTENT_RANGE, content_range);
    }
    builder = apply_meta(builder, &meta, extension);
    if head_only {
        return builder.body(Body::empty()).expect("head response");
    }
    if first > 0 && file.seek(std::io::SeekFrom::Start(first)).await.is_err() {
        return bad_gateway();
    }
    let reader = ReaderStream::with_capacity(file.take(count), CHUNK);
    builder
        .body(Body::from_stream(Guarded {
            inner: reader,
            _guard: guard,
        }))
        .expect("file response")
}

// ---------------------------------------------------------- converted, ranged

/// Serve a source Safari cannot use as it is, or a download that has to be made, from one
/// shared converted file.
#[allow(clippy::too_many_arguments)]
async fn serve_converted(
    service: &Arc<DaemonService>,
    id: &str,
    public_only: bool,
    job: &converted::Job,
    headers: &HeaderMap,
    head_only: bool,
    meta: Meta,
    guest: Option<String>,
) -> Response<Body> {
    if job.save.as_ref().is_some_and(|save| save.zip) {
        // It is copied into the zip at once and never asked for again.
        return match Box::pin(converted::convert(&service.stream, job, guest.as_deref())).await {
            Ok(file) => send_converted(job, Arc::new(file), headers, head_only, meta).await,
            Err(failure) => conversion_failure(failure),
        };
    }
    let cache = &service.stream.converted;
    let key = converted::key(id, public_only, job).await;
    let file = if head_only {
        // A probe starts no conversion, so it can only tell a known length.
        match cache.ready(&key) {
            Some(file) => file,
            None => return converted_head(job, &meta),
        }
    } else {
        match cache.get(service, key, job, guest).await {
            Ok(file) => file,
            Err(failure) => return conversion_failure(failure),
        }
    };
    send_converted(job, file, headers, head_only, meta).await
}

/// What a converted file is served as: content type, extension, byte ranges. A download is made
/// again once its file is gone, and two conversions are not the same bytes: no ranges.
fn converted_form(job: &converted::Job) -> (&'static str, &'static str, bool) {
    match &job.save {
        None => ("audio/mp4", "mp4", true),
        Some(save) => {
            let content_type = match (save.copy, save.target) {
                (Some(container), _) => container.content_type(),
                (None, Target::Opus) => "audio/ogg",
                (None, Target::Aac) => "audio/mp4",
            };
            (content_type, save.extension, false)
        }
    }
}

fn converted_head(job: &converted::Job, meta: &Meta) -> Response<Body> {
    let (content_type, extension, ranges) = converted_form(job);
    let builder = base_headers(Response::builder())
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::ACCEPT_RANGES, if ranges { "bytes" } else { "none" });
    apply_meta(builder, meta, extension)
        .body(Body::empty())
        .expect("head")
}

async fn send_converted(
    job: &converted::Job,
    file: Arc<converted::Converted>,
    headers: &HeaderMap,
    head_only: bool,
    mut meta: Meta,
) -> Response<Body> {
    let (content_type, extension, ranges) = converted_form(job);
    if job.save.is_some() {
        // The offset and duration describe the whole file.
        meta.start = 0.0;
    }
    let range = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .filter(|_| !headers.contains_key(header::IF_RANGE));
    let path = file.path.to_path_buf();
    serve_file(
        &path,
        content_type,
        extension,
        range,
        head_only,
        meta,
        Some(file),
        ranges,
    )
    .await
}

/// The file a listener keeps: `direct` is copied with new tags, anything else converted.
fn save_job(
    track: &Track,
    target: Target,
    direct: Option<Container>,
    tags: Option<bool>,
) -> converted::Save {
    let mut metadata = Vec::new();
    if tags.unwrap_or(true) {
        let date = track
            .recording_date
            .as_ref()
            .or(track.release_date.as_ref());
        let fields = [
            ("title", Some(track.title.clone())),
            ("artist", Some(track.artist.clone())),
            ("album", track.album.clone()),
            ("album_artist", track.album_artist.clone()),
            ("track", track.track_number.map(|n| n.to_string())),
            ("date", date.cloned()),
            ("genre", track.genre.clone()),
        ];
        metadata.extend(fields.into_iter().filter_map(|(k, v)| Some((k, v?))));
    }
    converted::Save {
        target,
        copy: direct,
        extension: match (direct, target) {
            (Some(container), _) => container.extension(),
            (None, Target::Opus) => "opus",
            (None, Target::Aac) => "m4a",
        },
        metadata,
        preparing: false,
        zip: false,
    }
}

fn conversion_failure(failure: converted::Failure) -> Response<Body> {
    use converted::Failure;
    match failure {
        Failure::Busy => {
            let mut response = error(
                StatusCode::SERVICE_UNAVAILABLE,
                "BUSY",
                "Too many transcodes are running; try again shortly",
            );
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
            response
        }
        Failure::TooLarge => error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "TOO_LARGE",
            "This audio is too long to convert",
        ),
        Failure::Live => error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "LIVE_SOURCE",
            "A live stream has no end and cannot be saved or converted to a file",
        ),
        Failure::Source => bad_gateway(),
    }
}

// ---------------------------------------------------------------- transcode

/// Dropping the stream cancels the fetch, kills ffmpeg and releases the slot.
struct ChildStream {
    stdout: ReaderStream<ChildStdout>,
    child: ToolChild,
    pump: PumpGuard,
    _permit: Slot,
}

impl ChildStream {
    async fn next(&mut self) -> std::io::Result<Option<Bytes>> {
        let failure = || std::io::Error::other("Audio conversion interrupted");
        if let Some(bytes) = self.stdout.next().await {
            return bytes.map(Some);
        }
        if !self.child.child().wait().await?.success() || self.pump.finish().await.is_err() {
            return Err(failure());
        }
        Ok(None)
    }
}

fn ffmpeg_args(
    plan: &Plan,
    target: Target,
    start: f64,
    metadata: &[(&str, String)],
    copy: bool,
    output: &str,
    container_for_copy: Option<Container>,
    live: bool,
) -> Vec<String> {
    let mut args: Vec<String> = ["-nostdin", "-hide_banner", "-loglevel", "error", "-y"]
        .map(String::from)
        .to_vec();
    // ffmpeg may open nothing but the one input it is handed: a local file,
    // or stdin (a pipe or seekable fd) fetched through the destination
    // policy. It never receives a URL or upstream credentials.
    args.extend([
        "-protocol_whitelist".into(),
        match &plan.origin {
            Origin::File(_) => "file".into(),
            Origin::Http(_) => "pipe".into(),
        },
    ]);
    let seek = plan.range.map_or(0.0, |(from, _)| from) + start;
    if seek > 0.0 {
        args.extend(["-ss".into(), format!("{seek:.3}")]);
    }
    if let Some((from, to)) = plan.range {
        let length = (to - from - start).max(0.001);
        args.extend(["-t".into(), format!("{length:.3}")]);
    }
    let input = match &plan.origin {
        Origin::File(path) => format!("file:{}", path.display()),
        Origin::Http(_) => "pipe:0".to_string(),
    };
    if cfg!(target_os = "android") && input.starts_with("https://") {
        // FFmpeg 8.1 does not verify TLS peers unless asked; roots come from SSL_CERT_FILE.
        args.extend(["-tls_verify".into(), "1".into()]);
    }
    args.extend([
        "-i".into(),
        input,
        "-vn".into(),
        "-map".into(),
        "0:a:0".into(),
    ]);
    args.extend(["-map_metadata".into(), "-1".into()]);
    for (key, value) in metadata {
        args.extend(["-metadata".into(), format!("{key}={value}")]);
    }
    if copy {
        args.extend(["-c:a".into(), "copy".into()]);
        match container_for_copy {
            Some(Container::Mp4Aac) => {
                args.extend(["-f".into(), "ipod".into()]);
            }
            Some(Container::Mp3) => args.extend(["-f".into(), "mp3".into()]),
            Some(Container::Flac) => args.extend(["-f".into(), "flac".into()]),
            Some(Container::WebmOpus) => args.extend(["-f".into(), "webm".into()]),
            _ => args.extend(["-f".into(), "ogg".into()]),
        }
    } else {
        match (target, live) {
            (Target::Opus, true) => args.extend(
                [
                    "-c:a",
                    "libopus",
                    "-b:a",
                    "128k",
                    "-ar",
                    "48000",
                    "-flush_packets",
                    "1",
                    "-f",
                    "webm",
                ]
                .map(String::from),
            ),
            (Target::Opus, false) => args.extend(
                [
                    "-c:a", "libopus", "-b:a", "128k", "-ar", "48000", "-f", "ogg",
                ]
                .map(String::from),
            ),
            (Target::Aac, true) if is_station(plan) => args.extend(
                [
                    "-c:a",
                    "aac",
                    "-b:a",
                    "160k",
                    "-ar",
                    "48000",
                    "-f",
                    "adts",
                    "-flush_packets",
                    "1",
                ]
                .map(String::from),
            ),
            (Target::Aac, true) => args.extend(
                [
                    "-c:a",
                    "aac",
                    "-b:a",
                    "160k",
                    "-ar",
                    "48000",
                    "-f",
                    "mp4",
                    "-movflags",
                    "frag_keyframe+empty_moov+default_base_moof",
                    // Audio has no video keyframes to cut on: without a
                    // duration an endless station never emits a fragment.
                    "-frag_duration",
                    "1000000",
                    "-flush_packets",
                    "1",
                ]
                .map(String::from),
            ),
            (Target::Aac, false) => {
                args.extend(["-c:a", "aac", "-b:a", "160k", "-f", "ipod"].map(String::from))
            }
        }
    }
    args.push(output.into());
    args
}

/// Decode `seconds` of a track's resolved source, starting `start` seconds into the track
/// (or chapter), into a stereo 44.1 kHz WAV at `output`. The source is resolved, fetched and
/// seeked exactly as a browser stream is (same resolver, destination policy and ffmpeg limits),
/// so track detection works for a client that plays in a browser or on a phone and has no
/// native playback tap. Returns the chapter's start in the source (0 for a whole track) so the
/// caller can record source-absolute times.
pub(crate) async fn capture_slice(
    service: &Arc<DaemonService>,
    id: &str,
    start: f64,
    seconds: f64,
    output: &FsPath,
) -> Result<f64, String> {
    if !start.is_finite() || start < 0.0 || !seconds.is_finite() || !(1.0..=30.0).contains(&seconds)
    {
        return Err("The audio position is not valid".into());
    }
    let limits = &service.stream;
    // A guest's detection counts as that guest's conversion.
    let guest = burrata_store::storage::is_guest_call().then_some("detection");
    let Some(_permit) = limits.converter(guest, false).await else {
        return Err("Too many audio conversions are running; detection will try again".into());
    };
    let (_track, plan) = Box::pin(plan_for(
        service,
        id,
        false,
        None,
        false,
        guest.is_some(),
        "detection",
        false,
        Purpose::Other,
    ))
    .await
    .map_err(|_| "No playable source is available for this recording".to_string())?;
    if plan.range.is_some_and(|(from, to)| start >= to - from) {
        return Err("The audio position is past the end of this recording".into());
    }
    let mut args = ffmpeg_args(
        &plan,
        Target::Opus,
        start,
        &[],
        false,
        "unused",
        None,
        false,
    );
    // Keep the input-side seek and replace everything after the input mapping with a bounded WAV.
    let input = args
        .iter()
        .position(|a| a == "-i")
        .ok_or("ffmpeg arguments")?;
    if let Some(at) = args[..input].iter().position(|a| a == "-t") {
        args.drain(at..at + 2);
    }
    let map = args
        .iter()
        .position(|a| a == "-map")
        .ok_or("ffmpeg arguments")?;
    args.truncate(map + 2);
    args.extend(
        [
            "-t",
            &format!("{seconds:.3}"),
            "-ac",
            "2",
            "-ar",
            "44100",
            "-f",
            "wav",
        ]
        .map(String::from),
    );
    args.push(output.display().to_string());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
    let (mut child, _pump) = match tokio::time::timeout_at(
        deadline,
        Box::pin(start_ffmpeg(limits, &plan, args, false, false)),
    )
    .await
    {
        Ok(Ok(started)) => started,
        _ => return Err("Could not open the audio source".into()),
    };
    let status = tokio::time::timeout_at(deadline, child.child().wait())
        .await
        .map_err(|_| "Reading the audio source took too long".to_string())?
        .map_err(|_| "Could not read the audio source".to_string())?;
    let written = tokio::fs::metadata(output)
        .await
        .map(|m| m.len())
        .unwrap_or(0);
    if !status.success() || written < 44 + 44_100 * 4 {
        return Err("Not enough audio at this position".into());
    }
    Ok(plan.range.map_or(0.0, |(from, _)| from))
}

/// Move `-ss`/`-t` behind the input: on a pipe FFmpeg cannot seek, so it must
/// decode and discard up to the offset (which is why live seeks are refused).
fn output_side_seek(args: &mut Vec<String>) {
    let Some(input) = args.iter().position(|a| a == "-i") else {
        return;
    };
    let mut moved = Vec::new();
    for flag in ["-t", "-ss"] {
        if let Some(at) = args[..input].iter().position(|a| a == flag) {
            moved.extend(args.drain(at..at + 2));
        }
    }
    let after = args.iter().position(|a| a == "-i").unwrap_or(0) + 2;
    for (n, item) in moved.into_iter().enumerate() {
        args.insert(after + n, item);
    }
}

/// The only demuxers FFmpeg may use on an input it reads from the loopback
/// server: the finite audio containers Burrata plays and converts. Playlist,
/// manifest and network demuxers (hls, dash, concat, sdp, rtsp ...) are left
/// out, so FFmpeg can never be talked into opening another URL itself.
pub(super) use burrata_providers::tools::INPUT_FORMATS;

/// Restrict the input at `-i` to [`INPUT_FORMATS`].
fn whitelist_formats(args: &mut Vec<String>) -> Result<(), ()> {
    let at = args.iter().position(|a| a == "-i").ok_or(())?;
    args.splice(
        at..at,
        ["-format_whitelist".to_string(), INPUT_FORMATS.into()],
    );
    Ok(())
}

async fn start_ffmpeg(
    limits: &StreamLimits,
    plan: &Plan,
    mut args: Vec<String>,
    pipe: bool,
    download: bool,
) -> Result<(ToolChild, PumpGuard), input::Refused> {
    let seek = args
        .iter()
        .position(|a| a == "-ss")
        .and_then(|at| args.get(at + 1)?.parse::<f64>().ok())
        .unwrap_or(0.0);
    let spool = input::SpoolLimit {
        dir: limits.tmp_dir.clone(),
        cap: limits.output_cap,
        budget: limits.output.clone(),
    };
    let input = match &plan.origin {
        Origin::File(_) => input::Prepared::Local,
        Origin::Http(remote) => {
            let finite = download || plan.range.is_some() || seek > 0.0;
            remote.prepare(finite, seek, Some(&spool)).await?
        }
    };
    let stdin = match &input {
        input::Prepared::Live(feed) => {
            output_side_seek(&mut args);
            // Whole segments before the seek point are not fetched, so the
            // decoder discards that much less.
            let skipped = feed.skipped();
            if skipped > 0.0 {
                if let Some(at) = args.iter().position(|a| a == "-ss") {
                    let left = (seek - skipped).max(0.0);
                    args[at + 1] = format!("{left:.3}");
                }
            }
            Stdio::piped()
        }
        input::Prepared::Loopback(loopback) => {
            // Plain HTTP to our own listener: in every FFmpeg build, seekable
            // (Range), and FFmpeg may only demux a plain audio container, so it
            // cannot follow a manifest to any other URL.
            let option = args
                .iter()
                .position(|a| a == "-protocol_whitelist")
                .ok_or(())?;
            args[option + 1] = "http,tcp".into();
            whitelist_formats(&mut args)?;
            let option = args.iter().position(|a| a == "-i").ok_or(())?;
            args[option + 1] = loopback.url().to_owned();
            Stdio::null()
        }
        input::Prepared::Spooled(spooled) => {
            // A private file: seekable, and nothing else is reachable.
            let option = args
                .iter()
                .position(|a| a == "-protocol_whitelist")
                .ok_or(())?;
            args[option + 1] = "file".into();
            whitelist_formats(&mut args)?;
            let option = args.iter().position(|a| a == "-i").ok_or(())?;
            args[option + 1] = format!("file:{}", spooled.path().display());
            Stdio::null()
        }
        input::Prepared::Local => {
            // A local file is still demuxed as audio only: a file whose
            // content reads as a playlist or manifest is refused.
            whitelist_formats(&mut args)?;
            Stdio::null()
        }
    };
    let mut command = Command::new(&plan.ffmpeg);
    command
        .args(args)
        // The loopback URL must never go through a proxy from the environment.
        .env_remove("http_proxy")
        .env_remove("HTTP_PROXY")
        .env_remove("all_proxy")
        .env_remove("ALL_PROXY")
        .env("no_proxy", "127.0.0.1")
        .stdin(stdin)
        .stderr(Stdio::null())
        .stdout(if pipe { Stdio::piped() } else { Stdio::null() })
        .kill_on_drop(true);
    let mut child = ToolChild::spawn(&mut command).map_err(|_| ())?;
    let pump = match input {
        input::Prepared::Live(feed) => {
            PumpGuard::start(feed, child.child().stdin.take().ok_or(())?)
        }
        input::Prepared::Loopback(loopback) => PumpGuard::serving(loopback),
        input::Prepared::Spooled(spooled) => PumpGuard::spooled(spooled),
        input::Prepared::Local => PumpGuard::default(),
    };
    Ok((child, pump))
}

/// Audio converted while it plays.
async fn transcode(
    limits: &StreamLimits,
    plan: Plan,
    target: Target,
    head_only: bool,
    meta: Meta,
    guest: Option<&str>,
) -> Response<Body> {
    let (content_type, extension) = match target {
        Target::Opus => ("audio/webm", "webm"),
        Target::Aac if is_station(&plan) => (LIVE_AAC, "aac"),
        Target::Aac => ("audio/mp4", "mp4"),
    };
    if head_only {
        let builder = base_headers(Response::builder())
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, content_type)
            // Converted output is regenerated on every request: no ranges.
            .header(header::ACCEPT_RANGES, "none");
        return apply_meta(builder, &meta, extension)
            .body(Body::empty())
            .expect("head");
    }
    let station = guest.filter(|_| is_station(&plan));
    let pool = match guest {
        Some(_) => &limits.guest_transcodes,
        None => &limits.transcodes,
    };
    if station.is_none() && pool.available_permits() == 0 {
        limits.converted.drop_abandoned();
    }
    // The player retries a busy answer; a converted file waits its turn instead.
    let permit = if let Some(guest) = station {
        let Some(permit) = limits.station_converter(guest) else {
            return stations_busy().response();
        };
        permit
    } else {
        let Some(permit) = limits.converter(guest, false).await else {
            return conversion_failure(converted::Failure::Busy);
        };
        permit
    };
    let deadline = tokio::time::Instant::now() + limits.first_byte_timeout;
    let args = ffmpeg_args(&plan, target, meta.start, &[], false, "pipe:1", None, true);
    let (mut child, pump) = match tokio::time::timeout_at(
        deadline,
        Box::pin(start_ffmpeg(limits, &plan, args, true, false)),
    )
    .await
    {
        Ok(Ok(started)) => started,
        _ => return bad_gateway(),
    };
    let Some(stdout) = child.child().stdout.take() else {
        return bad_gateway();
    };
    let mut stdout = ReaderStream::with_capacity(stdout, CHUNK);
    // Wait for the first bytes so an immediate ffmpeg failure is a clean
    // 502 instead of an empty 200.
    let first = match tokio::time::timeout_at(deadline, stdout.next()).await {
        Ok(Some(Ok(bytes))) if !bytes.is_empty() => bytes,
        _ => return bad_gateway(),
    };
    let builder = apply_meta(
        base_headers(Response::builder())
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, content_type)
            .header(header::ACCEPT_RANGES, "none"),
        &meta,
        extension,
    );
    let stream = ChildStream {
        stdout,
        child,
        pump,
        _permit: permit,
    };
    let rest = futures_util::stream::try_unfold(stream, |mut stream| async move {
        let bytes = tokio::time::timeout(FIRST_BYTE_TIMEOUT, stream.next())
            .await
            .map_err(|_| std::io::Error::other("Audio source stalled"))??;
        Ok::<_, std::io::Error>(bytes.map(|chunk| (chunk, stream)))
    });
    builder
        .body(Body::from_stream(
            futures_util::stream::once(async move { Ok(first) }).chain(rest),
        ))
        .expect("transcode response")
}

// ----------------------------------------------------------------- filename

fn sanitize_part(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .map(|c| {
            if c.is_control() || "/\\:*?\"<>|".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    cleaned
        .trim_matches(|c: char| c == '.' || c.is_whitespace())
        .to_owned()
}

/// `Artist - Title.ext`, safe on every file system and in a header.
pub fn download_filename(artist: &str, title: &str, extension: &str) -> String {
    let artist = sanitize_part(artist);
    let title = sanitize_part(title);
    let stem = match (artist.is_empty(), title.is_empty()) {
        (true, true) => "track".to_owned(),
        (false, true) => artist,
        (true, false) => title,
        (false, false) => format!("{artist} - {title}"),
    };
    let stem: String = stem.chars().take(120).collect();
    format!("{}.{extension}", stem.trim_end())
}

fn content_disposition(artist: &str, title: &str, extension: &str) -> HeaderValue {
    let name = download_filename(artist, title, extension);
    let ascii: String = name
        .chars()
        .map(|c| if c.is_ascii() && c != '%' { c } else { '_' })
        .collect();
    let mut encoded = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    HeaderValue::from_str(&format!(
        "attachment; filename=\"{ascii}\"; filename*=UTF-8''{encoded}"
    ))
    .unwrap_or_else(|_| HeaderValue::from_static("attachment; filename=\"track\""))
}

/// Authorizer for the loopback listener: the discovery tokens, same rules as
/// `/v1/call`, or a web cookie session from an allowed (loopback) origin.
pub fn loopback_authorizer(
    tokens: Arc<crate::http::Tokens>,
    devices: Arc<crate::tokens::TokenStore>,
) -> Authorizer {
    Arc::new(move |headers| {
        if let Some(principal) = burrata_service::auth::credential_principal(
            headers,
            &tokens.full,
            &tokens.read_only,
            false,
        ) {
            return Some(Caller {
                key: format!("loopback:{principal:?}"),
                owner_diagnostics: principal == burrata_service::Principal::Full,
                device: None,
            });
        }
        if headers.contains_key(header::AUTHORIZATION)
            || !burrata_service::auth::origin_allowed(headers, false)
        {
            return None;
        }
        cookie_caller(&devices, headers)
    })
}

/// Authorizer for the network listener: any minted device token (every tier
/// includes read), or a web cookie session from the same origin.
pub fn device_authorizer(devices: Arc<crate::tokens::TokenStore>) -> Authorizer {
    Arc::new(move |headers| {
        if let Some(value) = headers.get(header::AUTHORIZATION) {
            let token = value.to_str().ok()?.strip_prefix("Bearer ")?;
            let device = devices
                .authenticate(token)
                .filter(|d| d.tier != crate::tokens::Tier::Downloads)?;
            return Some(Caller {
                owner_diagnostics: owner_diagnostics(&device),
                key: format!("device:{}", device.id),
                device: Some(device),
            });
        }
        if !crate::web::same_origin(headers) {
            return None;
        }
        cookie_caller(&devices, headers)
    })
}

pub(crate) fn lan_guest_authorizer(devices: Arc<crate::tokens::TokenStore>) -> Authorizer {
    Arc::new(move |headers| {
        if headers.contains_key(header::AUTHORIZATION) || !crate::web::same_origin(headers) {
            return None;
        }
        let device = devices.authenticate_lan_guest(&crate::web::session_cookie(headers)?)?;
        Some(Caller {
            owner_diagnostics: false,
            key: format!("device:{}", device.id),
            device: Some(device),
        })
    })
}

pub(crate) fn owner_diagnostics(device: &Device) -> bool {
    crate::web::role_of(device) == crate::web::Role::Owner
        && device.tier >= crate::tokens::Tier::Control
}

fn cookie_caller(devices: &crate::tokens::TokenStore, headers: &HeaderMap) -> Option<Caller> {
    let device = devices
        .authenticate(&crate::web::session_cookie(headers)?)
        .filter(|d| d.tier != crate::tokens::Tier::Downloads)?;
    Some(Caller {
        owner_diagnostics: owner_diagnostics(&device),
        key: format!("device:{}", device.id),
        device: Some(device),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsaved_directory_radio_requires_owner_playback_and_an_exact_public_id() {
        let id = "radio:rb:960e57c5-0601-11e8-ae97-52543be04c81";
        assert_eq!(
            super::owner_directory_station(id, false, false, Purpose::OwnerListens),
            id.strip_prefix("radio:")
        );
        assert!(
            super::owner_directory_station(id, false, false, Purpose::OwnerWithoutAsking).is_some()
        );
        for (public_only, guest, purpose) in [
            (true, true, Purpose::GuestListens),
            (false, true, Purpose::OwnerListens),
            (false, false, Purpose::Other),
            (false, false, Purpose::Download),
        ] {
            assert!(super::owner_directory_station(id, public_only, guest, purpose).is_none());
        }
        for id in [
            "radio:custom:private",
            "radio:shared:main",
            "radio:rb:stale",
            "radio:https://radio.example/stream",
        ] {
            assert!(
                super::owner_directory_station(id, false, false, Purpose::OwnerListens).is_none()
            );
        }
    }

    #[tokio::test]
    async fn a_removed_directory_station_remains_unavailable_without_another_lookup() {
        let directory = tempfile::tempdir().unwrap();
        let limits = StreamLimits::new(directory.path());
        let id = "rb:960e57c5-0601-11e8-ae97-52543be04c81";
        assert!(limits.directory_station("rb:invalid").await.is_err());
        assert!(limits.directory_station(id).await.is_err());
        assert!(limits.missing_stations().contains_key(id));
        assert!(limits.directory_station(id).await.is_err());
        assert_eq!(limits.directory.lock().unwrap().1, 1);
    }

    #[test]
    fn guest_stream_future_sizes() {
        // This catches accidental inlining. Future storage is not a high-water
        // measurement of the entire poll stack.
        fn outer<F>(
            _: impl FnOnce(StreamState, String, StreamQuery, Method, HeaderMap, bool) -> F,
        ) -> usize {
            std::mem::size_of::<F>()
        }
        fn plan<F>(
            _: impl FnOnce(
                &'static Arc<DaemonService>,
                &'static str,
                bool,
                Option<Track>,
                bool,
                bool,
                Option<String>,
                Option<Duration>,
                Purpose,
            ) -> F,
        ) -> usize {
            std::mem::size_of::<F>()
        }
        let sizes = [outer(serve), plan(plan_uncached)];
        eprintln!("stream, plan, uncached future bytes: {sizes:?}");
        assert!(sizes.into_iter().all(|n| n < 128 * 1024));
    }

    #[tokio::test]
    async fn guest_probe_only_reports_that_ai_matching_is_unavailable() {
        let response = resolution_error(false, FailureCategory::NoMatch, &[])
            .with_matching_notice()
            .response();
        assert_eq!(response.headers()[ERROR_CODE], "AI_MATCHING_UNAVAILABLE");
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["error"]["message"], "No playable source is available for this track. AI matching isn't available right now.");
        assert!(body["error"]["diagnostics"].is_null());
    }

    #[tokio::test]
    async fn resolution_diagnostics_are_owner_only_and_classified() {
        use playback_failure::{FailureStage, PlaybackProvider, ProviderAttemptPhase};
        let reason =
            playback_failure::classify("timed out fetching https://example.invalid/private")
                .category;
        let attempt = ProviderAttemptSummary {
            provider: PlaybackProvider::Youtube,
            category: reason,
            phase: ProviderAttemptPhase::Extraction,
            stage: FailureStage::Extraction,
            retryable: true,
            observed_elapsed_ms: 1,
            phase_elapsed_ms: None,
            http_status: None,
            probe_role: None,
        };
        for owner in [false, true] {
            let response = resolution_error(owner, reason, std::slice::from_ref(&attempt));
            let response = response.response();
            let bytes = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert!(!body.to_string().contains("private"));
            // Out of time says nothing about the song.
            assert_eq!(body["error"]["code"], "LOOKUP_TIMEOUT");
            let gone = ProviderAttemptSummary {
                category: FailureCategory::SourceDeleted,
                ..attempt.clone()
            };
            let gone = resolution_error(owner, reason, &[gone, attempt.clone()]);
            assert_eq!(gone.code, "SOURCE_UNAVAILABLE");
            let diagnostics = &body["error"]["diagnostics"];
            if owner {
                assert_eq!(diagnostics["provider"], "youtube");
                assert_eq!(diagnostics["reason"], "timeout");
            } else {
                assert!(diagnostics.is_null());
            }
        }
    }

    #[test]
    fn catalog_playback_reopens_the_resolving_servers_lease() {
        for provider in ["jellyfin", "subsonic"] {
            assert_eq!(
                lease_provider("spotify", &serde_json::json!({"provider":provider})),
                provider
            );
        }
    }

    #[test]
    fn format_aac_passes_an_aac_source_through_and_transcodes_others() {
        assert_eq!(
            direct_for_format(Some(Container::Mp4Aac), Format::Aac),
            Some(Container::Mp4Aac)
        );
        assert_eq!(direct_for_format(Some(Container::Mp3), Format::Aac), None);
        assert_eq!(direct_for_format(Some(Container::Flac), Format::Aac), None);
        assert_eq!(
            direct_for_format(Some(Container::Mp4Aac), Format::Opus),
            None
        );
        assert_eq!(
            direct_for_format(Some(Container::Mp3), Format::Auto),
            Some(Container::Mp3)
        );
        assert_eq!(direct_for_format(None, Format::Aac), None);
        for container in [Container::Mp3, Container::Flac, Container::Mp4Aac] {
            assert_eq!(
                direct_for_format(Some(container), Format::Safari),
                Some(container)
            );
        }
        for container in [Container::OggOpus, Container::WebmOpus] {
            assert_eq!(
                direct_for_format(Some(container), Format::SafariOpus),
                Some(container)
            );
            assert_eq!(direct_for_format(Some(container), Format::Safari), None);
        }
    }

    #[test]
    fn ranges() {
        assert_eq!(parse_range(None, 100), ByteRange::Whole);
        assert_eq!(parse_range(Some("bytes=0-9"), 100), ByteRange::Part(0, 9));
        assert_eq!(parse_range(Some("bytes=90-"), 100), ByteRange::Part(90, 99));
        assert_eq!(parse_range(Some("bytes=-10"), 100), ByteRange::Part(90, 99));
        assert_eq!(
            parse_range(Some("bytes=50-500"), 100),
            ByteRange::Part(50, 99)
        );
        assert_eq!(
            parse_range(Some("bytes=100-"), 100),
            ByteRange::Unsatisfiable
        );
        assert_eq!(
            parse_range(Some("bytes=9-3"), 100),
            ByteRange::Unsatisfiable
        );
        assert_eq!(parse_range(Some("bytes=0-1,5-6"), 100), ByteRange::Whole);
        assert_eq!(parse_range(Some("items=0-1"), 100), ByteRange::Whole);
    }

    #[test]
    fn filenames_are_safe() {
        assert_eq!(
            download_filename("AC/DC", "Back: In Black?", "m4a"),
            "AC_DC - Back_ In Black_.m4a"
        );
        assert_eq!(download_filename("..", "", "mp3"), "track.mp3");
        let value = content_disposition("Beyoncé", "Halo\"\r\n", "opus");
        let text = value.to_str().unwrap();
        assert!(
            text.contains("filename*=UTF-8''Beyonc%C3%A9%20-%20Halo"),
            "{text}"
        );
        assert!(!text.contains('\n'));
    }

    #[test]
    fn ffmpeg_never_receives_a_remote_url_or_upstream_headers() {
        let plan = |origin| Plan {
            beats: None,
            analysis_source_id: None,
            origin,
            ffmpeg: PathBuf::from("ffmpeg"),
            direct: None,
            range: None,
            duration: None,
            gain_db: None,
            candidate: None,
            aac: None,
        };
        let remote = plan(Origin::Http(Remote::Web {
            policy: Default::default(),
            radio: false,
            hls: false,
            renew: None,
            url: "http://169.254.169.254/latest/meta-data?token=SECRETMARK".into(),
            headers: vec![("Authorization".into(), "Bearer SECRETMARK".into())],
        }));
        let args = ffmpeg_args(&remote, Target::Opus, 0.0, &[], false, "pipe:1", None, true);
        assert!(!args
            .iter()
            .any(|a| a.contains("SECRETMARK") || a.contains("169.254")));
        let at = args
            .iter()
            .position(|a| a == "-protocol_whitelist")
            .unwrap();
        assert_eq!(args[at + 1], "pipe");
        assert_eq!(
            args[args.iter().position(|a| a == "-i").unwrap() + 1],
            "pipe:0"
        );
        let local = plan(Origin::File(PathBuf::from("/music/a.flac")));
        let args = ffmpeg_args(&local, Target::Opus, 0.0, &[], false, "pipe:1", None, true);
        let at = args
            .iter()
            .position(|a| a == "-protocol_whitelist")
            .unwrap();
        assert_eq!(args[at + 1], "file");
    }

    #[test]
    fn the_request_window_limits_each_caller() {
        let dir = tempfile::tempdir().unwrap();
        let limits = StreamLimits::with_limits(dir.path(), 2, 3);
        for _ in 0..3 {
            assert!(limits.admit("a").is_ok());
        }
        assert!(limits.admit("a").is_err());
        assert!(limits.admit("b").is_ok(), "another caller is unaffected");
    }

    #[test]
    fn signed_links_expire_and_are_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let devices = Arc::new(crate::tokens::TokenStore::open(dir.path()).unwrap());
        let signer = StreamSigner::new(vec![7; 32], devices);
        let now = 1_000_000;
        let link = signer.sign("local:a", LOOPBACK_DEVICE, false, now);
        let query = |link: &str| -> StreamQuery {
            let pairs: std::collections::HashMap<String, String> =
                url::form_urlencoded::parse(link.split('?').nth(1).unwrap().as_bytes())
                    .into_owned()
                    .collect();
            StreamQuery {
                dev: pairs.get("dev").cloned(),
                exp: pairs.get("exp").cloned(),
                sig: pairs.get("sig").cloned(),
                ..Default::default()
            }
        };
        let q = query(&link);
        assert!(signer.verify("local:a", &q, false, now).is_ok());
        assert!(signer
            .verify("local:a", &q, false, now + SIGNED_TTL.as_secs())
            .is_ok());
        assert!(matches!(
            signer.verify("local:a", &q, false, now + SIGNED_TTL.as_secs() + 1),
            Err(SignedRefusal::Expired)
        ));
        // Another track, or the download variant, never verifies.
        assert!(signer.verify("local:b", &q, false, now).is_err());
        assert!(signer.verify("local:a", &q, true, now).is_err());
        // A link minted for the far future is refused even with a valid MAC.
        let future = query(&signer.sign("local:a", LOOPBACK_DEVICE, false, now + 7200));
        assert!(matches!(
            signer.verify("local:a", &future, false, now),
            Err(SignedRefusal::Invalid)
        ));
        // Another signing key never verifies.
        let devices = Arc::new(crate::tokens::TokenStore::open(dir.path()).unwrap());
        let other = StreamSigner::new(vec![8; 32], devices);
        assert!(other.verify("local:a", &q, false, now).is_err());
    }

    #[test]
    fn sniffing() {
        assert_eq!(classify_head(b"ID3\x03", None), Some(Container::Mp3));
        assert_eq!(classify_head(b"fLaC\0", None), Some(Container::Flac));
        assert_eq!(classify_head(b"RIFF....WAVE", None), None);
        let mut ogg = b"OggS".to_vec();
        ogg.extend([0; 24]);
        ogg.extend(b"OpusHead");
        assert_eq!(classify_head(&ogg, None), Some(Container::OggOpus));
        assert_eq!(classify_head(b"OggS\0\0vorbis", None), None);
        let mp4 = b"\0\0\0\x18ftypM4A ";
        assert_eq!(classify_head(mp4, Some("aac")), Some(Container::Mp4Aac));
        assert_eq!(classify_head(mp4, Some("alac")), None);
        assert_eq!(
            classify_hint(Some("audio/webm; codecs=opus"), Some("opus")),
            Some(Container::WebmOpus)
        );
        assert_eq!(classify_hint(Some("audio/webm"), Some("vorbis")), None);
    }
}

/// The daemon's [`burrata_service::SourceSliceHost`]: bound to its service once that exists.
#[derive(Default)]
pub struct SliceHost(std::sync::OnceLock<std::sync::Weak<DaemonService>>);

impl SliceHost {
    pub fn bind(&self, service: &Arc<DaemonService>) {
        let _ = self.0.set(Arc::downgrade(service));
    }
}

impl burrata_service::SourceSliceHost for SliceHost {
    fn capture_slice<'a>(
        &'a self,
        track_id: &'a str,
        start: f64,
        seconds: f64,
        output: &'a FsPath,
    ) -> burrata_service::BoxFuture<'a, Result<f64, String>> {
        Box::pin(async move {
            let service = self
                .0
                .get()
                .and_then(std::sync::Weak::upgrade)
                .ok_or("The audio source is not available")?;
            capture_slice(&service, track_id, start, seconds, output).await
        })
    }
}

#[cfg(test)]
mod plan_key_tests {
    use super::*;
    use burrata_core::audio_quality::{HiResCap, QualityFallback, QualityTarget, StreamingQuality};

    #[test]
    fn skipping_lower_quality_does_not_reuse_a_plan_made_without_it() {
        let key = |quality, fallback| {
            let target = QualityTarget::resolve(quality, None, false, fallback, HiResCap::None);
            plan_key(false, "t", target)
        };
        let allowed = key(StreamingQuality::Best, QualityFallback::AllowLower);
        assert_ne!(allowed, key(StreamingQuality::Best, QualityFallback::Skip));
        // Without a lossless target nothing is skipped.
        assert_eq!(allowed, key(StreamingQuality::High, QualityFallback::Skip));
    }

    #[test]
    fn an_id_that_looks_like_the_policy_keeps_its_own_plan() {
        let target = |fallback| {
            QualityTarget::resolve(
                StreamingQuality::Best,
                None,
                false,
                fallback,
                HiResCap::None,
            )
        };
        let (allow, skip) = (
            target(QualityFallback::AllowLower),
            target(QualityFallback::Skip),
        );
        for public in [false, true] {
            let mut keys = std::collections::HashSet::new();
            for id in ["x", "x:lossless", "x-lossless", "-lossless:x", "lossless:x"] {
                for policy in [allow, skip] {
                    let key = plan_key(public, id, policy);
                    // Guests' plans stay in the public half of the cache.
                    assert_eq!(key.starts_with("true"), public, "{key}");
                    assert!(keys.insert(key.clone()), "{key} is used twice");
                }
            }
        }
    }
}

#[cfg(test)]
mod guest_slot_tests {
    use super::*;

    #[tokio::test]
    async fn guests_hold_one_converter_each_and_never_the_hosts() {
        let dir = tempfile::tempdir().unwrap();
        let limits = StreamLimits::new(dir.path());
        let first = limits.converter(Some("ann"), false).await;
        assert!(first.is_some());
        assert!(limits.converter(Some("ann"), false).await.is_none());
        let second = limits.converter(Some("ben"), false).await;
        assert!(second.is_some());
        assert!(limits.converter(Some("cat"), false).await.is_none());
        limits.resize_guest_pool(1);
        drop(first);
        assert!(limits.converter(Some("cat"), false).await.is_none());
        limits.resize_guest_pool(2);
        let third = limits.converter(Some("cat"), false).await;
        assert!(third.is_some());
        let host = limits.converter(None, false).await;
        let other = limits.converter(None, false).await;
        assert!(host.is_some() && other.is_some());
        assert!(limits.converter(None, false).await.is_none());
    }

    #[tokio::test]
    async fn guests_radio_leaves_the_converters_for_songs_free() {
        let dir = tempfile::tempdir().unwrap();
        let limits = StreamLimits::new(dir.path());
        let mut stations = Vec::new();
        for guest in 0..GUEST_STATIONS {
            stations.push(limits.station_converter(&guest.to_string()).unwrap());
            assert!(limits.station_converter(&guest.to_string()).is_none());
        }
        assert!(limits.station_converter("one more").is_none());
        let first = limits.converter(Some("0"), false).await;
        let second = limits.converter(Some("one more"), false).await;
        assert!(first.is_some() && second.is_some());
        stations.pop();
        assert!(limits.station_converter("one more").is_some());
    }
}
