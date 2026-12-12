//! All remote reads stay here. FFmpeg gets either a seekable, anonymous
//! regular file or a live stream of media bytes, never a playlist URL.
use crate::net_policy::NetPolicy;
use burrata_providers::playback_sources_host::MediaServerPlayback;
use reqwest::{header, Response, StatusCode};
use std::{path::Path, sync::Arc, time::Duration};
use tokio::io::{AsyncSeekExt, AsyncWrite, AsyncWriteExt};
use url::Url;

const MAX_FILE: u64 = 512 * 1024 * 1024;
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
    Seekable(std::fs::File),
    Live(Feed),
}

pub(super) struct Feed {
    source: Remote,
    response: Response,
    playlist: bool,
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

    pub(super) async fn prepare(&self, dir: &Path, seek: bool) -> Result<Prepared, ()> {
        let radio = matches!(self, Self::Web { radio: true, .. });
        let manifest = matches!(self, Self::Web { hls: true, .. });
        let response = self
            .get((!radio && !manifest).then_some("bytes=0-"))
            .await?;
        if !matches!(
            response.status(),
            StatusCode::OK | StatusCode::PARTIAL_CONTENT
        ) {
            return Err(());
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
        let feed = Feed {
            source: self.clone(),
            response,
            playlist,
        };
        if !seek && (playlist || continuous) {
            return Ok(Prepared::Live(feed));
        }

        tokio::fs::create_dir_all(dir).await.map_err(|_| ())?;
        let file = tempfile::tempfile_in(dir).map_err(|_| ())?;
        let mut file = tokio::fs::File::from_std(file);
        feed.write(&mut file, Some(MAX_FILE)).await?;
        file.flush().await.map_err(|_| ())?;
        file.rewind().await.map_err(|_| ())?;
        Ok(Prepared::Seekable(file.into_std().await))
    }
}

async fn chunk(response: &mut Response) -> Result<Option<bytes::Bytes>, ()> {
    tokio::time::timeout(IDLE, response.chunk())
        .await
        .map_err(|_| ())?
        .map_err(|_| ())
}

async fn copy(
    response: &mut Response,
    out: &mut (impl AsyncWrite + Unpin),
    budget: &mut Option<u64>,
) -> Result<u64, ()> {
    let mut count = 0u64;
    while let Some(bytes) = chunk(response).await? {
        let len = bytes.len() as u64;
        if let Some(left) = budget {
            *left = left.checked_sub(len).ok_or(())?;
        }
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
    async fn write(
        mut self,
        out: &mut (impl AsyncWrite + Unpin),
        mut budget: Option<u64>,
    ) -> Result<(), ()> {
        if self.playlist {
            return self.hls(out, &mut budget).await;
        }
        if self.response.status() == StatusCode::OK {
            return copy(&mut self.response, out, &mut budget).await.map(|_| ());
        }
        // Some media servers cap each open-ended Range. Require a complete,
        // contiguous object, even when FFmpeg could decode a prefix.
        let mut offset = 0;
        let total = bounds(&self.response)?.2;
        if budget.is_some_and(|left| total > left) {
            return Err(());
        }
        for _ in 0..1024 {
            let (first, last, size) = bounds(&self.response)?;
            if first != offset
                || size != total
                || self.response.status() != StatusCode::PARTIAL_CONTENT
            {
                return Err(());
            }
            offset += copy(&mut self.response, out, &mut budget).await?;
            if offset != last + 1 {
                return Err(());
            }
            if offset == total {
                return Ok(());
            }
            self.response = self.source.get(Some(&format!("bytes={offset}-"))).await?;
        }
        Err(())
    }

    async fn hls(
        mut self,
        out: &mut (impl AsyncWrite + Unpin),
        budget: &mut Option<u64>,
    ) -> Result<(), ()> {
        let mut next = None;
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
            let mut sequence = 0u64;
            let mut poll = Duration::from_secs(2);
            let mut range = None;
            let mut previous = None;
            let mut map = None;
            let mut ended = false;
            for line in text.lines().map(str::trim) {
                if let Some(v) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
                    sequence = v.parse().map_err(|_| ())?;
                } else if let Some(v) = line.strip_prefix("#EXT-X-TARGETDURATION:") {
                    poll =
                        Duration::from_millis(v.parse::<u64>().map_err(|_| ())?.clamp(1, 20) * 500);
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
                        if next.is_some_and(|wanted| sequence != wanted) {
                            return Err(());
                        }
                        if map != init {
                            if let Some(header) = &map {
                                header.write(&self.source, out, budget).await?;
                            }
                            init = map.clone();
                        }
                        part.write(&self.source, out, budget).await?;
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
            if progress.elapsed() > IDLE {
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

    async fn write(
        &self,
        source: &Remote,
        out: &mut (impl AsyncWrite + Unpin),
        budget: &mut Option<u64>,
    ) -> Result<(), ()> {
        let range = self.span.map(|(a, b)| format!("bytes={a}-{}", b - 1));
        let mut response = source.related(&self.url, range.as_deref()).await?;
        if let Some((start, end)) = self.span {
            let (first, last, _) = bounds(&response)?;
            if first != start || last + 1 != end {
                return Err(());
            }
        }
        let count = copy(&mut response, out, budget).await?;
        if self.span.is_some_and(|(a, b)| count != b - a) {
            return Err(());
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct PumpGuard(Option<tokio::task::JoinHandle<Result<(), ()>>>);

impl PumpGuard {
    pub(super) fn start(feed: Feed, mut stdin: tokio::process::ChildStdin) -> Self {
        Self(Some(tokio::spawn(async move {
            feed.write(&mut stdin, None).await
        })))
    }

    pub(super) async fn finish(&mut self) -> Result<(), ()> {
        if let Some(task) = &mut self.0 {
            task.await.map_err(|_| ())??;
        }
        Ok(())
    }
}

impl Drop for PumpGuard {
    fn drop(&mut self) {
        if let Some(task) = self.0.take() {
            task.abort();
        }
    }
}
