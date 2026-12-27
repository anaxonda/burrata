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
//!   forwarded through the destination policy and read by [`Reader`] in
//!   pieces that go on after a break. No spool file, so there is no size cap
//!   to hit and nothing to clean up.
//!
//! Separate upstream ranges must describe one object: length, `ETag` and
//! `Last-Modified` must all match the first response, otherwise the response
//! fails. A web source that names neither, or that does not answer `Range`
//! with a 206, is read once, front to back (`Accept-Ranges: none`).
use crate::net_policy::NetPolicy;
use axum::{
    extract::{ConnectInfo, Path as Route, State},
    http::{HeaderMap, Method},
    routing::get,
    Router,
};
use burrata_providers::playback_sources_host::MediaServerPlayback;
use reqwest::{header, Response, StatusCode};
use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use url::Url;

const MAX_LIST: usize = 2 * 1024 * 1024;
const HEAD: usize = 1024;
const PEEK: usize = 4096;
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
        /// How to look the address up again once the site refuses it.
        renew: Option<Renewal>,
    },
}

type Renewed = std::pin::Pin<Box<dyn std::future::Future<Output = Option<Remote>> + Send>>;

/// Given the refused address, finds the same audio under a fresh one.
#[derive(Clone)]
pub(super) struct Renewal(pub(super) Arc<dyn Fn(String) -> Renewed + Send + Sync>);

pub(super) enum Prepared {
    Local,
    Live(Feed),
    Loopback(Loopback),
    /// A source that cannot answer `Range`, spooled (within the download
    /// budget) because the conversion has to seek.
    Spooled(Spooled),
}

/// Where and how much a seeking conversion of a non-`Range` source may spool.
pub(super) struct SpoolLimit {
    pub dir: PathBuf,
    pub cap: u64,
    pub budget: Arc<tokio::sync::Semaphore>,
}

/// A spooled input; the file and its share of the budget go with it.
pub(super) struct Spooled {
    path: TempFile,
    _budget: tokio::sync::OwnedSemaphorePermit,
}

impl Spooled {
    pub(super) fn path(&self) -> &std::path::Path {
        &self.path
    }
}

/// A temp file that is deleted when dropped, on every path. Where the file
/// cannot be unlinked while another process (a still-exiting FFmpeg) holds it
/// open (Windows), deletion is retried in the background.
pub(super) struct TempFile(PathBuf);

impl TempFile {
    pub(super) fn create(
        dir: &std::path::Path,
        prefix: &str,
        suffix: &str,
    ) -> std::io::Result<Self> {
        let (_file, path) = tempfile::Builder::new()
            .prefix(prefix)
            .suffix(suffix)
            .tempfile_in(dir)?
            .keep()
            .map_err(|e| e.error)?;
        Ok(Self(path))
    }
}

impl std::ops::Deref for TempFile {
    type Target = std::path::Path;
    fn deref(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        if std::fs::remove_file(&self.0).is_ok() || !self.0.exists() {
            return;
        }
        let path = std::mem::take(&mut self.0);
        let _ = std::thread::Builder::new().spawn(move || {
            for _ in 0..60 {
                std::thread::sleep(Duration::from_millis(250));
                if std::fs::remove_file(&path).is_ok() || !path.exists() {
                    return;
                }
            }
        });
    }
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
    /// Start of the finite playlist's audio, in seconds: whole segments that
    /// end before it are never fetched.
    skip: f64,
    /// A playlist already read (to place the seek).
    pending: Option<(Url, String)>,
}

impl Feed {
    /// Seconds of audio before the first segment that is fetched.
    pub(super) fn skipped(&self) -> f64 {
        self.pending.as_ref().map_or(0.0, |(_, text)| {
            let mut elapsed = 0.0;
            let mut dur = 0.0;
            for line in text.lines().map(str::trim) {
                if let Some(v) = line.strip_prefix("#EXTINF:") {
                    dur = v
                        .split(',')
                        .next()
                        .and_then(|d| d.parse().ok())
                        .unwrap_or(0.0);
                } else if !line.is_empty() && !line.starts_with('#') {
                    if elapsed + dur > self.skip {
                        break;
                    }
                    elapsed += dur;
                    dur = 0.0;
                }
            }
            elapsed
        })
    }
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

    /// The same audio under a fresh address, after this one was refused.
    async fn renewed(&self) -> Option<Self> {
        match self {
            Self::Web {
                url,
                renew: Some(renew),
                ..
            } => {
                let mut fresh = renew.0(url.clone()).await?;
                if let Self::Web { renew: again, .. } = &mut fresh {
                    *again = Some(renew.clone());
                }
                Some(fresh)
            }
            _ => None,
        }
    }

    /// Whether later ranges can be checked to belong to the object of `response`. A media
    /// server's lease names one item; a web address may serve another file a moment later,
    /// so it needs a validator. A video site's signed address is bound to one file version.
    fn resumable(&self, response: &Response) -> bool {
        let headers = response.headers();
        matches!(self, Self::Lease { .. })
            || headers.contains_key(header::LAST_MODIFIED)
            || headers
                .get(header::ETAG)
                .is_some_and(|tag| !tag.as_bytes().starts_with(b"W/"))
            || response
                .url()
                .host_str()
                .is_some_and(|host| host.ends_with(".googlevideo.com"))
    }

    /// What a browser gets that plays the object as it is, or saves it.
    pub(super) async fn direct(&self, asked: Option<&str>, save: bool) -> Result<Direct, ()> {
        let finite = matches!(
            self,
            Self::Web {
                radio: false,
                hls: false,
                ..
            }
        );
        let wanted = match asked {
            None => Some((0, u64::MAX)),
            Some(asked) => plain_range(asked),
        };
        let Some((from, to)) = wanted.filter(|(from, to)| finite && to - from >= PIECE) else {
            return audio(self.get(asked).await?, save).map(Direct::Whole);
        };
        let first = audio(self.get(Some(&piece(from))).await?, save)?;
        if first.status() == StatusCode::PARTIAL_CONTENT {
            if let Ok((_, _, total)) = bounds(&first) {
                let to = to.min(total - 1);
                if self.resumable(&first) {
                    if let Ok(reader) = Reader::new(self.clone(), Some(first), None, from, to) {
                        return Ok(Direct::Pieces(Span {
                            reader,
                            from,
                            to,
                            total,
                            partial: asked.is_some(),
                        }));
                    }
                }
            }
        } else if first.status() == StatusCode::OK {
            // No ranges here: this is the whole object, whatever was asked.
            return Ok(Direct::Whole(first));
        }
        audio(self.get(asked).await?, save).map(Direct::Whole)
    }

    /// The whole finite object in a temporary file, for an analysis that must
    /// not wait for the pace at which a browser reads its copy.
    pub(super) async fn spool(&self, limit: &SpoolLimit) -> Option<Spooled> {
        // Video sites send one long answer at a crawl; pieces arrive at full speed.
        let first = matches!(self, Self::Web { .. }).then(|| piece(0));
        let response = tokio::time::timeout(super::FIRST_BYTE_TIMEOUT, self.get(first.as_deref()))
            .await
            .ok()?
            .ok()?;
        let mut response = response;
        if response.status() == StatusCode::PARTIAL_CONTENT && first.is_some() {
            if self.resumable(&response) {
                return self.spool_pieces(response, limit).await;
            }
            response = tokio::time::timeout(super::FIRST_BYTE_TIMEOUT, self.get(None))
                .await
                .ok()?
                .ok()?;
        }
        if response.status() != StatusCode::OK {
            return None;
        }
        let len = response.content_length()?;
        spool_input(response, bytes::Bytes::new(), len, limit)
            .await
            .ok()
    }

    async fn spool_pieces(&self, response: Response, limit: &SpoolLimit) -> Option<Spooled> {
        let (_, _, len) = bounds(&response).ok()?;
        if len > limit.cap {
            return None;
        }
        let budget = limit
            .budget
            .clone()
            .try_acquire_many_owned((len / 1024 + 1) as u32)
            .ok()?;
        let _ = tokio::fs::create_dir_all(&limit.dir).await;
        let path = TempFile::create(&limit.dir, "in-", "").ok()?;
        let mut file = tokio::fs::File::create(&*path).await.ok()?;
        let mut head = Vec::new();
        let mut reader = Reader::new(self.clone(), Some(response), None, 0, len - 1).ok()?;
        while let Some(bytes) = reader.next().await.ok()? {
            if head.len() < HEAD {
                head.extend_from_slice(&bytes[..bytes.len().min(HEAD - head.len())]);
            }
            file.write_all(&bytes).await.ok()?;
        }
        file.flush().await.ok()?;
        (!playlist_like(&head)).then_some(Spooled {
            path,
            _budget: budget,
        })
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
    ///
    /// `seek`: seconds the conversion starts at (zero when it does not).
    pub(super) async fn prepare(
        &self,
        finite: bool,
        seek: f64,
        spool: Option<&SpoolLimit>,
    ) -> Result<Prepared, Refused> {
        let radio = matches!(self, Self::Web { radio: true, .. });
        let manifest = matches!(self, Self::Web { hls: true, .. });
        let first = match self {
            Self::Web { .. } => (!radio && !manifest).then(|| piece(0)),
            Self::Lease { .. } => Some("bytes=0-".to_owned()),
        };
        let mut response = self.get(first.as_deref()).await?;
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
        // A playlist is wanted whole, and so is a file whose later pieces could not be
        // checked to belong to it.
        if response.status() == StatusCode::PARTIAL_CONTENT
            && matches!(self, Self::Web { .. })
            && (playlist || !self.resumable(&response))
        {
            response = self.get(None).await?;
            if response.status() != StatusCode::OK {
                return Err(Refused::Failed);
            }
        }
        let continuous = radio && response.content_length().is_none();
        if continuous && finite {
            return Err(Refused::Indefinite);
        }
        if playlist || continuous {
            let mut feed = Feed {
                source: self.clone(),
                response,
                playlist,
                finite,
                skip: 0.0,
                pending: None,
            };
            if playlist && finite && seek > 0.0 {
                // Segment-accurate start: fetch only from the segment that
                // holds the seek point, not from the first segment.
                feed.skip = seek;
                let mut depth = 0;
                let (base, text) = feed.media_list(&mut depth).await?;
                if !text.lines().any(|l| l.trim() == "#EXT-X-ENDLIST") {
                    return Err(Refused::Failed);
                }
                feed.pending = Some((base, text));
            }
            return Ok(Prepared::Live(feed));
        }
        // A source that ignored `Range` can only be read once, front to back.
        // A conversion that must seek (a start offset, a chapter) spools it,
        // and so does an MP4 whose index (`moov`) is not at the front: FFmpeg
        // seeks to the end for it.
        let mut prefix = bytes::Bytes::new();
        let mut spool_it = seek > 0.0;
        // Declared length, before any byte is read (it shrinks as the body is).
        let declared = response.content_length();
        if response.status() == StatusCode::OK {
            if let (Some(_), Some(_)) = (spool, declared) {
                prefix = peek(&mut response).await?;
                spool_it |= mp4_index_not_first(&prefix);
            }
        }
        if spool_it && response.status() == StatusCode::OK {
            // No spool allowed, no declared length, or over the budget: a
            // refusal (502), never a half-served conversion.
            let (Some(spool), Some(len)) = (spool, declared) else {
                return Err(Refused::Failed);
            };
            return Ok(Prepared::Spooled(
                spool_input(response, prefix, len, spool).await?,
            ));
        }
        Ok(Prepared::Loopback(
            serve(self.clone(), response, prefix, declared).await?,
        ))
    }
}

/// The first bytes of a response (at least `PEEK`, or all of a shorter one).
async fn peek(response: &mut Response) -> Result<bytes::Bytes, Refused> {
    let mut head = Vec::new();
    while head.len() < PEEK {
        match chunk(response).await? {
            Some(bytes) => head.extend_from_slice(&bytes),
            None => break,
        }
    }
    Ok(head.into())
}

/// An MP4/M4A whose `moov` atom does not come right after `ftyp` (and small
/// boxes such as `free`): FFmpeg has to seek to find it.
pub(super) fn mp4_index_not_first(head: &[u8]) -> bool {
    if head.get(4..8) != Some(b"ftyp") {
        return false;
    }
    let mut at = 0usize;
    while let Some(entry) = head.get(at..at + 8) {
        let size = u32::from_be_bytes([entry[0], entry[1], entry[2], entry[3]]) as usize;
        match &entry[4..8] {
            b"moov" => return false,
            b"mdat" => return true,
            b"ftyp" | b"free" | b"skip" | b"wide" | b"pdin" | b"styp" if size >= 8 => at += size,
            _ => return true,
        }
    }
    // Undecided within the peeked bytes: assume the index is not first.
    true
}

/// The `Range` of the piece that starts at `from`.
const PIECE: u64 = 1024 * 1024;

fn piece(from: u64) -> String {
    format!("bytes={from}-{}", from + PIECE - 1)
}

/// Part of a finite object for a browser.
pub(super) struct Span {
    reader: Reader,
    from: u64,
    /// Last byte to deliver.
    to: u64,
    total: u64,
    partial: bool,
}

/// Reads part of one object from its source in pieces, and goes on at the byte reached when an
/// answer ends early or breaks. Video sites send one long answer at a crawl and cut it off after
/// a while. Browsers, conversions and analyses all read through this.
struct Reader {
    source: Remote,
    identity: Identity,
    /// The answer being read, and the last byte it declared.
    current: Option<(Response, u64)>,
    at: u64,
    /// Last byte wanted.
    to: u64,
    /// Failures in a row without a new byte.
    failures: u32,
    /// Answers asked for since byte `mark`.
    opens: u32,
    mark: u64,
    renewals: u32,
}

impl Reader {
    const TRIES: u32 = 3;
    /// At most this many answers for every [`Self::PROGRESS`] bytes: a site that breaks off
    /// after each byte must not be asked forever.
    const OPENS: u32 = 32;
    const PROGRESS: u64 = 16 * 1024;

    /// `first`: the answer already opened at `from`. Without one, `identity` says which object
    /// is meant.
    fn new(
        source: Remote,
        first: Option<Response>,
        identity: Option<Identity>,
        from: u64,
        to: u64,
    ) -> Result<Self, ()> {
        let (identity, current) = match first {
            Some(response) => {
                let (start, last, total) = bounds(&response)?;
                let own = Identity::of(&response, Some(total));
                if start != from || identity.is_some_and(|identity| identity != own) {
                    return Err(());
                }
                (own, Some((response, last)))
            }
            None => (identity.ok_or(())?, None),
        };
        Ok(Self {
            source,
            identity,
            current,
            at: from,
            to,
            failures: 0,
            opens: 0,
            mark: from,
            renewals: 2,
        })
    }

    async fn ask(&self) -> Result<Response, ()> {
        let to = match self.source {
            Remote::Web { .. } => self.to.min(self.at + PIECE - 1),
            Remote::Lease { .. } => self.to,
        };
        let range = format!("bytes={}-{to}", self.at);
        tokio::time::timeout(super::FIRST_BYTE_TIMEOUT, self.source.get(Some(&range)))
            .await
            .map_err(|_| ())?
    }

    async fn open(&mut self) -> Result<(Response, u64), ()> {
        let mut response = self.ask().await?;
        let refused = matches!(response.status().as_u16(), 401 | 403 | 404 | 410);
        if refused && self.renewals > 0 {
            self.renewals -= 1;
            self.source = self.source.renewed().await.ok_or(())?;
            response = self.ask().await?;
        }
        if response.status() != StatusCode::PARTIAL_CONTENT {
            return Err(());
        }
        let (first, last, total) = bounds(&response)?;
        if first != self.at || Identity::of(&response, Some(total)) != self.identity {
            return Err(());
        }
        Ok((response, last))
    }

    /// The next bytes, `None` once `to` was delivered.
    async fn next(&mut self) -> Result<Option<bytes::Bytes>, ()> {
        while self.at <= self.to {
            if self.current.is_none() {
                if self.opens >= Self::OPENS {
                    return Err(());
                }
                self.opens += 1;
                self.current = self.open().await.ok();
            }
            if let Some((mut response, last)) = self.current.take() {
                if let Ok(Some(mut bytes)) = chunk(&mut response).await {
                    let end = self.at + bytes.len() as u64;
                    if end > last + 1 {
                        // More than it declared: these are not the bytes of this place.
                        return Err(());
                    }
                    bytes.truncate((self.to - self.at + 1).min(bytes.len() as u64) as usize);
                    self.at = end;
                    self.failures = 0;
                    if self.at - self.mark >= Self::PROGRESS {
                        self.mark = self.at;
                        self.opens = 0;
                    }
                    self.current = Some((response, last));
                    return Ok(Some(bytes));
                }
            }
            // The end of a piece, or a connection that broke.
            if self.failures > 0 {
                if self.failures >= Self::TRIES {
                    return Err(());
                }
                tokio::time::sleep(Duration::from_millis(250 << self.failures)).await;
            }
            self.failures += 1;
        }
        Ok(None)
    }
}

pub(super) enum Direct {
    Pieces(Span),
    /// The answer of a source that is passed on as it is.
    Whole(Response),
}

/// Media servers and web hosts answer some errors with success and a page or a message instead
/// of the audio. That is not saved as a song. A player finds out by itself, and some hosts name
/// such a type for good audio, so playback gets everything.
fn audio(response: Response, save: bool) -> Result<Response, ()> {
    let kind = response.headers().get(header::CONTENT_TYPE);
    let kind = kind.and_then(|kind| kind.to_str().ok()).unwrap_or_default();
    let kind = kind.split(';').next().unwrap_or_default().trim();
    let page = [
        "text/html",
        "application/xhtml+xml",
        "application/json",
        "text/xml",
        "application/xml",
    ];
    let refused =
        save && response.status().is_success() && page.iter().any(|p| kind.eq_ignore_ascii_case(p));
    if refused {
        Err(())
    } else {
        Ok(response)
    }
}

/// First and last byte of one plain range; `None` for anything else.
fn plain_range(asked: &str) -> Option<(u64, u64)> {
    let (from, to) = asked.trim().strip_prefix("bytes=")?.split_once('-')?;
    let from = from.trim().parse().ok()?;
    let to = match to.trim() {
        "" => u64::MAX,
        to => to.parse().ok()?,
    };
    (from <= to).then_some((from, to))
}

impl Span {
    pub(super) fn status(&self) -> StatusCode {
        if self.partial {
            StatusCode::PARTIAL_CONTENT
        } else {
            StatusCode::OK
        }
    }

    pub(super) fn length(&self) -> u64 {
        self.to - self.from + 1
    }

    pub(super) fn content_range(&self) -> Option<String> {
        self.partial
            .then(|| format!("bytes {}-{}/{}", self.from, self.to, self.total))
    }

    pub(super) fn stream(
        self,
    ) -> impl futures_util::Stream<Item = Result<bytes::Bytes, std::io::Error>> {
        futures_util::stream::unfold(Some(self.reader), |reader| async move {
            let mut reader = reader?;
            match reader.next().await {
                Ok(bytes) => bytes.map(|bytes| (Ok(bytes), Some(reader))),
                Err(()) => Some((Err(std::io::Error::other("upstream read failed")), None)),
            }
        })
    }
}

async fn chunk(response: &mut Response) -> Result<Option<bytes::Bytes>, ()> {
    tokio::time::timeout(IDLE, response.chunk())
        .await
        .map_err(|_| ())?
        .map_err(|_| ())
}

async fn spool_input(
    mut response: Response,
    prefix: bytes::Bytes,
    len: u64,
    spool: &SpoolLimit,
) -> Result<Spooled, Refused> {
    if len == 0 || len > spool.cap {
        return Err(Refused::Failed);
    }
    let budget = spool
        .budget
        .clone()
        .try_acquire_many_owned((len / 1024 + 1) as u32)
        .map_err(|_| Refused::Failed)?;
    let _ = tokio::fs::create_dir_all(&spool.dir).await;
    let path = TempFile::create(&spool.dir, "in-", "").map_err(|_| Refused::Failed)?;
    let mut file = tokio::fs::File::create(&*path)
        .await
        .map_err(|_| Refused::Failed)?;
    let mut head = Vec::new();
    let mut count = 0u64;
    let mut next = Some(prefix).filter(|p| !p.is_empty());
    while let Some(bytes) = match next.take() {
        Some(bytes) => Some(bytes),
        None => chunk(&mut response).await?,
    } {
        count += bytes.len() as u64;
        if count > len {
            return Err(Refused::Failed);
        }
        if head.len() < HEAD {
            head.extend_from_slice(&bytes[..bytes.len().min(HEAD - head.len())]);
        }
        file.write_all(&bytes).await.map_err(|_| Refused::Failed)?;
    }
    file.flush().await.map_err(|_| Refused::Failed)?;
    if count != len || playlist_like(&head) {
        return Err(Refused::Failed);
    }
    Ok(Spooled {
        path,
        _budget: budget,
    })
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

    async fn read_list(&mut self) -> Result<(Url, String), ()> {
        let base = self.response.url().clone();
        let mut list = Vec::new();
        while let Some(bytes) = chunk(&mut self.response).await? {
            if list.len() + bytes.len() > MAX_LIST {
                return Err(());
            }
            list.extend_from_slice(&bytes);
        }
        let text = String::from_utf8(list).map_err(|_| ())?;
        if !text.trim_start().starts_with("#EXTM3U") {
            return Err(());
        }
        Ok((base, text))
    }

    /// The media playlist, following master playlists down to it.
    async fn media_list(&mut self, depth: &mut u32) -> Result<(Url, String), ()> {
        loop {
            let (base, text) = self.read_list().await?;
            if !text.lines().any(|l| l.starts_with("#EXT-X-STREAM-INF:")) {
                return Ok((base, text));
            }
            *depth += 1;
            if *depth > 4 {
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
        }
    }

    async fn hls(mut self, out: &mut (impl AsyncWrite + Unpin)) -> Result<(), ()> {
        let mut next: Option<u64> = None;
        let mut init = None;
        let mut depth = 0;
        let mut progress = tokio::time::Instant::now();
        loop {
            let (base, text) = match self.pending.take() {
                Some(read) => read,
                None => self.media_list(&mut depth).await?,
            };
            let text = text.as_str();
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
            let (mut elapsed, mut dur) = (0.0f64, 0.0f64);
            for line in text.lines().map(str::trim) {
                if let Some(v) = line.strip_prefix("#EXTINF:") {
                    dur = v
                        .split(',')
                        .next()
                        .and_then(|d| d.parse().ok())
                        .unwrap_or(0.0);
                } else if let Some(v) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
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
                    elapsed += dur;
                    dur = 0.0;
                    if self.finite && self.skip > 0.0 && elapsed <= self.skip {
                        // Wholly before the seek point: counted, never fetched.
                        next = Some(sequence.checked_add(1).ok_or(())?);
                        previous = Some(part);
                        sequence = sequence.checked_add(1).ok_or(())?;
                        continue;
                    }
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
    _spool: Option<Spooled>,
}

impl PumpGuard {
    pub(super) fn start(feed: Feed, mut stdin: tokio::process::ChildStdin) -> Self {
        Self {
            pump: Some(tokio::spawn(async move { feed.write(&mut stdin).await })),
            loopback: None,
            _spool: None,
        }
    }

    pub(super) fn spooled(spool: Spooled) -> Self {
        Self {
            pump: None,
            loopback: None,
            _spool: Some(spool),
        }
    }

    pub(super) fn serving(loopback: Loopback) -> Self {
        Self {
            pump: None,
            loopback: Some(loopback),
            _spool: None,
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
    /// Keeps a media-server lease from being evicted mid-conversion.
    _pin: Option<Box<dyn std::any::Any + Send + Sync>>,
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
    /// Bytes already taken from `first` (a sniff); delivered before the rest.
    prefix: Mutex<Option<bytes::Bytes>>,
    /// The upstream answered the first `Range` with a 206: later ranges can be
    /// requested and checked against `identity`.
    ranges: bool,
    identity: Identity,
    failed: Arc<AtomicBool>,
    local: SocketAddr,
}

async fn serve(
    source: Remote,
    first: Response,
    prefix: bytes::Bytes,
    declared: Option<u64>,
) -> Result<Loopback, ()> {
    let (ranges, total) = if first.status() == StatusCode::PARTIAL_CONTENT {
        let (from, _, total) = bounds(&first)?;
        if from != 0 {
            return Err(());
        }
        (true, Some(total))
    } else {
        (false, declared)
    };
    let token = uuid::Uuid::new_v4().simple().to_string();
    let failed = Arc::new(AtomicBool::new(false));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|_| ())?;
    let local = listener.local_addr().map_err(|_| ())?;
    let shared_source = source.clone();
    let shared = Arc::new(Shared {
        local,
        source,
        token: token.clone(),
        identity: Identity::of(&first, total),
        first: Mutex::new(Some(first)),
        prefix: Mutex::new(Some(prefix).filter(|p| !p.is_empty())),
        ranges,
        failed: failed.clone(),
    });
    let url = format!("http://{local}/{token}");
    let app = Router::new()
        .route("/{token}", get(handle))
        .with_state(shared);
    let task = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });
    let _pin = match &shared_source {
        Remote::Lease { server, input } => server.pin_lease(input),
        Remote::Web { .. } => None,
    };
    Ok(Loopback {
        _pin,
        url,
        failed,
        task,
    })
}

fn empty(status: StatusCode) -> axum::response::Response {
    axum::response::Response::builder()
        .status(status)
        .body(axum::body::Body::empty())
        .expect("empty response")
}

/// The account that owns the TCP connection `client` -> `server` on this
/// host, from a `/proc/net/tcp` (IPv4) or `/proc/net/tcp6` (IPv6) table.
pub(super) fn connection_owner(table: &str, client: SocketAddr, server: SocketAddr) -> Option<u32> {
    let column = |addr: SocketAddr| match addr {
        SocketAddr::V4(v4) => format!(
            "{:08X}:{:04X}",
            u32::from_ne_bytes(v4.ip().octets()),
            v4.port()
        ),
        SocketAddr::V6(v6) => {
            let words: String = v6
                .ip()
                .octets()
                .chunks_exact(4)
                .map(|w| format!("{:08X}", u32::from_ne_bytes([w[0], w[1], w[2], w[3]])))
                .collect();
            format!("{words}:{:04X}", v6.port())
        }
    };
    let (client, server) = (column(client), column(server));
    table.lines().skip(1).find_map(|line| {
        let f: Vec<&str> = line.split_whitespace().collect();
        (f.get(1) == Some(&client.as_str()) && f.get(2) == Some(&server.as_str()))
            .then(|| f.get(7)?.parse().ok())
            .flatten()
    })
}

/// Another local account must not be able to read this conversion's input,
/// even though the URL is visible in the process list: only a connection
/// owned by our own (effective) account is served. Fails closed when the
/// kernel table cannot be read. (No such check exists off Linux, where the
/// token in the URL is the only barrier.) Blocking: call from
/// `spawn_blocking`.
pub(super) fn same_account(client: SocketAddr, server: SocketAddr) -> bool {
    #[cfg(target_os = "linux")]
    {
        let file = if client.is_ipv4() {
            "/proc/net/tcp"
        } else {
            "/proc/net/tcp6"
        };
        let Ok(table) = std::fs::read_to_string(file) else {
            return false;
        };
        // SAFETY: geteuid has no preconditions and cannot fail.
        let me = unsafe { libc::geteuid() };
        connection_owner(&table, client, server).is_some_and(|uid| uid == me)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (client, server);
        true
    }
}

async fn handle(
    State(shared): State<Arc<Shared>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    method: Method,
    Route(token): Route<String>,
    headers: HeaderMap,
) -> axum::response::Response {
    if token != shared.token {
        return empty(StatusCode::NOT_FOUND);
    }
    // A probe must not consume the one response a sequential source has.
    if method != Method::GET {
        return empty(StatusCode::METHOD_NOT_ALLOWED);
    }
    let local = shared.local;
    if !tokio::task::spawn_blocking(move || same_account(peer, local))
        .await
        .unwrap_or(false)
    {
        return empty(StatusCode::FORBIDDEN);
    }
    let asked = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let total = shared.identity.total;
    let (from, to, partial) = if shared.ranges {
        let len = total.unwrap_or(0);
        if len == 0 {
            return empty(StatusCode::RANGE_NOT_SATISFIABLE);
        }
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
    let pending = if from == 0 {
        shared.prefix.lock().unwrap().take()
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
    let (reader, current) = if shared.ranges {
        let identity = Some(shared.identity.clone());
        let Ok(reader) = Reader::new(shared.source.clone(), current, identity, from, to) else {
            shared.failed.store(true, Ordering::SeqCst);
            return empty(StatusCode::BAD_GATEWAY);
        };
        (Some(reader), None)
    } else {
        (None, current)
    };
    let state = Body {
        shared,
        offset: from,
        end: to,
        reader,
        current,
        pending,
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

/// The magic numbers of the audio containers the input whitelist accepts.
fn audio_magic(head: &[u8]) -> bool {
    const PREFIXES: [&[u8]; 11] = [
        b"RIFF",
        b"RF64",
        b"ID3",
        b"fLaC",
        b"OggS",
        b"FORM",
        b"wvpk",
        b"MAC ",
        b"ADIF",
        b"caff",
        &[0x1A, 0x45, 0xDF, 0xA3],
    ];
    PREFIXES.iter().any(|m| head.starts_with(m))
        || head.get(4..8) == Some(b"ftyp")
        // MPEG audio / ADTS frame sync.
        || (head.len() >= 2 && head[0] == 0xFF && head[1] & 0xE0 == 0xE0)
}

/// Text FFmpeg would read as a playlist or manifest and follow to other URLs.
/// Real media does not begin with a text byte-order mark and does not read as
/// plain text. This is a second line of defence behind the demuxer whitelist.
pub(super) fn playlist_like(head: &[u8]) -> bool {
    const MARKERS: [&str; 14] = [
        "<?xml",
        "<mpd",
        "#extm3u",
        "#extinf",
        "<smil",
        "<asx",
        "[playlist]",
        "<ism",
        "<!doctype",
        "<html",
        "<playlist",
        "ffconcat",
        "<feed",
        "<rss",
    ];
    let head = &head[..head.len().min(HEAD)];
    if head.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return true;
    }
    let printable = |b: u8| matches!(b, 9 | 10 | 13 | 0x20..=0x7e);
    let utf16_mark = (head.starts_with(&[0xFF, 0xFE]) && head.get(3) == Some(&0))
        || (head.starts_with(&[0xFE, 0xFF]) && head.get(2) == Some(&0));
    // A binary audio container is audio, whatever text its metadata chunks
    // hold (an iXML or ID3 tag may legitimately contain "<?xml" or "<html").
    if !utf16_mark && audio_magic(head) {
        return false;
    }
    // UTF-16 text, with or without a mark: nearly every pair is one ASCII byte
    // and one NUL. Audio that starts with silence is NUL pairs, not these.
    let pairs = head.len() / 2;
    let ascii_pairs = head
        .chunks_exact(2)
        .filter(|p| (p[0] == 0 && printable(p[1])) || (p[1] == 0 && printable(p[0])))
        .count();
    if utf16_mark || (pairs >= 4 && ascii_pairs * 10 >= pairs * 9) {
        return true;
    }
    let text: Vec<u8> = head.iter().map(u8::to_ascii_lowercase).collect();
    let plain = text.iter().all(|b| printable(*b));
    plain
        || MARKERS
            .iter()
            .any(|m| text.windows(m.len()).any(|w| w == m.as_bytes()))
}

struct Body {
    shared: Arc<Shared>,
    offset: u64,
    /// Last byte to deliver; `u64::MAX` when the length is unknown.
    end: u64,
    /// A source with ranges.
    reader: Option<Reader>,
    /// The one answer of a source without them.
    current: Option<Response>,
    /// Sniffed bytes that precede the rest of `current`.
    pending: Option<bytes::Bytes>,
    /// Held back until the first kilobyte can be classified.
    head: Option<Vec<u8>>,
    done: bool,
}

impl Body {
    fn release(&mut self, bytes: bytes::Bytes, last: bool) -> Result<Option<bytes::Bytes>, ()> {
        let Some(head) = &mut self.head else {
            return Ok(Some(bytes));
        };
        head.extend_from_slice(&bytes);
        if head.len() < HEAD && !last {
            return Ok(Some(bytes::Bytes::new()));
        }
        if playlist_like(head) {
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
            let next = match (&mut self.reader, self.pending.take()) {
                (Some(reader), _) => reader.next().await?,
                (None, Some(bytes)) => Some(bytes),
                (None, None) => chunk(self.current.as_mut().ok_or(())?).await?,
            };
            match next {
                Some(mut bytes) => {
                    let room = self.end - self.offset;
                    if bytes.len() as u64 > room {
                        bytes.truncate(room as usize + 1);
                    }
                    self.offset += bytes.len() as u64;
                    let last = self.offset > self.end;
                    match self.release(bytes, last)? {
                        Some(out) if out.is_empty() => {}
                        out => return Ok(out),
                    }
                }
                None if self.end == u64::MAX && self.offset > 0 => self.done = true,
                // A declared length that was not met.
                None => return Err(()),
            }
        }
    }
}
