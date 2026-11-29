use reqwest::{header, redirect::Policy, Client, StatusCode};
use std::{
    collections::HashSet,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio::{
    io::AsyncWriteExt,
    sync::{watch, Semaphore},
};
use url::{Host, Url};

const MAX_REDIRECTS: usize = 3;
const MAX_HTML_BYTES: usize = 4 * 1024 * 1024;
static BANDCAMP_PUBLIC_READS: Semaphore = Semaphore::const_new(2);
static BANDCAMP_CATALOG_READS: Semaphore = Semaphore::const_new(1);
static BANDCAMP_STREAM_DOWNLOADS: Semaphore = Semaphore::const_new(1);
static BACKOFF_UNTIL: Mutex<Option<Instant>> = Mutex::new(None);

fn retry_delay(value: Option<&str>, now: chrono::DateTime<chrono::Utc>) -> Duration {
    let seconds = value.and_then(|value| {
        value.trim().parse::<u64>().ok().or_else(|| {
            let retry = chrono::DateTime::parse_from_rfc2822(value).ok()?;
            u64::try_from((retry.with_timezone(&chrono::Utc) - now).num_seconds()).ok()
        })
    });
    Duration::from_secs(seconds.unwrap_or(30).clamp(1, 3600))
}

fn is_backing_off(backoff: &Mutex<Option<Instant>>) -> bool {
    backoff
        .lock()
        .ok()
        .and_then(|until| *until)
        .is_some_and(|until| until > Instant::now())
}

fn record_backoff(backoff: &Mutex<Option<Instant>>, headers: &header::HeaderMap) {
    let retry_after = headers
        .get(header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok());
    let until = Instant::now() + retry_delay(retry_after, chrono::Utc::now());
    if let Ok(mut previous) = backoff.lock() {
        *previous = Some(previous.map_or(until, |earlier| earlier.max(until)));
    }
}

fn is_rate_limited(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
    )
}

fn allowed_destination(url: &Url, origins: &[Url]) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(url.host(), Some(Host::Domain(_)))
        && origins.iter().any(|origin| origin.origin() == url.origin())
}

/// Fetch one public HTML page. The caller supplies an approved origin, and may
/// add a second origin only after corroborating that both belong to one band.
/// Run inside ProviderReadRequests so navigation can cancel the whole future.
pub(crate) async fn fetch_public_html(url: Url, origins: &[Url]) -> Result<(Url, String), String> {
    // Keep one shared slot available for playback during catalog bursts.
    let _catalog_permit = BANDCAMP_CATALOG_READS
        .acquire()
        .await
        .map_err(|_| "Bandcamp catalog reader is unavailable")?;
    fetch_public_html_checked(url, origins, MAX_HTML_BYTES, |_| true).await
}

pub(crate) async fn fetch_public_track_html(url: Url) -> Result<(Url, String), String> {
    let origin = url.clone();
    fetch_public_html_checked(url, &[origin], 2 * 1024 * 1024, |page| {
        crate::bandcamp::validate_track_page_url(page.as_str()).is_ok()
    })
    .await
}

async fn fetch_public_html_checked(
    mut url: Url,
    origins: &[Url],
    max_html_bytes: usize,
    valid_path: impl Fn(&Url) -> bool,
) -> Result<(Url, String), String> {
    let _permit = BANDCAMP_PUBLIC_READS
        .acquire()
        .await
        .map_err(|_| "Bandcamp reader is unavailable")?;
    let mut visited = HashSet::new();
    for hop in 0..=MAX_REDIRECTS {
        url.set_fragment(None);
        if !allowed_destination(&url, origins) || !valid_path(&url) || !visited.insert(url.clone())
        {
            return Err(
                "Bandcamp page redirected outside its approved origins or in a loop".into(),
            );
        }
        if is_backing_off(&BACKOFF_UNTIL) {
            return Err("Bandcamp asked Burrata to wait before requesting another page".into());
        }
        let addresses = crate::acquisition::public_addresses(&url).await?;
        let host = url.host_str().ok_or("Bandcamp page has no hostname")?;
        let client = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(8))
            .user_agent("Burrata")
            .resolve_to_addrs(host, &addresses)
            .build()
            .map_err(|_| "Could not initialize the Bandcamp page reader")?;
        crate::diagnostic_metrics::record_http_send_attempt();
        let mut response = client
            .get(url.clone())
            .send()
            .await
            .map_err(|_| "Bandcamp page could not be reached")?;
        if response.status().is_redirection() {
            if hop == MAX_REDIRECTS {
                return Err("Bandcamp page exceeded the redirect limit".into());
            }
            let location = response
                .headers()
                .get(header::LOCATION)
                .and_then(|value| value.to_str().ok())
                .ok_or("Bandcamp page supplied an invalid redirect")?;
            url = url
                .join(location)
                .map_err(|_| "Bandcamp page supplied an invalid redirect")?;
            continue;
        }
        if is_rate_limited(response.status()) {
            record_backoff(&BACKOFF_UNTIL, response.headers());
            return Err("Bandcamp is temporarily rate limited or unavailable".into());
        }
        if !response.status().is_success() {
            if matches!(
                response.status(),
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
            ) {
                return Err("Bandcamp page access is restricted".into());
            }
            return Err(format!(
                "Bandcamp page returned HTTP {}",
                response.status().as_u16()
            ));
        }
        let html = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("text/html"));
        if !html {
            return Err("Bandcamp page returned an unsupported content type".into());
        }
        if response
            .content_length()
            .is_some_and(|length| length > max_html_bytes as u64)
        {
            return Err("Bandcamp page exceeds the size limit".into());
        }
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "Bandcamp page ended before it could be read")?
        {
            if chunk.len() > max_html_bytes - body.len() {
                return Err("Bandcamp page exceeds the size limit".into());
            }
            body.extend_from_slice(&chunk);
        }
        return String::from_utf8(body)
            .map(|html| (url, html))
            .map_err(|_| "Bandcamp page is not valid UTF-8".into());
    }
    Err("Bandcamp page exceeded the redirect limit".into())
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum BandcampStreamDownloadError {
    Expired,
    Failed(String),
}

impl std::fmt::Display for BandcampStreamDownloadError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Expired => formatter.write_str("Bandcamp stream access expired or was denied"),
            Self::Failed(message) => formatter.write_str(message),
        }
    }
}

impl From<&str> for BandcampStreamDownloadError {
    fn from(message: &str) -> Self {
        Self::Failed(message.into())
    }
}

fn stream_size_limit(duration: f64) -> Option<u64> {
    (1.0..=86_400.0)
        .contains(&duration)
        .then(|| ((duration * 20_000.0).ceil() as u64 + 512 * 1024).min(256 * 1024 * 1024))
}

fn validate_stream_addresses(addresses: &[SocketAddr]) -> Result<(), BandcampStreamDownloadError> {
    if addresses.is_empty()
        || addresses
            .iter()
            .any(|address| address.port() != 443 || !crate::acquisition::is_public_ip(address.ip()))
    {
        return Err("Bandcamp stream resolves to a nonpublic address".into());
    }
    Ok(())
}

fn stream_redirect(
    current: &Url,
    headers: &header::HeaderMap,
    track_id: &str,
) -> Result<Url, BandcampStreamDownloadError> {
    let next = headers
        .get(header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|location| current.join(location).ok())
        .ok_or("Bandcamp stream supplied an invalid redirect")?;
    crate::bandcamp::validate_stream_url(next.as_str(), track_id)
        .map_err(|_| "Bandcamp stream redirected outside its approved CDN track".into())
}

fn validate_stream_response(
    status: StatusCode,
    headers: &header::HeaderMap,
    length: Option<u64>,
    byte_limit: u64,
) -> Result<(), BandcampStreamDownloadError> {
    if matches!(status, StatusCode::FORBIDDEN | StatusCode::GONE) {
        return Err(BandcampStreamDownloadError::Expired);
    }
    if status != StatusCode::OK || headers.contains_key(header::CONTENT_RANGE) {
        return Err("Bandcamp did not return a complete audio stream".into());
    }
    let audio = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|mime| {
            ["audio/mpeg", "audio/mp3"]
                .iter()
                .any(|accepted| mime.trim().eq_ignore_ascii_case(accepted))
        });
    let compressed = headers
        .get(header::CONTENT_ENCODING)
        .is_some_and(|encoding| {
            !encoding
                .to_str()
                .is_ok_and(|encoding| encoding.trim().eq_ignore_ascii_case("identity"))
        });
    if !audio || compressed {
        return Err("Bandcamp stream returned an unsupported response type".into());
    }
    if length.is_some_and(|length| length == 0 || length > byte_limit) {
        return Err("Bandcamp stream exceeds its expected size or is empty".into());
    }
    Ok(())
}

async fn write_stream_to_staging<B, E>(
    stream: impl futures_util::Stream<Item = Result<B, E>>,
    staging: &Path,
    expected_length: Option<u64>,
    byte_limit: u64,
) -> Result<PathBuf, BandcampStreamDownloadError>
where
    B: AsRef<[u8]>,
{
    use futures_util::StreamExt;
    futures_util::pin_mut!(stream);
    let temporary = tempfile::Builder::new()
        .prefix("bandcamp-")
        .suffix(".mp3")
        .tempfile_in(staging)
        .map_err(|_| "Could not create Bandcamp download staging file")?;
    let mut writer = tokio::fs::File::from_std(
        temporary
            .reopen()
            .map_err(|_| "Could not open Bandcamp download staging file")?,
    );
    let mut received = 0u64;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| "Bandcamp stream ended before the download could finish")?;
        let data = chunk.as_ref();
        received = received.saturating_add(data.len() as u64);
        if received > byte_limit {
            return Err("Bandcamp stream exceeds its expected size".into());
        }
        writer
            .write_all(data)
            .await
            .map_err(|_| "Could not write Bandcamp download")?;
    }
    if received == 0 || expected_length.is_some_and(|length| length != received) {
        return Err("Bandcamp stream download is incomplete".into());
    }
    writer
        .sync_all()
        .await
        .map_err(|_| "Could not finish Bandcamp download")?;
    drop(writer);
    temporary
        .keep()
        .map(|(_, path)| path)
        .map_err(|_| "Could not retain staged Bandcamp download".into())
}

/// Transfer only an immediately resolved, track-bound Bandcamp stream.
/// The signed URL is never returned, logged, or included in an error.
pub(crate) async fn download_stream(
    audio: &crate::bandcamp::TrackAudio,
    staging: &Path,
    cancel: watch::Receiver<bool>,
) -> Result<PathBuf, BandcampStreamDownloadError> {
    let mut url =
        crate::bandcamp::validate_stream_url(audio.stream_url.as_str(), &audio.provider_id)
            .map_err(|_| "Invalid Bandcamp stream URL")?;
    let byte_limit =
        stream_size_limit(audio.duration_seconds).ok_or("Invalid Bandcamp stream duration")?;
    let timeout = Duration::from_secs_f64((audio.duration_seconds * 0.3).max(60.0));
    let transfer = async {
        let _permit = BANDCAMP_STREAM_DOWNLOADS
            .acquire()
            .await
            .map_err(|_| "Bandcamp stream downloader is unavailable")?;
        let mut visited = HashSet::new();
        let mut addresses = audio.stream_addresses.clone();
        for hop in 0..=MAX_REDIRECTS {
            if !visited.insert(url.clone()) {
                return Err("Bandcamp stream redirect loop".into());
            }
            if is_backing_off(&BACKOFF_UNTIL) {
                return Err("Bandcamp asked Burrata to wait before requesting more audio".into());
            }
            validate_stream_addresses(&addresses)?;
            let host = url.host_str().ok_or("Bandcamp stream has no hostname")?;
            let client = Client::builder()
                .no_proxy()
                .redirect(Policy::none())
                .connect_timeout(Duration::from_secs(5))
                .user_agent("Burrata")
                .resolve_to_addrs(host, &addresses)
                .build()
                .map_err(|_| "Could not initialize the Bandcamp stream downloader")?;
            crate::diagnostic_metrics::record_http_send_attempt();
            let response = client
                .get(url.clone())
                .header(header::ACCEPT_ENCODING, "identity")
                .send()
                .await
                .map_err(|_| "Bandcamp stream could not be reached")?;
            if response.status().is_redirection() {
                if hop == MAX_REDIRECTS {
                    return Err("Bandcamp stream exceeded the redirect limit".into());
                }
                url = stream_redirect(&url, response.headers(), &audio.provider_id)?;
                addresses = crate::acquisition::public_addresses(&url)
                    .await
                    .map_err(|_| "Could not validate the Bandcamp stream destination")?;
                continue;
            }
            if is_rate_limited(response.status()) {
                record_backoff(&BACKOFF_UNTIL, response.headers());
                return Err("Bandcamp is temporarily rate limited or unavailable".into());
            }
            let length = response.content_length();
            validate_stream_response(response.status(), response.headers(), length, byte_limit)?;
            return write_stream_to_staging(response.bytes_stream(), staging, length, byte_limit)
                .await;
        }
        Err("Bandcamp stream exceeded the redirect limit".into())
    };
    tokio::select! {
        biased;
        _ = crate::playback_sources::wait_for_cancellation(cancel) => Err("Cancelled".into()),
        result = tokio::time::timeout(timeout, transfer) => {
            result.unwrap_or_else(|_| Err("Bandcamp stream download timed out".into()))
        }
    }
}

/// Validate a Bandcamp artist route without resolving a caller-supplied
/// custom domain. Those domains require separate first-party verification.
pub(crate) fn native_artist_origin(input: &str) -> Option<Url> {
    let mut url = Url::parse(input).ok()?;
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !matches!(url.path(), "/" | "/music" | "/music/")
    {
        return None;
    }
    let Host::Domain(host) = url.host()? else {
        return None;
    };
    let subdomain = host.strip_suffix(".bandcamp.com")?;
    if subdomain.is_empty()
        || subdomain.len() > 63
        || subdomain.starts_with('-')
        || subdomain.ends_with('-')
        || subdomain.starts_with("xn--")
        || !subdomain
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        || matches!(
            subdomain,
            "www" | "daily" | "api" | "discover" | "blog" | "help" | "support" | "get"
        )
    {
        return None;
    }
    url.set_path("/");
    url.set_query(None);
    url.set_fragment(None);
    Some(url)
}

/// Shape check for a provider-supplied alias. Public DNS validation and
/// agreement with the native Bandcamp origin are still required.
pub(crate) fn custom_artist_origin(input: &str) -> Option<Url> {
    if input.len() > 512 {
        return None;
    }
    let mut url = Url::parse(input).ok()?;
    let Host::Domain(host) = url.host()? else {
        return None;
    };
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !matches!(url.path(), "/" | "/music" | "/music/")
        || !host.contains('.')
        || host.ends_with('.')
        || host == "bandcamp.com"
        || host.ends_with(".bandcamp.com")
        || host.contains(".bandcamp.com.")
        || host == "bcbits.com"
        || host.ends_with(".bcbits.com")
        || host
            .split('.')
            .any(|label| label.is_empty() || label.starts_with("xn--"))
    {
        return None;
    }
    url.set_path("/");
    url.set_query(None);
    url.set_fragment(None);
    Some(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_after_accepts_seconds_and_http_dates() {
        let now = chrono::DateTime::parse_from_rfc3339("2015-10-21T07:27:00Z")
            .unwrap()
            .to_utc();
        assert_eq!(retry_delay(Some("120"), now), Duration::from_secs(120));
        assert_eq!(
            retry_delay(Some("Wed, 21 Oct 2015 07:28:00 GMT"), now),
            Duration::from_secs(60)
        );
        assert_eq!(retry_delay(None, now), Duration::from_secs(30));
    }

    #[test]
    fn download_budget_is_duration_bounded_even_without_content_length() {
        assert_eq!(stream_size_limit(120.0), Some(2_924_288));
        assert_eq!(stream_size_limit(86_400.0), Some(256 * 1024 * 1024));
        for runtime in [0.0, -1.0, f64::NAN, f64::INFINITY, 86_401.0] {
            assert_eq!(stream_size_limit(runtime), None);
        }
    }

    #[test]
    fn redirects_stay_on_the_track_bound_https_cdn_and_addresses_must_be_public() {
        let url = Url::parse("https://t4.bcbits.com/stream/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/mp3-128/123?token=opaque").unwrap();
        let mut headers = header::HeaderMap::new();
        let valid = "https://t5.bcbits.com/stream/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/mp3-128/123?token=opaque";
        headers.insert(header::LOCATION, header::HeaderValue::from_static(valid));
        assert_eq!(
            stream_redirect(&url, &headers, "123").unwrap().as_str(),
            valid
        );
        for next in [
            "https://example.org/stream/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/mp3-128/123?token=opaque",
            "https://t5.bcbits.com/stream/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/mp3-128/234?token=opaque",
            "http://t5.bcbits.com/stream/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/mp3-128/123?token=opaque",
        ] {
            headers.insert(header::LOCATION, header::HeaderValue::from_static(next));
            let error = stream_redirect(&url, &headers, "123").unwrap_err().to_string();
            assert!(!error.contains("bcbits") && !error.contains("token="));
        }
        let public = "8.8.8.8:443".parse().unwrap();
        assert!(validate_stream_addresses(&[public]).is_ok());
        for blocked in [
            "127.0.0.1:443",
            "[::ffff:127.0.0.1]:443",
            "10.0.0.1:443",
            "8.8.8.8:8443",
        ] {
            assert!(validate_stream_addresses(&[public, blocked.parse().unwrap()]).is_err());
        }
    }

    #[test]
    fn download_headers_distinguish_token_expiry_and_reject_partial_or_non_audio_responses() {
        let mut headers = header::HeaderMap::new();
        for status in [StatusCode::FORBIDDEN, StatusCode::GONE] {
            assert_eq!(
                validate_stream_response(status, &headers, None, 100),
                Err(BandcampStreamDownloadError::Expired)
            );
        }
        headers.insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("text/html"),
        );
        assert!(validate_stream_response(StatusCode::OK, &headers, None, 100).is_err());
        headers.insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("audio/mpeg"),
        );
        assert!(validate_stream_response(StatusCode::OK, &headers, Some(100), 100).is_ok());
        assert!(validate_stream_response(StatusCode::OK, &headers, Some(101), 100).is_err());
        assert!(
            validate_stream_response(StatusCode::PARTIAL_CONTENT, &headers, None, 100).is_err()
        );
        headers.insert(
            header::CONTENT_RANGE,
            header::HeaderValue::from_static("bytes 0-19/100"),
        );
        assert!(validate_stream_response(StatusCode::OK, &headers, None, 100).is_err());
    }

    #[tokio::test]
    async fn stream_write_enforces_actual_bytes_and_leaves_no_partial_file() {
        let dir = tempfile::tempdir().unwrap();
        let chunks = || futures_util::stream::iter([Ok::<_, ()>(b"abc"), Ok(b"def")]);
        assert!(write_stream_to_staging(chunks(), dir.path(), None, 5)
            .await
            .is_err());
        assert!(write_stream_to_staging(chunks(), dir.path(), Some(7), 6)
            .await
            .is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        let complete = write_stream_to_staging(chunks(), dir.path(), Some(6), 6)
            .await
            .unwrap();
        assert_eq!(complete.extension().unwrap(), "mp3");
        assert_eq!(std::fs::read(&complete).unwrap(), b"abcdef");
    }

    #[test]
    fn stream_permit_leaves_page_slots_available_and_retry_after_sets_backoff() {
        let _stream = BANDCAMP_STREAM_DOWNLOADS.try_acquire().unwrap();
        assert!(BANDCAMP_STREAM_DOWNLOADS.try_acquire().is_err());
        let _catalog = BANDCAMP_CATALOG_READS.try_acquire().unwrap();
        let _catalog_page = BANDCAMP_PUBLIC_READS.try_acquire().unwrap();
        assert!(BANDCAMP_PUBLIC_READS.try_acquire().is_ok());
        let backoff = Mutex::new(None);
        let mut headers = header::HeaderMap::new();
        headers.insert(header::RETRY_AFTER, header::HeaderValue::from_static("30"));
        assert!(!is_backing_off(&backoff));
        record_backoff(&backoff, &headers);
        assert!(is_backing_off(&backoff));
    }

    #[test]
    fn bandcamp_artist_origin_normalizes_the_artist_music_page() {
        let url =
            native_artist_origin("https://ARTIST-name.bandcamp.com:443/music/?from=search#release")
                .unwrap();
        assert_eq!(
            url.origin().ascii_serialization(),
            "https://artist-name.bandcamp.com"
        );
        assert_eq!(url.path(), "/");
        assert!(url.query().is_none());
        assert!(url.fragment().is_none());
    }

    #[test]
    fn bandcamp_artist_origin_rejects_unsafe_or_non_artist_routes() {
        for input in [
            "https://bandcamp.com/fan",
            "https://www.bandcamp.com/",
            "https://daily.bandcamp.com/",
            "https://artist.bandcamp.com/album/song",
            "https://artist.bandcamp.com/collection",
            "http://artist.bandcamp.com/",
            "https://artist.bandcamp.com:444/",
            "https://user@artist.bandcamp.com/",
            "https://artist.bandcamp.com.example.org/",
            "https://artist.pics.bandcamp.com/",
            "https://artist.bcbits.com/",
            "https://artist.example.org/",
            "https://127.0.0.1/",
        ] {
            assert!(native_artist_origin(input).is_none(), "{input}");
        }
    }
}
