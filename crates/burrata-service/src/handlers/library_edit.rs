//! Library edits: track metadata, saving catalog tracks to the library,
//! restoring deleted playlists and manual artist-link overrides.
use crate::{
    args::{str_arg, string_array},
    support::{dry_run_requested, planned_change},
    tracks::{required_track, track_for},
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_providers::artists::ArtistRef;
use burrata_store::storage::{
    artist_links::Decision,
    library::{normalize_library_artist_credits, LibraryArtistCredit},
};
use serde_json::{json, Map, Value};

pub(super) const NAMES: &[&str] = &[
    "update_track",
    "save_library_tracks",
    "list_deleted_collections",
    "restore_collection",
    "get_artist_overrides",
    "set_artist_override",
];

const MAX_SAVE_TRACKS: usize = 500;

/// Text fields that must keep a value.
const REQUIRED_TEXT: &[&str] = &["title", "artist"];
/// Text fields that an empty string or null clears.
const OPTIONAL_TEXT: &[&str] = &[
    "version",
    "album",
    "albumArtist",
    "recordingDate",
    "label",
    "genre",
    "releaseDate",
    "isrc",
    "catalogNumber",
    "key",
];
const OPTIONAL_COUNT: &[&str] = &["trackNumber", "trackTotal", "discNumber", "discTotal"];
/// Every field `update_track` may change.
const EDITABLE_FIELDS: &[&str] = &[
    "title",
    "artist",
    "version",
    "album",
    "albumArtist",
    "recordingDate",
    "label",
    "genre",
    "releaseDate",
    "isrc",
    "catalogNumber",
    "key",
    "trackNumber",
    "trackTotal",
    "discNumber",
    "discTotal",
    "bpm",
    "remixers",
];

fn fail(error: impl std::fmt::Display) -> CommandError {
    CommandError::failed(error.to_string())
}

fn invalid(message: impl Into<String>) -> CommandError {
    CommandError::invalid_argument(message)
}

/// Validate one `update_track` field value; returns the JSON to store.
fn field_value(key: &str, value: &Value) -> Result<Value, CommandError> {
    if REQUIRED_TEXT.contains(&key) {
        let text = value.as_str().map(str::trim).unwrap_or_default();
        if text.is_empty() || text.chars().count() > 500 {
            return Err(invalid(format!("{key} must contain 1-500 characters")));
        }
        return Ok(json!(text));
    }
    if OPTIONAL_TEXT.contains(&key) {
        return match value {
            Value::Null => Ok(Value::Null),
            Value::String(text) if text.trim().is_empty() => Ok(Value::Null),
            Value::String(text) if text.chars().count() <= 500 => Ok(json!(text.trim())),
            _ => Err(invalid(format!(
                "{key} must be text of at most 500 characters, or null to clear it"
            ))),
        };
    }
    if OPTIONAL_COUNT.contains(&key) {
        return match value {
            Value::Null => Ok(Value::Null),
            Value::Number(n) if n.as_u64().is_some_and(|n| n <= 100_000) => Ok(value.clone()),
            _ => Err(invalid(format!(
                "{key} must be a whole number, or null to clear it"
            ))),
        };
    }
    match key {
        "bpm" => match value {
            Value::Null => Ok(Value::Null),
            Value::Number(n)
                if n.as_f64()
                    .is_some_and(|n| n.is_finite() && n > 0.0 && n < 1000.0) =>
            {
                Ok(value.clone())
            }
            _ => Err(invalid(
                "bpm must be a positive number, or null to clear it",
            )),
        },
        "remixers" => match value {
            Value::Null => Ok(Value::Null),
            Value::Array(items)
                if items.len() <= 32
                    && items.iter().all(|i| {
                        i.as_str()
                            .is_some_and(|s| !s.trim().is_empty() && s.len() <= 500)
                    }) =>
            {
                Ok(value.clone())
            }
            _ => Err(invalid(
                "remixers must be up to 32 non-empty names, or null to clear it",
            )),
        },
        other => Err(invalid(format!(
            "Unknown field {other}; editable fields are title, artist, {}, {}, bpm and remixers",
            OPTIONAL_TEXT.join(", "),
            OPTIONAL_COUNT.join(", ")
        ))),
    }
}

fn artist_ref_arg(a: &Value, key: &str) -> Result<ArtistRef, CommandError> {
    let value = a
        .get(key)
        .cloned()
        .ok_or_else(|| invalid(format!("{key} is required")))?;
    let artist: ArtistRef =
        serde_json::from_value(value).map_err(|e| invalid(format!("{key}: {e}")))?;
    if artist.provider.trim().is_empty()
        || artist.provider.len() > 64
        || artist.id.trim().is_empty()
        || artist.id.len() > 512
    {
        return Err(invalid(format!("{key} needs a provider and an ID")));
    }
    Ok(artist)
}

fn overrides_json(overrides: &burrata_store::storage::artist_links::Overrides) -> Value {
    serde_json::to_value(overrides).unwrap_or_else(|_| json!({}))
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        match name {
            "update_track" => {
                // The editor sends the whole edited `track`; the fields that differ from the
                // stored row are the change. A call with credits alone leaves the fields be.
                let edited_row = match a.get("track") {
                    Some(Value::Object(row)) => Some(row.clone()),
                    None | Some(Value::Null) => None,
                    Some(_) => return Err(invalid("track must be an object")),
                };
                let track_id = match &edited_row {
                    Some(row) => row
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|id| !id.is_empty() && id.len() <= 300)
                        .map(str::to_owned)
                        .ok_or_else(|| invalid("track needs an id"))?,
                    None => str_arg(&a, "trackId", 300)?,
                };
                let credits_only = edited_row.is_some()
                    && a.get("libraryArtistCredits").is_some_and(|v| !v.is_null());
                let fields = match (&edited_row, a.get("fields")) {
                    (Some(_), _) if credits_only => Map::new(),
                    (Some(row), _) => {
                        let stored = serde_json::to_value(required_track(&ctx.store, &track_id)?)
                            .map_err(fail)?;
                        let mut changed = Map::new();
                        for key in EDITABLE_FIELDS {
                            if let Some(value) = row.get(*key) {
                                if stored.get(*key).unwrap_or(&Value::Null) != value {
                                    changed.insert((*key).to_owned(), value.clone());
                                }
                            }
                        }
                        changed
                    }
                    (None, None | Some(Value::Null)) => Map::new(),
                    (None, Some(Value::Object(fields))) => fields.clone(),
                    (None, Some(_)) => return Err(invalid("fields must be an object")),
                };
                let credits = match a.get("libraryArtistCredits") {
                    None | Some(Value::Null) => None,
                    Some(value) => {
                        let credits: Vec<LibraryArtistCredit> =
                            serde_json::from_value(value.clone())
                                .map_err(|e| invalid(format!("libraryArtistCredits: {e}")))?;
                        Some(normalize_library_artist_credits(credits).map_err(fail)?)
                    }
                };
                if fields.is_empty() && credits.is_none() && edited_row.is_some() {
                    // Nothing differs: the edit is already in place.
                    return Ok(
                        json!({"track": track_for(ctx.caller, required_track(&ctx.store, &track_id)?), "changes": []}),
                    );
                }
                if fields.is_empty() && credits.is_none() {
                    return Err(invalid(
                        "Give fields, libraryArtistCredits or both to change",
                    ));
                }
                let mut checked = Map::new();
                for (key, value) in &fields {
                    checked.insert(key.clone(), field_value(key, value)?);
                }
                let _guard = ctx.mutations.lock().await;
                let track = required_track(&ctx.store, &track_id)?;
                let before = serde_json::to_value(&track).map_err(fail)?;
                let mut after = before.clone();
                for (key, value) in &checked {
                    after[key] = value.clone();
                }
                let changes: Vec<Value> = checked
                    .keys()
                    .filter(|key| before[key.as_str()] != after[key.as_str()])
                    .map(|key| json!({"field": key, "from": before[key.as_str()], "to": after[key.as_str()]}))
                    .collect();
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        "update_track",
                        json!({
                            "trackId": track_id,
                            "changes": changes,
                            "libraryArtistCredits": credits.as_ref().map(|c| serde_json::to_value(c).unwrap_or_default()),
                            "changed": !changes.is_empty() || credits.is_some(),
                        }),
                    ));
                }
                let mut updated = track;
                if !changes.is_empty() {
                    let edited: burrata_core::models::Track =
                        serde_json::from_value(after).map_err(fail)?;
                    updated = ctx.store.update_track(&edited).map_err(fail)?;
                    // Like the editor: re-analyse the track's own files.
                    let recording = ctx.store.recording_id(&updated.id).map_err(fail)?;
                    let ids = ctx
                        .store
                        .list_track_files(&updated.id)
                        .map_err(fail)?
                        .into_iter()
                        .filter(|asset| {
                            asset.recording_id == recording
                                && asset.processing != "external-readonly"
                        })
                        .map(|asset| asset.id)
                        .collect::<Vec<_>>();
                    if !ids.is_empty() {
                        let _ = ctx.analysis.queue(Some(ids), true);
                    }
                }
                if let Some(credits) = credits {
                    updated = ctx
                        .store
                        .update_library_artist_credits(&track_id, credits)
                        .map_err(fail)?;
                }
                ctx.notify_library();
                Ok(json!({"track": track_for(ctx.caller, updated), "changes": changes}))
            }
            "save_library_tracks" => {
                // The app sends its own track rows (catalog, radio or saved); `trackIds` names saved ones.
                let tracks: Vec<burrata_core::models::Track> = match a.get("tracks") {
                    Some(rows) if !rows.is_null() => serde_json::from_value(rows.clone())
                        .map_err(|_| invalid("tracks must be a list of tracks"))?,
                    _ => {
                        let ids = string_array(&a, "trackIds", MAX_SAVE_TRACKS)?;
                        let mut found = Vec::with_capacity(ids.len());
                        for id in &ids {
                            found.push(required_track(&ctx.store, id)?);
                        }
                        found
                    }
                };
                if tracks.is_empty() {
                    return Err(invalid("Give at least one track"));
                }
                if tracks.len() > MAX_SAVE_TRACKS {
                    return Err(invalid("At most 500 tracks at a time"));
                }
                if dry_run_requested(&a)? {
                    let ids: Vec<&str> = tracks.iter().map(|t| t.id.as_str()).collect();
                    return Ok(planned_change(
                        "save_library_tracks",
                        json!({"trackIds": ids, "count": tracks.len()}),
                    ));
                }
                let _guard = ctx.mutations.lock().await;
                let saved = crate::shared::save_library_tracks(
                    &ctx.store,
                    &ctx.artists,
                    &ctx.acquisition,
                    &ctx.connections,
                    tracks,
                )
                .await
                .map_err(fail)?;
                ctx.notify_library();
                Ok(json!({"savedCount": saved.len(), "savedTrackIds": saved}))
            }
            "list_deleted_collections" => {
                let items = ctx.store.list_deleted_collections().map_err(fail)?;
                Ok(json!({"items": items, "total": items.len()}))
            }
            "restore_collection" => {
                let id = str_arg(&a, "collectionId", 300)?;
                let _guard = ctx.mutations.lock().await;
                if a.get("removedSongs").and_then(Value::as_bool) == Some(true) {
                    let ids = a
                        .get("entryIds")
                        .map(|_| string_array(&a, "entryIds", 5000))
                        .transpose()?;
                    let dry = dry_run_requested(&a)?;
                    let _library_write = ctx.store.try_library_write().map_err(fail)?;
                    let collection = ctx
                        .store
                        .restore_captured_songs(&id, ids.as_deref(), dry)
                        .map_err(fail)?;
                    if dry {
                        return Ok(planned_change("restore_collection", json!(collection)));
                    }
                    ctx.notify_library();
                    return Ok(json!(collection));
                }
                if dry_run_requested(&a)? {
                    let deleted = ctx.store.list_deleted_collections().map_err(fail)?;
                    let found = deleted.iter().find(|c| c.id == id);
                    return Ok(planned_change(
                        "restore_collection",
                        json!({
                            "collectionId": id,
                            "deleted": found.is_some(),
                            "name": found.map(|c| c.name.clone()),
                            "trackCount": found.map(|c| c.track_count),
                        }),
                    ));
                }
                let _library_write = ctx.store.try_library_write().map_err(fail)?;
                let collection = ctx.store.restore_collection(&id).map_err(fail)?;
                ctx.notify_library();
                Ok(json!(collection))
            }
            "get_artist_overrides" => {
                let artist = artist_ref_arg(&a, "artist")?;
                let overrides = ctx.store.artist_overrides(&artist).map_err(fail)?;
                Ok(overrides_json(&overrides))
            }
            "set_artist_override" => {
                let artist = artist_ref_arg(&a, "artist")?;
                let target = artist_ref_arg(&a, "target")?;
                let decision = match str_arg(&a, "decision", 16)?.as_str() {
                    "link" => Decision::Link,
                    "unlink" => Decision::Unlink,
                    "clear" => Decision::Clear,
                    _ => return Err(invalid("decision must be link, unlink or clear")),
                };
                let _guard = ctx.mutations.lock().await;
                let current = ctx.store.artist_overrides(&artist).map_err(fail)?;
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        "set_artist_override",
                        json!({
                            "artist": artist,
                            "target": target,
                            "decision": a["decision"],
                            "linked": current.links.contains(&target),
                            "unlinked": current.unlinks.contains(&target),
                        }),
                    ));
                }
                ctx.store
                    .set_artist_override(&artist, &target, decision)
                    .map_err(|error| CommandError::new(ErrorCode::InvalidArgument, error))?;
                ctx.notify_library();
                let overrides = ctx.store.artist_overrides(&artist).map_err(fail)?;
                Ok(overrides_json(&overrides))
            }
            other => Err(CommandError::new(
                ErrorCode::UnknownTool,
                format!("Unknown tool: {other}"),
            )),
        }
    })
}
