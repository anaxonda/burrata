//! Bounded, policy-checked capture of a radio station's audio for song
//! recognition. FFmpeg never opens a station URL: plain streams are piped in
//! from a vetted response, and HLS stations are fetched here (playlist, then
//! the most recent segments) and handed over as concatenated bytes.
//!
//! Trust follows the saved station: an owner-added `custom:` station may reach
//! its own host (any port, private addresses included), a community-catalog
//! station only its exact origin, and everything else (redirects, variant
//! playlists, segments, init maps on any other host) must be public.
use super::validate_stream_url;
use std::net::SocketAddr;
use std::time::Duration;

const MAX_PLAYLIST: usize = 1024 * 1024;
const MAX_SEGMENT: usize = 8 * 1024 * 1024;
const MAX_CAPTURE: usize = 16 * 1024 * 1024;
const MAX_SEGMENTS: usize = 10;
const WANTED_SECONDS: f64 = 14.0;
const MAX_REDIRECTS: usize = 5;
const MAX_MASTER_DEPTH: u32 = 3;
const HLS_DEADLINE: Duration = Duration::from_secs(20);

/// What a station's own address entitles it to beyond public destinations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StationTrust {
    Public,
    /// Owner-added station: its host, any port.
    Host(String),
    /// Community-catalog station: its exact origin only.
    Origin(url::Origin),
}

impl StationTrust {
    /// Derived from the server-validated id prefix, never a serialized flag.
    pub fn for_station(id: &str, stream_url: &str, builtin: bool) -> Self {
        let parsed = url::Url::parse(stream_url).ok();
        if id.starts_with("custom:") {
            parsed
                .and_then(|u| u.host_str().map(host_key))
                .map_or(Self::Public, Self::Host)
        } else if builtin {
            Self::Public
        } else {
            parsed.map_or(Self::Public, |u| Self::Origin(u.origin()))
        }
    }

    fn grants(&self, url: &url::Url) -> bool {
        match self {
            Self::Public => false,
            Self::Host(host) => url.host_str().map(host_key).as_ref() == Some(host),
            Self::Origin(origin) => url.origin() == *origin,
        }
    }
}

fn host_key(host: &str) -> String {
    host.trim_end_matches('.').to_ascii_lowercase()
}

pub enum StationCapture {
    /// A live audio body to pipe in.
    Stream(reqwest::Response),
    /// Concatenated recent HLS segments (init section first).
    Segments(Vec<u8>),
}

async fn vet(url: &url::Url, trust: &StationTrust) -> Result<Vec<SocketAddr>, String> {
    let port = url
        .port_or_known_default()
        .ok_or("Radio stream has no port")?;
    let mut addresses = if trust.grants(url) {
        let host = url.host_str().ok_or("Radio stream has no host")?;
        let found = tokio::time::timeout(
            Duration::from_secs(10),
            tokio::net::lookup_host((host, port)),
        )
        .await
        .map_err(|_| "DNS lookup timed out")?
        .map_err(|e| format!("DNS lookup failed: {e}"))?
        .collect::<Vec<_>>();
        if found.is_empty() {
            return Err("DNS lookup returned no address".into());
        }
        found
    } else {
        crate::net_safety::resolve_public_addresses(url).await?
    };
    for address in &mut addresses {
        address.set_port(port);
    }
    Ok(addresses)
}

/// One GET, following redirects only to destinations the trust allows (every
/// hop is vetted; nothing is forwarded across hops).
async fn get(start: &url::Url, trust: &StationTrust) -> Result<reqwest::Response, String> {
    let mut current = start.clone();
    let mut seen = std::collections::HashSet::new();
    for hop in 0..=MAX_REDIRECTS {
        current = validate_stream_url(current.as_str())?;
        current.set_fragment(None);
        if !seen.insert(current.to_string()) {
            return Err("Radio stream redirect loop".into());
        }
        let addresses = vet(&current, trust).await?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(3))
            .resolve_to_addrs(
                current.host_str().ok_or("Radio stream has no host")?,
                &addresses,
            )
            .build()
            .map_err(|e| format!("Could not prepare radio transport: {e}"))?;
        let response = client
            .get(current.clone())
            .header("Icy-MetaData", "0")
            .send()
            .await
            .map_err(|e| format!("Radio stream request failed: {e}"))?;
        if response.status().is_redirection() {
            if hop == MAX_REDIRECTS {
                break;
            }
            let location = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|h| h.to_str().ok())
                .ok_or("Radio redirect has no valid destination")?;
            current = current
                .join(location)
                .map_err(|_| "Radio redirect destination is invalid")?;
            continue;
        }
        if !response.status().is_success() {
            return Err(format!(
                "Radio stream returned HTTP {}",
                response.status().as_u16()
            ));
        }
        return Ok(response);
    }
    Err("Radio stream exceeded redirect limit".into())
}

fn mime_of(response: &reqwest::Response) -> String {
    response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|h| h.to_str().ok())
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}

fn is_playlist_mime(mime: &str) -> bool {
    mime.ends_with("mpegurl")
}

async fn read_capped(mut response: reqwest::Response, cap: usize) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    while let Some(bytes) = response
        .chunk()
        .await
        .map_err(|e| format!("Radio stream read failed: {e}"))?
    {
        if body.len() + bytes.len() > cap {
            return Err("Radio response exceeded its size limit".into());
        }
        body.extend_from_slice(&bytes);
    }
    Ok(body)
}

/// Open a station for a short capture: a plain audio body, or (HLS) the
/// concatenated recent segments.
pub async fn open_station_capture(
    url: &str,
    trust: &StationTrust,
) -> Result<StationCapture, String> {
    let start = validate_stream_url(url)?;
    let response = get(&start, trust).await?;
    let mime = mime_of(&response);
    if is_playlist_mime(&mime) {
        let base = response.url().clone();
        let text = playlist_text(read_capped(response, MAX_PLAYLIST).await?)?;
        return tokio::time::timeout(HLS_DEADLINE, hls_capture(base, text, trust))
            .await
            .map_err(|_| "HLS capture timed out".to_string())?
            .map(StationCapture::Segments);
    }
    if !super::radio_audio_content_type(&mime) {
        return Err("Radio stream did not return a plain audio content type".into());
    }
    Ok(StationCapture::Stream(response))
}

fn playlist_text(bytes: Vec<u8>) -> Result<String, String> {
    let text = String::from_utf8(bytes).map_err(|_| "HLS playlist is not text")?;
    if !text.trim_start().starts_with("#EXTM3U") {
        return Err("Radio playlist is not HLS".into());
    }
    Ok(text)
}

fn quoted<'a>(attrs: &'a str, key: &str) -> Option<&'a str> {
    let (_, value) = attrs.split_once(&format!("{key}=\""))?;
    Some(value.split_once('"')?.0)
}

struct Segment {
    url: url::Url,
    duration: f64,
    map: Option<url::Url>,
}

fn parse_media(base: &url::Url, text: &str) -> Result<Vec<Segment>, String> {
    let mut segments = Vec::new();
    let (mut duration, mut map) = (0.0f64, None);
    for line in text.lines().map(str::trim) {
        if let Some(v) = line.strip_prefix("#EXTINF:") {
            duration = v
                .split(',')
                .next()
                .and_then(|d| d.parse().ok())
                .unwrap_or(0.0);
        } else if line.starts_with("#EXT-X-KEY:") && !line.contains("METHOD=NONE") {
            return Err("Encrypted HLS stations are not supported for recognition".into());
        } else if line.starts_with("#EXT-X-BYTERANGE:") || line.contains("BYTERANGE=") {
            return Err("Byte-range HLS stations are not supported for recognition".into());
        } else if let Some(v) = line.strip_prefix("#EXT-X-MAP:") {
            let uri = quoted(v, "URI").ok_or("HLS map has no URI")?;
            map = Some(base.join(uri).map_err(|_| "HLS map URI is invalid")?);
        } else if !line.is_empty() && !line.starts_with('#') {
            segments.push(Segment {
                url: base.join(line).map_err(|_| "HLS segment URI is invalid")?,
                duration: std::mem::take(&mut duration),
                map: map.clone(),
            });
        }
    }
    if segments.is_empty() {
        return Err("HLS playlist has no segments".into());
    }
    Ok(segments)
}

async fn hls_capture(
    mut base: url::Url,
    mut text: String,
    trust: &StationTrust,
) -> Result<Vec<u8>, String> {
    // Follow master playlists down to a media playlist.
    for depth in 0.. {
        if !text.lines().any(|l| l.starts_with("#EXT-X-STREAM-INF:")) {
            break;
        }
        if depth >= MAX_MASTER_DEPTH {
            return Err("HLS playlist nesting is too deep".into());
        }
        let variant = text
            .lines()
            .filter(|l| l.starts_with("#EXT-X-MEDIA:") && l.contains("TYPE=AUDIO"))
            .find_map(|l| quoted(l, "URI"))
            .or_else(|| {
                text.lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty() && !l.starts_with('#'))
            })
            .ok_or("HLS master playlist has no variant")?;
        let next = base
            .join(variant)
            .map_err(|_| "HLS variant URI is invalid")?;
        let response = get(&next, trust).await?;
        base = response.url().clone();
        text = playlist_text(read_capped(response, MAX_PLAYLIST).await?)?;
    }
    let segments = parse_media(&base, &text)?;
    // The newest segments covering the capture window (a live window is
    // joined at its tail; a short playlist simply yields what it has).
    let mut start = segments.len();
    let mut seconds = 0.0;
    while start > 0 && segments.len() - start < MAX_SEGMENTS && seconds < WANTED_SECONDS {
        start -= 1;
        seconds += segments[start].duration.max(1.0);
    }
    let mut out = Vec::new();
    let mut init: Option<&url::Url> = None;
    for segment in &segments[start..] {
        if segment.map.as_ref() != init {
            if let Some(map) = &segment.map {
                fetch_part(map, trust, &mut out).await?;
            }
            init = segment.map.as_ref();
        }
        fetch_part(&segment.url, trust, &mut out).await?;
    }
    Ok(out)
}

async fn fetch_part(url: &url::Url, trust: &StationTrust, out: &mut Vec<u8>) -> Result<(), String> {
    let response = get(url, trust).await?;
    if is_playlist_mime(&mime_of(&response)) {
        return Err("HLS segment is a playlist".into());
    }
    let body = read_capped(response, MAX_SEGMENT).await?;
    if out.len() + body.len() > MAX_CAPTURE {
        return Err("HLS capture exceeded its size limit".into());
    }
    out.extend_from_slice(&body);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        http::{header, StatusCode},
        response::IntoResponse,
        routing::get as route,
        Router,
    };

    async fn serve(router: Router) -> u16 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        port
    }

    fn playlist(body: String) -> impl IntoResponse {
        (
            [(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")],
            body,
        )
    }

    fn live(first: u32, count: u32, prefix: &str) -> String {
        let mut text = format!(
            "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:{first}\n"
        );
        for n in first..first + count {
            text.push_str(&format!("#EXTINF:4.0,\n{prefix}seg{n}.aac\n"));
        }
        text
    }

    fn segment_router() -> Router {
        Router::new().route(
            "/{name}",
            route(
                |axum::extract::Path(name): axum::extract::Path<String>| async move {
                    ([(header::CONTENT_TYPE, "audio/aac")], format!("[{name}]"))
                },
            ),
        )
    }

    fn catalog(port: u16) -> (String, StationTrust) {
        let url = format!("http://127.0.0.1:{port}/live.m3u8");
        let trust = StationTrust::for_station("rb:x", &url, false);
        (url, trust)
    }

    async fn bytes(url: &str, trust: &StationTrust) -> Result<String, String> {
        match open_station_capture(url, trust).await? {
            StationCapture::Segments(b) => Ok(String::from_utf8(b).unwrap()),
            StationCapture::Stream(_) => Err("plain stream".into()),
        }
    }

    #[tokio::test]
    async fn live_window_yields_the_newest_segments_covering_the_capture() {
        let app =
            segment_router().route("/live.m3u8", route(|| async { playlist(live(100, 8, "")) }));
        let (url, trust) = catalog(serve(app).await);
        // 4 s segments: the last four make 16 s >= the 14 s target.
        assert_eq!(
            bytes(&url, &trust).await.unwrap(),
            "[seg104.aac][seg105.aac][seg106.aac][seg107.aac]"
        );
    }

    #[tokio::test]
    async fn master_playlists_and_fragment_maps_are_followed() {
        let app = segment_router()
            .route(
                "/live.m3u8",
                route(|| async {
                    playlist("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=64000\nmedia.m3u8\n".into())
                }),
            )
            .route(
                "/media.m3u8",
                route(|| async {
                    playlist(
                        "#EXTM3U\n#EXT-X-TARGETDURATION:20\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:20.0,\nfrag1.m4s\n#EXTINF:20.0,\nfrag2.m4s\n"
                            .into(),
                    )
                }),
            );
        let (url, trust) = catalog(serve(app).await);
        assert_eq!(bytes(&url, &trust).await.unwrap(), "[init.mp4][frag2.m4s]");
    }

    #[tokio::test]
    async fn catalog_station_redirect_to_another_origin_is_refused() {
        let other = serve(segment_router()).await;
        let app = Router::new().route(
            "/live.m3u8",
            route(move || async move {
                (
                    StatusCode::FOUND,
                    [(
                        header::LOCATION,
                        format!("http://127.0.0.1:{other}/seg1.aac"),
                    )],
                )
            }),
        );
        let (url, trust) = catalog(serve(app).await);
        let error = open_station_capture(&url, &trust).await.err().unwrap();
        assert!(error.contains("nonpublic"), "{error}");
    }

    #[tokio::test]
    async fn segment_url_at_a_private_address_is_refused_for_catalog_stations() {
        let other = serve(segment_router()).await;
        let app = Router::new().route(
            "/live.m3u8",
            route(
                move || async move { playlist(live(1, 4, &format!("http://127.0.0.1:{other}/"))) },
            ),
        );
        let (url, trust) = catalog(serve(app).await);
        let error = bytes(&url, &trust).await.unwrap_err();
        assert!(error.contains("nonpublic"), "{error}");
    }

    #[tokio::test]
    async fn custom_station_reaches_its_own_host_on_other_ports_but_builtin_stays_public() {
        let other = serve(segment_router()).await;
        let app = Router::new().route(
            "/live.m3u8",
            route(
                move || async move { playlist(live(1, 4, &format!("http://127.0.0.1:{other}/"))) },
            ),
        );
        let port = serve(app).await;
        let url = format!("http://127.0.0.1:{port}/live.m3u8");
        let custom = StationTrust::for_station("custom:abc", &url, false);
        assert!(bytes(&url, &custom).await.unwrap().ends_with("[seg4.aac]"));
        let builtin = StationTrust::for_station("builtin", &url, true);
        assert!(bytes(&url, &builtin)
            .await
            .unwrap_err()
            .contains("nonpublic"));
    }

    #[tokio::test]
    async fn encrypted_and_oversized_hls_is_refused_cleanly() {
        let app = segment_router()
            .route(
                "/live.m3u8",
                route(|| async {
                    playlist(
                        "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"k\"\n#EXTINF:4.0,\nseg1.aac\n"
                            .into(),
                    )
                }),
            )
            .route(
                "/big/live.m3u8",
                route(|| async { playlist(live(1, 1, "")) }),
            )
            .route(
                "/big/{name}",
                route(|| async {
                    (
                        [(header::CONTENT_TYPE, "audio/aac")],
                        vec![0u8; MAX_SEGMENT + 1],
                    )
                }),
            );
        let port = serve(app).await;
        let (url, trust) = catalog(port);
        assert!(bytes(&url, &trust).await.unwrap_err().contains("Encrypted"));
        let big = format!("http://127.0.0.1:{port}/big/live.m3u8");
        assert!(bytes(&big, &trust)
            .await
            .unwrap_err()
            .contains("size limit"));
    }
}
