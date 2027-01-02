//! Anonymous typed browsing for YouTube Music artists and releases.
use super::{
    parse_search_response, search_continuation, text, valid_playback_album_id,
    YouTubeMusicContinuation,
};
use crate::{
    artists::{
        mark_library_album_snapshot, ArtistCredit, ArtistExternalLink, ArtistProfile, ArtistRef,
        ArtistReleasePage, ArtistReleaseRef, ArtistSearchResult, ArtistSourceCoverage,
        ArtistTrackPage,
    },
    models::Track,
    youtube_recording_metadata::channel_id,
    Store,
};
use reqwest::{redirect::Policy, Client};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, sync::OnceLock, time::Duration};

pub const PROVIDER: &str = "youtube-music";
const HOST: &str = "https://music.youtube.com";
const ARTIST_TYPE: &str = "MUSIC_PAGE_TYPE_ARTIST";
const ALBUM_TYPE: &str = "MUSIC_PAGE_TYPE_ALBUM";
const DISCOGRAPHY_TYPE: &str = "MUSIC_PAGE_TYPE_ARTIST_DISCOGRAPHY";
const SEARCH_TRACK_PARAMS: &str = "EgWKAQIIAWoKEAkQChADEAQQBQ%3D%3D";
const SEARCH_ARTIST_PARAMS: &str = "EgWKAQIgAWoMEA4QChADEAQQCRAF";
pub const SEARCH_ALBUM_PARAMS: &str = "EgWKAQIYAWoMEA4QChADEAQQCRAF";
const SEARCH_CACHE: &str = "youtube-music.catalog-search.v1";
const PROFILE_CACHE: &str = "youtube-music.artist-profile.v2";
const DISCOGRAPHY_CACHE: &str = "youtube-music.discography-seed.v1";
const DISCOGRAPHY_PAGE_CACHE: &str = "youtube-music.discography-page.v1";
const TOP_TRACK_SEED_CACHE: &str = "youtube-music.top-track-seed.v2";
const TOP_TRACK_PAGE_CACHE: &str = "youtube-music.top-track-page.v2";
const RELEASE_CACHE: &str = "youtube-music.release-tracks.v2";
const SEARCH_TTL: u64 = 3600;
const BROWSE_TTL: u64 = 6 * 3600;
const MAX_RESPONSE_BYTES: usize = 5 * 1024 * 1024;
const MAX_TRACK_PAGES: usize = 5;
const MAX_TRACKS: usize = 500;

static CLIENT: OnceLock<Result<Client, String>> = OnceLock::new();

pub fn valid_artist_id(id: &str) -> bool {
    channel_id(id)
}

pub fn artist_url(id: &str) -> String {
    format!("{HOST}/channel/{id}")
}

fn release_url(id: &str) -> String {
    format!("{HOST}/browse/{id}")
}

fn identity(id: &str) -> ArtistRef {
    ArtistRef {
        provider: PROVIDER.into(),
        id: id.into(),
    }
}

fn coverage(id: &str, detail: &str) -> Vec<ArtistSourceCoverage> {
    vec![ArtistSourceCoverage {
        provider: PROVIDER.into(),
        status: "available".into(),
        detail: detail.into(),
        source_url: Some(artist_url(id)),
    }]
}

#[derive(Clone, Copy)]
enum Endpoint {
    Search,
    Browse,
}

async fn request(
    endpoint: Endpoint,
    mut payload: Value,
    continuation: Option<&YouTubeMusicContinuation>,
) -> Result<Value, String> {
    let client = CLIENT
        .get_or_init(|| {
            Client::builder()
                .timeout(Duration::from_secs(8))
                .connect_timeout(Duration::from_secs(3))
                .user_agent("Mozilla/5.0 Burrata/0.1")
                .redirect(Policy::none())
                .build()
                .map_err(|err| format!("Could not create YouTube Music client: {err}"))
        })
        .as_ref()
        .map_err(Clone::clone)?;
    payload["context"] = json!({
        "client": {
            "clientName": "WEB_REMIX",
            "clientVersion": "1.20250101.01.00",
            "hl": "en",
            "gl": "US"
        }
    });
    let action = match endpoint {
        Endpoint::Search => "search",
        Endpoint::Browse => "browse",
    };
    let mut request = client.post(format!("{HOST}/youtubei/v1/{action}"));
    if let Some(next) = continuation {
        request = request.query(&[
            ("ctoken", next.token.as_str()),
            ("continuation", next.token.as_str()),
        ]);
        // Native search accepts it in the body as well. Older browse continuation
        // renderers use the URL parameters.
        payload["continuation"] = json!(&next.token);
        if let Some(params) = &next.click_tracking_params {
            payload["context"]["clickTracking"] = json!({"clickTrackingParams": params});
        }
    }
    crate::diagnostic_metrics::record_http_send_attempt();
    let mut response = request.json(&payload).send().await.map_err(|err| {
        format!(
            "YouTube Music {action} request failed: {}",
            err.without_url()
        )
    })?;
    if !response.status().is_success() {
        return Err(format!(
            "YouTube Music {action} returned HTTP {}",
            response.status().as_u16()
        ));
    }
    if response
        .content_length()
        .is_some_and(|len| len > MAX_RESPONSE_BYTES as u64)
    {
        return Err("YouTube Music catalog response was too large".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|err| {
        format!(
            "YouTube Music {action} response failed: {}",
            err.without_url()
        )
    })? {
        if chunk.len() > MAX_RESPONSE_BYTES.saturating_sub(bytes.len()) {
            return Err("YouTube Music catalog response was too large".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes)
        .map_err(|err| format!("Invalid YouTube Music catalog response: {err}"))
}

fn load<T: DeserializeOwned>(store: &Store, namespace: &str, key: &str) -> Option<T> {
    serde_json::from_value(store.get_provider_cache(namespace, key).ok()??).ok()
}

fn save<T: Serialize>(store: &Store, namespace: &str, key: &str, payload: &T, ttl: u64) {
    if let Ok(value) = serde_json::to_value(payload) {
        let _ = store.set_provider_cache(namespace, key, &value, ttl);
    }
}

fn renderers<'a>(root: &'a Value, names: &[&str]) -> Vec<&'a Value> {
    fn find<'a>(node: &'a Value, names: &[&str], out: &mut Vec<&'a Value>) {
        match node {
            Value::Object(fields) => {
                for (key, value) in fields {
                    if names.contains(&key.as_str()) {
                        out.push(value);
                    } else if !matches!(
                        key.as_str(),
                        "menu" | "navigationEndpoint" | "frameworkUpdates" | "responseContext"
                    ) {
                        find(value, names, out);
                    }
                }
            }
            Value::Array(items) => items.iter().for_each(|item| find(item, names, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    find(root, names, &mut out);
    out
}

fn browse_id<'a>(endpoint: &'a Value, page_type: &str) -> Option<&'a str> {
    let browse = &endpoint["browseEndpoint"];
    let page = browse
        .pointer(
            "/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType",
        )?
        .as_str()?;
    (page == page_type)
        .then(|| browse["browseId"].as_str())
        .flatten()
}

fn primary_text(row: &Value) -> &Value {
    row.get("title")
        .unwrap_or(&row["flexColumns"][0]["musicResponsiveListItemFlexColumnRenderer"]["text"])
}

fn secondary_text(row: &Value) -> &Value {
    row.get("subtitle")
        .unwrap_or(&row["flexColumns"][1]["musicResponsiveListItemFlexColumnRenderer"]["text"])
}

fn row_id<'a>(row: &'a Value, page_type: &str) -> Option<&'a str> {
    [
        &row["navigationEndpoint"],
        &primary_text(row)["runs"][0]["navigationEndpoint"],
    ]
    .into_iter()
    .find_map(|endpoint| browse_id(endpoint, page_type))
}

fn artwork(row: &Value) -> Option<String> {
    renderers(row, &["thumbnails"])
        .into_iter()
        .find_map(|thumbnails| {
            thumbnails.as_array()?.iter().rev().find_map(|image| {
                let raw = image["url"].as_str()?;
                let url = url::Url::parse(raw).ok()?;
                (url.scheme() == "https" && url.username().is_empty() && url.password().is_none())
                    .then(|| url.to_string())
            })
        })
}

fn artist_row(id: &str, name: String, image_url: Option<String>) -> ArtistSearchResult {
    ArtistSearchResult {
        artist: identity(id),
        name,
        image_url,
        sort_name: None,
        name_aliases: Vec::new(),
        disambiguation: None,
        artist_type: None,
        country: None,
        begin_date: None,
        end_date: None,
        score: None,
        source_url: artist_url(id),
    }
}

fn parse_artist(row: &Value) -> Option<ArtistSearchResult> {
    let id = row_id(row, ARTIST_TYPE).filter(|id| valid_artist_id(id))?;
    Some(artist_row(
        id,
        text(primary_text(row))?,
        artwork(&row["thumbnail"]),
    ))
}

fn artist_credit(id: &str, name: String) -> ArtistCredit {
    ArtistCredit {
        name,
        artist: Some(identity(id)),
        role: "Artist".into(),
        credited_as: None,
        join_phrase: None,
        source_url: artist_url(id),
    }
}

fn credits_from_runs(field: &Value) -> Vec<ArtistCredit> {
    field["runs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|run| {
            let id = browse_id(&run["navigationEndpoint"], ARTIST_TYPE)
                .filter(|id| valid_artist_id(id))?;
            Some(artist_credit(id, text(&run["text"])?))
        })
        .collect()
}

fn parse_release(
    row: &Value,
    artist: Option<&ArtistSearchResult>,
    section: &str,
) -> Option<ArtistReleaseRef> {
    let id = row_id(row, ALBUM_TYPE).filter(|id| valid_playback_album_id(id))?;
    let subtitle = secondary_text(row);
    let year = subtitle["runs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|run| {
            let part = run["text"].as_str()?.trim();
            let year = part.parse::<u32>().ok()?;
            (part.len() == 4 && (1800..=2150).contains(&year)).then_some(year)
        })
        .next_back();
    let kind = subtitle["runs"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|run| {
            let label = run["text"].as_str()?.trim();
            match label {
                "Album" | "Single" | "EP" | "Compilation" => Some(label.to_owned()),
                _ => None,
            }
        })
        .or_else(|| (section == "Albums").then(|| "Album".to_owned()));
    let mut credits = credits_from_runs(subtitle);
    if credits.is_empty() {
        if let Some(artist) = artist.filter(|_| !matches!(section, "Appears on" | "Featured on")) {
            credits.push(artist_credit(&artist.artist.id, artist.name.clone()));
        } else if let Some(name) = subtitle["runs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|run| {
                let label = run["text"].as_str()?.trim();
                (!label.is_empty()
                    && label.chars().any(char::is_alphabetic)
                    && !matches!(label, "Album" | "Single" | "EP" | "Compilation"))
                .then_some(label)
            })
            .next()
        {
            // Some release tiles show a credit without a linked artist identity.
            credits.push(ArtistCredit {
                name: name.into(),
                artist: None,
                role: "Artist".into(),
                credited_as: None,
                join_phrase: None,
                source_url: release_url(id),
            });
        }
    }
    let image = row
        .get("thumbnail")
        .or_else(|| row.get("thumbnailRenderer"))
        .and_then(artwork);
    Some(ArtistReleaseRef {
        identity_links: Vec::new(),
        release: identity(id),
        title: text(primary_text(row))?,
        year,
        release_date: year.map(|year| year.to_string()),
        country: None,
        label: None,
        catalog_number: None,
        format: None,
        primary_type: kind,
        secondary_types: Vec::new(),
        track_count: declared_track_count(subtitle).and_then(|count| count.try_into().ok()),
        tracks: Vec::new(),
        artwork_urls: image.into_iter().collect(),
        source_url: release_url(id),
        credits,
    })
}

#[derive(Serialize, Deserialize)]
struct SearchSeed<T> {
    pending: Vec<T>,
    seen: BTreeSet<String>,
    continuation: Option<YouTubeMusicContinuation>,
}

pub async fn search_artists(
    store: &Store,
    query: &str,
    page: u32,
    limit: u32,
) -> Result<(Vec<ArtistSearchResult>, bool), String> {
    search(
        store,
        query,
        page,
        limit,
        SEARCH_ARTIST_PARAMS,
        parse_artist,
        |row| row.artist.id.as_str(),
    )
    .await
}

pub async fn search_albums(
    store: &Store,
    query: &str,
    page: u32,
    limit: u32,
) -> Result<(Vec<ArtistReleaseRef>, bool), String> {
    search(
        store,
        query,
        page,
        limit,
        SEARCH_ALBUM_PARAMS,
        |row| parse_release(row, None, ""),
        |row| row.release.id.as_str(),
    )
    .await
}

pub async fn search_tracks(
    store: &Store,
    query: &str,
    page: u32,
    limit: u32,
) -> Result<(Vec<Track>, bool), String> {
    search(
        store,
        query,
        page,
        limit,
        SEARCH_TRACK_PARAMS,
        |row| track(row, None, None, None),
        |row| row.provider_id.as_str(),
    )
    .await
}

async fn search<T: Serialize + DeserializeOwned>(
    store: &Store,
    query: &str,
    page: u32,
    limit: u32,
    params: &str,
    parse: impl Fn(&Value) -> Option<T>,
    id: impl Fn(&T) -> &str,
) -> Result<(Vec<T>, bool), String> {
    if query.trim().is_empty()
        || query.len() > 512
        || page == 0
        || page > 200
        || limit == 0
        || limit > 100
    {
        return Err("YouTube Music search query, page or page size is out of range".into());
    }
    let key = format!("{params}:{limit}:{query}");
    let page_key = format!("page:{page}:{key}");
    if let Some(cached) = load(store, SEARCH_CACHE, &page_key) {
        return Ok(cached);
    }
    let mut seed = if page == 1 {
        SearchSeed {
            pending: Vec::new(),
            seen: BTreeSet::new(),
            continuation: None,
        }
    } else {
        load(store, SEARCH_CACHE, &format!("seed:{page}:{key}"))
            .ok_or("YouTube Music search page expired. Run the search again to load more.")?
    };
    if seed.pending.len() < limit as usize && (page == 1 || seed.continuation.is_some()) {
        let previous = seed.continuation.take();
        let body = request(
            Endpoint::Search,
            json!({"query": query, "params": params}),
            previous.as_ref(),
        )
        .await?;
        seed.pending.extend(
            renderers(
                &body,
                &[
                    "musicCardShelfRenderer",
                    "musicResponsiveListItemRenderer",
                    "musicTwoRowItemRenderer",
                ],
            )
            .into_iter()
            .flat_map(|row| {
                // A top-result card may contain both the highlighted entity and related rows.
                std::iter::once(row).chain(renderers(
                    &row["contents"],
                    &["musicResponsiveListItemRenderer"],
                ))
            })
            .filter_map(parse)
            .filter(|row| seed.seen.insert(id(row).to_owned())),
        );
        seed.continuation = next_token(&body, previous.as_ref());
    }
    let remainder = seed
        .pending
        .split_off(seed.pending.len().min(limit as usize));
    let items = std::mem::replace(&mut seed.pending, remainder);
    let has_more = page < 200 && (!seed.pending.is_empty() || seed.continuation.is_some());
    if has_more {
        save(
            store,
            SEARCH_CACHE,
            &format!("seed:{}:{key}", page + 1),
            &seed,
            SEARCH_TTL,
        );
    }
    let result = (items, has_more);
    save(store, SEARCH_CACHE, &page_key, &result, SEARCH_TTL);
    Ok(result)
}

fn next_token(
    body: &Value,
    previous: Option<&YouTubeMusicContinuation>,
) -> Option<YouTubeMusicContinuation> {
    search_continuation(body).filter(|next| {
        next.token.len() <= 4096
            && next
                .click_tracking_params
                .as_ref()
                .is_none_or(|params| params.len() <= 4096)
            && previous.is_none_or(|previous| next.token != previous.token)
    })
}

#[derive(Serialize, Deserialize)]
struct DiscographyShelf {
    id: String,
    params: Option<String>,
    section: String,
    continuation: Option<YouTubeMusicContinuation>,
}

#[derive(Serialize, Deserialize)]
struct DiscographySeed {
    artist: ArtistSearchResult,
    shelves: Vec<DiscographyShelf>,
    seen: BTreeSet<String>,
}

fn discography_cursor(store: &Store, previous: &str, seed: &DiscographySeed) -> Option<String> {
    if seed.shelves.is_empty() {
        return None;
    }
    let state = serde_json::to_vec(seed).ok()?;
    let mut hash = Sha256::new();
    hash.update(previous);
    hash.update(state);
    let cursor = format!("ytm1:{:x}", hash.finalize());
    save(store, DISCOGRAPHY_CACHE, &cursor, seed, BROWSE_TTL);
    Some(cursor)
}

fn top_songs(body: &Value, artist: &ArtistSearchResult) -> Vec<Track> {
    song_shelf(body)
        .into_iter()
        .flat_map(shelf_rows)
        .filter_map(|row| track(row, Some(artist), None, None))
        .collect()
}

#[derive(Serialize, Deserialize)]
struct TopTrackSeed {
    artist: ArtistSearchResult,
    browse_id: Option<String>,
    params: Option<String>,
    continuation: Option<YouTubeMusicContinuation>,
    seen: BTreeSet<String>,
    pages: usize,
}

fn song_shelf(body: &Value) -> Option<&Value> {
    renderers(
        &body["contents"],
        &["musicShelfRenderer", "musicCarouselShelfRenderer"],
    )
    .into_iter()
    .find(|shelf| {
        matches!(
            text(&shelf["title"])
                .or_else(|| text(
                    &shelf["header"]["musicCarouselShelfBasicHeaderRenderer"]["title"]
                ))
                .as_deref(),
            Some("Songs" | "Top songs")
        )
    })
}

fn top_track_endpoint(shelf: &Value) -> Option<(String, Option<String>)> {
    let more = &shelf["header"]["musicCarouselShelfBasicHeaderRenderer"]["moreContentButton"]
        ["buttonRenderer"]["navigationEndpoint"];
    let endpoints = [
        &shelf["bottomEndpoint"],
        more,
        &shelf["title"]["runs"][0]["navigationEndpoint"],
        &shelf["bottomText"]["runs"][0]["navigationEndpoint"],
    ];
    endpoints.into_iter().find_map(|endpoint| {
        let browse = &endpoint["browseEndpoint"];
        let id = browse["browseId"].as_str()?;
        // Accept only provider identifiers from the artist's own Songs shelf.
        if id.is_empty()
            || id.len() > 256
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return None;
        }
        let params = match browse.get("params") {
            None | Some(Value::Null) => None,
            Some(Value::String(value)) if value.len() <= 4096 => Some(value.clone()),
            _ => return None,
        };
        Some((id.to_owned(), params))
    })
}

fn top_track_cursor(store: &Store, previous: &str, seed: &TopTrackSeed) -> Option<String> {
    if seed.pages >= MAX_TRACK_PAGES
        || seed.seen.len() >= MAX_TRACKS
        || (seed.browse_id.is_none() && seed.continuation.is_none())
    {
        return None;
    }
    let mut hash = Sha256::new();
    hash.update(previous);
    hash.update(serde_json::to_vec(seed).ok()?);
    let cursor = format!("ytmt2:{:x}", hash.finalize());
    save(store, TOP_TRACK_SEED_CACHE, &cursor, seed, BROWSE_TTL);
    Some(cursor)
}

pub async fn artist_top_tracks(
    store: &Store,
    artist: &ArtistRef,
    cursor: Option<&str>,
) -> Result<ArtistTrackPage, String> {
    if artist.provider != PROVIDER || !valid_artist_id(&artist.id) {
        return Err("Invalid YouTube Music artist identity".into());
    }
    if let Some(cursor) = cursor {
        if cursor.starts_with("ytmt1:") {
            return Err(
                "YouTube Music top tracks page expired. Reload the artist to start again.".into(),
            );
        }
        if !cursor.starts_with("ytmt2:")
            || cursor.len() != 70
            || !cursor[6..].bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("Invalid YouTube Music top tracks cursor".into());
        }
    }
    let key = format!("{}:{}", artist.id, cursor.unwrap_or("first"));
    if let Some(page) = load::<ArtistTrackPage>(store, TOP_TRACK_PAGE_CACHE, &key) {
        if page
            .next_cursor
            .as_deref()
            .is_none_or(|next| load::<TopTrackSeed>(store, TOP_TRACK_SEED_CACHE, next).is_some())
        {
            return Ok(page);
        }
    }
    let (mut seed, items) = if let Some(cursor) = cursor {
        let mut seed: TopTrackSeed = load(store, TOP_TRACK_SEED_CACHE, cursor)
            .filter(|seed: &TopTrackSeed| seed.artist.artist == *artist)
            .ok_or("YouTube Music top tracks page expired. Reload the artist to start again.")?;
        let mut payload = json!({});
        if let Some(id) = seed.browse_id.take() {
            payload["browseId"] = json!(id);
        }
        if let Some(params) = seed.params.take() {
            payload["params"] = json!(params);
        }
        let body = request(Endpoint::Browse, payload, seed.continuation.as_ref()).await?;
        let containers = renderers(
            &body,
            &[
                "musicPlaylistShelfRenderer",
                "musicShelfContinuation",
                "musicPlaylistShelfContinuation",
                "appendContinuationItemsAction",
            ],
        );
        let containers = if containers.is_empty() {
            renderers(&body, &["musicShelfRenderer"])
        } else {
            containers
        };
        let container = containers.into_iter().find(|container| {
            shelf_rows(container).next().is_some()
                || next_token(container, seed.continuation.as_ref()).is_some()
        });
        let mut items = Vec::new();
        if let Some(container) = container {
            for row in shelf_rows(container) {
                if seed.seen.len() >= MAX_TRACKS {
                    break;
                }
                if let Some(item) = track(row, Some(&seed.artist), None, None) {
                    if seed.seen.insert(item.provider_id.clone()) {
                        items.push(item);
                    }
                }
            }
        }
        seed.continuation =
            container.and_then(|container| next_token(container, seed.continuation.as_ref()));
        seed.pages += 1;
        (seed, items)
    } else {
        let body = request(Endpoint::Browse, json!({"browseId": &artist.id}), None).await?;
        let (profile, _) = parse_artist_page(&body, artist)?;
        let shelf = song_shelf(&body);
        let endpoint = shelf.and_then(top_track_endpoint);
        let continuation = shelf.and_then(|shelf| next_token(shelf, None));
        let mut seen = BTreeSet::new();
        let items: Vec<_> = profile
            .top_tracks
            .into_iter()
            .filter(|track| seen.insert(track.provider_id.clone()))
            .take(MAX_TRACKS)
            .collect();
        (
            TopTrackSeed {
                artist: profile.artist,
                browse_id: endpoint.as_ref().map(|e| e.0.clone()),
                params: endpoint.and_then(|e| e.1),
                continuation,
                seen,
                pages: 1,
            },
            items,
        )
    };
    // A shelf continuation takes precedence over a More endpoint when supplied.
    if seed.continuation.is_some() {
        seed.browse_id = None;
        seed.params = None;
    }
    let page = ArtistTrackPage {
        artist: artist.clone(),
        items,
        next_cursor: top_track_cursor(store, cursor.unwrap_or(""), &seed),
        source: "YouTube Music".into(),
        warnings: Vec::new(),
        catalog_search_available: false,
    };
    save(store, TOP_TRACK_PAGE_CACHE, &key, &page, BROWSE_TTL);
    Ok(page)
}

pub async fn artist_profile(store: &Store, artist: &ArtistRef) -> Result<ArtistProfile, String> {
    if !valid_artist_id(&artist.id) {
        return Err("Invalid YouTube Music artist identity".into());
    }
    if let Some(profile) = load(store, PROFILE_CACHE, &artist.id) {
        return Ok(profile);
    }
    let body = request(Endpoint::Browse, json!({"browseId": &artist.id}), None).await?;
    let (mut profile, seed) = parse_artist_page(&body, artist)?;
    profile.releases.next_cursor = discography_cursor(store, "", &seed);
    save(store, PROFILE_CACHE, &artist.id, &profile, BROWSE_TTL);
    Ok(profile)
}

fn parse_artist_page(
    body: &Value,
    artist: &ArtistRef,
) -> Result<(ArtistProfile, DiscographySeed), String> {
    let headers = [
        "musicImmersiveHeaderRenderer",
        "musicVisualHeaderRenderer",
        "musicHeaderRenderer",
    ];
    let header = renderers(&body["header"], &headers)
        .into_iter()
        .find(|header| text(&header["title"]).is_some())
        .ok_or("YouTube Music artist page did not include an artist header")?;
    let name = text(&header["title"]).ok_or("YouTube Music artist name was missing")?;
    let image_url =
        artwork(&header["thumbnail"]).or_else(|| artwork(&header["foregroundThumbnail"]));
    let artist_row = artist_row(&artist.id, name, image_url.clone());
    let biography = text(&header["description"]).or_else(|| {
        renderers(body, &["musicDescriptionShelfRenderer"])
            .into_iter()
            .find_map(|shelf| text(&shelf["description"]))
    });
    let mut seed = DiscographySeed {
        artist: artist_row.clone(),
        shelves: Vec::new(),
        seen: BTreeSet::new(),
    };
    let mut releases = Vec::new();
    for shelf in renderers(
        &body["contents"],
        &["musicCarouselShelfRenderer", "gridRenderer"],
    ) {
        let header = &shelf["header"]["musicCarouselShelfBasicHeaderRenderer"];
        let label = text(&header["title"]).unwrap_or_default();
        if !matches!(
            label.as_str(),
            "Albums"
                | "Singles & EPs"
                | "Singles and EPs"
                | "Appears on"
                | "Featured on"
                | "Compilations"
        ) {
            continue;
        }
        releases.extend(
            renderers(
                shelf,
                &["musicTwoRowItemRenderer", "musicResponsiveListItemRenderer"],
            )
            .into_iter()
            .filter_map(|row| parse_release(row, Some(&seed.artist), &label))
            .filter(|row| seed.seen.insert(row.release.id.clone())),
        );
        let more = &header["moreContentButton"]["buttonRenderer"]["navigationEndpoint"];
        if let Some(id) = browse_id(more, DISCOGRAPHY_TYPE)
            .filter(|id| id.strip_prefix("MPAD") == Some(artist.id.as_str()))
        {
            let params = more["browseEndpoint"]["params"]
                .as_str()
                .filter(|params| params.len() <= 4096)
                .map(str::to_owned);
            seed.shelves.push(DiscographyShelf {
                id: id.into(),
                params,
                section: label,
                continuation: None,
            });
        }
    }
    let source_coverage = coverage(&artist.id, "YouTube Music artist and discography");
    let biographies = biography
        .iter()
        .map(|text| crate::artists::ArtistBiographyOption {
            source: "youtube-music".into(),
            text: text.clone(),
            url: None,
        })
        .collect();
    let images = image_url
        .iter()
        .map(|url| crate::artists::ArtistImageOption {
            source: "youtube-music".into(),
            url: url.clone(),
        })
        .collect();
    let profile = ArtistProfile {
        artist: artist_row.clone(),
        begin_area: None,
        associated_area: None,
        biography_source: biography.as_ref().map(|_| "YouTube Music".to_owned()),
        biography_entities: Default::default(),
        biography,
        image_url,
        biographies,
        images,
        genres: Vec::new(),
        tags: Vec::new(),
        source_tags: Vec::new(),
        aliases: Vec::new(),
        links: vec![ArtistExternalLink {
            label: "YouTube Music".into(),
            url: artist_row.source_url.clone(),
            provider: Some(PROVIDER.into()),
        }],
        top_tracks: top_songs(body, &artist_row),
        releases: ArtistReleasePage {
            artist: artist.clone(),
            items: releases,
            next_cursor: None,
            source_coverage: source_coverage.clone(),
            warnings: Vec::new(),
        },
        discogs_available: false,
        lastfm_available: false,
        source_coverage,
        warnings: Vec::new(),
    };
    Ok((profile, seed))
}

pub async fn discography(
    store: &Store,
    artist: &ArtistRef,
    cursor: Option<&str>,
) -> Result<ArtistReleasePage, String> {
    let Some(cursor) = cursor else {
        return Ok(artist_profile(store, artist).await?.releases);
    };
    if !cursor.starts_with("ytm1:")
        || cursor.len() != 69
        || !cursor[5..].bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err("Invalid YouTube Music discography cursor".into());
    }
    let key = format!("{}:{cursor}", artist.id);
    if let Some(page) = load(store, DISCOGRAPHY_PAGE_CACHE, &key) {
        return Ok(page);
    }
    let mut seed: DiscographySeed = load(store, DISCOGRAPHY_CACHE, cursor)
        .filter(|seed: &DiscographySeed| seed.artist.artist == *artist)
        .ok_or("YouTube Music discography page expired. Reload the artist to start again.")?;
    let mut items = Vec::new();
    // The first More page sometimes repeats the featured tiles. Continue to
    // the next section if that page did not add any releases.
    while items.is_empty() && !seed.shelves.is_empty() {
        let mut shelf = seed.shelves.remove(0);
        let mut payload = json!({"browseId": &shelf.id});
        if let Some(params) = &shelf.params {
            payload["params"] = json!(params);
        }
        let body = request(Endpoint::Browse, payload, shelf.continuation.as_ref()).await?;
        items = renderers(
            &body["contents"],
            &[
                "gridRenderer",
                "musicShelfRenderer",
                "musicCarouselShelfRenderer",
            ],
        )
        .into_iter()
        .chain(renderers(
            &body["continuationContents"],
            &[
                "gridContinuation",
                "musicShelfContinuation",
                "sectionListContinuation",
            ],
        ))
        .chain(renderers(&body, &["appendContinuationItemsAction"]))
        .flat_map(|container| {
            renderers(
                container,
                &["musicTwoRowItemRenderer", "musicResponsiveListItemRenderer"],
            )
        })
        .filter_map(|row| parse_release(row, Some(&seed.artist), &shelf.section))
        .filter(|row| seed.seen.insert(row.release.id.clone()))
        .collect();
        shelf.continuation = next_token(&body, shelf.continuation.as_ref());
        if shelf.continuation.is_some() {
            seed.shelves.insert(0, shelf);
            break;
        }
    }
    let page = ArtistReleasePage {
        artist: artist.clone(),
        items,
        next_cursor: discography_cursor(store, cursor, &seed),
        source_coverage: coverage(&artist.id, "Additional YouTube Music releases"),
        warnings: Vec::new(),
    };
    save(store, DISCOGRAPHY_PAGE_CACHE, &key, &page, BROWSE_TTL);
    Ok(page)
}

fn track(
    row: &Value,
    artist: Option<&ArtistSearchResult>,
    release: Option<&ArtistReleaseRef>,
    position: Option<u32>,
) -> Option<Track> {
    if row_id(row, ALBUM_TYPE).is_some()
        || row_id(row, ARTIST_TYPE).is_some()
        || row["musicItemRendererDisplayPolicy"] == "MUSIC_ITEM_RENDERER_DISPLAY_POLICY_GREY_OUT"
    {
        return None;
    }
    let video_id = super::video_id(row)?;
    let item = parse_search_response(row, 1)
        .into_iter()
        .next()
        .filter(|item| item.id == video_id && super::valid_video_id(&item.id))?;
    let mut credits: Vec<ArtistCredit> = item
        .artist_credits
        .iter()
        .filter_map(|credit| {
            let id = credit
                .provider_id
                .as_deref()
                .filter(|id| valid_artist_id(id))?;
            Some(artist_credit(id, credit.name.clone()))
        })
        .collect();
    let inherited_artist = credits.is_empty()
        && item
            .artist
            .as_deref()
            .is_none_or(|name| name.trim().is_empty());
    if credits.is_empty() {
        if let Some(release) = release {
            credits.clone_from(&release.credits);
        } else if let Some(artist) = artist {
            credits.push(artist_credit(&artist.artist.id, artist.name.clone()));
        }
    }
    let artist_name = item
        .artist
        .or_else(|| {
            (!credits.is_empty()).then(|| {
                credits
                    .iter()
                    .map(|credit| credit.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            })
        })
        .or_else(|| artist.map(|artist| artist.name.clone()));
    let album_artist = release
        .map(|release| {
            release
                .credits
                .iter()
                .map(|credit| credit.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .filter(|credits| !credits.is_empty());
    let release_id = release
        .map(|release| release.release.id.as_str())
        .or(item.album_browse_id.as_deref())
        .filter(|id| valid_playback_album_id(id));
    let artwork_url = item
        .artwork_url
        .or_else(|| release.and_then(|release| release.artwork_urls.first().cloned()));
    let mut provenance = json!({
        "catalogProvider": PROVIDER, "releaseId": release_id, "albumBrowseId": release_id,
        "inheritedArtist": inherited_artist,
        "artistCredits": credits, "albumArtistCredits": release.map(|release| &release.credits),
    });
    if let Some(views) = item.views {
        provenance["remoteCatalog"]["views"] = json!(views);
    } else if let Some(label) = item.view_count_text {
        provenance["remoteCatalog"]["viewCountText"] = json!(label);
    }
    // The artist page's Songs shelf shows "1.2M plays" in one of the row's columns.
    if let Some(count) = row_play_count(row) {
        burrata_core::play_count::set_play_count(&mut provenance, count, "youtubeMusic");
    }
    Some(Track {
        id: format!("youtube:{}", item.id),
        provider: "youtube".into(),
        provider_id: item.id.clone(),
        source_url: format!("https://www.youtube.com/watch?v={}", item.id),
        artist: artist_name.unwrap_or_default(),
        title: item.title,
        album: release.map(|release| release.title.clone()).or(item.album),
        album_artist,
        track_number: position,
        release_date: release.and_then(|release| release.release_date.clone()),
        duration_seconds: item.duration_seconds,
        artwork_url,
        isrc: item.isrc,
        local_availability: "none".into(),
        provenance,
        ..Track::default()
    })
}

/// The "<n> plays" label of a YouTube Music list row, as a number.
fn row_play_count(row: &Value) -> Option<u64> {
    row["flexColumns"]
        .as_array()?
        .iter()
        .filter_map(|column| {
            column["musicResponsiveListItemFlexColumnRenderer"]["text"]["runs"].as_array()
        })
        .flatten()
        .filter_map(|run| run["text"].as_str())
        .find_map(burrata_core::play_count::parse_plays_label)
}

fn album_shelf(body: &Value) -> Option<&Value> {
    renderers(
        &body["contents"],
        &["musicShelfRenderer", "musicPlaylistShelfRenderer"],
    )
    .into_iter()
    .find(|shelf| {
        shelf["contents"].as_array().is_some_and(|rows| {
            rows.iter()
                .any(|row| super::video_id(&row["musicResponsiveListItemRenderer"]).is_some())
        })
    })
}

fn shelf_rows(shelf: &Value) -> impl Iterator<Item = &Value> {
    shelf
        .get("contents")
        .or_else(|| shelf.get("continuationItems"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|row| row.get("musicResponsiveListItemRenderer"))
}

fn album_track_count(header: &Value) -> Option<usize> {
    declared_track_count(&header["secondSubtitle"])
}

fn declared_track_count(subtitle: &Value) -> Option<usize> {
    subtitle["runs"].as_array()?.iter().find_map(|run| {
        let mut words = run["text"].as_str()?.split_whitespace();
        let count = words.next()?.parse().ok()?;
        matches!(words.next()?, "song" | "songs" | "track" | "tracks").then_some(count)
    })
}

fn append_tracks(
    shelf: &Value,
    release: &ArtistReleaseRef,
    rows_observed: &mut usize,
    tracks: &mut Vec<Track>,
) -> bool {
    let mut rows = shelf_rows(shelf);
    for row in rows
        .by_ref()
        .take(MAX_TRACKS.saturating_sub(*rows_observed))
    {
        *rows_observed += 1;
        if let Some(mut track) = track(row, None, Some(release), Some(*rows_observed as u32)) {
            if let Some(id) = super::album_audio_track_id(row) {
                track.provenance["albumAudioVideoId"] = json!(id);
            }
            tracks.push(track);
        }
    }
    rows.next().is_some()
}

pub fn cached_release_tracks(store: &Store, id: &str) -> Option<Vec<Track>> {
    valid_playback_album_id(id)
        .then(|| load(store, RELEASE_CACHE, id))
        .flatten()
}

pub async fn release_tracks(
    store: &Store,
    release: &ArtistReleaseRef,
) -> Result<Vec<Track>, String> {
    let id = &release.release.id;
    if !valid_playback_album_id(id) {
        return Err("Invalid YouTube Music release identity".into());
    }
    if let Some(tracks) = load(store, RELEASE_CACHE, id) {
        return Ok(tracks);
    }
    let payload = json!({"browseId": id});
    let body = request(Endpoint::Browse, payload.clone(), None).await?;
    let header = renderers(
        &body,
        &["musicResponsiveHeaderRenderer", "musicDetailHeaderRenderer"],
    )
    .into_iter()
    .find(|header| text(&header["title"]).is_some())
    .ok_or("YouTube Music release page did not include a release header")?;
    let mut release = release.clone();
    let guest = burrata_store::storage::is_guest_call();
    if guest {
        // What the guest's request says about the album is not shown as the provider's.
        release.credits.clear();
        release.artwork_urls.clear();
        release.release_date = None;
        release.year = None;
    }
    release.title = text(&header["title"]).ok_or("YouTube Music release title was missing")?;
    let credits = [&header["straplineTextOne"], &header["subtitle"]]
        .into_iter()
        .map(credits_from_runs)
        .find(|credits| !credits.is_empty());
    if let Some(credits) = credits {
        release.credits = credits;
    }
    if let Some(image) = artwork(&header["thumbnail"]) {
        release.artwork_urls = vec![image];
    }
    let shelf =
        album_shelf(&body).ok_or("YouTube Music release page did not include playable tracks")?;
    let mut rows_observed = 0;
    let mut tracks = Vec::new();
    let declared_count = album_track_count(header);
    let mut reached_limit = append_tracks(shelf, &release, &mut rows_observed, &mut tracks);
    let mut continuation = next_token(shelf, None);
    for _ in 1..MAX_TRACK_PAGES {
        let Some(token) = continuation.as_ref().filter(|_| !reached_limit) else {
            break;
        };
        let body = request(Endpoint::Browse, payload.clone(), Some(token)).await?;
        let shelf = renderers(
            &body["continuationContents"],
            &["musicShelfContinuation", "musicPlaylistShelfContinuation"],
        )
        .into_iter()
        .chain(renderers(&body, &["appendContinuationItemsAction"]))
        .find(|shelf| shelf_rows(shelf).next().is_some())
        .ok_or("YouTube Music returned an incomplete release tracklist")?;
        reached_limit = append_tracks(shelf, &release, &mut rows_observed, &mut tracks);
        let next = next_token(shelf, None);
        if next.as_ref().is_some_and(|next| next.token == token.token) {
            return Err("YouTube Music returned a repeated release tracklist cursor".into());
        }
        continuation = next;
    }
    if continuation.is_some() || reached_limit {
        return Err("YouTube Music release tracklist exceeded the supported size".into());
    }
    let complete = (tracks.len() == rows_observed
        && declared_count.is_none_or(|expected| expected == rows_observed))
    .then_some(rows_observed);
    for row in &mut tracks {
        row.track_total = complete.map(|total| total as u32);
    }
    let tracks = mark_library_album_snapshot(tracks, complete);
    // The cache is shared with the host, whose answer must not depend on a guest's request.
    if !guest {
        save(store, RELEASE_CACHE, id, &tracks, BROWSE_TTL);
    }
    Ok(tracks)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ARTIST_ID: &str = "UCuyF54gs5NVE_I35b_LYY3w";
    const RELEASE_ID: &str = "MPREb_5rV37vn6LkE";
    const VIDEO_ID: &str = "eKcPmuUMud8";

    fn browse(id: &str, page_type: &str) -> Value {
        json!({"browseEndpoint": {"browseId": id, "browseEndpointContextSupportedConfigs": {
            "browseEndpointContextMusicConfig": {"pageType": page_type}
        }}})
    }

    fn release_card() -> Value {
        json!({
            "title": {"runs": [{"text": "Burrata Fixture Album"}]},
            "subtitle": {"runs": [
                {"text": "Album"}, {"text": " • "},
                {"text": "Fixture Artist", "navigationEndpoint": browse(ARTIST_ID, ARTIST_TYPE)},
                {"text": " • "}, {"text": "2004"}
            ]},
            "navigationEndpoint": browse(RELEASE_ID, ALBUM_TYPE),
            "thumbnailRenderer": {"musicThumbnailRenderer": {"thumbnail": {
                "thumbnails": [{"url": "https://lh3.googleusercontent.com/artwork"}]
            }}}
        })
    }

    fn track_row(id: &str, title: &str) -> Value {
        json!({"musicResponsiveListItemRenderer": {
            "playlistItemData": {"videoId": id},
            "flexColumns": [
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": title}]}}},
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [
                    {"text": "Fixture Artist", "navigationEndpoint": browse(ARTIST_ID, ARTIST_TYPE)}
                ]}}}
            ],
            "fixedColumns": [
                {"musicResponsiveListItemFixedColumnRenderer": {"text": {"runs": [{"text": "3:17"}]}}}
            ]
        }})
    }

    #[test]
    fn top_song_rows_carry_their_play_count() {
        let mut row = track_row("abcdefghijk", "Song")["musicResponsiveListItemRenderer"].clone();
        assert!(track(&row, None, None, None)
            .unwrap()
            .provenance
            .get("playCount")
            .is_none());
        row["flexColumns"].as_array_mut().unwrap().push(json!(
            {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "1.2M plays"}]}}}
        ));
        let parsed = track(&row, None, None, None).unwrap();
        assert_eq!(parsed.provenance["playCount"], 1_200_000);
        assert_eq!(parsed.provenance["playCountSource"], "youtubeMusic");
        // A bare album or view label is not a play count.
        row["flexColumns"][2]["musicResponsiveListItemFlexColumnRenderer"]["text"]["runs"][0]
            ["text"] = json!("1.2M views");
        assert!(track(&row, None, None, None)
            .unwrap()
            .provenance
            .get("playCount")
            .is_none());
    }

    #[test]
    fn album_artist_fallback_is_not_a_row_credit() {
        let album = crate::youtube_music_album_crosswalk::tests::release("Hits", "Fixture Artist");
        let mut row = track_row("abcdefghijk", "Song")["musicResponsiveListItemRenderer"].clone();
        assert_eq!(
            track(&row, None, Some(&album), Some(1)).unwrap().provenance["inheritedArtist"],
            false
        );
        row["flexColumns"].as_array_mut().unwrap().truncate(1);
        let parsed = track(&row, None, Some(&album), Some(1)).unwrap();
        assert_eq!(parsed.artist, "Fixture Artist");
        assert_eq!(parsed.provenance["inheritedArtist"], true);
    }

    #[test]
    fn track_mapper_preserves_exact_zero_compact_and_missing_view_counts() {
        for (exact, label, expected) in [
            (
                json!(1234),
                json!("1.2K views"),
                Some(json!({"views":1234})),
            ),
            (json!(0), json!("1.2K views"), Some(json!({"views":0}))),
            (
                Value::Null,
                json!("1.2K views"),
                Some(json!({"viewCountText":"1.2K views"})),
            ),
            (Value::Null, Value::Null, None),
        ] {
            let wrapper = track_row(VIDEO_ID, "Synthetic recording");
            let mut row = wrapper["musicResponsiveListItemRenderer"].clone();
            row["viewCount"] = exact;
            row["shortViewCountText"] = json!({"simpleText":label});
            let mapped = track(&row, None, None, None).unwrap();
            assert_eq!(mapped.provider, "youtube");
            assert_eq!(mapped.provenance["catalogProvider"], PROVIDER);
            assert_eq!(mapped.provenance.get("remoteCatalog"), expected.as_ref());
        }
    }

    #[test]
    fn search_requires_typed_identities_and_preserves_album_artist_links() {
        let artist = parse_artist(&json!({
            "title": {"runs": [{"text": "Fixture Artist", "navigationEndpoint": browse(ARTIST_ID, ARTIST_TYPE)}]},
        }))
        .unwrap();
        assert_eq!(artist.artist, identity(ARTIST_ID));
        assert!(parse_artist(&json!({
            "title": "Same name",
            "navigationEndpoint": browse(ARTIST_ID, "MUSIC_PAGE_TYPE_USER_CHANNEL"),
        }))
        .is_none());
        let release = parse_release(&release_card(), None, "").unwrap();
        assert_eq!(release.release, identity(RELEASE_ID));
        assert_eq!(release.year, Some(2004));
        assert_eq!(release.credits[0].artist, Some(identity(ARTIST_ID)));
        assert_eq!(release.artwork_urls.len(), 1);
        assert!(parse_release(
            &json!({
                "title": "Not an album",
                "navigationEndpoint": browse("VLOLAK_example", ALBUM_TYPE),
            }),
            None,
            ""
        )
        .is_none());
    }

    #[test]
    fn artist_page_uses_section_more_and_ignores_playlist_and_foreign_artist_endpoints() {
        let more = |id: &str| {
            let mut endpoint = browse(id, DISCOGRAPHY_TYPE);
            endpoint["browseEndpoint"]["params"] = json!("provider-shelf-params");
            endpoint
        };
        let carousel = |label: &str, id: &str| {
            json!({"musicCarouselShelfRenderer": {
                "header": {"musicCarouselShelfBasicHeaderRenderer": {
                    "title": label,
                    "moreContentButton": {"buttonRenderer": {"navigationEndpoint": more(id)}}
                }},
                "contents": [{"musicTwoRowItemRenderer": release_card()}]
            }})
        };
        let own_more = format!("MPAD{ARTIST_ID}");
        let body = json!({
            "header": {"musicImmersiveHeaderRenderer": {"title": "Fixture Artist"}},
            "contents": [
                {"musicShelfRenderer": {"title": "Top songs", "contents": [track_row(VIDEO_ID, "Fixture song")] }},
                carousel("Singles & EPs", &own_more),
                carousel("Albums", "MPADUCkbbMCA40i18i7UdjayMPAg"),
                carousel("Playlists by Fixture Artist", &own_more)
            ]
        });
        let (profile, seed) = parse_artist_page(&body, &identity(ARTIST_ID)).unwrap();
        assert_eq!(profile.artist.name, "Fixture Artist");
        assert_eq!(profile.releases.items.len(), 1);
        assert_eq!(profile.top_tracks[0].provider_id, VIDEO_ID);
        assert_eq!(seed.shelves.len(), 1);
        assert_eq!(seed.shelves[0].id, own_more);
        assert_eq!(seed.shelves[0].section, "Singles & EPs");
        assert_eq!(
            seed.shelves[0].params.as_deref(),
            Some("provider-shelf-params")
        );
    }

    #[test]
    fn top_songs_more_uses_the_shelf_endpoint_and_rejects_invalid_ids() {
        let body = json!({"contents": [
            {"musicShelfRenderer": {"title": "Other", "bottomEndpoint": {"browseEndpoint": {"browseId": "wrong"}}}},
            {"musicShelfRenderer": {"title": "Songs", "bottomEndpoint": {"browseEndpoint": {"browseId": "VLOLAK5uy_test-1", "params": "opaque"}}}}
        ]});
        let shelf = song_shelf(&body).unwrap();
        assert_eq!(
            top_track_endpoint(shelf),
            Some(("VLOLAK5uy_test-1".into(), Some("opaque".into())))
        );
        assert!(top_track_endpoint(
            &json!({"bottomEndpoint": {"browseEndpoint": {"browseId": "https://example.com"}}})
        )
        .is_none());
        assert!(top_track_endpoint(&json!({"bottomEndpoint": {"browseEndpoint": {"browseId": "valid", "params": "x".repeat(4097)}}})).is_none());
    }

    #[test]
    fn carousel_top_songs_uses_only_its_own_more_endpoint() {
        let body = json!({"contents": [
            {"musicCarouselShelfRenderer": {"header": {"musicCarouselShelfBasicHeaderRenderer": {
                "title": "Albums", "moreContentButton": {"buttonRenderer": {
                    "navigationEndpoint": {"browseEndpoint": {"browseId": "wrong"}}
                }}
            }}}},
            {"musicCarouselShelfRenderer": {
                "header": {"musicCarouselShelfBasicHeaderRenderer": {
                    "title": "Top songs", "moreContentButton": {"buttonRenderer": {
                        "navigationEndpoint": {"browseEndpoint": {"browseId": "songs", "params": "opaque"}}
                    }}
                }},
                "contents": [track_row(VIDEO_ID, "First"), track_row("AbCdEfGhI02", "Second")]
            }}
        ]});
        let shelf = song_shelf(&body).unwrap();
        assert_eq!(
            top_track_endpoint(shelf),
            Some(("songs".into(), Some("opaque".into())))
        );
        assert_eq!(shelf_rows(shelf).count(), 2);
    }

    #[test]
    fn release_order_retains_occurrences_and_exact_video_identity() {
        let release = parse_release(&release_card(), None, "").unwrap();
        let mut disabled = track_row("AbCdEfGhI01", "Unavailable");
        disabled["musicResponsiveListItemRenderer"]["musicItemRendererDisplayPolicy"] =
            json!("MUSIC_ITEM_RENDERER_DISPLAY_POLICY_GREY_OUT");
        let body = json!({"contents":{"musicShelfRenderer":{"contents":[
            track_row(VIDEO_ID, "First"), disabled, track_row(VIDEO_ID, "Third"),
            {"continuationItemRenderer": {"continuationEndpoint": {
                "continuationCommand": {"token": "provider-token"}
            }}}
        ]}}});
        let shelf = album_shelf(&body).unwrap();
        let continuation = next_token(shelf, None).unwrap();
        assert!(next_token(shelf, Some(&continuation)).is_none());
        let mut observed = 0;
        let mut tracks = Vec::new();
        assert!(!append_tracks(shelf, &release, &mut observed, &mut tracks));
        assert!(!append_tracks(
            &json!({"continuationItems":[track_row("AbCdEfGhI02", "Fourth")]}),
            &release,
            &mut observed,
            &mut tracks,
        ));
        assert_eq!(observed, 4);
        assert_eq!(
            tracks
                .iter()
                .map(|track| track.track_number)
                .collect::<Vec<_>>(),
            vec![Some(1), Some(3), Some(4)]
        );
        assert_eq!(tracks[0].id, tracks[1].id);
        assert_eq!(tracks[0].title, "First");
        assert_eq!(tracks[1].title, "Third");
        assert_eq!(
            tracks[0].source_url,
            format!("https://www.youtube.com/watch?v={VIDEO_ID}")
        );
        assert_eq!(tracks[0].provider_id, VIDEO_ID);
        assert_eq!(tracks[0].duration_seconds, Some(197.0));
        assert_eq!(tracks[0].provenance["catalogProvider"], PROVIDER);
        assert_eq!(tracks[0].provenance["releaseId"], RELEASE_ID);
        assert_eq!(
            tracks[0].provenance["artistCredits"][0]["artist"]["id"],
            ARTIST_ID
        );
    }

    #[tokio::test]
    async fn artist_tracks_keep_the_cursor_past_the_artist_page() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("library.sqlite");
        let store = std::sync::Arc::new(crate::test_support::open_store(&path).unwrap());
        let artist = ArtistRef {
            provider: PROVIDER.into(),
            id: ARTIST_ID.into(),
        };
        let seed = TopTrackSeed {
            artist: artist_row(&artist.id, "Fixture".into(), None),
            browse_id: Some("more".into()),
            params: None,
            continuation: None,
            seen: BTreeSet::new(),
            pages: 1,
        };
        let next = top_track_cursor(&store, "", &seed).unwrap();
        let page = ArtistTrackPage {
            artist: artist.clone(),
            items: Vec::new(),
            next_cursor: Some(next.clone()),
            source: "YouTube Music".into(),
            warnings: Vec::new(),
            catalog_search_available: false,
        };
        let key = format!("{}:first", artist.id);
        save(&store, TOP_TRACK_PAGE_CACHE, &key, &page, BROWSE_TTL);
        let tracks = crate::artists::ArtistService::new(store)
            .unwrap()
            .get_artist_tracks(&artist, None, &Default::default())
            .await
            .unwrap();
        assert_eq!(tracks.next_cursor, Some(next));
    }
}
