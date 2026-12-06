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
