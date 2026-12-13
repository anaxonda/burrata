//! Recovery runs only on missing/failed station images, never on playback startup.
use super::{get_radio_stations_saved, stable_url_hash, validate_stream_url};
use crate::{storage::Store, tools};
use base64::Engine as _;
use serde_json::json;
use std::{collections::HashSet, time::Duration};

const CACHE: &str = "radio.station-artwork.v2";
const MAX_HTML: usize = 256 * 1024;
const MAX_IMAGE: usize = 2 * 1024 * 1024;
/// Full-screen station art: separate cache, larger inputs and output.
const LARGE_CACHE: &str = "radio.station-artwork-large.v3";
const MAX_LARGE_IMAGE: usize = 4 * 1024 * 1024;
const MAX_MANIFEST: usize = 128 * 1024;
const LARGE_EDGE: u32 = 600;
const LARGE_MIN_EDGE: u32 = 192;
const MAX_LARGE_OUTPUT: usize = 2 * 1024 * 1024;

pub async fn resolve_station_artwork(
    station_id: String,
    store: &Store,
) -> Result<Option<String>, String> {
    let station = get_radio_stations_saved(store)?
        .into_iter()
        .find(|s| s.id == station_id)
        .ok_or("Radio station no longer exists")?;
    let key = stable_url_hash(
        &json!([
            station.id,
            station.stream_url,
            station.favicon_url,
            station.homepage_url
        ])
        .to_string(),
    );
    // Stations of one site (the four Radio Paradise mixes) share one logo: reuse a successful lookup instead
    // of fetching the same pages again, which sites answer with throttling. A failure cached for this one
    // station must not hide a logo another station of the same site has since resolved.
    let site_key = station
        .homepage_url
        .as_deref()
        .map(|homepage| stable_url_hash(&json!(["site", homepage]).to_string()));
    match cached_logo(store, &key, site_key.as_deref())? {
        CachedLogo::Found(data) => return Ok(Some(data)),
        CachedLogo::Failed => return Ok(None),
        CachedLogo::Miss => {}
    }
    static LIMIT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    // Wait for a turn before the time budget starts: a lookup that queued behind others must not time out
    // (and cache a failure) without ever having tried.
    let Ok(_permit) = LIMIT.acquire().await else {
        return Ok(None);
    };
    let work = async {
        let homepage = station
            .homepage_url
            .as_deref()
            .ok_or("Station has no authoritative homepage")?;
        let (final_homepage, headers, html) =
            fetch_bounded(validate_stream_url(homepage)?, ArtworkResource::Homepage).await?;
        let mime = headers
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        if !mime.to_ascii_lowercase().starts_with("text/html") {
            return Err("Station homepage is not HTML".to_owned());
        }
        let html = String::from_utf8_lossy(&html);
        let icons = discover_icons(&html, &final_homepage);
        for icon in icons.into_iter().take(3) {
            let Ok((_, headers, bytes)) = fetch_bounded(icon, ArtworkResource::Icon).await else {
                continue;
            };
            let mime = headers
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default();
            if !supported_raster(mime, &bytes) {
                continue;
            }
            if let Ok(png) = decode_thumbnail(&bytes).await {
                return Ok(format!(
                    "data:image/png;base64,{}",
                    base64::engine::general_purpose::STANDARD.encode(png)
                ));
            }
        }
        Err("Station homepage has no usable artwork".to_owned())
    };
    // Failure is a clean placeholder. Cache it briefly so navigating does not
    // continually retry a dead homepage; successful sanitized thumbnails last 7d.
    let data = tokio::time::timeout(Duration::from_secs(15), work)
        .await
        .ok()
        .and_then(Result::ok);
    let _ = store.set_provider_cache(
        CACHE,
        &key,
        &json!({"dataUrl":data}),
        if data.is_some() { 7 * 86400 } else { 600 },
    );
    if let (Some(site_key), Some(_)) = (&site_key, &data) {
        let _ = store.set_provider_cache(CACHE, site_key, &json!({"dataUrl":data}), 7 * 86400);
    }
    Ok(data)
}

enum CachedLogo {
    Found(String),
    /// A recent lookup of this station failed and no sibling station has a logo.
    Failed,
    Miss,
}

fn cached_logo(store: &Store, key: &str, site_key: Option<&str>) -> Result<CachedLogo, String> {
    let own = store.get_provider_cache(CACHE, key)?;
    if let Some(data) = own.as_ref().and_then(|c| c["dataUrl"].as_str()) {
        // Share it with the station's siblings, which may have cached a failure of their own.
        if let Some(site_key) = site_key {
            if store.get_provider_cache(CACHE, site_key)?.is_none() {
                let _ =
                    store.set_provider_cache(CACHE, site_key, &json!({"dataUrl": data}), 7 * 86400);
            }
        }
        return Ok(CachedLogo::Found(data.to_owned()));
    }
    if let Some(site_key) = site_key {
        if let Some(data) = store
            .get_provider_cache(CACHE, site_key)?
            .and_then(|c| c["dataUrl"].as_str().map(str::to_owned))
        {
            return Ok(CachedLogo::Found(data));
        }
    }
    Ok(if own.is_some() {
        CachedLogo::Failed
    } else {
        CachedLogo::Miss
    })
}

/// A higher-resolution station image for full-screen Now Playing. Ranks
/// declared icon sizes (apple-touch-icon, `<link sizes>`, the web app
/// manifest, `/apple-touch-icon.png`) and scales the winner to fit 600 px.
/// Returns `None` when nothing better than a favicon exists; callers then
/// keep the regular station favicon.
pub async fn resolve_station_artwork_large(
    station_id: String,
    store: &Store,
) -> Result<Option<String>, String> {
    let station = get_radio_stations_saved(store)?
        .into_iter()
        .find(|s| s.id == station_id)
        .ok_or("Radio station no longer exists")?;
    let key = stable_url_hash(
        &json!([
            station.id,
            station.stream_url,
            station.favicon_url,
            station.homepage_url
        ])
        .to_string(),
    );
    if let Some(cached) = store.get_provider_cache(LARGE_CACHE, &key)? {
        return Ok(cached["dataUrl"].as_str().map(str::to_owned));
    }
    static LIMIT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
    let Ok(_permit) = LIMIT.acquire().await else {
        return Ok(None);
    };
    let work = async {
        let mut candidates = Vec::new();
        // Station directories often list an http:// or stale deep-link homepage.
        // Try it over HTTPS first, then the site root, which carries the same icons.
        let homepages = station
            .homepage_url
            .as_deref()
            .and_then(|homepage| validate_stream_url(homepage).ok())
            .map(|homepage| homepage_candidates(&homepage))
            .unwrap_or_default();
        for homepage in homepages {
            if !candidates.is_empty() {
                break;
            }
            if let Ok((final_homepage, headers, html)) =
                fetch_bounded(homepage, ArtworkResource::Homepage).await
            {
                let mime = headers
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if mime.starts_with("text/html") {
                    let html = String::from_utf8_lossy(&html);
                    let (icons, manifest) = discover_large_icons(&html, &final_homepage);
                    candidates.extend(icons);
                    if let Some(manifest) = manifest {
                        if let Ok((manifest_url, _, body)) =
                            fetch_bounded(manifest, ArtworkResource::Manifest).await
                        {
                            candidates.extend(manifest_icons(&body, &manifest_url));
                        }
                    }
                }
                if let Ok(touch) = final_homepage.join("/apple-touch-icon.png") {
                    if touch.scheme() == "https" {
                        candidates.push(IconCandidate {
                            url: touch,
                            declared: 180,
                            touch: true,
                        });
                    }
                }
            }
        }
        if let Some(favicon) = station
            .favicon_url
            .as_deref()
            .map(unescape_html_ampersands)
            .and_then(|value| url::Url::parse(&value).ok())
            .filter(|url| url.scheme() == "https")
        {
            candidates.push(IconCandidate {
                url: favicon,
                declared: 0,
                touch: false,
            });
        }
        let mut best: Option<(u32, Vec<u8>)> = None;
        for candidate in rank_large_candidates(candidates).into_iter().take(5) {
            let Ok((_, headers, bytes)) =
                fetch_bounded(candidate.url, ArtworkResource::LargeIcon).await
            else {
                continue;
            };
            let mime = headers
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default();
            if !supported_raster(mime, &bytes) {
                continue;
            }
            let Ok(png) = decode_large(&bytes, LARGE_EDGE).await else {
                continue;
            };
            let edge = png_edge(&png).unwrap_or(0);
            if edge >= LARGE_MIN_EDGE {
                best = Some((edge, png));
                break;
            }
            if best.as_ref().map_or(true, |(seen, _)| edge > *seen) {
                best = Some((edge, png));
            }
        }
        // A tiny result would look no better than the favicon thumbnail.
        // Prefer large icons, but a small station-specific icon still beats none;
        // the full-screen view sizes small ones instead of stretching them.
        best.filter(|(edge, _)| *edge >= 32)
            .map(|(_, png)| {
                format!(
                    "data:image/png;base64,{}",
                    base64::engine::general_purpose::STANDARD.encode(png)
                )
            })
            .ok_or_else(|| "Station has no large artwork".to_owned())
    };
    let data = tokio::time::timeout(Duration::from_secs(15), work)
        .await
        .ok()
        .and_then(Result::ok);
    let _ = store.set_provider_cache(
        LARGE_CACHE,
        &key,
        &json!({"dataUrl":data}),
        if data.is_some() { 7 * 86400 } else { 3600 },
    );
    Ok(data)
}

#[derive(Debug, Clone, PartialEq)]
struct IconCandidate {
    url: url::Url,
    /// Largest declared edge in pixels; 0 when unknown.
    declared: u32,
    touch: bool,
}

/// Largest edge of a `sizes` attribute such as `"16x16 32x32"`; `any` and
/// malformed values count as unknown.
fn declared_icon_edge(sizes: &str) -> u32 {
    sizes
        .split_ascii_whitespace()
        .filter_map(|size| {
            let size = size.to_ascii_lowercase();
            let (width, height) = size.split_once('x')?;
            Some(width.parse::<u32>().ok()?.max(height.parse::<u32>().ok()?))
        })
        .max()
        .unwrap_or(0)
        .min(8192)
}

fn https_icon_url(base: &url::Url, href: &str) -> Option<url::Url> {
    let mut url = base.join(href).ok()?;
    if url.scheme() == "http" {
        url.set_scheme("https").ok()?;
    }
    (url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.host_str().is_some())
    .then_some(url)
}

fn discover_large_icons(html: &str, homepage: &url::Url) -> (Vec<IconCandidate>, Option<url::Url>) {
    let document = scraper::Html::parse_document(html);
    let selector = scraper::Selector::parse("link[rel][href]").unwrap();
    let mut icons = Vec::new();
    let mut manifest = None;
    for element in document.select(&selector).take(64) {
        let (Some(rel), Some(href)) = (element.value().attr("rel"), element.value().attr("href"))
        else {
            continue;
        };
        let parts = rel
            .split_ascii_whitespace()
            .map(str::to_ascii_lowercase)
            .collect::<Vec<_>>();
        if parts.iter().any(|part| part == "manifest") {
            if manifest.is_none() {
                manifest = https_icon_url(homepage, href);
            }
            continue;
        }
        let touch = parts
            .iter()
            .any(|part| part == "apple-touch-icon" || part == "apple-touch-icon-precomposed");
        if !touch && !parts.iter().any(|part| part == "icon") {
            continue;
        }
        let Some(url) = https_icon_url(homepage, href) else {
            continue;
        };
        let declared = element
            .value()
            .attr("sizes")
            .map(declared_icon_edge)
            .filter(|edge| *edge > 0)
            .unwrap_or(if touch { 180 } else { 0 });
        icons.push(IconCandidate {
            url,
            declared,
            touch,
        });
    }
    (icons, manifest)
}

fn manifest_icons(body: &[u8], manifest_url: &url::Url) -> Vec<IconCandidate> {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(body) else {
        return Vec::new();
    };
    value["icons"]
        .as_array()
        .map(|icons| {
            icons
                .iter()
                .take(32)
                .filter_map(|icon| {
                    let url = https_icon_url(manifest_url, icon["src"].as_str()?)?;
                    if icon["type"]
                        .as_str()
                        .is_some_and(|kind| kind.contains("svg"))
                    {
                        return None;
                    }
                    Some(IconCandidate {
                        url,
                        declared: icon["sizes"].as_str().map(declared_icon_edge).unwrap_or(0),
                        touch: false,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Largest declared first (apple-touch-icon wins ties), unknown sizes last.
/// Declared-small icons are dropped when a candidate of at least 192 px exists.
fn rank_large_candidates(candidates: Vec<IconCandidate>) -> Vec<IconCandidate> {
    let mut seen = HashSet::new();
    let mut unique = candidates
        .into_iter()
        .filter(|candidate| seen.insert(candidate.url.to_string()))
        .collect::<Vec<_>>();
    if unique
        .iter()
        .any(|candidate| candidate.declared >= LARGE_MIN_EDGE)
    {
        unique.retain(|candidate| candidate.declared == 0 || candidate.declared >= LARGE_MIN_EDGE);
    }
    unique.sort_by(|a, b| {
        b.declared
            .cmp(&a.declared)
            .then_with(|| b.touch.cmp(&a.touch))
    });
    unique
}

/// Largest edge of a PNG from its IHDR chunk.
fn png_edge(png: &[u8]) -> Option<u32> {
    if !png.starts_with(b"\x89PNG\r\n\x1a\n") || png.get(12..16) != Some(b"IHDR") {
        return None;
    }
    let width = u32::from_be_bytes(png.get(16..20)?.try_into().ok()?);
    let height = u32::from_be_bytes(png.get(20..24)?.try_into().ok()?);
    Some(width.max(height))
}

enum ArtworkResource {
    Homepage,
    Icon,
    LargeIcon,
    Manifest,
}

async fn fetch_bounded(
    mut url: url::Url,
    resource: ArtworkResource,
) -> Result<(url::Url, reqwest::header::HeaderMap, Vec<u8>), String> {
    // A homepage is only read for its icon link declarations. Images must
    // fit in full before decoding, whereas a long homepage can be truncated.
    let allow_prefix = matches!(resource, ArtworkResource::Homepage);
    let max = match resource {
        ArtworkResource::Homepage => MAX_HTML,
        ArtworkResource::Icon => MAX_IMAGE,
        ArtworkResource::LargeIcon => MAX_LARGE_IMAGE,
        ArtworkResource::Manifest => MAX_MANIFEST,
    };
    let mut seen = HashSet::new();
    for hop in 0..=3 {
        url = validate_stream_url(url.as_str())?;
        if !allow_prefix && url.scheme() != "https" {
            return Err("Station artwork must use HTTPS".into());
        }
        url.set_fragment(None);
        if !seen.insert(url.to_string()) {
            return Err("Station artwork redirect loop".into());
        }
        let mut addresses = crate::net_safety::resolve_public_addresses(&url).await?;
        let port = url
            .port_or_known_default()
            .ok_or("Station artwork has no port")?;
        for address in &mut addresses {
            address.set_port(port);
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(8))
            .resolve_to_addrs(
                url.host_str().ok_or("Station artwork has no host")?,
                &addresses,
            )
            .build()
            .map_err(|_| "Could not prepare station artwork request")?;
        let mut response = client
            .get(url.clone())
            .send()
            .await
            .map_err(|_| "Station artwork request failed")?;
        if response.status().is_redirection() {
            if hop == 3 {
                return Err("Station artwork redirect limit".into());
            }
            url = url
                .join(
                    response
                        .headers()
                        .get(reqwest::header::LOCATION)
                        .and_then(|v| v.to_str().ok())
                        .ok_or("Station artwork redirect has no destination")?,
                )
                .map_err(|_| "Station artwork redirect is invalid")?;
            continue;
        }
        if !response.status().is_success()
            || (!allow_prefix
                && response
                    .content_length()
                    .is_some_and(|size| size > max as u64))
        {
            return Err("Station artwork response is unavailable or too large".into());
        }
        let headers = response.headers().clone();
        let bytes = read_bounded_artwork(&mut response, max, allow_prefix).await?;
        return Ok((url, headers, bytes));
    }
    Err("Station artwork redirect limit".into())
}

async fn read_bounded_artwork(
    response: &mut reqwest::Response,
    max: usize,
    allow_prefix: bool,
) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Station artwork response interrupted")?
    {
        let remaining = max - bytes.len();
        if chunk.len() > remaining && !allow_prefix {
            return Err("Station artwork response is too large".into());
        }
        bytes.extend_from_slice(&chunk[..remaining.min(chunk.len())]);
        if allow_prefix && bytes.len() == max {
            break;
        }
    }
    Ok(bytes)
}

fn discover_icons(html: &str, homepage: &url::Url) -> Vec<url::Url> {
    let document = scraper::Html::parse_document(html);
    let selector = scraper::Selector::parse("link[rel][href]").unwrap();
    let mut seen = HashSet::new();
    document
        .select(&selector)
        .filter_map(|element| {
            let rel = element.value().attr("rel")?;
            if !rel.split_ascii_whitespace().any(|part| {
                part.eq_ignore_ascii_case("icon") || part.eq_ignore_ascii_case("apple-touch-icon")
            }) {
                return None;
            }
            let mut url = homepage.join(element.value().attr("href")?).ok()?;
            if url.scheme() == "http" {
                url.set_scheme("https").ok()?;
            }
            if url.scheme() != "https"
                || !url.username().is_empty()
                || url.password().is_some()
                || url.host_str().is_none()
            {
                return None;
            }
            seen.insert(url.to_string()).then_some(url)
        })
        .take(8)
        .collect()
}

fn supported_raster(mime: &str, bytes: &[u8]) -> bool {
    let mime = mime
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    match mime.as_str() {
        "image/png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "image/jpeg" => bytes.starts_with(b"\xff\xd8\xff"),
        "image/gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        "image/webp" => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"),
        _ => false,
    }
}

async fn decode_thumbnail(bytes: &[u8]) -> Result<Vec<u8>, String> {
    decode_scaled(
        bytes,
        "scale=128:128:force_original_aspect_ratio=decrease".to_owned(),
        128 * 1024,
        Duration::from_secs(2),
    )
    .await
}

/// Fit within `edge` x `edge`, preserving aspect ratio and never upscaling.
async fn decode_large(bytes: &[u8], edge: u32) -> Result<Vec<u8>, String> {
    decode_scaled(
        bytes,
        large_scale_filter(edge),
        MAX_LARGE_OUTPUT,
        Duration::from_secs(5),
    )
    .await
}

fn large_scale_filter(edge: u32) -> String {
    format!("scale='min({edge},iw)':'min({edge},ih)':force_original_aspect_ratio=decrease")
}

async fn decode_scaled(
    bytes: &[u8],
    filter: String,
    output_cap: usize,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    let file = tempfile::NamedTempFile::new().map_err(|_| "Could not prepare station artwork")?;
    tokio::fs::write(file.path(), bytes)
        .await
        .map_err(|_| "Could not prepare station artwork")?;
    let mut command = tokio::process::Command::new(tools::executable("", "ffmpeg"));
    tools::configure_no_console_tokio(&mut command);
    command
        .kill_on_drop(true)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-xerror",
            "-max_alloc",
            "33554432",
            "-max_pixels",
            "16777216",
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            "image2,png_pipe,jpeg_pipe,webp_pipe,gif,bmp_pipe,tiff_pipe,ico",
            "-i",
        ])
        .arg(file.path())
        .args([
            "-frames:v",
            "1",
            "-vf",
            filter.as_str(),
            "-f",
            "image2pipe",
            "-c:v",
            "png",
            "pipe:1",
        ])
        .stdin(std::process::Stdio::null());
    let output = tokio::time::timeout(timeout, command.output())
        .await
        .map_err(|_| "Station artwork decoding timed out")?
        .map_err(|_| "Station artwork decoder unavailable")?;
    if !output.status.success()
        || output.stdout.len() > output_cap
        || !output.stdout.starts_with(b"\x89PNG\r\n\x1a\n")
    {
        return Err("Station artwork could not be decoded".into());
    }
    Ok(output.stdout)
}

/// HTTPS form of a station homepage, then its site root.
fn homepage_candidates(homepage: &url::Url) -> Vec<url::Url> {
    let mut secure = homepage.clone();
    if secure.scheme() == "http" {
        let _ = secure.set_scheme("https");
    }
    let mut out = vec![secure.clone()];
    if let Ok(root) = secure.join("/") {
        if root != secure {
            out.push(root);
        }
    }
    out
}

/// Radio Browser stores some favicon URLs with HTML-escaped ampersands.
fn unescape_html_ampersands(value: &str) -> String {
    value
        .replace("&#038;", "&")
        .replace("&#38;", "&")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_cached_failure_does_not_hide_a_logo_a_sibling_station_resolved() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(
            &directory.path().join("library.db"),
            std::sync::Arc::new(burrata_store::hooks::NoopStoreHooks),
        )
        .unwrap();
        store
            .set_provider_cache(CACHE, "own", &json!({"dataUrl": null}), 600)
            .unwrap();
        assert!(matches!(
            cached_logo(&store, "own", Some("site")).unwrap(),
            CachedLogo::Failed
        ));
        store
            .set_provider_cache(
                CACHE,
                "site",
                &json!({"dataUrl": "data:image/png;base64,AA"}),
                600,
            )
            .unwrap();
        assert!(
            matches!(cached_logo(&store, "own", Some("site")).unwrap(), CachedLogo::Found(d) if d.starts_with("data:"))
        );
        assert!(matches!(
            cached_logo(&store, "other", None).unwrap(),
            CachedLogo::Miss
        ));
        // A station's own success is shared with its site, so a sibling that failed earlier finds it.
        store
            .set_provider_cache(
                CACHE,
                "main",
                &json!({"dataUrl": "data:image/png;base64,BB"}),
                600,
            )
            .unwrap();
        assert!(matches!(
            cached_logo(&store, "main", Some("site2")).unwrap(),
            CachedLogo::Found(_)
        ));
        store
            .set_provider_cache(CACHE, "mellow", &json!({"dataUrl": null}), 600)
            .unwrap();
        assert!(matches!(
            cached_logo(&store, "mellow", Some("site2")).unwrap(),
            CachedLogo::Found(d) if d.ends_with("BB")
        ));
    }

    #[test]
    fn station_homepages_are_tried_over_https_then_at_the_site_root() {
        let homepage = url::Url::parse("http://www.nova.fr/radionova/radio-nova").unwrap();
        let tried: Vec<String> = super::homepage_candidates(&homepage)
            .iter()
            .map(|u| u.to_string())
            .collect();
        assert_eq!(
            tried,
            [
                "https://www.nova.fr/radionova/radio-nova",
                "https://www.nova.fr/"
            ]
        );
        assert_eq!(
            super::unescape_html_ampersands("https://x.test/a.png?fit=180%2c180&#038;quality=75"),
            "https://x.test/a.png?fit=180%2c180&quality=75"
        );
    }

    use super::*;

    #[tokio::test]
    async fn oversized_homepage_keeps_its_icon_declaration_but_oversized_image_is_rejected() {
        let mut body = br#"<link rel="icon" href="/station.png">"#.to_vec();
        body.resize(MAX_HTML + 1024, b' ');
        let app = axum::Router::new().route(
            "/",
            axum::routing::get(move || {
                let body = body.clone();
                async move { body }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let url = format!("http://{address}/");
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let mut page = client.get(&url).send().await.unwrap();
        let prefix = read_bounded_artwork(&mut page, MAX_HTML, true)
            .await
            .unwrap();
        let homepage = url::Url::parse("https://station.test/").unwrap();
        assert_eq!(prefix.len(), MAX_HTML);
        assert_eq!(
            discover_icons(std::str::from_utf8(&prefix).unwrap(), &homepage)[0].as_str(),
            "https://station.test/station.png"
        );
        let mut image = client.get(&url).send().await.unwrap();
        assert!(read_bounded_artwork(&mut image, MAX_HTML, false)
            .await
            .is_err());
        server.abort();
    }

    #[test]
    fn icon_discovery_uses_authoritative_final_homepage_and_rejects_active_urls() {
        let base = url::Url::parse("https://www.radiofrance.fr/franceinter").unwrap();
        let urls = discover_icons(
            r#"<link rel="icon" href="/external/favicons/franceinter/favicon.png"><link rel="stylesheet" href="/style.css"><link rel="icon" href="data:image/svg+xml,bad"><link rel="icon" href="https://user:password@example.test/a.png"><link rel="icon" href="javascript:alert(1)"><link rel="shortcut icon" href="/external/favicons/franceinter/favicon.png">"#,
            &base,
        );
        assert_eq!(urls.len(), 1);
        assert_eq!(
            urls[0].as_str(),
            "https://www.radiofrance.fr/external/favicons/franceinter/favicon.png"
        );
    }
    #[test]
    fn large_icon_discovery_ranks_declared_sizes_and_finds_manifest() {
        let base = url::Url::parse("https://station.test/live").unwrap();
        let (icons, manifest) = discover_large_icons(
            r#"<link rel="icon" href="/favicon-32.png" sizes="32x32"><link rel="apple-touch-icon" href="/touch.png"><link rel="icon" href="/big.png" sizes="16x16 512x512"><link rel="manifest" href="/site.webmanifest"><link rel="icon" href="javascript:alert(1)">"#,
            &base,
        );
        assert_eq!(
            manifest.unwrap().as_str(),
            "https://station.test/site.webmanifest"
        );
        let ranked = rank_large_candidates(icons);
        assert_eq!(
            ranked.iter().map(|c| c.url.path()).collect::<Vec<_>>(),
            ["/big.png"],
            "declared-small icons are skipped when a 192 px+ icon exists"
        );
        let without_large = rank_large_candidates(vec![
            IconCandidate {
                url: base.join("/a.png").unwrap(),
                declared: 32,
                touch: false,
            },
            IconCandidate {
                url: base.join("/unknown.png").unwrap(),
                declared: 0,
                touch: false,
            },
            IconCandidate {
                url: base.join("/t.png").unwrap(),
                declared: 180,
                touch: true,
            },
            IconCandidate {
                url: base.join("/t.png").unwrap(),
                declared: 180,
                touch: true,
            },
        ]);
        assert_eq!(
            without_large
                .iter()
                .map(|c| c.url.path())
                .collect::<Vec<_>>(),
            ["/t.png", "/a.png", "/unknown.png"]
        );
    }

    #[test]
    fn manifest_icons_resolve_against_manifest_and_skip_svg() {
        let manifest = url::Url::parse("https://cdn.station.test/app/manifest.json").unwrap();
        let icons = manifest_icons(
            br#"{"icons":[{"src":"icon-192.png","sizes":"192x192","type":"image/png"},{"src":"logo.svg","sizes":"any","type":"image/svg+xml"},{"src":"/icon-1024.png","sizes":"1024x1024"}]}"#,
            &manifest,
        );
        assert_eq!(
            icons
                .iter()
                .map(|c| (c.url.as_str(), c.declared))
                .collect::<Vec<_>>(),
            [
                ("https://cdn.station.test/app/icon-192.png", 192),
                ("https://cdn.station.test/icon-1024.png", 1024)
            ]
        );
        assert!(manifest_icons(b"not json", &manifest).is_empty());
    }

    #[test]
    fn declared_sizes_png_edges_and_large_filter() {
        assert_eq!(declared_icon_edge("16x16 32X32"), 32);
        assert_eq!(declared_icon_edge("any"), 0);
        assert_eq!(declared_icon_edge("180x120"), 180);
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend_from_slice(&300u32.to_be_bytes());
        png.extend_from_slice(&600u32.to_be_bytes());
        assert_eq!(png_edge(&png), Some(600));
        assert_eq!(png_edge(b"GIF89a"), None);
        assert_eq!(
            large_scale_filter(600),
            "scale='min(600,iw)':'min(600,ih)':force_original_aspect_ratio=decrease"
        );
    }

    #[test]
    fn image_type_must_match_raster_signature_and_active_formats_are_rejected() {
        assert!(supported_raster("image/png", b"\x89PNG\r\n\x1a\nfixture"));
        assert!(!supported_raster("image/png", b"<html>error</html>"));
        assert!(!supported_raster("image/svg+xml", b"<svg/>"));
        assert!(!supported_raster("text/html", b"\x89PNG\r\n\x1a\n"));
    }
}
