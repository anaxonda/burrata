//! Per-source unified discovery API. The UI can call `search_source` once per
//! selected source and render each bounded response as it arrives.
mod public_catalog;

#[cfg(any(test, feature = "test-support"))]
pub use public_catalog::TEST_LOOKUPS;
pub use public_catalog::{
    enrich_deezer_search_track, find_deezer_release_recording, public_id_lookup, public_track_by_id,
};

use crate::{
    acquisition::{AcquisitionManager, SlskdSearchPoll},
    artists::{mb_credit_name, parse_musicbrainz_credits, ArtistCredentials, ArtistService},
    connections::ConnectionManager,
    models::Track,
    storage::Store,
};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;

const MAX_PAGE: usize = 50;
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryRequest {
    pub query: String,
    #[serde(default)]
    pub source_ids: Vec<String>,
    #[serde(default)]
    pub kinds: Vec<String>,
    pub cursor: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub isrc: Option<String>,
    #[serde(default)]
    pub exact_video_url: bool,
    /// YouTube "uploaded since" filter: hour, today, week, month or year. Absent means any.
    #[serde(default)]
    pub uploaded: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryResult {
    pub id: String,
    pub kind: String,
    pub source_id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artwork_url: Option<String>,
    pub track: Option<Track>,
    pub data: Value,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryPage {
    pub source_id: String,
    pub results: Vec<DiscoveryResult>,
    pub next_cursor: Option<String>,
    pub complete: bool,
    pub progress: Option<String>,
    pub warnings: Vec<String>,
    /// The cursor could not be continued: these are the first results again and replace
    /// what was listed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub restarted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceCapability {
    pub id: String,
    pub name: String,
    pub kinds: Vec<String>,
    pub enabled: bool,
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub playback_enabled: Option<bool>,
}

mod sealed_cursor;

/// Maximum serialized discovery buffer cursor length accepted by both the
/// discovery decoder and the authenticated automation request boundary.
pub const MAX_DISCOVERY_CURSOR_LENGTH: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiscoveryBufferCursor {
    source_id: String,
    query: String,
    kinds: Vec<String>,
    #[serde(default)]
    isrc: Option<String>,
    /// Upload window the buffered rows were fetched under; an older cursor has none.
    #[serde(default)]
    uploaded: Option<String>,
    provider_cursor: Option<String>,
    buffered: Vec<DiscoveryResult>,
    /// Old cursors predate partial-result metadata; those pages were complete.
    #[serde(default = "default_page_complete")]
    complete: bool,
    #[serde(default)]
    progress: Option<String>,
    #[serde(default)]
    warnings: Vec<String>,
}

fn default_page_complete() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AudioPageCursor {
    source_id: String,
    query: String,
    kinds: Vec<String>,
    #[serde(default)]
    isrc: Option<String>,
    /// Upload-date filter this cursor was issued for.
    #[serde(default)]
    uploaded: Option<String>,
    offset: usize,
    remote_cursor: Option<String>,
    /// Provider-issued YouTube Music continuation, bound to the fields above.
    #[serde(default)]
    music_continuation: Option<crate::youtube_music::YouTubeMusicContinuation>,
    #[serde(default)]
    music_searched: bool,
    #[serde(default)]
    audio_search_done: bool,
    #[serde(default)]
    seen_music_tokens: Vec<u64>,
    #[serde(default)]
    seen_music_ids: Vec<String>,
    #[serde(default = "default_page_complete")]
    complete: bool,
    #[serde(default)]
    progress: Option<String>,
    #[serde(default)]
    warnings: Vec<String>,
}

fn is_single_youtube_video_search(request: &DiscoveryRequest, source_id: &str) -> bool {
    request.exact_video_url
        && !youtube_upload_filter_active(request)
        && source_id == "youtube"
        && request.source_ids.as_slice() == ["youtube"]
        && request.cursor.is_none()
        && request.isrc.is_none()
        && request.kinds.iter().any(|kind| kind == "video")
        && request
            .kinds
            .iter()
            .all(|kind| matches!(kind.as_str(), "video" | "set"))
}

/// True when the request carries a recognised YouTube "uploaded since" window.
/// Only the raw YouTube search honours it server-side; the YouTube Music lane
/// cannot, so an active window routes track intent through the raw lane.
fn youtube_upload_filter_active(request: &DiscoveryRequest) -> bool {
    request
        .uploaded
        .as_deref()
        .is_some_and(|value| crate::youtube_upload_date::upload_filter_param(value).is_some())
}

/// Kind of a raw YouTube search row: a windowed Tracks-only request maps the
/// server-filtered uploads to playable track rows; everything else stays video.
fn youtube_raw_row_kind(
    upload_filtered: bool,
    wants_track: bool,
    wants_video: bool,
) -> &'static str {
    if upload_filtered && wants_track && !wants_video {
        "track"
    } else {
        "video"
    }
}

fn should_search_youtube_music(
    source_id: &str,
    wants_track: bool,
    remote_page_continuation: bool,
    audio_offset: Option<usize>,
    music_continuation: Option<&crate::youtube_music::YouTubeMusicContinuation>,
    music_searched: bool,
    upload_filtered: bool,
) -> bool {
    source_id == "youtube"
        && wants_track
        && !upload_filtered
        && !remote_page_continuation
        && (audio_offset.is_none() || music_continuation.is_some())
        && (!music_searched || music_continuation.is_some())
}

fn take_unseen_music_items(
    items: Vec<crate::youtube_music::YouTubeMusicItem>,
    seen_ids: &mut Vec<String>,
) -> Vec<crate::youtube_music::YouTubeMusicItem> {
    let mut seen = seen_ids
        .iter()
        .cloned()
        .collect::<std::collections::HashSet<_>>();
    let mut fresh = Vec::new();
    for item in items {
        if seen.insert(item.id.clone()) {
            seen_ids.push(item.id.clone());
            fresh.push(item);
        }
    }
    let excess = seen_ids.len().saturating_sub(500);
    if excess > 0 {
        seen_ids.drain(..excess);
    }
    fresh
}

fn valid_youtube_music_continuation(
    continuation: &crate::youtube_music::YouTubeMusicContinuation,
) -> bool {
    !continuation.token.is_empty()
        && continuation.token.len() <= 8 * 1024
        && continuation
            .click_tracking_params
            .as_ref()
            .map_or(true, |value| value.len() <= 2 * 1024)
}

fn music_token_fingerprint(token: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    token.hash(&mut hasher);
    hasher.finish()
}

fn encode_audio_page_cursor(cursor: &AudioPageCursor) -> Result<String, String> {
    let bytes = serde_json::to_vec(cursor).map_err(|error| error.to_string())?;
    Ok(sealed_cursor::seal("ap1:", &bytes))
}

fn decode_audio_page_cursor(
    value: &str,
    source_id: &str,
    query: &str,
    kinds: &[String],
    isrc: Option<&str>,
) -> Result<AudioPageCursor, String> {
    if value.len() > 32 * 1024 {
        return Err("Audio search cursor is too large".into());
    }
    let bytes = sealed_cursor::open("ap1:", value).ok_or("Invalid audio search cursor")?;
    let cursor: AudioPageCursor =
        serde_json::from_slice(&bytes).map_err(|_| "Invalid audio search cursor")?;
    if cursor.source_id != source_id
        || cursor.query != query
        || cursor.kinds != kinds
        || cursor.isrc.as_deref() != isrc
        || cursor.offset >= 10_000
        || cursor
            .music_continuation
            .as_ref()
            .is_some_and(|continuation| !valid_youtube_music_continuation(continuation))
        || cursor.seen_music_tokens.len() > 32
        || cursor.seen_music_ids.len() > 500
        || cursor.seen_music_ids.iter().any(|id| id.len() != 11)
        || (cursor.music_continuation.is_some() && source_id != "youtube")
        || !matches!(source_id, "youtube" | "soundcloud")
    {
        return Err("Audio search cursor does not match this search".into());
    }
    Ok(cursor)
}

/// An offline second page through the normal discovery and caching path, as a search by this
/// guest device would have issued it.
#[cfg(feature = "test-support")]
pub fn buffered_track_cursor(query: &str, track: Track, device_id: &str, issued: &str) -> String {
    let guest = burrata_store::storage::GuestSearchScope {
        device_id: device_id.into(),
        issued: issued.into(),
        ..Default::default()
    };
    let source = track.provider.clone();
    let cursor = DiscoveryBufferCursor {
        source_id: source.clone(),
        query: query.into(),
        kinds: vec!["track".into()],
        isrc: None,
        uploaded: None,
        provider_cursor: None,
        buffered: vec![track_result(&source, track)],
        complete: true,
        progress: None,
        warnings: vec![],
    };
    burrata_store::storage::GUEST_CALLER
        .sync_scope(guest, || encode_discovery_cursor(&cursor))
        .unwrap()
}

fn encode_discovery_cursor(cursor: &DiscoveryBufferCursor) -> Result<String, String> {
    let bytes = serde_json::to_vec(cursor).map_err(|error| error.to_string())?;
    Ok(sealed_cursor::seal("dsb1:", &bytes))
}

#[cfg(test)]
fn decode_discovery_cursor(
    value: &str,
    source_id: &str,
    query: &str,
    kinds: &[String],
    isrc: Option<&str>,
) -> Result<DiscoveryBufferCursor, String> {
    decode_discovery_cursor_for(value, source_id, query, kinds, isrc, None)
}

fn decode_discovery_cursor_for(
    value: &str,
    source_id: &str,
    query: &str,
    kinds: &[String],
    isrc: Option<&str>,
    uploaded: Option<&str>,
) -> Result<DiscoveryBufferCursor, String> {
    if value.len() > MAX_DISCOVERY_CURSOR_LENGTH {
        return Err("Discovery cursor is too large".into());
    }
    let bytes = sealed_cursor::open("dsb1:", value).ok_or("Invalid discovery cursor")?;
    let cursor: DiscoveryBufferCursor =
        serde_json::from_slice(&bytes).map_err(|_| "Invalid discovery cursor")?;
    if cursor.source_id != source_id
        || cursor.query != query
        || cursor.kinds != kinds
        || cursor.isrc.as_deref() != isrc
        || cursor.uploaded.as_deref() != uploaded
        || cursor.buffered.len() > 500
    {
        return Err("Discovery cursor does not match this search".into());
    }
    Ok(cursor)
}

#[cfg(test)]
fn cap_discovery_page(
    page: DiscoveryPage,
    buffered: Vec<DiscoveryResult>,
    source_id: &str,
    query: &str,
    kinds: &[String],
    isrc: Option<&str>,
    limit: usize,
) -> Result<DiscoveryPage, String> {
    cap_discovery_page_for(page, buffered, source_id, query, kinds, isrc, None, limit)
}

#[allow(clippy::too_many_arguments)]
fn cap_discovery_page_for(
    mut page: DiscoveryPage,
    mut buffered: Vec<DiscoveryResult>,
    source_id: &str,
    query: &str,
    kinds: &[String],
    isrc: Option<&str>,
    uploaded: Option<&str>,
    limit: usize,
) -> Result<DiscoveryPage, String> {
    let mut seen_warnings = std::collections::HashSet::new();
    page.warnings
        .retain(|warning| seen_warnings.insert(warning.clone()));
    buffered.append(&mut page.results);
    // Discovery cursors include the remainder of the page. Remove Spotify
    // account state from both visible and buffered rows before encoding it.
    if source_id == "spotify"
        && burrata_store::storage::guest_search_scope()
            .is_some_and(|scope| scope.public_spotify_playlist)
    {
        for row in buffered.iter_mut().filter(|row| row.kind == "playlist") {
            if let Some(data) = row.data.get_mut("data").and_then(Value::as_object_mut) {
                data.remove("canEdit");
                data.remove("writeCapabilities");
            }
        }
    }
    page.results = buffered;
    if page.results.len() > limit {
        let remainder = page.results.split_off(limit);
        page.next_cursor = Some(encode_discovery_cursor(&DiscoveryBufferCursor {
            source_id: source_id.into(),
            query: query.into(),
            kinds: kinds.to_vec(),
            isrc: isrc.map(str::to_owned),
            uploaded: uploaded.map(str::to_owned),
            provider_cursor: page.next_cursor,
            buffered: remainder,
            complete: page.complete,
            progress: page.progress.clone(),
            warnings: page.warnings.clone(),
        })?);
    }
    Ok(page)
}
pub fn source_registry(connections: &ConnectionManager) -> Result<Vec<SourceCapability>, String> {
    let c = connections.settings()?;
    Ok(vec![
        cap("library", &["track"], true, None),
        cap("musicbrainz", &["artist", "album", "track"], true, None),
        cap("youtube-music", &["artist", "album", "track"], true, None),
        cap("deezer", &["track"], true, None),
        cap("itunes", &["track"], true, None),
        cap(
            "discogs",
            &["artist", "album"],
            c.discogs_enabled
                && connections.credential("discogs").is_ok_and(|token| token.is_some()),
            Some("Enable Discogs in Connections"),
        ),
        cap("youtube", &["track", "video"], true, None),
        cap("soundcloud", &["track", "video"], true, None),
        cap(
            "bandcamp",
            &["artist", "album", "track"],
            true,
            Some("Public artist, album and track search; streaming availability is checked on the track page"),
        ),
        cap(
            "monochrome",
            &["artist", "album", "track"],
            true,
            Some("Artist and release metadata from the public Tracks API; audio availability and quality are not asserted"),
        ),
        cap(
            "soulseek",
            &["artist", "album", "track", "file"],
            c.slskd.enabled,
            Some(
                "Artists and albums are inferred from peer filenames and folders; directory completeness is unknown until browsed",
            ),
        ),
    ])
}

const SPOTIFY_NOT_CONNECTED: &str =
    "Spotify is not connected right now. Try again, or check it in Settings > Connections.";

/// Add providers whose availability depends on a live browser account. The
/// ordinary registry remains synchronous for older callers and tests.
pub async fn source_registry_with_remote(
    connections: &ConnectionManager,
    remote: Option<&crate::remote_playlists::RemotePlaylistService>,
) -> Result<Vec<SourceCapability>, String> {
    let mut sources = source_registry(connections)?;
    // YouTube playlists and channels are always offered: a signed-in session or browser companion serves them when
    // present, otherwise the shared anonymous InnerTube search does, on every host.
    if let Some(youtube) = sources.iter_mut().find(|source| source.id == "youtube") {
        for kind in ["playlist", "channel"] {
            if !youtube.kinds.iter().any(|existing| existing == kind) {
                youtube.kinds.push(kind.into());
            }
        }
    }
    if let Some(remote) = remote {
        let spotify = remote.connection_status("spotify").await;
        if let Ok(status) = spotify {
            if status.connected {
                sources.push(cap(
                    "spotify",
                    &["track", "artist", "album", "playlist", "profile"],
                    true,
                    None,
                ));
            }
        }
    }
    Ok(sources)
}
fn cap(id: &str, kinds: &[&str], enabled: bool, detail: Option<&str>) -> SourceCapability {
    SourceCapability {
        id: id.into(),
        name: match id {
            "library" => "Library",
            "musicbrainz" => "MusicBrainz",
            "deezer" => "Deezer",
            "itunes" => "iTunes Search",
            "discogs" => "Discogs",
            "beatport" => "Beatport",
            "traxsource" => "Traxsource",
            "spotify" => "Spotify",
            "youtube" => "YouTube",
            "youtube-music" => "YouTube Music",
            "soundcloud" => "SoundCloud",
            "bandcamp" => "Bandcamp",
            "soulseek" => "Soulseek",
            "monochrome" => "Monochrome",
            _ => id,
        }
        .into(),
        kinds: kinds.iter().map(|x| (*x).into()).collect(),
        enabled,
        detail: detail.map(str::to_owned),
        playback_enabled: (id == "bandcamp").then(crate::bandcamp::playback_enabled),
    }
}
fn youtube_tokens(value: &str) -> std::collections::HashSet<String> {
    value
        .to_lowercase()
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(str::to_owned)
        .collect()
}
fn youtube_relevance(row: &DiscoveryResult, query: &str) -> (usize, usize, usize) {
    let title = row
        .track
        .as_ref()
        .map(|t| t.title.as_str())
        .unwrap_or(row.title.as_str());
    let artist = row
        .track
        .as_ref()
        .map(|t| t.artist.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            row.data
                .pointer("/youtubeMusic/artist")
                .and_then(Value::as_str)
        })
        .or_else(|| {
            row.data
                .pointer("/sourceMetadata/artist")
                .and_then(Value::as_str)
        })
        .or(row.subtitle.as_deref())
        .unwrap_or("");
    let title_tokens = youtube_tokens(title);
    let artist_tokens = youtube_tokens(artist);
    let query_tokens = youtube_tokens(query);
    let title_hits = query_tokens
        .iter()
        .filter(|token| title_tokens.contains(*token))
        .count();
    let total = query_tokens
        .iter()
        .filter(|token| title_tokens.contains(*token) || artist_tokens.contains(*token))
        .count();
    (
        (total == query_tokens.len() && !query_tokens.is_empty()) as usize,
        total,
        title_hits,
    )
}
fn rank_youtube_results(
    rows: &mut [DiscoveryResult],
    query: &str,
    prefer_video: bool,
    prefer_track: bool,
) {
    rows.sort_by(|left, right| {
        let l = youtube_relevance(left, query);
        let r = youtube_relevance(right, query);
        let l_kind = if prefer_video {
            matches!(left.kind.as_str(), "video" | "set")
        } else if prefer_track {
            left.kind == "track"
        } else {
            false
        };
        let r_kind = if prefer_video {
            matches!(right.kind.as_str(), "video" | "set")
        } else if prefer_track {
            right.kind == "track"
        } else {
            false
        };
        (r.0, r.1, r.2, r_kind).cmp(&(l.0, l.1, l.2, l_kind))
    });
}

fn rank_bandcamp_results(rows: &mut [crate::providers::bandcamp::SearchResult], query: &str) {
    use crate::matching::normalize;

    let query = normalize(query);
    // Preserve Bandcamp's ordering except for explicit artist-and-title matches.
    rows.sort_by_cached_key(|row| {
        !row.track.as_ref().is_some_and(|track| {
            let artist = normalize(&track.artist);
            let title = normalize(&track.title);
            !artist.is_empty()
                && !title.is_empty()
                && (query == format!("{artist} {title}") || query == format!("{title} {artist}"))
        })
    });
}

/// Anonymous public search for the requested playlist and channel kinds (no sign-in needed).
async fn youtube_public_playlist_channel_search(
    query: &str,
    kinds: &[String],
) -> Result<Value, String> {
    let mut items = Vec::new();
    for kind in kinds {
        let page = crate::youtube_public_catalog::search(query, kind).await?;
        if let Some(rows) = page["items"].as_array() {
            items.extend(rows.iter().cloned());
        }
    }
    Ok(
        json!({"provider": "youtube", "accountId": Value::Null, "items": items, "nextCursor": Value::Null}),
    )
}

fn append_remote_catalog_results(out: &mut DiscoveryPage, source_id: &str, page: &Value) {
    out.next_cursor = page
        .get("nextCursor")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let Some(items) = page.get("items").and_then(Value::as_array) else {
        out.warnings
            .push("Remote catalog returned an invalid result page".into());
        return;
    };
    for item in items {
        let Some(id) = item
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(kind) = item
            .get("kind")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let title = item
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("Untitled")
            .to_owned();
        let subtitle = item
            .get("subtitle")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let url = item.get("url").and_then(Value::as_str).map(str::to_owned);
        let artwork_url = item
            .get("artworkUrl")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let native = item.get("data").cloned().unwrap_or(Value::Null);
        let track = (kind == "track").then(|| {
            let artist = native.get("artist").and_then(Value::as_str).map(str::to_owned).or_else(|| subtitle.clone()).unwrap_or_default();
            let album = native.get("album").and_then(Value::as_str).map(str::to_owned);
            let mut provenance = json!({"catalog":{"provider":source_id,"providerId":id,"verified":source_id == "spotify"},"remoteCatalog":native.clone()});
            if source_id == "spotify" {
                if let Ok(Some(context)) = crate::remote_playlists::parse_spotify_recording_context(&native) {
                    provenance["recordingContext"] = context;
                }
                // Preserve valid duplicate credits and the provider's named-credit
                // count. Missing/invalid/truncated identities remain visibly
                // incomplete to the UI, rather than becoming a false exact match.
                let artist_refs = native.get("artistRefs").and_then(Value::as_array)
                    .into_iter().flatten().take(100).filter_map(|artist| {
                        let provider = artist.get("provider").and_then(Value::as_str)?;
                        let artist_id = artist.get("id").and_then(Value::as_str)?;
                        let name = artist.get("name").and_then(Value::as_str)?.trim();
                        (provider == "spotify" && artist_id.len() == 22
                            && artist_id.bytes().all(|byte| byte.is_ascii_alphanumeric())
                            && !name.is_empty())
                            .then(|| json!({"provider":"spotify","id":artist_id,"name":name}))
                    }).collect::<Vec<_>>();
                provenance["catalog"]["artists"] = json!(artist_refs);
                if let Some(count) = native.get("artistCount").and_then(Value::as_u64) {
                    provenance["catalog"]["artistCount"] = json!(count);
                }
            }
            if source_id == "youtube" {
                provenance["sourceMetadata"] = native.clone();
                provenance["catalogVerified"] = json!(false);
            }
            Track {
                id: format!("{source_id}:{id}"),
                provider: source_id.into(),
                provider_id: id.into(),
                source_url: url.clone().unwrap_or_default(),
                artist,
                title: title.clone(),
                album,
                isrc: native.get("isrc").and_then(Value::as_str).map(str::to_owned),
                duration_seconds: native.get("durationSeconds").and_then(Value::as_f64),
                artwork_url: item.get("artworkUrl").and_then(Value::as_str).map(str::to_owned),
                provenance,
                ..Track::default()
            }
        });
        out.results.push(DiscoveryResult {
            id: format!("{source_id}:{id}"),
            kind: kind.into(),
            source_id: source_id.into(),
            title,
            subtitle,
            url,
            artwork_url,
            track,
            data: item.clone(),
        });
    }
}
fn library_search_page(
    store: &Store,
    query: &str,
    page: u32,
    limit: usize,
    guest: Option<burrata_store::storage::GuestSearchScope>,
) -> Result<(Vec<Track>, Option<String>), String> {
    let limit = limit.clamp(1, MAX_PAGE);
    let page = page.clamp(1, 200);
    let offset = (page as usize - 1) * limit;
    let terms = query
        .split_whitespace()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let (rows, total) = store.search_library_scoped(&terms, limit, offset, guest.as_ref())?;
    let next = (offset.saturating_add(limit) < total).then(|| (page + 1).to_string());
    Ok((rows, next))
}
impl DiscoveryPage {
    fn musicbrainz_part<T>(&mut self, result: Result<T, String>) -> Option<T> {
        result
            .map_err(|_| {
                self.complete = false;
                const WARNING: &str = "Some MusicBrainz results are unavailable. Try again later.";
                if !self.warnings.iter().any(|w| w == WARNING) {
                    self.warnings.push(WARNING.into());
                }
            })
            .ok()
    }
}

async fn search_musicbrainz_recordings(
    artists: &ArtistService,
    query: &str,
    isrc: Option<&str>,
    limit: usize,
    page: u32,
) -> Result<(Vec<Value>, bool), String> {
    let isrc = isrc.filter(|s| {
        !s.trim().is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    });
    let lucene = isrc
        .map(|s| format!("isrc:{}", s.trim()))
        .unwrap_or_else(|| {
            classical_musicbrainz_query(query)
                .or_else(|| artist_title_musicbrainz_query(query))
                .unwrap_or_else(|| query.split_whitespace().collect::<Vec<_>>().join(" "))
        });
    let rank_query = isrc.is_none().then_some(query);
    let limit = limit.clamp(1, 50);
    let offset = page.saturating_sub(1).saturating_mul(limit as u32);
    let body = artists
        .discovery_recording_search(&lucene, limit, offset)
        .await?;
    let more = body["count"]
        .as_u64()
        .is_some_and(|count| count > page.saturating_mul(limit as u32) as u64);
    let mut recordings = body["recordings"].as_array().cloned().unwrap_or_default();
    if let Some(query) = rank_query {
        rank_musicbrainz_recordings(query, &mut recordings);
    }
    Ok((recordings, more))
}

const MAX_SPLIT_WORDS: usize = 8;
/// Title words that mark derivative recordings; demoted unless the query asks for them.
const DERIVATIVE_WORDS: &[&str] = &[
    "cover",
    "covers",
    "parody",
    "remix",
    "karaoke",
    "tribute",
    "instrumental",
    "rework",
];

fn plain_query_words(query: &str) -> Option<Vec<String>> {
    if query.contains([
        ':', '"', '*', '?', '[', ']', '(', ')', '+', '-', '!', '^', '~', '\\', '/',
    ]) {
        return None;
    }
    let words = crate::matching::normalize(query)
        .split_whitespace()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    (2..=MAX_SPLIT_WORDS)
        .contains(&words.len())
        .then_some(words)
}

/// A free-text "artist title" (or "title artist") query only searches recording titles by
/// default, so the original recording, which does not repeat the artist in its title, is never
/// retrieved. Also search every artist/title split of the words, then rank with
/// [`rank_musicbrainz_recordings`].
fn artist_title_musicbrainz_query(query: &str) -> Option<String> {
    let words = plain_query_words(query)?;
    let mut clauses = vec![format!("recording:({})", words.join(" "))];
    for split in 1..words.len() {
        let (head, tail) = words.split_at(split);
        let (head, tail) = (head.join(" "), tail.join(" "));
        clauses.push(format!("(artist:({head}) AND recording:({tail}))"));
        clauses.push(format!("(artist:({tail}) AND recording:({head}))"));
    }
    Some(clauses.join(" OR "))
}

fn recording_credit_text(recording: &Value) -> String {
    let mut text = String::new();
    for credit in recording["artist-credit"].as_array().into_iter().flatten() {
        for name in [credit["name"].as_str(), credit["artist"]["name"].as_str()]
            .into_iter()
            .flatten()
        {
            text.push(' ');
            text.push_str(name);
        }
    }
    crate::matching::normalize(&text)
}

/// Orders artist+title recordings: credited artist matches the artist words and the title matches
/// the rest first; derivative titles (cover, parody, remix, karaoke, tribute) last unless asked for.
/// Stable, so MusicBrainz's own order breaks ties.
fn rank_musicbrainz_recordings(query: &str, recordings: &mut [Value]) {
    let Some(words) = plain_query_words(query) else {
        return;
    };
    let asked_derivative = words
        .iter()
        .any(|word| DERIVATIVE_WORDS.contains(&word.as_str()));
    let score = |recording: &Value| -> i64 {
        let title = crate::matching::normalize(recording["title"].as_str().unwrap_or(""));
        let title_words = title.split_whitespace().collect::<Vec<_>>();
        let credit = recording_credit_text(recording);
        let credit_words = credit.split_whitespace().collect::<Vec<_>>();
        let in_title = |word: &String| title_words.contains(&word.as_str());
        let in_credit = |word: &String| credit_words.contains(&word.as_str());
        // Best artist/title split: words credited to the artist + words in the title.
        let mut best = 0i64;
        for split in 0..=words.len() {
            for artist_first in [true, false] {
                let (artist, title_part) = if artist_first {
                    (&words[..split], &words[split..])
                } else {
                    (&words[words.len() - split..], &words[..words.len() - split])
                };
                let artist_hits = artist.iter().filter(|word| in_credit(word)).count() as i64;
                let title_hits = title_part.iter().filter(|word| in_title(word)).count() as i64;
                let mut value = 10 * (artist_hits + title_hits);
                if artist_hits as usize == artist.len() && !artist.is_empty() {
                    value += 15;
                }
                if title_hits as usize == title_part.len() && !title_part.is_empty() {
                    value += 15;
                }
                best = best.max(value);
            }
        }
        // Artist words that are only in the title (not credited) mark a cover/parody upload.
        let credited_hit = words.iter().any(in_credit);
        if !credited_hit {
            best -= 40;
        }
        if !asked_derivative
            && title_words
                .iter()
                .any(|word| DERIVATIVE_WORDS.contains(word))
        {
            best -= 100;
        }
        best
    };
    // Canonical-release ordering applies only among equally matching recordings, and the
    // displayed release (first) becomes the canonical one.
    for recording in recordings.iter_mut() {
        sort_recording_releases(recording);
    }
    let matches = recordings.iter().map(&score).collect::<Vec<_>>();
    let top = matches.iter().copied().max().unwrap_or(0);
    let typical = median_length_ms(
        recordings
            .iter()
            .zip(&matches)
            .filter(|(_, m)| **m == top)
            .map(|(recording, _)| recording),
    );
    let mut scored = recordings
        .iter()
        .cloned()
        .zip(matches)
        .map(|(recording, m)| {
            let canonical = recording["releases"]
                .as_array()
                .and_then(|rows| rows.first())
                .map_or(0, |release| release_canonical_score(&recording, release))
                + duration_penalty(&recording, typical);
            let date = recording["releases"][0]["date"]
                .as_str()
                .map(release_date_key)
                .unwrap_or_else(|| "9999".into());
            (m, canonical, date, recording)
        })
        .collect::<Vec<_>>();
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then(b.1.cmp(&a.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    for (slot, (_, _, _, recording)) in recordings.iter_mut().zip(scored) {
        *slot = recording;
    }
}

fn release_date_key(date: &str) -> String {
    let date = date.trim();
    if date.is_empty() {
        "9999".into()
    } else {
        date.into()
    }
}

/// How canonical a release looks for its recording: official studio album/single by the
/// recording's own artist beats compilations, soundtracks, DJ mixes and various-artists sets.
fn release_canonical_score(recording: &Value, release: &Value) -> i64 {
    let mut score = 0i64;
    score += match release["status"].as_str().map(str::to_lowercase).as_deref() {
        Some("official") => 30,
        Some("promotion") => -10,
        Some("bootleg") | Some("pseudo-release") | Some("withdrawn") | Some("cancelled") => -30,
        _ => 0,
    };
    let group = &release["release-group"];
    score += match group["primary-type"]
        .as_str()
        .map(str::to_lowercase)
        .as_deref()
    {
        Some("album") => 40,
        Some("single") => 30,
        Some("ep") => 25,
        Some("broadcast") | Some("other") => -10,
        _ => 0,
    };
    for secondary in group["secondary-types"].as_array().into_iter().flatten() {
        score -= match secondary.as_str().map(str::to_lowercase).as_deref() {
            Some("compilation") | Some("dj-mix") => 50,
            Some("soundtrack") | Some("audiobook") | Some("spokenword") | Some("interview")
            | Some("audio drama") => 40,
            Some("live") | Some("remix") | Some("mixtape/street") | Some("demo") => 30,
            _ => 10,
        };
    }
    let release_credit = recording_credit_text(release);
    if release_credit.split_whitespace().eq(["various", "artists"]) {
        score -= 30;
    } else if !release_credit.is_empty() && release_credit == recording_credit_text(recording) {
        score += 20;
    }
    score
}

/// Reorders a recording's releases, canonical first (then earliest date).
fn sort_recording_releases(recording: &mut Value) {
    let Some(mut releases) = recording["releases"].as_array().cloned() else {
        return;
    };
    if releases.len() < 2 {
        return;
    }
    let keys = releases
        .iter()
        .map(|release| {
            (
                release_canonical_score(recording, release),
                release["date"]
                    .as_str()
                    .map(release_date_key)
                    .unwrap_or_else(|| "9999".into()),
            )
        })
        .collect::<Vec<_>>();
    let mut order = (0..releases.len()).collect::<Vec<_>>();
    order.sort_by(|a, b| {
        keys[*b]
            .0
            .cmp(&keys[*a].0)
            .then_with(|| keys[*a].1.cmp(&keys[*b].1))
    });
    releases = order.into_iter().map(|i| releases[i].clone()).collect();
    recording["releases"] = Value::Array(releases);
}

fn median_length_ms<'a>(recordings: impl Iterator<Item = &'a Value>) -> Option<u64> {
    let mut lengths = recordings
        .filter_map(|recording| recording["length"].as_u64())
        .filter(|length| *length > 0)
        .collect::<Vec<_>>();
    lengths.sort_unstable();
    lengths.get(lengths.len() / 2).copied()
}

/// Sinks recordings whose length is far from the typical one (snippets, ringtones, long mixes).
fn duration_penalty(recording: &Value, typical: Option<u64>) -> i64 {
    let (Some(length), Some(typical)) = (recording["length"].as_u64(), typical) else {
        return 0;
    };
    let (length, typical) = (length as f64, typical as f64);
    if length < typical * 0.5 || length > typical * 2.0 {
        -150
    } else if (length - typical).abs() > typical * 0.15 {
        -15
    } else {
        0
    }
}

fn classical_musicbrainz_query(query: &str) -> Option<String> {
    if query.contains([':', '"', '*', '?', '[', ']']) {
        return None;
    }
    let normalized = crate::matching::normalize(query);
    let words = normalized.split_whitespace().take(32).collect::<Vec<_>>();
    let (start, end, required_recording) =
        words.iter().enumerate().find_map(|(index, title)| {
            if !matches!(
                *title,
                "symphony" | "concerto" | "sonata" | "suite" | "quartet" | "partita"
            ) {
                return None;
            }
            let number = index
                + if matches!(words.get(index + 1), Some(&"no" | &"number")) {
                    2
                } else {
                    1
                };
            if let Some(number_word) = words
                .get(number)
                .filter(|word| word.len() <= 3 && word.bytes().all(|byte| byte.is_ascii_digit()))
            {
                return Some((index, number, format!("({title} AND {number_word})")));
            }
            let instrument_index = index.checked_sub(1)?;
            let instrument = words[instrument_index];
            (*title == "concerto"
                && matches!(
                    instrument,
                    "violin"
                        | "viola"
                        | "cello"
                        | "piano"
                        | "flute"
                        | "oboe"
                        | "clarinet"
                        | "bassoon"
                        | "harp"
                        | "trumpet"
                        | "horn"
                ))
            .then(|| {
                (
                    instrument_index,
                    index,
                    format!("\"{instrument} concerto\""),
                )
            })
        })?;
    let mut query = format!("+recording:{required_recording}");
    for word in words[..start].iter().chain(&words[end + 1..]).take(18) {
        if word.len() >= 2 && word.chars().all(char::is_alphanumeric) {
            // Composer/performer words can occur in either indexed field.
            // Require the work words so a rare name cannot fill the page.
            query.push_str(&format!(
                " (artistname:\"{word}\"^4 OR recording:\"{word}\")"
            ));
        }
    }
    Some(query)
}

fn musicbrainz_recording_result(recording: Value) -> DiscoveryResult {
    let rid = recording["id"].as_str().unwrap_or_default();
    let title = recording["title"].as_str().unwrap_or("Untitled recording");
    let id = format!("musicbrainz:{rid}");
    let source_url = format!("https://musicbrainz.org/recording/{rid}");
    let provider_credits = &recording["artist-credit"];
    let credits = parse_musicbrainz_credits(provider_credits, &source_url);
    let credit_names = credits
        .iter()
        .map(|credit| credit.name.as_str())
        .collect::<Vec<_>>();
    let artist = if credits.iter().any(|credit| credit.join_phrase.is_some()) {
        mb_credit_name(provider_credits)
    } else {
        credit_names.join(", ")
    };
    let canonical_names = provider_credits
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|credit| {
            Some((
                credit["artist"]["id"].as_str()?,
                credit["artist"]["name"].as_str()?,
            ))
        })
        .collect::<std::collections::HashMap<_, _>>();
    let artist_refs = credits
        .iter()
        .filter_map(|credit| {
            let artist = credit.artist.as_ref()?;
            Some(json!({
                "provider":artist.provider,"id":artist.id,"name":credit.name,
                "role":credit.role,"joinPhrase":credit.join_phrase,
                "canonicalName":canonical_names.get(artist.id.as_str()),
            }))
        })
        .collect::<Vec<_>>();
    let genre = recording["genres"]
        .as_array()
        .and_then(|values| values.first())
        .and_then(|genre| genre["name"].as_str())
        .map(str::to_owned);
    let release = recording["releases"]
        .as_array()
        .and_then(|values| values.first());
    // Discovery displays one cover, but a recording ID does not select an
    // edition. Carry uncertainty through to automatic library enrichment.
    let release_id = release
        .and_then(|r| r["id"].as_str())
        .filter(|id| crate::spotify_mb_crosswalk::valid_mbid(id));
    let ambiguous_release = release_id.is_none()
        || recording["releases"]
            .as_array()
            .is_none_or(|rows| rows.len() != 1)
        || (!recording["release-count"].is_null() && recording["release-count"] != 1);
    let artwork = release
        .and_then(|release| Some((release, release["id"].as_str()?)))
        .map(|(release, id)| crate::artists::musicbrainz_artwork_urls(release, "release", id))
        .unwrap_or_default();
    let track = Track {
        id: id.clone(),
        provider: "musicbrainz".into(),
        provider_id: rid.into(),
        source_url: source_url.clone(),
        artist: artist.clone(),
        title: title.into(),
        version: recording["disambiguation"]
            .as_str()
            .filter(|version| !version.trim().is_empty())
            .map(str::to_owned),
        isrc: recording["isrcs"]
            .as_array()
            .and_then(|values| values.first())
            .and_then(Value::as_str)
            .map(str::to_owned),
        duration_seconds: recording["length"].as_u64().map(|ms| ms as f64 / 1000.0),
        release_date: release.and_then(|r| r["date"].as_str()).map(str::to_owned),
        album: release
            .and_then(|release| release["title"].as_str())
            .map(str::to_owned),
        artwork_url: artwork.first().cloned(),
        genre: genre.clone(),
        normalized_genre: genre,
        provenance: json!({"releaseId":release_id,
            "releaseGroupId":release.and_then(|release| release["release-group"]["id"].as_str()),
            "musicbrainzReleaseGroupId":release.and_then(|release| release["release-group"]["id"].as_str()),
            "artworkAlternates":artwork,"catalog":{
            "provider":"musicbrainz","recordingId":rid,"artistCredit":credit_names,
            "ambiguousRelease":ambiguous_release,
            "video":recording["video"].as_bool(),
            "artists":artist_refs,"isrcs":recording["isrcs"],"verified":true,
        }}),
        ..Track::default()
    };
    DiscoveryResult {
        id,
        kind: "track".into(),
        source_id: "musicbrainz".into(),
        title: track.title.clone(),
        subtitle: (!artist.is_empty()).then_some(artist),
        url: Some(source_url),
        artwork_url: track.artwork_url.clone(),
        track: Some(track),
        data: recording,
    }
}

pub struct DiscoveryService {
    pub artists: Arc<ArtistService>,
    pub acquisition: Arc<AcquisitionManager>,
    pub store: Arc<Store>,
    pub connections: Arc<ConnectionManager>,
    remote: std::sync::RwLock<Option<Arc<crate::remote_playlists::RemotePlaylistService>>>,
    #[cfg(test)]
    monochrome_test_base: std::sync::RwLock<Option<String>>,
}
impl DiscoveryService {
    pub fn new(
        artists: Arc<ArtistService>,
        acquisition: Arc<AcquisitionManager>,
        store: Arc<Store>,
        connections: Arc<ConnectionManager>,
    ) -> Self {
        Self {
            artists,
            acquisition,
            store,
            connections,
            remote: std::sync::RwLock::new(None),
            #[cfg(test)]
            monochrome_test_base: std::sync::RwLock::new(None),
        }
    }
    pub fn set_remote_service(&self, service: Arc<crate::remote_playlists::RemotePlaylistService>) {
        if let Ok(mut slot) = self.remote.write() {
            *slot = Some(service);
        }
    }
    fn remote_service(&self) -> Option<Arc<crate::remote_playlists::RemotePlaylistService>> {
        self.remote.read().ok().and_then(|slot| slot.clone())
    }
    pub(crate) async fn spotify_connected(&self) -> Result<bool, String> {
        match self.remote_service() {
            Some(remote) => remote
                .connection_status("spotify")
                .await
                .map(|status| status.connected),
            None => Ok(false),
        }
    }
    async fn search_monochrome(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<(Vec<(Track, crate::models::Candidate)>, usize), String> {
        #[cfg(test)]
        if let Some(base) = self
            .monochrome_test_base
            .read()
            .ok()
            .and_then(|base| base.clone())
        {
            return crate::monochrome::Client::at(&base)?
                .search_with_limit(query, limit)
                .await;
        }
        crate::monochrome::Client::new()?
            .search_with_limit(query, limit)
            .await
    }
    pub async fn search_source(
        &self,
        mut request: DiscoveryRequest,
        source_id: &str,
    ) -> Result<DiscoveryPage, String> {
        let mut request = request;
        // An altered, borrowed or pre-restart cursor starts the search over.
        let restarted = request
            .cursor
            .as_deref()
            .is_some_and(|c| sealed_cursor::unusable(c, MAX_DISCOVERY_CURSOR_LENGTH));
        if restarted {
            request.cursor = None;
        }
        let mut page = self.search_source_from(request, source_id).await?;
        page.restarted = restarted;
        Ok(page)
    }

    async fn search_source_from(
        &self,
        mut request: DiscoveryRequest,
        source_id: &str,
    ) -> Result<DiscoveryPage, String> {
        let registered_id = if source_id == "slskd" {
            "soulseek"
        } else {
            source_id
        };
        let remote = self.remote_service();
        // A search for another provider must not wait on Spotify's browser session.
        let sources = if registered_id == "spotify" {
            source_registry_with_remote(&self.connections, remote.as_deref()).await?
        } else {
            source_registry(&self.connections)?
        };
        let capability = sources
            .into_iter()
            .find(|source| source.id == registered_id);
        // Offered while it was connected: say what is wrong now, not that it can never be searched.
        if capability.is_none() && registered_id == "spotify" {
            return Err(SPOTIFY_NOT_CONNECTED.into());
        }
        let capability = capability
            .ok_or_else(|| format!("{source_id} is not a searchable catalog. Use My library to search saved/imported tracks."))?;
        if !capability.enabled {
            return Err(format!("{} is not configured for search", capability.name));
        }
        let q = request.query.trim();
        if q.is_empty() || q.chars().count() > 500 {
            return Err("Search query must contain 1 to 500 characters".into());
        }
        if !request.source_ids.is_empty() && !request.source_ids.iter().any(|s| s == source_id) {
            return Err("Source is not selected for this search".into());
        }
        // YouTube combines Innertube music pages and raw video pages. Keep each
        // public discovery page bounded at 30; cap_discovery_page retains any
        // additional renderer rows in its opaque buffer cursor.
        let limit = request
            .limit
            .unwrap_or(25)
            .clamp(1, MAX_PAGE)
            .min(if source_id == "youtube" { 30 } else { MAX_PAGE });
        if matches!(source_id, "slskd" | "soulseek") {
            if let Some(cursor) = request.cursor.as_deref() {
                return self.poll_slskd_with_kinds(cursor, &request.kinds).await;
            }
        }
        let mut buffered = Vec::new();
        let mut prior_complete = true;
        let mut prior_progress = None;
        let mut prior_warnings = Vec::new();
        if !matches!(registered_id, "slskd" | "soulseek")
            && request
                .cursor
                .as_deref()
                .is_some_and(|cursor| cursor.starts_with("dsb1:"))
        {
            let state = decode_discovery_cursor_for(
                request.cursor.as_deref().unwrap_or_default(),
                registered_id,
                q,
                &request.kinds,
                request.isrc.as_deref(),
                request.uploaded.as_deref(),
            )?;
            request.cursor = state.provider_cursor;
            buffered = state.buffered;
            prior_complete = state.complete;
            prior_progress = state.progress;
            prior_warnings = state.warnings;
            if buffered.len() >= limit || request.cursor.is_none() {
                return cap_discovery_page_for(
                    DiscoveryPage {
                        restarted: false,
                        source_id: registered_id.into(),
                        results: Vec::new(),
                        next_cursor: request.cursor,
                        complete: prior_complete,
                        progress: prior_progress,
                        warnings: prior_warnings,
                    },
                    buffered,
                    registered_id,
                    q,
                    &request.kinds,
                    request.isrc.as_deref(),
                    request.uploaded.as_deref(),
                    limit,
                );
            }
        }
        let mut audio_offset = None;
        let mut music_continuation = None;
        let mut music_searched = false;
        let mut audio_search_done = false;
        let mut seen_music_tokens = Vec::new();
        let mut seen_music_ids = Vec::new();
        if request
            .cursor
            .as_deref()
            .is_some_and(|cursor| cursor.starts_with("ap1:"))
        {
            let state = decode_audio_page_cursor(
                request.cursor.as_deref().unwrap_or_default(),
                registered_id,
                q,
                &request.kinds,
                request.isrc.as_deref(),
            )?;
            if state.uploaded != request.uploaded {
                return Err("Audio search cursor does not match this search".into());
            }
            audio_offset = Some(state.offset);
            music_continuation = state.music_continuation;
            music_searched = state.music_searched;
            audio_search_done = state.audio_search_done;
            prior_complete = state.complete;
            prior_progress = state.progress;
            prior_warnings.extend(state.warnings);
            seen_music_tokens = state.seen_music_tokens;
            seen_music_ids = state.seen_music_ids;
            if let Some(continuation) = music_continuation.as_ref() {
                let fingerprint = music_token_fingerprint(&continuation.token);
                if !seen_music_tokens.contains(&fingerprint) {
                    seen_music_tokens.push(fingerprint);
                }
            }
            request.cursor = state.remote_cursor;
        }
        let page = request
            .cursor
            .as_deref()
            .unwrap_or("1")
            .parse::<u32>()
            .unwrap_or(1)
            .clamp(1, 200);
        let mut out = DiscoveryPage {
            restarted: false,
            source_id: source_id.into(),
            results: vec![],
            next_cursor: None,
            complete: prior_complete,
            progress: prior_progress,
            warnings: prior_warnings,
        };
        match source_id {
            "deezer" | "itunes" if kind_ok(&request, "track") => {
                let (tracks, next_cursor) = if source_id == "deezer" {
                    public_catalog::search_deezer(
                        q,
                        request.isrc.as_deref(),
                        request.cursor.as_deref(),
                        limit,
                    )
                    .await?
                } else if request.isrc.is_none() && request.cursor.is_none() {
                    (public_catalog::search_itunes(q).await?, None)
                } else {
                    (Vec::new(), None)
                };
                out.results = tracks
                    .into_iter()
                    .map(|track| track_result(source_id, track))
                    .collect();
                out.next_cursor = next_cursor;
            }
            "deezer" | "itunes" => {}
            "spotify" => {
                let service = remote.ok_or_else(|| {
                    "Connect Spotify in Browser Connections before searching it".to_owned()
                })?;
                let kinds = if request.kinds.is_empty() {
                    vec!["track", "artist", "album", "playlist", "profile"]
                } else {
                    request
                        .kinds
                        .iter()
                        .map(String::as_str)
                        .filter(|kind| {
                            matches!(*kind, "track" | "artist" | "album" | "playlist" | "profile")
                        })
                        .collect()
                };
                if !kinds.is_empty() {
                    let page = service
                        .search_catalog(
                            "spotify",
                            q,
                            kinds.into_iter().map(str::to_owned).collect(),
                            request.cursor.as_deref(),
                        )
                        .await?;
                    append_remote_catalog_results(&mut out, "spotify", &page);
                    // Only this provider response can seed the guest cache. Buffered
                    // discovery rows can come from the client-supplied cursor.
                    if burrata_store::storage::is_guest_call() {
                        self.store.cache_guest_spotify_page(
                            out.results.iter().filter_map(|row| row.track.as_ref()),
                        )?;
                    }
                }
            }
            "youtube-music" => {
                use crate::youtube_music::catalog;
                let pages = youtube_music_search_pages(request.cursor.as_deref())?;
                let size = limit.min(25) as u32;
                let (artists, albums, tracks) = tokio::join!(
                    async {
                        if pages[0] > 0 && request.isrc.is_none() && kind_ok(&request, "artist") {
                            catalog::search_artists(&self.store, q, pages[0], size).await
                        } else {
                            Ok((Vec::new(), false))
                        }
                    },
                    async {
                        if pages[1] > 0 && request.isrc.is_none() && kind_ok(&request, "album") {
                            catalog::search_albums(&self.store, q, pages[1], size).await
                        } else {
                            Ok((Vec::new(), false))
                        }
                    },
                    async {
                        if pages[2] > 0 && request.isrc.is_none() && kind_ok(&request, "track") {
                            catalog::search_tracks(&self.store, q, pages[2], size).await
                        } else {
                            Ok((Vec::new(), false))
                        }
                    },
                );
                let mut next = [0; 3];
                match artists {
                    Ok((items, more)) => {
                        next[0] = advance_search_page(pages[0], more);
                        out.results
                            .extend(items.into_iter().map(|artist| DiscoveryResult {
                                id: format!("{source_id}:artist:{}", artist.artist.id),
                                kind: "artist".into(),
                                source_id: source_id.into(),
                                title: artist.name.clone(),
                                subtitle: artist.disambiguation.clone(),
                                url: Some(artist.source_url.clone()),
                                artwork_url: artist.image_url.clone(),
                                track: None,
                                data: serde_json::to_value(artist).unwrap_or(Value::Null),
                            }));
                    }
                    Err(error) => out.warnings.push(error),
                }
                match albums {
                    Ok((items, more)) => {
                        next[1] = advance_search_page(pages[1], more);
                        out.results
                            .extend(items.into_iter().map(|album| DiscoveryResult {
                                id: format!("{source_id}:album:{}", album.release.id),
                                kind: "album".into(),
                                source_id: source_id.into(),
                                title: album.title.clone(),
                                subtitle: album.credits.first().map(|credit| credit.name.clone()),
                                url: Some(album.source_url.clone()),
                                artwork_url: album.artwork_urls.first().cloned(),
                                track: None,
                                data: serde_json::to_value(album).unwrap_or(Value::Null),
                            }));
                    }
                    Err(error) => out.warnings.push(error),
                }
                match tracks {
                    Ok((items, more)) => {
                        next[2] = advance_search_page(pages[2], more);
                        for track in items {
                            let cached = self.store.cache_track(&track)?;
                            let track = Track {
                                provenance: track.provenance,
                                ..cached
                            };
                            out.results.push(track_result(source_id, track));
                        }
                    }
                    Err(error) => out.warnings.push(error),
                }
                if next != [0; 3] {
                    out.next_cursor = Some(format!("ytm1:{},{},{}", next[0], next[1], next[2]));
                }
                if !out.warnings.is_empty() {
                    out.complete = false;
                }
            }
            "monochrome" => {
                if kind_ok(&request, "artist") {
                    let artists = self
                        .artists
                        .search_artists_for(
                            "monochrome",
                            q,
                            page,
                            limit.min(25) as u32,
                            &ArtistCredentials::default(),
                        )
                        .await?;
                    for artist in artists.results.into_iter().take(limit) {
                        out.results.push(DiscoveryResult {
                            id: format!("monochrome:{}", artist.artist.id),
                            kind: "artist".into(),
                            source_id: source_id.into(),
                            title: artist.name.clone(),
                            subtitle: None,
                            url: Some(artist.source_url.clone()),
                            artwork_url: artist.image_url.clone(),
                            track: None,
                            data: serde_json::to_value(artist).unwrap_or(Value::Null),
                        });
                    }
                    out.warnings.extend(artists.warnings);
                }
                if kind_ok(&request, "album") {
                    let albums = self
                        .artists
                        .search_albums_for("monochrome", q, page, &ArtistCredentials::default())
                        .await?;
                    for album in albums.items.into_iter().take(limit) {
                        out.results.push(DiscoveryResult {
                            id: format!("monochrome:{}", album.release.id),
                            kind: "album".into(),
                            source_id: source_id.into(),
                            title: album.title.clone(),
                            subtitle: album.credits.first().map(|credit| credit.name.clone()),
                            url: Some(album.source_url.clone()),
                            artwork_url: album.artwork_urls.first().cloned(),
                            track: None,
                            data: serde_json::to_value(album).unwrap_or(Value::Null),
                        });
                    }
                    out.warnings.extend(albums.warnings);
                }
                if kind_ok(&request, "track") {
                    let search_limit = limit.min(crate::monochrome::INTERACTIVE_SEARCH_LIMIT);
                    let (mut tracks, raw_count) = self.search_monochrome(q, search_limit).await?;
                    // The public API provides no total count or continuation
                    // cursor. Mark a full result batch incomplete without
                    // inventing an offset that the endpoint ignores.
                    note_monochrome_search_coverage(&mut out, raw_count, search_limit);
                    filter_monochrome_track_results(q, &mut tracks);
                    for (track, _) in tracks.into_iter().take(limit) {
                        let track = self.store.cache_track(&track)?;
                        out.results.push(track_result(source_id, track));
                    }
                }
            }
            "bandcamp" => {
                let mut items = crate::providers::bandcamp::Bandcamp::new()
                    .search(q, &request.kinds)
                    .await?;
                rank_bandcamp_results(&mut items, q);
                for mut item in items {
                    if let Some(track) = item.track.take() {
                        let track = self.store.cache_track(&track)?;
                        out.results.push(track_result(source_id, track));
                    } else {
                        if item.kind == "artist" {
                            if let Some(id) = item.data["providerId"].as_u64() {
                                crate::bandcamp_artist_catalog::nominate_search_alias(
                                    &self.store,
                                    &item.url,
                                    id,
                                );
                            }
                        }
                        out.results.push(bandcamp_result(source_id, item));
                    }
                }
            }
            "library" => {
                if kind_ok(&request, "track") {
                    // SQLite work runs on the blocking pool so a slow scan or a held
                    // store lock cannot starve sibling sources' timers, and the
                    // source deadline can still cancel this await.
                    let store = self.store.clone();
                    let query = q.to_owned();
                    let guest = burrata_store::storage::guest_search_scope();
                    let (tracks, next) = tokio::task::spawn_blocking(move || {
                        library_search_page(&store, &query, page, limit, guest)
                    })
                    .await
                    .map_err(|error| format!("Library search stopped: {error}"))??;
                    out.next_cursor = next;
                    let row = if burrata_store::storage::is_guest_call() {
                        guest_library_result
                    } else {
                        track_result
                    };
                    out.results = tracks
                        .into_iter()
                        .map(|track| row(source_id, track))
                        .collect();
                }
            }
            "musicbrainz" => {
                // Numeric cursors from older clients start all requested kinds together.
                // Zero means exhausted. Failed requests keep their current page.
                let mut pages = match request
                    .cursor
                    .as_deref()
                    .and_then(|c| c.strip_prefix("mb1:"))
                {
                    Some(values) => {
                        parse_kind_pages(values).ok_or("Invalid MusicBrainz search cursor")?
                    }
                    None => [page; 3],
                };
                for (slot, kind) in pages.iter_mut().zip(["artist", "album", "track"]) {
                    if !kind_ok(&request, kind) {
                        *slot = 0;
                    }
                }
                let mut next = pages;
                if pages[0] > 0 {
                    let page = pages[0];
                    if let Some(p) = out.musicbrainz_part(
                        self.artists
                            .search_artists_for(
                                "musicbrainz",
                                q,
                                page,
                                limit.min(25) as u32,
                                &ArtistCredentials::default(),
                            )
                            .await,
                    ) {
                        for a in p
                            .results
                            .into_iter()
                            .filter(|a| a.artist.provider == "musicbrainz")
                        {
                            let id = format!("musicbrainz:{}", a.artist.id);
                            let links =
                                self.artists.cached_catalog_artist_identity_links(&a.artist);
                            let mut data = serde_json::to_value(&a).unwrap_or(Value::Null);
                            if let Some(object) = data.as_object_mut() {
                                object.insert("identityLinks".into(), serde_json::json!(links));
                            }
                            out.results.push(DiscoveryResult {
                                id,
                                kind: "artist".into(),
                                source_id: source_id.into(),
                                title: a.name.clone(),
                                subtitle: a.disambiguation.clone(),
                                url: Some(a.source_url.clone()),
                                artwork_url: a.image_url.clone(),
                                track: None,
                                data,
                            });
                        }
                        next[0] = advance_search_page(page, p.has_more);
                        out.warnings.extend(p.warnings);
                    }
                }
                if pages[2] > 0 {
                    let page = pages[2];
                    if let Some((recordings, more)) = out.musicbrainz_part(
                        search_musicbrainz_recordings(
                            &self.artists,
                            q,
                            request.isrc.as_deref(),
                            limit,
                            page,
                        )
                        .await,
                    ) {
                        next[2] = advance_search_page(page, more);
                        out.results
                            .extend(recordings.into_iter().map(musicbrainz_recording_result));
                    }
                }
                if pages[1] > 0 {
                    let page = pages[1];
                    if let Some(a) = out.musicbrainz_part(
                        self.artists
                            .discovery_albums(q, page, limit.min(25) as u32)
                            .await,
                    ) {
                        for r in a
                            .items
                            .into_iter()
                            .filter(|r| r.release.provider == "musicbrainz")
                            .take(limit)
                        {
                            out.results.push(DiscoveryResult {
                                id: format!("musicbrainz:{}", r.release.id),
                                kind: "album".into(),
                                source_id: source_id.into(),
                                title: r.title.clone(),
                                subtitle: r.credits.first().map(|c| c.name.clone()),
                                url: Some(r.source_url.clone()),
                                artwork_url: r.artwork_urls.first().cloned(),
                                track: None,
                                data: serde_json::to_value(r).unwrap_or(Value::Null),
                            });
                        }
                        next[1] = advance_search_page(page, a.next_page.is_some());
                        out.warnings.extend(a.warnings);
                    }
                }
                if next != pages && next != [0; 3] {
                    out.next_cursor = Some(format!("mb1:{},{},{}", next[0], next[1], next[2]));
                }
            }
            "discogs" => {
                let settings = self.connections.settings()?;
                if !settings.discogs_enabled {
                    return Err("Enable Discogs in Connections before searching it".into());
                }
                let credentials = ArtistCredentials {
                    discogs_token: if !burrata_store::storage::catalog_credentials_allowed() {
                        None
                    } else {
                        self.connections.credential("discogs")?
                    },
                    ..Default::default()
                };
                let artists = kind_ok(&request, "artist");
                let albums = kind_ok(&request, "album");
                if artists {
                    let p = self
                        .artists
                        .search_artists_for("discogs", q, page, limit.min(25) as u32, &credentials)
                        .await?;
                    out.next_cursor = p.has_more.then(|| (page + 1).to_string());
                    for a in p
                        .results
                        .into_iter()
                        .filter(|a| a.artist.provider == "discogs")
                    {
                        out.results.push(DiscoveryResult {
                            id: format!("discogs:{}", a.artist.id),
                            kind: "artist".into(),
                            source_id: source_id.into(),
                            title: a.name.clone(),
                            subtitle: a.disambiguation.clone(),
                            url: Some(a.source_url.clone()),
                            artwork_url: a.image_url.clone(),
                            track: None,
                            data: serde_json::to_value(a).unwrap_or(Value::Null),
                        });
                    }
                    out.warnings.extend(p.warnings);
                }
                if albums {
                    let p = self
                        .artists
                        .search_albums_for("discogs", q, page, &credentials)
                        .await?;
                    for a in p
                        .items
                        .into_iter()
                        .filter(|a| a.release.provider == "discogs")
                        .take(limit)
                    {
                        let subtitle = [
                            a.credits.first().map(|credit| credit.name.clone()),
                            a.year.map(|year| year.to_string()),
                            a.country.clone(),
                            a.format.clone(),
                            a.catalog_number.clone(),
                        ]
                        .into_iter()
                        .flatten()
                        .filter(|part| !part.trim().is_empty())
                        .collect::<Vec<_>>()
                        .join(" · ");
                        out.results.push(DiscoveryResult {
                            id: format!("discogs:{}", a.release.id),
                            kind: "album".into(),
                            source_id: source_id.into(),
                            title: a.title.clone(),
                            subtitle: (!subtitle.is_empty()).then_some(subtitle),
                            url: Some(a.source_url.clone()),
                            artwork_url: a.artwork_urls.first().cloned(),
                            track: None,
                            data: serde_json::to_value(a).unwrap_or(Value::Null),
                        });
                    }
                    if let Some(n) = p.next_page {
                        out.next_cursor = Some(n.to_string());
                    }
                    out.warnings.extend(p.warnings);
                }
            }
            "youtube" | "soundcloud" => {
                // A pasted playlist address lists that playlist's songs, read with no account. This is
                // also how a party guest, who has search and nothing else, opens one.
                if source_id == "youtube"
                    && (kind_ok(&request, "track") || kind_ok(&request, "video"))
                    && crate::youtube_channel::is_youtube_playlist_link(q)
                {
                    let settings = self.store.settings().map_err(|e| e.to_string())?;
                    let listing = crate::youtube_channel::browse_public_youtube_playlist(
                        q,
                        request.cursor.as_deref(),
                        &settings,
                    )
                    .await?;
                    out.results.extend(
                        listing
                            .tracks
                            .into_iter()
                            .map(|track| track_result(source_id, track)),
                    );
                    out.next_cursor = listing.next_cursor;
                    out.complete = listing.complete;
                    return Ok(out);
                }
                if source_id == "youtube"
                    && request
                        .kinds
                        .iter()
                        .any(|kind| matches!(kind.as_str(), "playlist" | "channel"))
                {
                    let kinds = request
                        .kinds
                        .iter()
                        .filter(|kind| matches!(kind.as_str(), "playlist" | "channel"))
                        .cloned()
                        .collect();
                    let catalog_result = match remote.as_ref().filter(|service| {
                        // The host's YouTube sign-in is never used for a guest's search.
                        !burrata_store::storage::is_guest_call()
                            && service.provider_operations_ready("youtube")
                    }) {
                        Some(service) => {
                            service
                                .search_catalog("youtube", q, kinds, request.cursor.as_deref())
                                .await
                        }
                        None => youtube_public_playlist_channel_search(q, &kinds).await,
                    };
                    match catalog_result {
                        Ok(page) => append_remote_catalog_results(&mut out, "youtube", &page),
                        Err(_error)
                            if kind_ok(&request, "track")
                                || kind_ok(&request, "video")
                                || kind_ok(&request, "set") =>
                        {
                            // A catalog failure must not discard independent native
                            // YouTube video/music results requested in the same search.
                            out.warnings.push(
                                "YouTube playlist/channel search was unavailable; continuing with available results".into(),
                            );
                            out.complete = false;
                            out.progress = Some(
                                "Partial results: YouTube playlist/channel search unavailable"
                                    .into(),
                            );
                        }
                        Err(error) => return Err(error),
                    }
                }
                let settings = self.store.settings().map_err(|e| e.to_string())?;
                // Only the initial video-only YouTube request can return
                // a single, confirmed URL row ahead of ordinary search.
                // The exact lookup shares the existing cancellable provider
                // read future, and all misses fall through to current search.
                let upload_filtered = youtube_upload_filter_active(&request);
                // The exact-URL shortcut cannot honour an upload window, so an
                // active window always takes the filtered search path.
                if is_single_youtube_video_search(&request, source_id) {
                    if let Some(track) = self
                        .acquisition
                        .search_exact_youtube_url(q, &settings)
                        .await
                    {
                        let mut row = track_result(source_id, track);
                        row.kind = "video".into();
                        out.results.push(row);
                        return Ok(out);
                    }
                }
                let wants_track = kind_ok(&request, "track");
                let wants_video = kind_ok(&request, "video") || kind_ok(&request, "set");
                let remote_page_continuation = request
                    .cursor
                    .as_deref()
                    .is_some_and(|cursor| cursor.starts_with("rp1:"));
                let should_search_raw = (source_id == "youtube"
                    && (wants_video || (wants_track && upload_filtered)))
                    || source_id == "soundcloud";
                let audio_page_offset = audio_offset.unwrap_or(0);
                let audio_page_limit = limit
                    .min(30)
                    .min(10_000usize.saturating_sub(audio_page_offset));
                let raw_search = async {
                    if !should_search_raw
                        || audio_search_done
                        || audio_page_limit == 0
                        || (remote_page_continuation && audio_offset.is_none())
                    {
                        None
                    } else {
                        Some(
                            self.acquisition
                                .search_audio_tracks_page_filtered(
                                    q,
                                    source_id,
                                    audio_page_offset,
                                    audio_page_limit,
                                    &settings,
                                    request.uploaded.as_deref(),
                                )
                                .await,
                        )
                    }
                };
                let should_search_music = should_search_youtube_music(
                    source_id,
                    wants_track,
                    remote_page_continuation,
                    audio_offset,
                    music_continuation.as_ref(),
                    music_searched,
                    upload_filtered,
                );
                let music_search = async {
                    if should_search_music {
                        Some(
                            crate::youtube_music::search_page(
                                q,
                                request.isrc.as_deref(),
                                music_continuation.as_ref(),
                                &settings.yt_dlp_path,
                            )
                            .await,
                        )
                    } else {
                        None
                    }
                };
                let (raw_page, music) = tokio::join!(raw_search, music_search);
                let mut next_audio_offset = None;
                let rows = match raw_page {
                    None => vec![],
                    Some(Ok(page)) => {
                        if page.entry_count == audio_page_limit
                            && audio_page_offset + page.entry_count < 10_000
                        {
                            next_audio_offset = Some(audio_page_offset + page.entry_count);
                        }
                        page.tracks
                    }
                    Some(Err(error)) => {
                        // A failed search must not read as an empty, complete one.
                        out.warnings.push(error);
                        out.complete = false;
                        out.progress = Some("Partial results: the YouTube search failed".into());
                        vec![]
                    }
                };
                let raw_was_requested = should_search_raw
                    && !audio_search_done
                    && audio_page_limit > 0
                    && !(remote_page_continuation && audio_offset.is_none());
                if raw_was_requested {
                    audio_search_done = next_audio_offset.is_none();
                }
                for t in rows {
                    let mut row = track_result(source_id, t);
                    if source_id == "youtube" {
                        // A windowed Tracks-only request maps the
                        // server-filtered uploads to playable track rows.
                        row.kind = youtube_raw_row_kind(
                            upload_filtered,
                            wants_track,
                            kind_ok(&request, "video"),
                        )
                        .into();
                    } else if kind_ok(&request, "video") && !kind_ok(&request, "track") {
                        row.kind = "video".into();
                    }
                    if kind_ok(&request, &row.kind) {
                        out.results.push(row);
                    }
                }
                let mut next_music_continuation = None;
                if let Some(music) = music {
                    music_searched = true;
                    let music = match music {
                        Ok(page) => page,
                        Err(error) => {
                            out.warnings.push(error);
                            crate::youtube_music::YouTubeMusicPage {
                                items: vec![],
                                continuation: None,
                                warnings: vec![],
                                incomplete: true,
                            }
                        }
                    };
                    out.warnings.extend(music.warnings);
                    if music.incomplete {
                        out.complete = false;
                        out.progress = Some(
                            "Partial results: YouTube Music page could not be completed".into(),
                        );
                    }
                    next_music_continuation = music.continuation;
                    for r in take_unseen_music_items(music.items, &mut seen_music_ids) {
                        let artist_credits = r
                            .artist_credits
                            .iter()
                            .map(|credit| {
                                json!({
                                    "name":credit.name,"providerId":credit.provider_id,
                                    "provenance":"youtubeMusicStructuredCredits"
                                })
                            })
                            .collect::<Vec<_>>();
                        let source_metadata = json!({"provider":"youtube","catalogVerified":false,"artist":r.artist,"song":r.title,"album":r.album,"albumBrowseId":r.album_browse_id,"artistCredits":artist_credits,"sourceGenres":[]});
                        let candidate = json!({"id":r.id,"provider":"youtube","url":r.url,"title":r.title,"uploader":r.artist,"durationSeconds":r.duration_seconds,"formats":[],"permission":"unknown","confidence":"review","score":0.0,"reasons":["YouTube Music result; source identity is unverified"],"official":false,"sourceMetadata":source_metadata});
                        let mut track = Track {
                            id: format!("youtube:{}", r.id),
                            provider: "youtube".into(),
                            provider_id: r.id.clone(),
                            source_url: r.url.clone(),
                            title: r.title.clone(),
                            artist: r.artist.clone().unwrap_or_default(),
                            album: r.album.clone(),
                            isrc: r.isrc.clone(),
                            artwork_url: r.artwork_url.clone(),
                            duration_seconds: r.duration_seconds,
                            provenance: json!({"source":{"provider":"youtube","id":r.id,"url":r.url,"catalogVerified":false},"sourceMetadata":source_metadata,"artistCredits":artist_credits,"albumBrowseId":r.album_browse_id,"audioCandidate":candidate}),
                            ..Track::default()
                        };
                        if let Some(views) = r.views {
                            track.provenance["remoteCatalog"]["views"] = json!(views);
                        } else if let Some(label) = r.view_count_text.as_deref() {
                            track.provenance["remoteCatalog"]["viewCountText"] = json!(label);
                        }
                        out.results.push(DiscoveryResult {
                            id: format!("youtube:{}", r.id),
                            kind: "track".into(),
                            source_id: source_id.into(),
                            title: r.title.clone(),
                            subtitle: r.artist.clone(),
                            url: Some(r.url.clone()),
                            artwork_url: r.artwork_url.clone(),
                            track: Some(track),
                            data: json!({"youtubeMusic":r,"candidate":candidate}),
                        });
                    }
                }
                if next_music_continuation
                    .as_ref()
                    .is_some_and(|next| !valid_youtube_music_continuation(next))
                {
                    next_music_continuation = None;
                    out.complete = false;
                    out.progress = Some(
                        "Partial results: YouTube Music returned an unusable continuation token"
                            .into(),
                    );
                    out.warnings.push(
                        "YouTube Music continuation token exceeded the safe cursor size; further pages were not requested".into(),
                    );
                }
                if next_music_continuation.as_ref().is_some_and(|next| {
                    seen_music_tokens.contains(&music_token_fingerprint(&next.token))
                }) {
                    next_music_continuation = None;
                    out.complete = false;
                    out.progress =
                        Some("Partial results: YouTube Music repeated a continuation token".into());
                    out.warnings.push(
                        "YouTube Music repeated a continuation token; stopped paging safely".into(),
                    );
                }
                if let Some(next) = next_music_continuation.as_ref() {
                    // Keep a bounded recent-token window to detect loops without
                    // imposing a low total-page ceiling on legitimate searches.
                    if seen_music_tokens.len() >= 32 {
                        seen_music_tokens.remove(0);
                    }
                    seen_music_tokens.push(music_token_fingerprint(&next.token));
                }
                if next_audio_offset.is_some()
                    || next_music_continuation.is_some()
                    || out.next_cursor.is_some()
                {
                    out.next_cursor = Some(encode_audio_page_cursor(&AudioPageCursor {
                        source_id: registered_id.into(),
                        query: q.into(),
                        kinds: request.kinds.clone(),
                        isrc: request.isrc.clone(),
                        uploaded: request.uploaded.clone(),
                        offset: next_audio_offset.unwrap_or(audio_page_offset),
                        remote_cursor: out.next_cursor.clone(),
                        music_continuation: next_music_continuation,
                        music_searched,
                        audio_search_done,
                        seen_music_tokens,
                        seen_music_ids,
                        complete: out.complete,
                        progress: out.progress.clone(),
                        warnings: out.warnings.clone(),
                    })?);
                }
            }
            "slskd" | "soulseek" => {
                let id = self.acquisition.start_slskd_search(q).await?;
                out.source_id = "soulseek".into();
                out.complete = false;
                out.progress = Some("searching".into());
                out.next_cursor = Some(encode_slskd_discovery_cursor(&SlskdDiscoveryCursor {
                    search_id: id,
                    offset: 0,
                    kinds: request.kinds.clone(),
                })?);
            }
            _ => return Err(format!("Unknown discovery source: {source_id}")),
        }
        let mut positions = std::collections::HashMap::<String, usize>::new();
        let mut unique: Vec<DiscoveryResult> = Vec::with_capacity(out.results.len());
        for item in out.results.drain(..) {
            if let Some(position) = positions.get(&item.id).copied() {
                if unique[position].data.get("candidate").is_none()
                    && item.data.get("candidate").is_some()
                {
                    unique[position] = item;
                }
            } else {
                positions.insert(item.id.clone(), unique.len());
                unique.push(item);
            }
        }
        out.results = unique;
        if source_id == "youtube" {
            let wants_video = kind_ok(&request, "video") || kind_ok(&request, "set");
            let wants_track = kind_ok(&request, "track");
            let prefer_video = wants_video && !wants_track;
            let prefer_track = wants_track && !wants_video;
            rank_youtube_results(&mut out.results, q, prefer_video, prefer_track);
        }
        if matches!(registered_id, "slskd" | "soulseek") {
            return Ok(out);
        }
        cap_discovery_page_for(
            out,
            buffered,
            registered_id,
            q,
            &request.kinds,
            request.isrc.as_deref(),
            request.uploaded.as_deref(),
            limit,
        )
    }
    pub async fn poll_slskd(&self, search_id: &str) -> Result<DiscoveryPage, String> {
        // Legacy poll callers only requested file/track rows. New typed
        // discovery cursors preserve their own requested kinds.
        self.poll_slskd_with_kinds(search_id, &["track".into()])
            .await
    }
    async fn poll_slskd_with_kinds(
        &self,
        cursor: &str,
        requested_kinds: &[String],
    ) -> Result<DiscoveryPage, String> {
        let decoded = decode_slskd_discovery_cursor(cursor);
        if cursor.starts_with("ssdk1:") && decoded.is_none() {
            return Err("Invalid Soulseek discovery cursor".into());
        }
        let (id, offset, kinds) = if let Some(state) = decoded {
            (state.search_id, state.offset, state.kinds)
        } else if let Some((id, offset)) = cursor.split_once('@') {
            (
                id.to_owned(),
                offset
                    .parse::<usize>()
                    .map_err(|_| "Invalid Soulseek result cursor")?,
                requested_kinds.to_vec(),
            )
        } else {
            (cursor.to_owned(), 0, requested_kinds.to_vec())
        };
        if offset > 10_000 {
            return Err("Soulseek result cursor is out of range".into());
        }
        let poll: SlskdSearchPoll = self.acquisition.poll_slskd_search(&id).await?;
        let page = slskd_page(poll, &id, offset, &kinds)?;
        for row in &page.results {
            if let Some(track) = &row.track {
                self.store.cache_track(track)?;
            }
        }
        Ok(page)
    }
    pub async fn enrich_source_track(&self, mut track: Track) -> Result<Track, String> {
        if !matches!(track.provider.as_str(), "youtube" | "soundcloud") {
            return Err("Source metadata enrichment supports YouTube and SoundCloud URLs".into());
        }
        let settings = self.store.settings().map_err(|e| e.to_string())?;
        let metadata = crate::youtube_music::inspect_url_with_runtime(
            &track.source_url,
            &settings.yt_dlp_path,
            &settings.js_runtime_path,
        )
        .await?;
        let source_metadata = serde_json::to_value(&metadata).map_err(|e| e.to_string())?;
        track.provenance["sourceMetadata"] = source_metadata.clone();
        if track.artist.is_empty() {
            track.artist = metadata.artist.clone().unwrap_or_default();
        }
        if track.title.is_empty() {
            track.title = metadata
                .song
                .clone()
                .unwrap_or_else(|| metadata.title.clone());
        }
        if track.album.is_none() {
            track.album = metadata.album.clone();
        }
        if track.duration_seconds.is_none() {
            track.duration_seconds = metadata.duration_seconds;
        }
        track.provenance["audioCandidate"] = json!({"id":metadata.id,"provider":track.provider,"url":metadata.url,"title":metadata.title,"uploader":metadata.channel,"durationSeconds":metadata.duration_seconds,"chapters":metadata.chapters,"formats":[],"permission":"unknown","confidence":"review","score":0.0,"reasons":["Source-page metadata is not a catalog identity"],"official":false,"sourceMetadata":source_metadata});
        Ok(track)
    }
    /// MCP-facing aggregate API; each source is isolated so a failing provider
    /// produces its own warning page while other configured sources complete.
    pub async fn async_shared_search(
        &self,
        request: DiscoveryRequest,
    ) -> (Vec<DiscoveryPage>, Vec<SourceOutcome>) {
        self.async_shared_search_with_deadline(request, SHARED_SEARCH_SOURCE_DEADLINE)
            .await
    }

    /// As `async_shared_search`, with each source bounded by `deadline`. A source
    /// that errors or stalls yields a page that is marked incomplete, so a failed
    /// source never reads as an empty-but-complete one.
    pub async fn async_shared_search_with_deadline(
        &self,
        request: DiscoveryRequest,
        deadline: std::time::Duration,
    ) -> (Vec<DiscoveryPage>, Vec<SourceOutcome>) {
        let remote = self.remote_service();
        let sources = if request.source_ids.is_empty() {
            source_registry_with_remote(&self.connections, remote.as_deref())
                .await
                .unwrap_or_default()
                .into_iter()
                .filter(|source| {
                    source.enabled
                        && source.id != "library"
                        && (request.kinds.is_empty()
                            || source.kinds.iter().any(|kind| request.kinds.contains(kind)))
                })
                .map(|source| source.id)
                .collect::<Vec<_>>()
        } else {
            request.source_ids.clone()
        };
        let request_ref = &request;
        let pages = futures_util::future::join_all(sources.iter().map(|source| async move {
            let (status, error) = match tokio::time::timeout(deadline, async {
                // The desktop chart search also uses search_tracks. Keep
                // these explicit providers out of default discovery.
                if matches!(source.as_str(), "beatport" | "traxsource")
                    && request_ref.kinds == ["track"]
                {
                    let tracks = crate::providers::provider(source)?
                        .search_tracks(&request_ref.query)
                        .await?;
                    return Ok(DiscoveryPage {
                        restarted: false,
                        source_id: source.clone(),
                        results: tracks
                            .into_iter()
                            .take(MAX_PAGE)
                            .map(|track| track_result(source, track))
                            .collect(),
                        next_cursor: None,
                        complete: true,
                        progress: None,
                        warnings: vec![],
                    });
                }
                self.search_source(request_ref.clone(), source).await
            })
            .await
            {
                Ok(Ok(page)) => return (page, SourceOutcome::Ok),
                Ok(Err(error)) => (SourceOutcome::Error, error),
                Err(_) => (
                    SourceOutcome::Timeout,
                    format!(
                        "{source} search timed out after {} seconds",
                        deadline.as_secs().max(1)
                    ),
                ),
            };
            (
                DiscoveryPage {
                    restarted: false,
                    source_id: source.clone(),
                    results: vec![],
                    next_cursor: None,
                    complete: false,
                    progress: Some("Partial results: this source failed".into()),
                    warnings: vec![error],
                },
                status,
            )
        }))
        .await;
        pages.into_iter().unzip()
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceOutcome {
    Ok,
    Timeout,
    Error,
}

/// Upper bound for one source inside the aggregate (MCP/CLI) search.
const SHARED_SEARCH_SOURCE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(60);

fn kind_ok(req: &DiscoveryRequest, k: &str) -> bool {
    req.kinds.is_empty() || req.kinds.iter().any(|x| x == k)
}
fn track_result(source: &str, t: Track) -> DiscoveryResult {
    let id = t.id.clone();
    DiscoveryResult {
        id,
        kind: "track".into(),
        source_id: source.into(),
        title: t.title.clone(),
        subtitle: Some(t.artist.clone()),
        url: Some(t.source_url.clone()),
        artwork_url: t.artwork_url.clone(),
        data: json!({"provenance":t.provenance,"providerId":t.provider_id}),
        track: Some(t),
    }
}

/// A song of the host's library as a guest's search returns it: what is shown, and the id it
/// is played by. Everything else stays with the host, whatever it may come to hold.
fn guest_library_result(source: &str, t: Track) -> DiscoveryResult {
    let cover = t
        .artwork_url
        .as_deref()
        .and_then(burrata_core::public_url::shareable_art);
    let shown = Track {
        artwork_url: cover.clone(),
        id: t.id,
        provider: t.provider,
        title: t.title,
        artist: t.artist,
        album: t.album,
        album_artist: t.album_artist,
        version: t.version,
        duration_seconds: t.duration_seconds,
        track_number: t.track_number,
        disc_number: t.disc_number,
        genre: t.genre,
        release_date: t.release_date,
        rank: t.rank,
        local_availability: "none".into(),
        provenance: json!({}),
        ..Default::default()
    };
    DiscoveryResult {
        url: None,
        artwork_url: cover,
        data: json!({}),
        ..track_result(source, shown)
    }
}

fn bandcamp_result(
    source: &str,
    item: crate::providers::bandcamp::SearchResult,
) -> DiscoveryResult {
    DiscoveryResult {
        id: item.id,
        kind: item.kind,
        source_id: source.into(),
        title: item.title,
        subtitle: item.subtitle,
        url: Some(item.url),
        artwork_url: item.artwork_url,
        track: item.track,
        data: item.data,
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SlskdDiscoveryCursor {
    search_id: String,
    offset: usize,
    #[serde(default)]
    kinds: Vec<String>,
}

fn encode_slskd_discovery_cursor(cursor: &SlskdDiscoveryCursor) -> Result<String, String> {
    let bytes = serde_json::to_vec(cursor).map_err(|error| error.to_string())?;
    Ok(format!(
        "ssdk1:{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
    ))
}

fn decode_slskd_discovery_cursor(value: &str) -> Option<SlskdDiscoveryCursor> {
    let encoded = value.strip_prefix("ssdk1:")?;
    if encoded.len() > 16 * 1024 {
        return None;
    }
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(encoded)
        .ok()?;
    let cursor: SlskdDiscoveryCursor = serde_json::from_slice(&bytes).ok()?;
    if cursor.search_id.is_empty() || cursor.offset > 10_000 || cursor.kinds.len() > 10 {
        return None;
    }
    Some(cursor)
}

pub fn soulseek_cancellation_id(cursor: &str) -> Result<String, String> {
    if cursor.starts_with("ssdk1:") {
        return decode_slskd_discovery_cursor(cursor)
            .map(|decoded| decoded.search_id)
            .ok_or_else(|| "Invalid Soulseek discovery cursor".into());
    }
    Ok(cursor.split('@').next().unwrap_or_default().to_owned())
}

#[derive(Default)]
struct SoulseekFolderGroup {
    peer: String,
    directory: String,
    files: usize,
    artist_names: std::collections::BTreeSet<String>,
}

fn soulseek_group_identity(kind: &str, peer: &str, value: &str) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(format!("{peer}\0{value}").as_bytes());
    let suffix = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("soulseek:{kind}:{suffix}")
}

fn soulseek_folder_groups(tracks: &[Track]) -> Vec<SoulseekFolderGroup> {
    let mut groups = std::collections::BTreeMap::<(String, String), SoulseekFolderGroup>::new();
    for track in tracks {
        let candidate = &track.provenance["audioCandidate"];
        let source = &candidate["source"];
        if source["kind"] != "soulseek" {
            continue;
        }
        let Some(peer) = source["username"]
            .as_str()
            .filter(|value| !value.is_empty())
        else {
            continue;
        };
        let Some(filename) = source["filename"]
            .as_str()
            .filter(|value| !value.is_empty())
        else {
            continue;
        };
        let Some((directory, _)) = filename.rsplit_once(['/', '\\']) else {
            continue;
        };
        if directory.is_empty() {
            continue;
        }
        let key = (peer.to_owned(), directory.to_owned());
        let group = groups.entry(key).or_insert_with(|| SoulseekFolderGroup {
            peer: peer.to_owned(),
            directory: directory.to_owned(),
            ..Default::default()
        });
        group.files += 1;
        if let Some(name) = candidate["sourceMetadata"]["filenameObservations"]["folderArtist"]
            .as_str()
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            group.artist_names.insert(name.to_owned());
        }
    }
    groups.into_values().collect()
}

fn slskd_group_results(groups: &[SoulseekFolderGroup], kinds: &[String]) -> Vec<DiscoveryResult> {
    let wants = |kind: &str| kinds.is_empty() || kinds.iter().any(|requested| requested == kind);
    let mut results = Vec::new();
    if wants("album") {
        for group in groups {
            let folder_name = group
                .directory
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(&group.directory);
            let inferred_artist = (group.artist_names.len() == 1)
                .then(|| group.artist_names.iter().next().cloned())
                .flatten();
            let identity = soulseek_group_identity("folder", &group.peer, &group.directory);
            results.push(DiscoveryResult {
                id: identity.clone(), kind: "album".into(), source_id: "soulseek".into(),
                title: folder_name.into(), subtitle: inferred_artist.clone(), url: None, artwork_url: None, track: None,
                data: json!({"soulseekGroup": {"kind":"peerFolder","identity":identity,
                    "peer":group.peer,"directory":group.directory,"folderName":folder_name,
                    "inferredArtist":inferred_artist,"artistEvidence":inferred_artist.as_ref().map(|_|"filenameObservations.folderArtist"),
                    "observedFileCount":group.files,"completeness":"unknown"}}),
            });
        }
    }
    if wants("artist") {
        let mut artists =
            std::collections::BTreeMap::<(String, String), Vec<&SoulseekFolderGroup>>::new();
        for group in groups {
            if group.artist_names.len() != 1 {
                continue;
            }
            let name = group.artist_names.iter().next().unwrap();
            artists
                .entry((group.peer.clone(), name.clone()))
                .or_default()
                .push(group);
        }
        for ((peer, name), mut folders) in artists {
            folders.sort_by(|left, right| left.directory.cmp(&right.directory));
            let folder_rows = folders.iter().map(|group| {
                json!({"identity":soulseek_group_identity("folder", &group.peer, &group.directory),
                    "peer":group.peer,"directory":group.directory,
                    "folderName":group.directory.rsplit(['/', '\\']).next().unwrap_or(&group.directory),
                    "inferredArtist":name,"observedFileCount":group.files,"completeness":"unknown"})
            }).collect::<Vec<_>>();
            let identity = soulseek_group_identity("artist", &peer, &name);
            results.push(DiscoveryResult {
                id: identity.clone(),
                kind: "artist".into(),
                source_id: "soulseek".into(),
                title: name.clone(),
                subtitle: Some("Inferred from peer filename metadata".into()),
                url: None,
                artwork_url: None,
                track: None,
                data: json!({"soulseekArtistGroup":{"kind":"peerArtist","identity":identity,
                    "peer":peer,"inferredName":name,"evidence":"filenameObservations.folderArtist",
                    "folderCount":folder_rows.len(),"folders":folder_rows,
                    "completeness":"unknown"}}),
            });
        }
    }
    results
}

fn slskd_page(
    p: SlskdSearchPoll,
    search_id: &str,
    offset: usize,
    kinds: &[String],
) -> Result<DiscoveryPage, String> {
    let groups = soulseek_folder_groups(&p.tracks);
    let wants_files = kinds.is_empty()
        || kinds
            .iter()
            .any(|kind| matches!(kind.as_str(), "track" | "file"));
    let mut all_results = slskd_group_results(&groups, kinds);
    if wants_files {
        all_results.extend(
            p.tracks
                .into_iter()
                .map(|track| track_result("soulseek", track)),
        );
    }
    let total = all_results.len();
    let results = all_results
        .into_iter()
        .skip(offset)
        .take(MAX_PAGE)
        .collect();
    let next_cursor = if !p.complete {
        Some(encode_slskd_discovery_cursor(&SlskdDiscoveryCursor {
            search_id: search_id.into(),
            offset: 0,
            kinds: kinds.to_vec(),
        })?)
    } else if offset.saturating_add(MAX_PAGE) < total {
        Some(encode_slskd_discovery_cursor(&SlskdDiscoveryCursor {
            search_id: search_id.into(),
            offset: offset + MAX_PAGE,
            kinds: kinds.to_vec(),
        })?)
    } else {
        None
    };
    Ok(DiscoveryPage {
        restarted: false,
        source_id: "soulseek".into(),
        results,
        next_cursor,
        complete: p.complete,
        progress: Some(format!("{} · {} results", p.state, total)),
        warnings: p.warnings,
    })
}

fn note_monochrome_search_coverage(page: &mut DiscoveryPage, raw_count: usize, limit: usize) {
    page.warnings.push(
        "Showing a limited set of Monochrome matches. Refine your search to narrow the results."
            .into(),
    );
    if raw_count >= limit {
        page.complete = false;
        page.progress = Some(
            "Showing a limited set of matches. Refine your search to narrow the results.".into(),
        );
    }
}

fn filter_monochrome_track_results(
    query: &str,
    tracks: &mut Vec<(Track, crate::models::Candidate)>,
) {
    use crate::matching::normalize;

    let query = normalize(query);
    let terms = query.split_whitespace().collect::<Vec<_>>();
    if terms.len() < 2 {
        return;
    }
    // Keep the provider's fuzzy matches unless a row already covers the
    // query. Only prune rows with no shared title, artist, or album terms.
    let has_full_match = tracks.iter().any(|(track, _)| {
        let title = normalize(&track.title);
        let artist = normalize(&track.artist);
        terms.iter().all(|term| {
            title.split_whitespace().any(|word| word == *term)
                || artist.split_whitespace().any(|word| word == *term)
        })
    });
    if has_full_match {
        tracks.retain(|(track, _)| {
            [
                Some(track.title.as_str()),
                Some(track.artist.as_str()),
                track.album.as_deref(),
                track.album_artist.as_deref(),
            ]
            .into_iter()
            .flatten()
            .any(|field| {
                normalize(field)
                    .split_whitespace()
                    .any(|word| terms.contains(&word))
            })
        });
    }
}

fn youtube_music_search_pages(cursor: Option<&str>) -> Result<[u32; 3], String> {
    let Some(cursor) = cursor else {
        return Ok([1; 3]);
    };
    let invalid = || "Invalid YouTube Music search cursor".to_owned();
    let values = cursor.strip_prefix("ytm1:").ok_or_else(invalid)?;
    parse_kind_pages(values).ok_or_else(invalid)
}

fn parse_kind_pages(values: &str) -> Option<[u32; 3]> {
    let mut values = values.split(',');
    let mut pages = [0; 3];
    for page in &mut pages {
        *page = values.next()?.parse::<u32>().ok().filter(|n| *n <= 200)?;
    }
    values.next().is_none().then_some(pages)
}

fn advance_search_page(page: u32, more: bool) -> u32 {
    if more && page < 200 {
        page + 1
    } else {
        0
    }
}

/// Convenient entry points for Tauri command registration.
pub async fn search_source(
    service: &DiscoveryService,
    query: String,
    source_ids: Vec<String>,
    kinds: Vec<String>,
    cursor: Option<String>,
    limit: Option<usize>,
    isrc: Option<String>,
    search_id: Option<String>,
    exact_video_url: bool,
    uploaded: Option<String>,
) -> Result<DiscoveryPage, String> {
    let uploaded = crate::youtube_upload_date::validate_window(uploaded.as_deref())?;
    if let Some(id) = search_id {
        return service.poll_slskd(&id).await;
    }
    let source = source_ids.first().cloned().ok_or("Select a source")?;
    service
        .search_source(
            DiscoveryRequest {
                query,
                source_ids,
                kinds,
                cursor,
                limit,
                isrc,
                exact_video_url,
                uploaded,
            },
            &source,
        )
        .await
}
pub async fn poll_search_source(
    service: &DiscoveryService,
    search_id: &str,
    _source_id: &str,
) -> Result<DiscoveryPage, String> {
    service.poll_slskd(search_id).await
}
pub async fn inspect_youtube_source(
    url: &str,
    yt_dlp_path: &str,
) -> Result<crate::youtube_music::YouTubeSourceMetadata, String> {
    crate::youtube_music::inspect_url(url, yt_dlp_path).await
}
pub async fn enrich_search_result(
    service: &DiscoveryService,
    track: Track,
) -> Result<Track, String> {
    service.enrich_source_track(track).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_youtube_search_does_not_replace_grouped_or_paginated_discovery() {
        let request = DiscoveryRequest {
            query: "https://youtu.be/UT4KozFa7KY".into(),
            source_ids: vec!["youtube".into()],
            kinds: vec!["video".into(), "set".into()],
            cursor: None,
            limit: Some(30),
            isrc: None,
            exact_video_url: true,
            uploaded: None,
        };
        assert!(is_single_youtube_video_search(&request, "youtube"));
        assert!(!is_single_youtube_video_search(&request, "soundcloud"));
        for changed in [
            DiscoveryRequest {
                exact_video_url: false,
                ..request.clone()
            },
            DiscoveryRequest {
                kinds: vec!["set".into()],
                ..request.clone()
            },
            DiscoveryRequest {
                cursor: Some("2".into()),
                ..request.clone()
            },
            DiscoveryRequest {
                source_ids: vec!["youtube".into(), "soundcloud".into()],
                ..request.clone()
            },
            DiscoveryRequest {
                kinds: vec!["video".into(), "track".into()],
                ..request.clone()
            },
            DiscoveryRequest {
                kinds: vec![],
                ..request
            },
        ] {
            assert!(!is_single_youtube_video_search(&changed, "youtube"));
        }
    }

    #[test]
    fn monochrome_search_reports_unknown_coverage_without_fabricating_a_cursor() {
        let mut short = DiscoveryPage {
            restarted: false,
            source_id: "monochrome".into(),
            results: vec![],
            next_cursor: None,
            complete: true,
            progress: None,
            warnings: vec![],
        };
        note_monochrome_search_coverage(&mut short, 8, 30);
        assert!(short.complete);
        assert!(short.next_cursor.is_none());
        assert!(short.progress.is_none());
        assert!(short
            .warnings
            .iter()
            .any(|warning| warning.contains("limited set of Monochrome matches")));

        let mut full = DiscoveryPage {
            restarted: false,
            source_id: "monochrome".into(),
            results: vec![],
            next_cursor: None,
            complete: true,
            progress: None,
            warnings: vec![],
        };
        note_monochrome_search_coverage(&mut full, 30, 30);
        assert!(!full.complete);
        assert!(full.next_cursor.is_none());
        assert!(full
            .progress
            .as_deref()
            .is_some_and(|progress| progress.contains("limited set of matches")));
    }

    #[tokio::test]
    async fn overloaded_musicbrainz_preserves_other_kinds_and_retries_failed_album_page() {
        use axum::{extract::Query, http::StatusCode, routing::get, Json, Router};
        use std::sync::atomic::{AtomicBool, Ordering};
        type Params = Query<std::collections::HashMap<String, String>>;
        let first = Arc::new(AtomicBool::new(true));
        let app = Router::new()
            .route(
                "/ws/2/artist",
                get(|q: Params| async move {
                    let id = format!(
                        "11111111-1111-4111-8111-{:012}",
                        q["offset"].parse::<u32>().unwrap()
                    );
                    Json(json!({"count":2,"artists":[{"id":id,"name":"Fixture"}]}))
                }),
            )
            .route(
                "/ws/2/release-group",
                get(move |q: Params| {
                    let fail = first.swap(false, Ordering::SeqCst);
                    async move {
                        if fail {
                            return Err(StatusCode::SERVICE_UNAVAILABLE);
                        }
                        let id = format!(
                            "22222222-2222-4222-8222-{:012}",
                            q["offset"].parse::<u32>().unwrap()
                        );
                        Ok(Json(
                            json!({"count":2,"release-groups":[{"id":id,"title":"Album"}]}),
                        ))
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let store =
            Arc::new(crate::test_support::open_store(std::path::Path::new(":memory:")).unwrap());
        let connections = Arc::new(ConnectionManager::new(store.clone()));
        let acquisition = Arc::new(
            crate::acquisition::AcquisitionManager::new_for_playback_test(
                store.clone(),
                connections.clone(),
            ),
        );
        let mut artists = ArtistService::new(store.clone()).unwrap();
        artists.use_artist_fixture_endpoints(&origin);
        let service = DiscoveryService::new(Arc::new(artists), acquisition, store, connections);
        let mut request = DiscoveryRequest {
            query: "Fixture".into(),
            source_ids: vec!["musicbrainz".into()],
            kinds: vec!["artist".into(), "album".into()],
            cursor: None,
            limit: Some(1),
            isrc: None,
            exact_video_url: false,
            uploaded: None,
        };
        let page = service
            .search_source(request.clone(), "musicbrainz")
            .await
            .unwrap();
        assert_eq!(page.results.len(), 1);
        assert_eq!(page.results[0].title, "Fixture");
        assert!(!page.complete);
        assert_eq!(page.warnings.len(), 1);
        request.cursor = page.next_cursor;
        // With a one-row limit the recovered album is buffered behind artist two.
        let mut ids = vec![page.results[0].id.clone()];
        for _ in 0..3 {
            assert!(request.cursor.is_some());
            let page = service
                .search_source(request.clone(), "musicbrainz")
                .await
                .unwrap();
            ids.extend(page.results.into_iter().map(|r| r.id));
            request.cursor = page.next_cursor;
        }
        assert!(request.cursor.is_none());
        assert_eq!(
            ids,
            [
                "musicbrainz:11111111-1111-4111-8111-000000000000",
                "musicbrainz:11111111-1111-4111-8111-000000000001",
                "musicbrainz:22222222-2222-4222-8222-000000000000",
                "musicbrainz:22222222-2222-4222-8222-000000000001",
            ]
        );
        server.abort();
    }

    #[tokio::test]
    async fn shared_search_marks_failed_and_stalled_sources_incomplete() {
        use axum::{routing::get, Router};
        async fn stall() -> axum::Json<serde_json::Value> {
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            axum::Json(json!({"items": []}))
        }
        let app = Router::new().route("/search/tracks", get(stall));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let store =
            Arc::new(crate::test_support::open_store(std::path::Path::new(":memory:")).unwrap());
        let connections = Arc::new(ConnectionManager::new(store.clone()));
        let acquisition = Arc::new(
            crate::acquisition::AcquisitionManager::new_for_playback_test(
                store.clone(),
                connections.clone(),
            ),
        );
        let service = DiscoveryService::new(
            Arc::new(ArtistService::new(store.clone()).unwrap()),
            acquisition,
            store.clone(),
            connections,
        );
        *service.monochrome_test_base.write().unwrap() = Some(base);
        let started = std::time::Instant::now();
        let (pages, outcomes) = service
            .async_shared_search_with_deadline(
                DiscoveryRequest {
                    query: "Fixture Song".into(),
                    source_ids: vec!["monochrome".into(), "not-a-source".into()],
                    kinds: vec!["track".into()],
                    cursor: None,
                    limit: Some(10),
                    isrc: None,
                    exact_video_url: false,
                    uploaded: None,
                },
                std::time::Duration::from_millis(300),
            )
            .await;
        server.abort();
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        assert_eq!(pages.len(), 2);
        for page in &pages {
            assert!(
                !page.complete,
                "{}: failed source must be incomplete",
                page.source_id
            );
            assert!(page.results.is_empty());
            assert_eq!(page.warnings.len(), 1);
        }
        assert_eq!(outcomes, [SourceOutcome::Timeout, SourceOutcome::Error]);
    }

    #[tokio::test]
    async fn monochrome_search_caches_result_until_favorite_promotes_it() {
        use axum::{extract::Query, routing::get, Json, Router};
        use std::collections::HashMap;

        async fn search(Query(query): Query<HashMap<String, String>>) -> Json<Value> {
            assert_eq!(query.get("q").map(String::as_str), Some("Fixture Song"));
            Json(json!({"tracks":[
                {"trackId":"12345678901234567", "title":"Fixture Song",
                 "artistNames":["Fixture Artist"], "duration":180000, "playable":true},
                {"trackId":"12345678901234568", "title":"Animals",
                 "artistNames":["Maroon 5"], "duration":180000, "playable":true},
                {"trackId":"12345678901234569", "title":"Fixture Song (Live)",
                 "artistNames":["Another Artist"], "duration":200000, "playable":true}
            ]}))
        }

        let app = Router::new().route("/search/tracks", get(search));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let store =
            Arc::new(crate::test_support::open_store(std::path::Path::new(":memory:")).unwrap());
        let connections = Arc::new(ConnectionManager::new(store.clone()));
        let acquisition = Arc::new(
            crate::acquisition::AcquisitionManager::new_for_playback_test(
                store.clone(),
                connections.clone(),
            ),
        );
        let service = DiscoveryService::new(
            Arc::new(ArtistService::new(store.clone()).unwrap()),
            acquisition,
            store.clone(),
            connections,
        );
        *service.monochrome_test_base.write().unwrap() = Some(base);

        let page = service
            .search_source(
                DiscoveryRequest {
                    query: "Fixture Song".into(),
                    source_ids: vec!["monochrome".into()],
                    kinds: vec!["track".into()],
                    cursor: None,
                    limit: Some(10),
                    isrc: None,
                    exact_video_url: false,
                    uploaded: None,
                },
                "monochrome",
            )
            .await
            .unwrap();
        server.abort();

        assert_eq!(
            page.results
                .iter()
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>(),
            [
                "monochrome:12345678901234567",
                "monochrome:12345678901234569"
            ]
        );
        assert!(store
            .get_track("monochrome:12345678901234568")
            .unwrap()
            .is_none());
        let result = page
            .results
            .iter()
            .find(|result| result.id == "monochrome:12345678901234567")
            .and_then(|result| result.track.clone())
            .expect("Monochrome result should include a track");
        assert!(store.get_track(&result.id).unwrap().is_some());
        assert!(store.list_tracks("library", None).unwrap().is_empty());
        assert_eq!(
            store
                .list_tracks_page("library", None, 10, 0, None, None, None, None, None, None, None,)
                .unwrap()
                .1,
            0
        );
        assert_eq!(
            store
                .search_library_tracks(&["Fixture".into()], 10, 0)
                .unwrap()
                .1,
            0
        );

        store.set_favorite(&result, true).unwrap();
        assert_eq!(store.list_tracks("library", None).unwrap()[0].id, result.id);
        assert_eq!(
            store
                .search_library_tracks(&["Fixture".into()], 10, 0)
                .unwrap()
                .1,
            1
        );
    }

    use crate::provider_transport::ProviderTransport;
    use serde_json::json;
    use std::sync::Arc;

    struct CatalogTransportFixture {
        active_provider: Option<&'static str>,
        youtube_searches: std::sync::atomic::AtomicUsize,
    }

    #[async_trait::async_trait]
    impl ProviderTransport for CatalogTransportFixture {
        fn provider_operations_supported(&self) -> bool {
            self.active_provider.is_some()
        }

        fn provider_operations_supported_for(&self, provider: &str) -> bool {
            self.active_provider == Some(provider)
        }

        async fn provider_operation(
            &self,
            provider: &str,
            operation: &str,
            args: Value,
        ) -> Result<Value, String> {
            assert_eq!(self.active_provider, Some(provider));
            match (provider, operation) {
                ("spotify", "status") => Ok(json!({})),
                ("youtube", "search") => {
                    self.youtube_searches
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let kind = args["kind"].as_str().unwrap();
                    let (id, url) = match kind {
                        "channel" => (
                            "UC8TZwtZ17WKFJSmwTZQpBTA",
                            "https://www.youtube.com/channel/UC8TZwtZ17WKFJSmwTZQpBTA",
                        ),
                        "playlist" => (
                            "PLfixture",
                            "https://www.youtube.com/playlist?list=PLfixture",
                        ),
                        _ => panic!("unexpected catalog kind"),
                    };
                    Ok(
                        json!({"items":[{"id":id,"kind":kind,"url":url,"title":"Fixture"}],"nextCursor":null}),
                    )
                }
                _ => panic!("unexpected provider operation"),
            }
        }

        async fn provider_operation_cancellable(
            &self,
            provider: &str,
            operation: &str,
            args: Value,
            _cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
        ) -> Result<Value, String> {
            self.provider_operation(provider, operation, args).await
        }
    }

    #[tokio::test]
    async fn youtube_playlist_and_channel_kinds_are_always_offered_and_use_the_session_only_when_ready(
    ) {
        let _guard = crate::youtube_public_catalog::TEST_GUARD.lock().await;
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (fixture_url, fixture_task) =
            crate::youtube_public_catalog::tests::serve_fixture(seen.clone()).await;
        *crate::youtube_public_catalog::TEST_ENDPOINT.lock().unwrap() = Some(fixture_url);
        for active_provider in [None, Some("spotify"), Some("youtube")] {
            let store = Arc::new(
                crate::test_support::open_store(std::path::Path::new(":memory:")).unwrap(),
            );
            let connections = Arc::new(ConnectionManager::new(store.clone()));
            let acquisition = Arc::new(
                crate::acquisition::AcquisitionManager::new_for_playback_test(
                    store.clone(),
                    connections.clone(),
                ),
            );
            let service = DiscoveryService::new(
                Arc::new(ArtistService::new(store.clone()).unwrap()),
                acquisition,
                store.clone(),
                connections.clone(),
            );
            let transport = Arc::new(CatalogTransportFixture {
                active_provider,
                youtube_searches: Default::default(),
            });
            let remote = Arc::new(crate::remote_playlists::RemotePlaylistService::new(
                store,
                transport.clone(),
            ));
            let sources = source_registry_with_remote(&connections, Some(&remote))
                .await
                .unwrap();
            let youtube = sources
                .iter()
                .find(|source| source.id == "youtube")
                .unwrap();
            assert!(
                youtube.enabled
                    && youtube.kinds.contains(&"track".into())
                    && youtube.kinds.contains(&"video".into())
            );
            let youtube_ready = active_provider == Some("youtube");
            // Offered on every host, signed in or not.
            assert!(youtube.kinds.contains(&"playlist".into()));
            assert!(youtube.kinds.contains(&"channel".into()));
            service.set_remote_service(remote);

            for kind in ["channel", "playlist"] {
                let page = service
                    .search_source(
                        serde_json::from_value(json!({
                            "query": "Fixture",
                            "sourceIds": ["youtube"],
                            "kinds": [kind],
                            "limit": 25
                        }))
                        .unwrap(),
                        "youtube",
                    )
                    .await;
                if youtube_ready {
                    let page = page.unwrap();
                    assert_eq!(page.results.len(), 1);
                    assert_eq!(page.results[0].kind, kind);
                } else {
                    // No session: the anonymous public search answers (fixture: 2 playlists, 1 channel).
                    let page = page.unwrap();
                    assert_eq!(page.results.len(), if kind == "playlist" { 2 } else { 1 });
                    assert!(page.results.iter().all(|row| row.kind == kind));
                }
            }
            // A guest asking the same thing gets the public answer, even with the host signed in.
            for kind in ["channel", "playlist"] {
                let request = serde_json::from_value(json!({
                    "query": "Fixture",
                    "sourceIds": ["youtube"],
                    "kinds": [kind],
                    "limit": 25
                }))
                .unwrap();
                let page = burrata_store::storage::GUEST_CALLER
                    .scope(
                        burrata_store::storage::GuestSearchScope::default(),
                        service.search_source(request, "youtube"),
                    )
                    .await
                    .unwrap();
                assert_eq!(page.results.len(), if kind == "playlist" { 2 } else { 1 });
            }
            assert_eq!(
                transport
                    .youtube_searches
                    .load(std::sync::atomic::Ordering::Relaxed),
                if youtube_ready { 2 } else { 0 },
                "the guest's searches never reached the host's session"
            );
        }
        *crate::youtube_public_catalog::TEST_ENDPOINT.lock().unwrap() = None;
        fixture_task.abort();
        assert!(seen
            .lock()
            .unwrap()
            .iter()
            .all(|(_, credentialed)| !credentialed));
    }

    struct FailingYoutubeCatalogTransport;

    #[async_trait::async_trait]
    impl ProviderTransport for FailingYoutubeCatalogTransport {
        fn provider_operations_supported(&self) -> bool {
            true
        }

        async fn provider_operation(
            &self,
            _provider: &str,
            _operation: &str,
            _args: Value,
        ) -> Result<Value, String> {
            Err("browser transport unavailable".into())
        }

        async fn provider_operation_cancellable(
            &self,
            provider: &str,
            operation: &str,
            args: Value,
            _cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
        ) -> Result<Value, String> {
            self.provider_operation(provider, operation, args).await
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn youtube_catalog_failure_preserves_native_results_for_mixed_kind_search() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let yt_dlp = temp.path().join("yt-dlp-fixture");
        crate::test_script::write(
            &yt_dlp,
            "#!/bin/sh\nprintf '%s\\n' '{\"entries\":[{\"id\":\"fixture1234\",\"title\":\"Artist - Fixture Song\",\"artist\":\"Artist\",\"track\":\"Fixture Song\",\"duration\":180,\"webpage_url\":\"https://www.youtube.com/watch?v=fixture1234\"}]}'\n",
        )
        .unwrap();
        let mut permissions = std::fs::metadata(&yt_dlp).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&yt_dlp, permissions).unwrap();

        let store =
            Arc::new(crate::test_support::open_store(std::path::Path::new(":memory:")).unwrap());
        let mut settings = store.settings().unwrap();
        settings.yt_dlp_path = yt_dlp.to_string_lossy().into_owned();
        store.save_settings(&settings).unwrap();
        let connections = Arc::new(ConnectionManager::new(store.clone()));
        let acquisition = Arc::new(
            crate::acquisition::AcquisitionManager::new_for_playback_test(
                store.clone(),
                connections.clone(),
            ),
        );
        let service = DiscoveryService::new(
            Arc::new(ArtistService::new(store.clone()).unwrap()),
            acquisition,
            store.clone(),
            connections,
        );
        service.set_remote_service(Arc::new(
            crate::remote_playlists::RemotePlaylistService::new(
                store,
                Arc::new(FailingYoutubeCatalogTransport),
            ),
        ));

        let spotify: DiscoveryRequest = serde_json::from_value(serde_json::json!({
            "query": "Fixture Song", "sourceIds": ["spotify"], "kinds": ["track"]
        }))
        .unwrap();
        assert_eq!(
            service.search_source(spotify, "spotify").await.unwrap_err(),
            super::SPOTIFY_NOT_CONNECTED
        );

        let page = service
            .search_source(
                DiscoveryRequest {
                    query: "Fixture Song".into(),
                    source_ids: vec!["youtube".into()],
                    kinds: vec![
                        "track".into(),
                        "video".into(),
                        "set".into(),
                        "playlist".into(),
                        "channel".into(),
                    ],
                    cursor: None,
                    limit: Some(25),
                    isrc: None,
                    exact_video_url: false,
                    uploaded: None,
                },
                "youtube",
            )
            .await
            .unwrap();

        assert!(page
            .results
            .iter()
            .any(|row| row.id == "youtube:fixture1234"));
        assert!(page
            .warnings
            .iter()
            .any(|warning| warning.contains("continuing with available results")));
        assert!(!page.complete);
        assert!(page
            .progress
            .as_deref()
            .is_some_and(|progress| progress.contains("Partial results")));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn youtube_catalog_only_failure_remains_an_error() {
        let store =
            Arc::new(crate::test_support::open_store(std::path::Path::new(":memory:")).unwrap());
        let connections = Arc::new(ConnectionManager::new(store.clone()));
        let acquisition = Arc::new(
            crate::acquisition::AcquisitionManager::new_for_playback_test(
                store.clone(),
                connections.clone(),
            ),
        );
        let service = DiscoveryService::new(
            Arc::new(ArtistService::new(store.clone()).unwrap()),
            acquisition,
            store.clone(),
            connections,
        );
        service.set_remote_service(Arc::new(
            crate::remote_playlists::RemotePlaylistService::new(
                store,
                Arc::new(FailingYoutubeCatalogTransport),
            ),
        ));

        let error = service
            .search_source(
                DiscoveryRequest {
                    query: "playlist title".into(),
                    source_ids: vec!["youtube".into()],
                    kinds: vec!["playlist".into(), "channel".into()],
                    cursor: None,
                    limit: Some(25),
                    isrc: None,
                    exact_video_url: false,
                    uploaded: None,
                },
                "youtube",
            )
            .await
            .unwrap_err();
        assert!(error.contains("browser transport unavailable"));
    }

    #[test]
    fn partial_catalog_status_survives_buffered_page_drain_and_legacy_cursors() {
        let rows = ["one", "two", "three"]
            .into_iter()
            .map(|id| DiscoveryResult {
                id: id.into(),
                kind: "video".into(),
                source_id: "youtube".into(),
                title: id.into(),
                subtitle: None,
                url: None,
                artwork_url: None,
                track: None,
                data: Value::Null,
            })
            .collect();
        let first = cap_discovery_page(
            DiscoveryPage {
                restarted: false,
                source_id: "youtube".into(),
                results: rows,
                next_cursor: None,
                complete: false,
                progress: Some(
                    "Partial results: YouTube playlist/channel search unavailable".into(),
                ),
                warnings: vec![
                    "YouTube playlist/channel search was unavailable; continuing with available results".into(),
                ],
            },
            Vec::new(),
            "youtube",
            "query",
            &["video".into(), "playlist".into()],
            None,
            1,
        )
        .unwrap();
        assert_eq!(first.results.len(), 1);
        assert!(!first.complete);
        let cursor = decode_discovery_cursor(
            first.next_cursor.as_deref().unwrap(),
            "youtube",
            "query",
            &["video".into(), "playlist".into()],
            None,
        )
        .unwrap();

        // This is the buffered-only fast path in search_source: no provider
        // request is made while the remaining page is drained.
        let next = cap_discovery_page(
            DiscoveryPage {
                restarted: false,
                source_id: "youtube".into(),
                results: Vec::new(),
                next_cursor: cursor.provider_cursor,
                complete: cursor.complete,
                progress: cursor.progress,
                warnings: cursor.warnings,
            },
            cursor.buffered,
            "youtube",
            "query",
            &["video".into(), "playlist".into()],
            None,
            1,
        )
        .unwrap();
        assert_eq!(next.results.len(), 1);
        assert!(!next.complete);
        assert!(next.progress.unwrap().contains("Partial results"));
        assert!(next
            .warnings
            .iter()
            .any(|warning| warning.contains("continuing with available results")));

        // Cursors emitted before partial metadata existed remain complete.
        let legacy = json!({
            "sourceId":"youtube", "query":"query", "kinds":["video"],
            "providerCursor":null, "buffered":[]
        });
        let encoded = sealed_cursor::seal("dsb1:", &serde_json::to_vec(&legacy).unwrap());
        let decoded =
            decode_discovery_cursor(&encoded, "youtube", "query", &["video".into()], None).unwrap();
        assert!(decoded.complete);
        assert!(decoded.progress.is_none());
        assert!(decoded.warnings.is_empty());

        let buffered_cursor = DiscoveryBufferCursor {
            source_id: "youtube".into(),
            query: "query".into(),
            kinds: vec!["video".into()],
            isrc: None,
            uploaded: None,
            provider_cursor: Some("provider-page-2".into()),
            buffered: (0..20)
                .map(|index| DiscoveryResult {
                    id: format!("video-{index}"),
                    kind: "video".into(),
                    source_id: "youtube".into(),
                    title: format!("Buffered result {index}"),
                    subtitle: None,
                    url: None,
                    artwork_url: None,
                    track: None,
                    data: Value::Null,
                })
                .collect(),
            complete: true,
            progress: None,
            warnings: vec![],
        };
        let encoded_buffer = encode_discovery_cursor(&buffered_cursor).unwrap();
        assert!(encoded_buffer.len() > 100);
        let decoded_buffer =
            decode_discovery_cursor(&encoded_buffer, "youtube", "query", &["video".into()], None)
                .unwrap();
        assert_eq!(decoded_buffer.buffered.len(), 20);
        assert!(encoded_buffer.len() <= MAX_DISCOVERY_CURSOR_LENGTH);
    }

    #[test]
    fn a_buffered_cursor_is_bound_to_its_upload_window() {
        let page = |id: &str| DiscoveryPage {
            restarted: false,
            source_id: "youtube".into(),
            results: ["one", "two"]
                .iter()
                .map(|n| DiscoveryResult {
                    id: format!("{id}{n}"),
                    kind: "track".into(),
                    source_id: "youtube".into(),
                    title: (*n).into(),
                    subtitle: None,
                    url: None,
                    artwork_url: None,
                    track: None,
                    data: Value::Null,
                })
                .collect(),
            next_cursor: None,
            complete: true,
            progress: None,
            warnings: vec![],
        };
        let kinds = vec!["track".into()];
        let unfiltered =
            cap_discovery_page_for(page("a"), vec![], "youtube", "q", &kinds, None, None, 1)
                .unwrap();
        let cursor = unfiltered.next_cursor.unwrap();
        // Reusing an unfiltered buffer under an upload window is refused, so old rows cannot slip in.
        assert!(
            decode_discovery_cursor_for(&cursor, "youtube", "q", &kinds, None, Some("hour"))
                .is_err()
        );
        assert!(decode_discovery_cursor_for(&cursor, "youtube", "q", &kinds, None, None).is_ok());
        let windowed = cap_discovery_page_for(
            page("b"),
            vec![],
            "youtube",
            "q",
            &kinds,
            None,
            Some("week"),
            1,
        )
        .unwrap();
        let cursor = windowed.next_cursor.unwrap();
        assert!(decode_discovery_cursor_for(&cursor, "youtube", "q", &kinds, None, None).is_err());
        assert!(
            decode_discovery_cursor_for(&cursor, "youtube", "q", &kinds, None, Some("week"))
                .is_ok()
        );
    }

    #[test]
    fn buffered_discovery_cursor_binds_isrc_and_keeps_legacy_none_compatible() {
        let page = DiscoveryPage {
            restarted: false,
            source_id: "youtube".into(),
            results: vec![
                DiscoveryResult {
                    id: "one".into(),
                    kind: "track".into(),
                    source_id: "youtube".into(),
                    title: "One".into(),
                    subtitle: None,
                    url: None,
                    artwork_url: None,
                    track: None,
                    data: Value::Null,
                },
                DiscoveryResult {
                    id: "two".into(),
                    kind: "track".into(),
                    source_id: "youtube".into(),
                    title: "Two".into(),
                    subtitle: None,
                    url: None,
                    artwork_url: None,
                    track: None,
                    data: Value::Null,
                },
            ],
            next_cursor: None,
            complete: true,
            progress: None,
            warnings: vec![],
        };
        let kinds = vec!["track".into()];
        let buffered = cap_discovery_page(
            page,
            vec![],
            "youtube",
            "same query",
            &kinds,
            Some("GRABC1234567"),
            1,
        )
        .unwrap();
        let encoded = buffered.next_cursor.unwrap();
        assert!(decode_discovery_cursor(
            &encoded,
            "youtube",
            "same query",
            &kinds,
            Some("GRABC1234567"),
        )
        .is_ok());
        assert!(decode_discovery_cursor(&encoded, "youtube", "same query", &kinds, None,).is_err());
        assert!(decode_discovery_cursor(
            &encoded,
            "youtube",
            "same query",
            &kinds,
            Some("DIFFERENT"),
        )
        .is_err());

        let legacy_none = json!({
            "sourceId":"youtube", "query":"same query", "kinds":["track"],
            "providerCursor":null, "buffered":[]
        });
        let legacy_encoded = format!(
            "dsb1:{}",
            base64::engine::general_purpose::URL_SAFE_NO_PAD
                .encode(serde_json::to_vec(&legacy_none).unwrap())
        );
        assert!(
            decode_discovery_cursor(&legacy_encoded, "youtube", "same query", &kinds, None,)
                .is_ok()
        );
    }

    fn yt_row(kind: &str, title: &str, artist: &str, id: &str) -> DiscoveryResult {
        DiscoveryResult {
            id: id.into(),
            kind: kind.into(),
            source_id: "youtube".into(),
            title: title.into(),
            subtitle: Some(artist.into()),
            url: None,
            artwork_url: None,
            track: Some(Track {
                title: title.into(),
                artist: artist.into(),
                ..Track::default()
            }),
            data: Value::Null,
        }
    }
    #[test]
    fn youtube_video_intent_ranks_matching_video_ahead_of_music_suggestions() {
        let mut rows = vec![
            yt_row("track", "Salsa Na Ma", "Camilo Azuquita", "music"),
            yt_row("video", "Gia Fu Salsa Dance", "Gia Fu", "video"),
        ];
        rank_youtube_results(&mut rows, "Gia Fu salsa", true, false);
        assert_eq!(rows[0].id, "video");
    }
    #[test]
    fn youtube_track_intent_ranks_native_song_search_by_artist_and_title() {
        let mut rows = vec![
            yt_row("track", "Salsa Na Ma", "Camilo Azuquita", "unrelated"),
            yt_row("track", "Mary", "Big Thief", "mary"),
        ];
        rank_youtube_results(&mut rows, "Mary Big Thief", false, true);
        assert_eq!(rows[0].id, "mary");
    }

    #[test]
    fn bandcamp_discovery_promotes_exact_artist_title_and_preserves_other_order() {
        let raw = json!({"auto":{"results":[
            {"type":"t","id":1,"name":"Gentleman (Remix)","band_name":"Sonic Funk Foundry",
             "item_url_path":"https://sonicfunkfoundry.bandcamp.com/track/gentleman-remix"},
            {"type":"a","id":2,"name":"Gentleman","band_name":"Fela Kuti",
             "item_url_path":"https://felakuti.bandcamp.com/album/gentleman"},
            {"type":"t","id":3,"name":"Gentleman","band_name":"Fela Kuti",
             "item_url_path":"https://felakuti.bandcamp.com/track/gentleman"},
            {"type":"t","id":4,"name":"Gentleman","band_name":"Fela Kuti",
             "item_url_path":"https://label.bandcamp.com/track/gentleman"},
            {"type":"t","id":5,"name":"Gentleman","band_name":"Another Artist",
             "item_url_path":"https://anotherartist.bandcamp.com/track/gentleman"}
        ]}});
        for (query, expected) in [
            ("Fela Kuti — Gentleman", [3, 4, 1, 2, 5]),
            ("GENTLEMAN Fela Kuti", [3, 4, 1, 2, 5]),
            ("Gentleman", [1, 2, 3, 4, 5]),
            ("Fela Kuti Gentleman Live", [1, 2, 3, 4, 5]),
        ] {
            let mut rows = crate::providers::bandcamp::parse_results(&raw, &[]);
            rank_bandcamp_results(&mut rows, query);
            let ids = rows
                .iter()
                .map(|row| row.id.rsplit(':').next().unwrap().parse::<u64>().unwrap())
                .collect::<Vec<_>>();
            assert_eq!(ids, expected, "{query}");
        }
    }

    #[test]
    fn registry_contains_searchable_catalogs_and_library_only() {
        let store =
            Arc::new(crate::test_support::open_store(std::path::Path::new(":memory:")).unwrap());
        store
            .set_json_preference("connections_session_only", &json!(["discogs"]))
            .unwrap();
        let connections = ConnectionManager::new(store);
        let registry = source_registry(&connections).unwrap();
        assert_eq!(
            registry
                .iter()
                .map(|source| source.id.as_str())
                .collect::<Vec<_>>(),
            vec![
                "library",
                "musicbrainz",
                "youtube-music",
                "deezer",
                "itunes",
                "discogs",
                "youtube",
                "soundcloud",
                "bandcamp",
                "monochrome",
                "soulseek"
            ]
        );
        for id in ["deezer", "itunes"] {
            let catalog = registry.iter().find(|source| source.id == id).unwrap();
            assert!(catalog.enabled);
            assert_eq!(catalog.kinds, vec!["track"]);
        }
        assert!(
            !registry
                .iter()
                .find(|source| source.id == "discogs")
                .unwrap()
                .enabled
        );
        let bandcamp = registry
            .iter()
            .find(|source| source.id == "bandcamp")
            .unwrap();
        assert!(bandcamp.enabled);
        assert_eq!(bandcamp.kinds, vec!["artist", "album", "track"]);
        assert!(
            !registry
                .iter()
                .find(|source| source.id == "soulseek")
                .unwrap()
                .enabled
        );
        assert_eq!(
            registry
                .iter()
                .find(|source| source.id == "soulseek")
                .unwrap()
                .kinds,
            vec!["artist", "album", "track", "file"]
        );
    }

    #[test]
    fn bandcamp_artist_and_album_results_do_not_become_fake_tracks() {
        for (kind, id, title) in [
            ("artist", "bandcamp:artist:21", "Artist Page"),
            ("album", "bandcamp:album:22", "First Record"),
        ] {
            let result = bandcamp_result(
                "bandcamp",
                crate::providers::bandcamp::SearchResult {
                    id: id.into(),
                    kind: kind.into(),
                    title: title.into(),
                    subtitle: Some("Artist Page".into()),
                    url: if kind == "artist" {
                        "https://artistpage.bandcamp.com/".into()
                    } else {
                        "https://artistpage.bandcamp.com/album/fixture".into()
                    },
                    artwork_url: None,
                    track: None,
                    data: json!({"provider":"bandcamp","providerId":if kind == "artist" { "21" } else { "22" }}),
                },
            );
            assert_eq!(result.source_id, "bandcamp");
            assert_eq!(result.kind, kind);
            assert_eq!(result.id, id);
            assert_eq!(result.title, title);
            assert!(result.track.is_none());
            assert_eq!(
                result.url.as_deref(),
                Some(if kind == "artist" {
                    "https://artistpage.bandcamp.com/"
                } else {
                    "https://artistpage.bandcamp.com/album/fixture"
                })
            );
        }
    }
    #[test]
    fn spotify_search_album_context_reaches_the_displayed_track() {
        let mut page = DiscoveryPage {
            restarted: false,
            source_id: "spotify".into(),
            results: vec![],
            next_cursor: None,
            complete: true,
            progress: None,
            warnings: vec![],
        };
        let context = json!({"albumId":"7j1iNxlcdkJj864Bu0ETPj","albumUri":"spotify:album:7j1iNxlcdkJj864Bu0ETPj","trackNumber":3});
        append_remote_catalog_results(
            &mut page,
            "spotify",
            &json!({"items":[{
                "id":"71fwMMqK8Kea3FguUUrl2t","kind":"track","title":"La Nave del Olvido",
                "data":{"artist":"Macha Y El Bloque Depresivo, Alvaro Henriquez","recordingContext":context}
            }]}),
        );
        assert_eq!(
            page.results[0].track.as_ref().unwrap().provenance["recordingContext"],
            context
        );
    }
    #[test]
    fn remote_catalog_tracks_keep_provider_identity_and_opaque_cursor() {
        let mut page = DiscoveryPage {
            restarted: false,
            source_id: "spotify".into(),
            results: vec![],
            next_cursor: None,
            complete: true,
            progress: None,
            warnings: vec![],
        };
        append_remote_catalog_results(
            &mut page,
            "spotify",
            &json!({
                "nextCursor":"rp1:opaque",
                "items":[{"id":"0123456789012345678901","kind":"track","title":"Song","subtitle":"Artist","url":"https://open.spotify.com/track/0123456789012345678901","artworkUrl":null,"data":{"artist":"Artist","album":"Album","durationSeconds":180.0,"isrc":"USABC1234567","artistCount":3,"artistRefs":[{"provider":"spotify","id":"aaaaaaaaaaaaaaaaaaaaaa","name":"Artist"},{"provider":"bad/id","id":"bbbbbbbbbbbbbbbbbbbbbb","name":"Invalid"},{"provider":"musicbrainz","id":"cccccccccccccccccccccc","name":"Wrong provider"}]}}]
            }),
        );
        assert_eq!(page.next_cursor.as_deref(), Some("rp1:opaque"));
        let result = &page.results[0];
        assert_eq!(result.id, "spotify:0123456789012345678901");
        assert_eq!(result.kind, "track");
        let track = result.track.as_ref().unwrap();
        assert_eq!(track.provider, "spotify");
        assert_eq!(track.provider_id, "0123456789012345678901");
        assert_eq!(track.isrc.as_deref(), Some("USABC1234567"));
        assert_eq!(track.provenance["catalog"]["artistCount"], json!(3));
        assert_eq!(
            track.provenance["catalog"]["artists"],
            json!([{"provider":"spotify","id":"aaaaaaaaaaaaaaaaaaaaaa","name":"Artist"}])
        );
    }
    #[test]
    fn classical_musicbrainz_query_requires_the_numbered_work_and_boosts_artist_credits() {
        let query = super::classical_musicbrainz_query(
            "Beethoven Symphony No. 5 Op. 67 Carlos Kleiber Vienna Philharmonic",
        )
        .unwrap();
        assert!(query.starts_with("+recording:(symphony AND 5)"));
        assert!(query.contains("artistname:\"kleiber\"^4"));
        assert!(query.contains("artistname:\"philharmonic\"^4"));
        assert_eq!(
            super::classical_musicbrainz_query("Kleiber field recordings"),
            None
        );
        assert_eq!(
            super::classical_musicbrainz_query("artist:Carlos Kleiber Symphony 5"),
            None
        );
    }

    #[test]
    fn classical_musicbrainz_query_handles_an_unnumbered_instrumental_concerto() {
        let query =
            super::classical_musicbrainz_query("Tchaikovsky Violin Concerto Hilary Hahn").unwrap();
        assert!(query.starts_with("+recording:\"violin concerto\""));
        for name in ["tchaikovsky", "hilary", "hahn"] {
            assert!(query.contains(&format!("artistname:\"{name}\"^4")));
        }
        assert_eq!(
            super::classical_musicbrainz_query("festival concerto recording"),
            None
        );
    }

    #[test]
    fn artist_title_query_searches_artist_credit_splits() {
        let query = super::artist_title_musicbrainz_query("Daft Punk Get Lucky").unwrap();
        assert!(query.contains("(artist:(daft punk) AND recording:(get lucky))"));
        assert!(super::artist_title_musicbrainz_query("Get").is_none());
        assert!(super::artist_title_musicbrainz_query("artist:Daft Punk").is_none());
    }

    #[test]
    fn artist_title_ranking_prefers_the_credited_original_over_title_only_covers() {
        let rec = |id: &str, title: &str, artist: &str| json!({"id":id,"title":title,"artist-credit":[{"name":artist,"artist":{"name":artist}}]});
        let mut found = vec![
            rec("cover1", "Daft Punk 'Get Lucky'", "Walt Ribeiro"),
            rec("karaoke", "Get Lucky (Karaoke Version)", "Daft Punk"),
            rec("remix", "Get Lucky (Remix)", "Daft Punk"),
            rec("cover2", "Get Lucky (Daft Punk cover)", "Some Band"),
            rec("orig", "Get Lucky", "Daft Punk"),
        ];
        super::rank_musicbrainz_recordings("Daft Punk Get Lucky", &mut found);
        assert_eq!(found[0]["id"], "orig");
        assert_eq!(found.last().unwrap()["id"], "cover2");
        assert_eq!(found[1]["id"], "cover1");
        // Asking for the remix lifts it to the top.
        super::rank_musicbrainz_recordings("Daft Punk Get Lucky remix", &mut found);
        assert_ne!(found[found.len() - 1]["id"], "remix");
        // Title-then-artist order also works.
        let mut found = vec![
            rec("cover1", "Get Lucky Daft Punk", "Walt Ribeiro"),
            rec("orig", "Get Lucky", "Daft Punk"),
        ];
        super::rank_musicbrainz_recordings("Get Lucky Daft Punk", &mut found);
        assert_eq!(found[0]["id"], "orig");
    }

    fn ranked_rec(
        id: &str,
        title: &str,
        artist: &str,
        length: u64,
        release: (&str, &str, &str, &[&str], &str, &str),
    ) -> Value {
        let (rtitle, status, primary, secondary, date, release_artist) = release;
        json!({"id":id,"title":title,"length":length,
            "artist-credit":[{"name":artist,"artist":{"name":artist}}],
            "releases":[{"id":format!("rel-{id}"),"title":rtitle,"status":status,"date":date,
                "artist-credit":[{"name":release_artist,"artist":{"name":release_artist}}],
                "release-group":{"primary-type":primary,"secondary-types":secondary}}]})
    }

    fn order(found: &[Value]) -> Vec<String> {
        found
            .iter()
            .map(|r| r["id"].as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn ranking_prefers_the_canonical_studio_release_among_equal_matches() {
        let none: &[&str] = &[];
        let comp: &[&str] = &["Compilation"];
        let mut found = vec![
            ranked_rec(
                "undercover",
                "Get Lucky",
                "Daft Punk",
                369000,
                (
                    "Undercover Vol. 2",
                    "Official",
                    "Album",
                    comp,
                    "2013-06-01",
                    "Various Artists",
                ),
            ),
            ranked_rec(
                "guitar",
                "Get Lucky",
                "Daft Punk",
                40000,
                (
                    "Schule für E-Gitarre",
                    "Official",
                    "Album",
                    none,
                    "2014-01-01",
                    "Various Artists",
                ),
            ),
            ranked_rec(
                "soundtrack",
                "Get Lucky",
                "Daft Punk",
                248000,
                (
                    "Hits Movie",
                    "Official",
                    "Album",
                    &["Soundtrack"],
                    "2015-01-01",
                    "Various Artists",
                ),
            ),
            ranked_rec(
                "mastermix",
                "Get Lucky",
                "Daft Punk",
                245000,
                (
                    "Mastermix DJ Beats",
                    "Official",
                    "Album",
                    &["Compilation", "DJ-mix"],
                    "2013-07-01",
                    "Various Artists",
                ),
            ),
            ranked_rec(
                "single",
                "Get Lucky",
                "Daft Punk",
                369000,
                (
                    "Get Lucky",
                    "Official",
                    "Single",
                    none,
                    "2013-04-19",
                    "Daft Punk",
                ),
            ),
            ranked_rec(
                "ram",
                "Get Lucky",
                "Daft Punk",
                369000,
                (
                    "Random Access Memories",
                    "Official",
                    "Album",
                    none,
                    "2013-05-17",
                    "Daft Punk",
                ),
            ),
        ];
        let before = order(&found);
        super::rank_musicbrainz_recordings("Daft Punk Get Lucky", &mut found);
        let after = order(&found);
        eprintln!("before {before:?}\nafter  {after:?}");
        assert_eq!(after[0], "ram");
        assert_eq!(after[1], "single");
        assert_eq!(after.last().unwrap(), "guitar");
        assert_eq!(found[0]["releases"][0]["title"], "Random Access Memories");
    }

    #[test]
    fn ranking_prefers_the_canonical_release_for_a_non_english_query() {
        let none: &[&str] = &[];
        let mut found = vec![
            ranked_rec(
                "best",
                "Du hast",
                "Rammstein",
                234000,
                (
                    "Die größten Hits",
                    "Official",
                    "Album",
                    &["Compilation"],
                    "2005-01-01",
                    "Various Artists",
                ),
            ),
            ranked_rec(
                "ringtone",
                "Du hast",
                "Rammstein",
                30000,
                (
                    "Klingeltöne",
                    "Official",
                    "Single",
                    none,
                    "2004-01-01",
                    "Rammstein",
                ),
            ),
            ranked_rec(
                "live",
                "Du hast",
                "Rammstein",
                236000,
                (
                    "Live aus Berlin",
                    "Official",
                    "Album",
                    &["Live"],
                    "1998-01-01",
                    "Rammstein",
                ),
            ),
            ranked_rec(
                "sehnsucht",
                "Du hast",
                "Rammstein",
                234000,
                (
                    "Sehnsucht",
                    "Official",
                    "Album",
                    none,
                    "1997-08-22",
                    "Rammstein",
                ),
            ),
        ];
        let before = order(&found);
        super::rank_musicbrainz_recordings("Rammstein Du hast", &mut found);
        let after = order(&found);
        eprintln!("before {before:?}\nafter  {after:?}");
        assert_eq!(after[0], "sehnsucht");
        assert_eq!(after.last().unwrap(), "ringtone");
    }

    #[test]
    fn musicbrainz_search_recording_preserves_provider_display_and_credited_alias() {
        let result = musicbrainz_recording_result(json!({
            "id":"10000000-0000-0000-0000-000000000003", "title":"Recording",
            "artist-credit":[
                {"name":"Earth, Wind & Fire","joinphrase":" with ","artist":{"id":"10000000-0000-0000-0000-000000000001","name":"Earth, Wind & Fire"}},
                {"name":"Guest Alias","joinphrase":"","artist":{"id":"10000000-0000-0000-0000-000000000002","name":"Guest Artist"}}
            ]
        }));
        let track = result.track.unwrap();
        assert_eq!(track.artist, "Earth, Wind & Fire with Guest Alias");
        assert_eq!(result.subtitle.as_deref(), Some(track.artist.as_str()));
        assert_eq!(
            crate::recording_identity::declared_credit_names(&track),
            Some(vec!["Earth, Wind & Fire".into(), "Guest Alias".into()])
        );
        let identity = crate::recording_identity::RecordingIdentity::from_track(&track);
        assert_eq!(identity.credits[1].name, "Guest Alias");
        assert_eq!(identity.credits[1].role, "artist credit");
        assert_eq!(
            track.provenance["catalog"]["artists"][1]["canonicalName"],
            "Guest Artist"
        );
        assert!(!identity.credits_complete);
    }

    #[test]
    fn musicbrainz_search_recording_uses_the_displayed_release_cover() {
        let result = musicbrainz_recording_result(json!({
            "id":"10000000-0000-4000-8000-000000000001",
            "title":"Track",
            "releases":[
                {"id":"10000000-0000-4000-8000-000000000002","title":"First release",
                 "release-group":{"id":"10000000-0000-4000-8000-000000000003"}},
                {"id":"10000000-0000-4000-8000-000000000004","title":"Another release"}
            ]
        }));
        let track = result.track.unwrap();
        assert_eq!(track.album.as_deref(), Some("First release"));
        assert_eq!(result.artwork_url, track.artwork_url);
        assert_eq!(track.provenance["artworkAlternates"], json!([
            "https://coverartarchive.org/release/10000000-0000-4000-8000-000000000002/front-250",
            "https://coverartarchive.org/release-group/10000000-0000-4000-8000-000000000003/front-250"
        ]));
    }

    #[test]
    fn metadata_regression_recording_is_not_an_edition() {
        use crate::youtube_enrichment::{evaluate, Candidate, Subject};
        let mut recording = json!({
            "id":"10000000-0000-4000-8000-000000000001",
            "title":"Track", "length":180000, "first-release-date":"1998",
            "artist-credit":[{"name":"Performer","artist":{"name":"Performer","id":"10000000-0000-4000-8000-000000000005"}}],
            "releases":[
                {"id":"10000000-0000-4000-8000-000000000002","title":"Compilation","date":"2020"},
                {"id":"10000000-0000-4000-8000-000000000004","title":"Original","date":"1998"}
            ]
        });
        for count in [2, 2, 1] {
            let releases = recording["releases"].as_array_mut().unwrap();
            releases.reverse();
            if count == 1 {
                releases.remove(0);
            }
            let track = musicbrainz_recording_result(recording.clone())
                .track
                .unwrap();
            let dir = tempfile::tempdir().unwrap();
            let store = crate::test_support::open_store(&dir.path().join("test.sqlite")).unwrap();
            let row = Track {
                id: "youtube:abc".into(),
                provider: "youtube".into(),
                provider_id: "abc".into(),
                title: "Track".into(),
                artist: "Performer".into(),
                duration_seconds: Some(180.0),
                provenance: json!({"catalog":{"verified":true,"provider":"musicbrainz","recordingId":track.provider_id}}),
                ..Default::default()
            };
            store.save_library_tracks(&[row.clone()]).unwrap();
            let parsed = burrata_core::youtube_title_parse::parse("Track", "");
            let hit = evaluate(
                &Subject::from_track(&row),
                &parsed,
                &[Candidate {
                    source: "musicbrainz".into(),
                    track,
                }],
            )
            .unwrap();
            crate::youtube_enrichment_apply::record_outcome(&store, &row.id, Some(hit)).unwrap();
            let saved = store.get_track(&row.id).unwrap().unwrap();
            if count == 2 {
                assert!(
                    saved.album.is_none()
                        && saved.release_date.is_none()
                        && saved.artwork_url.is_none()
                );
            } else {
                assert_eq!(saved.album.as_deref(), Some("Compilation"));
                assert_eq!(saved.release_date.as_deref(), Some("2020"));
            }
        }
    }

    #[test]
    fn normalized_remote_catalog_artist_credits_reach_discovery_provenance() {
        let credit = json!({"provider":"spotify","id":"aaaaaaaaaaaaaaaaaaaaaa","name":"  Featured Artist  ","authorization":"not-forwarded"});
        let mut raw = json!({"id":"0123456789012345678901","title":"Catalog recording","url":"https://open.spotify.com/track/0123456789012345678901","data":{
            "artist":"Featured Artist, Featured Artist, Unidentified","artistCount":4,
            "artistRefs":[credit.clone(),credit.clone(),{"provider":"musicbrainz","id":"bbbbbbbbbbbbbbbbbbbbbb","name":"Wrong provider"},{"provider":"spotify","id":"bad/id","name":"Invalid identity"}]
        }});
        let mut out = DiscoveryPage {
            restarted: false,
            source_id: "spotify".into(),
            results: vec![],
            next_cursor: None,
            complete: true,
            progress: None,
            warnings: vec![],
        };
        let normalized =
            crate::remote_playlists::normalize_catalog_item(&raw, "spotify", "track").unwrap();
        assert!(!normalized.to_string().contains("not-forwarded"));
        append_remote_catalog_results(&mut out, "spotify", &json!({"items":[normalized]}));
        let catalog = &out.results[0].track.as_ref().unwrap().provenance["catalog"];
        let expected =
            json!({"provider":"spotify","id":"aaaaaaaaaaaaaaaaaaaaaa","name":"Featured Artist"});
        assert_eq!(catalog["artists"], json!([expected.clone(), expected]));
        assert_eq!(
            catalog["artistCount"],
            json!(4),
            "invalid identities must not shrink named-credit count"
        );
        raw["data"]["artistRefs"] = json!(vec![credit; 101]);
        raw["data"]["artistCount"] = json!(101);
        let normalized =
            crate::remote_playlists::normalize_catalog_item(&raw, "spotify", "track").unwrap();
        append_remote_catalog_results(&mut out, "spotify", &json!({"items":[normalized]}));
        let catalog = &out.results[1].track.as_ref().unwrap().provenance["catalog"];
        assert_eq!(catalog["artists"].as_array().unwrap().len(), 100);
        assert_eq!(catalog["artistCount"], json!(101));
    }
    #[test]
    fn remote_catalog_artist_credit_validation_preserves_duplicates_and_incomplete_counts() {
        let mut page = DiscoveryPage {
            restarted: false,
            source_id: "spotify".into(),
            results: vec![],
            next_cursor: None,
            complete: true,
            progress: None,
            warnings: vec![],
        };
        let valid = json!({"provider":"spotify","id":"aaaaaaaaaaaaaaaaaaaaaa","name":"  Credited Artist  "});
        let response = json!({"items":[{"id":"0123456789012345678901","kind":"track","title":"Song","data":{
            "artistCount":5,"artistRefs":[valid.clone(),valid.clone(),
                {"provider":"spotify","id":"bbbbbbbbbbbbbbbbbbbbbb","name":"   "},
                {"provider":"spotify","id":"invalid/id","name":"Invalid identity"},
                {"provider":"musicbrainz","id":"cccccccccccccccccccccc","name":"Wrong provider"}]
        }}]});
        append_remote_catalog_results(&mut page, "spotify", &response);
        let catalog = &page.results[0].track.as_ref().unwrap().provenance["catalog"];
        assert_eq!(catalog["artistCount"], json!(5));
        let normalized =
            json!({"provider":"spotify","id":"aaaaaaaaaaaaaaaaaaaaaa","name":"Credited Artist"});
        assert_eq!(catalog["artists"], json!([normalized.clone(), normalized]));
        let bounded = json!({"items":[{"id":"0123456789012345678901","kind":"track","title":"Song","data":{"artistCount":101,"artistRefs":vec![valid;101]}}]});
        append_remote_catalog_results(&mut page, "spotify", &bounded);
        let catalog = &page.results[1].track.as_ref().unwrap().provenance["catalog"];
        assert_eq!(catalog["artists"].as_array().unwrap().len(), 100);
        assert_eq!(
            catalog["artistCount"],
            json!(101),
            "bounded identities must not imply complete credits"
        );
        append_remote_catalog_results(&mut page, "youtube", &response);
        assert!(
            page.results[2].track.as_ref().unwrap().provenance["catalog"]
                .get("artists")
                .is_none()
        );
    }

    #[test]
    fn spotify_artist_search_keeps_provider_artwork_on_discovery_rows() {
        let raw = json!({"id":"aaaaaaaaaaaaaaaaaaaaaa","kind":"artist","title":"Fixture Artist",
            "url":"https://open.spotify.com/artist/aaaaaaaaaaaaaaaaaaaaaa",
            "artworkUrl":"https://i.scdn.co/image/fixture","data":{"genres":["jazz"]}});
        let normalized =
            crate::remote_playlists::normalize_catalog_item(&raw, "spotify", "artist").unwrap();
        let mut page = DiscoveryPage {
            restarted: false,
            source_id: "spotify".into(),
            results: vec![],
            next_cursor: None,
            complete: true,
            progress: None,
            warnings: vec![],
        };
        append_remote_catalog_results(&mut page, "spotify", &json!({"items":[normalized]}));
        assert_eq!(page.results.len(), 1);
        assert_eq!(
            page.results[0].artwork_url.as_deref(),
            Some("https://i.scdn.co/image/fixture")
        );
    }

    #[tokio::test]
    async fn spotify_search_projects_playlist_state_before_buffering_cursors() {
        use burrata_store::storage::{GuestSearchScope, GUEST_CALLER};
        let mut page = DiscoveryPage {
            restarted: false,
            source_id: "spotify".into(),
            results: vec![],
            next_cursor: None,
            complete: true,
            progress: None,
            warnings: vec![],
        };
        let item = json!({"id":"playlist","kind":"playlist","title":"Fixture",
            "data":{"canEdit":true,"writeCapabilities":{"add":true},"total":5}});
        append_remote_catalog_results(&mut page, "spotify", &json!({"items":[item,item]}));
        let scope = GuestSearchScope {
            public_spotify_playlist: true,
            ..Default::default()
        };
        let guest = GUEST_CALLER
            .scope(scope, async {
                cap_discovery_page(page.clone(), vec![], "spotify", "query", &[], None, 1).unwrap()
            })
            .await;
        let cursor = decode_discovery_cursor(
            guest.next_cursor.as_deref().unwrap(),
            "spotify",
            "query",
            &[],
            None,
        )
        .unwrap();
        for row in [&guest.results[0], &cursor.buffered[0]] {
            assert_eq!(row.data["data"], json!({"total":5}));
        }
        assert_eq!(page.results[0].data["data"]["canEdit"], true);
    }

    #[test]
    fn capped_multi_kind_pages_buffer_every_result_before_advancing_provider_cursor() {
        let source = "spotify";
        let query = "sample";
        let kinds = vec!["track".to_owned(), "artist".to_owned(), "album".to_owned()];
        let mut first = DiscoveryPage {
            restarted: false,
            source_id: source.into(),
            results: (0..5)
                .map(|index| DiscoveryResult {
                    id: format!("row-{index}"),
                    kind: "track".into(),
                    source_id: source.into(),
                    title: format!("Row {index}"),
                    subtitle: None,
                    url: None,
                    artwork_url: None,
                    track: None,
                    data: Value::Null,
                })
                .collect(),
            next_cursor: Some("rp1:next-page".into()),
            complete: true,
            progress: None,
            warnings: vec![],
        };
        first = cap_discovery_page(first, vec![], source, query, &kinds, None, 2).unwrap();
        assert_eq!(
            first
                .results
                .iter()
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>(),
            ["row-0", "row-1"]
        );
        let state = decode_discovery_cursor(
            first.next_cursor.as_deref().unwrap(),
            source,
            query,
            &kinds,
            None,
        )
        .unwrap();
        assert_eq!(
            state
                .buffered
                .iter()
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>(),
            ["row-2", "row-3", "row-4"]
        );
        assert_eq!(state.provider_cursor.as_deref(), Some("rp1:next-page"));

        let second = cap_discovery_page(
            DiscoveryPage {
                restarted: false,
                source_id: source.into(),
                results: vec![],
                next_cursor: state.provider_cursor.clone(),
                complete: true,
                progress: None,
                warnings: vec![],
            },
            state.buffered,
            source,
            query,
            &kinds,
            None,
            2,
        )
        .unwrap();
        assert_eq!(
            second
                .results
                .iter()
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>(),
            ["row-2", "row-3"]
        );
        let state = decode_discovery_cursor(
            second.next_cursor.as_deref().unwrap(),
            source,
            query,
            &kinds,
            None,
        )
        .unwrap();
        let last = cap_discovery_page(
            DiscoveryPage {
                restarted: false,
                source_id: source.into(),
                results: vec![],
                next_cursor: state.provider_cursor.clone(),
                complete: true,
                progress: None,
                warnings: vec![],
            },
            state.buffered,
            source,
            query,
            &kinds,
            None,
            2,
        )
        .unwrap();
        assert_eq!(
            last.results
                .iter()
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>(),
            ["row-4"]
        );
        assert_eq!(last.next_cursor.as_deref(), Some("rp1:next-page"));
    }

    #[test]
    fn audio_search_cursor_binds_provider_query_kinds_and_offset() {
        let kinds = vec!["video".to_owned()];
        let cursor = AudioPageCursor {
            source_id: "youtube".into(),
            query: "night drive".into(),
            kinds: kinds.clone(),
            isrc: None,
            uploaded: None,
            offset: 30,
            remote_cursor: Some("rp1:catalog-next".into()),
            music_continuation: None,
            music_searched: true,
            audio_search_done: false,
            seen_music_tokens: vec![],
            seen_music_ids: vec![],
            complete: true,
            progress: None,
            warnings: vec![],
        };
        let encoded = encode_audio_page_cursor(&cursor).unwrap();
        assert!(encoded.starts_with("ap1:"));
        assert_eq!(
            decode_audio_page_cursor(&encoded, "youtube", "night drive", &kinds, None)
                .unwrap()
                .offset,
            30
        );
        assert!(
            decode_audio_page_cursor(&encoded, "soundcloud", "night drive", &kinds, None).is_err()
        );
        assert!(
            decode_audio_page_cursor(&encoded, "youtube", "other query", &kinds, None).is_err()
        );
        assert!(decode_audio_page_cursor(
            &encoded,
            "youtube",
            "night drive",
            &["track".into()],
            None
        )
        .is_err());
    }
    #[test]
    fn youtube_music_continuation_bounds_match_cursor_limits() {
        use crate::youtube_music::YouTubeMusicContinuation;
        assert!(valid_youtube_music_continuation(
            &YouTubeMusicContinuation {
                token: "provider-token".into(),
                click_tracking_params: Some("click-tracking".into()),
            }
        ));
        assert!(!valid_youtube_music_continuation(
            &YouTubeMusicContinuation {
                token: String::new(),
                click_tracking_params: None,
            }
        ));
        assert!(!valid_youtube_music_continuation(
            &YouTubeMusicContinuation {
                token: "x".repeat(8 * 1024 + 1),
                click_tracking_params: None,
            }
        ));
        assert!(!valid_youtube_music_continuation(
            &YouTubeMusicContinuation {
                token: "provider-token".into(),
                click_tracking_params: Some("x".repeat(2 * 1024 + 1)),
            }
        ));
    }

    #[test]
    fn youtube_music_cursor_binds_token_to_isrc_and_rejects_oversized_token() {
        let kinds = vec!["track".to_owned()];
        let cursor = AudioPageCursor {
            source_id: "youtube".into(),
            query: "poso s'agapo".into(),
            kinds: kinds.clone(),
            isrc: Some("GRABC1234567".into()),
            uploaded: None,
            offset: 0,
            remote_cursor: None,
            music_continuation: Some(crate::youtube_music::YouTubeMusicContinuation {
                token: "opaque-provider-token".into(),
                click_tracking_params: None,
            }),
            music_searched: true,
            audio_search_done: true,
            seen_music_tokens: vec![music_token_fingerprint("older-token")],
            seen_music_ids: vec!["validvideo1".into()],
            complete: true,
            progress: None,
            warnings: vec![],
        };
        let encoded = encode_audio_page_cursor(&cursor).unwrap();
        let decoded = decode_audio_page_cursor(
            &encoded,
            "youtube",
            "poso s'agapo",
            &kinds,
            Some("GRABC1234567"),
        )
        .unwrap();
        assert_eq!(
            decoded.music_continuation.as_ref().unwrap().token,
            "opaque-provider-token"
        );
        assert_eq!(decoded.seen_music_ids, ["validvideo1"]);
        assert!(decode_audio_page_cursor(
            &encoded,
            "youtube",
            "poso s'agapo",
            &kinds,
            Some("OTHER")
        )
        .is_err());
        let oversized = AudioPageCursor {
            music_continuation: Some(crate::youtube_music::YouTubeMusicContinuation {
                token: "x".repeat(8 * 1024 + 1),
                click_tracking_params: None,
            }),
            ..cursor
        };
        let encoded = encode_audio_page_cursor(&oversized).unwrap();
        assert!(decode_audio_page_cursor(
            &encoded,
            "youtube",
            "poso s'agapo",
            &kinds,
            Some("GRABC1234567")
        )
        .is_err());
    }

    #[test]
    fn continuation_page_deduplicates_seen_ids_and_advances_provider_token() {
        let kinds = vec!["track".to_owned()];
        let first_cursor = AudioPageCursor {
            source_id: "youtube".into(),
            query: "Daft Punk".into(),
            kinds: kinds.clone(),
            isrc: None,
            uploaded: None,
            offset: 0,
            remote_cursor: None,
            music_continuation: Some(crate::youtube_music::YouTubeMusicContinuation {
                token: "synthetic-page-2".into(),
                click_tracking_params: Some("synthetic-ctp".into()),
            }),
            music_searched: true,
            audio_search_done: true,
            seen_music_tokens: vec![music_token_fingerprint("synthetic-page-2")],
            seen_music_ids: vec!["duplicate01".into()],
            complete: true,
            progress: None,
            warnings: vec![],
        };
        let encoded = encode_audio_page_cursor(&first_cursor).unwrap();
        let page_two_request =
            decode_audio_page_cursor(&encoded, "youtube", "Daft Punk", &kinds, None).unwrap();
        assert_eq!(
            page_two_request.music_continuation.as_ref().unwrap().token,
            "synthetic-page-2"
        );
        let mut seen_ids = page_two_request.seen_music_ids.clone();
        let fresh = take_unseen_music_items(
            vec![
                crate::youtube_music::YouTubeMusicItem {
                    artist_credits: Vec::new(),
                    album_browse_id: None,
                    id: "duplicate01".into(),
                    title: "duplicate".into(),
                    artist: None,
                    album: None,
                    duration_seconds: None,
                    url: "https://music.youtube.com/watch?v=duplicate01".into(),
                    artwork_url: None,
                    isrc: None,
                    views: None,
                    view_count_text: None,
                },
                crate::youtube_music::YouTubeMusicItem {
                    artist_credits: Vec::new(),
                    album_browse_id: None,
                    id: "unique00001".into(),
                    title: "unique".into(),
                    artist: None,
                    album: None,
                    duration_seconds: None,
                    url: "https://music.youtube.com/watch?v=unique00001".into(),
                    artwork_url: None,
                    isrc: None,
                    views: None,
                    view_count_text: None,
                },
            ],
            &mut seen_ids,
        );
        assert_eq!(
            fresh
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["unique00001"]
        );
        assert_eq!(seen_ids, ["duplicate01", "unique00001"]);
    }

    #[test]
    fn failed_music_continuation_keeps_mixed_search_on_video_offset() {
        let kinds = vec!["track".to_owned(), "video".to_owned()];
        let cursor = AudioPageCursor {
            source_id: "youtube".into(),
            query: "Daft Punk".into(),
            kinds: kinds.clone(),
            isrc: None,
            uploaded: None,
            offset: 30,
            remote_cursor: None,
            music_continuation: None,
            music_searched: true,
            audio_search_done: false,
            seen_music_tokens: vec![],
            seen_music_ids: vec![],
            complete: false,
            progress: Some("music continuation failed".into()),
            warnings: vec!["YouTube Music continuation request failed".into()],
        };
        let encoded = encode_audio_page_cursor(&cursor).unwrap();
        let state =
            decode_audio_page_cursor(&encoded, "youtube", "Daft Punk", &kinds, None).unwrap();
        assert!(!should_search_youtube_music(
            "youtube",
            true,
            false,
            Some(state.offset),
            state.music_continuation.as_ref(),
            state.music_searched,
            false
        ));
        assert_eq!(state.query, "Daft Punk");
        assert_eq!(state.offset, 30);
        assert!(!state.complete);
    }

    #[test]
    fn youtube_upload_window_routes_tracks_through_the_filtered_raw_lane() {
        let request = |uploaded: Option<&str>, kinds: &[&str]| DiscoveryRequest {
            query: "https://youtu.be/UT4KozFa7KY".into(),
            source_ids: vec!["youtube".into()],
            kinds: kinds.iter().map(|k| (*k).to_owned()).collect(),
            cursor: None,
            limit: Some(30),
            isrc: None,
            exact_video_url: true,
            uploaded: uploaded.map(str::to_owned),
        };
        for window in ["hour", "today", "week", "month", "year"] {
            assert!(youtube_upload_filter_active(&request(
                Some(window),
                &["track"]
            )));
            // Exact-URL shortcut would return an old video: bypass it.
            assert!(!is_single_youtube_video_search(
                &request(Some(window), &["video", "set"]),
                "youtube"
            ));
        }
        for window in [None, Some("any"), Some(""), Some("decade")] {
            assert!(!youtube_upload_filter_active(&request(window, &["track"])));
        }
        assert!(is_single_youtube_video_search(
            &request(None, &["video", "set"]),
            "youtube"
        ));
        // Unfiltered Tracks keep the Music lane; a window suppresses it.
        assert!(should_search_youtube_music(
            "youtube", true, false, None, None, false, false
        ));
        assert!(!should_search_youtube_music(
            "youtube", true, false, None, None, false, true
        ));
        assert_eq!(youtube_raw_row_kind(true, true, false), "track");
        assert_eq!(youtube_raw_row_kind(true, true, true), "video");
        assert_eq!(youtube_raw_row_kind(false, true, false), "video");
        assert_eq!(youtube_raw_row_kind(true, false, true), "video");
        // Tracks plus sets: the set alias must not turn rows into literal videos the final kind check drops.
        let request = DiscoveryRequest {
            query: "q".into(),
            source_ids: vec!["youtube".into()],
            kinds: vec!["track".into(), "set".into()],
            cursor: None,
            limit: Some(5),
            isrc: None,
            exact_video_url: false,
            uploaded: Some("week".into()),
        };
        let kind =
            youtube_raw_row_kind(true, kind_ok(&request, "track"), kind_ok(&request, "video"));
        assert_eq!(kind, "track");
        assert!(kind_ok(&request, kind));
    }

    #[test]
    fn library_search_finds_imported_remixer_metadata_and_pages_saved_tracks() {
        let store = crate::test_support::open_store(std::path::Path::new(":memory:")).unwrap();
        for index in 0..4 {
            store
                .save_track(&Track {
                    id: format!("beatport:{index}"),
                    provider: "beatport".into(),
                    provider_id: index.to_string(),
                    artist: "Original Artist".into(),
                    title: format!("Song {index}"),
                    version: Some("Extended Remix".into()),
                    remixers: Some(vec!["Kerri Chandler".into()]),
                    ..Track::default()
                })
                .unwrap();
        }
        let (first, next) = library_search_page(&store, "kerri remix", 1, 3, None).unwrap();
        assert_eq!(first.len(), 3);
        assert_eq!(next.as_deref(), Some("2"));
        let (last, next) = library_search_page(&store, "kerri remix", 2, 3, None).unwrap();
        assert_eq!(last.len(), 1);
        assert!(next.is_none());
        assert!(!first.iter().any(|track| track.id == last[0].id));
        assert_eq!(last[0].provider, "beatport");
        assert!(library_search_page(&store, "missing artist", 1, 3, None)
            .unwrap()
            .0
            .is_empty());
    }
    #[test]
    fn library_search_preserves_unicode_case_folding_and_page_order() {
        let store = crate::test_support::open_store(std::path::Path::new(":memory:")).unwrap();
        for (id, title) in [("first", "Björk – Jóga"), ("second", "Other")] {
            store
                .save_track(&Track {
                    id: format!("fixture:{id}"),
                    provider: "fixture".into(),
                    provider_id: id.into(),
                    artist: "ÁRNI".into(),
                    title: title.into(),
                    ..Track::default()
                })
                .unwrap();
        }
        let (page, next) = library_search_page(&store, "árni björk", 1, 1, None).unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].id, "fixture:first");
        assert!(next.is_none());
    }
    fn poll(complete: bool, count: usize) -> SlskdSearchPoll {
        SlskdSearchPoll {
            id: "search".into(),
            state: if complete { "complete" } else { "searching" }.into(),
            complete,
            warnings: vec![],
            candidates: vec![],
            tracks: (0..count)
                .map(|index| Track {
                    id: format!("track-{index}"),
                    provider_id: format!("track-{index}"),
                    ..Track::default()
                })
                .collect(),
        }
    }
    fn slskd_fixture_track(
        id: &str,
        peer: &str,
        filename: &str,
        folder_artist: Option<&str>,
    ) -> Track {
        Track {
            id: id.into(),
            provenance: json!({"identity":"unverified peer filename","audioCandidate":{
                "id":id,"provider":"slskd","source":{"kind":"soulseek","username":peer,"filename":filename},
                "sourceMetadata":{"filenameObservations":{"folderArtist":folder_artist}}
            }}),
            ..Track::default()
        }
    }
    #[test]
    fn empty_partial_search_keeps_poll_cursor_and_complete_results_page_without_gaps() {
        let kinds = vec!["track".to_owned()];
        let partial = slskd_page(poll(false, 0), "search", 0, &kinds).unwrap();
        assert!(!partial.complete);
        let cursor =
            decode_slskd_discovery_cursor(partial.next_cursor.as_deref().unwrap()).unwrap();
        assert_eq!(cursor.search_id, "search");
        assert_eq!(cursor.kinds, kinds);
        let first = slskd_page(poll(true, 111), "search", 0, &kinds).unwrap();
        let second = slskd_page(poll(true, 111), "search", 50, &kinds).unwrap();
        let last = slskd_page(poll(true, 111), "search", 100, &kinds).unwrap();
        assert_eq!(
            (
                first.results.len(),
                second.results.len(),
                last.results.len()
            ),
            (50, 50, 11)
        );
        assert_eq!(
            decode_slskd_discovery_cursor(first.next_cursor.as_deref().unwrap())
                .unwrap()
                .offset,
            50
        );
        assert_eq!(
            decode_slskd_discovery_cursor(second.next_cursor.as_deref().unwrap())
                .unwrap()
                .offset,
            100
        );
        assert!(last.next_cursor.is_none());
        let ids = first
            .results
            .into_iter()
            .chain(second.results)
            .chain(last.results)
            .map(|row| row.id)
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(ids.len(), 111);
    }

    #[test]
    fn soulseek_search_exposes_inferred_peer_folder_album_and_artist_groups() {
        let tracks = vec![
            slskd_fixture_track(
                "one",
                "peer-a",
                "Music/Artist/Album/01.flac",
                Some("Artist"),
            ),
            slskd_fixture_track(
                "two",
                "peer-a",
                "Music/Artist/Album/02.flac",
                Some("Artist"),
            ),
            slskd_fixture_track(
                "three",
                "peer-b",
                "Music/Artist/Album/01.flac",
                Some("Artist"),
            ),
            slskd_fixture_track("unknown", "peer-a", "Loose/unknown.mp3", None),
        ];
        let groups = soulseek_folder_groups(&tracks);
        let rows = slskd_group_results(&groups, &["album".into(), "artist".into()]);
        let albums = rows
            .iter()
            .filter(|row| row.kind == "album")
            .collect::<Vec<_>>();
        let artists = rows
            .iter()
            .filter(|row| row.kind == "artist")
            .collect::<Vec<_>>();
        assert_eq!(albums.len(), 3);
        assert_eq!(artists.len(), 2);
        assert!(albums.iter().all(|row| row.track.is_none()));
        let album = albums
            .iter()
            .find(|row| {
                row.data["soulseekGroup"]["peer"] == "peer-a"
                    && row.data["soulseekGroup"]["directory"] == "Music/Artist/Album"
            })
            .unwrap();
        assert_eq!(album.data["soulseekGroup"]["observedFileCount"], 2);
        assert_eq!(album.data["soulseekGroup"]["completeness"], "unknown");
        assert_eq!(album.data["soulseekGroup"]["inferredArtist"], "Artist");
        assert!(!artists.iter().any(|row| row.title == "unknown"));
    }

    #[test]
    fn a_guest_gets_only_public_cover_addresses_without_keys() {
        let shareable = |url: &str| burrata_core::public_url::shareable_art(url).is_some();
        assert!(shareable("https://i.scdn.co/image/abc"));
        assert!(shareable("https://93.184.216.34/a.jpg"));
        for private in [
            "http://covers.example.com/a.jpg",
            "https://me:pw@covers.example.com/a.jpg",
            "https://covers.example.com/a.jpg?key=s",
            "https://covers.example.com/a.jpg#s",
            "https://localhost/a.jpg",
            "https://nas/a.jpg",
            "https://nas.local/a.jpg",
            "https://box.tail1234.ts.net/a.jpg",
            "https://192.168.1.5/a.jpg",
            "https://[::1]/a.jpg",
            "file:///a.jpg",
            "",
        ] {
            assert!(!shareable(private), "{private}");
        }
    }

    #[test]
    fn soulseek_discovery_cursor_preserves_requested_kinds_and_accepts_legacy_ids() {
        let kinds = vec!["album".into(), "artist".into()];
        let encoded = encode_slskd_discovery_cursor(&SlskdDiscoveryCursor {
            search_id: "search-1".into(),
            offset: 0,
            kinds: kinds.clone(),
        })
        .unwrap();
        let decoded = decode_slskd_discovery_cursor(&encoded).unwrap();
        assert_eq!(decoded.kinds, kinds);
        assert_eq!(decoded.search_id, "search-1");
        assert!(decode_slskd_discovery_cursor("legacy-search").is_none());
        assert_eq!(
            soulseek_cancellation_id(&encoded).unwrap(),
            decoded.search_id
        );
        assert_eq!(
            soulseek_cancellation_id("legacy-search@30").unwrap(),
            "legacy-search"
        );
        assert!(soulseek_cancellation_id("ssdk1:malformed").is_err());
        assert_eq!(
            "legacy-search@50"
                .split_once('@')
                .unwrap()
                .1
                .parse::<usize>()
                .unwrap(),
            50
        );
        let groups = soulseek_folder_groups(&[slskd_fixture_track(
            "one",
            "peer-a",
            "Music/Artist/Album/01.flac",
            Some("Artist"),
        )]);
        let rows = slskd_group_results(&groups, &kinds);
        assert!(rows.iter().any(|row| row.kind == "album"));
        assert!(rows.iter().any(|row| row.kind == "artist"));
        assert!(!rows.iter().any(|row| row.kind == "track"));
    }
}
