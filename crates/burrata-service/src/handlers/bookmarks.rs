//! Seek-bar bookmarks: list, rename or annotate, and delete.
use crate::{
    args::{optional_str_arg, str_arg, usize_arg, MAX_PAGE},
    support::{dry_run_requested, planned_change},
    tracks::{strip_file_fields_for, track_arg},
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_store::storage::bookmarks::{
    TrackBookmark, MAX_BOOKMARK_NAME_CHARS, MAX_BOOKMARK_NOTE_CHARS,
};
use serde_json::{json, Value};

/// The library-wide listing page the UI asks for (its page size is 500).
const MAX_BOOKMARK_PAGE: usize = 500;

pub(super) const NAMES: &[&str] = &[
    "create_track_bookmark",
    "list_track_bookmarks",
    "update_track_bookmark",
    "delete_track_bookmark",
];

/// A bookmark as the tools return it: the embedded track snapshot carries no
/// local file paths.
/// File fields are kept only for a caller who sees this computer's paths.
fn safe_bookmark(ctx: &ServiceCtx, bookmark: &TrackBookmark) -> Value {
    let mut value = serde_json::to_value(bookmark).unwrap_or_else(|_| json!({}));
    strip_file_fields_for(ctx.caller, &mut value);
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
            "create_track_bookmark" => {
                let track = track_arg(&ctx.store, &a)?;
                let position = a
                    .get("positionSeconds")
                    .and_then(Value::as_f64)
                    .ok_or_else(|| CommandError::invalid_argument("positionSeconds is required"))?;
                let name = optional_str_arg(&a, "name", MAX_BOOKMARK_NAME_CHARS)?;
                let _guard = ctx.mutations.lock().await;
                let bookmark = crate::shared::create_track_bookmark(
                    &ctx.store,
                    &track,
                    position,
                    name.as_deref(),
                )
                .map_err(CommandError::failed)?;
                Ok(safe_bookmark(ctx, &bookmark))
            }
            "list_track_bookmarks" => {
                let offset = usize_arg(&a, "offset", 1_000_000)?.unwrap_or(0);
                let for_track = a.get("track").is_some_and(|v| !v.is_null())
                    || optional_str_arg(&a, "trackId", 512)?.is_some();
                let limit = usize_arg(&a, "limit", MAX_BOOKMARK_PAGE)?
                    // One track's bookmarks are all returned unless a page is asked for.
                    .unwrap_or(if for_track { MAX_PAGE } else { 25 })
                    .max(1);
                let (items, total) = if for_track {
                    let track = track_arg(&ctx.store, &a)?;
                    let all = crate::shared::list_track_bookmarks(&ctx.store, &track)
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
                    "items": items.iter().map(|row| safe_bookmark(ctx, row)).collect::<Vec<_>>(),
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
                let updated = crate::shared::update_track_bookmark(
                    &ctx.store,
                    &id,
                    Some(next_name),
                    Some(next_note),
                )
                .map_err(CommandError::failed)?;
                Ok(safe_bookmark(ctx, &updated))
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
