//! Spotify playlist reads over the same Http seam and token as verification: the signed-in
//! account's playlist library and one playlist's entries. The decoders mirror the shapes the
//! Node worker returned, so the app's matching and sync code sees the same fields.
use crate::http::Http;
use crate::keeper::VerifyError;
use crate::spotify_verify::SpotifyVerifier;
use serde_json::{json, Map, Value};

/// A failed read: a stable code the app already understands, and a sentence for a person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadError {
    pub code: &'static str,
    pub message: String,
}

impl From<VerifyError> for ReadError {
    fn from(error: VerifyError) -> Self {
        match error {
            VerifyError::Rejected => ReadError {
                code: "SIGN_IN_REQUIRED",
                message: "Spotify did not accept the session. Sign in to Spotify again.".into(),
            },
            VerifyError::Unavailable(reason) => ReadError {
                code: "PROVIDER_CHANGED",
                message: format!("Could not read from Spotify: {reason}"),
            },
        }
    }
}

pub(crate) fn changed(message: &str) -> ReadError {
    ReadError {
        code: "PROVIDER_CHANGED",
        message: message.to_owned(),
    }
}

pub(crate) fn unsupported(message: &str) -> ReadError {
    ReadError {
        code: "UNSUPPORTED",
        message: message.to_owned(),
    }
}

/// The first value that is present and not null or an empty string (the worker's `first`).
pub(crate) fn first<'a>(values: &[Option<&'a Value>]) -> Option<&'a Value> {
    values
        .iter()
        .flatten()
        .copied()
        .find(|v| !v.is_null() && v.as_str() != Some(""))
}

pub(crate) fn get<'a>(value: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(value, |v, key| v.get(*key))
}

pub(crate) fn last_segment(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .and_then(|s| s.split(':').next_back())
        .map(str::to_owned)
}

pub(crate) fn text(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_owned)
}

/// The first image URL found by looking through the usual nesting keys.
pub(crate) fn images(value: Option<&Value>) -> Option<String> {
    let value = value?;
    match value {
        Value::Array(items) => items.iter().find_map(|item| images(Some(item))),
        Value::Object(map) => {
            if let Some(url) = map.get("url").and_then(Value::as_str) {
                return Some(url.to_owned());
            }
            [
                "sources",
                "items",
                "images",
                "coverArt",
                "avatar",
                "image",
                "thumbnail",
            ]
            .iter()
            .find_map(|key| images(map.get(*key)))
        }
        _ => None,
    }
}

pub(crate) fn number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn duration_seconds(data: &Value) -> Option<f64> {
    let milliseconds = [
        get(data, &["duration", "totalMilliseconds"]),
        get(data, &["trackDuration", "totalMilliseconds"]),
        get(data, &["duration", "milliseconds"]),
        get(data, &["trackDuration", "milliseconds"]),
        data.get("durationMs"),
        data.get("duration_ms"),
    ]
    .into_iter()
    .filter_map(number)
    .find(|v| v.is_finite() && *v > 0.0 && *v <= 86_400_000.0);
    if let Some(ms) = milliseconds {
        return Some(ms / 1000.0);
    }
    [
        data.get("durationSeconds"),
        data.get("trackDurationSeconds"),
        get(data, &["duration", "totalSeconds"]),
        get(data, &["trackDuration", "totalSeconds"]),
        get(data, &["duration", "seconds"]),
        get(data, &["trackDuration", "seconds"]),
        data.get("duration").filter(|v| v.is_number()),
        data.get("trackDuration").filter(|v| v.is_number()),
    ]
    .into_iter()
    .filter_map(number)
    .find(|v| v.is_finite() && *v > 0.0 && *v <= 86_400.0)
}

pub(crate) fn catalog_count(value: Option<&Value>) -> Option<u64> {
    match value? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => {
            let t = s.trim();
            let digits: String = t.chars().filter(|c| *c != ',').collect();
            let grouped = t.contains(',')
                && t.split(',').enumerate().all(|(i, part)| {
                    part.bytes().all(|b| b.is_ascii_digit())
                        && if i == 0 {
                            (1..=3).contains(&part.len())
                        } else {
                            part.len() == 3
                        }
                });
            ((grouped || (!t.contains(',') && !t.is_empty()))
                && digits.bytes().all(|b| b.is_ascii_digit()))
            .then(|| digits.parse().ok())
            .flatten()
        }
        _ => None,
    }
}

pub(crate) fn is_id22(value: &str) -> bool {
    value.len() == 22 && value.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn recording_context(data: &Value, album: &Value) -> Result<Option<Value>, ReadError> {
    let mut ids: Vec<String> = Vec::new();
    for key in ["uri", "_uri"] {
        if let Some(value) = album.get(key).filter(|v| !v.is_null()) {
            let id = value
                .as_str()
                .and_then(|s| s.strip_prefix("spotify:album:"))
                .filter(|id| is_id22(id))
                .ok_or_else(|| changed("Spotify album identity was not recognized."))?;
            ids.push(id.to_owned());
        }
    }
    if let Some(value) = album.get("id").filter(|v| !v.is_null()) {
        let id = value
            .as_str()
            .filter(|id| is_id22(id))
            .ok_or_else(|| changed("Spotify album identity was not recognized."))?;
        ids.push(id.to_owned());
    }
    if ids.iter().any(|id| id != &ids[0]) {
        return Err(changed("Spotify returned conflicting album identities."));
    }
    let mut context = Map::new();
    if let Some(id) = ids.first() {
        context.insert("albumId".into(), json!(id));
        context.insert("albumUri".into(), json!(format!("spotify:album:{id}")));
    }
    let ordinal = |a: Option<&Value>, b: Option<&Value>| -> Result<Option<u64>, ReadError> {
        let (a, b) = (a.filter(|v| !v.is_null()), b.filter(|v| !v.is_null()));
        if let (Some(x), Some(y)) = (a, b) {
            if x != y {
                return Err(changed("Spotify returned conflicting recording positions."));
            }
        }
        Ok(a.or(b)
            .and_then(Value::as_u64)
            .filter(|v| (1..=10_000).contains(v)))
    };
    if let Some(n) = ordinal(data.get("trackNumber"), data.get("track_number"))? {
        context.insert("trackNumber".into(), json!(n));
    }
    if let Some(n) = ordinal(data.get("discNumber"), data.get("disc_number"))? {
        context.insert("discNumber".into(), json!(n));
    }
    let isrc = get(data, &["external_ids", "isrc"])
        .or_else(|| get(data, &["externalIds", "isrc"]))
        .or_else(|| data.get("isrc"))
        .and_then(Value::as_str)
        .filter(|s| s.len() == 12 && s.bytes().all(|b| b.is_ascii_alphanumeric()));
    if let Some(isrc) = isrc {
        context.insert("isrc".into(), json!(isrc.to_uppercase()));
    }
    let date = album
        .get("release_date")
        .or_else(|| album.get("releaseDate"))
        .or_else(|| get(album, &["date", "isoString"]))
        .and_then(Value::as_str)
        .filter(|d| {
            (d.len() == 4 && d.bytes().all(|b| b.is_ascii_digit()))
                || (d.len() == 10
                    && d.bytes().enumerate().all(|(i, b)| {
                        if i == 4 || i == 7 {
                            b == b'-'
                        } else {
                            b.is_ascii_digit()
                        }
                    }))
        });
    if let Some(date) = date {
        context.insert("releaseDate".into(), json!(date));
    }
    Ok((!context.is_empty()).then(|| Value::Object(context)))
}

// A provider item can carry both a wrapper URI and an embedded identity.
// Check them before synthesizing a canonical track URL for a catalog row.
pub(crate) fn wrapped_spotify_track(
    data: &Value,
    uid: Option<&str>,
    wrapper: &Value,
) -> Result<Option<Value>, ReadError> {
    let mut uri = None;
    for field in ["uri", "_uri"] {
        if let Some(value) = wrapper.get(field).filter(|value| !value.is_null()) {
            if !value.is_string() || uri.is_some() && uri != value.as_str() {
                return Ok(None);
            }
            uri = value.as_str();
        }
    }
    spotify_track(data, uid, uri)
}

/// One track row. Unsupported or inconsistent items keep their unavailable position.
pub fn spotify_track(
    data: &Value,
    uid: Option<&str>,
    uri_override: Option<&str>,
) -> Result<Option<Value>, ReadError> {
    if data.get("__typename").is_some_and(|kind| kind != "Track")
        || data.get("type").is_some_and(|kind| kind != "track")
        || data["isLocal"] == true
        || data["is_local"] == true
    {
        return Ok(None);
    }
    let mut id = match data.get("id") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) if is_id22(id) => Some(id.as_str()),
        _ => return Ok(None),
    };
    for uri in [data.get("uri"), data.get("_uri")]
        .into_iter()
        .flatten()
        .filter(|value| !value.is_null())
        .map(Value::as_str)
        .chain(uri_override.map(Some))
    {
        let Some(item) = uri
            .and_then(|uri| uri.strip_prefix("spotify:track:"))
            .filter(|item| is_id22(item))
        else {
            return Ok(None);
        };
        if id.is_some_and(|id| id != item) {
            return Ok(None);
        }
        id = Some(item);
    }
    let Some(id) = id else {
        return Ok(None);
    };
    let artists: Vec<Value> = [
        get(data, &["artists", "items"]),
        data.get("artists"),
        get(data, &["identityTrait", "contributors", "items"]),
    ]
    .into_iter()
    .flatten()
    .find_map(|v| v.as_array().filter(|a| !a.is_empty()).cloned())
    .unwrap_or_default();
    let mut entries: Vec<(Option<String>, String)> = Vec::new();
    for item in &artists {
        let name = first(&[
            get(item, &["profile", "name"]),
            item.get("name"),
            get(item, &["artist", "profile", "name"]),
            get(item, &["artist", "name"]),
        ])
        .and_then(Value::as_str)
        .map(str::to_owned);
        let Some(name) = name.filter(|n| !n.trim().is_empty()) else {
            continue;
        };
        let identity = first(&[
            item.get("uri"),
            item.get("_uri"),
            get(item, &["artist", "uri"]),
            get(item, &["artist", "_uri"]),
            item.get("id"),
            get(item, &["artist", "id"]),
        ])
        .and_then(Value::as_str);
        let artist_id = identity.and_then(|i| {
            i.strip_prefix("spotify:artist:")
                .filter(|id| is_id22(id))
                .map(str::to_owned)
                .or_else(|| is_id22(i).then(|| i.to_owned()))
        });
        entries.push((artist_id, name));
    }
    let album = data
        .get("albumOfTrack")
        .or_else(|| data.get("album"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    let artist_refs: Vec<Value> = entries
        .iter()
        .filter_map(|(id, name)| {
            id.as_ref()
                .map(|id| json!({"provider": "spotify", "id": id, "name": name.trim()}))
        })
        .collect();
    let mut track = json!({
        "entryId": uid,
        "trackId": id,
        "title": first(&[data.get("name"), data.get("title")]).and_then(Value::as_str).unwrap_or(""),
        "artist": entries.iter().map(|(_, n)| n.trim().to_owned()).collect::<Vec<_>>().join(", "),
        "artistRefs": artist_refs,
        "artistCount": entries.len(),
        "album": first(&[album.get("name"), album.get("title")]).and_then(Value::as_str).unwrap_or(""),
        "durationSeconds": duration_seconds(data),
        "url": format!("https://open.spotify.com/track/{id}"),
        "artworkUrl": images(album.get("coverArt").or_else(|| album.get("images"))),
        "available": true,
    });
    if let Some(context) = recording_context(data, &album)? {
        track["recordingContext"] = context;
    }
    if let Some(plays) = catalog_count(first(&[
        data.get("playcount"),
        data.get("playCount"),
        data.get("plays"),
    ])) {
        track["plays"] = json!(plays);
    }
    Ok(Some(track))
}

/// One playlist row, or `None` for collections (Liked Songs and the like) and rows without an id.
pub fn spotify_playlist(data: &Value, owner: Option<&Value>, self_id: &str) -> Option<Value> {
    let uri = first(&[data.get("uri"), data.get("_uri")]).and_then(Value::as_str);
    if uri.is_some_and(|u| u.contains(":collection")) {
        return None;
    }
    let id = first(&[data.get("id")])
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| last_segment(data.get("uri")))
        .or_else(|| last_segment(data.get("_uri")))
        .filter(|i| !i.is_empty())?;
    let empty = json!({});
    let owner_data = owner
        .or_else(|| get(data, &["ownerV2", "data"]))
        .or_else(|| data.get("owner"))
        .unwrap_or(&empty);
    let owner_id = first(&[owner_data.get("id")])
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| last_segment(owner_data.get("uri")));
    let attributes = data.get("attributes");
    let attribute_items: Vec<&Value> = match attributes {
        Some(Value::Array(items)) => items.iter().collect(),
        Some(v) => v
            .get("items")
            .and_then(Value::as_array)
            .map(|a| a.iter().collect())
            .unwrap_or_default(),
        None => Vec::new(),
    };
    let attribute_value = |names: &[&str]| -> Option<&Value> {
        names
            .iter()
            .find_map(|n| {
                attributes
                    .and_then(|a| a.get(*n))
                    .filter(|v| !v.is_null() && v.as_str() != Some(""))
            })
            .or_else(|| {
                attribute_items
                    .iter()
                    .find(|item| {
                        let key = first(&[item.get("key"), item.get("name"), item.get("label")])
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_lowercase();
                        names.contains(&key.as_str())
                    })
                    .and_then(|item| item.get("value"))
            })
    };
    let total = [
        get(data, &["content", "totalCount"]),
        get(data, &["tracks", "total"]),
        get(data, &["tracks", "totalCount"]),
        data.get("totalCount"),
        data.get("trackCount"),
        data.get("totalTracks"),
        get(data, &["attributes", "totalCount"]),
        get(data, &["attributes", "trackCount"]),
        get(data, &["attributes", "totalTracks"]),
        get(data, &["playlistAttributes", "totalCount"]),
        get(data, &["playlistAttributes", "trackCount"]),
        attribute_value(&["total", "totalcount", "trackcount", "totaltracks"]),
    ]
    .into_iter()
    .flatten()
    .filter(|v| !v.is_null() && v.as_str() != Some(""))
    .filter_map(|v| number(Some(v)))
    .find(|n| *n >= 0.0 && n.is_finite());
    let visibility_raw = first(&[
        data.get("visibility"),
        get(data, &["attributes", "visibility"]),
        attribute_value(&["visibility"]),
    ])
    .map(|v| {
        v.as_str()
            .map(str::to_lowercase)
            .unwrap_or_else(|| v.to_string().to_lowercase())
    })
    .unwrap_or_default();
    let public_raw = first(&[
        data.get("public"),
        data.get("isPublic"),
        get(data, &["attributes", "public"]),
        attribute_value(&["public", "ispublic"]),
    ]);
    let visibility = if ["public", "private", "unlisted"].contains(&visibility_raw.as_str()) {
        json!(visibility_raw)
    } else if public_raw.and_then(Value::as_bool) == Some(true) {
        json!("public")
    } else {
        Value::Null
    };
    let can_edit = data
        .get("canEdit")
        .is_some_and(|v| !v.is_null() && v != &json!(false))
        || (!self_id.is_empty() && owner_id.as_deref() == Some(self_id));
    Some(json!({
        "id": id,
        "provider": "spotify",
        "title": first(&[data.get("name"), data.get("title")]).and_then(Value::as_str).unwrap_or("Untitled playlist"),
        "url": format!("https://open.spotify.com/playlist/{id}"),
        "ownerId": owner_id,
        "ownerUrl": owner_id.as_ref().map(|o| format!("https://open.spotify.com/user/{}", urlencode(o))),
        "ownerName": text(first(&[owner_data.get("name"), owner_data.get("displayName")])),
        "artworkUrl": images(data.get("images").or_else(|| data.get("coverArt"))),
        "total": total.map(|t| json!(t as u64)).unwrap_or(Value::Null),
        "visibility": visibility,
        "isPublic": public_raw.and_then(Value::as_bool),
        "canEdit": can_edit,
    }))
}

/// Positive evidence from the raw fetchPlaylist object, before its normalized
/// display fields can hide missing or contradictory provider values.
fn public_playlist_verified(raw: &Value, requested_id: &str) -> bool {
    let uri = format!("spotify:playlist:{requested_id}");
    let identities = [
        ("id", requested_id),
        ("uri", uri.as_str()),
        ("_uri", uri.as_str()),
    ];
    if !identities
        .iter()
        .any(|&(key, expected)| raw.get(key).and_then(Value::as_str) == Some(expected))
        || identities.iter().any(|&(key, expected)| {
            raw.get(key)
                .is_some_and(|actual| actual.as_str() != Some(expected))
        })
    {
        return false;
    }
    let mut confirmed = false;
    let mut check = |key: &str, value: &Value| match key.to_ascii_lowercase().as_str() {
        "visibility" => {
            let public = value
                .as_str()
                .is_some_and(|text| text.eq_ignore_ascii_case("public"));
            confirmed |= public;
            public
        }
        "public" | "ispublic" => {
            let public = value.as_bool() == Some(true);
            confirmed |= public;
            public
        }
        "collaborative" | "iscollaborative" | "unlisted" | "isunlisted" | "private"
        | "isprivate" => value.as_bool() == Some(false),
        _ => true,
    };
    if raw
        .as_object()
        .is_none_or(|object| object.iter().any(|(key, value)| !check(key, value)))
    {
        return false;
    }
    for attributes in [&raw["attributes"], &raw["playlistAttributes"]] {
        if attributes
            .as_object()
            .is_some_and(|object| object.iter().any(|(key, value)| !check(key, value)))
        {
            return false;
        }
        if let Some(items) = attributes
            .as_array()
            .or_else(|| attributes["items"].as_array())
        {
            for item in items {
                for key in ["key", "name", "label"]
                    .into_iter()
                    .filter_map(|field| item[field].as_str())
                {
                    if !check(key, &item["value"]) {
                        return false;
                    }
                }
            }
        }
    }
    confirmed
}

// Do not replace an explicit provider position with our requested offset.
fn matches_page_offset(content: &Value, offset: u64) -> bool {
    [content.get("offset"), content.pointer("/pagingInfo/offset")]
        .into_iter()
        .flatten()
        .all(|value| value.as_u64().or_else(|| value.as_str()?.parse().ok()) == Some(offset))
}

#[cfg(test)]
#[test]
fn playlist_page_rejects_conflicting_reported_offsets() {
    assert!(matches_page_offset(&json!({}), 10));
    assert!(matches_page_offset(
        &json!({"pagingInfo":{"offset":10}}),
        10
    ));
    assert!(!matches_page_offset(&json!({"offset":0}), 10));
    assert!(!matches_page_offset(
        &json!({"offset":10,"pagingInfo":{"offset":0}}),
        10
    ));
}

#[cfg(test)]
#[test]
fn spotify_tracks_require_consistent_track_evidence_before_projection() {
    let id = "A".repeat(22);
    let uri = format!("spotify:track:{id}");
    let other = format!("spotify:track:{}", "B".repeat(22));
    let wrapper = json!({"_uri":uri});
    let track = json!({"__typename":"Track", "id":id, "uri":uri});
    assert_eq!(
        wrapped_spotify_track(&track, None, &wrapper)
            .unwrap()
            .unwrap()["trackId"],
        id
    );
    for data in [
        json!({"id":id,"uri":other}),
        json!({"id":id,"uri":uri,"_uri":other}),
        json!({"__typename":"Episode","id":id}),
        json!({"uri":format!("spotify:episode:{id}")}),
        json!({"id":id,"is_local":true}),
        json!({"id":"invalid"}),
    ] {
        assert!(wrapped_spotify_track(&data, None, &wrapper)
            .unwrap()
            .is_none());
    }
    assert!(
        wrapped_spotify_track(&track, None, &json!({"uri":other,"_uri":uri}))
            .unwrap()
            .is_none()
    );
}

#[cfg(test)]
#[test]
fn public_playlist_requires_consistent_raw_evidence() {
    let id = "A".repeat(22);
    for (fields, expected) in [
        (json!({}), false),
        (json!({"visibility":"public"}), true),
        (
            json!({"public":true,"isPublic":true,"collaborative":false}),
            true,
        ),
        (json!({"visibility":null,"public":true}), false),
        (json!({"visibility":"unlisted","public":true}), false),
        (json!({"public":false}), false),
        (json!({"public":true,"private":true}), false),
        (
            json!({"public":true,"playlistAttributes":{"visibility":"private"}}),
            false,
        ),
        (
            json!({"public":true,"attributes":[{"key":"isPrivate","value":true}]}),
            false,
        ),
        (
            json!({"public":true,"attributes":{"items":[{"name":"isPublic","value":false}]}}),
            false,
        ),
        (json!({"public":true,"collaborative":true}), false),
        (json!({"public":true,"uri":"spotify:playlist:other"}), false),
    ] {
        let mut raw = fields;
        raw["id"] = json!(id);
        assert_eq!(public_playlist_verified(&raw, &id), expected, "{raw}");
    }
}

pub(crate) fn urlencode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub struct SpotifyReader<'a> {
    pub verifier: &'a SpotifyVerifier,
    pub http: &'a dyn Http,
    pub cookie_header: &'a str,
    pub now_ms: u64,
}

impl SpotifyReader<'_> {
    pub(crate) async fn account_and_token(&self) -> Result<(String, String), ReadError> {
        let token = self
            .verifier
            .access_token(self.http, self.cookie_header, self.now_ms)
            .await?;
        let body = self
            .verifier
            .graphql(
                self.http,
                &token,
                "profileAttributes",
                json!({}),
                self.now_ms,
            )
            .await?;
        let account = body
            .pointer("/data/me/profile/uri")
            .and_then(Value::as_str)
            .and_then(|u| u.rsplit(':').next())
            .filter(|i| !i.is_empty())
            .ok_or(ReadError {
                code: "SIGN_IN_REQUIRED",
                message: "Spotify did not return a signed-in profile.".into(),
            })?
            .to_owned();
        Ok((account, token))
    }

    /// `{accountId, items, nextCursor, ...}` for the signed-in account's playlist library.
    pub async fn list_playlists(
        &self,
        limit: Option<u64>,
        cursor: Option<&str>,
    ) -> Result<Value, ReadError> {
        let limit = limit.unwrap_or(25).clamp(1, 50);
        let offset: u64 = cursor.and_then(|c| c.parse().ok()).unwrap_or(0);
        let (account, token) = self.account_and_token().await?;
        let body = self
            .verifier
            .graphql(
                self.http,
                &token,
                "libraryV3",
                json!({
                    "filters": ["Playlists"], "order": null, "textFilter": "",
                    "features": ["LIKED_SONGS", "YOUR_EPISODES_V2", "PRERELEASES", "EVENTS"],
                    "limit": limit, "offset": offset, "flatten": true,
                    "expandedFolders": [], "folderUri": null, "includeFoldersWhenFlattening": false,
                }),
                self.now_ms,
            )
            .await?;
        let library = body
            .pointer("/data/me/libraryV3")
            .filter(|v| !v.is_null())
            .ok_or_else(|| changed("Spotify playlist library response was not recognized."))?;
        let raw: Vec<Value> = library
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let unsupported_collections = raw
            .iter()
            .filter(|x| {
                let uri = first(&[
                    get(x, &["item", "data", "uri"]),
                    get(x, &["item", "data", "_uri"]),
                ])
                .and_then(Value::as_str)
                .unwrap_or("");
                uri.contains(":collection")
            })
            .count();
        let items: Vec<Value> = raw
            .iter()
            .filter_map(|x| {
                let wrapper = x.get("item")?;
                let typename = wrapper
                    .get("__typename")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !typename.to_lowercase().contains("playlist") {
                    return None;
                }
                spotify_playlist(wrapper.get("data").unwrap_or(&Value::Null), None, &account)
            })
            .collect();
        let consumed = raw.len() as u64;
        let total = number(library.get("totalCount")).map(|t| t as u64);
        let has_more = match total {
            None => consumed >= limit,
            Some(total) => offset + consumed < total,
        };
        let mut out = json!({
            "accountId": account,
            "items": items,
            "nextCursor": (consumed > 0 && has_more).then(|| (offset + consumed).to_string()),
        });
        if unsupported_collections > 0 {
            out["complete"] = json!(false);
            out["truncated"] = json!(true);
            out["unsupportedCollectionCount"] = json!(unsupported_collections);
        }
        Ok(out)
    }

    /// One playlist's header and a page of its entries.
    pub async fn get_playlist(
        &self,
        playlist_id: &str,
        limit: Option<u64>,
        cursor: Option<&str>,
    ) -> Result<Value, ReadError> {
        if !(10..=64).contains(&playlist_id.len())
            || !playlist_id.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            return Err(unsupported("Spotify playlist ID is invalid."));
        }
        let limit = limit.unwrap_or(50).clamp(1, 100);
        let offset: u64 = cursor.and_then(|c| c.parse().ok()).unwrap_or(0);
        let (account, token) = self.account_and_token().await?;
        let body = self
            .verifier
            .graphql(
                self.http,
                &token,
                "fetchPlaylist",
                json!({
                    "uri": format!("spotify:playlist:{playlist_id}"),
                    "offset": offset, "limit": limit, "enableWatchFeedEntrypoint": false,
                }),
                self.now_ms,
            )
            .await?;
        let raw = body
            .pointer("/data/playlistV2")
            .filter(|v| v.get("content").is_some_and(|c| !c.is_null()))
            .ok_or_else(|| changed("Spotify playlist response was not recognized."))?;
        let playlist = spotify_playlist(raw, None, &account);
        let raw_items: Vec<Value> = get(raw, &["content", "items"])
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut entries = Vec::new();
        for item in &raw_items {
            let wrapper = item.get("itemV2").cloned().unwrap_or_else(|| json!({}));
            let data = wrapper.get("data").cloned().unwrap_or_else(|| json!({}));
            let uid = first(&[item.get("uid"), wrapper.get("uid")]).and_then(Value::as_str);
            match wrapped_spotify_track(&data, uid, &wrapper)? {
                Some(track) => entries.push(track),
                None => entries.push(json!({
                    "entryId": uid, "trackId": null,
                    "title": first(&[data.get("name"), data.get("title")]).and_then(Value::as_str).unwrap_or("Unavailable track"),
                    "artist": "", "album": "", "durationSeconds": null, "url": null, "artworkUrl": null,
                    "available": false,
                })),
            }
        }
        let raw_total = get(raw, &["content", "totalCount"]);
        let total = number(raw_total).map(|t| t as u64);
        let public_page_count = raw_total.and_then(|count| {
            count
                .as_u64()
                .or_else(|| count.as_str()?.parse::<u64>().ok())
        });
        let consumed = raw_items.len() as u64;
        let has_more = match total {
            None => consumed >= limit,
            Some(total) => offset + consumed < total,
        };
        Ok(json!({
            "accountId": account,
            "playlist": playlist,
            "publicPlaylistVerified": public_playlist_verified(raw, playlist_id)
                && matches_page_offset(&raw["content"], offset)
                && get(raw, &["content", "items"]).is_some_and(Value::is_array)
                && public_page_count.is_some() && public_page_count == total,
            "entries": entries,
            "nextCursor": (consumed > 0 && has_more).then(|| (offset + consumed).to_string()),
            "total": total,
            "revision": first(&[raw.get("revisionId"), raw.get("snapshotId"), raw.get("revision")]).and_then(Value::as_str),
            "complete": !has_more,
        }))
    }
}

pub(crate) fn is_playlist_id(id: &str) -> bool {
    (10..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn verification_title(intent: Option<&str>) -> Option<String> {
    match intent {
        None => Some("Burrata verification".to_owned()),
        Some(id) => {
            let b = id.as_bytes();
            let shape_ok = b.len() == 36
                && b.iter().enumerate().all(|(i, c)| match i {
                    8 | 13 | 18 | 23 => *c == b'-',
                    _ => c.is_ascii_digit() || (b'a'..=b'f').contains(c),
                })
                && b[14] == b'4'
                && matches!(b[19], b'8' | b'9' | b'a' | b'b');
            shape_ok.then(|| format!("Burrata verification {id}"))
        }
    }
}

fn account_changed() -> ReadError {
    ReadError {
        code: "ACCOUNT_CHANGED",
        message: "Confirm the same Spotify account before creating the verification playlist."
            .into(),
    }
}

/// What a write did, so a caller never has to guess after a failure.
impl SpotifyReader<'_> {
    async fn mutate(&self, token: &str, name: &str, variables: Value) -> Result<(), ReadError> {
        self.verifier
            .graphql(self.http, token, name, variables, self.now_ms)
            .await
            .map(|_| ())
            .map_err(ReadError::from)
    }

    fn receipt(&self, account: &str, operation: &str, playlist_id: &str) -> Value {
        json!({
            "accountId": account,
            "receipt": {"provider": "spotify", "operation": operation, "playlistId": playlist_id,
                        "submittedAt": self.now_ms},
        })
    }

    /// Append tracks (100 at most, as `spotify:track:` URIs) to the end of a playlist.
    pub async fn add_tracks(
        &self,
        playlist_id: &str,
        track_uris: &[String],
    ) -> Result<Value, ReadError> {
        if !is_playlist_id(playlist_id) {
            return Err(unsupported("Spotify playlist ID is invalid."));
        }
        let valid = |u: &String| {
            u.strip_prefix("spotify:track:").is_some_and(|id| {
                (10..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric())
            })
        };
        if track_uris.is_empty() || track_uris.len() > 100 || !track_uris.iter().all(valid) {
            return Err(unsupported("Track URIs must be Spotify track IDs."));
        }
        let (account, token) = self.account_and_token().await?;
        self.mutate(
            &token,
            "addToPlaylist",
            json!({
                "playlistUri": format!("spotify:playlist:{playlist_id}"),
                "playlistItemUris": track_uris,
                "newPosition": {"moveType": "BOTTOM_OF_PLAYLIST", "fromUid": null},
            }),
        )
        .await?;
        Ok(self.receipt(&account, "addTracks", playlist_id))
    }

    fn entry_ids_ok(ids: &[String]) -> bool {
        !ids.is_empty() && ids.len() <= 100 && ids.iter().all(|x| x.len() <= 180)
    }

    /// Remove playlist entries by their entry (uid) ids.
    pub async fn remove_tracks(
        &self,
        playlist_id: &str,
        entry_ids: &[String],
    ) -> Result<Value, ReadError> {
        if !is_playlist_id(playlist_id) {
            return Err(unsupported("Spotify playlist ID is invalid."));
        }
        if !Self::entry_ids_ok(entry_ids) {
            return Err(unsupported("Playlist entry IDs are invalid."));
        }
        let (account, token) = self.account_and_token().await?;
        self.mutate(
            &token,
            "removeFromPlaylist",
            json!({
                "playlistUri": format!("spotify:playlist:{playlist_id}"), "uids": entry_ids,
            }),
        )
        .await?;
        Ok(self.receipt(&account, "removeTracks", playlist_id))
    }

    /// Move entries before another entry, or to the end when `before_entry_id` is `None`.
    pub async fn move_tracks(
        &self,
        playlist_id: &str,
        entry_ids: &[String],
        before_entry_id: Option<&str>,
    ) -> Result<Value, ReadError> {
        if !is_playlist_id(playlist_id) {
            return Err(unsupported("Spotify playlist ID is invalid."));
        }
        if !Self::entry_ids_ok(entry_ids) {
            return Err(unsupported("Playlist entry IDs are invalid."));
        }
        if before_entry_id.is_some_and(|b| b.len() > 180) {
            return Err(unsupported("The destination entry ID is invalid."));
        }
        let (account, token) = self.account_and_token().await?;
        let position = match before_entry_id.filter(|b| !b.is_empty()) {
            Some(uid) => json!({"moveType": "BEFORE_UID", "fromUid": uid}),
            None => json!({"moveType": "BOTTOM_OF_PLAYLIST", "fromUid": null}),
        };
        self.mutate(&token, "moveItemsInPlaylist", json!({
            "playlistUri": format!("spotify:playlist:{playlist_id}"), "uids": entry_ids, "newPosition": position,
        })).await?;
        Ok(self.receipt(&account, "moveTracks", playlist_id))
    }

    pub(crate) async fn catalog(&self, token: &str, url: &str) -> Result<Value, ReadError> {
        let response = self
            .http
            .send(crate::http::HttpRequest {
                method: "GET",
                url: url.to_owned(),
                headers: vec![
                    ("Authorization".into(), format!("Bearer {token}")),
                    ("Accept".into(), "application/json".into()),
                ],
                body: None,
                timeout: std::time::Duration::from_secs(15),
            })
            .await
            .map_err(|e| ReadError {
                code: "PROVIDER_CHANGED",
                message: e,
            })?;
        match response.status {
            401 => Err(ReadError {
                code: "SIGN_IN_REQUIRED",
                message: "Spotify rejected the signed-in session. Sign in to Spotify, then retry."
                    .into(),
            }),
            403 => Err(ReadError {
                code: "API_DENIED",
                message: "Spotify denied this catalog request.".into(),
            }),
            429 => Err(ReadError {
                code: "RATE_LIMITED",
                // The number is read back by the caller's cooldown.
                message: match response.retry_after {
                    Some(seconds) => format!(
                        "Spotify is rate limiting requests. Try again in {} seconds.",
                        seconds.clamp(1, 3600)
                    ),
                    None => "Spotify is rate limiting requests. Try again shortly.".into(),
                },
            }),
            404 => Err(ReadError {
                code: "API_DENIED",
                message: "Spotify does not expose this item through the current API.".into(),
            }),
            s if !(200..300).contains(&s) => Err(ReadError {
                code: "PROVIDER_CHANGED",
                message: format!("Spotify catalog request failed ({s})."),
            }),
            _ => Ok(response.json().unwrap_or(Value::Null)),
        }
    }

    /// Create the private, empty qualification playlist. A failure after the request was sent is
    /// reported as an unknown outcome: the caller must inspect the library, never retry.
    pub async fn create_verification_playlist(
        &self,
        account_id: &str,
        intent: Option<&str>,
    ) -> Result<Value, ReadError> {
        let title = verification_title(intent).ok_or_else(account_changed)?;
        let (account, token) = self.account_and_token().await?;
        if account != account_id {
            return Err(account_changed());
        }
        let unknown = |message: &str| ReadError {
            code: "MUTATION_OUTCOME_UNKNOWN",
            message: message.to_owned(),
        };
        let response = self
            .http
            .send(crate::http::HttpRequest {
                method: "POST",
                url: "https://api.spotify.com/v1/me/playlists".into(),
                headers: vec![
                    ("Authorization".into(), format!("Bearer {token}")),
                    ("Content-Type".into(), "application/json".into()),
                    ("Accept".into(), "application/json".into()),
                ],
                body: Some(json!({"name": title, "public": false, "collaborative": false}).to_string().into_bytes()),
                timeout: std::time::Duration::from_secs(15),
            })
            .await
            .map_err(|_| unknown("Playlist creation may have succeeded. Do not retry creation; inspect the provider library."))?;
        let id = response
            .json()
            .and_then(|b| b.get("id").and_then(Value::as_str).map(str::to_owned))
            .filter(|id| is_id22(id))
            .filter(|_| response.ok())
            .ok_or_else(|| unknown("Playlist creation response could not be verified. Do not retry creation; inspect the provider library."))?;
        Ok(json!({
            "accountId": account, "playlistId": id, "title": title,
            "status": "CREATED_REQUIRES_READBACK",
            "url": format!("https://open.spotify.com/playlist/{id}"),
        }))
    }

    /// Read back the created playlist and confirm it is owned, private and empty.
    pub async fn verify_verification_playlist(
        &self,
        account_id: &str,
        playlist_id: &str,
        intent: Option<&str>,
    ) -> Result<Value, ReadError> {
        let title = verification_title(intent).ok_or_else(|| ReadError {
            code: "ACCOUNT_CHANGED",
            message: "Verification requires the confirmed account and exact created playlist ID."
                .into(),
        })?;
        let (account, token) = self.account_and_token().await?;
        if account != account_id || !is_id22(playlist_id) {
            return Err(ReadError {
                code: "ACCOUNT_CHANGED",
                message:
                    "Verification requires the confirmed account and exact created playlist ID."
                        .into(),
            });
        }
        let raw = self
            .catalog(
                &token,
                &format!("https://api.spotify.com/v1/playlists/{playlist_id}"),
            )
            .await?;
        let page = raw.get("items").or_else(|| raw.get("tracks"));
        let empty = page.is_some_and(|p| {
            p.get("total").and_then(Value::as_u64) == Some(0)
                && p.get("items")
                    .and_then(Value::as_array)
                    .is_some_and(Vec::is_empty)
                && p.get("next").is_some_and(Value::is_null)
        });
        let ok = raw.get("id").and_then(Value::as_str) == Some(playlist_id)
            && get(&raw, &["owner", "id"]).and_then(Value::as_str) == Some(account.as_str())
            && raw.get("name").and_then(Value::as_str) == Some(title.as_str())
            && raw.get("public") == Some(&json!(false))
            && raw.get("collaborative") == Some(&json!(false))
            && empty;
        if !ok {
            return Err(changed("The created playlist could not be verified as owned, private, and empty. Do not retry creation."));
        }
        Ok(json!({
            "accountId": account,
            "playlist": {"id": playlist_id, "title": title, "ownerId": account, "visibility": "private", "canEdit": true},
            "total": 0, "entries": [], "nextCursor": null, "complete": true,
        }))
    }
}

impl SpotifyReader<'_> {
    /// Every entry of a playlist (entry id and track id), read page by page.
    async fn snapshot(&self, playlist_id: &str) -> Result<Vec<(String, String)>, ReadError> {
        let mut entries: Vec<(String, String)> = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..200 {
            let page = self
                .get_playlist(playlist_id, Some(100), cursor.as_deref())
                .await?;
            for row in page["entries"].as_array().into_iter().flatten() {
                match (row["entryId"].as_str(), row["trackId"].as_str()) {
                    (Some(e), Some(t)) if row["available"] == json!(true) => {
                        entries.push((e.to_owned(), t.to_owned()))
                    }
                    _ => {
                        return Err(changed(
                            "Spotify playlist has entries that cannot be edited safely.",
                        ))
                    }
                }
            }
            cursor = page["nextCursor"].as_str().map(str::to_owned);
            if cursor.is_none() {
                return if entries.len() <= 10_000 {
                    Ok(entries)
                } else {
                    Err(changed("Spotify playlist is too large to edit."))
                };
            }
        }
        Err(changed("Spotify playlist paging did not finish."))
    }

    /// Apply a reviewed sync plan: remove, add, then reorder to the desired order, and verify the
    /// result by reading the playlist back. Nothing is sent unless the live playlist still matches
    /// the snapshot the user reviewed. Any failure after the first write is an unknown outcome.
    pub async fn apply_reviewed_plan(&self, args: &Value) -> Result<Value, ReadError> {
        let conflict = || ReadError {
            code: "CONFLICT",
            message: "The Spotify playlist changed after preview. Review a new sync preview."
                .into(),
        };
        let invalid = || unsupported("The reviewed Spotify plan is invalid.");
        let map = args.as_object().ok_or_else(invalid)?;
        let allowed = [
            "previewApproved",
            "playlistId",
            "expectedEntries",
            "removeEntryIds",
            "addTrackUris",
            "desiredTrackUris",
            "syncPreview",
        ];
        if map.keys().any(|k| !allowed.contains(&k.as_str()))
            || map.get("previewApproved") != Some(&json!(true))
        {
            return Err(invalid());
        }
        let playlist_id = map
            .get("playlistId")
            .and_then(Value::as_str)
            .filter(|i| is_id22(i))
            .ok_or_else(invalid)?;
        let preview = map
            .get("syncPreview")
            .and_then(Value::as_object)
            .filter(|p| p.len() == 5)
            .ok_or_else(invalid)?;
        let text_ok = |k: &str, max: usize| {
            preview
                .get(k)
                .and_then(Value::as_str)
                .is_some_and(|s| s.len() <= max)
        };
        let id_ok = preview
            .get("previewId")
            .and_then(Value::as_str)
            .is_some_and(|s| {
                (8..=128).contains(&s.len())
                    && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            });
        let hash_ok = preview
            .get("remoteHash")
            .and_then(Value::as_str)
            .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()));
        if !id_ok
            || !hash_ok
            || !text_ok("baselineRevision", 256)
            || !text_ok("remoteRevision", 256)
        {
            return Err(invalid());
        }
        let (account, _) = self.account_and_token().await?;
        if preview.get("accountId").and_then(Value::as_str) != Some(account.as_str()) {
            return Err(invalid());
        }
        let strings = |key: &str| -> Result<Vec<String>, ReadError> {
            map.get(key)
                .and_then(Value::as_array)
                .ok_or_else(invalid)?
                .iter()
                .map(|v| v.as_str().map(str::to_owned).ok_or_else(invalid))
                .collect()
        };
        let removed = strings("removeEntryIds")?;
        let added = strings("addTrackUris")?;
        let desired = strings("desiredTrackUris")?;
        let track_uri = |u: &String| u.strip_prefix("spotify:track:").is_some_and(is_id22);
        if removed.len() + added.len() > 500
            || desired.len() > 10_000
            || !added.iter().all(track_uri)
            || !desired.iter().all(track_uri)
            || removed
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len()
                != removed.len()
        {
            return Err(invalid());
        }
        let before = self.snapshot(playlist_id).await?;
        let expected = map
            .get("expectedEntries")
            .and_then(Value::as_array)
            .ok_or_else(invalid)?;
        let same = expected.len() == before.len()
            && expected.iter().zip(&before).all(|(row, (e, t))| {
                row.as_object().is_some_and(|r| r.len() == 2)
                    && row["entryId"] == json!(e)
                    && row["trackId"] == json!(t)
            });
        if !same {
            return Err(conflict());
        }
        if removed
            .iter()
            .any(|id| !before.iter().any(|(e, _)| e == id))
        {
            return Err(invalid());
        }
        let mut remaining: std::collections::BTreeMap<String, usize> = Default::default();
        for (e, t) in &before {
            if !removed.contains(e) {
                *remaining.entry(t.clone()).or_default() += 1;
            }
        }
        for uri in &added {
            *remaining
                .entry(uri["spotify:track:".len()..].to_owned())
                .or_default() += 1;
        }
        let mut target: std::collections::BTreeMap<String, usize> = Default::default();
        for uri in &desired {
            *target
                .entry(uri["spotify:track:".len()..].to_owned())
                .or_default() += 1;
        }
        if remaining != target {
            return Err(conflict());
        }
        let unknown = |e: ReadError| {
            ReadError { code: "OUTCOME_UNKNOWN", message: format!("Spotify may have received playlist changes. Refresh the playlist before trying again. ({})", e.code) }
        };
        let mut applied = 0usize;
        for chunk in removed.chunks(100) {
            self.remove_tracks(playlist_id, chunk)
                .await
                .map_err(unknown)?;
            applied += chunk.len();
        }
        for chunk in added.chunks(100) {
            self.add_tracks(playlist_id, chunk).await.map_err(unknown)?;
            applied += chunk.len();
        }
        let after = self.snapshot(playlist_id).await.map_err(unknown)?;
        let mut queues: std::collections::HashMap<&str, std::collections::VecDeque<&str>> =
            Default::default();
        for (e, t) in &after {
            queues.entry(t.as_str()).or_default().push_back(e.as_str());
        }
        let mut desired_ids: Vec<String> = Vec::new();
        for uri in &desired {
            let id = queues
                .get_mut(&uri["spotify:track:".len()..])
                .and_then(|q| q.pop_front());
            desired_ids.push(id.ok_or_else(|| unknown(changed("order")))?.to_owned());
        }
        if queues.values().any(|q| !q.is_empty()) {
            return Err(unknown(changed("order")));
        }
        let mut order: Vec<String> = after.iter().map(|(e, _)| e.clone()).collect();
        for i in (0..desired_ids.len()).rev() {
            let id = &desired_ids[i];
            let position = order
                .iter()
                .position(|x| x == id)
                .ok_or_else(|| unknown(changed("order")))?;
            let next = desired_ids.get(i + 1);
            let in_place = match next {
                None => position == order.len() - 1,
                Some(n) => order.iter().position(|x| x == n) == Some(position + 1),
            };
            if !in_place {
                order.remove(position);
                let destination = match next {
                    None => order.len(),
                    Some(n) => order
                        .iter()
                        .position(|x| x == n)
                        .ok_or_else(|| unknown(changed("order")))?,
                };
                order.insert(destination, id.clone());
                self.move_tracks(
                    playlist_id,
                    std::slice::from_ref(id),
                    next.map(String::as_str),
                )
                .await
                .map_err(unknown)?;
                applied += 1;
            }
        }
        let verified = self.snapshot(playlist_id).await.map_err(unknown)?;
        let uris: Vec<String> = verified
            .iter()
            .map(|(_, t)| format!("spotify:track:{t}"))
            .collect();
        if uris != desired {
            return Err(unknown(changed("verify")));
        }
        Ok(
            json!({"accountId": account, "playlistId": playlist_id, "applied": applied, "status": "VERIFIED"}),
        )
    }
}
