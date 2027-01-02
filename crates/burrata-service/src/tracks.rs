//! Track projection and the `query_tracks` field rules (moved verbatim from
//! the app's automation module).
use crate::{CommandError, ErrorCode};
use burrata_core::models::Track;
use burrata_store::storage::Store;
use serde_json::{json, Value};

pub const QUERY_TRACK_PAGE_BYTES: usize = 256 * 1024;
pub const PRIVATE_QUERY_TRACK_FIELDS: &[&str] = &["localPath", "provenance"];
pub const QUERY_TRACK_FIELDS: &[&str] = &[
    "id",
    "title",
    "artist",
    "album",
    "albumArtist",
    "provider",
    "providerId",
    "durationSeconds",
    "releaseDate",
    "dateAdded",
    "isrc",
    "bpm",
    "key",
    "favorite",
    "disposition",
    "localAvailability",
    "owned",
    "localPath",
    "provenance",
];
pub const DEFAULT_QUERY_TRACK_FIELDS: &[&str] = &[
    "id",
    "title",
    "artist",
    "album",
    "provider",
    "durationSeconds",
    "localAvailability",
    "owned",
];

pub fn required_track(store: &Store, id: &str) -> Result<Track, CommandError> {
    store
        .get_track(id)
        .map_err(CommandError::failed)?
        .ok_or_else(|| CommandError::new(ErrorCode::NotFound, "Track was not found"))
}

/// The track a tool call names: the UI's own `track` object, exactly as the
/// desktop command receives it (a catalog or radio row need not be saved), or
/// a saved track's `trackId`. One rule for the desktop wrapper and the HTTP
/// call, so both hand the service the same track.
pub fn track_arg(store: &Store, a: &Value) -> Result<Track, CommandError> {
    match a.get("track") {
        Some(Value::Null) | None => {}
        Some(value) => {
            if !value.is_object() {
                return Err(CommandError::invalid_argument("track must be an object"));
            }
            let track: Track = serde_json::from_value(value.clone())
                .map_err(|_| CommandError::invalid_argument("Invalid track"))?;
            return Ok(track);
        }
    }
    match crate::args::optional_str_arg(a, "trackId", 512)? {
        Some(id) => required_track(store, &id),
        None => Err(CommandError::invalid_argument("Give a track or a trackId")),
    }
}

/// Who is calling a tool. Network callers (HTTP, daemon, paired devices, guests)
/// never see host file paths; only the desktop app's own in-process calls do.
/// The default is `Remote`, so a host must opt in explicitly.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CallerScope {
    #[default]
    Remote,
    LocalApp,
}

tokio::task_local! {
    static SCOPE: CallerScope;
}

impl CallerScope {
    /// The scope the host entered for this call with [`CallerScope::run`]; `Remote` otherwise.
    /// A host decides it in one place; contexts and result cleaning follow it.
    pub fn current() -> Self {
        SCOPE.try_with(|scope| *scope).unwrap_or_default()
    }

    pub async fn run<F: std::future::Future>(self, work: F) -> F::Output {
        SCOPE.scope(self, work).await
    }

    pub fn sync<T>(self, work: impl FnOnce() -> T) -> T {
        SCOPE.sync_scope(self, work)
    }

    pub fn shows_host_paths(self) -> bool {
        self == CallerScope::LocalApp
    }
}

/// `safe_track` for a known caller: the local app keeps the file fields.
pub fn track_for(scope: CallerScope, track: Track) -> Value {
    if scope.shows_host_paths() {
        serde_json::to_value(track).unwrap_or_else(|_| json!({}))
    } else {
        safe_track(track)
    }
}

/// `strip_file_fields` for a known caller (a no-op for the local app).
pub fn strip_file_fields_for(scope: CallerScope, value: &mut Value) {
    if !scope.shows_host_paths() {
        strip_file_fields(value);
    }
}

pub fn safe_track(track: Track) -> Value {
    let mut value = serde_json::to_value(track).unwrap_or_else(|_| json!({}));
    strip_file_fields(&mut value);
    value
}

pub fn strip_file_fields(value: &mut Value) {
    match value {
        Value::Object(object) => {
            object.retain(|key, value| {
                let k = key.to_ascii_lowercase();
                !(k.contains("filename")
                    || k.ends_with("path")
                    || k.ends_with("directory")
                    || k.ends_with("folder"))
                    && !value.as_str().is_some_and(is_local_resource_url)
            });
            for child in object.values_mut() {
                strip_file_fields(child);
            }
        }
        Value::Array(items) => {
            for child in items {
                strip_file_fields(child)
            }
        }
        _ => {}
    }
}

/// Apply the guest's Spotify grant to public artist/release crosslinks. The
/// caller resolves the grant for this request before invoking the projection.
pub fn project_guest_catalog_links(name: &str, result: &mut Value, spotify_allowed: bool) {
    if !matches!(
        name,
        "catalog_search_identity_links" | "catalog_search_release_links"
    ) {
        return;
    }
    let Some(groups) = result.as_object_mut() else {
        *result = json!({});
        return;
    };
    for links in groups.values_mut() {
        let public = links
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter_map(|link| guest_catalog_link(link, spotify_allowed))
            .collect::<Vec<_>>();
        *links = json!(public);
    }
}

fn guest_catalog_link(raw: &str, spotify_allowed: bool) -> Option<String> {
    let url = url::Url::parse(raw).ok()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let host = url.domain()?.trim_end_matches('.');
    let spotify = matches!(host, "spotify.com" | "spotify.link" | "spoti.fi")
        || host.ends_with(".spotify.com");
    if spotify && !spotify_allowed {
        return None;
    }
    // Keep an exact artist or album link even if the source attached share
    // tracking. Carry only the public item ID to the guest, never the query.
    if host == "open.spotify.com" {
        if let Some((kind, id)) = url.path().trim_matches('/').split_once('/') {
            if matches!(kind, "artist" | "album")
                && burrata_core::spotify_catalog_identity::valid_spotify_id(id)
            {
                return Some(format!("https://open.spotify.com/{kind}/{id}"));
            }
        }
    }
    // A grant for artist and album identity is not permission to follow
    // arbitrary Spotify redirects, listener profiles or playlist links.
    if spotify {
        return None;
    }
    burrata_core::public_url::shareable_link(raw)
}

/// What a guest never learns from a song row, in a call's reply or an event: where the host
/// keeps it, where it came from and what the host thinks of it.
pub fn strip_host_track_state(value: &mut Value) {
    match value {
        Value::Object(object) => {
            share_cover(object);
            object.remove("localPath");
            object.remove("accountId");
            // A local file's provider id is its path on the host.
            if object.get("provider").and_then(Value::as_str) == Some("local")
                && object.contains_key("providerId")
            {
                object.insert("providerId".into(), json!(""));
            }
            // An imported playlist link is the host's own address and may hold a password or key.
            let mut imported = false;
            if let Some(provenance) = object.get_mut("provenance").and_then(Value::as_object_mut) {
                imported = provenance.remove("playlistEntry").is_some();
                // Names another computer's user and file.
                provenance.remove("acquisition");
                provenance.remove("unverifiedPlaylistPath");
            }
            if imported {
                object.insert("sourceUrl".into(), json!(""));
            }
            for (key, field) in object.iter_mut() {
                match key.as_str() {
                    "assetId" | "disposition" | "dateAdded" => *field = Value::Null,
                    "favorite" if field.is_boolean() => *field = json!(false),
                    "localAvailability" if field.is_string() => *field = json!("none"),
                    "sourceUrl" | "previewUrl" if field.is_string() => {
                        let shared = field
                            .as_str()
                            .and_then(burrata_core::public_url::shareable_link);
                        *field = json!(shared.unwrap_or_default());
                    }
                    "title" => match field.as_str().and_then(bare_url_host) {
                        Some(host) => *field = json!(host),
                        None => strip_host_track_state(field),
                    },
                    _ => strip_host_track_state(field),
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(strip_host_track_state),
        Value::String(text) if url_has_sign_in(text) => text.clear(),
        _ => {}
    }
}

/// Leave a cover in a guest's row only when a guest may be given it: the
/// server's own cover route, inline image data or a shareable address.
fn share_cover(object: &mut serde_json::Map<String, Value>) {
    let Some(raw) = object.get("artworkUrl").and_then(Value::as_str) else {
        return;
    };
    if raw.starts_with("/v1/assets/artwork/track?track=") || raw.starts_with("data:image/") {
        return;
    }
    match burrata_core::public_url::shareable_art(raw) {
        Some(url) => object.insert("artworkUrl".into(), json!(url)),
        None => object.remove("artworkUrl"),
    };
}

/// Song rows built from what the host has saved or queued give a guest no
/// address at all: the guest plays them by id.
pub fn blank_song_addresses(value: &mut Value) {
    match value {
        Value::Object(object) => {
            for (key, field) in object.iter_mut() {
                if matches!(key.as_str(), "sourceUrl" | "previewUrl") && field.is_string() {
                    *field = json!("");
                    continue;
                }
                if key == "provenance" {
                    blank_private_links(field);
                }
                blank_song_addresses(field);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(blank_song_addresses),
        _ => {}
    }
}

/// An import keeps further addresses under names of its own: only plainly public ones stay.
fn blank_private_links(value: &mut Value) {
    match value {
        Value::String(text) => {
            let is_link = text.split_once("://").is_some_and(|(scheme, _)| {
                matches!(
                    scheme.trim().to_ascii_lowercase().as_str(),
                    "http" | "https"
                )
            });
            if is_link && burrata_core::public_url::shareable_link(text).is_none() {
                text.clear();
            }
        }
        Value::Array(items) => items.iter_mut().for_each(blank_private_links),
        Value::Object(object) => object.values_mut().for_each(blank_private_links),
        _ => {}
    }
}

/// Empty every song row's provenance: for a guest's playback and queue rows, where it holds
/// the host's ratings, tags, comments and file identities and the guest page reads none of it.
pub fn clear_provenance(value: &mut Value) {
    match value {
        Value::Object(object) => {
            for (key, field) in object.iter_mut() {
                if key == "provenance" {
                    *field = json!({});
                } else {
                    clear_provenance(field);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(clear_provenance),
        _ => {}
    }
}

/// The host name of a title that is only a web address (an imported playlist line with no
/// name): the address itself may carry a key.
pub fn bare_url_host(title: &str) -> Option<String> {
    let title = title.trim();
    if title.contains(char::is_whitespace) {
        return None;
    }
    url::Url::parse(title)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .and_then(|url| url.host_str().map(str::to_owned))
}

/// `https://name:password@host/…`
fn url_has_sign_in(text: &str) -> bool {
    text.split_once("://").is_some_and(|(scheme, rest)| {
        matches!(scheme, "http" | "https")
            && rest
                .split(['/', '?', '#'])
                .next()
                .is_some_and(|host| host.contains('@'))
    })
}

pub fn is_local_resource_url(value: &str) -> bool {
    url::Url::parse(value)
        .ok()
        .is_some_and(|url| matches!(url.scheme(), "file" | "asset"))
}

pub fn query_track_fields(arguments: &Value) -> Result<Vec<&str>, CommandError> {
    let Some(fields) = arguments.get("fields") else {
        return Ok(DEFAULT_QUERY_TRACK_FIELDS.to_vec());
    };
    let Some(fields) = fields
        .as_array()
        .filter(|fields| !fields.is_empty() && fields.len() <= QUERY_TRACK_FIELDS.len())
    else {
        return Err(CommandError::invalid_argument(
            "fields must be a nonempty list of supported track fields",
        ));
    };
    let mut selected = Vec::with_capacity(fields.len());
    for field in fields {
        let name = field
            .as_str()
            .filter(|name| QUERY_TRACK_FIELDS.contains(name))
            .ok_or_else(|| CommandError::invalid_argument("Unsupported track field"))?;
        if selected.contains(&name) {
            return Err(CommandError::invalid_argument("fields must be unique"));
        }
        selected.push(name);
    }
    Ok(selected)
}

pub fn query_track_availability(
    availability: Option<&str>,
    owned: Option<bool>,
) -> (Option<&str>, bool) {
    match (availability, owned) {
        (Some("local"), Some(false)) | (Some("missing" | "not-local"), Some(true)) => {
            (availability, true)
        }
        (None | Some("all"), Some(true)) => (Some("local"), false),
        (None | Some("all"), Some(false)) => (Some("not-local"), false),
        _ => (availability, false),
    }
}

pub fn project_query_track(track: Track, fields: &[&str]) -> Value {
    let values = fields
        .iter()
        .map(|&field| {
            let value = match field {
                "id" => json!(track.id),
                "title" => json!(track.title),
                "artist" => json!(track.artist),
                "album" => json!(track.album),
                "albumArtist" => json!(track.album_artist),
                "provider" => json!(track.provider),
                "providerId" => json!(track.provider_id),
                "durationSeconds" => json!(track.duration_seconds),
                "releaseDate" => json!(track.release_date),
                "dateAdded" => json!(track.date_added.as_ref().and_then(Value::as_str)),
                "isrc" => json!(track.isrc),
                "bpm" => json!(track.bpm),
                "key" => json!(track.key),
                "favorite" => json!(track.favorite),
                "disposition" => json!(track.disposition),
                "localAvailability" => json!(track.local_availability),
                "owned" => json!(track.local_availability == "available"),
                "localPath" => json!(track.local_path),
                "provenance" => query_track_provenance(&track),
                _ => Value::Null,
            };
            (field.to_owned(), value)
        })
        .collect();
    Value::Object(values)
}

pub fn query_track_provenance(track: &Track) -> Value {
    fn bounded_text(value: &Value) -> Option<&str> {
        value
            .as_str()
            .filter(|text| !text.is_empty() && text.len() <= 512)
    }

    let catalog = &track.provenance["catalog"];
    let catalog_refs = [
        "provider",
        "providerId",
        "trackId",
        "recordingId",
        "releaseId",
        "releaseGroupId",
        "artistId",
    ]
    .into_iter()
    .filter_map(|key| bounded_text(&catalog[key]).map(|value| (key.to_owned(), json!(value))))
    .collect::<serde_json::Map<_, _>>();
    json!({
        "sourceProvider": track.provider,
        "sourceId": track.provider_id,
        "acquisitionProvider": bounded_text(&track.provenance["acquisition"]["provider"]),
        "catalogRefs": catalog_refs,
    })
}

pub fn bounded_query_track_page(
    rows: Vec<Track>,
    fields: &[&str],
    total: usize,
    offset: usize,
    limit: usize,
) -> Result<Value, CommandError> {
    let mut bytes = 256; // Envelope, bounded counters and array delimiters.
    let mut items = Vec::new();
    for track in rows {
        let item = project_query_track(track, fields);
        let item_bytes = serde_json::to_vec(&item)
            .map_err(|error| CommandError::failed(error.to_string()))?
            .len();
        if bytes + item_bytes + 1 > QUERY_TRACK_PAGE_BYTES {
            if items.is_empty() {
                return Err(CommandError::new(
                    ErrorCode::ResponseTooLarge,
                    "One track exceeds the page budget. Request fewer fields.",
                ));
            }
            break;
        }
        bytes += item_bytes + 1;
        items.push(item);
    }
    let next = offset.saturating_add(items.len());
    let has_more = !items.is_empty() && next < total;
    Ok(
        json!({"items":items,"total":total,"offset":offset,"limit":limit,"hasMore":has_more,"nextCursor":(has_more && next <= 1_000_000).then_some(next)}),
    )
}

/// Remove local paths, private hosts and signed URLs from a native playback
/// snapshot before it leaves the host.
pub fn strip_native_playback_fields(value: &mut Value) {
    strip_file_fields(value);
    strip_private_playback_urls(value);
}

/// Remove owner-linked playlist provenance, retaining the video and other source metadata.
pub fn strip_linked_album_source(value: &mut Value) {
    match value {
        Value::Object(object) => {
            let key = burrata_providers::album_fallback::METADATA;
            if object
                .get(key)
                .is_some_and(|source| source["linked"] == true)
            {
                object.remove(key);
            }
            for child in object.values_mut() {
                strip_linked_album_source(child);
            }
        }
        Value::Array(items) => {
            for child in items {
                strip_linked_album_source(child);
            }
        }
        _ => {}
    }
}

fn strip_private_playback_urls(value: &mut Value) {
    match value {
        Value::Object(object) => {
            object.retain(|_, child| !child.as_str().is_some_and(is_private_or_signed_url));
            for child in object.values_mut() {
                strip_private_playback_urls(child);
            }
        }
        Value::Array(items) => {
            items.retain(|child| !child.as_str().is_some_and(is_private_or_signed_url));
            for child in items {
                strip_private_playback_urls(child);
            }
        }
        _ => {}
    }
}
fn is_private_or_signed_url(value: &str) -> bool {
    let Ok(url) = url::Url::parse(value) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return true;
    }
    if let Some(host) = url.host_str() {
        let host = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_ascii_lowercase();
        if matches!(host.as_str(), "localhost" | "localhost.localdomain")
            || host.ends_with(".localhost")
            || host.ends_with(".local")
        {
            return true;
        }
        if let Ok(ip) = host.parse::<std::net::IpAddr>() {
            let private = match ip {
                std::net::IpAddr::V4(ip) => {
                    ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_unspecified()
                }
                std::net::IpAddr::V6(ip) => {
                    ip.is_loopback()
                        || ip.is_unique_local()
                        || ip.is_unicast_link_local()
                        || ip.is_unspecified()
                }
            };
            if private {
                return true;
            }
        }
    }
    url.query_pairs().any(|(key, _)| {
        matches!(
            key.to_ascii_lowercase().as_str(),
            "sig"
                | "signature"
                | "lsig"
                | "token"
                | "access_token"
                | "auth"
                | "authorization"
                | "credential"
                | "x-amz-signature"
                | "x-amz-credential"
                | "x-goog-signature"
                | "x-goog-credential"
                | "expires"
                | "expire"
                | "policy"
                | "key-pair-id"
                | "hdnea"
                | "pot"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guest_artist_and_release_links_preserve_public_identities_in_their_grant() {
        let artist = format!("https://open.spotify.com/artist/{}", "a".repeat(22));
        let album = format!("https://open.spotify.com/album/{}", "b".repeat(22));
        let discogs = "https://www.discogs.com/artist/31";
        let musicbrainz = "https://musicbrainz.org/artist/a324e018-ebad-498d-a002-0b7eeaa0b07b";
        let input = json!({
            "artist:musicbrainz:a": [discogs, format!("{artist}?si=public-share-ref"), musicbrainz],
            "musicbrainz:b": [format!("{album}?si=public-share-ref"), "https://i.example.net/spotify"],
        });
        for name in [
            "catalog_search_identity_links",
            "catalog_search_release_links",
        ] {
            let mut allowed = input.clone();
            project_guest_catalog_links(name, &mut allowed, true);
            assert_eq!(
                allowed["artist:musicbrainz:a"],
                json!([discogs, artist, musicbrainz])
            );
            assert_eq!(
                allowed["musicbrainz:b"],
                json!([album, "https://i.example.net/spotify"])
            );
            let mut denied = input.clone();
            project_guest_catalog_links(name, &mut denied, false);
            assert_eq!(
                denied["artist:musicbrainz:a"],
                json!([discogs, musicbrainz])
            );
            assert_eq!(
                denied["musicbrainz:b"],
                json!(["https://i.example.net/spotify"])
            );
        }
    }

    #[test]
    fn guest_catalog_link_projection_strips_unsafe_values_and_leaves_other_tools_alone() {
        let mut result = json!({"row": [
            "https://spotify.link/short-link", "https://open.spotify.com./artist/a",
            "https://files.example/a?credential=private", "http://artist.example/artist",
            "https://private.ts.net/artist", "https://identity.example:8443/artist",
            "https://user@example.org/artist", {"url":"https://example.net"}, null,
            "https://www.youtube.com/watch?v=abcdefghijk&extra=private",
        ]});
        let before = result.clone();
        project_guest_catalog_links("get_artist_profile", &mut result, false);
        assert_eq!(result, before);
        project_guest_catalog_links("catalog_search_identity_links", &mut result, true);
        assert_eq!(
            result,
            json!({"row": ["https://www.youtube.com/watch?v=abcdefghijk"]})
        );
    }

    #[test]
    fn a_saved_song_keeps_only_public_links_in_its_provenance() {
        let mut row = json!({"streamUrl": "https://host.example/v1/stream/a?sig=1", "provenance": {
            "additionalSourceUrl": "https://files.example/a?key=hidden",
            "importMetadata": {"sourceURL": " HTTPS://files.example/b?key=hidden", "note": "a://b is text"},
            "links": ["https://files.example/c?key=hidden", "https://www.youtube.com/watch?v=abcdefghijk"]
        }});
        blank_song_addresses(&mut row);
        assert!(!row.to_string().contains("hidden"), "{row}");
        assert_eq!(row["streamUrl"], "https://host.example/v1/stream/a?sig=1");
        assert_eq!(row["provenance"]["importMetadata"]["note"], "a://b is text");
        assert_eq!(
            row["provenance"]["links"][1],
            "https://www.youtube.com/watch?v=abcdefghijk"
        );
    }
}
