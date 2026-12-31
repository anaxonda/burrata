//! Browser beat views lease a single background worker. Tickets refer only
//! to signed playback plans. This module has no resolver: it only ever reads the
//! source a plan already names, and only while a beat view waits for it.
//!
//! A listening guest with "Beats and visualizations" uses the same tickets and
//! polls. For a song the host shares with that guest, the host's saved beats
//! answer at once ([`Jobs::guest_answer`]). For any other song the store is never
//! asked: the beats come from the audio the guest is served or from
//! [`GuestCache`], which holds only what was computed for guests, so nothing the
//! host has analysed can show in an answer or its timing. Tapped beats and tempo
//! edits are never used. All guests together run one analysis at a time, which
//! gives way to the host's.
use super::{
    direct_for_format,
    input::{SpoolLimit, Spooled},
    Format, Origin, Plan, Remote,
};
use axum::{
    body::Body,
    http::{header, Response, StatusCode},
};
use burrata_core::{
    analysis_model::{BeatGridMeasurement as Grid, WholeTrackAnalysis},
    models::BeatDetectionMode as Mode,
};
use burrata_engine::{beat_detection, stream_analysis};
use burrata_store::storage::Store;
use futures_util::StreamExt;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use uuid::Uuid;

const LEASE: Duration = Duration::from_secs(8);
use burrata_core::analysis_model::{AnalysisResource as Source, MAX_TRACK_SECONDS};
const CACHE: &str = "web-beats-v2";
/// A browser reads a long song about as fast as it plays it, and Safari in
/// pieces. A view that still waits after this gets the source read for it.
const FETCH_AFTER: Duration = Duration::from_secs(2);
const FETCH_CAP: u64 = 256 * 1024 * 1024;
const FETCH_TIME: Duration = Duration::from_secs(180);
/// Response bytes kept while a beat view holds a lease: for the host's
/// devices, and as much again for guests.
const CAPTURE_BUDGET: usize = 64 * 1024 * 1024;
/// The same for songs nobody is watching. A view opened later for a song that
/// did not fit gets its source read by [`Jobs::fetch`].
const IDLE_BUDGET: usize = 8 * 1024 * 1024;

/// Offers kept: for the host's devices, for all guests, for one guest.
const HOST_OFFERS: usize = 64;
const GUEST_OFFERS: usize = 32;
const OFFERS_PER_GUEST: usize = 4;
/// Guests with a song ready to analyse, the one being analysed included.
const GUEST_QUEUE: usize = 4;
/// New songs analysed for one guest per window.
const GUEST_SONGS: u32 = 12;
const GUEST_SONG_WINDOW: Duration = Duration::from_secs(10 * 60);

/// Whether the guest a ticket was issued to may still have its answer.
pub(crate) type Guard = Arc<dyn Fn() -> bool + Send + Sync>;

/// Whether the host shares the ticket's song with the guest right now: the check
/// made for playing it. Only tickets of shared songs carry one.
pub(crate) type Shared =
    Arc<dyn Fn() -> futures_util::future::BoxFuture<'static, bool> + Send + Sync>;

/// Different views of one ticket that may look for an answer without analysis.
const GUEST_LOOKUPS: usize = 4;
const GUEST_CACHE: usize = 512;
const GUEST_CACHE_AGE: Duration = Duration::from_secs(7 * 24 * 3600);

/// Beats computed for guests, by the exact audio served. In memory only: never
/// the host's results, never stored, synced or backed up.
#[derive(Default)]
struct GuestCache(HashMap<String, (Instant, Instant, Grid)>);
impl GuestCache {
    fn get(&mut self, song: &Song, mode: Mode) -> Option<Grid> {
        self.0
            .retain(|_, (made, _, _)| made.elapsed() < GUEST_CACHE_AGE);
        let (_, used, grid) = self.0.get_mut(&song.key)?;
        if !serves_guest(grid, mode) {
            return None;
        }
        *used = Instant::now();
        Some(grid.clone())
    }
    fn put(&mut self, song: &Song, grid: &Grid) {
        if !song.names_exact_audio()
            || self
                .0
                .get(&song.key)
                .is_some_and(|(_, _, old)| old.model_frames() > grid.model_frames())
        {
            return;
        }
        if self.0.len() >= GUEST_CACHE && !self.0.contains_key(&song.key) {
            let oldest = self.0.iter().min_by_key(|(_, (_, used, _))| *used);
            if let Some(key) = oldest.map(|(key, _)| key.clone()) {
                self.0.remove(&key);
            }
        }
        let now = Instant::now();
        self.0.insert(song.key.clone(), (now, now, grid.clone()));
    }
}

/// A guest's song is analysed for the guests when the lookup takes longer.
const LOOKUP_TIME: Duration = Duration::from_secs(10);

/// Ends the work of a request that is gone.
struct EndOnDrop(Arc<std::sync::atomic::AtomicBool>);
impl Drop for EndOnDrop {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Guests never get the longest model context.
fn guest_context(mode: Mode) -> Option<usize> {
    let (limit, cap) = mode.model_context().zip(Mode::Balanced.model_context())?;
    Some(limit.min(cap))
}

fn serves_guest(grid: &Grid, mode: Mode) -> bool {
    guest_context(mode).is_none_or(|limit| beat_detection::sufficient(grid, limit))
}

/// Legacy owner sessions have a tier only. For devices with granular
/// switches insist on the full preset (the separate delete switch is immaterial).
pub(crate) fn allowed(d: &crate::tokens::Device) -> bool {
    use crate::device_access::{DevicePermissions, DeviceType};
    if d.is_guest()
        || d.is_party_guest()
        || d.tier < crate::tokens::Tier::Control
        || d.device_type == DeviceType::Server
    {
        return false;
    }
    if d.is_embedded() {
        return true;
    }
    let Some(mut perms) = d.permissions.clone() else {
        return d.device_type == DeviceType::Browser || d.tier >= crate::tokens::Tier::Manage;
    };
    perms.delete = false;
    perms == DevicePermissions::full(d.device_type)
}

#[derive(Clone)]
pub(crate) struct Song {
    source: Source,
    key: String,
    ffmpeg: PathBuf,
    duration: f64,
    aac: bool,
    /// The served file, for a guest's own analysis (devices use the saved one).
    file: Option<PathBuf>,
    /// The source being served, when it is not a file here.
    remote: Option<Remote>,
}
impl Song {
    fn cache_key(&self, store: &Store) -> String {
        self.cache_key_at(store.beat_clock(&self.source))
    }

    fn cache_key_at(&self, clock: Option<i64>) -> String {
        match clock {
            Some(clock) => format!("{:x}", Sha256::digest(format!("{}-{clock}", self.key))),
            None => self.key.clone(),
        }
    }

    /// Without a known variant the same ID can be served in another encoding.
    fn names_exact_audio(&self) -> bool {
        self.source.names_exact_audio()
    }

    /// Whether the caller may analyse it is decided by whoever issues the ticket.
    pub(super) fn from_plan(plan: &Plan, format: Format) -> Option<Self> {
        let duration = plan.duration?;
        if plan.range.is_some()
            || !(8.0..=MAX_TRACK_SECONDS).contains(&duration)
            || matches!(
                plan.origin,
                Origin::Http(Remote::Web { radio: true, .. } | Remote::Web { hls: true, .. })
            )
        {
            return None;
        }
        let source = plan.beats.clone()?;
        let transcode = direct_for_format(plan.direct, format).is_none();
        let aac = transcode && matches!(format, Format::Aac | Format::Safari | Format::SafariOpus);
        // Native cache lookup groups by recording. The served clock must
        // additionally bind the exact variant and output codec.
        source.cache_identity().ok()?;
        let key = format!(
            "{:x}",
            Sha256::digest(json!([source, duration, transcode, aac]).to_string())
        );
        Some(Self {
            source,
            key,
            ffmpeg: plan.ffmpeg.clone(),
            duration,
            aac,
            file: match &plan.origin {
                Origin::File(path) => Some(path.clone()),
                Origin::Http(_) => None,
            },
            remote: match &plan.origin {
                Origin::File(_) => None,
                Origin::Http(remote) => Some(remote.clone()),
            },
        })
    }
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    key: Uuid,
    client_id: Uuid,
    mode: Mode,
}
struct Offer {
    device: String,
    song: Song,
    created: Instant,
    audio: Option<Arc<Audio>>,
    /// The source as read by [`Jobs::fetch`], before any conversion.
    fetched: Option<Arc<Spooled>>,
    fetch_failed: bool,
    checked: Option<Mode>,
    ready: Option<(Uuid, Mode, Option<Grid>)>,
    beat_clock: Option<i64>,
    guest: Option<Guard>,
    shared: Option<Shared>,
    /// Guest views that already looked for an answer without analysis.
    looked: Vec<(Uuid, Mode)>,
    /// Already charged to the guest's song quota.
    counted: bool,
}
impl Offer {
    fn input_ready(&self) -> bool {
        self.audio.is_some()
            || self.fetched.is_some()
            || match self.guest {
                Some(_) => self.song.file.is_some(),
                None => matches!(self.song.source, Source::RegisteredAsset { .. }),
            }
    }
}
struct Lease {
    ticket: Uuid,
    client: Uuid,
    mode: Mode,
    at: Instant,
    since: Instant,
}
type Rates = HashMap<String, (Instant, u32)>;
#[derive(Default)]
struct State {
    offers: HashMap<Uuid, Offer>,
    views: HashMap<String, Lease>,
    rates: Rates,
    guest_rates: Rates,
    guest_songs: Rates,
    guest_cache: GuestCache,
    running: bool,
    guest_running: bool,
    /// One source is read at a time for the host's devices, and one for guests.
    fetching: [bool; 2],
}
fn count(rates: &mut Rates, device: &str, window: Duration, max: u32, entries: usize) -> bool {
    rates.retain(|_, (start, _)| start.elapsed() < window);
    if rates.len() >= entries && !rates.contains_key(device) {
        return false;
    }
    let (_, n) = rates.entry(device.into()).or_insert((Instant::now(), 0));
    *n = n.saturating_add(1);
    *n <= max
}
impl State {
    fn active(&self, device: &str, req: &Request) -> bool {
        self.views.get(device).is_some_and(|v| {
            v.ticket == req.key
                && v.client == req.client_id
                && v.mode == req.mode
                && v.at.elapsed() < LEASE
        })
    }
    fn admit(&mut self, device: &str, guest: bool) -> bool {
        let rates = if guest {
            &mut self.guest_rates
        } else {
            &mut self.rates
        };
        count(rates, device, Duration::from_secs(60), 60, 128)
    }
    /// The live views whose song could be analysed now, of guests or of devices.
    fn pending(&self, guest: bool) -> impl Iterator<Item = (&String, &Lease)> {
        self.views.iter().filter(move |(_, v)| {
            v.at.elapsed() < LEASE
                && self.offers.get(&v.ticket).is_some_and(|o| {
                    o.guest.is_some() == guest && o.ready.is_none() && o.input_ready()
                })
        })
    }
}
pub(crate) struct Jobs {
    state: Mutex<State>,
    budget: Arc<tokio::sync::Semaphore>,
    /// Guests never take the memory the host's own captures need.
    guest_budget: Arc<tokio::sync::Semaphore>,
    /// Guests' lookups of saved beats that read a file, one at a time.
    lookups: Arc<tokio::sync::Semaphore>,
    /// Captures without a lease: the host's, then the guests'.
    idle_budgets: [Arc<tokio::sync::Semaphore>; 2],
    spool: Option<Arc<SpoolLimit>>,
}
impl Default for Jobs {
    fn default() -> Self {
        Self {
            state: Default::default(),
            budget: Arc::new(tokio::sync::Semaphore::new(CAPTURE_BUDGET)),
            guest_budget: Arc::new(tokio::sync::Semaphore::new(CAPTURE_BUDGET)),
            lookups: Arc::new(tokio::sync::Semaphore::new(1)),
            idle_budgets: std::array::from_fn(|_| {
                Arc::new(tokio::sync::Semaphore::new(IDLE_BUDGET))
            }),
            spool: None,
        }
    }
}
struct Audio {
    chunks: Vec<bytes::Bytes>,
    permits: tokio::sync::OwnedSemaphorePermit,
    held: u32,
    /// The permits come from the budget of watched captures.
    leased: bool,
}
impl Jobs {
    /// `dir`: where a source read for a waiting view is kept until it is analysed.
    pub(crate) fn new(dir: PathBuf) -> Self {
        Self {
            spool: Some(Arc::new(SpoolLimit {
                dir,
                cap: FETCH_CAP,
                budget: Arc::new(tokio::sync::Semaphore::new(
                    (2 * (FETCH_CAP / 1024 + 1)) as usize,
                )),
            })),
            ..Default::default()
        }
    }

    pub(crate) fn offer(&self, device: String, song: Song, guest: Option<Guard>) -> Option<Uuid> {
        let mut s = self.state.lock().ok()?;
        s.offers
            .retain(|_, o| o.created.elapsed() < super::SIGNED_TTL);
        // Make room among offers of the same kind only, oldest unwatched first.
        let own = guest.is_some();
        if own
            && s.offers.values().filter(|o| o.device == device).count() >= OFFERS_PER_GUEST
            && !evict(&mut s, |o| o.device == device)
        {
            return None;
        }
        let max = if own { GUEST_OFFERS } else { HOST_OFFERS };
        if s.offers
            .values()
            .filter(|o| o.guest.is_some() == own)
            .count()
            >= max
            && !evict(&mut s, |o| o.guest.is_some() == own)
        {
            return None;
        }
        let key = Uuid::new_v4();
        s.offers.insert(
            key,
            Offer {
                device,
                song,
                created: Instant::now(),
                audio: None,
                fetched: None,
                fetch_failed: false,
                ready: None,
                beat_clock: None,
                checked: None,
                guest,
                shared: None,
                looked: vec![],
                counted: false,
            },
        );
        Some(key)
    }

    /// Mark a guest's ticket as one for a song the host shares with that guest.
    pub(crate) fn share(&self, key: Uuid, shared: Shared) {
        if let Ok(mut s) = self.state.lock() {
            if let Some(offer) = s.offers.get_mut(&key).filter(|o| o.guest.is_some()) {
                offer.shared = Some(shared);
            }
        }
    }

    /// Before a guest's poll: put an answer that needs no analysis on its ticket,
    /// from the guests' own cache or, for a song still shared with this guest,
    /// from the host's saved beats.
    pub(crate) async fn guest_answer(&self, arguments: &Value, store: &Arc<Store>) {
        let Ok(Some(device)) =
            crate::party::CALLER.try_with(|d| d.is_guest().then(|| d.id.clone()))
        else {
            return;
        };
        let Ok(req) = serde_json::from_value::<Request>(arguments.clone()) else {
            return;
        };
        self.find_guest_answer(&device, &req, store).await;
    }

    async fn find_guest_answer(&self, device: &str, req: &Request, store: &Arc<Store>) {
        if req.mode == Mode::Off {
            return;
        }
        let view = (req.client_id, req.mode);
        let (song, shared, allowed, cached) = {
            let Ok(mut s) = self.state.lock() else { return };
            let State {
                offers,
                guest_cache,
                ..
            } = &mut *s;
            let Some(offer) = offers.get_mut(&req.key).filter(|o| {
                o.device == device
                    && o.created.elapsed() < super::SIGNED_TTL
                    && !o.looked.contains(&view)
                    && o.looked.len() < GUEST_LOOKUPS
                    && !o
                        .ready
                        .as_ref()
                        .is_some_and(|(client, mode, _)| (*client, *mode) == view)
            }) else {
                return;
            };
            let Some(allowed) = offer.guest.clone().filter(|allowed| allowed()) else {
                return;
            };
            offer.looked.push(view);
            let cached = guest_cache.get(&offer.song, req.mode);
            if let Some(grid) = &cached {
                offer.ready = Some((view.0, view.1, Some(grid.clone())));
            }
            let Some(shared) = offer.shared.clone() else {
                return;
            };
            (offer.song.clone(), shared, allowed, cached)
        };
        // For a shared song the host can have a better one than the guests' cache.
        if !shared().await {
            return;
        }
        let started = Instant::now();
        let wait = self.lookups.clone().acquire_owned();
        let Ok(Ok(permit)) = tokio::time::timeout(LOOKUP_TIME, wait).await else {
            return;
        };
        let (store, mode, may) = (store.clone(), req.mode, allowed.clone());
        let ended = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let _end = EndOnDrop(ended.clone());
        let found = tokio::task::spawn_blocking(move || {
            // Held until the file is let go, also when nobody waits any more.
            let _permit = permit;
            let active = || {
                !ended.load(std::sync::atomic::Ordering::Relaxed)
                    && started.elapsed() < LOOKUP_TIME
                    && may()
            };
            active()
                .then(|| saved(&store, &song, &active))
                .flatten()
                .filter(|grid| serves_guest(grid, mode))
                .filter(|grid| cached.is_none_or(|c| grid.model_frames() >= c.model_frames()))
        })
        .await;
        // The share can have ended while the store was read.
        let Ok(Some(grid)) = found else { return };
        if !allowed() || !shared().await {
            return;
        }
        if let Ok(mut s) = self.state.lock() {
            if let Some(offer) = s.offers.get_mut(&req.key) {
                offer.ready = Some((view.0, view.1, Some(grid)));
            }
        }
    }

    // Share immutable response chunks. Never block the body on analysis,
    // retry a range, or treat a dropped/partial response as a complete song.
    pub(super) fn capture(
        self: &Arc<Self>,
        device: &str,
        song: &Song,
        response: Response<Body>,
    ) -> Response<Body> {
        if !response.status().is_success() {
            return response;
        }
        let headers = response.headers();
        if response.status() == StatusCode::PARTIAL_CONTENT {
            let full = headers
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.strip_prefix("bytes 0-")?.split_once('/'))
                .is_some_and(|(end, len)| {
                    end.parse::<u64>()
                        .ok()
                        .and_then(|n| n.checked_add(1))
                        .is_some_and(|n| Some(n) == len.parse().ok())
                });
            if !full {
                return response;
            }
        }
        let ticket = self.state.lock().ok().and_then(|s| {
            s.offers
                .iter()
                .filter(|(_, o)| o.device == device && o.song.key == song.key && o.audio.is_none())
                .max_by_key(|(_, o)| o.created)
                .map(|(id, o)| (*id, o.guest.clone()))
        });
        let Some((ticket, guest)) = ticket else {
            return response;
        };
        if guest.as_ref().is_some_and(|allowed| !allowed()) {
            return response;
        }
        let budget = if guest.is_some() {
            &self.guest_budget
        } else {
            &self.budget
        }
        .clone();
        let idle = self.idle_budgets[usize::from(guest.is_some())].clone();
        let leased = self.leased(device);
        let first = if leased { &budget } else { &idle };
        let Ok(permits) = first.clone().try_acquire_many_owned(0) else {
            return response;
        };
        let expected = headers
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok()?.parse::<usize>().ok());
        let jobs = self.clone();
        let (parts, body) = response.into_parts();
        let audio = Some(Audio {
            chunks: vec![],
            permits,
            held: 0,
            leased,
        });
        let device = device.to_owned();
        let stream = futures_util::stream::unfold(
            (body.into_data_stream(), audio, 0usize),
            move |(mut body, mut audio, mut received)| {
                let jobs = jobs.clone();
                let budget = budget.clone();
                let idle = idle.clone();
                let device = device.clone();
                async move {
                    let Some(next) = body.next().await else {
                        if expected.is_none() {
                            jobs.complete(ticket, audio);
                        }
                        return None;
                    };
                    audio = audio.and_then(|mut a| {
                        let chunk = next.as_ref().ok()?;
                        let size = u32::try_from(chunk.len().checked_add(64)?).ok()?;
                        let from = if a.leased { &budget } else { &idle };
                        if let Ok(more) = from.clone().try_acquire_many_owned(size) {
                            a.permits.merge(more);
                        } else if !a.leased && jobs.leased(&device) {
                            // A view opened while the song was still loading.
                            a.permits = budget
                                .clone()
                                .try_acquire_many_owned(a.held.checked_add(size)?)
                                .ok()?;
                            a.leased = true;
                        } else {
                            return None;
                        }
                        a.held += size;
                        received += chunk.len();
                        a.chunks.push(chunk.clone());
                        Some(a)
                    });
                    // With Content-Length the HTTP writer need never poll EOF.
                    if expected == Some(received) {
                        jobs.complete(ticket, audio.take());
                    }
                    Some((next, (body, audio, received)))
                }
            },
        );
        Response::from_parts(parts, Body::from_stream(stream))
    }

    /// Whether a beat view of this device is waiting for something.
    fn leased(&self, device: &str) -> bool {
        self.state
            .lock()
            .is_ok_and(|s| s.views.get(device).is_some_and(|v| v.at.elapsed() < LEASE))
    }

    fn complete(self: &Arc<Self>, ticket: Uuid, audio: Option<Audio>) {
        let Some(audio) = audio.filter(|a| !a.chunks.is_empty()).map(Arc::new) else {
            return;
        };
        let Ok(mut s) = self.state.lock() else { return };
        let Some(offer) = s.offers.get_mut(&ticket) else {
            return;
        };
        if offer.audio.is_some()
            || offer
                .ready
                .as_ref()
                .is_some_and(|(_, _, g)| g.as_ref().is_some_and(Grid::accurate))
        {
            return;
        }
        let captured = Arc::downgrade(&audio);
        offer.audio = Some(audio);
        let jobs = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(300)).await;
            let Some(jobs) = jobs.upgrade() else { return };
            let Ok(mut s) = jobs.state.lock() else { return };
            if let Some(o) = s.offers.get_mut(&ticket) {
                if o.audio
                    .as_ref()
                    .is_some_and(|a| captured.ptr_eq(&Arc::downgrade(a)))
                {
                    o.audio = None;
                }
            }
        });
    }

    pub(crate) fn reset_target(
        &self,
        arguments: &Value,
        principal: burrata_service::Principal,
    ) -> Result<Source, burrata_service::CommandError> {
        use burrata_service::{CommandError, Principal};
        let invalid = || CommandError::invalid_argument("Choose a file for this song");
        let device = match crate::party::CALLER.try_with(Clone::clone) {
            Ok(d) if allowed(&d) => d.id,
            Err(_) if principal == Principal::Full => super::LOOPBACK_DEVICE.to_owned(),
            _ => return Err(invalid()),
        };
        let key = arguments["beatKey"]
            .as_str()
            .and_then(|k| Uuid::parse_str(k).ok())
            .ok_or_else(invalid)?;
        let s = self.state.lock().map_err(|_| invalid())?;
        s.offers
            .get(&key)
            .filter(|o| {
                o.device == device
                    && o.guest.is_none()
                    && o.created.elapsed() < super::SIGNED_TTL
                    && o.song.names_exact_audio()
            })
            .map(|o| o.song.source.clone())
            .ok_or_else(invalid)
    }

    pub(crate) fn command(
        self: &Arc<Self>,
        arguments: Value,
        principal: burrata_service::Principal,
        store: Arc<Store>,
    ) -> Result<Value, burrata_service::CommandError> {
        use burrata_service::{CommandError, ErrorCode, Principal};
        // The HTTP dispatcher installs this task-local after checking the
        // credential. Only the discovery listener lacks a paired device.
        let device = match crate::party::CALLER.try_with(Clone::clone) {
            Ok(d) if allowed(&d) => d.id,
            // The guest gate checked the switch; the ticket checks it again.
            Ok(d) if d.is_guest() => d.id,
            Err(_) if principal == Principal::Full => super::LOOPBACK_DEVICE.to_owned(),
            _ => {
                return Err(CommandError::new(
                    ErrorCode::TokenScopeDenied,
                    "Full access required",
                ))
            }
        };
        let req = serde_json::from_value(arguments)
            .map_err(|_| CommandError::new(ErrorCode::InvalidArgument, "Invalid beat request"))?;
        self.poll(device, req, store).map_err(|status| {
            CommandError::new(
                match status {
                    StatusCode::TOO_MANY_REQUESTS => ErrorCode::RateLimited,
                    StatusCode::NOT_FOUND => ErrorCode::NotFound,
                    _ => ErrorCode::Busy,
                },
                "Beat analysis unavailable",
            )
        })
    }

    fn poll(
        self: &Arc<Self>,
        device: String,
        req: Request,
        store: Arc<Store>,
    ) -> Result<Value, StatusCode> {
        let mut s = self
            .state
            .lock()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        s.views.retain(|_, v| v.at.elapsed() < LEASE);
        // A source read for a view that is gone is not kept.
        let State { offers, views, .. } = &mut *s;
        for (id, offer) in offers.iter_mut().filter(|(_, o)| o.fetched.is_some()) {
            if !views.values().any(|v| v.ticket == *id) && *id != req.key {
                offer.fetched = None;
            }
        }
        if req.mode == Mode::Off {
            if s.views
                .get(&device)
                .is_some_and(|v| v.client == req.client_id && v.ticket == req.key)
            {
                s.views.remove(&device);
            }
            return Ok(json!({"done":true}));
        }
        let guest = s
            .offers
            .get(&req.key)
            .is_some_and(|o| o.guest.is_some() && o.device == device);
        if !s.admit(&device, guest) {
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        let offer = s
            .offers
            .get(&req.key)
            .filter(|o| {
                o.device == device
                    && o.created.elapsed() < super::SIGNED_TTL
                    && o.guest.as_ref().is_none_or(|allowed| allowed())
            })
            .ok_or(StatusCode::NOT_FOUND)?;
        // Drop an earlier answer when the owner starts a new pass. An empty
        // answer for this client is final too, so a failed pass stops polling.
        let clock = store.beat_clock(&offer.song.source);
        let resetting = !guest && offer.beat_clock != clock;
        if let Some((client, mode, grid)) = offer
            .ready
            .as_ref()
            .filter(|(client, _, grid)| !resetting || (*client == req.client_id && grid.is_none()))
        {
            // Return a fallback for the lifetime of this view. A later play
            // can reuse the same signed URL and retry with more memory.
            if (*client == req.client_id && *mode == req.mode)
                || (req.mode == Mode::Light && grid.is_some())
                || (offer.audio.is_none()
                    && matches!(offer.song.source, Source::Stream { .. })
                    && *mode == req.mode
                    && grid.is_some())
            {
                let answer = json!({"done":true,"beatGrid":grid});
                if s.views
                    .get(&device)
                    .is_some_and(|v| v.client == req.client_id)
                {
                    s.views.remove(&device);
                }
                return Ok(answer);
            }
        }
        let song = offer.song.clone();
        let audio = offer.audio.clone();
        let fetched = offer.fetched.clone();
        let guard = offer.guest.clone();
        let (ready_input, counted) = (offer.input_ready(), offer.counted);
        // A guest job needs audio: there is no saved answer to look up.
        let waiting = match &guard {
            Some(_) => !ready_input,
            None => {
                matches!(song.source, Source::Stream { .. })
                    && audio.is_none()
                    && fetched.is_none()
                    && offer.checked == Some(req.mode)
            }
        };
        // A second tab waits for the first one instead of cancelling its analysis.
        if s.views
            .get(&device)
            .is_some_and(|v| v.client != req.client_id)
        {
            return Ok(json!({"done":false}));
        }
        let since = s
            .views
            .get(&device)
            .filter(|v| v.ticket == req.key)
            .map_or_else(Instant::now, |v| v.since);
        if guard.is_some()
            && ready_input
            && s.pending(true)
                .filter(|(d, v)| **d != device && v.since < since)
                .count()
                >= GUEST_QUEUE
        {
            s.views.remove(&device);
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        if resetting {
            if let Some(offer) = s.offers.get_mut(&req.key) {
                offer.ready = None;
                offer.beat_clock = clock;
            }
        }
        s.views.insert(
            device.clone(),
            Lease {
                ticket: req.key,
                client: req.client_id,
                mode: req.mode,
                at: Instant::now(),
                since,
            },
        );
        if waiting {
            self.fetch(&mut s, &device, &req, since)?;
        }
        if s.running || waiting {
            return Ok(json!({"done":false}));
        }
        if let Some(allowed) = guard {
            // One guest song at a time, the longest waiting first, and none while
            // a device of the host's is waiting.
            if s.guest_running
                || s.pending(false).next().is_some()
                || s.pending(true)
                    .any(|(d, v)| *d != device && v.since < since)
            {
                return Ok(json!({"done":false}));
            }
            if !counted {
                if !count(
                    &mut s.guest_songs,
                    &device,
                    GUEST_SONG_WINDOW,
                    GUEST_SONGS,
                    256,
                ) {
                    s.views.remove(&device);
                    return Err(StatusCode::TOO_MANY_REQUESTS);
                }
                if let Some(o) = s.offers.get_mut(&req.key) {
                    o.counted = true;
                }
            }
            s.guest_running = true;
            if self
                .start_guest(device, req, song, (audio, fetched), allowed)
                .is_err()
            {
                s.guest_running = false;
                return Err(StatusCode::SERVICE_UNAVAILABLE);
            }
            return Ok(json!({"done":false}));
        }
        s.running = true;
        let jobs = self.clone();
        let result = std::thread::Builder::new()
            .name("web-beats".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                let active = || jobs.state.lock().is_ok_and(|s| s.active(&device, &req));
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if !burrata_engine::stream_ahead::lower_priority() || !active() {
                        return None;
                    }
                    let input = served(audio.as_deref(), fetched.as_deref());
                    analyze(&store, &song, input, req.mode, &active)
                }))
                .ok()
                .flatten();
                if let Ok(mut s) = jobs.state.lock() {
                    s.running = false;
                    if s.active(&device, &req) && store.beat_clock(&song.source) == clock {
                        if let Some(o) = s.offers.get_mut(&req.key) {
                            o.checked = Some(req.mode);
                            if result.is_some()
                                || audio.is_some()
                                || fetched.is_some()
                                || matches!(song.source, Source::RegisteredAsset { .. })
                            {
                                o.ready = Some((req.client_id, req.mode, result));
                                o.fetched = None;
                                if req.mode.model_context().is_some() {
                                    o.audio = None;
                                }
                            }
                        }
                    }
                }
            });
        if result.is_err() {
            s.running = false;
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        Ok(json!({"done":false}))
    }
}

impl Jobs {
    /// Read the source of a waiting view's song once, so that its beats do not
    /// have to wait until the browser has loaded the last byte.
    fn fetch(
        self: &Arc<Self>,
        s: &mut State,
        device: &str,
        req: &Request,
        since: Instant,
    ) -> Result<(), StatusCode> {
        let (Some(limit), Ok(runtime)) =
            (self.spool.clone(), tokio::runtime::Handle::try_current())
        else {
            return Ok(());
        };
        let Some(offer) = s.offers.get(&req.key) else {
            return Ok(());
        };
        let Some(remote) = offer.song.remote.clone() else {
            return Ok(());
        };
        let (guest, counted) = (offer.guest.is_some(), offer.counted);
        if offer.fetch_failed || since.elapsed() < FETCH_AFTER || s.fetching[usize::from(guest)] {
            return Ok(());
        }
        if guest && !counted {
            if !count(
                &mut s.guest_songs,
                device,
                GUEST_SONG_WINDOW,
                GUEST_SONGS,
                256,
            ) {
                s.views.remove(device);
                return Err(StatusCode::TOO_MANY_REQUESTS);
            }
            if let Some(o) = s.offers.get_mut(&req.key) {
                o.counted = true;
            }
        }
        s.fetching[usize::from(guest)] = true;
        let (jobs, device, req) = (self.clone(), device.to_owned(), req.clone());
        runtime.spawn(async move {
            let left = async {
                loop {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    let watched = jobs.state.lock().is_ok_and(|s| {
                        s.active(&device, &req)
                            && s.offers
                                .get(&req.key)
                                .is_some_and(|o| o.guest.as_ref().is_none_or(|allowed| allowed()))
                    });
                    if !watched {
                        break;
                    }
                }
            };
            // `None`: nobody waits any more. A later view may start again.
            let read = tokio::select! {
                () = left => None,
                read = tokio::time::timeout(FETCH_TIME, remote.spool(&limit)) =>
                    Some(read.ok().flatten().map(Arc::new)),
            };
            let kept = read.as_ref().and_then(|r| r.as_ref().map(Arc::downgrade));
            if let Ok(mut s) = jobs.state.lock() {
                s.fetching[usize::from(guest)] = false;
                if let (Some(read), Some(o)) = (read, s.offers.get_mut(&req.key)) {
                    o.fetch_failed = read.is_none();
                    o.fetched = read;
                }
            }
            let Some(kept) = kept else { return };
            tokio::time::sleep(Duration::from_secs(300)).await;
            if let Ok(mut s) = jobs.state.lock() {
                if let Some(o) = s.offers.get_mut(&req.key) {
                    if o.fetched
                        .as_ref()
                        .is_some_and(|f| kept.ptr_eq(&Arc::downgrade(f)))
                    {
                        o.fetched = None;
                    }
                }
            }
        });
        Ok(())
    }

    fn start_guest(
        self: &Arc<Self>,
        device: String,
        req: Request,
        song: Song,
        (audio, fetched): (Option<Arc<Audio>>, Option<Arc<Spooled>>),
        allowed: Guard,
    ) -> std::io::Result<()> {
        let jobs = self.clone();
        std::thread::Builder::new()
            .name("guest-beats".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                // Set once the job was told to stop: skipped, left, switched off
                // or the host needs the analyser. A later poll may start again.
                let stopped = std::cell::Cell::new(false);
                let active = || {
                    let go = !stopped.get()
                        && !beat_detection::host_waiting()
                        && allowed()
                        && jobs.state.lock().is_ok_and(|s| s.active(&device, &req));
                    stopped.set(!go);
                    go
                };
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if !burrata_engine::stream_ahead::lower_priority() || !active() {
                        return None;
                    }
                    let Some(_slot) = beat_detection::idle_slot() else {
                        stopped.set(true);
                        return None;
                    };
                    beat_detection::in_background(|| {
                        let input = match &song.file {
                            Some(path) => Some(Input::File(path)),
                            None => served(audio.as_deref(), fetched.as_deref()),
                        };
                        analyze_guest(&song, input?, req.mode, &active)
                    })
                }))
                .ok()
                .flatten();
                active();
                if let Ok(mut s) = jobs.state.lock() {
                    s.guest_running = false;
                    if !stopped.get() {
                        if let Some(grid) = &result {
                            s.guest_cache.put(&song, grid);
                        }
                        if let Some(o) = s.offers.get_mut(&req.key) {
                            o.ready = Some((req.client_id, req.mode, result));
                            o.audio = None;
                            o.fetched = None;
                        }
                    }
                }
            })
            .map(drop)
    }
}

/// Make room by dropping the oldest offer of a kind that no view is watching.
fn evict(s: &mut State, kind: impl Fn(&Offer) -> bool) -> bool {
    let oldest = s
        .offers
        .iter()
        .filter(|(id, o)| {
            kind(o)
                && !s
                    .views
                    .values()
                    .any(|v| v.ticket == **id && v.at.elapsed() < LEASE)
        })
        .min_by_key(|(_, o)| o.created)
        .map(|(id, _)| *id);
    oldest.and_then(|id| s.offers.remove(&id)).is_some()
}

/// What to decode: the bytes the browser got, else the source they come from.
fn served<'a>(audio: Option<&'a Audio>, fetched: Option<&'a Spooled>) -> Option<Input<'a>> {
    audio
        .map(Input::Served)
        .or(fetched.map(|source| Input::File(source.path())))
}

/// A guest's beats: from the served audio only, with no store to read or write.
fn analyze_guest(song: &Song, input: Input, mode: Mode, active: &dyn Fn() -> bool) -> Option<Grid> {
    if stream_analysis::available_mib().is_some_and(|n| n < 512) {
        return None;
    }
    let source = matches!(input, Input::File(_));
    let pcm = decode(song, input, active)?;
    let mut grid = match guest_context(mode) {
        Some(limit) => beat_detection::whole_grid(&pcm, limit, active),
        None => burrata_providers::media::beat_grid_while(&pcm, active),
    }?;
    grid.levels = burrata_engine::beat_levels::curve(&pcm);
    // A converted file starts later by the encoder's priming, as for devices.
    if song.aac && source {
        shift(&mut grid, 1024. * 1000. / 48000.)
    }
    grid.validate(song.duration).ok()?;
    active().then_some(grid)
}

/// The host's best saved beats of exactly this audio, on the clock of what the
/// browser gets. Computes nothing.
fn saved(store: &Store, song: &Song, active: &dyn Fn() -> bool) -> Option<Grid> {
    let served = |mut grid: Grid| {
        if song.aac {
            shift(&mut grid, 1024. * 1000. / 48000.)
        }
        grid
    };
    let identity = match &song.source {
        Source::RegisteredAsset {
            asset_id,
            file_hash,
            ..
        } => {
            return stream_analysis::saved_registered_grid(store, asset_id, file_hash, active)
                .map(served)
        }
        Source::Stream { .. } => song.source.cache_identity().ok()?,
    };
    let read = |ns: &str, key: &str| store.read_analysis_cache_record(ns, key).ok().flatten();
    let native = store
        .beat_clock(&song.source)
        .is_none()
        .then(|| read("stream-analysis-v2", &identity))
        .flatten()
        .and_then(|v| serde_json::from_value::<WholeTrackAnalysis>(v).ok())
        .filter(|a| {
            a.validate().is_ok()
                && a.resource == song.source
                && (a.duration_seconds - song.duration).abs() < 0.1
        })
        .and_then(|a| a.beat_grid)
        .map(served);
    let web = read(CACHE, &song.cache_key(store))
        .and_then(|v| serde_json::from_value::<Grid>(v).ok())
        .filter(|g| g.validate(song.duration).is_ok());
    // Found by another device of the owner.
    let synced = store
        .synced_beats(&song.source, |found| (found - song.duration).abs() < 0.1)
        .map(served);
    stream_analysis::best_saved_grid([native, web, synced].into_iter().flatten())
}

fn analyze(
    store: &Store,
    song: &Song,
    input: Option<Input>,
    mode: Mode,
    active: &dyn Fn() -> bool,
) -> Option<Grid> {
    let model = mode.model_context();
    if let Source::RegisteredAsset {
        asset_id: id,
        file_hash,
        ..
    } = &song.source
    {
        if &store.get_asset_by_id(id).ok()??.hash != file_hash {
            return None;
        }
        let mut grid = stream_analysis::registered_grid(store, id, model, active)?;
        if song.aac {
            shift(&mut grid, 1024. * 1000. / 48000.)
        }
        return Some(grid);
    }
    let _slot = beat_detection::song_slot(active)?;
    let clock = store.beat_clock(&song.source);
    let best = saved(store, song, active);
    if best
        .as_ref()
        .is_some_and(|g| model.is_none_or(|n| beat_detection::sufficient(g, n)))
    {
        return best;
    }
    let input = input?;
    let source = matches!(input, Input::File(_));
    if stream_analysis::available_mib().is_some_and(|n| n < 384) {
        return best;
    }
    let pcm = decode(song, input, active)?;
    let mut grid = if let Some(limit) = model {
        beat_detection::whole_grid(&pcm, limit, active)
    } else {
        burrata_providers::media::beat_grid_while(&pcm, active)
    }?;
    grid.levels = burrata_engine::beat_levels::curve(&pcm);
    if !active() {
        return None;
    }
    // The source has no encoder priming, the converted copy the browser plays has.
    if song.aac && source {
        shift(&mut grid, 1024. * 1000. / 48000.)
    }
    grid.validate(song.duration).ok()?;
    if best
        .as_ref()
        .is_some_and(|g| g.model_frames() > grid.model_frames())
    {
        return best;
    }
    // A source that is not proven to be the song only shows its beat while it plays.
    if !song.source.is_playback_only() {
        let _ =
            store.write_analysis_cache_record(CACHE, &song.cache_key_at(clock), &json!(grid), None);
        // For the owner's other devices, on the clock of the source.
        let mut own = grid.clone();
        own.levels = None;
        if song.aac {
            shift(&mut own, -1024. * 1000. / 48000.);
        }
        if song.names_exact_audio() && own.first_beat_ms >= 0. {
            let _ = store.offer_current_beats(&song.source, clock, song.duration, &own);
        }
    }
    Some(grid)
}

fn shift(grid: &mut Grid, ms: f64) {
    if let Some(levels) = grid.levels.as_mut() {
        levels.start_ms += ms;
    }
    grid.first_beat_ms += ms;
    if let Some(v) = grid.downbeat_offset_ms.as_mut() {
        *v += ms;
    }
    for section in &mut grid.sections {
        section.start_ms += ms;
    }
}

// Decode exactly the served rendition, including WebM pre-skip or fMP4
// priming. The subprocess inherits the worker's priority on Linux.
enum Input<'a> {
    Served(&'a Audio),
    File(&'a std::path::Path),
}

fn decode(song: &Song, input: Input, active: &dyn Fn() -> bool) -> Option<Vec<f32>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    runtime.block_on(decode_async(song, input, active))
}

async fn decode_async(
    song: &Song,
    source: Input<'_>,
    active: &dyn Fn() -> bool,
) -> Option<Vec<f32>> {
    use std::process::Stdio;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut command = tokio::process::Command::new(&song.ffmpeg);
    burrata_providers::tools::configure_no_console_tokio(&mut command);
    let (protocol, from) = match &source {
        Input::Served(_) => ("pipe", std::ffi::OsStr::new("pipe:0")),
        Input::File(path) => ("file,pipe", path.as_os_str()),
    };
    let mut child = command
        .args([
            "-nostdin",
            "-v",
            "error",
            "-threads",
            "1",
            "-protocol_whitelist",
            protocol,
            "-format_whitelist",
            super::INPUT_FORMATS,
            "-i",
        ])
        .arg(from)
        .args(["-vn", "-ac", "1", "-ar", "22050", "-f", "f32le", "pipe:1"])
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut input = child.stdin.take()?;
    let mut output = child.stdout.take()?;
    let write = async move {
        if let Input::Served(audio) = source {
            for chunk in &audio.chunks {
                input.write_all(chunk).await?;
            }
        }
        input.shutdown().await
    };
    let read = async move {
        let mut pcm = Vec::with_capacity(((song.duration + 1.) * 22050.) as usize);
        let mut buf = [0u8; 16384];
        let mut used = 0;
        loop {
            let n = output.read(&mut buf[used..]).await?;
            if n == 0 {
                break;
            }
            used += n;
            pcm.extend(
                buf[..used]
                    .chunks_exact(4)
                    .map(|c| f32::from_le_bytes(c.try_into().unwrap())),
            );
            if pcm.len() > ((song.duration + 1.) * 22050.) as usize {
                return Err(std::io::ErrorKind::InvalidData.into());
            }
            buf.copy_within(used / 4 * 4..used, 0);
            used %= 4;
        }
        Ok(pcm)
    };
    let cancel = async {
        let start = Instant::now();
        while active() && start.elapsed() < Duration::from_secs(90) {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    tokio::select! {
        _=cancel=>None,
        result=async{tokio::try_join!(write,read,child.wait())}=>{
            let (_,pcm,status)=result.ok()?;
            (status.success() && (pcm.len() as f64/22050.-song.duration).abs()<=1.).then_some(pcm)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ffmpeg_args, Container, Target};
    use super::*;
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

    fn fixture() -> Plan {
        Plan {
            beats: Some(Source::Stream {
                recording_id: "example".into(),
                provider: "youtube".into(),
                source_identity_sha256: "a".repeat(64),
                audio_variant_sha256: None,
                playback_only: false,
            }),
            analysis_source_id: None,
            origin: Origin::File("fixture.flac".into()),
            ffmpeg: "ffmpeg".into(),
            direct: Some(Container::Flac),
            range: None,
            duration: Some(12.),
            gain_db: None,
            candidate: None,
            aac: None,
        }
    }

    #[test]
    fn native_cache_supplies_the_served_clock_without_a_decoder() {
        use burrata_core::analysis_model::{ANALYZER_VERSION, SCHEMA_VERSION};
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(
            &dir.path().join("catalog.sqlite"),
            crate::hooks::store_hooks(),
        )
        .unwrap();
        let plan = fixture();
        let original = Song::from_plan(&plan, Format::Auto).unwrap();
        let aac = Song::from_plan(&plan, Format::Aac).unwrap();
        let mut grid = Grid {
            method: Some(Grid::MODEL.into()),
            version: 4,
            first_beat_ms: 250.,
            beats_per_bar: 4,
            downbeat_offset_ms: None,
            downbeat_confidence: 0.,
            beat_count: 3,
            sections: vec![],
            beat_deltas_ms: vec![500, 500],
            levels: None,
        };
        let native = WholeTrackAnalysis {
            schema_version: SCHEMA_VERSION,
            analyzer_version: ANALYZER_VERSION.into(),
            resource: original.source.clone(),
            duration_seconds: 12.,
            scope: "wholeTrack".into(),
            coverage: 1.,
            measured_at: "2026-01-01T00:00:00Z".into(),
            bpm: None,
            key: None,
            waveform: None,
            beat_grid: Some(grid.clone()),
        };
        store
            .write_analysis_cache_record(
                "stream-analysis-v2",
                &original.source.cache_identity().unwrap(),
                &json!(native),
                None,
            )
            .unwrap();
        assert_eq!(
            analyze(&store, &original, None, Mode::Accurate, &|| true),
            Some(grid.clone())
        );
        shift(&mut grid, 1024. * 1000. / 48000.);
        assert_eq!(
            analyze(&store, &aac, None, Mode::Accurate, &|| true),
            Some(grid)
        );
        let mut changed = original;
        if let Source::Stream {
            audio_variant_sha256,
            ..
        } = &mut changed.source
        {
            *audio_variant_sha256 = Some("b".repeat(64));
        }
        assert!(analyze(&store, &changed, None, Mode::Light, &|| true).is_none());
    }

    #[tokio::test]
    async fn browser_reset_uses_the_owners_exact_ticket_even_with_a_different_native_cache() {
        use burrata_core::analysis_model::{
            stream_source_identity_digest, ANALYZER_VERSION, SCHEMA_VERSION,
        };
        use burrata_service::{CallCtx, Handler, Principal};
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::DaemonConfig::new(root.path().join("data"));
        config.use_memory_credentials();
        config.start_playback = false;
        let daemon = crate::start(config).await.unwrap();
        let service = &daemon.service;
        let store = &service.ctx.store;
        let jobs = &service.stream.beats;
        let call = CallCtx {
            principal: Principal::Full,
            dry_run: false,
            idempotency_key: None,
        };
        let spec = burrata_service::catalog::registry()
            .lookup("detect_beat_again")
            .unwrap();
        for native in [false, true] {
            let track = burrata_core::models::Track {
                id: format!("youtube:song{native}"),
                provider: "youtube".into(),
                provider_id: format!("song{native}"),
                artist: "Test".into(),
                title: "Fixture".into(),
                duration_seconds: Some(12.),
                ..Default::default()
            };
            let source = |variant: &str| Source::Stream {
                recording_id: track.id.clone(),
                provider: "youtube".into(),
                source_identity_sha256: stream_source_identity_digest(
                    "youtube",
                    &track.provider_id,
                )
                .unwrap(),
                audio_variant_sha256: Some(variant.repeat(64)),
                playback_only: false,
            };
            let mut plan = fixture();
            plan.beats = Some(source("b"));
            let song = Song::from_plan(&plan, Format::Auto).unwrap();
            let key = jobs
                .offer(super::super::LOOPBACK_DEVICE.into(), song.clone(), None)
                .unwrap();
            let other = jobs.offer("other".into(), song.clone(), None).unwrap();
            let grid = planted(4);
            store
                .write_analysis_cache_record(CACHE, &song.cache_key(store), &json!(grid), None)
                .unwrap();
            store.offer_beats(&song.source, 12., &grid).unwrap();
            let id = source("a").cache_identity().unwrap();
            if native {
                let record = WholeTrackAnalysis {
                    schema_version: SCHEMA_VERSION,
                    analyzer_version: ANALYZER_VERSION.into(),
                    resource: source("a"),
                    duration_seconds: 12.,
                    scope: "wholeTrack".into(),
                    coverage: 1.,
                    measured_at: "2026-01-01T00:00:00Z".into(),
                    bpm: None,
                    key: None,
                    waveform: None,
                    beat_grid: Some(grid.clone()),
                };
                store
                    .write_analysis_cache_record("stream-analysis-v2", &id, &json!(record), None)
                    .unwrap();
            }
            assert!(service
                .call(spec, json!({"track":track,"beatKey":other}), &call)
                .await
                .is_err());
            assert!(service
                .call(
                    spec,
                    json!({"track":track,"beatKey":key,"audioVariantSha256":"a".repeat(64)}),
                    &call
                )
                .await
                .is_err());
            assert_eq!(saved(store, &song, &|| true), Some(grid.clone()));
            let args = json!({"track":track,"beatKey":key});
            service.call(spec, args, &call).await.unwrap();
            assert!(store.beat_clock(&song.source).is_some());
            assert!(store.beat_clock(&source("a")).is_none());
            assert_eq!(
                store
                    .read_analysis_cache_record("stream-analysis-v2", &id)
                    .unwrap()
                    .is_some(),
                native
            );
            assert!(store
                .offer_current_beats(&song.source, None, 12., &grid)
                .is_err());
            assert!(saved(store, &song, &|| true).is_none());
        }
        daemon.shutdown().await;
    }

    #[test]
    fn owner_reset_ignores_a_ready_ticket_and_reports_an_empty_result_once() {
        let (_dir, store) = test_store();
        let song = Song::from_plan(&fixture(), Format::Auto).unwrap();
        store.reset_beats(&song.source, "tap", false).unwrap();
        let jobs = Arc::new(Jobs::default());
        let key = jobs.offer("owner".into(), song, None).unwrap();
        let client_id = Uuid::new_v4();
        let poll = || {
            jobs.poll(
                "owner".into(),
                Request {
                    key,
                    client_id,
                    mode: Mode::Light,
                },
                store.clone(),
            )
            .unwrap()
        };
        {
            let mut s = jobs.state.lock().unwrap();
            s.running = true;
            s.offers.get_mut(&key).unwrap().ready =
                Some((Uuid::new_v4(), Mode::Light, Some(planted(4))));
        }
        assert_eq!(poll(), json!({"done":false}));
        jobs.state
            .lock()
            .unwrap()
            .offers
            .get_mut(&key)
            .unwrap()
            .ready = Some((client_id, Mode::Light, None));
        assert_eq!(poll(), json!({"done":true,"beatGrid":null}));
    }

    #[test]
    fn only_finite_songs_and_distinct_renditions() {
        let mut plan = fixture();
        let get = |p: &Plan, fmt| Song::from_plan(p, fmt).map(|s| s.key);
        assert_ne!(get(&plan, Format::Auto), get(&plan, Format::Opus));
        assert_ne!(get(&plan, Format::Aac), get(&plan, Format::Opus));
        for duration in [None, Some(f64::NAN), Some(7.), Some(901.)] {
            plan.duration = duration;
            assert!(get(&plan, Format::Auto).is_none());
        }
        plan.duration = Some(60.);
        plan.range = Some((1., 61.));
        assert!(get(&plan, Format::Auto).is_none());
    }

    #[test]
    fn lease_bound_to_device_and_view_and_rate_limited() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(
            Store::open(
                &dir.path().join("catalog.sqlite"),
                crate::hooks::store_hooks(),
            )
            .unwrap(),
        );
        let jobs = Arc::new(Jobs::default());
        let key = jobs
            .offer(
                "owner".into(),
                Song::from_plan(&fixture(), Format::Auto).unwrap(),
                None,
            )
            .unwrap();
        let id = Uuid::new_v4();
        let request = |client_id, mode| Request {
            key,
            client_id,
            mode,
        };
        let poll = |d: &str, c, m| jobs.poll(d.to_owned(), request(c, m), store.clone());
        assert_eq!(poll("other", id, Mode::Light), Err(StatusCode::NOT_FOUND));
        // Occupied worker: polls never create queued work.
        jobs.state.lock().unwrap().running = true;
        assert_eq!(
            poll("owner", id, Mode::Light).unwrap(),
            json!({"done":false})
        );
        poll("owner", Uuid::new_v4(), Mode::Off).unwrap();
        let active = || {
            jobs.state
                .lock()
                .unwrap()
                .active("owner", &request(id, Mode::Light))
        };
        assert!(active());
        // A second tab waits; it takes over once the first one is gone.
        let second = Uuid::new_v4();
        assert_eq!(
            poll("owner", second, Mode::Light).unwrap(),
            json!({"done":false})
        );
        assert!(active());
        poll("owner", id, Mode::Off).unwrap();
        assert!(!active());
        poll("owner", second, Mode::Light).unwrap();
        assert!(jobs
            .state
            .lock()
            .unwrap()
            .active("owner", &request(second, Mode::Light)));
        poll("owner", second, Mode::Off).unwrap();
        for _ in 0..57 {
            poll("owner", id, Mode::Light).unwrap();
        }
        assert_eq!(
            poll("owner", id, Mode::Light),
            Err(StatusCode::TOO_MANY_REQUESTS)
        );
        jobs.state
            .lock()
            .unwrap()
            .views
            .get_mut("owner")
            .unwrap()
            .at -= LEASE;
        assert!(!active());
        assert!(serde_json::from_value::<Request>(
            json!({"key":key,"clientId":id,"mode":"accurate","url":"https://secret.invalid"})
        )
        .is_err());
    }

    #[tokio::test]
    async fn tee_keeps_only_complete_owner_responses() {
        let jobs = Arc::new(Jobs::default());
        let song = Song::from_plan(&fixture(), Format::Auto).unwrap();
        let key = jobs.offer("owner".into(), song.clone(), None).unwrap();
        for (device, range, kept) in [
            ("other", "bytes 0-2/3", false),
            ("owner", "bytes 1-3/4", false),
            ("owner", "bytes 0-2/4", false),
            ("owner", "bytes 0-2/3", true),
        ] {
            let body = Response::builder()
                .status(206)
                .header(header::CONTENT_RANGE, range)
                .body(Body::from("abc"))
                .unwrap();
            let response = jobs.capture(device, &song, body);
            assert_eq!(
                axum::body::to_bytes(response.into_body(), 4).await.unwrap(),
                "abc"
            );
            assert_eq!(
                jobs.state.lock().unwrap().offers[&key].audio.is_some(),
                kept
            );
        }
    }

    /// Stream `chunks` MiB through a capture; `open` runs after the first one.
    async fn streamed(jobs: &Arc<Jobs>, song: &Song, chunks: usize, open: impl FnOnce()) {
        let chunk = bytes::Bytes::from(vec![0u8; 1024 * 1024]);
        let body = Body::from_stream(futures_util::stream::iter(
            std::iter::repeat_n(chunk, chunks).map(Ok::<_, std::io::Error>),
        ));
        let mut served = jobs
            .capture("owner", song, Response::new(body))
            .into_body()
            .into_data_stream();
        let mut open = Some(open);
        let mut total = 0;
        while let Some(next) = served.next().await {
            total += next.unwrap().len();
            if let Some(open) = open.take() {
                open();
            }
        }
        assert_eq!(total, chunks * 1024 * 1024);
    }

    #[tokio::test]
    async fn whole_songs_are_retained_only_for_a_leased_view() {
        let jobs = Arc::new(Jobs::default());
        let song = Song::from_plan(&fixture(), Format::Auto).unwrap();
        let retained = |jobs: &Jobs, key: Uuid| {
            jobs.state.lock().unwrap().offers[&key]
                .audio
                .as_ref()
                .map_or(0, |a| a.chunks.iter().map(bytes::Bytes::len).sum::<usize>())
        };
        let watch = |jobs: &Jobs, key: Uuid| {
            jobs.state.lock().unwrap().views.insert(
                "owner".into(),
                Lease {
                    ticket: key,
                    client: key,
                    mode: Mode::Light,
                    at: Instant::now(),
                    since: Instant::now(),
                },
            );
        };

        // Nobody watches: a long song is served whole and nothing is kept.
        let key = jobs.offer("owner".into(), song.clone(), None).unwrap();
        streamed(&jobs, &song, 20, || {}).await;
        assert_eq!(retained(&jobs, key), 0);
        assert_eq!(jobs.idle_budgets[0].available_permits(), IDLE_BUDGET);
        assert_eq!(jobs.budget.available_permits(), CAPTURE_BUDGET);
        // Its source is then read for a view that opens later.
        assert!(!jobs.state.lock().unwrap().offers[&key].input_ready());

        // A short one still fits the small budget.
        streamed(&jobs, &song, 4, || {}).await;
        assert_eq!(retained(&jobs, key), 4 * 1024 * 1024);
        assert_eq!(jobs.budget.available_permits(), CAPTURE_BUDGET);

        // With a view open before, or while, the song loads it is all kept.
        for late in [false, true] {
            let key = jobs.offer("owner".into(), song.clone(), None).unwrap();
            jobs.state.lock().unwrap().views.clear();
            if !late {
                watch(&jobs, key);
            }
            let opening = jobs.clone();
            streamed(&jobs, &song, 20, move || {
                if late {
                    watch(&opening, key);
                }
            })
            .await;
            assert_eq!(retained(&jobs, key), 20 * 1024 * 1024, "late: {late}");
        }
    }

    fn test_store() -> (tempfile::TempDir, Arc<Store>) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(
            &dir.path().join("catalog.sqlite"),
            crate::hooks::store_hooks(),
        )
        .unwrap();
        (dir, Arc::new(store))
    }

    /// A guest ticket for a song served from `file` (or from a stream).
    fn guest_offer(jobs: &Jobs, device: &str, file: Option<PathBuf>, on: &Arc<AtomicBool>) -> Uuid {
        let mut song = Song::from_plan(&fixture(), Format::Auto).unwrap();
        song.file = file;
        let on = on.clone();
        jobs.offer(device.into(), song, Some(Arc::new(move || on.load(SeqCst))))
            .unwrap()
    }

    fn ask(
        jobs: &Arc<Jobs>,
        store: &Arc<Store>,
        device: &str,
        key: Uuid,
        mode: Mode,
    ) -> Result<Value, StatusCode> {
        // One view per ticket, as the page does.
        let request = Request {
            key,
            client_id: key,
            mode,
        };
        jobs.poll(device.into(), request, store.clone())
    }

    fn wait_idle(jobs: &Jobs) {
        for _ in 0..600 {
            if !jobs.state.lock().unwrap().guest_running {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the guest job did not stop");
    }

    fn clicks(dir: &std::path::Path) -> Option<PathBuf> {
        let path = dir.join("click.flac");
        let status = Command::new("ffmpeg")
            .args(["-nostdin", "-v", "error", "-f", "lavfi", "-i"])
            .arg(r"aevalsrc=if(lt(mod(t+0.25\,0.5)\,0.02)\,sin(2*PI*1000*t)\,0):s=44100:d=12")
            .arg(&path)
            .status()
            .ok()?;
        status.success().then_some(path)
    }

    #[test]
    fn a_source_matched_by_names_only_shows_its_beat_but_stores_nothing() {
        let (dir, store) = test_store();
        let Some(path) = clicks(dir.path()) else {
            return;
        };
        for only in [true, false] {
            let mut plan = fixture();
            if let Some(Source::Stream { playback_only, .. }) = &mut plan.beats {
                *playback_only = only;
            }
            let song = Song::from_plan(&plan, Format::Auto).unwrap();
            let grid = analyze(
                &store,
                &song,
                Some(Input::File(&path)),
                Mode::Light,
                &|| true,
            );
            assert!(grid.is_some());
            let stored = store.read_analysis_cache_record(CACHE, &song.key).unwrap();
            assert_eq!(stored.is_none(), only);
        }
    }

    #[tokio::test]
    async fn a_guest_never_sees_the_hosts_saved_analysis() {
        let (dir, store) = test_store();
        let Some(path) = clicks(dir.path()) else {
            return;
        };
        let audio = bytes::Bytes::from(std::fs::read(&path).unwrap());
        // What the host saved for this very audio: a tempo the clicks do not have.
        let planted = Grid {
            method: Some(Grid::MODEL.into()),
            version: 4,
            first_beat_ms: 100.,
            beats_per_bar: 4,
            downbeat_offset_ms: None,
            downbeat_confidence: 0.,
            beat_count: 3,
            sections: vec![],
            beat_deltas_ms: vec![900, 900],
            levels: None,
        };
        // Served from a stream: the guest has only what it was sent.
        let mut song = Song::from_plan(&fixture(), Format::Auto).unwrap();
        song.file = None;
        store
            .write_analysis_cache_record(CACHE, &song.key, &json!(planted), None)
            .unwrap();
        let on = Arc::new(AtomicBool::new(true));
        let mut answers = vec![];
        for (device, guest) in [("owner", None), ("guest", Some(on.clone()))] {
            let jobs = Arc::new(Jobs::default());
            let guard = guest.map(|on| -> Guard { Arc::new(move || on.load(SeqCst)) });
            let key = jobs.offer(device.into(), song.clone(), guard).unwrap();
            let body = Response::new(Body::from(audio.clone()));
            let response = jobs.capture(device, &song, body);
            axum::body::to_bytes(response.into_body(), audio.len())
                .await
                .unwrap();
            let mut answer = Value::Null;
            for asked in 0..100 {
                answer = ask(&jobs, &store, device, key, Mode::Light).unwrap();
                if answer["done"] == true {
                    break;
                }
                // A device may ask 60 times a minute.
                tokio::time::sleep(Duration::from_millis(if asked < 30 { 50 } else { 1_100 }))
                    .await;
            }
            answers.push(answer);
        }
        assert_eq!(answers[0]["beatGrid"], json!(planted));
        let fresh: Grid = serde_json::from_value(answers[1]["beatGrid"].clone()).unwrap();
        assert!(
            (fresh.beat_deltas_ms[0] as i64 - 500).abs() < 40,
            "{fresh:?}"
        );
        // The guest wrote nothing either.
        assert_eq!(
            store.read_analysis_cache_record(CACHE, &song.key).unwrap(),
            Some(json!(planted))
        );
    }

    fn planted(version: u32) -> Grid {
        Grid {
            method: Some(Grid::MODEL.into()),
            version,
            first_beat_ms: 100.,
            beats_per_bar: 4,
            downbeat_offset_ms: None,
            downbeat_confidence: 0.,
            beat_count: 3,
            sections: vec![],
            beat_deltas_ms: vec![900, 900],
            levels: None,
        }
    }

    async fn guest_poll(jobs: &Arc<Jobs>, store: &Arc<Store>, key: Uuid, mode: Mode) -> Value {
        let request = Request {
            key,
            client_id: key,
            mode,
        };
        jobs.find_guest_answer("guest", &request, store).await;
        ask(jobs, store, "guest", key, mode).unwrap()
    }

    #[tokio::test]
    async fn saved_beats_answer_a_guest_only_while_the_song_is_shared() {
        let (_dir, store) = test_store();
        let on = Arc::new(AtomicBool::new(true));
        for format in [Format::Auto, Format::Aac] {
            let song = Song::from_plan(&fixture(), format).unwrap();
            store
                .write_analysis_cache_record(CACHE, &song.key, &json!(planted(3)), None)
                .unwrap();
            // Not shared, shared, and shared until the store is about to be read.
            for (shared, found) in [(None, false), (Some(true), true), (Some(false), false)] {
                let jobs = Arc::new(Jobs::default());
                let guard = on.clone();
                let key = jobs
                    .offer(
                        "guest".into(),
                        song.clone(),
                        Some(Arc::new(move || guard.load(SeqCst))),
                    )
                    .unwrap();
                if let Some(shared) = shared {
                    jobs.share(key, Arc::new(move || Box::pin(std::future::ready(shared))));
                }
                let answer = guest_poll(&jobs, &store, key, Mode::Accurate).await;
                assert_eq!(answer["done"], found, "{shared:?}");
                if found {
                    assert_eq!(answer["beatGrid"], json!(planted(3)));
                }
                // The host's result never enters the guests' cache.
                assert!(jobs.state.lock().unwrap().guest_cache.0.is_empty());
            }
        }
        // The host's own ticket takes no share, and an ended ticket no answer.
        let jobs = Arc::new(Jobs::default());
        let song = Song::from_plan(&fixture(), Format::Auto).unwrap();
        let own = jobs.offer("owner".into(), song.clone(), None).unwrap();
        jobs.share(own, Arc::new(|| Box::pin(std::future::ready(true))));
        assert!(jobs.state.lock().unwrap().offers[&own].shared.is_none());
        let key = guest_offer(&jobs, "guest", None, &on);
        jobs.share(key, Arc::new(|| Box::pin(std::future::ready(true))));
        on.store(false, SeqCst);
        let request = Request {
            key,
            client_id: key,
            mode: Mode::Light,
        };
        jobs.find_guest_answer("guest", &request, &store).await;
        assert!(jobs.state.lock().unwrap().offers[&key].ready.is_none());
        assert_eq!(
            ask(&jobs, &store, "guest", key, Mode::Light),
            Err(StatusCode::NOT_FOUND)
        );
    }

    #[tokio::test]
    async fn lookups_for_guests_are_one_at_a_time_and_take_the_hosts_better_beats() {
        let (_dir, store) = test_store();
        let on = Arc::new(AtomicBool::new(true));
        let mut plan = fixture();
        if let Some(Source::Stream {
            audio_variant_sha256,
            ..
        }) = &mut plan.beats
        {
            *audio_variant_sha256 = Some("b".repeat(64));
        }
        let song = Song::from_plan(&plan, Format::Auto).unwrap();
        let jobs = Arc::new(Jobs::default());
        jobs.state
            .lock()
            .unwrap()
            .guest_cache
            .put(&song, &planted(2));
        store
            .write_analysis_cache_record(CACHE, &song.key, &json!(planted(3)), None)
            .unwrap();
        let ticket = |shared: bool| {
            let guard = on.clone();
            let key = jobs
                .offer(
                    "guest".into(),
                    song.clone(),
                    Some(Arc::new(move || guard.load(SeqCst))),
                )
                .unwrap();
            if shared {
                jobs.share(key, Arc::new(|| Box::pin(std::future::ready(true))));
            }
            key
        };
        // Not shared: the guests' own result, no sign of the host's.
        let answer = guest_poll(&jobs, &store, ticket(false), Mode::Light).await;
        assert_eq!(answer["beatGrid"], json!(planted(2)));
        let answer = guest_poll(&jobs, &store, ticket(true), Mode::Light).await;
        assert_eq!(answer["beatGrid"], json!(planted(3)));

        // While one lookup works the next one waits, and it ends with its request.
        let busy = jobs.lookups.clone().acquire_owned().await.unwrap();
        let key = ticket(true);
        let request = Request {
            key,
            client_id: key,
            mode: Mode::Light,
        };
        let grid = |jobs: &Jobs| {
            let s = jobs.state.lock().unwrap();
            s.offers[&key].ready.as_ref().and_then(|r| r.2.clone())
        };
        let waiting = jobs.find_guest_answer("guest", &request, &store);
        assert!(tokio::time::timeout(Duration::from_millis(200), waiting)
            .await
            .is_err());
        assert_eq!(grid(&jobs), Some(planted(2)));
        drop(busy);
        assert_eq!(jobs.lookups.available_permits(), 1);
    }

    #[tokio::test]
    async fn guests_reuse_what_was_computed_for_guests_for_the_same_audio() {
        let (dir, store) = test_store();
        let Some(path) = clicks(dir.path()) else {
            return;
        };
        let mut plan = fixture();
        if let Some(Source::Stream {
            audio_variant_sha256,
            ..
        }) = &mut plan.beats
        {
            *audio_variant_sha256 = Some("c".repeat(64));
        }
        let jobs = Arc::new(Jobs::default());
        let offer = |plan: &Plan, format, file: Option<&PathBuf>| {
            let mut song = Song::from_plan(plan, format).unwrap();
            song.file = file.cloned();
            jobs.offer("guest".into(), song, Some(Arc::new(|| true)))
                .unwrap()
        };
        let first = offer(&plan, Format::Auto, Some(&path));
        let answer = guest_poll(&jobs, &store, first, Mode::Light).await;
        assert_eq!(answer["done"], false);
        wait_idle(&jobs);
        let computed = guest_poll(&jobs, &store, first, Mode::Light).await;
        assert_eq!(computed["done"], true, "{computed}");
        // No input at all: only the cache can answer, and at the first poll.
        let again = offer(&plan, Format::Auto, None);
        assert_eq!(
            guest_poll(&jobs, &store, again, Mode::Light).await,
            computed
        );
        // Another rendition or another encoding of the ID is other audio.
        let aac = offer(&plan, Format::Aac, None);
        assert_eq!(
            guest_poll(&jobs, &store, aac, Mode::Light).await["done"],
            false
        );
        let other = offer(&fixture(), Format::Auto, None);
        assert_eq!(
            guest_poll(&jobs, &store, other, Mode::Light).await["done"],
            false
        );
        // The host's database has nothing of it.
        assert!(store
            .list_analysis_cache_records(CACHE, 10)
            .unwrap()
            .is_empty());

        let mut cache = GuestCache::default();
        let mut song = Song::from_plan(&plan, Format::Auto).unwrap();
        for n in 0..GUEST_CACHE + 20 {
            song.key = n.to_string();
            cache.put(&song, &planted(2));
        }
        assert_eq!(cache.0.len(), GUEST_CACHE);
        assert!(cache.get(&song, Mode::Light).is_some());
        // A shorter analysis never replaces a longer one, and old ones go.
        cache.put(&song, &planted(3));
        cache.put(&song, &planted(2));
        assert_eq!(cache.get(&song, Mode::Light), Some(planted(3)));
        if let Some(old) = Instant::now().checked_sub(GUEST_CACHE_AGE) {
            cache.0.get_mut(&song.key).unwrap().0 = old;
            assert!(cache.get(&song, Mode::Light).is_none());
        }
        let unnamed = Song::from_plan(&fixture(), Format::Auto).unwrap();
        cache.put(&unnamed, &planted(3));
        assert!(!cache.0.contains_key(&unnamed.key));
    }

    /// The song's source behind a media server; `None` hands out nothing.
    struct Library(Option<String>, Arc<std::sync::atomic::AtomicUsize>);

    #[async_trait::async_trait]
    impl burrata_providers::playback_sources_host::MediaServerPlayback for Library {
        fn fallback_track(
            &self,
            _: &burrata_core::models::Track,
        ) -> Option<burrata_core::models::Track> {
            None
        }
        async fn resolve(
            &self,
            _: &burrata_core::models::Track,
            _: &burrata_core::models::Settings,
        ) -> Result<burrata_providers::resolved_source::ResolvedSource, String> {
            unreachable!()
        }
        async fn open_lease(
            &self,
            _: &str,
            range: Option<&str>,
        ) -> Result<reqwest::Response, String> {
            assert_eq!(range, None);
            self.1.fetch_add(1, SeqCst);
            let url = self.0.as_ref().ok_or("gone")?;
            reqwest::Client::builder()
                .no_proxy()
                .build()
                .unwrap()
                .get(url)
                .send()
                .await
                .map_err(|_| "failed".into())
        }
    }

    /// A browser that has not loaded the whole song (Jellyfin, long song, or
    /// Safari's ranges) still gets its beats, and the source is read only once.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn beats_do_not_wait_for_the_browser_to_load_the_song() {
        let (dir, store) = test_store();
        let Some(path) = clicks(dir.path()) else {
            return;
        };
        let data = bytes::Bytes::from(std::fs::read(&path).unwrap());
        let app = axum::Router::new().route(
            "/",
            axum::routing::get(move || std::future::ready(data.clone())),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        for (device, url, found) in [
            ("owner", Some(url.clone()), true),
            ("guest", Some(url), true),
            ("guest", None, false),
        ] {
            let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let mut plan = fixture();
            plan.origin = Origin::Http(Remote::Lease {
                server: Arc::new(Library(url, reads.clone())),
                input: "lease".into(),
            });
            let spool = dir.path().join("spool");
            let jobs = Arc::new(Jobs::new(spool.clone()));
            let guard = (device == "guest").then(|| -> Guard { Arc::new(|| true) });
            let song = Song::from_plan(&plan, Format::Auto).unwrap();
            let key = jobs.offer(device.into(), song, guard).unwrap();
            let mut answer = Value::Null;
            // Slower than the request limit; the page asks every two seconds.
            for _ in 0..if found { 40 } else { 12 } {
                answer = ask(&jobs, &store, device, key, Mode::Light).unwrap();
                if answer["done"] == true {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            assert_eq!(answer["done"], found, "{device}: {answer}");
            assert_eq!(reads.load(SeqCst), 1, "{device}");
            if found {
                let grid: Grid = serde_json::from_value(answer["beatGrid"].clone()).unwrap();
                assert!((grid.beat_deltas_ms[0] as i64 - 500).abs() < 40, "{grid:?}");
            }
            // Nothing is left on disk once the answer is there.
            tokio::time::sleep(Duration::from_millis(200)).await;
            let left = std::fs::read_dir(&spool).map_or(0, |d| d.count());
            assert_eq!(left, 0, "{device}");
        }
        server.abort();
    }

    #[test]
    fn guest_work_is_queued_charged_and_gives_way_to_the_host() {
        let (_dir, store) = test_store();
        let jobs = Arc::new(Jobs::default());
        let on = Arc::new(AtomicBool::new(true));
        let file = Some(PathBuf::from("no-such-file.flac"));
        let keys: Vec<_> = (0..=GUEST_QUEUE)
            .map(|n| {
                (
                    format!("g{n}"),
                    guest_offer(&jobs, &format!("g{n}"), file.clone(), &on),
                )
            })
            .collect();
        jobs.state.lock().unwrap().guest_running = true;
        for (device, key) in &keys[..GUEST_QUEUE] {
            let answer = ask(&jobs, &store, device, *key, Mode::Light);
            assert_eq!(answer.unwrap(), json!({"done":false}));
        }
        let (device, key) = &keys[GUEST_QUEUE];
        assert_eq!(
            ask(&jobs, &store, device, *key, Mode::Light),
            Err(StatusCode::TOO_MANY_REQUESTS)
        );
        // The longest waiting guest is next; a later one is not started first.
        jobs.state.lock().unwrap().guest_running = false;
        ask(&jobs, &store, &keys[1].0, keys[1].1, Mode::Light).unwrap();
        assert!(!jobs.state.lock().unwrap().guest_running);
        // A waiting device of the host's goes before every guest.
        let host = jobs
            .offer(
                "owner".into(),
                Song::from_plan(&fixture(), Format::Auto).unwrap(),
                None,
            )
            .unwrap();
        jobs.state
            .lock()
            .unwrap()
            .offers
            .get_mut(&host)
            .unwrap()
            .song
            .source = Source::RegisteredAsset {
            asset_id: "a".into(),
            recording_id: "r".into(),
            file_hash: "h".into(),
        };
        jobs.state.lock().unwrap().running = true;
        ask(&jobs, &store, "owner", host, Mode::Light).unwrap();
        ask(&jobs, &store, &keys[0].0, keys[0].1, Mode::Light).unwrap();
        assert!(!jobs.state.lock().unwrap().guest_running);
        ask(&jobs, &store, "owner", host, Mode::Off).unwrap();
        jobs.state.lock().unwrap().running = false;
        // A guest over its song quota is refused; the host has none.
        jobs.state
            .lock()
            .unwrap()
            .guest_songs
            .insert(keys[0].0.clone(), (Instant::now(), GUEST_SONGS));
        assert_eq!(
            ask(&jobs, &store, &keys[0].0, keys[0].1, Mode::Light),
            Err(StatusCode::TOO_MANY_REQUESTS)
        );
        // Offers: a few per guest, and guests never push out the host's.
        for _ in 0..100 {
            guest_offer(&jobs, "greedy", None, &on);
        }
        let s = jobs.state.lock().unwrap();
        assert_eq!(
            s.offers.values().filter(|o| o.device == "greedy").count(),
            OFFERS_PER_GUEST
        );
        assert!(s.offers.contains_key(&host));
        drop(s);
        for n in 0..100 {
            guest_offer(&jobs, &format!("x{n}"), None, &on);
        }
        let s = jobs.state.lock().unwrap();
        assert!(s.offers.values().filter(|o| o.guest.is_some()).count() <= GUEST_OFFERS);
        assert!(s.offers.contains_key(&host));
    }

    #[cfg(unix)]
    #[test]
    fn a_guest_job_ends_on_skip_switch_off_or_host_need() {
        let (dir, store) = test_store();
        // A file that never delivers keeps the decoder busy until cancelled.
        let fifo = dir.path().join("never.flac");
        assert!(Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success());
        let _writer = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&fifo)
            .unwrap();
        let jobs = Arc::new(Jobs::default());
        let on = Arc::new(AtomicBool::new(true));
        let start = |device: &str| {
            let key = guest_offer(&jobs, device, Some(fifo.clone()), &on);
            for _ in 0..600 {
                ask(&jobs, &store, device, key, Mode::Light).unwrap();
                if jobs.state.lock().unwrap().guest_running {
                    return key;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            panic!("the guest job did not start");
        };
        let unfinished = |key| {
            let s = jobs.state.lock().unwrap();
            assert!(s.offers[&key].ready.is_none());
        };
        // Skipped or left: the view says off.
        let key = start("skip");
        ask(&jobs, &store, "skip", key, Mode::Off).unwrap();
        wait_idle(&jobs);
        unfinished(key);
        // Switched off while it runs.
        let key = start("switch");
        on.store(false, SeqCst);
        wait_idle(&jobs);
        unfinished(key);
        assert_eq!(
            ask(&jobs, &store, "switch", key, Mode::Light),
            Err(StatusCode::NOT_FOUND)
        );
        on.store(true, SeqCst);
        ask(&jobs, &store, "switch", key, Mode::Off).unwrap();
        // The host's analysis wants the slot: the guest lets go at once.
        let key = start("yield");
        let host = beat_detection::song_slot(&|| true);
        assert!(host.is_some());
        wait_idle(&jobs);
        unfinished(key);
        ask(&jobs, &store, "yield", key, Mode::Off).unwrap();
    }

    #[tokio::test]
    async fn party_guests_need_a_real_ticket() {
        let (_dir, store) = test_store();
        let jobs = Arc::new(Jobs::default());
        let party = crate::tokens::Device {
            id: "p".into(),
            name: format!("{}Pat", crate::tokens::PARTY_GUEST_PREFIX),
            tier: crate::tokens::Tier::Read,
            sync_allowed: false,
            device_type: crate::device_access::DeviceType::Browser,
            permissions: None,
        };
        let args = json!({"key":Uuid::new_v4(),"clientId":Uuid::new_v4(),"mode":"light"});
        let refused = crate::party::CALLER
            .scope(party, async {
                jobs.command(args, burrata_service::Principal::Full, store)
            })
            .await
            .unwrap_err();
        assert_eq!(refused.code, burrata_service::ErrorCode::NotFound);
    }

    #[test]
    fn clicks_match_original_and_restarted_transcodes() {
        // Exercise the actual live arguments and decoder without an audio device.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("click.flac");
        let status = Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                r"aevalsrc=if(lt(mod(t+0.25\,0.5)\,0.004)\,sin(2*PI*1500*t)\,0):s=44100:d=12",
            ])
            .arg(&path)
            .status();
        let Ok(status) = status else { return };
        assert!(status.success());
        let mut plan = fixture();
        plan.origin = Origin::File(path.clone());
        for (format, start) in [
            (Format::Auto, 0.),
            (Format::Opus, 0.),
            (Format::Opus, 3.125),
            (Format::Aac, 0.),
            (Format::Aac, 3.125),
        ] {
            let mut song = Song::from_plan(&plan, format).unwrap();
            song.duration -= start;
            let data = if format == Format::Auto {
                std::fs::read(&path).unwrap()
            } else {
                let target = if song.aac { Target::Aac } else { Target::Opus };
                let args = ffmpeg_args(&plan, target, start, &[], false, "pipe:1", None, true);
                let output = Command::new("ffmpeg").args(args).output().unwrap();
                assert!(
                    output.status.success(),
                    "{}",
                    String::from_utf8_lossy(&output.stderr)
                );
                output.stdout
            };
            let audio = Audio {
                chunks: vec![data.into()],
                permits: Arc::new(tokio::sync::Semaphore::new(1))
                    .try_acquire_owned()
                    .unwrap(),
                held: 1,
                leased: false,
            };
            let pcm = decode(&song, Input::Served(&audio), &|| true).unwrap();
            let expected = start.floor() + 0.25 + if song.aac { 1024. / 48000. } else { 0. };
            let first = pcm.iter().position(|x| x.abs() > 0.25).unwrap() as f64 / 22050. + start;
            assert!(
                (first - expected).abs() <= 0.020,
                "expected {expected}, got {first}"
            );
        }
    }
}
