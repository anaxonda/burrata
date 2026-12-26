//! Bounded, public YouTube channel upload browsing through the packaged yt-dlp.
//! The flat listing contains direct-upload identities; channel/uploader labels
//! are deliberately kept in provenance and never promoted to recording artist.

use crate::{acquisition, models::Track, remote_playlists::RemotePlaylistBrowsePage};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

pub const DEFAULT_PAGE_SIZE: usize = 25;
pub const MAX_PAGE_SIZE: usize = 50;
const MAX_OFFSET: usize = 10_000;
const MAX_OWNER_LENGTH: usize = 2048;
const MAX_CURSOR_LENGTH: usize = 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct YoutubeChannelVideosPage {
    pub channel_id: String,
    pub title: String,
    pub url: String,
    pub tracks: Vec<Track>,
    pub next_cursor: Option<String>,
    pub complete: bool,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Cursor {
    version: u8,
    channel_id: String,
    offset: usize,
    limit: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Owner {
    Id(String),
    Handle(String),
}

fn valid_channel_id(id: &str) -> bool {
    id.len() == 24
        && id.starts_with("UC")
        && id[2..]
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn valid_handle_segment(value: &str) -> bool {
    let Some(handle) = value.strip_prefix('@') else {
        return false;
    };
    !handle.is_empty()
        && handle.len() <= 100
        && handle
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

fn normalize_owner(raw: &str) -> Result<Owner, String> {
    if raw.trim() != raw {
        return Err("YouTube channel owner is invalid".into());
    }
    if valid_channel_id(raw) {
        return Ok(Owner::Id(raw.to_owned()));
    }
    if raw.len() > MAX_OWNER_LENGTH || raw.is_empty() || raw.chars().any(char::is_control) {
        return Err("YouTube channel owner is invalid".into());
    }
    let parsed = url::Url::parse(raw).map_err(|_| "YouTube channel owner URL is invalid")?;
    if parsed.scheme() != "https"
        || parsed.host_str() != Some("www.youtube.com")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err("YouTube channel owner must use a safe www.youtube.com HTTPS URL".into());
    }
    let path = parsed
        .path_segments()
        .ok_or("YouTube channel URL path is invalid")?
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>();
    match path.as_slice() {
        ["channel", id] | ["channel", id, "videos"] if valid_channel_id(id) => {
            Ok(Owner::Id((*id).to_owned()))
        }
        [handle] | [handle, "videos"] if valid_handle_segment(handle) => {
            Ok(Owner::Handle((*handle).to_owned()))
        }
        _ => Err("YouTube channel URL must identify a channel ID or @handle".into()),
    }
}

fn encode_cursor(channel_id: &str, offset: usize, limit: usize) -> Result<String, String> {
    if !valid_channel_id(channel_id) || offset == 0 || offset > MAX_OFFSET.saturating_sub(limit) {
        return Err("YouTube channel cursor bounds are invalid".into());
    }
    let value = Cursor {
        version: 1,
        channel_id: channel_id.to_owned(),
        offset,
        limit,
    };
    let bytes =
        serde_json::to_vec(&value).map_err(|_| "Could not encode YouTube channel cursor")?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

fn decode_cursor(
    raw: Option<&str>,
    channel_id: Option<&str>,
    requested_limit: usize,
) -> Result<(usize, Option<String>), String> {
    let Some(raw) = raw else { return Ok((0, None)) };
    if raw.is_empty() || raw.len() > MAX_CURSOR_LENGTH {
        return Err("YouTube channel cursor is invalid".into());
    }
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(raw)
        .map_err(|_| "YouTube channel cursor is invalid")?;
    let cursor: Cursor =
        serde_json::from_slice(&bytes).map_err(|_| "YouTube channel cursor is invalid")?;
    if cursor.version != 1
        || !valid_channel_id(&cursor.channel_id)
        || cursor.offset == 0
        || cursor.offset > MAX_OFFSET.saturating_sub(requested_limit)
        || !(1..=MAX_PAGE_SIZE).contains(&cursor.limit)
        || cursor.limit != requested_limit
        || channel_id.is_some_and(|expected| expected != cursor.channel_id)
    {
        return Err("YouTube channel cursor does not match this channel page".into());
    }
    Ok((cursor.offset, Some(cursor.channel_id)))
}

fn owner_page_url(owner: &Owner) -> String {
    match owner {
        Owner::Id(id) => format!("https://www.youtube.com/channel/{id}/videos"),
        Owner::Handle(handle) => format!("https://www.youtube.com/{handle}/videos"),
    }
}

fn safe_channel_url(value: &str) -> Option<String> {
    let parsed = url::Url::parse(value).ok()?;
    if parsed.scheme() != "https"
        || parsed.host_str() != Some("www.youtube.com")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }
    let path = parsed
        .path_segments()?
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    match path.as_slice() {
        ["channel", id] if valid_channel_id(id) => {
            Some(format!("https://www.youtube.com/channel/{id}"))
        }
        _ => None,
    }
}

fn optional_metadata_string<'a>(root: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    match root.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value)),
        Some(_) => Err(format!("yt-dlp returned invalid YouTube {key} metadata")),
    }
}

fn verify_channel_handle(root: &Value, requested: &str, channel_id: &str) -> Result<(), String> {
    let webpage_owner =
        optional_metadata_string(root, "webpage_url")?.and_then(|page| normalize_owner(page).ok());
    let matches_page = match webpage_owner {
        Some(Owner::Handle(handle)) => handle.eq_ignore_ascii_case(requested),
        Some(Owner::Id(id)) => id == channel_id,
        None => false,
    };
    if !matches_page {
        return Err("YouTube channel response did not match the requested channel URL".into());
    }

    // The listing can echo the requested URL while redirecting to another channel.
    let uploader_id = optional_metadata_string(root, "uploader_id")?;
    let uploader_owner = optional_metadata_string(root, "uploader_url")?
        .map(normalize_owner)
        .transpose()?;
    let uploader_id_matches_handle =
        uploader_id.is_some_and(|id| id.eq_ignore_ascii_case(requested));
    let uploader_url_matches_handle = matches!(&uploader_owner, Some(Owner::Handle(handle)) if handle.eq_ignore_ascii_case(requested));
    if (uploader_id.is_some_and(|id| id != channel_id) && !uploader_id_matches_handle)
        || match uploader_owner {
            Some(Owner::Id(id)) => id != channel_id,
            Some(Owner::Handle(_)) => !uploader_url_matches_handle,
            None => false,
        }
    {
        return Err("YouTube returned a different channel for this handle. Check the handle or use the channel ID.".into());
    }
    if !uploader_id_matches_handle && !uploader_url_matches_handle {
        return Err("YouTube did not confirm this channel handle. Open the channel by ID.".into());
    }
    Ok(())
}

fn parse_root(
    raw: &str,
    owner: &Owner,
    expected_channel_id: Option<&str>,
    offset: usize,
    limit: usize,
) -> Result<YoutubeChannelVideosPage, String> {
    if raw.len() > 8 * 1024 * 1024 {
        return Err("YouTube channel listing exceeded the response limit".into());
    }
    let root: Value =
        serde_json::from_str(raw).map_err(|_| "yt-dlp returned malformed YouTube channel data")?;
    let channel_id_value = optional_metadata_string(&root, "channel_id")?;
    let id_value = optional_metadata_string(&root, "id")?;
    for value in [channel_id_value, id_value].into_iter().flatten() {
        if !valid_channel_id(value) {
            return Err("yt-dlp did not return a valid YouTube channel ID".into());
        }
    }
    if channel_id_value
        .zip(id_value)
        .is_some_and(|(channel_id, id)| channel_id != id)
    {
        return Err("YouTube channel response identity is inconsistent".into());
    }
    let channel_id = channel_id_value
        .or(id_value)
        .ok_or("yt-dlp did not return a valid YouTube channel ID")?;
    if matches!(owner, Owner::Id(expected) if expected != channel_id)
        || expected_channel_id.is_some_and(|expected| expected != channel_id)
    {
        return Err("YouTube channel response did not match the requested channel".into());
    }
    if optional_metadata_string(&root, "availability")? != Some("public") {
        return Err("YouTube channel response is not confirmed public".into());
    }
    if let Owner::Handle(requested) = owner {
        verify_channel_handle(&root, requested, channel_id)?;
    }
    if let Some(channel_url) = optional_metadata_string(&root, "channel_url")? {
        let canonical = safe_channel_url(channel_url)
            .ok_or("yt-dlp returned an invalid YouTube channel URL")?;
        if canonical != format!("https://www.youtube.com/channel/{channel_id}") {
            return Err("YouTube channel response identity is inconsistent".into());
        }
    }
    let title = root
        .get("channel")
        .and_then(Value::as_str)
        .or_else(|| root.get("uploader").and_then(Value::as_str))
        .filter(|title| !title.trim().is_empty() && title.len() <= 512)
        .ok_or("yt-dlp did not return a valid YouTube channel title")?
        .to_owned();
    let entries = root
        .get("entries")
        .and_then(Value::as_array)
        .ok_or("yt-dlp did not return YouTube channel entries")?;
    if entries.len() > limit + 1 {
        return Err("yt-dlp returned too many YouTube channel entries".into());
    }
    let has_more = entries.len() > limit;
    // One malformed entry (a bad id or title, another channel's video) is skipped and counted; it must not
    // make the whole page fail.
    let mut skipped = 0usize;
    let tracks = entries
        .iter()
        .take(limit)
        .enumerate()
        .filter_map(|(index, entry)| {
            match parse_entry(entry, channel_id, &title, offset + index + 1) {
                Ok(track) => Some(track),
                Err(_) => {
                    skipped += 1;
                    None
                }
            }
        })
        .collect::<Vec<_>>();
    // A page where every entry is unreadable is bad provider output, not a channel with a few odd videos.
    if tracks.is_empty() && skipped > 0 {
        return Err("YouTube returned channel entries that could not be read".into());
    }
    let next_cursor = if has_more {
        Some(encode_cursor(
            channel_id,
            offset
                .checked_add(limit)
                .ok_or("YouTube channel offset overflow")?,
            limit,
        )?)
    } else {
        None
    };
    Ok(YoutubeChannelVideosPage {
        channel_id: channel_id.to_owned(),
        title,
        url: format!("https://www.youtube.com/channel/{channel_id}"),
        tracks,
        complete: !has_more,
        next_cursor,
        warnings: if skipped == 0 {
            Vec::new()
        } else {
            vec![format!(
                "{skipped} {} could not be read and {} left out",
                if skipped == 1 { "video" } else { "videos" },
                if skipped == 1 { "was" } else { "were" }
            )]
        },
    })
}

fn parse_entry(
    entry: &Value,
    channel_id: &str,
    channel_title: &str,
    position: usize,
) -> Result<Track, String> {
    let id = entry
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| {
            id.len() == 11
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        })
        .ok_or("YouTube channel entry has an invalid video ID")?;
    let title = entry
        .get("title")
        .and_then(Value::as_str)
        .filter(|title| {
            !title.trim().is_empty() && title.len() <= 512 && !title.chars().any(char::is_control)
        })
        .ok_or("YouTube channel entry has an invalid video title")?;
    match entry.get("channel_id") {
        None | Some(Value::Null) => {}
        Some(Value::String(value)) if value == channel_id => {}
        Some(Value::String(_)) => {
            return Err("YouTube channel entry belongs to a different channel".into())
        }
        Some(_) => return Err("YouTube channel entry has invalid channel metadata".into()),
    }
    let upcoming = entry["live_status"].as_str() == Some("is_upcoming");
    let duration = match entry.get("duration") {
        None | Some(Value::Null) => None,
        // A duration that is not a number, or is outside 0..=24 h (a stream archive), is unknown, not an error.
        Some(value) => value
            .as_f64()
            .filter(|seconds| seconds.is_finite() && *seconds > 0.0 && *seconds <= 86_400.0),
    };
    // Derive the artwork URL from the already-validated video ID. This avoids
    // trusting arbitrary thumbnail URLs from provider metadata while ensuring
    // flat listings without embedded thumbnail rows still show the upload art.
    let artwork = Some(format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg"));
    let uploader = entry
        .get("channel")
        .or_else(|| entry.get("uploader"))
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty() && value.len() <= 512);
    let video_url = format!("https://www.youtube.com/watch?v={id}");
    Ok(Track {
        id: format!("youtube:{id}"),
        provider: "youtube".into(),
        provider_id: id.to_owned(),
        source_url: video_url.clone(),
        // Direct uploads cannot establish the performer/recording credit.
        artist: String::new(),
        title: title.to_owned(),
        duration_seconds: if upcoming { None } else { duration },
        artwork_url: artwork,
        provenance: json!({
            "sourceKind": "youtubeChannelUpload",
            "playbackMode": "source",
            "identity": "direct YouTube upload; recording artist unverified",
            "uploaderChannelId": channel_id,
            "uploaderChannelTitle": channel_title,
            "uploaderName": uploader,
            "youtubeUpcoming": upcoming,
            "youtubeUpcomingObservedAt": upcoming.then(|| chrono::Utc::now().timestamp()),
            "position": position,
            "remoteUrl": video_url,
        }),
        ..Track::default()
    })
}

pub async fn browse_youtube_channel_videos(
    owner_id: &str,
    cursor: Option<&str>,
    limit: Option<usize>,
    settings: &crate::models::Settings,
) -> Result<YoutubeChannelVideosPage, String> {
    let _slot = acquisition::guest_listing_slot().await;
    let limit = limit.unwrap_or(DEFAULT_PAGE_SIZE);
    if !(1..=MAX_PAGE_SIZE).contains(&limit) {
        return Err("YouTube channel page size must be between 1 and 50".into());
    }
    let owner = normalize_owner(owner_id)?;
    let expected_id = match owner {
        Owner::Id(ref id) => Some(id.as_str()),
        _ => None,
    };
    let (offset, cursor_channel_id) = decode_cursor(cursor, expected_id, limit)?;
    let bound_channel_id = expected_id.or(cursor_channel_id.as_deref());
    let input_url = owner_page_url(&owner);
    let mut args = acquisition::base_args(settings);
    args.extend([
        "--no-warnings".into(),
        "--no-progress".into(),
        "--skip-download".into(),
        "--flat-playlist".into(),
        "--dump-single-json".into(),
        "--playlist-start".into(),
        offset
            .checked_add(1)
            .ok_or("YouTube channel offset overflow")?
            .to_string(),
        "--playlist-end".into(),
        offset
            .checked_add(limit)
            .and_then(|value| value.checked_add(1))
            .ok_or("YouTube channel offset overflow")?
            .to_string(),
        "--".into(),
        input_url,
    ]);
    let raw = acquisition::fetch_public_youtube_listing(settings, args, Duration::from_secs(35))
        .await
        .map_err(|_| "Public YouTube channel listing failed or timed out".to_owned())?;
    parse_root(&raw, &owner, bound_channel_id, offset, limit)
}

/// Lists YouTube's own shelves (Liked, Watch later, Music likes, Episodes): they only mean something to
/// the signed-in account, so the public reader never asks for them.
const ACCOUNT_SHELVES: [&str; 4] = ["LL", "WL", "LM", "SE"];
const PLAYLIST_PAGE_SIZE: usize = 50;

/// A guest asking for the same page again within a minute gets it without another yt-dlp run.
static GUEST_PAGES: std::sync::Mutex<Vec<(String, std::time::Instant, RemotePlaylistBrowsePage)>> =
    std::sync::Mutex::new(Vec::new());

fn cached_guest_page(key: &str) -> Option<RemotePlaylistBrowsePage> {
    if !burrata_store::storage::is_guest_call() {
        return None;
    }
    let pages = GUEST_PAGES.lock().ok()?;
    pages
        .iter()
        .find(|(at, since, _)| at == key && since.elapsed().as_secs() < 60)
        .map(|(_, _, page)| page.clone())
}

fn keep_guest_page(key: String, page: &RemotePlaylistBrowsePage) {
    if !burrata_store::storage::is_guest_call() {
        return;
    }
    if let Ok(mut pages) = GUEST_PAGES.lock() {
        pages.retain(|(at, since, _)| *at != key && since.elapsed().as_secs() < 60);
        if pages.len() >= 16 {
            pages.remove(0);
        }
        pages.push((key, std::time::Instant::now(), page.clone()));
    }
}

/// One page of a **public** playlist (or an unlisted one, by its link), read by yt-dlp with no cookies,
/// configuration or account (`base_args`). A private playlist is not readable this way, so this is what a
/// web guest without the host's YouTube grant gets.
pub async fn browse_public_youtube_playlist(
    reference: &str,
    cursor: Option<&str>,
    settings: &crate::models::Settings,
) -> Result<RemotePlaylistBrowsePage, String> {
    let (playlist_id, offset) = public_playlist_request(reference, cursor)?;
    let key = format!("{playlist_id}:{offset}");
    if let Some(page) = cached_guest_page(&key) {
        return Ok(page);
    }
    let _slot = acquisition::guest_listing_slot().await;
    let mut args = acquisition::base_args(settings);
    args.extend([
        "--no-warnings".into(),
        "--no-progress".into(),
        "--skip-download".into(),
        "--flat-playlist".into(),
        "--dump-single-json".into(),
        "--playlist-start".into(),
        (offset + 1).to_string(),
        "--playlist-end".into(),
        (offset + PLAYLIST_PAGE_SIZE + 1).to_string(),
        "--".into(),
        format!("https://www.youtube.com/playlist?list={playlist_id}"),
    ]);
    let raw = acquisition::fetch_public_youtube_listing(settings, args, Duration::from_secs(35))
        .await
        .map_err(|_| "This YouTube playlist is not public or could not be read".to_owned())?;
    let page = parse_public_playlist(&raw, &playlist_id, offset)?;
    keep_guest_page(key, &page);
    Ok(page)
}

/// A pasted playlist page address (not a video inside a playlist).
pub(crate) fn is_youtube_playlist_link(value: &str) -> bool {
    url::Url::parse(value.trim()).is_ok_and(|url| {
        url.scheme() == "https"
            && url.path() == "/playlist"
            && public_playlist_request(value.trim(), None).is_ok()
    })
}

fn public_playlist_request(
    reference: &str,
    cursor: Option<&str>,
) -> Result<(String, usize), String> {
    let id = crate::remote_playlists::normalize_playlist_reference("youtube", reference)?;
    if !(10..=80).contains(&id.len()) || ACCOUNT_SHELVES.contains(&id.as_str()) {
        return Err("This is not a public YouTube playlist".into());
    }
    let offset = match cursor.filter(|cursor| !cursor.is_empty()) {
        None => 0,
        Some(cursor) => cursor
            .strip_prefix("public:")
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|offset| *offset <= MAX_OFFSET)
            .ok_or("Invalid playlist cursor")?,
    };
    Ok((id, offset))
}

/// Whether the channel is known to be the performer: a Topic, VEVO or "Official" channel, or one the
/// caption itself names ("Band - Song" on Band's channel). Any other uploader may be anybody.
fn channel_is_the_artist(title: &str, channel: &str) -> bool {
    use burrata_core::{youtube_display_artist as display, youtube_title_parse as caption};
    matches!(
        caption::classify_channel(channel),
        caption::ChannelKind::Topic(_) | caption::ChannelKind::OfficialArtist(_)
    ) || display::decide(&display::parse_display(title, channel), &[]).is_some()
}

fn parse_public_playlist(
    raw: &str,
    playlist_id: &str,
    offset: usize,
) -> Result<RemotePlaylistBrowsePage, String> {
    if raw.len() > 8 * 1024 * 1024 {
        return Err("YouTube playlist listing exceeded the response limit".into());
    }
    let root: Value =
        serde_json::from_str(raw).map_err(|_| "yt-dlp returned malformed playlist data")?;
    if root["id"].as_str() != Some(playlist_id) {
        return Err("YouTube returned a different playlist".into());
    }
    let visibility = match root["availability"].as_str() {
        None => None,
        Some(value @ ("public" | "unlisted")) => Some(value.to_owned()),
        Some(_) => return Err("This YouTube playlist is not public".into()),
    };
    let entries = root["entries"]
        .as_array()
        .ok_or("yt-dlp returned no playlist entries")?;
    let text = |value: &Value| {
        value
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty() && !text.chars().any(char::is_control))
            .map(|text| text.chars().take(512).collect::<String>())
    };
    let tracks = entries
        .iter()
        .take(PLAYLIST_PAGE_SIZE)
        .enumerate()
        .filter_map(|(index, entry)| {
            let id = entry["id"].as_str().filter(|id| {
                id.len() == 11
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            })?;
            let title = text(&entry["title"])
                .filter(|title| title != "[Private video]" && title != "[Deleted video]")?;
            let channel = text(&entry["channel"])
                .or_else(|| text(&entry["uploader"]))
                .unwrap_or_default();
            let artist = channel
                .strip_suffix(" - Topic")
                .unwrap_or(&channel)
                .to_owned();
            let position = offset + index + 1;
            let url = format!("https://www.youtube.com/watch?v={id}");
            let mut provenance = json!({
                "sourceKind": "youtubePublicPlaylist",
                "playbackMode": "source",
                "remoteEntryId": format!("{playlist_id}_{position}"),
                "position": position,
                "positionScope": "playlist",
                "remoteUrl": url,
            });
            // The library treats these two fields as "not an artist", so a channel that is one gets neither.
            if !channel.is_empty() && !channel_is_the_artist(&title, &channel) {
                provenance["artistSource"] = json!("uploader");
                provenance["channelName"] = json!(channel);
            }
            Some(Track {
                id: format!("youtube:{id}"),
                provider: "youtube".into(),
                provider_id: id.to_owned(),
                source_url: url.clone(),
                artist,
                title,
                duration_seconds: entry["duration"].as_f64().filter(|seconds| {
                    seconds.is_finite() && *seconds > 0.0 && *seconds <= 86_400.0
                }),
                artwork_url: Some(format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")),
                provenance,
                ..Track::default()
            })
        })
        .collect::<Vec<_>>();
    let next_cursor = (entries.len() > PLAYLIST_PAGE_SIZE
        && offset + PLAYLIST_PAGE_SIZE <= MAX_OFFSET)
        .then(|| format!("public:{}", offset + PLAYLIST_PAGE_SIZE));
    Ok(RemotePlaylistBrowsePage {
        write_capabilities: None,
        provider: "youtube".into(),
        playlist_id: playlist_id.to_owned(),
        url: format!("https://www.youtube.com/playlist?list={playlist_id}"),
        title: text(&root["title"]),
        owner_id: None,
        owner_name: text(&root["channel"]).or_else(|| text(&root["uploader"])),
        owner_url: None,
        visibility,
        account_id: None,
        can_edit: false,
        total: None,
        complete: next_cursor.is_none(),
        next_cursor,
        tracks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(entries: Value) -> String {
        json!({
            "id":"UC8TZwtZ17WKFJSmwTZQpBTA",
            "channel":"MAJ",
            "channel_id":"UC8TZwtZ17WKFJSmwTZQpBTA",
            "title":"MAJ - Videos",
            "availability":"public",
            "channel_url":"https://www.youtube.com/channel/UC8TZwtZ17WKFJSmwTZQpBTA",
            "webpage_url":"https://www.youtube.com/@MyAnalogJournal/videos",
            "uploader_id":"@MyAnalogJournal",
            "entries":entries,
        })
        .to_string()
    }

    #[test]
    fn resolves_safe_channel_urls_and_rejects_unsafe_owners() {
        assert_eq!(
            normalize_owner("UC8TZwtZ17WKFJSmwTZQpBTA"),
            Ok(Owner::Id("UC8TZwtZ17WKFJSmwTZQpBTA".into()))
        );
        assert!(normalize_owner("https://www.youtube.com/@MyAnalogJournal/videos").is_ok());
        assert_eq!(
            normalize_owner("https://www.youtube.com/channel/UC8TZwtZ17WKFJSmwTZQpBTA/videos"),
            normalize_owner("UC8TZwtZ17WKFJSmwTZQpBTA"),
        );
        for value in [
            "http://www.youtube.com/@x",
            "https://youtube.com/@x",
            "https://www.youtube.com/@x?x=1",
            "https://www.youtube.com/watch?v=abc",
        ] {
            assert!(normalize_owner(value).is_err(), "{value}");
        }
    }

    #[test]
    fn rejects_unrelated_channel_even_when_listing_echoes_the_requested_route() {
        let mut value: Value = serde_json::from_str(&root(json!([]))).unwrap();
        let owner = normalize_owner("https://www.youtube.com/@PureHouseMusic/videos").unwrap();
        value["channel_id"] = json!("UCQRinDihvyVgXhh2lqICsPw");
        value["id"] = value["channel_id"].clone();
        value["channel_url"] = json!("https://www.youtube.com/channel/UCQRinDihvyVgXhh2lqICsPw");
        value["webpage_url"] = json!("https://www.youtube.com/@PureHouseMusic/videos");
        value["uploader_id"] = json!("@loolfick");
        value["uploader_url"] = json!("https://www.youtube.com/@loolfick");
        let error = parse_root(&value.to_string(), &owner, None, 0, 25).unwrap_err();
        assert!(error.contains("returned a different channel"));

        value.as_object_mut().unwrap().remove("uploader_id");
        value.as_object_mut().unwrap().remove("uploader_url");
        assert!(parse_root(&value.to_string(), &owner, None, 0, 25).is_err());

        let owner =
            normalize_owner("https://www.youtube.com/channel/UC8TZwtZ17WKFJSmwTZQpBTA/videos")
                .unwrap();
        value["webpage_url"] =
            json!("https://www.youtube.com/channel/UC8TZwtZ17WKFJSmwTZQpBTA/videos");
        assert!(parse_root(&value.to_string(), &owner, None, 0, 25).is_err());
    }

    #[test]
    fn accepts_verified_handle_case_variants_and_rejects_conflicting_fields() {
        let captured = include_str!("../tests/fixtures/youtube-channel-maj-handle.json");
        let mut value: Value = serde_json::from_str(captured).unwrap();
        let owner = normalize_owner("https://www.youtube.com/@myanalogjournal").unwrap();
        assert!(parse_root(captured, &owner, None, 0, 25).is_ok());
        value["uploader_id"] = value["channel_id"].clone();
        assert!(parse_root(&value.to_string(), &owner, None, 0, 25).is_ok());
        value["uploader_id"] = json!("@OtherChannel");
        assert!(parse_root(&value.to_string(), &owner, None, 0, 25).is_err());
    }

    #[test]
    fn parses_direct_upload_without_claiming_uploader_as_artist() {
        let page = parse_root(
            &root(
                json!([{"id":"s6G2q4zNDuk","title":"Dub session","channel":"MAJ","duration":2836}]),
            ),
            &normalize_owner("https://www.youtube.com/@MyAnalogJournal/videos").unwrap(),
            None,
            0,
            25,
        )
        .unwrap();
        let track = &page.tracks[0];
        assert_eq!(track.id, "youtube:s6G2q4zNDuk");
        assert_eq!(track.provider_id, "s6G2q4zNDuk");
        assert_eq!(track.artist, "");
        assert_eq!(
            track.artwork_url.as_deref(),
            Some("https://i.ytimg.com/vi/s6G2q4zNDuk/hqdefault.jpg")
        );
        assert_eq!(track.provenance["uploaderName"], "MAJ");
        assert_eq!(track.provenance["sourceKind"], "youtubeChannelUpload");
        assert!(page.complete && page.next_cursor.is_none());
    }

    #[test]
    fn an_odd_duration_is_unknown_and_one_bad_entry_does_not_fail_the_page() {
        let owner = normalize_owner("UC8TZwtZ17WKFJSmwTZQpBTA").unwrap();
        let entries = json!([
            {"id":"aaaaaaaaaaa","title":"Normal","duration":300},
            // A stream archive longer than 24 hours, a string, a negative number and an object: all unknown.
            {"id":"bbbbbbbbbbb","title":"Long archive","duration":100000},
            {"id":"ccccccccccc","title":"Text duration","duration":"1:02:03"},
            {"id":"ddddddddddd","title":"Negative","duration":-5},
            {"id":"eeeeeeeeeee","title":"Object","duration":{"a":1}},
            // Bad entries are skipped: a short id, an empty title, another channel's video.
            {"id":"short","title":"Bad id","duration":10},
            {"id":"fffffffffff","title":"  ","duration":10},
            {"id":"ggggggggggg","title":"Elsewhere","channel_id":"UCQRinDihvyVgXhh2lqICsPw"},
            {"id":"hhhhhhhhhhh","title":"Last good","duration":61}
        ]);
        let page = parse_root(
            &root(entries),
            &owner,
            Some("UC8TZwtZ17WKFJSmwTZQpBTA"),
            0,
            25,
        )
        .unwrap();
        let shown: Vec<(&str, Option<f64>)> = page
            .tracks
            .iter()
            .map(|t| (t.title.as_str(), t.duration_seconds))
            .collect();
        assert_eq!(
            shown,
            [
                ("Normal", Some(300.0)),
                ("Long archive", None),
                ("Text duration", None),
                ("Negative", None),
                ("Object", None),
                ("Last good", Some(61.0)),
            ]
        );
        assert_eq!(
            page.warnings,
            ["3 videos could not be read and were left out"]
        );
        assert!(page.complete);
    }

    #[test]
    fn upcoming_channel_upload_keeps_the_provider_schedule_flag() {
        let id = "UCGBpxWJr9FNOcFYA5GkKrMg";
        let track = parse_entry(
            &json!({"id":"obKEphN9qSA","title":"Scheduled set","live_status":"is_upcoming","duration":3491}),
            id, "Boiler Room", 1,
        ).unwrap();
        assert_eq!(track.provenance["youtubeUpcoming"], true);
        assert_eq!(track.id, "youtube:obKEphN9qSA");
        assert_eq!(track.duration_seconds, None);
    }

    #[test]
    fn parses_captured_public_uc_and_handle_listings() {
        let channel_id = "UC8TZwtZ17WKFJSmwTZQpBTA";
        let id_page = parse_root(
            include_str!("../tests/fixtures/youtube-channel-maj-uc.json"),
            &Owner::Id(channel_id.into()),
            Some(channel_id),
            0,
            25,
        )
        .unwrap();
        let handle_owner =
            normalize_owner("https://www.youtube.com/@MyAnalogJournal/videos").unwrap();
        let handle_page = parse_root(
            include_str!("../tests/fixtures/youtube-channel-maj-handle.json"),
            &handle_owner,
            None,
            0,
            25,
        )
        .unwrap();

        for page in [&id_page, &handle_page] {
            assert_eq!(page.channel_id, channel_id);
            assert_eq!(page.title, "MAJ");
            assert_eq!(page.tracks.len(), 5);
            assert!(page.complete && page.next_cursor.is_none());
            let first = &page.tracks[0];
            assert_eq!(first.id, "youtube:s6G2q4zNDuk");
            assert_eq!(first.provider_id, "s6G2q4zNDuk");
            assert_eq!(first.title, "Dub, Dancehall & Lovers Rock with Vanilla");
            assert_eq!(first.artist, "");
            assert_eq!(
                first.artwork_url.as_deref(),
                Some("https://i.ytimg.com/vi/s6G2q4zNDuk/hqdefault.jpg")
            );
            assert_eq!(
                first.source_url,
                "https://www.youtube.com/watch?v=s6G2q4zNDuk"
            );
        }
    }

    #[test]
    fn valid_empty_is_complete_and_malformed_or_wrong_owner_is_error() {
        let owner = normalize_owner("https://www.youtube.com/@MyAnalogJournal/videos").unwrap();
        let page = parse_root(&root(json!([])), &owner, None, 0, 25).unwrap();
        assert!(page.tracks.is_empty() && page.complete && page.next_cursor.is_none());
        let private = root(json!([])).replace(
            "\"availability\":\"public\"",
            "\"availability\":\"private\"",
        );
        assert!(parse_root(&private, &owner, None, 0, 25).is_err());
        assert!(parse_root("{}", &owner, None, 0, 25).is_err());
        assert!(parse_root(
            &root(json!([{"id":"bad","title":"bad"}])),
            &owner,
            None,
            0,
            25
        )
        .is_err());
        assert!(parse_root(
            &root(json!([])),
            &owner,
            Some("UCBJycsmduvYEL83R_U4JriQ"),
            0,
            25
        )
        .is_err());
    }

    #[test]
    fn rejects_conflicting_or_malformed_channel_identity_metadata() {
        let owner = normalize_owner("https://www.youtube.com/@MyAnalogJournal/videos").unwrap();
        let captured = include_str!("../tests/fixtures/youtube-channel-maj-handle.json");
        let mut value: Value = serde_json::from_str(captured).unwrap();

        value["id"] = json!("UCBJycsmduvYEL83R_U4JriQ");
        assert!(parse_root(&value.to_string(), &owner, None, 0, 25).is_err());
        value["id"] = json!("UC8TZwtZ17WKFJSmwTZQpBTA");
        value["channel_id"] = json!(7);
        assert!(parse_root(&value.to_string(), &owner, None, 0, 25).is_err());

        value["channel_id"] = json!("UC8TZwtZ17WKFJSmwTZQpBTA");
        value["channel_url"] = json!(7);
        assert!(parse_root(&value.to_string(), &owner, None, 0, 25).is_err());
        value["channel_url"] = json!("https://www.youtube.com/@MyAnalogJournal");
        assert!(parse_root(&value.to_string(), &owner, None, 0, 25).is_err());
        value["channel_url"] = json!("https://www.youtube.com/channel/UCBJycsmduvYEL83R_U4JriQ");
        assert!(parse_root(&value.to_string(), &owner, None, 0, 25).is_err());

        value["channel_url"] = json!("https://www.youtube.com/channel/UC8TZwtZ17WKFJSmwTZQpBTA");
        value["webpage_url"] = json!(7);
        assert!(parse_root(&value.to_string(), &owner, None, 0, 25).is_err());
        value["webpage_url"] = json!("https://www.youtube.com/@OtherChannel/videos");
        assert!(parse_root(&value.to_string(), &owner, None, 0, 25).is_err());
    }

    #[test]
    fn accepts_absent_optional_metadata_for_canonical_id_owner() {
        let mut value: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/youtube-channel-maj-uc.json"
        ))
        .unwrap();
        value.as_object_mut().unwrap().remove("channel_id");
        value.as_object_mut().unwrap().remove("channel_url");
        value.as_object_mut().unwrap().remove("webpage_url");
        let page = parse_root(
            &value.to_string(),
            &Owner::Id("UC8TZwtZ17WKFJSmwTZQpBTA".into()),
            Some("UC8TZwtZ17WKFJSmwTZQpBTA"),
            0,
            25,
        )
        .unwrap();
        assert_eq!(page.tracks.len(), 5);

        value.as_object_mut().unwrap().remove("availability");
        assert!(parse_root(
            &value.to_string(),
            &Owner::Id("UC8TZwtZ17WKFJSmwTZQpBTA".into()),
            Some("UC8TZwtZ17WKFJSmwTZQpBTA"),
            0,
            25,
        )
        .is_err());
        value["availability"] = json!(7);
        assert!(parse_root(
            &value.to_string(),
            &Owner::Id("UC8TZwtZ17WKFJSmwTZQpBTA".into()),
            Some("UC8TZwtZ17WKFJSmwTZQpBTA"),
            0,
            25,
        )
        .is_err());
    }

    #[test]
    fn rejects_wrong_typed_entry_channel_id_but_allows_null_metadata() {
        let owner = normalize_owner("https://www.youtube.com/@MyAnalogJournal/videos").unwrap();
        let mut value: Value = serde_json::from_str(&root(json!([{
            "id":"s6G2q4zNDuk",
            "title":"Upload",
            "channel_id":null,
        }])))
        .unwrap();
        assert!(parse_root(&value.to_string(), &owner, None, 0, 25).is_ok());
        value["entries"][0]["channel_id"] = json!(7);
        assert!(parse_root(&value.to_string(), &owner, None, 0, 25).is_err());
    }

    #[test]
    fn cursor_binds_channel_and_page_size_and_more_always_has_cursor() {
        let owner = normalize_owner("https://www.youtube.com/@MyAnalogJournal/videos").unwrap();
        let entries = (0..3)
            .map(|i| json!({"id":format!("abcdefghij{i}"),"title":"Upload"}))
            .collect::<Vec<_>>();
        let page = parse_root(&root(json!(entries)), &owner, None, 0, 2).unwrap();
        assert!(!page.complete);
        let next = page.next_cursor.unwrap();
        assert_eq!(
            decode_cursor(Some(&next), Some("UC8TZwtZ17WKFJSmwTZQpBTA"), 2)
                .unwrap()
                .0,
            2
        );
        assert!(decode_cursor(Some(&next), Some("UCBJycsmduvYEL83R_U4JriQ"), 2).is_err());
        assert!(decode_cursor(Some(&next), Some("UC8TZwtZ17WKFJSmwTZQpBTA"), 3).is_err());
    }

    #[test]
    fn the_public_playlist_reader_takes_only_public_playlists() {
        let id = "PLfixturePublic1";
        for reference in [
            id,
            "https://music.youtube.com/playlist?list=PLfixturePublic1",
        ] {
            assert_eq!(public_playlist_request(reference, None), Ok((id.into(), 0)));
        }
        assert_eq!(
            public_playlist_request(id, Some("public:50")),
            Ok((id.into(), 50))
        );
        for (reference, cursor) in [
            ("LL", None),
            ("WL", None),
            ("https://www.youtube.com/playlist?list=LM", None),
            ("https://evil.example/playlist?list=PLfixturePublic1", None),
            (id, Some("yt-playlist-v2:abc")),
            (id, Some("public:999999")),
        ] {
            assert!(
                public_playlist_request(reference, cursor).is_err(),
                "{reference}"
            );
        }
        assert!(is_youtube_playlist_link(
            "https://www.youtube.com/playlist?list=PLfixturePublic1"
        ));
        for value in [
            "PLfixturePublic1",
            "boards of canada",
            "https://www.youtube.com/watch?v=abcdefghijk&list=PLfixturePublic1",
            "https://www.youtube.com/playlist?list=LL",
        ] {
            assert!(!is_youtube_playlist_link(value), "{value}");
        }
        let listing = |availability: &str| {
            json!({"id": id, "title": "Mix", "availability": availability, "channel": "Someone",
            "entries": [
                {"id": "abcdefghijk", "title": "Song", "channel": "Band - Topic", "duration": 61},
                {"id": "abcdefghijl", "title": "[Private video]"},
            ]})
            .to_string()
        };
        let page = parse_public_playlist(&listing("public"), id, 0).unwrap();
        assert_eq!(page.tracks.len(), 1);
        assert_eq!(page.tracks[0].id, "youtube:abcdefghijk");
        assert_eq!(page.tracks[0].artist, "Band");
        assert!(page.complete && !page.can_edit && page.account_id.is_none());
        assert!(page.tracks[0].provenance["artistSource"].is_null());
        assert!(parse_public_playlist(&listing("private"), id, 0).is_err());
        assert!(parse_public_playlist(&listing("needs_auth"), id, 0).is_err());
        assert!(parse_public_playlist(&listing("public"), "PLsomethingElse", 0).is_err());
    }

    #[test]
    fn a_public_playlist_says_when_the_artist_is_only_the_uploader() {
        let id = "PLfixturePublic1";
        let row = |title: &str, channel: &str| {
            let raw = json!({"id": id, "availability": "public", "entries": [
                {"id": "abcdefghijk", "title": title, "channel": channel},
            ]})
            .to_string();
            parse_public_playlist(&raw, id, 0).unwrap().tracks.remove(0)
        };
        for (title, channel) in [
            ("Winter Song Some Singer and Another Singer", "uploader1969"),
            ("Some Singer - Winter Song", "uploader1969"),
            ("Winter Song", "Example Records"),
        ] {
            let track = row(title, channel);
            assert_eq!(track.artist, channel);
            assert_eq!(track.provenance["artistSource"], "uploader", "{title}");
            assert_eq!(track.provenance["channelName"], channel);
        }
        for (title, channel, artist) in [
            ("Winter Song", "Some Singer - Topic", "Some Singer"),
            ("Winter Song", "SomeSingerVEVO", "SomeSingerVEVO"),
            (
                "Some Singer - Winter Song (Official Video)",
                "Some Singer",
                "Some Singer",
            ),
        ] {
            let track = row(title, channel);
            assert_eq!(track.artist, artist);
            assert!(track.provenance["artistSource"].is_null(), "{title}");
            assert!(track.provenance["channelName"].is_null(), "{title}");
        }
    }
}
