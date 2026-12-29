//! Recovery runs only on missing/failed station images, never on playback startup.
use super::{get_radio_stations_saved, stable_url_hash, validate_stream_url};
use crate::{storage::Store, tools};
use base64::Engine as _;
use serde_json::json;
use std::{collections::HashSet, time::Duration};

const CACHE: &str = "radio.station-artwork.v3";
const MAX_HTML: usize = 256 * 1024;
const MAX_IMAGE: usize = 2 * 1024 * 1024;
/// Full-screen station art: separate cache, larger inputs and output.
const LARGE_CACHE: &str = "radio.station-artwork-large.v5";
const MAX_LARGE_IMAGE: usize = 4 * 1024 * 1024;
const MAX_MANIFEST: usize = 128 * 1024;
const LARGE_EDGE: u32 = 1200;
const LARGE_MIN_EDGE: u32 = 192;
const MAX_LARGE_OUTPUT: usize = 3 * 1024 * 1024;

pub async fn resolve_station_artwork(
    station_id: String,
    store: &Store,
) -> Result<Option<String>, String> {
    let station = if burrata_store::storage::is_guest_call() {
        super::guest_station(&station_id, store).await?
    } else {
        get_radio_stations_saved(store)?
            .into_iter()
            .find(|s| s.id == station_id)
            .ok_or("Radio station no longer exists")?
    };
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
    let (data, from_homepage) = find_thumbnail(
        station.homepage_url.as_deref(),
        station.favicon_url.as_deref(),
        fetch_bounded,
    )
    .await;
    let _ = store.set_provider_cache(
        CACHE,
        &key,
        &json!({"dataUrl":data, "fromHomepage":from_homepage}),
        if data.is_some() { 7 * 86400 } else { 600 },
    );
    if let (Some(site_key), true) = (&site_key, from_homepage) {
        let _ = store.set_provider_cache(CACHE, site_key, &json!({"dataUrl":data}), 7 * 86400);
    }
    Ok(data)
}

type ArtworkResponse = (url::Url, reqwest::header::HeaderMap, Vec<u8>);

async fn find_thumbnail<F: std::future::Future<Output = Result<ArtworkResponse, String>>>(
    homepage: Option<&str>,
    favicon: Option<&str>,
    fetch: impl Fn(url::Url, ArtworkResource) -> F,
) -> (Option<String>, bool) {
    let from_page = async {
        let url = validate_stream_url(homepage?).ok()?;
        let (base, headers, html) = fetch(url, ArtworkResource::Homepage).await.ok()?;
        let mime = headers.get(reqwest::header::CONTENT_TYPE)?.to_str().ok()?;
        if !mime.to_ascii_lowercase().starts_with("text/html") {
            return None;
        }
        for icon in discover_icons(&String::from_utf8_lossy(&html), &base)
            .into_iter()
            .take(3)
        {
            if let Some(image) = thumbnail_response(fetch(icon, ArtworkResource::Icon).await).await
            {
                return Some(image);
            }
        }
        None
    };
    let from_icon = async {
        let url = validate_stream_url(&unescape_html_ampersands(favicon?)).ok()?;
        thumbnail_response(fetch(url, ArtworkResource::StationIcon).await).await
    };
    // A guest normally already has a directory icon. Avoid a homepage lookup
    // when it works. Only website discoveries may populate the site cache.
    let icon_first = burrata_store::storage::is_guest_call();
    let page_budget = if favicon.is_some() { 8 } else { 15 };
    let page = || tokio::time::timeout(Duration::from_secs(page_budget), from_page);
    let icon = || tokio::time::timeout(Duration::from_secs(7), from_icon);
    if icon_first {
        if let Ok(Some(image)) = icon().await {
            return (Some(image), false);
        }
        let image = page().await.ok().flatten();
        let shared = image.is_some();
        (image, shared)
    } else if let Ok(Some(image)) = page().await {
        (Some(image), true)
    } else {
        (icon().await.ok().flatten(), false)
    }
}

async fn thumbnail_response(response: Result<ArtworkResponse, String>) -> Option<String> {
    let (_, headers, bytes) = response.ok()?;
    let mime = headers.get(reqwest::header::CONTENT_TYPE)?.to_str().ok()?;
    if !supported_raster(mime, &bytes) {
        return None;
    }
    let png = decode_thumbnail(&bytes).await.ok()?;
    Some(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(png)
    ))
}

enum CachedLogo {
    Found(String),
    /// A recent lookup of this station failed and no sibling station has a logo.
    Failed,
    Miss,
}

fn cached_logo(store: &Store, key: &str, site_key: Option<&str>) -> Result<CachedLogo, String> {
    let own = store.get_provider_cache(CACHE, key)?;
    if let Some((entry, data)) = own
        .as_ref()
        .and_then(|c| c["dataUrl"].as_str().map(|data| (c, data)))
    {
        // Share it with the station's siblings, which may have cached a failure of their own.
        if let Some(site_key) = site_key.filter(|_| entry["fromHomepage"] == true) {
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

/// A higher-resolution station image for full-screen Now Playing. Sources, best first: schema.org JSON-LD
/// `logo`, the largest web-app-manifest icon, a roughly square, non-dynamic `og:image`/`twitter:image`,
/// touch icons and `<link rel=icon>`, the station's own favicon, and finally a Wikidata logo (P154) matched
/// by station name and homepage domain. SVG logos are returned as a sanitized SVG data URL; rasters are
/// scaled to fit 1200 px. Returns `None` when nothing better than a favicon exists; callers then keep the
/// regular station favicon.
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
    let work = find_large_artwork(
        &station.name,
        station.homepage_url.as_deref(),
        station.favicon_url.as_deref(),
    );
    let data = tokio::time::timeout(Duration::from_secs(30), work)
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

/// The source search behind `resolve_station_artwork_large`; separate so it can be exercised against real
/// homepages (`cargo test -- --ignored live_`) without a store.
async fn find_large_artwork(
    station_name: &str,
    homepage_url: Option<&str>,
    favicon_url: Option<&str>,
) -> Result<String, String> {
    let mut sources = Vec::new();
    let mut final_home: Option<url::Url> = None;
    // Station directories often list an http:// or stale deep-link homepage.
    // Try it over HTTPS first, then the site root, which carries the same icons.
    let homepages = homepage_url
        .and_then(|homepage| validate_stream_url(homepage).ok())
        .map(|homepage| homepage_candidates(&homepage))
        .unwrap_or_default();
    for homepage in homepages {
        if !sources.is_empty() {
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
                let mut manifest_candidates = Vec::new();
                if let Some(manifest) = discover_large_icons(&html, &final_homepage).1 {
                    if let Ok((manifest_url, _, body)) =
                        fetch_bounded(manifest, ArtworkResource::Manifest).await
                    {
                        manifest_candidates = manifest_icons(&body, &manifest_url);
                    }
                }
                sources = plan_large_sources(&html, &final_homepage, manifest_candidates);
                final_home = Some(final_homepage);
            }
        }
    }
    if let Some(favicon) = favicon_url
        .map(unescape_html_ampersands)
        .and_then(|value| url::Url::parse(&value).ok())
        .filter(|url| url.scheme() == "https")
    {
        sources.push(LargeSource {
            url: favicon,
            kind: SourceKind::Icon,
        });
    }
    let mut best: Option<(u32, String)> = None;
    let mut primary: Option<FoundArtwork> = None;
    // Once a good logo is found, only look at the few sources that may legitimately beat it.
    let mut challengers = 0;
    for source in sources.into_iter().take(10) {
        if primary.is_some() && !(is_challenger(&source) && challengers < 2) {
            continue;
        }
        let Some(found) = evaluate_source(&source).await else {
            continue;
        };
        if let Some(current) = primary.as_ref() {
            challengers += 1;
            if logo_beats(&found, &source, current) {
                primary = Some(found);
            }
            continue;
        }
        if found.edge >= LARGE_MIN_EDGE {
            primary = Some(found);
            continue;
        }
        if best.as_ref().map_or(true, |(seen, _)| found.edge > *seen) {
            best = Some((found.edge, found.data_url));
        }
    }
    if let Some(found) = primary {
        return Ok(found.data_url);
    }
    // Last resort before a tiny icon: a Wikidata logo for this station's name and website.
    let home = final_home.or_else(|| homepage_url.and_then(|h| url::Url::parse(h).ok()));
    if let Some(home) = home.as_ref() {
        if let Some(url) = wikidata_logo_url(station_name, home).await {
            if let Some(found) = evaluate_source(&LargeSource {
                url,
                kind: SourceKind::Wikidata,
            })
            .await
            {
                if found.edge >= 64 {
                    return Ok(found.data_url);
                }
            }
        }
    }
    // A small station-specific icon still beats none; the full-screen view sizes small ones
    // instead of stretching them. A tiny result would look no better than the favicon thumbnail.
    best.filter(|(edge, _)| *edge >= 32)
        .map(|(_, data)| data)
        .ok_or_else(|| "Station has no large artwork".to_owned())
}

/// Sources worth comparing against an already-found logo: manifest icons and `og:image`s whose path
/// says "logo" (the only social images trusted at all).
fn is_challenger(source: &LargeSource) -> bool {
    match source.kind {
        SourceKind::Manifest => true,
        SourceKind::Social => source.url.path().to_ascii_lowercase().contains("logo"),
        _ => false,
    }
}

/// Does `candidate` replace the logo found first? A wide wordmark gives way to a square image of at least
/// 512 px; a manifest icon gives way to a logo-named social image at least 1.8x as large.
fn logo_beats(candidate: &FoundArtwork, source: &LargeSource, current: &FoundArtwork) -> bool {
    let square = roughly_square(candidate.width, candidate.height);
    let current_wide = !roughly_square(current.width, current.height);
    if current_wide && square && candidate.edge >= 512 && candidate.edge > current.edge / 2 {
        return true;
    }
    source.kind == SourceKind::Social && square && candidate.edge * 10 >= current.edge * 18
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceKind {
    JsonLd,
    Manifest,
    /// `og:image` / `twitter:image`: only kept when roughly square and stable between fetches.
    Social,
    Icon,
    Wikidata,
}

#[derive(Debug, Clone, PartialEq)]
struct LargeSource {
    url: url::Url,
    kind: SourceKind,
}

struct FoundArtwork {
    edge: u32,
    width: u32,
    height: u32,
    data_url: String,
}

/// Fetch, check and normalise one candidate: SVG is sanitized and kept, rasters are decoded to a PNG
/// within 1200 px. Social images must be square-ish and identical across two fetches.
async fn evaluate_source(source: &LargeSource) -> Option<FoundArtwork> {
    let (_, headers, bytes) = fetch_bounded(source.url.clone(), ArtworkResource::LargeIcon)
        .await
        .ok()?;
    let mime = headers
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if let Some(edge) = sanitized_svg_edge(mime, &bytes) {
        if source.kind == SourceKind::Social {
            return None;
        }
        return Some(FoundArtwork {
            edge,
            width: edge,
            height: edge,
            data_url: format!(
                "data:image/svg+xml;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(&bytes)
            ),
        });
    }
    if !supported_raster(mime, &bytes) {
        return None;
    }
    let png = decode_large(&bytes, LARGE_EDGE).await.ok()?;
    let (width, height) = png_dimensions(&png)?;
    if source.kind == SourceKind::Social {
        if !roughly_square(width, height) {
            return None;
        }
        // A rotating promo or now-playing image differs between two requests.
        let (_, _, again) = fetch_bounded(source.url.clone(), ArtworkResource::LargeIcon)
            .await
            .ok()?;
        if again != bytes {
            return None;
        }
    }
    Some(FoundArtwork {
        edge: width.max(height),
        width,
        height,
        data_url: format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(png)
        ),
    })
}

fn roughly_square(width: u32, height: u32) -> bool {
    if width == 0 || height == 0 {
        return false;
    }
    let (long, short) = (width.max(height) as f64, width.min(height) as f64);
    long / short <= 1.3
}

/// Ordered fetch plan for a homepage: JSON-LD logos, manifest icons (largest first), social images,
/// then touch/link icons ranked by declared size.
fn plan_large_sources(
    html: &str,
    homepage: &url::Url,
    manifest: Vec<IconCandidate>,
) -> Vec<LargeSource> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut push = |url: url::Url, kind: SourceKind, out: &mut Vec<LargeSource>| {
        if seen.insert(url.to_string()) {
            out.push(LargeSource { url, kind });
        }
    };
    for url in jsonld_logos(html, homepage).into_iter().take(2) {
        push(url, SourceKind::JsonLd, &mut out);
    }
    let mut manifest = manifest;
    manifest.sort_by(|a, b| b.declared.cmp(&a.declared));
    for icon in manifest.into_iter().take(2) {
        push(icon.url, SourceKind::Manifest, &mut out);
    }
    for url in social_images(html, homepage)
        .into_iter()
        .filter(|url| !looks_dynamic(url))
        .take(2)
    {
        push(url, SourceKind::Social, &mut out);
    }
    let (icons, _) = discover_large_icons(html, homepage);
    let mut icons = icons;
    if let Ok(touch) = homepage.join("/apple-touch-icon.png") {
        if touch.scheme() == "https" {
            icons.push(IconCandidate {
                url: touch,
                declared: 180,
                touch: true,
            });
        }
    }
    for icon in rank_large_candidates(icons).into_iter().take(4) {
        push(icon.url, SourceKind::Icon, &mut out);
    }
    out
}

/// schema.org `logo` values (a string or an object with `url`/`contentUrl`) anywhere in the page's
/// JSON-LD blocks, including `@graph` and nested `publisher` objects.
fn jsonld_logos(html: &str, base: &url::Url) -> Vec<url::Url> {
    fn walk(value: &serde_json::Value, base: &url::Url, out: &mut Vec<url::Url>, depth: u32) {
        if depth > 8 {
            return;
        }
        match value {
            serde_json::Value::Array(items) => {
                for item in items.iter().take(32) {
                    walk(item, base, out, depth + 1);
                }
            }
            serde_json::Value::Object(map) => {
                if let Some(logo) = map.get("logo") {
                    let mut urls = Vec::new();
                    logo_urls(logo, &mut urls, 0);
                    out.extend(urls.iter().filter_map(|href| https_icon_url(base, href)));
                }
                for (key, child) in map.iter().take(64) {
                    if key != "logo" {
                        walk(child, base, out, depth + 1);
                    }
                }
            }
            _ => {}
        }
    }
    fn logo_urls(value: &serde_json::Value, out: &mut Vec<String>, depth: u32) {
        match value {
            serde_json::Value::String(text) => out.push(text.clone()),
            serde_json::Value::Array(items) if depth < 3 => {
                for item in items.iter().take(4) {
                    logo_urls(item, out, depth + 1);
                }
            }
            serde_json::Value::Object(map) => {
                for field in ["url", "contentUrl", "@id"] {
                    if let Some(text) = map.get(field).and_then(|v| v.as_str()) {
                        out.push(text.to_owned());
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    let document = scraper::Html::parse_document(html);
    let selector = scraper::Selector::parse("script[type]").unwrap();
    let mut out = Vec::new();
    for script in document.select(&selector).take(24) {
        if !script
            .value()
            .attr("type")
            .is_some_and(|kind| kind.eq_ignore_ascii_case("application/ld+json"))
        {
            continue;
        }
        let text = script.text().collect::<String>();
        if text.len() > 200 * 1024 {
            continue;
        }
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
            walk(&value, base, &mut out, 0);
        }
    }
    let mut seen = HashSet::new();
    out.retain(|url| seen.insert(url.to_string()));
    out
}

/// `og:image` and `twitter:image` (in that order).
fn social_images(html: &str, base: &url::Url) -> Vec<url::Url> {
    let document = scraper::Html::parse_document(html);
    let selector = scraper::Selector::parse("meta[content]").unwrap();
    let mut og = Vec::new();
    let mut twitter = Vec::new();
    for meta in document.select(&selector).take(128) {
        let name = meta
            .value()
            .attr("property")
            .or_else(|| meta.value().attr("name"))
            .unwrap_or_default()
            .to_ascii_lowercase();
        let Some(url) = meta
            .value()
            .attr("content")
            .and_then(|content| https_icon_url(base, content.trim()))
        else {
            continue;
        };
        match name.as_str() {
            "og:image" | "og:image:url" | "og:image:secure_url" => og.push(url),
            "twitter:image" | "twitter:image:src" => twitter.push(url),
            _ => {}
        }
    }
    og.extend(twitter);
    og
}

/// Images that change with the programme: now-playing art, promos, articles, or URLs carrying a
/// timestamp-like number as cache buster.
fn looks_dynamic(url: &url::Url) -> bool {
    static WORDS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static NUMBER: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let words = WORDS.get_or_init(|| {
        regex::Regex::new(
            r"(?i)now[-_]?playing|nowplaying|current|cover|album|artwork|/art/|[-_/]art[-_./]|promo|article|/news/|story|/posts?/|episode|banner|hero|slide|thumb|/shows?/|/events?/|campaign|live[-_/]",
        )
        .unwrap()
    });
    let number = NUMBER.get_or_init(|| regex::Regex::new(r"\d{9,}").unwrap());
    let target = format!("{}?{}", url.path(), url.query().unwrap_or_default());
    // A path that says "logo" is trusted over incidental words.
    if url.path().to_ascii_lowercase().contains("logo") && !number.is_match(&target) {
        return false;
    }
    words.is_match(&target) || number.is_match(&target)
}

/// Size of a safe SVG (edge from `viewBox`/`width`/`height`, 512 when unknown); `None` when the bytes
/// are not an SVG or it could run script or reach out. SVGs are only ever shown through `<img>`, where
/// scripts and external loads are inert, but unsafe constructs are refused anyway.
fn sanitized_svg_edge(mime: &str, bytes: &[u8]) -> Option<u32> {
    if bytes.len() > 256 * 1024 {
        return None;
    }
    let mime = mime
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if mime != "image/svg+xml" && mime != "image/svg" {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    let lower = text.to_ascii_lowercase();
    if !lower.contains("<svg") {
        return None;
    }
    static UNSAFE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let unsafe_re = UNSAFE.get_or_init(|| {
        regex::Regex::new(
            r#"<script|<foreignobject|<iframe|<!entity|<!doctype[^>]*\[|\son[a-z]+\s*=|javascript:|href\s*=\s*["']\s*(https?:|//)|url\(\s*["']?\s*(https?:|//)|@import"#,
        )
        .unwrap()
    });
    if unsafe_re.is_match(&lower) {
        return None;
    }
    static VIEWBOX: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let viewbox = VIEWBOX.get_or_init(|| {
        regex::Regex::new(r#"viewbox\s*=\s*["']\s*[-\d.]+[ ,]+[-\d.]+[ ,]+([\d.]+)[ ,]+([\d.]+)"#)
            .unwrap()
    });
    let edge = viewbox
        .captures(&lower)
        .and_then(|c| {
            let w = c[1].parse::<f64>().ok()?;
            let h = c[2].parse::<f64>().ok()?;
            Some(w.max(h))
        })
        .filter(|edge| *edge > 0.0)
        .map(|edge| edge.round().clamp(1.0, 4096.0) as u32)
        .unwrap_or(512);
    // Vector art scales cleanly: count it as large.
    Some(edge.max(LARGE_MIN_EDGE))
}

/// Does `homepage` belong to the entity whose official website is `website`? Same host or one a
/// subdomain of the other, ignoring `www.`.
fn same_site(website: &url::Url, homepage: &url::Url) -> bool {
    let strip = |url: &url::Url| {
        url.host_str()
            .map(|host| host.trim_start_matches("www.").to_ascii_lowercase())
    };
    let (Some(a), Some(b)) = (strip(website), strip(homepage)) else {
        return false;
    };
    a == b || a.ends_with(&format!(".{b}")) || b.ends_with(&format!(".{a}"))
}

/// P154 (logo image) of the first Wikidata entity whose P856 (official website) matches `homepage`.
fn wikidata_logo_file(entities: &serde_json::Value, homepage: &url::Url) -> Option<String> {
    entities["entities"]
        .as_object()?
        .values()
        .find_map(|entity| {
            let claims = &entity["claims"];
            let matches = claims["P856"].as_array()?.iter().any(|claim| {
                claim["mainsnak"]["datavalue"]["value"]
                    .as_str()
                    .and_then(|site| url::Url::parse(site).ok())
                    .is_some_and(|site| same_site(&site, homepage))
            });
            if !matches {
                return None;
            }
            claims["P154"].as_array()?.iter().find_map(|claim| {
                claim["mainsnak"]["datavalue"]["value"]
                    .as_str()
                    .map(str::to_owned)
            })
        })
}

/// Bounded Wikidata lookup (two small requests): search by station name, then read websites and logos.
async fn wikidata_logo_url(name: &str, homepage: &url::Url) -> Option<url::Url> {
    let name = name.trim();
    if name.len() < 3 || name.len() > 80 {
        return None;
    }
    let mut search = url::Url::parse("https://www.wikidata.org/w/api.php").ok()?;
    search
        .query_pairs_mut()
        .append_pair("action", "wbsearchentities")
        .append_pair("search", name)
        .append_pair("language", "en")
        .append_pair("type", "item")
        .append_pair("limit", "5")
        .append_pair("format", "json");
    let (_, _, body) = fetch_bounded(search, ArtworkResource::Json).await.ok()?;
    let found: serde_json::Value = serde_json::from_slice(&body).ok()?;
    let ids = found["search"]
        .as_array()?
        .iter()
        .filter_map(|hit| hit["id"].as_str())
        .filter(|id| id.starts_with('Q') && id[1..].bytes().all(|b| b.is_ascii_digit()))
        .take(5)
        .collect::<Vec<_>>();
    if ids.is_empty() {
        return None;
    }
    let mut entities = url::Url::parse("https://www.wikidata.org/w/api.php").ok()?;
    entities
        .query_pairs_mut()
        .append_pair("action", "wbgetentities")
        .append_pair("ids", &ids.join("|"))
        .append_pair("props", "claims")
        .append_pair("format", "json");
    let (_, _, body) = fetch_bounded(entities, ArtworkResource::Json).await.ok()?;
    let entities: serde_json::Value = serde_json::from_slice(&body).ok()?;
    commons_file_url(&wikidata_logo_file(&entities, homepage)?)
}

/// Commons `Special:FilePath` URL, which serves a 1200 px PNG rendering of SVG logos.
fn commons_file_url(file: &str) -> Option<url::Url> {
    if file.is_empty() || file.len() > 200 || file.contains('/') {
        return None;
    }
    let mut url = url::Url::parse("https://commons.wikimedia.org/wiki/Special:FilePath/").ok()?;
    url.path_segments_mut().ok()?.pop_if_empty().push(file);
    url.query_pairs_mut().append_pair("width", "1200");
    Some(url)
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

/// Width and height of a PNG from its IHDR chunk.
fn png_dimensions(png: &[u8]) -> Option<(u32, u32)> {
    if !png.starts_with(b"\x89PNG\r\n\x1a\n") || png.get(12..16) != Some(b"IHDR") {
        return None;
    }
    Some((
        u32::from_be_bytes(png.get(16..20)?.try_into().ok()?),
        u32::from_be_bytes(png.get(20..24)?.try_into().ok()?),
    ))
}

/// Largest edge of a PNG from its IHDR chunk.
#[cfg(test)]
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
    StationIcon,
    Icon,
    LargeIcon,
    Manifest,
    Json,
}

async fn fetch_bounded(
    mut url: url::Url,
    resource: ArtworkResource,
) -> Result<ArtworkResponse, String> {
    // A homepage is only read for its icon link declarations. Images must
    // fit in full before decoding, whereas a long homepage can be truncated.
    let allow_prefix = matches!(resource, ArtworkResource::Homepage);
    let max = match resource {
        ArtworkResource::Homepage => MAX_HTML,
        ArtworkResource::Icon | ArtworkResource::StationIcon => MAX_IMAGE,
        ArtworkResource::LargeIcon => MAX_LARGE_IMAGE,
        ArtworkResource::Manifest => MAX_MANIFEST,
        ArtworkResource::Json => 1024 * 1024,
    };
    // Only an explicitly saved HTTP favicon may start in cleartext. Never downgrade HTTPS.
    let mut allow_http = allow_prefix
        || (matches!(resource, ArtworkResource::StationIcon) && url.scheme() == "http");
    let mut seen = HashSet::new();
    for hop in 0..=3 {
        url = validate_stream_url(url.as_str())?;
        if !allow_http && url.scheme() != "https" {
            return Err("Station artwork must use HTTPS".into());
        }
        if !allow_prefix && url.scheme() == "https" {
            allow_http = false;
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
            .user_agent("Burrata/1 (station artwork)")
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
        "image/x-icon" | "image/vnd.microsoft.icon" | "image/ico" => {
            bytes.starts_with(b"\x00\x00\x01\x00") && bytes.len() >= 22 && bytes[4..6] != [0, 0]
        }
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
            "image2,png_pipe,jpeg_pipe,webp_pipe,gif,gif_pipe,bmp_pipe,tiff_pipe,ico",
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
                &json!({"dataUrl": "data:image/png;base64,BB", "fromHomepage":true}),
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
    fn old_misses_expire_and_station_favicons_are_never_shared() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(
            &directory.path().join("library.db"),
            std::sync::Arc::new(burrata_store::hooks::NoopStoreHooks),
        )
        .unwrap();
        for (old, new) in [
            ("radio.station-artwork.v2", CACHE),
            ("radio.station-artwork-large.v4", LARGE_CACHE),
        ] {
            store
                .set_provider_cache(old, "own", &json!({"dataUrl":null}), 3600)
                .unwrap();
            assert!(store.get_provider_cache(new, "own").unwrap().is_none());
        }
        store
            .set_provider_cache(
                CACHE,
                "own",
                &json!({"dataUrl":"image", "fromHomepage":false}),
                600,
            )
            .unwrap();
        assert!(matches!(
            cached_logo(&store, "own", Some("site")).unwrap(),
            CachedLogo::Found(_)
        ));
        assert!(matches!(
            cached_logo(&store, "other", Some("site")).unwrap(),
            CachedLogo::Miss
        ));
    }

    #[tokio::test]
    async fn guest_uses_the_station_icon_without_contacting_the_homepage() {
        let (image, shared) = burrata_store::storage::GUEST_CALLER
            .scope(
                Default::default(),
                find_thumbnail(
                    Some("https://site.test/"),
                    Some("http://site.test/icon.png"),
                    |url, resource| async move {
                        assert!(matches!(resource, ArtworkResource::StationIcon));
                        let mut headers = reqwest::header::HeaderMap::new();
                        headers.insert(reqwest::header::CONTENT_TYPE, "image/png".parse().unwrap());
                        Ok((
                            url,
                            headers,
                            include_bytes!("../../../extension/icons/burrata-16.png").to_vec(),
                        ))
                    },
                ),
            )
            .await;
        assert!(!shared);
        assert!(image.unwrap().starts_with("data:image/png;base64,iVBOR"));
    }

    #[tokio::test]
    async fn missing_or_unusable_homepage_falls_back_to_saved_icon_and_decodes_png() {
        for (homepage, favicon) in [
            (None, "http://www.mprnews.org/apple-touch-icon.png"),
            (
                Some("https://offline.test/"),
                "https://www.franceinter.fr/favicon.ico",
            ),
            (
                Some("https://empty.test/"),
                "https://www.franceinter.fr/favicon.ico",
            ),
        ] {
            let (image, shared) =
                find_thumbnail(homepage, Some(favicon), |url, resource| async move {
                    let mut headers = reqwest::header::HeaderMap::new();
                    let (mime, bytes) = match resource {
                        ArtworkResource::Homepage if url.host_str() == Some("offline.test") => {
                            return Err("offline".into())
                        }
                        ArtworkResource::Homepage => (
                            "text/html",
                            br#"<link rel="icon" href="/bad.png">"#.to_vec(),
                        ),
                        ArtworkResource::Icon => ("image/png", b"<html>".to_vec()),
                        ArtworkResource::StationIcon => {
                            assert_eq!(url.as_str(), favicon);
                            if url.scheme() == "http" {
                                (
                                    "image/png",
                                    include_bytes!("../../../extension/icons/burrata-16.png")
                                        .to_vec(),
                                )
                            } else {
                                (
                                    "image/x-icon",
                                    include_bytes!("../../../src-tauri/icons/icon.ico").to_vec(),
                                )
                            }
                        }
                        _ => unreachable!(),
                    };
                    headers.insert(reqwest::header::CONTENT_TYPE, mime.parse().unwrap());
                    Ok((url, headers, bytes))
                })
                .await;
            assert!(!shared);
            assert!(image.unwrap().starts_with("data:image/png;base64,iVBOR"));
        }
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
        assert!(!supported_raster("image/x-icon", b"<html>error</html>"));
        assert!(!supported_raster("image/svg+xml", b"<svg/>"));
        assert!(!supported_raster("text/html", b"\x89PNG\r\n\x1a\n"));
    }

    fn base() -> url::Url {
        url::Url::parse("https://www.station.test/").unwrap()
    }

    #[test]
    fn jsonld_logo_is_read_from_strings_objects_and_graphs() {
        let html = r#"<html><head><script type="application/ld+json">{"@context":"https://schema.org","@graph":[{"@type":"WebSite","name":"x"},{"@type":"Organization","logo":{"@type":"ImageObject","url":"/img/logo-600.png","width":600}}]}</script>
        <script type="application/ld+json">{"@type":"RadioStation","logo":"http://cdn.station.test/mark.svg"}</script>
        <script type="application/ld+json">{ broken</script></head></html>"#;
        let logos = jsonld_logos(html, &base());
        assert_eq!(
            logos.iter().map(|u| u.as_str()).collect::<Vec<_>>(),
            [
                "https://www.station.test/img/logo-600.png",
                "https://cdn.station.test/mark.svg"
            ]
        );
        assert!(jsonld_logos("<html></html>", &base()).is_empty());
    }

    #[test]
    fn social_images_prefer_og_and_dynamic_urls_are_rejected() {
        let html = r#"<meta property="og:image" content="https://www.station.test/media/logo-1000.png">
        <meta name="twitter:image" content="https://www.station.test/nowplaying/cover.jpg">
        <meta property="og:image" content="https://www.station.test/img/promo-summer.jpg">
        <meta property="og:image" content="https://www.station.test/art.jpg?t=1766000000123">"#;
        let images = social_images(html, &base());
        assert_eq!(images.len(), 4);
        let kept = images.iter().filter(|u| !looks_dynamic(u)).count();
        assert_eq!(kept, 1);
        assert!(!looks_dynamic(&images[0]));
        assert!(looks_dynamic(
            &url::Url::parse("https://x.test/article/12/header.jpg").unwrap()
        ));
        assert!(looks_dynamic(
            &url::Url::parse("https://x.test/live/now-playing.jpg").unwrap()
        ));
        assert!(looks_dynamic(
            &url::Url::parse("https://x.test/logo.png?v=1766000000").unwrap()
        ));
        assert!(!looks_dynamic(
            &url::Url::parse("https://x.test/static/logo.png?v=3").unwrap()
        ));
    }

    #[test]
    fn source_plan_orders_jsonld_manifest_social_then_icons() {
        let html = r#"<head><link rel="apple-touch-icon" sizes="180x180" href="/touch.png">
        <link rel="icon" href="/fav.ico">
        <meta property="og:image" content="/og-logo.png">
        <script type="application/ld+json">{"logo":"/schema-logo.png"}</script></head>"#;
        let manifest = vec![
            IconCandidate {
                url: url::Url::parse("https://www.station.test/m192.png").unwrap(),
                declared: 192,
                touch: false,
            },
            IconCandidate {
                url: url::Url::parse("https://www.station.test/m512.png").unwrap(),
                declared: 512,
                touch: false,
            },
        ];
        let plan = plan_large_sources(html, &base(), manifest);
        let summary = plan
            .iter()
            .map(|s| (s.kind, s.url.path().to_owned()))
            .collect::<Vec<_>>();
        assert_eq!(
            summary,
            [
                (SourceKind::JsonLd, "/schema-logo.png".to_owned()),
                (SourceKind::Manifest, "/m512.png".to_owned()),
                (SourceKind::Manifest, "/m192.png".to_owned()),
                (SourceKind::Social, "/og-logo.png".to_owned()),
                (SourceKind::Icon, "/touch.png".to_owned()),
                (SourceKind::Icon, "/apple-touch-icon.png".to_owned()),
                (SourceKind::Icon, "/fav.ico".to_owned()),
            ]
        );
    }

    #[test]
    fn square_logos_and_logo_named_social_images_can_replace_the_first_find() {
        let art = |w: u32, h: u32| FoundArtwork {
            edge: w.max(h),
            width: w,
            height: h,
            data_url: String::new(),
        };
        let url = |p: &str| url::Url::parse(&format!("https://x.test{p}")).unwrap();
        let manifest = LargeSource {
            url: url("/m.png"),
            kind: SourceKind::Manifest,
        };
        let social = LargeSource {
            url: url("/up/RP_Logo_Flat.png"),
            kind: SourceKind::Social,
        };
        assert!(is_challenger(&manifest) && is_challenger(&social));
        assert!(!is_challenger(&LargeSource {
            url: url("/og.png"),
            kind: SourceKind::Social
        }));
        // RP: 1000 px logo-named og beats the 512 manifest.
        assert!(logo_beats(&art(1000, 1000), &social, &art(512, 512)));
        assert!(!logo_beats(&art(700, 700), &social, &art(512, 512)));
        // MPR: a square 1080 beats a 750x144 wordmark; a small square does not.
        assert!(logo_beats(&art(1080, 1080), &manifest, &art(750, 144)));
        assert!(!logo_beats(&art(256, 256), &manifest, &art(750, 144)));
        // A wide image never replaces a square one.
        assert!(!logo_beats(&art(1542, 622), &social, &art(1000, 1000)));
    }

    #[test]
    fn squareness_accepts_logos_and_rejects_photos() {
        assert!(roughly_square(1000, 1000));
        assert!(roughly_square(1000, 800));
        assert!(!roughly_square(1200, 680));
        assert!(!roughly_square(1542, 622));
        assert!(!roughly_square(0, 10));
    }

    #[test]
    fn svg_logos_are_kept_only_when_inert() {
        let ok = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 300 120"><path d="M0 0h10"/></svg>"#;
        assert_eq!(
            sanitized_svg_edge("image/svg+xml; charset=utf-8", ok),
            Some(300)
        );
        assert_eq!(sanitized_svg_edge("image/png", ok), None);
        for bad in [
            &br#"<svg><script>alert(1)</script></svg>"#[..],
            br#"<svg onload="x()"></svg>"#,
            br#"<svg><foreignObject/></svg>"#,
            br#"<svg><image href="https://evil.test/a.png"/></svg>"#,
            br#"<svg><style>@import url(x.css);</style></svg>"#,
            b"<html></html>",
        ] {
            assert_eq!(
                sanitized_svg_edge("image/svg+xml", bad),
                None,
                "{}",
                String::from_utf8_lossy(bad)
            );
        }
    }

    #[test]
    fn wikidata_logo_needs_a_matching_official_website() {
        let entities = json!({"entities":{
            "Q1":{"claims":{"P856":[{"mainsnak":{"datavalue":{"value":"https://other.test/"}}}],
                            "P154":[{"mainsnak":{"datavalue":{"value":"Wrong.svg"}}}]}},
            "Q2":{"claims":{"P856":[{"mainsnak":{"datavalue":{"value":"http://station.test"}}}],
                            "P154":[{"mainsnak":{"datavalue":{"value":"Station logo.svg"}}}]}}}});
        assert_eq!(
            wikidata_logo_file(&entities, &base()).as_deref(),
            Some("Station logo.svg")
        );
        let none = json!({"entities":{"Q1":{"claims":{"P154":[{"mainsnak":{"datavalue":{"value":"A.svg"}}}]}}}});
        assert_eq!(wikidata_logo_file(&none, &base()), None);
        assert_eq!(
            commons_file_url("Station logo.svg").unwrap().as_str(),
            "https://commons.wikimedia.org/wiki/Special:FilePath/Station%20logo.svg?width=1200"
        );
        assert!(commons_file_url("a/b.svg").is_none());
    }

    /// Real-network probe: `cargo test -p burrata-providers --lib live_large -- --ignored --nocapture`.
    /// BURRATA_LIVE_STATIONS="Name|https://homepage;Name2|https://home2"
    #[tokio::test]
    #[ignore]
    async fn live_large_station_artwork() {
        let list = std::env::var("BURRATA_LIVE_STATIONS").unwrap_or_default();
        for entry in list.split(';').filter(|e| !e.is_empty()) {
            let (name, home) = entry.split_once('|').unwrap();
            let started = std::time::Instant::now();
            let result = find_large_artwork(name, Some(home), None).await;
            match result {
                Ok(data) => {
                    let (mime, b64) = data
                        .strip_prefix("data:")
                        .unwrap()
                        .split_once(";base64,")
                        .unwrap();
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(b64)
                        .unwrap();
                    let dims = png_dimensions(&bytes);
                    println!(
                        "LIVE {name}: {mime} {} bytes dims={dims:?} in {:?}",
                        bytes.len(),
                        started.elapsed()
                    );
                    if let Some(dir) = std::env::var_os("BURRATA_LIVE_OUT") {
                        let ext = if mime.contains("svg") { "svg" } else { "png" };
                        let file = std::path::Path::new(&dir)
                            .join(format!("{}.{ext}", name.replace(' ', "_")));
                        std::fs::write(file, bytes).unwrap();
                    }
                }
                Err(error) => println!("LIVE {name}: none ({error}) in {:?}", started.elapsed()),
            }
        }
    }
}
