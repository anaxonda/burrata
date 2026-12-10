//! User notes: list, read, write and delete.
use crate::{
    args::{cursor_arg, optional_str_arg, usize_arg, MAX_PAGE},
    notes::{applicable_notes, note_json, resolve_target},
    support::{dry_run_requested, planned_change},
    BoxFuture, CommandError, ServiceCtx,
};
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &["list_notes", "get_notes", "set_note", "delete_note"];

fn invalid_or_failed(message: String) -> CommandError {
    if message.contains("empty")
        || message.contains("invalid")
        || message.contains("Unknown")
        || message.contains("Only track")
        || message.contains("position")
        || message.contains("must be")
    {
        CommandError::invalid_argument(message)
    } else if message.contains("no longer exists") || message.contains("not found") {
        CommandError::new(crate::ErrorCode::NotFound, message)
    } else {
        CommandError::failed(message)
    }
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let result = match name {
            "list_notes" => {
                let kind = optional_str_arg(&a, "kind", 30)?;
                let query = optional_str_arg(&a, "query", 200)?;
                let limit = usize_arg(&a, "limit", MAX_PAGE)?.unwrap_or(25).max(1);
                let offset = match cursor_arg(&a)? {
                    None => 0,
                    Some(cursor) => cursor
                        .parse::<usize>()
                        .ok()
                        .filter(|offset| *offset <= 1_000_000)
                        .ok_or_else(|| CommandError::invalid_argument("cursor is not valid"))?,
                };
                let page = ctx
                    .store
                    .list_notes(
                        kind.as_deref(),
                        query.as_deref(),
                        limit as u32,
                        offset as u32,
                    )
                    .map_err(invalid_or_failed)?;
                let next = offset + page.items.len();
                json!({
                    "notes": page.items.into_iter().map(note_json).collect::<Vec<_>>(),
                    "total": page.total,
                    "nextCursor": if (next as u64) < page.total { Some(next.to_string()) } else { None },
                })
            }
            "get_notes" => {
                if a.get("kind").is_some() {
                    let target = resolve_target(&ctx.store, &a)?;
                    let note = ctx
                        .store
                        .get_note(&target.kind, &target.key)
                        .map_err(CommandError::failed)?;
                    json!({
                        "kind": target.kind,
                        "targetKey": target.key,
                        "note": note.map(note_json),
                    })
                } else {
                    json!({"notes": applicable_notes(&ctx.store, &a)?})
                }
            }
            "set_note" => {
                let _guard = ctx.mutations.lock().await;
                let target = resolve_target(&ctx.store, &a)?;
                let body = a
                    .get("body")
                    .and_then(Value::as_str)
                    .ok_or_else(|| CommandError::invalid_argument("body is required"))?;
                let position = match a.get("positionSeconds") {
                    None | Some(Value::Null) => None,
                    Some(value) => Some(value.as_f64().ok_or_else(|| {
                        CommandError::invalid_argument("positionSeconds must be a number")
                    })?),
                };
                let note = ctx
                    .store
                    .set_note(&target.kind, &target.key, &target.label, body, position)
                    .map_err(invalid_or_failed)?;
                ctx.notify_library();
                json!({"note": note_json(note)})
            }
            "delete_note" => {
                let _guard = ctx.mutations.lock().await;
                let dry_run = dry_run_requested(&a)?;
                let target = resolve_target(&ctx.store, &a)?;
                let existing = ctx
                    .store
                    .get_note(&target.kind, &target.key)
                    .map_err(CommandError::failed)?;
                if dry_run {
                    return Ok(planned_change(
                        "delete_note",
                        json!({
                            "kind": target.kind,
                            "targetKey": target.key,
                            "exists": existing.is_some(),
                            "note": existing.map(note_json),
                        }),
                    ));
                }
                let deleted = ctx
                    .store
                    .delete_note(&target.kind, &target.key)
                    .map_err(CommandError::failed)?;
                if deleted {
                    ctx.notify_library();
                }
                json!({"deleted": deleted, "kind": target.kind, "targetKey": target.key})
            }
            other => {
                return Err(CommandError::new(
                    crate::ErrorCode::UnknownTool,
                    format!("Unknown tool: {other}"),
                ))
            }
        };
        Ok(result)
    })
}
