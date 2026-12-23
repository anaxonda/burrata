//! Browser beat views lease a single background worker. Tickets refer only
//! to signed playback plans. This module has no resolver or network client.
use super::{direct_for_format, Format, Origin, Plan, Remote};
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
const CACHE: &str = "web-beats-v1";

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
}
impl Song {
    pub(super) fn from_plan(plan: &Plan, format: Format, guest: bool) -> Option<Self> {
        let duration = plan.duration?;
        if guest
            || plan.range.is_some()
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
        })
    }
}

#[derive(serde::Deserialize)]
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
    checked: Option<Mode>,
    ready: Option<(Uuid, Mode, Option<Grid>)>,
}
struct Lease {
    ticket: Uuid,
    client: Uuid,
    mode: Mode,
    at: Instant,
}
#[derive(Default)]
struct State {
    offers: HashMap<Uuid, Offer>,
    views: HashMap<String, Lease>,
    rates: HashMap<String, (Instant, u32)>,
    running: bool,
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
    fn admit(&mut self, device: &str) -> bool {
        self.rates
            .retain(|_, (start, _)| start.elapsed() < Duration::from_secs(60));
        if self.rates.len() >= 128 && !self.rates.contains_key(device) {
            return false;
        }
        let (_, n) = self
            .rates
            .entry(device.into())
            .or_insert((Instant::now(), 0));
        *n = n.saturating_add(1);
        *n <= 60
    }
}
pub(crate) struct Jobs {
    state: Mutex<State>,
    budget: Arc<tokio::sync::Semaphore>,
}
impl Default for Jobs {
    fn default() -> Self {
        Self {
            state: Default::default(),
            budget: Arc::new(tokio::sync::Semaphore::new(64 * 1024 * 1024)),
        }
    }
}
struct Audio {
    chunks: Vec<bytes::Bytes>,
    permits: tokio::sync::OwnedSemaphorePermit,
}
impl Jobs {
    pub(crate) fn offer(&self, device: String, song: Song) -> Option<Uuid> {
        let mut s = self.state.lock().ok()?;
        s.offers
            .retain(|_, o| o.created.elapsed() < super::SIGNED_TTL);
        if s.offers.len() >= 64 {
            let oldest = s
                .offers
                .iter()
                .filter(|(id, _)| {
                    !s.views
                        .values()
                        .any(|v| v.ticket == **id && v.at.elapsed() < LEASE)
                })
                .min_by_key(|(_, o)| o.created)?
                .0
                .to_owned();
            s.offers.remove(&oldest);
        }
        let key = Uuid::new_v4();
        s.offers.insert(
            key,
            Offer {
                device,
                song,
                created: Instant::now(),
                audio: None,
                ready: None,
                checked: None,
            },
        );
        Some(key)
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
                .map(|(id, _)| *id)
        });
        let Some(ticket) = ticket else {
            return response;
        };
        let Ok(permits) = self.budget.clone().try_acquire_owned() else {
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
        });
        let stream = futures_util::stream::unfold(
            (body.into_data_stream(), audio, 0usize),
            move |(mut body, mut audio, mut received)| {
                let jobs = jobs.clone();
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
                        a.permits
                            .merge(jobs.budget.clone().try_acquire_many_owned(size).ok()?);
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
        if req.mode == Mode::Off {
            if s.views
                .get(&device)
                .is_some_and(|v| v.client == req.client_id && v.ticket == req.key)
            {
                s.views.remove(&device);
            }
            return Ok(json!({"done":true}));
        }
        if !s.admit(&device) {
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        let offer = s
            .offers
            .get(&req.key)
            .filter(|o| o.device == device && o.created.elapsed() < super::SIGNED_TTL)
            .ok_or(StatusCode::NOT_FOUND)?;
        if let Some((client, mode, grid)) = &offer.ready {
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
        let waiting = matches!(song.source, Source::Stream { .. })
            && audio.is_none()
            && offer.checked == Some(req.mode);
        // A second tab waits for the first one instead of cancelling its analysis.
        if s.views
            .get(&device)
            .is_some_and(|v| v.client != req.client_id)
        {
            return Ok(json!({"done":false}));
        }
        s.views.insert(
            device.clone(),
            Lease {
                ticket: req.key,
                client: req.client_id,
                mode: req.mode,
                at: Instant::now(),
            },
        );
        if s.running || waiting {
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
                    analyze(&store, &song, audio.as_deref(), req.mode, &active)
                }))
                .ok()
                .flatten();
                if let Ok(mut s) = jobs.state.lock() {
                    s.running = false;
                    if s.active(&device, &req) {
                        if let Some(o) = s.offers.get_mut(&req.key) {
                            o.checked = Some(req.mode);
                            if result.is_some()
                                || audio.is_some()
                                || matches!(song.source, Source::RegisteredAsset { .. })
                            {
                                o.ready = Some((req.client_id, req.mode, result));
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

fn analyze(
    store: &Store,
    song: &Song,
    audio: Option<&Audio>,
    mode: Mode,
    active: &dyn Fn() -> bool,
) -> Option<Grid> {
    let model = mode.model_context();
    let identity = match &song.source {
        Source::RegisteredAsset {
            asset_id: id,
            recording_id: track,
            file_hash,
        } => {
            if &store.get_asset_by_id(id).ok()??.hash != file_hash {
                return None;
            }
            let mut grid = stream_analysis::registered_grid(store, id, track, model, active)?;
            if song.aac {
                shift(&mut grid, 1024. * 1000. / 48000.)
            }
            return Some(grid);
        }
        Source::Stream { .. } => song.source.cache_identity().ok()?,
    };
    let _slot = beat_detection::song_slot(active)?;
    let read = |ns, key| store.read_analysis_cache_record(ns, key).ok().flatten();
    let native = read("stream-analysis-v2", &identity)
        .and_then(|v| serde_json::from_value::<WholeTrackAnalysis>(v).ok())
        .filter(|a| {
            a.validate().is_ok()
                && a.resource == song.source
                && (a.duration_seconds - song.duration).abs() < 0.1
        })
        .and_then(|a| a.beat_grid)
        .map(|mut g| {
            if song.aac {
                shift(&mut g, 1024. * 1000. / 48000.)
            }
            g
        });
    let saved = read(CACHE, &song.key)
        .and_then(|v| serde_json::from_value::<Grid>(v).ok())
        .filter(|g| g.validate(song.duration).is_ok());
    let best = native
        .into_iter()
        .chain(saved)
        .max_by_key(Grid::model_frames);
    if best
        .as_ref()
        .is_some_and(|g| model.is_none_or(|n| beat_detection::sufficient(g, n)))
    {
        return best;
    }
    let Some(audio) = audio else { return None };
    if stream_analysis::available_mib().is_some_and(|n| n < 384) {
        return best;
    }
    let pcm = decode(song, audio, active)?;
    let grid = if let Some(limit) = model {
        beat_detection::whole_grid(&pcm, limit, active)
    } else {
        burrata_providers::media::beat_grid_while(&pcm, active)
    }?;
    if !active() {
        return None;
    }
    grid.validate(song.duration).ok()?;
    if best
        .as_ref()
        .is_some_and(|g| g.model_frames() > grid.model_frames())
    {
        return best;
    }
    let _ = store.write_analysis_cache_record(CACHE, &song.key, &json!(grid), None);
    Some(grid)
}

fn shift(grid: &mut Grid, ms: f64) {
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
fn decode(song: &Song, audio: &Audio, active: &dyn Fn() -> bool) -> Option<Vec<f32>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    runtime.block_on(decode_async(song, audio, active))
}

async fn decode_async(song: &Song, audio: &Audio, active: &dyn Fn() -> bool) -> Option<Vec<f32>> {
    use std::process::Stdio;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut command = tokio::process::Command::new(&song.ffmpeg);
    burrata_providers::tools::configure_no_console_tokio(&mut command);
    let mut child = command
        .args([
            "-nostdin",
            "-v",
            "error",
            "-threads",
            "1",
            "-protocol_whitelist",
            "pipe",
            "-i",
            "pipe:0",
            "-vn",
            "-ac",
            "1",
            "-ar",
            "22050",
            "-f",
            "f32le",
            "pipe:1",
        ])
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut input = child.stdin.take()?;
    let mut output = child.stdout.take()?;
    let write = async move {
        for chunk in &audio.chunks {
            input.write_all(chunk).await?;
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

    fn fixture() -> Plan {
        Plan {
            beats: Some(Source::Stream {
                recording_id: "example".into(),
                provider: "youtube".into(),
                source_identity_sha256: "a".repeat(64),
                audio_variant_sha256: None,
            }),
            analysis_source_id: None,
            origin: Origin::File("fixture.flac".into()),
            ffmpeg: "ffmpeg".into(),
            direct: Some(Container::Flac),
            range: None,
            duration: Some(12.),
            gain_db: None,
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
        let original = Song::from_plan(&plan, Format::Auto, false).unwrap();
        let aac = Song::from_plan(&plan, Format::Aac, false).unwrap();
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

    #[test]
    fn only_finite_songs_and_distinct_renditions() {
        let mut plan = fixture();
        let get = |p: &Plan, fmt| Song::from_plan(p, fmt, false).map(|s| s.key);
        assert!(Song::from_plan(&plan, Format::Auto, true).is_none());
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
                Song::from_plan(&fixture(), Format::Auto, false).unwrap(),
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
        let song = Song::from_plan(&fixture(), Format::Auto, false).unwrap();
        let key = jobs.offer("owner".into(), song.clone()).unwrap();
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
            let mut song = Song::from_plan(&plan, format, false).unwrap();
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
            };
            let pcm = decode(&song, &audio, &|| true).unwrap();
            let expected = start.floor() + 0.25 + if song.aac { 1024. / 48000. } else { 0. };
            let first = pcm.iter().position(|x| x.abs() > 0.25).unwrap() as f64 / 22050. + start;
            assert!(
                (first - expected).abs() <= 0.020,
                "expected {expected}, got {first}"
            );
        }
    }
}
