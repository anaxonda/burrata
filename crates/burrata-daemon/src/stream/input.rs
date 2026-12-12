//! All remote reads stay here; FFmpeg never gets an upstream URL, a playlist
//! URL or a credential. It reads one of two things, both available in every
//! stock FFmpeg build (4.4 and later) because neither needs an optional
//! protocol:
//!
//! * `pipe:0` for sequential media (HLS, live radio): the pump feeds bytes
//!   as they arrive, so output starts at once, memory is one chunk and no
//!   disk is used.
//! * A one-conversion loopback HTTP server on `127.0.0.1` for finite files.
//!   FFmpeg reads sequentially from byte 0 (so the first audio does not wait
//!   for the download) and issues a `Range` request only when it seeks (a
//!   `-ss`, a chapter, an MP4 whose index is at the end). Every request is
//!   forwarded through the destination policy as an upstream `Range` request
//!   and stitched across servers that cap each response. No spool file, so
//!   there is no size cap to hit and nothing to clean up.
//!
//! Separate upstream ranges must describe one object: length, `ETag` and
//! `Last-Modified` must all match the first response, otherwise the response
//! fails. A source that does not answer `Range` with a 206 is served
//! sequentially (`Accept-Ranges: none`).
use crate::net_policy::NetPolicy;
use axum::{
    extract::{Path as Route, State},
    http::HeaderMap,
    routing::get,
    Router,
};
use burrata_providers::playback_sources_host::MediaServerPlayback;
use reqwest::{header, Response, StatusCode};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use url::Url;

const MAX_LIST: usize = 2 * 1024 * 1024;
const IDLE: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub(super) enum Remote {
    Lease {
        server: Arc<dyn MediaServerPlayback>,
        input: String,
    },
    Web {
        url: String,
        headers: Vec<(String, String)>,
        policy: NetPolicy,
        radio: bool,
        hls: bool,
    },
}

pub(super) enum Prepared {
    Local,
    Live(Feed),
    Loopback(Loopback),
}

/// Why no input could be prepared.
pub(super) enum Refused {
    /// A live station cannot be saved or seeked.
    Indefinite,
    Failed,
}

impl From<()> for Refused {
    fn from(_: ()) -> Self {
        Self::Failed
    }
}

pub(super) struct Feed {
    source: Remote,
    response: Response,
    playlist: bool,
    /// The whole input is wanted (a seek or a download): a live playlist is
    /// refused and a gap in a finite one is an error.
    finite: bool,
}

pub(super) fn playlist_mime(mime: &str) -> bool {
    mime.split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
        .ends_with("mpegurl")
}

impl Remote {
    pub(super) async fn get(&self, range: Option<&str>) -> Result<Response, ()> {
        match self {
            Self::Lease { server, input } => server.open_lease(input, range).await.map_err(|_| ()),
            Self::Web {
                url,
                headers,
                policy,
                ..
            } => policy.get(url, headers, range).await.map_err(|_| ()),
        }
    }

    async fn related(&self, target: &Url, range: Option<&str>) -> Result<Response, ()> {
        let Self::Web {
            url,
            headers,
            policy,
            ..
        } = self
        else {
            return Err(());
        };
        let same = Url::parse(url).map_err(|_| ())?.origin() == target.origin();
        let response = policy
            .get(target.as_str(), if same { headers } else { &[] }, range)
            .await
            .map_err(|_| ())?;
        if !response.status().is_success() {
            return Err(());
        }
        Ok(response)
    }

    /// `finite`: the caller needs the whole object (download, seek, chapter)
    /// rather than live playback from now.
    pub(super) async fn prepare(&self, finite: bool) -> Result<Prepared, Refused> {
        let radio = matches!(self, Self::Web { radio: true, .. });
        let manifest = matches!(self, Self::Web { hls: true, .. });
        let response = self
            .get((!radio && !manifest).then_some("bytes=0-"))
            .await?;
        if !matches!(
            response.status(),
            StatusCode::OK | StatusCode::PARTIAL_CONTENT
        ) {
            return Err(Refused::Failed);
        }
        let mime = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|h| h.to_str().ok())
            .unwrap_or("");
        let playlist = manifest
            || playlist_mime(mime)
            || response
                .url()
                .path()
                .to_ascii_lowercase()
                .ends_with(".m3u8");
        let continuous = radio && response.content_length().is_none();
        if continuous && finite {
            return Err(Refused::Indefinite);
        }
        if playlist || continuous {
            return Ok(Prepared::Live(Feed {
                source: self.clone(),
                response,
                playlist,
                finite,
            }));
        }
        Ok(Prepared::Loopback(serve(self.clone(), response).await?))
    }
}

async fn chunk(response: &mut Response) -> Result<Option<bytes::Bytes>, ()> {
    tokio::time::timeout(IDLE, response.chunk())
        .await
        .map_err(|_| ())?
        .map_err(|_| ())
}

async fn copy(response: &mut Response, out: &mut (impl AsyncWrite + Unpin)) -> Result<u64, ()> {
    let mut count = 0u64;
    while let Some(bytes) = chunk(response).await? {
        let len = bytes.len() as u64;
        count = count.checked_add(len).ok_or(())?;
        out.write_all(&bytes).await.map_err(|_| ())?;
    }
    if count == 0 {
        return Err(());
    }
    Ok(count)
}

fn bounds(response: &Response) -> Result<(u64, u64, u64), ()> {
    let value = response
        .headers()
        .get(header::CONTENT_RANGE)
        .ok_or(())?
        .to_str()
        .map_err(|_| ())?;
    let (span, total) = value
        .strip_prefix("bytes ")
        .and_then(|v| v.split_once('/'))
        .ok_or(())?;
    let (first, last) = span.split_once('-').ok_or(())?;
    let number = |v: &str| v.parse::<u64>().map_err(|_| ());
    let (first, last, total) = (number(first)?, number(last)?, number(total)?);
    if first > last || last >= total {
        return Err(());
    }
    Ok((first, last, total))
}

impl Feed {
    async fn write(mut self, out: &mut (impl AsyncWrite + Unpin)) -> Result<(), ()> {
        if self.playlist {
            return self.hls(out).await;
        }
        copy(&mut self.response, out).await.map(|_| ())
    }

    async fn hls(mut self, out: &mut (impl AsyncWrite + Unpin)) -> Result<(), ()> {
        let mut next: Option<u64> = None;
        let mut init = None;
        let mut depth = 0;
        let mut progress = tokio::time::Instant::now();
        loop {
            let base = self.response.url().clone();
            let mut list = Vec::new();
            while let Some(bytes) = chunk(&mut self.response).await? {
                if list.len() + bytes.len() > MAX_LIST {
                    return Err(());
                }
                list.extend_from_slice(&bytes);
            }
            let text = std::str::from_utf8(&list).map_err(|_| ())?;
            if !text.trim_start().starts_with("#EXTM3U") {
                return Err(());
            }
            if text.lines().any(|l| l.starts_with("#EXT-X-STREAM-INF:")) {
                depth += 1;
                if depth > 4 {
                    return Err(());
                }
                // Prefer a separate audio rendition over a multiplexed variant.
                let variant = text
                    .lines()
                    .filter(|l| l.starts_with("#EXT-X-MEDIA:") && l.contains("TYPE=AUDIO"))
                    .find_map(|l| quoted(l, "URI"))
                    .or_else(|| {
                        text.lines()
                            .map(str::trim)
                            .find(|l| !l.is_empty() && !l.starts_with('#'))
                    })
                    .ok_or(())?;
                self.response = self
                    .source
                    .related(&base.join(variant).map_err(|_| ())?, None)
                    .await?;
                continue;
            }
            // No ENDLIST: an endless playlist can be neither saved nor seeked.
            // Refuse before a single segment is written, so the caller sees
            // a failure instead of a header and silence.
            if self.finite && !text.lines().any(|l| l.trim() == "#EXT-X-ENDLIST") {
                return Err(());
            }
            let mut sequence = 0u64;
            let mut poll = Duration::from_secs(2);
            let mut stall = IDLE;
            let mut range = None;
            let mut previous = None;
            let mut map = None;
            let mut ended = false;
            for line in text.lines().map(str::trim) {
                if let Some(v) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
                    sequence = v.parse().map_err(|_| ())?;
                } else if let Some(v) = line.strip_prefix("#EXT-X-TARGETDURATION:") {
                    let target = v.parse::<u64>().map_err(|_| ())?.clamp(1, 60);
                    poll = Duration::from_millis(target.min(20) * 500);
                    // A station may legitimately repeat a playlist for a few
                    // target durations before the next segment exists.
                    stall = stall.max(Duration::from_secs(target * 3));
                } else if let Some(v) = line.strip_prefix("#EXT-X-MAP:") {
                    map = Some(Part::new(
                        &base,
                        quoted(v, "URI").ok_or(())?,
                        quoted(v, "BYTERANGE"),
                        None,
                    )?);
                } else if let Some(v) = line.strip_prefix("#EXT-X-BYTERANGE:") {
                    range = Some(v);
                } else if line.starts_with("#EXT-X-KEY:") && !line.contains("METHOD=NONE") {
                    return Err(());
                } else if line == "#EXT-X-ENDLIST" {
                    ended = true;
                } else if !line.is_empty() && !line.starts_with('#') {
                    let part = Part::new(&base, line, range.take(), previous.as_ref())?;
                    if next.is_none_or(|wanted| sequence >= wanted) {
                        // The station advanced past the segment we expected.
                        // A live listener resynchronises at the oldest segment
                        // still published; a complete file cannot have a gap.
                        if self.finite && next.is_some_and(|wanted| sequence != wanted) {
                            return Err(());
                        }
                        if map != init {
                            if let Some(header) = &map {
                                header.write(&self.source, out).await?;
                            }
                            init = map.clone();
                        }
                        part.write(&self.source, out).await?;
                        progress = tokio::time::Instant::now();
                        next = Some(sequence.checked_add(1).ok_or(())?);
                    }
                    previous = Some(part);
                    sequence = sequence.checked_add(1).ok_or(())?;
                }
            }
            if ended {
                return next.map(|_| ()).ok_or(());
            }
            if progress.elapsed() > stall {
                return Err(());
            }
            tokio::time::sleep(poll).await;
            self.response = self.source.related(&base, None).await?;
        }
    }
}

fn quoted<'a>(attrs: &'a str, key: &str) -> Option<&'a str> {
    let (_, value) = attrs.split_once(&format!("{key}=\""))?;
    Some(value.split_once('"')?.0)
}

#[derive(Clone, PartialEq)]
struct Part {
    url: Url,
    span: Option<(u64, u64)>,
}

impl Part {
    fn new(
        base: &Url,
        path: &str,
        range: Option<&str>,
        previous: Option<&Part>,
    ) -> Result<Self, ()> {
        let url = base.join(path).map_err(|_| ())?;
        let span = if let Some(range) = range {
            let (len, offset) = match range.split_once('@') {
                Some((len, start)) => (len, start.parse::<u64>().map_err(|_| ())?),
                None => (
                    range,
                    previous
                        .filter(|p| p.url == url)
                        .and_then(|p| p.span)
                        .ok_or(())?
                        .1,
                ),
            };
            let len = len.parse::<u64>().map_err(|_| ())?;
            if len == 0 {
                return Err(());
            }
            Some((offset, offset.checked_add(len).ok_or(())?))
        } else {
            None
        };
        Ok(Self { url, span })
    }

    async fn write(&self, source: &Remote, out: &mut (impl AsyncWrite + Unpin)) -> Result<(), ()> {
        let range = self.span.map(|(a, b)| format!("bytes={a}-{}", b - 1));
        let mut response = source.related(&self.url, range.as_deref()).await?;
        if let Some((start, end)) = self.span {
            let (first, last, _) = bounds(&response)?;
            if first != start || last + 1 != end {
                return Err(());
            }
        }
        let count = copy(&mut response, out).await?;
        if self.span.is_some_and(|(a, b)| count != b - a) {
            return Err(());
        }
        Ok(())
    }
}

/// Owns whatever feeds FFmpeg; dropping it stops the pump and the loopback.
#[derive(Default)]
pub(super) struct PumpGuard {
    pump: Option<tokio::task::JoinHandle<Result<(), ()>>>,
    loopback: Option<Loopback>,
}

impl PumpGuard {
    pub(super) fn start(feed: Feed, mut stdin: tokio::process::ChildStdin) -> Self {
        Self {
            pump: Some(tokio::spawn(async move { feed.write(&mut stdin).await })),
            loopback: None,
        }
    }

    pub(super) fn serving(loopback: Loopback) -> Self {
        Self {
            pump: None,
            loopback: Some(loopback),
        }
    }

    /// FFmpeg has exited: did every byte it was given arrive intact?
    pub(super) async fn finish(&mut self) -> Result<(), ()> {
        if let Some(task) = &mut self.pump {
            task.await.map_err(|_| ())??;
        }
        match &self.loopback {
            Some(l) if l.failed.load(Ordering::SeqCst) => Err(()),
            _ => Ok(()),
        }
    }
}

impl Drop for PumpGuard {
    fn drop(&mut self) {
        if let Some(task) = self.pump.take() {
            task.abort();
        }
    }
}

// ----------------------------------------------------------------- loopback

pub(super) struct Loopback {
    url: String,
    failed: Arc<AtomicBool>,
    task: tokio::task::JoinHandle<()>,
}

impl Loopback {
    pub(super) fn url(&self) -> &str {
        &self.url
    }
}

impl Drop for Loopback {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// What must stay equal across the separate upstream requests of one object.
#[derive(PartialEq, Clone, Debug)]
struct Identity {
    total: Option<u64>,
    etag: Option<String>,
    modified: Option<String>,
}

impl Identity {
    fn of(response: &Response, total: Option<u64>) -> Self {
        let text = |name| {
            response
                .headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        };
        Self {
            total,
            etag: text(header::ETAG),
            modified: text(header::LAST_MODIFIED),
        }
    }
}

struct Shared {
    source: Remote,
    token: String,
    first: Mutex<Option<Response>>,
    /// The upstream answered the first `Range` with a 206: later ranges can be
    /// requested and checked against `identity`.
    ranges: bool,
    identity: Identity,
    failed: Arc<AtomicBool>,
}

async fn serve(source: Remote, first: Response) -> Result<Loopback, ()> {
    let (ranges, total) = if first.status() == StatusCode::PARTIAL_CONTENT {
        let (from, _, total) = bounds(&first)?;
        if from != 0 {
            return Err(());
        }
        (true, Some(total))
    } else {
        (false, first.content_length())
    };
    let token = uuid::Uuid::new_v4().simple().to_string();
    let failed = Arc::new(AtomicBool::new(false));
    let shared = Arc::new(Shared {
        source,
        token: token.clone(),
        identity: Identity::of(&first, total),
        first: Mutex::new(Some(first)),
        ranges,
        failed: failed.clone(),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|_| ())?;
    let url = format!("http://{}/{token}", listener.local_addr().map_err(|_| ())?);
    let app = Router::new()
        .route("/{token}", get(handle))
        .with_state(shared);
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(Loopback { url, failed, task })
}

fn empty(status: StatusCode) -> axum::response::Response {
    axum::response::Response::builder()
        .status(status)
        .body(axum::body::Body::empty())
        .expect("empty response")
}

async fn handle(
    State(shared): State<Arc<Shared>>,
    Route(token): Route<String>,
    headers: HeaderMap,
) -> axum::response::Response {
    if token != shared.token {
        return empty(StatusCode::NOT_FOUND);
    }
    let asked = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let total = shared.identity.total;
    let (from, to, partial) = if shared.ranges {
        let len = total.unwrap_or(0);
        match super::parse_range(asked, len) {
            super::ByteRange::Whole => (0, len - 1, false),
            super::ByteRange::Part(a, b) => (a, b, true),
            super::ByteRange::Unsatisfiable => return empty(StatusCode::RANGE_NOT_SATISFIABLE),
        }
    } else {
        // One sequential pass: no seeking back, and `bytes=0-` is plain 200.
        let start = asked
            .and_then(|v| v.strip_prefix("bytes="))
            .and_then(|v| v.split_once('-'))
            .map_or(Some(0), |(a, _)| a.parse::<u64>().ok());
        if start != Some(0) {
            return empty(StatusCode::RANGE_NOT_SATISFIABLE);
        }
        (0, total.map_or(u64::MAX, |t| t.saturating_sub(1)), false)
    };
    let current = if from == 0 {
        shared.first.lock().unwrap().take()
    } else {
        None
    };
    if current.is_none() && !shared.ranges {
        return empty(StatusCode::RANGE_NOT_SATISFIABLE);
    }
    let mut builder = axum::response::Response::builder()
        .status(if partial {
            StatusCode::PARTIAL_CONTENT
        } else {
            StatusCode::OK
        })
        .header(
            header::ACCEPT_RANGES,
            if shared.ranges { "bytes" } else { "none" },
        )
        .header(header::CONTENT_TYPE, "application/octet-stream");
    if let Some(total) = total {
        builder = builder.header(header::CONTENT_LENGTH, to - from + 1);
        if partial {
            builder = builder.header(header::CONTENT_RANGE, format!("bytes {from}-{to}/{total}"));
        }
    }
    let state = Body {
        shared,
        offset: from,
        end: to,
        current,
        got: 0,
        head: (from == 0).then(Vec::new),
        done: false,
    };
    let stream = futures_util::stream::unfold(state, |mut state| async move {
        if state.done {
            return None;
        }
        match state.next().await {
            Ok(Some(bytes)) => Some((Ok::<_, std::io::Error>(bytes), state)),
            Ok(None) => None,
            Err(()) => {
                state.shared.failed.store(true, Ordering::SeqCst);
                state.done = true;
                Some((Err(std::io::Error::other("upstream read failed")), state))
            }
        }
    });
    builder
        .body(axum::body::Body::from_stream(stream))
        .expect("loopback response")
}

/// A text playlist or manifest that FFmpeg would follow to other URLs. Real
/// media always has binary bytes in its first 512.
fn textual(head: &[u8]) -> bool {
    head.iter().all(|b| matches!(b, 9 | 10 | 13 | 0x20..=0x7e))
}

struct Body {
    shared: Arc<Shared>,
    offset: u64,
    /// Last byte to deliver; `u64::MAX` when the length is unknown.
    end: u64,
    current: Option<Response>,
    /// Bytes taken from `current`; zero at its end means no progress.
    got: u64,
    /// Held back until 512 bytes can be classified.
    head: Option<Vec<u8>>,
    done: bool,
}

impl Body {
    async fn open(&self) -> Result<Response, ()> {
        let range = if self.end == u64::MAX {
            format!("bytes={}-", self.offset)
        } else {
            format!("bytes={}-{}", self.offset, self.end)
        };
        let response = self.shared.source.get(Some(&range)).await?;
        if response.status() != StatusCode::PARTIAL_CONTENT {
            return Err(());
        }
        let (first, _, total) = bounds(&response)?;
        let same = Identity::of(&response, Some(total)) == self.shared.identity;
        if first != self.offset || !same {
            return Err(());
        }
        Ok(response)
    }

    fn release(&mut self, bytes: bytes::Bytes, last: bool) -> Result<Option<bytes::Bytes>, ()> {
        let Some(head) = &mut self.head else {
            return Ok(Some(bytes));
        };
        head.extend_from_slice(&bytes);
        if head.len() < 512 && !last {
            return Ok(Some(bytes::Bytes::new()));
        }
        if textual(head) {
            return Err(());
        }
        Ok(self.head.take().map(bytes::Bytes::from))
    }

    async fn next(&mut self) -> Result<Option<bytes::Bytes>, ()> {
        loop {
            if self.done || self.offset > self.end {
                self.done = true;
                if self.head.as_ref().is_some_and(|h| !h.is_empty()) {
                    return self.release(bytes::Bytes::new(), true);
                }
                return Ok(None);
            }
            if self.current.is_none() {
                self.current = Some(self.open().await?);
                self.got = 0;
            }
            let response = self.current.as_mut().ok_or(())?;
            match chunk(response).await? {
                Some(mut bytes) => {
                    let room = self.end - self.offset;
                    if bytes.len() as u64 > room {
                        bytes.truncate(room as usize + 1);
                    }
                    self.offset += bytes.len() as u64;
                    self.got += bytes.len() as u64;
                    let last = self.offset > self.end;
                    match self.release(bytes, last)? {
                        Some(out) if out.is_empty() => {}
                        out => return Ok(out),
                    }
                }
                None => {
                    self.current = None;
                    if self.shared.ranges {
                        // A server may cap every response: continue from the
                        // exact byte reached, but only if it made progress.
                        if self.got == 0 {
                            return Err(());
                        }
                    } else if self.end == u64::MAX && self.offset > 0 {
                        self.done = true;
                    } else {
                        // Sequential with a declared length that was not met.
                        return Err(());
                    }
                }
            }
        }
    }
}
