//! YouTube playlist reads and writes over the same Http seam and session as verification. The
//! account is re-verified before every operation (as the Node worker did), so a session that now
//! belongs to someone else never reads or edits anything. Edits are refused unless the playlist
//! was read back completely, matches the reviewed snapshot, and its header shows the signed-in
//! channel as owner with editing enabled.
use crate::http::Http;
use crate::keeper::VerifyError;
use crate::spotify_read::ReadError;
use crate::validate::YoutubeSession;
use crate::youtube_verify::{encode, percent_decode, session_for, verify, Kind, Session};
use serde_json::{json, Map, Value};
use std::collections::HashSet;

const ORIGIN: &str = "https://www.youtube.com";

fn err(code: &'static str, message: &str) -> ReadError {
    ReadError {
        code,
        message: message.to_owned(),
    }
}

fn from_verify(error: VerifyError) -> ReadError {
    match error {
        VerifyError::Rejected => err(
            "SIGN_IN_REQUIRED",
            "YouTube session expired or was denied. Use the existing session again.",
        ),
        VerifyError::Unavailable(reason) => ReadError {
            code: "PROVIDER_CHANGED",
            message: format!("Could not read from YouTube: {reason}"),
        },
    }
}

fn text(value: Option<&Value>) -> String {
    let Some(v) = value else { return String::new() };
    if let Some(runs) = v.get("runs").and_then(Value::as_array) {
        let joined: String = runs
            .iter()
            .filter_map(|r| r.get("text").and_then(Value::as_str))
            .collect();
        if !joined.is_empty() {
            return joined;
        }
    }
    v.get("simpleText")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

fn view_text(value: Option<&Value>) -> String {
    let Some(v) = value else { return String::new() };
    if let Some(s) = v.as_str() {
        return s.to_owned();
    }
    let t = text(Some(v));
    if !t.is_empty() {
        return t;
    }
    for candidate in [
        v.get("text").filter(|x| x.is_string()),
        v.get("content"),
        v.pointer("/dynamicTextViewModel/text/content"),
        v.pointer("/text/content"),
        v.pointer("/accessibility/accessibilityData/label"),
    ] {
        if let Some(s) = candidate.and_then(Value::as_str).filter(|s| !s.is_empty()) {
            return s.to_owned();
        }
    }
    String::new()
}

fn image(value: Option<&Value>) -> Option<String> {
    let v = value?;
    let rows = [
        v.get("thumbnails"),
        v.pointer("/musicThumbnailRenderer/thumbnail/thumbnails"),
        v.pointer("/thumbnail/thumbnails"),
        v.pointer("/thumbnailViewModel/image/sources"),
    ]
    .into_iter()
    .flatten()
    .find(|x| x.is_array())?;
    rows.as_array()?
        .last()?
        .get("url")?
        .as_str()
        .map(str::to_owned)
}

fn duration(value: &str) -> Option<u64> {
    let parts: Vec<&str> = value.split(':').collect();
    if !(2..=3).contains(&parts.len())
        || parts
            .iter()
            .any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let total = parts
        .iter()
        .try_fold(0u64, |t, p| p.parse::<u64>().ok().map(|n| t * 60 + n))?;
    (total > 0).then_some(total)
}

fn first_str(values: &[Option<&Value>]) -> Option<String> {
    values
        .iter()
        .flatten()
        .find_map(|v| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned))
}

fn children(value: &Value) -> Vec<&Value> {
    match value {
        Value::Object(map) => map.values().collect(),
        Value::Array(items) => items.iter().collect(),
        _ => Vec::new(),
    }
}

fn walk<'a>(value: &'a Value, depth: usize, visit: &mut dyn FnMut(&'a Value)) {
    if depth > 64 {
        return;
    }
    visit(value);
    for child in children(value) {
        walk(child, depth + 1, visit);
    }
}

fn is_playlist_id(id: &str) -> bool {
    (10..=80).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_video_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Playlists found anywhere in a library or channel page.
fn decode_playlists(root: &Value) -> Vec<Value> {
    let mut rows: Vec<Value> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push = |row: Value| {
        let id = row["id"].as_str().unwrap_or("").to_owned();
        if seen.insert(id) {
            rows.push(row);
        }
    };
    walk(root, 0, &mut |value| {
        if let Some(x) = value.get("lockupViewModel") {
            let metadata = x
                .pointer("/metadata/lockupMetadataViewModel")
                .or_else(|| x.get("lockupMetadataViewModel"))
                .cloned()
                .unwrap_or(Value::Null);
            let command = x
                .pointer("/rendererContext/commandContext/onTap/innertubeCommand")
                .cloned()
                .unwrap_or(Value::Null);
            let endpoint = command
                .get("browseEndpoint")
                .or_else(|| command.get("watchEndpoint"))
                .cloned()
                .unwrap_or(Value::Null);
            let id = first_str(&[
                x.get("contentId"),
                endpoint.get("browseId"),
                endpoint.get("playlistId"),
            ]);
            let kind = x
                .get("contentType")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase();
            let mut title = view_text(metadata.get("title"));
            if title.is_empty() {
                title = view_text(x.get("title"));
            }
            let rows_meta = metadata
                .pointer("/metadata/contentMetadataViewModel/metadataRows")
                .or_else(|| metadata.get("metadataRows"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let byline = rows_meta
                .first()
                .map(|row| {
                    row.get("metadataParts")
                        .and_then(Value::as_array)
                        .map(|parts| {
                            parts
                                .iter()
                                .map(|p| {
                                    view_text(Some(p.get("text").unwrap_or(p)))
                                        .trim()
                                        .to_owned()
                                })
                                .filter(|s| !s.is_empty())
                                .collect::<Vec<_>>()
                                .join(" • ")
                        })
                        .unwrap_or_default()
                })
                .unwrap_or_default();
            if let Some(id) = id {
                if !title.is_empty()
                    && (kind.contains("playlist") || id.starts_with("PL") || id.starts_with("VL"))
                {
                    let pid = id.trim_start_matches("VL").to_owned();
                    push(
                        json!({"id": pid, "kind": "playlist", "title": title, "subtitle": byline,
                        "url": format!("{ORIGIN}/playlist?list={pid}"),
                        "artworkUrl": image(x.get("contentImage").or_else(|| x.get("thumbnail"))),
                        "data": {"provider": "youtube", "playlistId": pid, "total": null}}),
                    );
                }
            }
        }
        for key in ["playlistRenderer", "gridPlaylistRenderer"] {
            if let Some(x) = value.get(key) {
                let id = first_str(&[
                    x.get("playlistId"),
                    x.pointer("/navigationEndpoint/watchEndpoint/playlistId"),
                ]);
                if let Some(id) = id {
                    let title = text(x.get("title"));
                    push(json!({"id": id, "kind": "playlist",
                        "title": if title.is_empty() { "Untitled playlist".to_owned() } else { title },
                        "subtitle": text(x.get("shortBylineText")),
                        "url": format!("{ORIGIN}/playlist?list={id}"),
                        "artworkUrl": image(x.pointer("/thumbnails/0")).or_else(|| image(x.get("thumbnail"))),
                        "data": {"provider": "youtube", "playlistId": id,
                                 "total": x.get("videoCount").and_then(|v| v.as_str().and_then(|s| s.parse::<u64>().ok()).or(v.as_u64())).filter(|n| *n > 0)}}));
                }
            }
        }
        if let Some(x) = value.get("musicTwoRowItemRenderer") {
            let endpoint = x
                .get("navigationEndpoint")
                .or_else(|| x.pointer("/title/runs/0/navigationEndpoint"));
            let id = endpoint.and_then(|e| {
                first_str(&[
                    e.pointer("/browseEndpoint/browseId"),
                    e.pointer("/watchEndpoint/playlistId"),
                ])
            });
            if let Some(id) = id.filter(|i| i.starts_with("VL") || i.starts_with("PL")) {
                let pid = id.trim_start_matches("VL").to_owned();
                push(
                    json!({"id": pid, "kind": "playlist", "title": text(x.get("title")), "subtitle": text(x.get("subtitle")),
                    "url": format!("{ORIGIN}/playlist?list={pid}"),
                    "artworkUrl": image(x.pointer("/thumbnailRenderer/musicThumbnailRenderer/thumbnail")),
                    "data": {"provider": "youtube", "playlistId": pid, "total": null}}),
                );
            }
        }
    });
    rows
}

fn next_token(root: &Value) -> Option<String> {
    fn go(value: &Value, in_continuation: bool, depth: usize) -> Option<String> {
        if depth > 64 {
            return None;
        }
        let map = value.as_object()?;
        if let Some(t) = value
            .pointer("/nextContinuationData/continuation")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
        {
            return Some(t.to_owned());
        }
        if in_continuation {
            if let Some(t) = value
                .pointer("/continuationCommand/token")
                .and_then(Value::as_str)
                .filter(|t| !t.is_empty())
            {
                return Some(t.to_owned());
            }
        }
        for path in [
            "/continuationItemRenderer/continuationEndpoint/continuationCommand/token",
            "/continuationItemViewModel/continuationCommand/innertubeCommand/continuationCommand/token",
        ] {
            if let Some(t) = value.pointer(path).and_then(Value::as_str).filter(|t| !t.is_empty()) {
                return Some(t.to_owned());
            }
        }
        for (key, child) in map {
            let next = in_continuation || key.to_lowercase().contains("continuation");
            if child.is_array() {
                for item in child.as_array().into_iter().flatten() {
                    if let Some(t) = go(item, next, depth + 1) {
                        return Some(t);
                    }
                }
            } else if let Some(t) = go(child, next, depth + 1) {
                return Some(t);
            }
        }
        None
    }
    go(root, false, 0)
}

fn recommended(value: &Value) -> bool {
    value
        .pointer("/playlistVideoRenderer/style")
        .and_then(Value::as_str)
        == Some("PLAYLIST_VIDEO_RENDERER_STYLE_RECOMMENDED_VIDEO")
}

/// The playlist's own entries in order. Only the page's contents and continuation appends are
/// searched, never the sidebar or header, and recommended videos are skipped.
fn playlist_entries(body: &Value) -> Vec<Value> {
    let mut roots: Vec<&Value> = Vec::new();
    for key in [
        "contents",
        "continuationContents",
        "onResponseReceivedActions",
        "onResponseReceivedEndpoints",
        "onResponseReceivedCommands",
    ] {
        if let Some(v) = body.get(key) {
            roots.push(v);
        }
    }
    let mut entries: Vec<Value> = Vec::new();
    fn visit(value: &Value, depth: usize, out: &mut Vec<Value>) {
        if depth > 64 || recommended(value) {
            return;
        }
        if let Some(x) = value.get("lockupViewModel") {
            let metadata = x
                .pointer("/metadata/lockupMetadataViewModel")
                .or_else(|| x.get("lockupMetadataViewModel"))
                .cloned()
                .unwrap_or(Value::Null);
            let command = x
                .pointer("/rendererContext/commandContext/onTap/innertubeCommand")
                .cloned()
                .unwrap_or(Value::Null);
            let endpoint = command.get("watchEndpoint").cloned().unwrap_or(Value::Null);
            let kind = x
                .get("contentType")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase();
            let track = first_str(&[x.get("contentId"), endpoint.get("videoId")]);
            let entry = first_str(&[
                endpoint.get("playlistSetVideoId"),
                endpoint.get("playlistItemId"),
            ]);
            let mut title = view_text(metadata.get("title"));
            if title.is_empty() {
                title = view_text(x.get("title"));
            }
            let rows = metadata
                .pointer("/metadata/contentMetadataViewModel/metadataRows")
                .or_else(|| metadata.get("metadataRows"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let parts: Vec<String> = rows
                .iter()
                .flat_map(|r| {
                    r.get("metadataParts")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default()
                })
                .map(|p| view_text(Some(p.get("text").unwrap_or(&p))))
                .filter(|s| !s.is_empty())
                .collect();
            let duration_text = parts
                .iter()
                .find(|p| p.contains(':') && duration(p).is_some())
                .cloned()
                .unwrap_or_default();
            let channel: String = rows
                .first()
                .and_then(|r| r.get("metadataParts").and_then(Value::as_array))
                .map(|ps| {
                    ps.iter()
                        .map(|p| view_text(Some(p.get("text").unwrap_or(p))))
                        .filter(|s| !s.is_empty() && *s != duration_text)
                        .collect::<Vec<_>>()
                        .join(" • ")
                })
                .unwrap_or_default();
            if kind.contains("video") && (track.is_some() || entry.is_some()) {
                let mut row = json!({"entryId": entry, "trackId": track,
                    "title": if title.is_empty() { "Unavailable video".to_owned() } else { title },
                    "artist": "", "album": "", "durationSeconds": duration(&duration_text),
                    "url": track.as_ref().map(|t| format!("https://www.youtube.com/watch?v={t}")),
                    "artworkUrl": image(x.get("contentImage")),
                    "available": track.is_some() && !kind.contains("unavailable")});
                if !channel.is_empty() {
                    row["channelName"] = json!(channel);
                }
                out.push(row);
            }
        }
        if let Some(x) = value.get("playlistVideoRenderer") {
            let track = x.get("videoId").and_then(Value::as_str).map(str::to_owned);
            let entry = first_str(&[
                x.get("setVideoId"),
                x.get("playlistVideoId"),
                x.pointer("/playlistItemData/playlistSetVideoId"),
            ]);
            let playable = track.as_deref().is_some_and(is_video_id)
                && x.get("isPlayable") == Some(&json!(true))
                && x.get("unplayableText").is_none_or(Value::is_null);
            if track.is_some()
                || entry.is_some()
                || x.get("isPlayable") == Some(&json!(false))
                || x.get("unplayableText").is_some()
            {
                let mut title = text(x.get("title"));
                if title.is_empty() {
                    title = text(x.get("unplayableText"));
                }
                let channel = text(x.get("shortBylineText"));
                let mut row = json!({"entryId": entry, "trackId": track,
                    "title": if title.is_empty() { "Unavailable video".to_owned() } else { title },
                    "artist": "", "album": "",
                    "durationSeconds": duration(&text(x.get("lengthText"))),
                    "url": track.as_ref().map(|t| format!("https://www.youtube.com/watch?v={t}")),
                    "artworkUrl": image(x.get("thumbnail")), "available": playable});
                if !channel.is_empty() {
                    row["channelName"] = json!(channel);
                }
                out.push(row);
            }
        }
        if let Some(x) = value.get("musicResponsiveListItemRenderer") {
            let track = first_str(&[
                x.pointer("/playlistItemData/videoId"),
                x.pointer("/navigationEndpoint/watchEndpoint/videoId"),
            ]);
            if let Some(track) = track {
                let columns: Vec<String> = x
                    .get("flexColumns")
                    .and_then(Value::as_array)
                    .map(|cs| {
                        cs.iter()
                            .map(|c| {
                                text(c.pointer("/musicResponsiveListItemFlexColumnRenderer/text"))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let artists: Vec<String> = {
                    let mut names: Vec<String> = Vec::new();
                    for column in x
                        .get("flexColumns")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                    {
                        for run in column
                            .pointer("/musicResponsiveListItemFlexColumnRenderer/text/runs")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                        {
                            let artist = run.pointer("/navigationEndpoint/browseEndpoint/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType").and_then(Value::as_str) == Some("MUSIC_PAGE_TYPE_ARTIST");
                            let name = run
                                .get("text")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned();
                            if artist && !name.is_empty() && !names.contains(&name) {
                                names.push(name);
                            }
                        }
                    }
                    names
                };
                out.push(json!({"entryId": x.pointer("/playlistItemData/setVideoId"), "trackId": track,
                    "title": columns.first().cloned().unwrap_or_default(), "artist": artists.join(" • "),
                    "album": "",
                    "durationSeconds": duration(&text(x.pointer("/fixedColumns/0/musicResponsiveListItemFlexColumnRenderer/text"))),
                    "url": format!("https://www.youtube.com/watch?v={track}"),
                    "artworkUrl": image(x.get("thumbnail")), "available": true}));
            }
        }
        for child in children(value) {
            visit(child, depth + 1, out);
        }
    }
    for root in roots {
        visit(root, 0, &mut entries);
    }
    entries
}

fn exact_total(body: &Value) -> Option<u64> {
    let header = body.get("header").cloned().unwrap_or(Value::Null);
    let metadata = header
        .get("musicDetailHeaderRenderer")
        .or_else(|| header.get("playlistHeaderRenderer"))
        .cloned()
        .unwrap_or(Value::Null);
    let page_view = body
        .pointer("/contents/pageHeaderViewModel")
        .or_else(|| header.get("pageHeaderViewModel"))
        .or_else(|| header.pointer("/pageHeaderRenderer/content/pageHeaderViewModel"))
        .or_else(|| body.pointer("/pageHeaderRenderer/content/pageHeaderViewModel"))
        .cloned()
        .unwrap_or(Value::Null);
    let playlist_metadata = body
        .pointer("/metadata/playlistMetadataRenderer")
        .or_else(|| body.get("playlistMetadataRenderer"))
        .cloned()
        .unwrap_or(Value::Null);
    let primary: Vec<&Value> = body
        .pointer("/sidebar/playlistSidebarRenderer/items")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|i| i.get("playlistSidebarPrimaryInfoRenderer"))
                .collect()
        })
        .unwrap_or_default();
    let sidebar = (primary.len() == 1)
        .then(|| primary[0].pointer("/stats/0"))
        .flatten();
    let candidates = [
        playlist_metadata.get("videoCount"),
        playlist_metadata.get("trackCount"),
        metadata.get("secondSubtitle"),
        metadata.get("numVideosText"),
        page_view.get("metadata"),
        sidebar,
    ];
    for value in candidates.into_iter().flatten() {
        if let Some(n) = value.as_u64() {
            return Some(n);
        }
        let t = view_text(Some(value));
        let t = t.trim();
        let digits: String = t
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == ',')
            .collect();
        let rest = t[digits.len()..].trim().to_lowercase();
        if !digits.is_empty()
            && matches!(
                rest.as_str(),
                "" | "video" | "videos" | "song" | "songs" | "track" | "tracks"
            )
        {
            if let Ok(n) = digits.replace(',', "").parse() {
                return Some(n);
            }
        }
        if std::ptr::eq(value, sidebar.unwrap_or(&Value::Null))
            && t.eq_ignore_ascii_case("no videos")
        {
            return Some(0);
        }
    }
    None
}

/// Whether the page's header shows this playlist as editable and owned by the account.
fn editable_header(root: &Value, playlist_id: &str, account_id: &str) -> bool {
    let mut found = false;
    walk(root, 0, &mut |value| {
        if let Some(h) = value.get("playlistHeaderRenderer") {
            let owner = h
                .pointer("/ownerEndpoint/browseEndpoint/browseId")
                .and_then(Value::as_str);
            if h.get("isEditable") == Some(&json!(true))
                && h.get("playlistId").and_then(Value::as_str) == Some(playlist_id)
                && owner == Some(account_id)
            {
                found = true;
            }
        }
        for key in [
            "musicEditablePlaylistDetailHeaderRenderer",
            "musicPlaylistEditHeaderRenderer",
        ] {
            if let Some(h) = value.get(key) {
                let id = h.get("playlistId").and_then(Value::as_str);
                let owner = first_str(&[
                    h.get("ownerId"),
                    h.get("ownerChannelId"),
                    h.pointer("/author/channelId"),
                ]);
                if matches!(id, Some(i) if i == playlist_id || i == format!("VL{playlist_id}"))
                    && owner.as_deref() == Some(account_id)
                {
                    found = true;
                }
            }
        }
    });
    found
}

/// The sidebar of a modern playlist page: who owns it and its privacy, when the page names this
/// playlist in its own controls and the owner is the active channel.
fn sidebar_identity(body: &Value, id: &str, account: &str) -> Option<(String, String)> {
    let items = body
        .pointer("/sidebar/playlistSidebarRenderer/items")?
        .as_array()?;
    let primary: Vec<&Value> = items
        .iter()
        .filter_map(|x| x.get("playlistSidebarPrimaryInfoRenderer"))
        .collect();
    let secondary: Vec<&Value> = items
        .iter()
        .filter_map(|x| x.get("playlistSidebarSecondaryInfoRenderer"))
        .collect();
    if primary.len() != 1 || secondary.len() != 1 || !target_bound(body, id, primary[0]) {
        return None;
    }
    let owners: Vec<&str> = secondary[0]
        .pointer("/videoOwner/videoOwnerRenderer/title/runs")?
        .as_array()?
        .iter()
        .filter_map(|r| {
            r.pointer("/navigationEndpoint/browseEndpoint/browseId")
                .and_then(Value::as_str)
        })
        .collect();
    if owners.len() != 1 || owners[0] != account || !owners[0].starts_with("UC") {
        return None;
    }
    let selected: Vec<&Value> = primary[0]
        .pointer("/privacyForm/dropdownFormFieldRenderer/dropdown/dropdownRenderer/entries")?
        .as_array()?
        .iter()
        .filter_map(|e| e.get("privacyDropdownItemRenderer"))
        .filter(|e| e.get("isSelected") == Some(&json!(true)))
        .collect();
    if selected.len() != 1 {
        return None;
    }
    let privacy = match selected[0]
        .pointer("/icon/iconType")
        .and_then(Value::as_str)?
    {
        "PRIVACY_PRIVATE" => "private",
        "PRIVACY_PUBLIC" => "public",
        "PRIVACY_UNLISTED" => "unlisted",
        _ => return None,
    };
    Some((owners[0].to_owned(), privacy.to_owned()))
}

fn target_bound(body: &Value, id: &str, primary: &Value) -> bool {
    let target = |x: &str| x == id || x == format!("VL{id}");
    let mut ids: Vec<String> = Vec::new();
    if let Some(p) = primary.get("playlistId").and_then(Value::as_str) {
        ids.push(p.to_owned());
    }
    let mut candidates: Vec<Option<&Value>> = vec![primary.get("navigationEndpoint")];
    if let Some(runs) = primary.pointer("/title/runs").and_then(Value::as_array) {
        candidates.extend(runs.iter().map(|r| r.get("navigationEndpoint")));
    }
    for e in candidates.into_iter().flatten() {
        if let Some(b) = e
            .pointer("/browseEndpoint/browseId")
            .and_then(Value::as_str)
        {
            ids.push(b.to_owned());
        }
        if let Some(w) = e
            .pointer("/watchEndpoint/playlistId")
            .and_then(Value::as_str)
        {
            ids.push(w.to_owned());
        }
    }
    let mut invalid = false;
    for root in [body.get("header"), body.get("sidebar")]
        .into_iter()
        .flatten()
    {
        walk(root, 0, &mut |v| {
            for key in [
                "playlistHeaderRenderer",
                "musicPlaylistEditHeaderRenderer",
                "musicEditablePlaylistDetailHeaderRenderer",
            ] {
                if let Some(p) = v
                    .get(key)
                    .and_then(|h| h.get("playlistId"))
                    .and_then(Value::as_str)
                {
                    ids.push(p.to_owned());
                }
            }
            if let Some(edit) = v.get("playlistEditEndpoint") {
                match edit.get("playlistId").and_then(Value::as_str) {
                    Some(p) if !p.is_empty() => ids.push(p.to_owned()),
                    _ => invalid = true,
                }
            }
        });
    }
    !invalid && !ids.is_empty() && ids.iter().all(|i| target(i))
}

/// An owned, private playlist the page explicitly shows as empty (no rows, no continuation).
fn explicit_empty(body: &Value, id: &str, account: &str, total: Option<u64>) -> bool {
    if total != Some(0) {
        return false;
    }
    let Some((_, privacy)) = sidebar_identity(body, id, account) else {
        return false;
    };
    if privacy != "private" {
        return false;
    }
    let items = body
        .pointer("/sidebar/playlistSidebarRenderer/items")
        .and_then(Value::as_array);
    let primary = items.and_then(|i| {
        i.iter()
            .find_map(|x| x.get("playlistSidebarPrimaryInfoRenderer"))
    });
    let stat = primary.and_then(|p| p.pointer("/stats/0"));
    let stat_text = stat
        .and_then(|s| {
            s.get("simpleText")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| {
                    s.get("runs").and_then(Value::as_array).map(|r| {
                        r.iter()
                            .filter_map(|x| x.get("text").and_then(Value::as_str))
                            .collect::<String>()
                    })
                })
        })
        .unwrap_or_default()
        .to_lowercase();
    let stat_text = stat_text.split_whitespace().collect::<Vec<_>>().join(" ");
    if !(stat_text == "no videos" || stat_text == "0 videos" || stat_text == "0 video") {
        return false;
    }
    let tabs = body
        .pointer("/contents/twoColumnBrowseResultsRenderer/tabs")
        .and_then(Value::as_array);
    let selected: Vec<&Value> = tabs
        .into_iter()
        .flatten()
        .filter(|t| t.pointer("/tabRenderer/selected") == Some(&json!(true)))
        .collect();
    if selected.len() != 1 {
        return false;
    }
    let sections = selected[0]
        .pointer("/tabRenderer/content/sectionListRenderer/contents")
        .and_then(Value::as_array);
    let member_items = sections
        .filter(|s| s.len() == 1)
        .and_then(|s| s[0].pointer("/itemSectionRenderer/contents"))
        .and_then(Value::as_array);
    if !member_items.is_some_and(|m| {
        m.iter().all(|x| {
            x.get("messageRenderer").is_some() && x.as_object().is_some_and(|o| o.len() == 1)
        })
    }) {
        return false;
    }
    let mut dirty = false;
    walk(&selected[0]["tabRenderer"]["content"], 0, &mut |v| {
        if let Some(o) = v.as_object() {
            for (k, child) in o {
                if k.to_lowercase().contains("continuation")
                    || [
                        "playlistVideoRenderer",
                        "playlistPanelVideoRenderer",
                        "musicResponsiveListItemRenderer",
                    ]
                    .contains(&k.as_str())
                    || (k == "lockupViewModel"
                        && child.get("contentType").and_then(Value::as_str)
                            == Some("LOCKUP_CONTENT_TYPE_VIDEO"))
                {
                    dirty = true;
                }
            }
        }
    });
    if body.get("continuationContents").is_some() {
        dirty = true;
    }
    !dirty
}

/// The page's own edit controls name this playlist and the edit API (used together with proof
/// that the active channel owns it): the evidence that editing it is allowed.
fn empty_add_evidence(body: &Value, id: &str) -> bool {
    let (mut matched, mut api_ok, mut bad, mut metadata) = (0usize, 0usize, 0usize, 0usize);
    walk(body, 0, &mut |v| {
        if let Some(edit) = v.get("playlistEditEndpoint") {
            match edit.get("playlistId").and_then(Value::as_str) {
                Some(p) if p == id || p == format!("VL{id}") => {
                    matched += 1;
                    if v.pointer("/commandMetadata/webCommandMetadata/apiUrl")
                        .and_then(Value::as_str)
                        == Some("/youtubei/v1/browse/edit_playlist")
                    {
                        api_ok += 1;
                    }
                    if let Some(actions) = edit.get("actions").and_then(Value::as_array) {
                        if actions.iter().any(|a| {
                            matches!(
                                a.get("action").and_then(Value::as_str),
                                Some(
                                    "ACTION_SET_PLAYLIST_PRIVACY"
                                        | "ACTION_SET_PLAYLIST_NAME"
                                        | "ACTION_SET_PLAYLIST_DESCRIPTION"
                                )
                            )
                        }) {
                            metadata += 1;
                        }
                    }
                }
                // Rows carry save-to-other-list commands (for example Watch Later); they name
                // other playlists and are not used. Only a command with no playlist is malformed.
                Some(p) if !p.is_empty() => {}
                _ => bad += 1,
            }
        }
    });
    matched > 0 && api_ok == matched && bad == 0 && metadata > 0
}

/// Whether adding to this playlist is allowed for the active channel.
fn can_edit_page(body: &Value, id: &str, account: &str, total: Option<u64>) -> bool {
    if ["LM", "SE", "LL", "WL"].contains(&id) {
        return false;
    }
    editable_header(body, id, account)
        || (id.starts_with("PL")
            && (explicit_empty(body, id, account, total)
                || sidebar_identity(body, id, account).is_some())
            && empty_add_evidence(body, id))
}

fn header_privacy_and_owner(body: &Value, id: &str) -> (Option<String>, Option<String>) {
    let (mut privacy, mut owner) = (None, None);
    walk(body, 0, &mut |value| {
        for key in ["playlistHeaderRenderer", "musicPlaylistEditHeaderRenderer"] {
            if let Some(h) = value.get(key) {
                let pid = h.get("playlistId").and_then(Value::as_str).unwrap_or("");
                if pid == id || pid == format!("VL{id}") {
                    if let Some(p) = h
                        .get("privacy")
                        .and_then(Value::as_str)
                        .filter(|p| ["PRIVATE", "PUBLIC", "UNLISTED"].contains(p))
                    {
                        privacy = Some(p.to_lowercase());
                    }
                    if let Some(o) = h
                        .pointer("/ownerEndpoint/browseEndpoint/browseId")
                        .and_then(Value::as_str)
                        .filter(|o| o.starts_with("UC") && (22..=32).contains(&o.len()))
                    {
                        owner = Some(o.to_owned());
                    }
                }
            }
        }
    });
    (privacy, owner)
}

fn encode_cursor(prefix: &str, value: &Value) -> String {
    format!("{prefix}{}", encode(&value.to_string()))
}

fn decode_cursor(prefix_pattern: &[&str], raw: &str) -> Option<(String, Map<String, Value>)> {
    let prefix = prefix_pattern.iter().find(|p| raw.starts_with(**p))?;
    let json = percent_decode(&raw[prefix.len()..])?;
    match serde_json::from_str::<Value>(&json).ok()? {
        Value::Object(map) => Some(((*prefix).to_owned(), map)),
        _ => None,
    }
}

pub struct YoutubeClient<'a> {
    pub http: &'a dyn Http,
    pub session: &'a YoutubeSession,
    pub now_ms: u64,
}

impl YoutubeClient<'_> {
    /// Re-verify the account, then give a request context for the refreshed session.
    async fn open(&self) -> Result<(String, YoutubeSession), ReadError> {
        let verified = verify(self.http, self.session, self.now_ms)
            .await
            .map_err(from_verify)?;
        if verified.account_id != self.session.account_id {
            return Err(err(
                "ACCOUNT_CHANGED",
                "The signed-in YouTube channel changed. Sign in again.",
            ));
        }
        Ok((verified.account_id, verified.session))
    }

    fn context<'s>(&'s self, session: &YoutubeSession) -> Result<Session<'s>, ReadError> {
        session_for(self.http, session, self.now_ms)
            .ok_or_else(|| err("UNSUPPORTED", "YouTube session credential is invalid."))
    }

    async fn call(ctx: &Session<'_>, endpoint: &str, body: Value) -> Result<Value, ReadError> {
        ctx.call(endpoint, body, Kind::General, true)
            .await
            .map_err(from_verify)
    }

    /// The signed-in account's own playlists, a page at a time.
    pub async fn list_playlists(&self, cursor: Option<&str>) -> Result<Value, ReadError> {
        let (account, refreshed) = self.open().await?;
        let ctx = self.context(&refreshed)?;
        let body = match cursor.filter(|c| !c.is_empty()) {
            Some(raw) => {
                let (_, map) = decode_cursor(&["yt-library-v1:"], raw).ok_or_else(|| {
                    err(
                        "UNSUPPORTED",
                        "YouTube library cursor does not match this account and source.",
                    )
                })?;
                let ok = map.len() == 4
                    && map.get("accountId").and_then(Value::as_str) == Some(account.as_str())
                    && map.get("ownerId").and_then(Value::as_str) == Some("")
                    && map.get("origin").and_then(Value::as_str) == Some(ORIGIN);
                let token = map
                    .get("token")
                    .and_then(Value::as_str)
                    .filter(|t| !t.is_empty() && t.len() <= 16_384);
                match (ok, token) {
                    (true, Some(token)) => {
                        Self::call(&ctx, "browse", json!({"continuation": token})).await?
                    }
                    _ => {
                        return Err(err(
                            "UNSUPPORTED",
                            "YouTube library cursor does not match this account and source.",
                        ))
                    }
                }
            }
            None => {
                Self::call(
                    &ctx,
                    "browse",
                    json!({"browseId": "FEplaylist_aggregation"}),
                )
                .await?
            }
        };
        if !body.is_object() {
            return Err(err(
                "PROVIDER_CHANGED",
                "YouTube playlist page was not recognized.",
            ));
        }
        let list_root = if cursor.is_none() {
            body.pointer("/contents/twoColumnBrowseResultsRenderer/tabs")
                .and_then(Value::as_array)
                .and_then(|tabs| {
                    tabs.iter()
                        .find(|t| t.pointer("/tabRenderer/selected") == Some(&json!(true)))
                })
                .and_then(|t| t.pointer("/tabRenderer/content"))
                .or_else(|| body.get("contents"))
                .unwrap_or(&body)
        } else {
            &body
        };
        let items: Vec<Value> = decode_playlists(list_root).iter().map(|row| json!({
            "id": row["id"], "provider": "youtube",
            "title": if row["title"].as_str().unwrap_or("").is_empty() { json!("Untitled playlist") } else { row["title"].clone() },
            "url": row["url"], "ownerId": null, "ownerName": row["subtitle"].as_str().filter(|s| !s.is_empty()),
            "artworkUrl": row["artworkUrl"], "total": row["data"]["total"], "canEdit": false,
        })).collect();
        let token = next_token(list_root);
        let next = token.map(|t| {
            encode_cursor(
                "yt-library-v1:",
                &json!({"accountId": account, "ownerId": "", "origin": ORIGIN, "token": t}),
            )
        });
        Ok(json!({"accountId": account, "items": items, "nextCursor": next, "complete": null}))
    }

    /// One playlist's header and a page of its entries.
    pub async fn get_playlist(
        &self,
        playlist_id: &str,
        cursor: Option<&str>,
    ) -> Result<Value, ReadError> {
        let system = ["LM", "SE", "LL", "WL"].contains(&playlist_id);
        if !system && !is_playlist_id(playlist_id) {
            return Err(err("UNSUPPORTED", "YouTube playlist ID is invalid."));
        }
        let (account, refreshed) = self.open().await?;
        let ctx = self.context(&refreshed)?;
        let (mut expected_total, mut offset, mut continuation) =
            (None::<u64>, 0u64, None::<String>);
        if let Some(raw) = cursor.filter(|c| !c.is_empty()) {
            let bad = || {
                err(
                    "UNSUPPORTED",
                    "YouTube playlist cursor does not match this account and playlist.",
                )
            };
            let (_, map) = decode_cursor(&["yt-playlist-v2:"], raw).ok_or_else(bad)?;
            let valid = map.len() == 6
                && map.get("accountId").and_then(Value::as_str) == Some(account.as_str())
                && map.get("playlistId").and_then(Value::as_str) == Some(playlist_id)
                && map.get("origin").and_then(Value::as_str) == Some(ORIGIN);
            let token = map
                .get("token")
                .and_then(Value::as_str)
                .filter(|t| !t.is_empty() && t.len() <= 16_384);
            let off = map.get("offset").and_then(Value::as_u64);
            let total = match map.get("expectedTotal") {
                Some(Value::Null) => Some(None),
                Some(v) => v.as_u64().map(Some),
                None => None,
            };
            match (valid, token, off, total) {
                (true, Some(t), Some(o), Some(tot)) if tot.is_none_or(|x| o <= x) => {
                    continuation = Some(t.to_owned());
                    offset = o;
                    expected_total = tot;
                }
                _ => return Err(bad()),
            }
        }
        let body = match &continuation {
            Some(token) => Self::call(&ctx, "browse", json!({"continuation": token})).await?,
            None => {
                Self::call(
                    &ctx,
                    "browse",
                    json!({"browseId": format!("VL{playlist_id}"), "params": "wgYCCAA="}),
                )
                .await?
            }
        };
        let header = body.get("header").cloned().unwrap_or(Value::Null);
        let metadata = header
            .get("musicDetailHeaderRenderer")
            .or_else(|| header.get("playlistHeaderRenderer"))
            .cloned()
            .unwrap_or(Value::Null);
        let page_view = body
            .pointer("/contents/pageHeaderViewModel")
            .or_else(|| header.get("pageHeaderViewModel"))
            .or_else(|| header.pointer("/pageHeaderRenderer/content/pageHeaderViewModel"))
            .cloned()
            .unwrap_or(Value::Null);
        let playlist_metadata = body
            .pointer("/metadata/playlistMetadataRenderer")
            .cloned()
            .unwrap_or(Value::Null);
        let title = [
            view_text(metadata.get("title")),
            view_text(page_view.get("title")),
            view_text(header.pointer("/pageHeaderRenderer/pageTitle")),
            view_text(playlist_metadata.get("title")),
        ]
        .into_iter()
        .find(|t| !t.is_empty())
        .unwrap_or_default();
        let owner_name = {
            let from_header = view_text(metadata.get("ownerText"));
            if from_header.is_empty() {
                body.pointer("/sidebar/playlistSidebarRenderer/items")
                    .and_then(Value::as_array)
                    .and_then(|items| {
                        items
                            .iter()
                            .find_map(|i| i.get("playlistSidebarSecondaryInfoRenderer"))
                    })
                    .map(|s| view_text(s.pointer("/videoOwner/videoOwnerRenderer/title")))
                    .filter(|s| !s.is_empty())
            } else {
                Some(from_header)
            }
        };
        let total = if continuation.is_some() {
            expected_total
        } else {
            exact_total(&body)
        };
        let (mut privacy, mut owner_id) = header_privacy_and_owner(&body, playlist_id);
        if continuation.is_none() {
            if let Some((o, p)) = sidebar_identity(&body, playlist_id, &account) {
                if privacy.as_ref().is_none_or(|x| *x == p)
                    && owner_id.as_ref().is_none_or(|x| *x == o)
                {
                    privacy = Some(p);
                    owner_id = Some(o);
                }
            }
        }
        let entries = playlist_entries(&body);
        let cumulative = offset + entries.len() as u64;
        let next_token = next_token(body.get("contents").unwrap_or(&Value::Null))
            .or_else(|| {
                next_token(
                    &body
                        .get("onResponseReceivedActions")
                        .cloned()
                        .unwrap_or(Value::Null),
                )
            })
            .or_else(|| {
                next_token(
                    &body
                        .get("continuationContents")
                        .cloned()
                        .unwrap_or(Value::Null),
                )
            });
        if next_token.is_some() && total.is_some_and(|t| cumulative > t) {
            return Err(err(
                "PROVIDER_CHANGED",
                "YouTube playlist page count changed during browsing.",
            ));
        }
        let next = next_token.map(|t| encode_cursor("yt-playlist-v2:", &json!({"accountId": account, "playlistId": playlist_id, "origin": ORIGIN, "token": t, "expectedTotal": total, "offset": cumulative})));
        let can_edit = !system && can_edit_page(&body, playlist_id, &account, total);
        let name = if title.is_empty() {
            match playlist_id {
                "LM" => "Liked Music".to_owned(),
                "SE" => "Saved Episodes".to_owned(),
                _ => String::new(),
            }
        } else {
            title
        };
        Ok(json!({
            "accountId": account,
            "playlist": {
                "id": playlist_id, "provider": "youtube", "title": name,
                "url": format!("{ORIGIN}/playlist?list={playlist_id}"),
                "visibility": privacy, "isPublic": privacy.as_deref().map(|p| p == "public"),
                "ownerId": owner_id, "ownerName": owner_name,
                "artworkUrl": image(metadata.get("thumbnail")).or_else(|| image(page_view.get("image"))),
                "total": total, "canEdit": can_edit,
            },
            "entries": entries, "nextCursor": next, "total": total, "complete": next.is_none(),
        }))
    }

    /// Every entry of a playlist, page by page, proven complete against its reported total.
    async fn read_all(
        &self,
        ctx: &Session<'_>,
        playlist_id: &str,
        account: &str,
    ) -> Result<(Vec<Value>, bool), ReadError> {
        let first = Self::call(
            ctx,
            "browse",
            json!({"browseId": format!("VL{playlist_id}"), "params": "wgYCCAA="}),
        )
        .await?;
        let total = exact_total(&first);
        let editable = can_edit_page(&first, playlist_id, account, total);
        let mut live = playlist_entries(&first);
        let mut cursor = next_token(first.get("contents").unwrap_or(&Value::Null));
        let mut seen: HashSet<String> = HashSet::new();
        while let Some(token) = cursor {
            if live.len() > 10_000 || !seen.insert(token.clone()) {
                return Err(err(
                    "PROVIDER_CHANGED",
                    "YouTube playlist pagination repeated; sync was stopped.",
                ));
            }
            let page = Self::call(ctx, "browse", json!({"continuation": token})).await?;
            live.extend(playlist_entries(&page));
            cursor = next_token(
                &page
                    .get("onResponseReceivedActions")
                    .cloned()
                    .unwrap_or(Value::Null),
            )
            .or_else(|| {
                next_token(
                    &page
                        .get("continuationContents")
                        .cloned()
                        .unwrap_or(Value::Null),
                )
            });
        }
        if total.is_none_or(|t| t != live.len() as u64) || live.len() > 10_000 {
            return Err(err(
                "PROVIDER_CHANGED",
                "YouTube playlist could not be proven complete and safe to edit.",
            ));
        }
        Ok((live, editable))
    }

    /// Apply a reviewed set of add / remove / moveBefore actions. `expected` is the snapshot the
    /// user reviewed; if the live playlist differs in any entry or order, nothing is sent.
    pub async fn apply_playlist_edits(
        &self,
        playlist_id: &str,
        expected: &[Value],
        actions: &[Value],
    ) -> Result<Value, ReadError> {
        if ["LM", "SE", "LL", "WL"].contains(&playlist_id) {
            return Err(err(
                "UNSUPPORTED",
                "YouTube system collections are read-only.",
            ));
        }
        if !is_playlist_id(playlist_id) {
            return Err(err("UNSUPPORTED", "YouTube playlist ID is invalid."));
        }
        let valid_entry = |row: &Value| {
            row.get("entryId").and_then(Value::as_str).is_some_and(|e| {
                (1..=128).contains(&e.len())
                    && e.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            }) && match row.get("trackId") {
                Some(Value::Null) => true,
                Some(Value::String(t)) => is_video_id(t),
                _ => false,
            }
        };
        if expected.len() > 10_000 || actions.is_empty() || actions.len() > 500 {
            return Err(err(
                "UNSUPPORTED",
                "The reviewed playlist snapshot is invalid.",
            ));
        }
        if !expected.iter().all(valid_entry)
            || expected
                .iter()
                .map(|r| r["entryId"].as_str().unwrap_or(""))
                .collect::<HashSet<_>>()
                .len()
                != expected.len()
        {
            return Err(err(
                "UNSUPPORTED",
                "Playlist items do not have unique occurrence IDs; sync was stopped.",
            ));
        }
        let (account, refreshed) = self.open().await?;
        let ctx = self.context(&refreshed)?;
        let (live, editable) = self.read_all(&ctx, playlist_id, &account).await?;
        if !live.iter().all(valid_entry)
            || live
                .iter()
                .map(|r| r["entryId"].as_str().unwrap_or(""))
                .collect::<HashSet<_>>()
                .len()
                != live.len()
        {
            return Err(err(
                "PROVIDER_CHANGED",
                "YouTube playlist could not be proven complete and safe to edit.",
            ));
        }
        let same = live.len() == expected.len()
            && live
                .iter()
                .zip(expected)
                .all(|(a, b)| a["entryId"] == b["entryId"] && a["trackId"] == b["trackId"]);
        if !same {
            return Err(err(
                "CONFLICT",
                "The YouTube playlist changed after preview. Review a new sync preview.",
            ));
        }
        if !editable {
            return Err(err("UNSUPPORTED", "This YouTube playlist is not verified as editable and owned by the active account."));
        }
        let by_entry: std::collections::HashMap<&str, &Value> = live
            .iter()
            .filter_map(|r| r["entryId"].as_str().map(|e| (e, r)))
            .collect();
        let mut touched: HashSet<String> = HashSet::new();
        let mut requests: Vec<Value> = Vec::new();
        let mut added = Vec::new();
        for action in actions {
            let map = action
                .as_object()
                .ok_or_else(|| err("UNSUPPORTED", "A reviewed playlist action is invalid."))?;
            let kind = map.get("type").and_then(Value::as_str).unwrap_or("");
            let allowed: &[&str] = match kind {
                "add" => &["type", "trackId"],
                "remove" => &["type", "entryId", "trackId"],
                "moveBefore" => &["type", "entryId", "trackId", "successorEntryId"],
                _ => &[],
            };
            if allowed.is_empty() || map.keys().any(|k| !allowed.contains(&k.as_str())) {
                return Err(err(
                    "UNSUPPORTED",
                    "A reviewed playlist action contains unsupported fields.",
                ));
            }
            let track = map.get("trackId").and_then(Value::as_str);
            let entry = map.get("entryId").and_then(Value::as_str);
            let matches_live = |e: Option<&str>, t: Option<&str>| matches!((e, t), (Some(e), Some(t)) if by_entry.get(e).is_some_and(|r| r["trackId"].as_str() == Some(t)));
            match kind {
                "add" if track.is_some_and(is_video_id) => {
                    added.push(track.unwrap_or("").to_owned());
                    requests.push(json!({"action": "ACTION_ADD_VIDEO", "addedVideoId": track}));
                }
                "remove" if matches_live(entry, track) => {
                    if !touched.insert(entry.unwrap_or("").to_owned()) {
                        return Err(err(
                            "UNSUPPORTED",
                            "A playlist occurrence appears in more than one edit.",
                        ));
                    }
                    requests.push(json!({"action": "ACTION_REMOVE_VIDEO", "setVideoId": entry, "removedVideoId": track}));
                }
                "moveBefore" if matches_live(entry, track) => {
                    if !touched.insert(entry.unwrap_or("").to_owned()) {
                        return Err(err(
                            "UNSUPPORTED",
                            "A playlist occurrence appears in more than one edit.",
                        ));
                    }
                    let mut target =
                        json!({"action": "ACTION_MOVE_VIDEO_BEFORE", "setVideoId": entry});
                    match map.get("successorEntryId") {
                        Some(Value::Null) | None => {}
                        Some(Value::String(s))
                            if by_entry.contains_key(s.as_str()) && Some(s.as_str()) != entry =>
                        {
                            target["movedSetVideoIdSuccessor"] = json!(s);
                        }
                        _ => {
                            return Err(err(
                                "UNSUPPORTED",
                                "A reviewed playlist move target is invalid.",
                            ))
                        }
                    }
                    requests.push(target);
                }
                "add" | "remove" | "moveBefore" => {
                    return Err(err(
                        "CONFLICT",
                        "A reviewed playlist action no longer matches this playlist.",
                    ))
                }
                _ => return Err(err("UNSUPPORTED", "A reviewed playlist action is invalid.")),
            }
        }
        let unknown = |m: &str| err("OUTCOME_UNKNOWN", m);
        let edited = Self::call(
            &ctx,
            "browse/edit_playlist",
            json!({"playlistId": playlist_id, "actions": requests}),
        )
        .await
        .map_err(|_| {
            unknown(
                "YouTube may have received the playlist change. Refresh it before trying again.",
            )
        })?;
        if edited.get("status").and_then(Value::as_str) != Some("STATUS_SUCCEEDED") {
            return Err(unknown("YouTube may have received some playlist changes. Refresh the playlist before trying again."));
        }
        if !added.is_empty() {
            let results = edited.get("playlistEditResults").and_then(Value::as_array);
            let known: HashSet<&str> = by_entry.keys().copied().collect();
            let ids: Vec<Option<&str>> = results
                .map(|r| {
                    r.iter()
                        .map(|x| {
                            x.pointer("/playlistEditVideoAddedResultData/setVideoId")
                                .and_then(Value::as_str)
                        })
                        .collect()
                })
                .unwrap_or_default();
            let ok = results.is_some_and(|r| r.len() == added.len())
                && results.is_some_and(|r| {
                    r.iter().zip(&added).all(|(x, want)| {
                        x.pointer("/playlistEditVideoAddedResultData/videoId")
                            .and_then(Value::as_str)
                            == Some(want.as_str())
                    })
                })
                && ids
                    .iter()
                    .all(|i| i.is_some_and(|s| (1..=128).contains(&s.len()) && !known.contains(s)))
                && ids.iter().flatten().collect::<HashSet<_>>().len() == added.len();
            if !ok {
                return Err(unknown("YouTube may have received the playlist change. Refresh the playlist before trying again."));
            }
        }
        Ok(
            json!({"accountId": account, "playlistId": playlist_id, "applied": actions.len(), "added": added.len(), "status": "STATUS_SUCCEEDED"}),
        )
    }

    /// Create the private, empty qualification playlist (the creation answer carries only its id).
    pub async fn create_verification_playlist(
        &self,
        account_id: &str,
        intent: Option<&str>,
    ) -> Result<Value, ReadError> {
        let title =
            match intent {
                None => "Burrata verification".to_owned(),
                Some(id) if id.len() == 36 => format!("Burrata verification {id}"),
                Some(_) => return Err(err(
                    "ACCOUNT_CHANGED",
                    "Confirm the same YouTube channel before creating the verification playlist.",
                )),
            };
        let (account, refreshed) = self.open().await?;
        if account != account_id {
            return Err(err(
                "ACCOUNT_CHANGED",
                "Confirm the same YouTube channel before creating the verification playlist.",
            ));
        }
        let ctx = self.context(&refreshed)?;
        let unknown = || {
            err("OUTCOME_UNKNOWN", "Playlist creation may have succeeded. Do not retry creation; inspect the provider library.")
        };
        let created = Self::call(
            &ctx,
            "playlist/create",
            json!({"title": title, "privacyStatus": "PRIVATE", "videoIds": []}),
        )
        .await
        .map_err(|_| unknown())?;
        let id = created
            .get("playlistId")
            .and_then(Value::as_str)
            .filter(|i| i.starts_with("PL") && (12..=80).contains(&i.len()) && is_playlist_id(i))
            .ok_or_else(unknown)?;
        Ok(
            json!({"accountId": account, "playlistId": id, "title": title, "status": "CREATED_REQUIRES_READBACK", "url": format!("{ORIGIN}/playlist?list={id}")}),
        )
    }

    /// Create a private empty playlist with a caller-chosen title (qualification only; the
    /// product creates the fixed verification playlist). Returns the new playlist id.
    pub async fn create_private_playlist(
        &self,
        account_id: &str,
        title: &str,
    ) -> Result<Value, ReadError> {
        if title.is_empty() || title.len() > 150 {
            return Err(err("UNSUPPORTED", "Playlist title is invalid."));
        }
        let (account, refreshed) = self.open().await?;
        if account != account_id {
            return Err(err(
                "ACCOUNT_CHANGED",
                "Confirm the same YouTube channel first.",
            ));
        }
        let ctx = self.context(&refreshed)?;
        let created = Self::call(
            &ctx,
            "playlist/create",
            json!({"title": title, "privacyStatus": "PRIVATE", "videoIds": []}),
        )
        .await
        .map_err(|_| err("OUTCOME_UNKNOWN", "Playlist creation may have succeeded."))?;
        let id = created
            .get("playlistId")
            .and_then(Value::as_str)
            .filter(|i| i.starts_with("PL") && is_playlist_id(i))
            .ok_or_else(|| err("OUTCOME_UNKNOWN", "Playlist creation may have succeeded."))?;
        Ok(json!({"accountId": account, "playlistId": id}))
    }

    /// Delete a playlist the active channel owns, only when its title starts with `title_prefix`
    /// (so a qualification run can remove exactly the playlist it made and nothing else).
    pub async fn delete_owned_playlist(
        &self,
        playlist_id: &str,
        title_prefix: &str,
    ) -> Result<Value, ReadError> {
        if !is_playlist_id(playlist_id)
            || ["LM", "SE", "LL", "WL"].contains(&playlist_id)
            || title_prefix.len() < 8
        {
            return Err(err("UNSUPPORTED", "Refusing to delete this playlist."));
        }
        let page = self.get_playlist(playlist_id, None).await?;
        let title = page["playlist"]["title"].as_str().unwrap_or("");
        if !title.starts_with(title_prefix) || page["playlist"]["ownerId"] != page["accountId"] {
            return Err(err(
                "UNSUPPORTED",
                "Refusing to delete a playlist that is not the qualification playlist.",
            ));
        }
        let (_, refreshed) = self.open().await?;
        let ctx = self.context(&refreshed)?;
        Self::call(&ctx, "playlist/delete", json!({"playlistId": playlist_id}))
            .await
            .map_err(|_| err("OUTCOME_UNKNOWN", "Playlist deletion may have succeeded."))?;
        Ok(json!({"deleted": playlist_id}))
    }

    /// Search for tracks, playlists or channels. Continuation cursors are bound to the account,
    /// the query and the kind.
    pub async fn search(
        &self,
        query: &str,
        kind: Option<&str>,
        limit: Option<u64>,
        cursor: Option<&str>,
    ) -> Result<Value, ReadError> {
        let query = query.trim();
        if query.is_empty() || query.len() > 500 {
            return Err(err("UNSUPPORTED", "YouTube search text is invalid."));
        }
        let kind = kind
            .filter(|k| ["track", "playlist", "channel"].contains(k))
            .unwrap_or("track");
        let (account, refreshed) = self.open().await?;
        let ctx = self.context(&refreshed)?;
        let body = match cursor.filter(|c| !c.is_empty()) {
            Some(raw) => {
                let bad = || {
                    err(
                        "UNSUPPORTED",
                        "YouTube search cursor does not match this account and query.",
                    )
                };
                let (_, map) = decode_cursor(&["yt-search-v1:"], raw).ok_or_else(bad)?;
                let token = map
                    .get("token")
                    .and_then(Value::as_str)
                    .filter(|t| !t.is_empty() && t.len() <= 16_384);
                let ok = map.len() == 5
                    && map.get("accountId").and_then(Value::as_str) == Some(account.as_str())
                    && map.get("query").and_then(Value::as_str) == Some(query)
                    && map.get("kind").and_then(Value::as_str) == Some(kind)
                    && map.get("origin").and_then(Value::as_str) == Some(ORIGIN);
                match (ok, token) {
                    (true, Some(t)) => {
                        Self::call(&ctx, "search", json!({"continuation": t})).await?
                    }
                    _ => return Err(bad()),
                }
            }
            None => {
                let mut request = json!({"query": query});
                match kind {
                    "playlist" => request["params"] = json!("EgIQAw%3D%3D"),
                    "channel" => request["params"] = json!("EgIQAg%3D%3D"),
                    _ => {}
                }
                Self::call(&ctx, "search", request).await?
            }
        };
        let mut items: Vec<Value> = Vec::new();
        if kind == "track" {
            walk(&body, 0, &mut |value| {
                if let Some(x) = value.get("videoRenderer") {
                    if let Some(id) = x.get("videoId").and_then(Value::as_str) {
                        let title = text(x.get("title"));
                        let channel = text(x.get("ownerText").or_else(|| x.get("shortBylineText")));
                        let url = format!("https://www.youtube.com/watch?v={id}");
                        let secs = duration(&text(x.pointer("/lengthText")));
                        let art = image(x.get("thumbnail"));
                        items.push(json!({"id": id, "kind": "track", "title": title, "subtitle": channel, "url": url, "artworkUrl": art,
                            "data": {"id": id, "provider": "youtube", "trackId": id, "title": title, "artist": "", "channelName": channel,
                                     "album": "", "durationSeconds": secs, "url": url, "artworkUrl": art, "available": true}}));
                    }
                }
            });
        } else if kind == "playlist" {
            items = decode_playlists(&body);
        } else {
            walk(&body, 0, &mut |value| {
                if let Some(x) = value.get("channelRenderer") {
                    if let Some(id) = x.get("channelId").and_then(Value::as_str) {
                        items.push(json!({"id": id, "kind": "channel", "title": text(x.get("title")), "subtitle": text(x.get("subscriberCountText")),
                            "url": format!("{ORIGIN}/channel/{id}"), "artworkUrl": image(x.get("thumbnail")),
                            "data": {"provider": "youtube", "channelId": id}}));
                    }
                }
                if let Some(x) = value.get("lockupViewModel") {
                    let id = first_str(&[x.get("contentId")]);
                    if let Some(id) = id.filter(|i| i.starts_with("UC")) {
                        let metadata = x
                            .pointer("/metadata/lockupMetadataViewModel")
                            .cloned()
                            .unwrap_or(Value::Null);
                        items.push(json!({"id": id, "kind": "channel", "title": view_text(metadata.get("title")), "subtitle": "",
                            "url": format!("{ORIGIN}/channel/{id}"), "artworkUrl": image(x.get("contentImage")),
                            "data": {"provider": "youtube", "channelId": id}}));
                    }
                }
            });
            let mut seen = HashSet::new();
            items.retain(|row| seen.insert(row["id"].as_str().unwrap_or("").to_owned()));
        }
        items.truncate(limit.unwrap_or(20).clamp(1, 50) as usize);
        let next = next_token(&body).map(|t| encode_cursor("yt-search-v1:", &json!({"accountId": account, "query": query, "kind": kind, "origin": ORIGIN, "token": t})));
        Ok(json!({"accountId": account, "items": items, "nextCursor": next}))
    }

    /// A channel's public playlists (the Playlists tab), identified by id, handle or URL.
    pub async fn list_channel_playlists(
        &self,
        owner: &str,
        cursor: Option<&str>,
    ) -> Result<Value, ReadError> {
        let (account, refreshed) = self.open().await?;
        let ctx = self.context(&refreshed)?;
        let scope = owner.to_owned();
        let phase_err = |m: &str| err("PROVIDER_CHANGED", m);
        let (body, previous, target, channel) = match cursor.filter(|c| !c.is_empty()) {
            Some(raw) => {
                let bad = || {
                    err(
                        "UNSUPPORTED",
                        "YouTube library cursor does not match this account and source.",
                    )
                };
                let (_, map) = decode_cursor(&["yt-library-v1:"], raw).ok_or_else(bad)?;
                let token = map
                    .get("token")
                    .and_then(Value::as_str)
                    .filter(|t| !t.is_empty() && t.len() <= 16_384);
                let target = map.get("targetId").and_then(Value::as_str).filter(|t| {
                    !t.is_empty()
                        && t.len() <= 256
                        && t.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'-'))
                });
                let channel = map.get("channelId").and_then(Value::as_str).filter(|c| {
                    c.len() == 24
                        && c.starts_with("UC")
                        && c.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                });
                let ok = map.len() == 6
                    && map.get("accountId").and_then(Value::as_str) == Some(account.as_str())
                    && map.get("ownerId").and_then(Value::as_str) == Some(scope.as_str())
                    && map.get("origin").and_then(Value::as_str) == Some(ORIGIN);
                match (ok, token, target, channel) {
                    (true, Some(t), Some(g), Some(c)) => (
                        Self::call(&ctx, "browse", json!({"continuation": t})).await?,
                        Some(t.to_owned()),
                        Some(g.to_owned()),
                        c.to_owned(),
                    ),
                    _ => return Err(bad()),
                }
            }
            None => {
                let raw = owner.trim();
                let valid_handle = |h: &str| {
                    !h.is_empty()
                        && h.len() <= 100
                        && h.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
                };
                let owner_path = if raw.to_lowercase().starts_with("http://")
                    || raw.to_lowercase().starts_with("https://")
                {
                    let rest = raw.strip_prefix("https://").ok_or_else(|| {
                        err(
                            "UNSUPPORTED",
                            "Only public YouTube channel URLs are supported.",
                        )
                    })?;
                    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
                    if !["www.youtube.com", "youtube.com", "music.youtube.com"].contains(&host)
                        || raw.contains(['?', '#'])
                    {
                        return Err(err(
                            "UNSUPPORTED",
                            "Only public YouTube channel URLs are supported.",
                        ));
                    }
                    let path = format!("/{}", path.trim_end_matches('/'));
                    let path = path.strip_suffix("/playlists").unwrap_or(&path).to_owned();
                    if path.strip_prefix("/channel/UC").is_some_and(|c| {
                        (20..=30).contains(&c.len())
                            && c.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                    }) || path.strip_prefix("/@").is_some_and(valid_handle)
                    {
                        path
                    } else {
                        String::new()
                    }
                } else if raw.starts_with("UC")
                    && (22..=32).contains(&raw.len())
                    && raw
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                {
                    format!("/channel/{raw}")
                } else if raw.strip_prefix('@').is_some_and(valid_handle) {
                    format!("/{raw}")
                } else {
                    String::new()
                };
                if owner_path.is_empty() {
                    return Err(err("UNSUPPORTED", "YouTube channel owner is invalid."));
                }
                let resolved = Self::call(
                    &ctx,
                    "navigation/resolve_url",
                    json!({"url": format!("{ORIGIN}{owner_path}/playlists")}),
                )
                .await?;
                let endpoint = resolved
                    .pointer("/endpoint/browseEndpoint")
                    .or_else(|| resolved.get("browseEndpoint"));
                let browse_id = endpoint
                    .and_then(|e| e.get("browseId"))
                    .and_then(Value::as_str)
                    .filter(|b| b.len() == 24 && b.starts_with("UC"));
                let expected = owner_path.strip_prefix("/channel/");
                let browse_id = browse_id
                    .filter(|b| expected.is_none_or(|e| e == *b))
                    .ok_or_else(|| {
                        err(
                            "PROVIDER_CHANGED",
                            "YouTube channel could not be resolved to the requested channel.",
                        )
                    })?;
                let params = endpoint
                    .and_then(|e| e.get("params"))
                    .and_then(Value::as_str)
                    .filter(|p| {
                        !p.is_empty()
                            && p.len() <= 2048
                            && p.bytes().all(|b| {
                                b.is_ascii_alphanumeric() || matches!(b, b'_' | b'=' | b'-')
                            })
                    })
                    .ok_or_else(|| {
                        err(
                            "PROVIDER_CHANGED",
                            "YouTube did not provide a valid public channel playlist selector.",
                        )
                    })?;
                (
                    Self::call(
                        &ctx,
                        "browse",
                        json!({"browseId": browse_id, "params": params}),
                    )
                    .await?,
                    None,
                    None,
                    browse_id.to_owned(),
                )
            }
        };
        let page = channel_playlist_page(&body, previous.as_deref(), &channel, target.as_deref())
            .map_err(|m| phase_err(m))?;
        let items: Vec<Value> = page.rows.iter().map(|row| json!({
            "id": row["id"], "provider": "youtube",
            "title": if row["title"].as_str().unwrap_or("").is_empty() { json!("Untitled playlist") } else { row["title"].clone() },
            "url": row["url"], "ownerId": channel, "ownerName": row["subtitle"].as_str().filter(|s| !s.is_empty()),
            "artworkUrl": row["artworkUrl"], "total": row["data"]["total"], "canEdit": false,
        })).collect();
        let next = page.token.as_ref().map(|t| encode_cursor("yt-library-v1:", &json!({"accountId": account, "ownerId": scope, "origin": ORIGIN, "token": t, "targetId": page.target, "channelId": channel})));
        let mut out = json!({"accountId": account, "items": items, "nextCursor": next,
            "channelScope": {"ownerId": scope, "channelId": channel}, "complete": page.complete});
        if page.truncated {
            out["truncated"] = json!(true);
        }
        Ok(out)
    }
}

struct ChannelPage {
    rows: Vec<Value>,
    token: Option<String>,
    target: Option<String>,
    complete: bool,
    truncated: bool,
}

fn continuation_item_token(item: &Value) -> Option<String> {
    if let Some(t) = item
        .pointer("/nextContinuationData/continuation")
        .and_then(Value::as_str)
    {
        return Some(t.to_owned());
    }
    next_token(item)
}

fn channel_playlist_page(
    body: &Value,
    previous: Option<&str>,
    channel: &str,
    expected_target: Option<&str>,
) -> Result<ChannelPage, &'static str> {
    let grid_keys = [
        "gridRenderer",
        "richGridRenderer",
        "gridContinuation",
        "richGridContinuation",
    ];
    let mut grids = 0usize;
    let mut cards = 0usize;
    let mut invalid_cards = 0usize;
    let mut target: Option<String> = None;
    let mut rows: Vec<Value> = Vec::new();
    let mut tokens: Vec<String> = Vec::new();
    let mut continuation_grid: Option<Value> = None;
    let roots: Vec<Value>;
    let tabs = body
        .pointer("/contents/twoColumnBrowseResultsRenderer/tabs")
        .and_then(Value::as_array);
    if previous.is_none() && tabs.is_some() {
        let selected: Vec<&Value> = tabs
            .into_iter()
            .flatten()
            .filter(|t| t.pointer("/tabRenderer/selected") == Some(&json!(true)))
            .collect();
        if selected.len() != 1 {
            return Err("YouTube channel playlist tab was not recognized.");
        }
        let tab = &selected[0]["tabRenderer"];
        let browse_id = tab
            .pointer("/endpoint/browseEndpoint/browseId")
            .and_then(Value::as_str);
        let tab_path = tab
            .pointer("/endpoint/commandMetadata/webCommandMetadata/url")
            .and_then(Value::as_str);
        let handle_path = |p: &str| {
            p.strip_prefix('/')
                .and_then(|r| r.split_once('/'))
                .is_some_and(|(h, rest)| {
                    h.starts_with('@')
                        && h.len() > 1
                        && h.len() <= 101
                        && rest.trim_end_matches('/') == "playlists"
                })
        };
        let playlist_path = tab_path.is_some_and(|p| {
            p.trim_end_matches('/') == format!("/channel/{channel}/playlists") || handle_path(p)
        });
        let tab_matches = if tab_path.is_some() {
            playlist_path
        } else {
            tab.get("tabIdentifier").and_then(Value::as_str) == Some("playlists")
        };
        let returned = body
            .pointer("/metadata/channelMetadataRenderer/externalId")
            .and_then(Value::as_str);
        if returned != Some(channel) || browse_id != Some(channel) || !tab_matches {
            return Err("YouTube did not confirm this channel's public Playlists tab.");
        }
        roots = tab
            .pointer("/content/sectionListRenderer/contents")
            .and_then(Value::as_array)
            .cloned()
            .ok_or("YouTube channel playlist section was not recognized.")?;
    } else {
        let grid = body
            .pointer("/continuationContents/gridContinuation")
            .or_else(|| body.pointer("/continuationContents/richGridContinuation"));
        if let Some(g) = grid.filter(|g| {
            expected_target.is_some()
                && g.get("targetId").and_then(Value::as_str) == expected_target
                && g.get("items").is_some_and(Value::is_array)
        }) {
            continuation_grid = Some(g.clone());
        } else {
            let actions: Vec<&Value> = body
                .get("onResponseReceivedActions")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|a| a.get("appendContinuationItemsAction"))
                .collect();
            let matching: Vec<&&Value> = actions
                .iter()
                .filter(|a| a.get("targetId").and_then(Value::as_str) == expected_target)
                .collect();
            if expected_target.is_none_or(str::is_empty)
                || matching.len() != 1
                || !matching[0]
                    .get("continuationItems")
                    .is_some_and(Value::is_array)
            {
                return Err(
                    "YouTube channel playlist continuation was not recognized for this source.",
                );
            }
            continuation_grid = Some(
                json!({"items": matching[0]["continuationItems"], "targetId": matching[0]["targetId"]}),
            );
        }
        let g = continuation_grid.clone().unwrap_or(Value::Null);
        if let (Some(t), Some(e)) = (g.get("targetId").and_then(Value::as_str), expected_target) {
            if t != e {
                return Err("YouTube channel playlist continuation changed source.");
            }
        }
        roots = vec![json!({"gridContinuation": g})];
    }
    fn consume(
        grid: &Value,
        grids: &mut usize,
        cards: &mut usize,
        invalid: &mut usize,
        target: &mut Option<String>,
        rows: &mut Vec<Value>,
        tokens: &mut Vec<String>,
    ) -> Result<(), &'static str> {
        *grids += 1;
        if let Some(t) = grid.get("targetId").and_then(Value::as_str) {
            if target.as_deref().is_some_and(|x| x != t) {
                return Err("YouTube returned ambiguous channel playlist sources.");
            }
            *target = Some(t.to_owned());
        }
        let items = grid
            .get("items")
            .or_else(|| grid.get("contents"))
            .and_then(Value::as_array)
            .ok_or("YouTube channel playlist grid was not recognized.")?;
        let read_token = |item: &Value, tokens: &mut Vec<String>| -> Result<(), &'static str> {
            let t = continuation_item_token(item)
                .filter(|t| !t.is_empty() && t.len() <= 16_384)
                .ok_or("YouTube channel playlist continuation was not recognized.")?;
            tokens.push(t);
            Ok(())
        };
        for item in items {
            if item.get("continuationItemRenderer").is_some()
                || item.get("continuationItemViewModel").is_some()
                || item.get("nextContinuationData").is_some()
            {
                read_token(item, tokens)?;
            } else {
                let lockup = item.get("lockupViewModel");
                let is_card = item.get("playlistRenderer").is_some()
                    || item.get("gridPlaylistRenderer").is_some()
                    || lockup.is_some_and(|l| {
                        l.get("contentType")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_lowercase()
                            .contains("playlist")
                    });
                if is_card {
                    let card = item
                        .get("playlistRenderer")
                        .or_else(|| item.get("gridPlaylistRenderer"))
                        .or(lockup)
                        .unwrap_or(&Value::Null);
                    let privacy = card
                        .get("privacy")
                        .or_else(|| card.get("privacyStatus"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_lowercase();
                    if card.get("isPublic") == Some(&json!(false))
                        || privacy == "private"
                        || privacy == "unlisted"
                    {
                        continue;
                    }
                    *cards += 1;
                    let decoded: Vec<Value> = decode_playlists(item)
                        .into_iter()
                        .filter(|r| {
                            r["id"].as_str().is_some_and(is_playlist_id)
                                && r["title"].as_str().is_some_and(|t| !t.trim().is_empty())
                        })
                        .collect();
                    // decode_playlists walks into children; keep only this card's own row.
                    if decoded.is_empty() {
                        *invalid += 1
                    } else {
                        rows.extend(decoded.into_iter().take(1))
                    }
                }
            }
        }
        for item in grid
            .get("continuations")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            read_token(item, tokens)?;
        }
        Ok(())
    }
    fn walk_sections(
        value: &Value,
        depth: usize,
        keys: &[&str],
        visited: &mut usize,
        f: &mut dyn FnMut(&Value) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        *visited += 1;
        if *visited > 20_000 || depth > 32 {
            return Err("YouTube channel playlist response exceeded the structural limit.");
        }
        if let Some(items) = value.as_array() {
            for child in items {
                walk_sections(child, depth + 1, keys, visited, f)?;
            }
            return Ok(());
        }
        if !value.is_object() {
            return Ok(());
        }
        for key in keys {
            if let Some(grid) = value.get(*key).filter(|g| !g.is_null()) {
                return f(grid);
            }
        }
        for key in ["sectionListRenderer", "itemSectionRenderer"] {
            if let Some(contents) = value
                .get(key)
                .and_then(|w| w.get("contents"))
                .filter(|c| c.is_array())
            {
                walk_sections(contents, depth + 1, keys, visited, f)?;
            }
        }
        Ok(())
    }
    let mut visited = 0usize;
    let (grids_ref, cards_ref, invalid_ref, target_ref, rows_ref, tokens_ref) = (
        &mut grids,
        &mut cards,
        &mut invalid_cards,
        &mut target,
        &mut rows,
        &mut tokens,
    );
    walk_sections(
        &Value::Array(roots),
        0,
        &grid_keys,
        &mut visited,
        &mut |g| {
            consume(
                g,
                grids_ref,
                cards_ref,
                invalid_ref,
                target_ref,
                rows_ref,
                tokens_ref,
            )
        },
    )?;
    if grids == 0 {
        return Err("YouTube channel playlist grid was not recognized.");
    }
    if grids != 1 {
        return Err("YouTube returned ambiguous channel playlist grids.");
    }
    if tokens.len() > 1 {
        return Err(if tokens.iter().collect::<HashSet<_>>().len() == 1 {
            "YouTube repeated a channel playlist continuation."
        } else {
            "YouTube returned ambiguous channel playlist pages."
        });
    }
    let token = tokens.first().cloned();
    if token.is_some() && token.as_deref() == previous {
        return Err("YouTube repeated a channel playlist page.");
    }
    if cards > 0 && rows.is_empty() {
        return Err("YouTube channel playlist cards were not recognized.");
    }
    let mut unique: Vec<Value> = Vec::new();
    for row in rows {
        if let Some(slot) = unique.iter_mut().find(|r| r["id"] == row["id"]) {
            *slot = row;
        } else {
            unique.push(row);
        }
    }
    let target_id = target
        .or_else(|| {
            continuation_grid
                .as_ref()
                .and_then(|g| g.get("targetId").and_then(Value::as_str).map(str::to_owned))
        })
        .or_else(|| expected_target.map(str::to_owned));
    if token.is_some()
        && !target_id.as_deref().is_some_and(|t| {
            t.len() <= 256
                && !t.is_empty()
                && t.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'-'))
        })
    {
        return Err("YouTube channel playlist continuation has no valid source binding.");
    }
    Ok(ChannelPage {
        rows: unique,
        complete: token.is_none() && invalid_cards == 0,
        truncated: invalid_cards > 0,
        token,
        target: target_id,
    })
}
