//! Seek-bar bookmarks: list, rename or annotate, and delete.
use crate::{
    args::{optional_str_arg, str_arg, usize_arg, MAX_PAGE},
    support::{dry_run_requested, planned_change},
    tracks::{required_track, strip_file_fields},
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_store::storage::bookmarks::{
    TrackBookmark, MAX_BOOKMARK_NAME_CHARS, MAX_BOOKMARK_NOTE_CHARS,
};
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &[
    "list_track_bookmarks",
    "update_track_bookmark",
    "delete_track_bookmark",
];

/// A bookmark as the tools return it: the embedded track snapshot carries no
/// local file paths.
fn safe_bookmark(bookmark: &TrackBookmark) -> Value {
    let mut value = serde_json::to_value(bookmark).unwrap_or_else(|_| json!({}));
    strip_file_fields(&mut value);
    value
}

fn required_bookmark(ctx: &ServiceCtx, id: &str) -> Result<TrackBookmark, CommandError> {
    ctx.store
        .get_track_bookmark(id)
        .map_err(CommandError::failed)?
        .ok_or_else(|| CommandError::new(ErrorCode::NotFound, "Bookmark was not found"))
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        match name {
            "list_track_bookmarks" => {
                let offset = usize_arg(&a, "offset", 1_000_000)?.unwrap_or(0);
                let limit = usize_arg(&a, "limit", MAX_PAGE)?.unwrap_or(25).max(1);
                let (items, total) = if let Some(track_id) = optional_str_arg(&a, "trackId", 300)? {
                    let track = required_track(&ctx.store, &track_id)?;
                    let key =
                        burrata_providers::playing_track_detections::track_bookmark_source_key(
                            &ctx.store, &track,
                        )
                        .map_err(CommandError::failed)?;
                    let all = ctx
                        .store
                        .list_track_bookmarks(&key)
                        .map_err(CommandError::failed)?;
                    let total = all.len() as u64;
                    (
                        all.into_iter().skip(offset).take(limit).collect::<Vec<_>>(),
                        total,
                    )
                } else {
                    let page = ctx
                        .store
                        .list_all_track_bookmarks(
                            optional_str_arg(&a, "query", 200)?.as_deref(),
                            limit as u32,
                            offset as u32,
                        )
                        .map_err(CommandError::failed)?;
                    (page.items, page.total)
                };
                Ok(json!({
                    "items": items.iter().map(safe_bookmark).collect::<Vec<_>>(),
                    "offset": offset,
                    "limit": limit,
                    "total": total,
                    "hasMore": (offset as u64).saturating_add(limit as u64) < total,
                }))
            }
            "update_track_bookmark" => {
                let id = str_arg(&a, "id", 300)?;
                let name = optional_str_arg(&a, "name", MAX_BOOKMARK_NAME_CHARS)?;
                // An empty note clears it, so it is read without the empty filter.
                let note = match a.get("note") {
                    None => None,
                    Some(Value::String(text))
                        if text.chars().count() <= MAX_BOOKMARK_NOTE_CHARS =>
                    {
                        Some(text.clone())
                    }
                    Some(_) => {
                        return Err(CommandError::invalid_argument(format!(
                            "note must be text of at most {MAX_BOOKMARK_NOTE_CHARS} characters"
                        )))
                    }
                };
                if name.is_none() && note.is_none() {
                    return Err(CommandError::invalid_argument(
                        "Give a name, a note or both to update",
                    ));
                }
                let _guard = ctx.mutations.lock().await;
                let current = required_bookmark(ctx, &id)?;
                let next_name = name.unwrap_or_else(|| current.name.clone());
                let next_note = note.unwrap_or_else(|| current.note.clone());
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        "update_track_bookmark",
                        json!({
                            "id": id,
                            "from": {"name": current.name, "note": current.note},
                            "to": {"name": next_name, "note": next_note},
                            "changed": next_name != current.name || next_note != current.note,
                        }),
                    ));
                }
                let updated = ctx
                    .store
                    .update_track_bookmark(&id, &next_name, &next_note)
                    .map_err(CommandError::failed)?;
                Ok(safe_bookmark(&updated))
            }
            "delete_track_bookmark" => {
                let id = str_arg(&a, "id", 300)?;
                let _guard = ctx.mutations.lock().await;
                if dry_run_requested(&a)? {
                    let current = ctx
                        .store
                        .get_track_bookmark(&id)
                        .map_err(CommandError::failed)?;
                    return Ok(planned_change(
                        "delete_track_bookmark",
                        json!({
                            "id": id,
                            "exists": current.is_some(),
                            "name": current.as_ref().map(|b| b.name.clone()),
                            "positionSeconds": current.as_ref().map(|b| b.position_seconds),
                        }),
                    ));
                }
                let deleted = ctx
                    .store
                    .delete_track_bookmark(&id)
                    .map_err(CommandError::failed)?;
                Ok(json!({"id": id, "deleted": deleted}))
            }
            other => Err(CommandError::new(
                ErrorCode::UnknownTool,
                format!("Unknown tool: {other}"),
            )),
        }
    })
}
