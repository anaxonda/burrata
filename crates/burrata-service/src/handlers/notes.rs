//! User notes: list, read, write and delete.
use crate::{
    notes::{delete_note_value, get_notes_value, list_notes_value, set_note_value},
    BoxFuture, CommandError, ServiceCtx,
};
use serde_json::Value;

pub(super) const NAMES: &[&str] = &["list_notes", "get_notes", "set_note", "delete_note"];

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        // The app passes the notes arguments as `{args}`; the tools also take them flat.
        let a = match a.get("args") {
            Some(inner) if inner.is_object() && a.as_object().is_some_and(|o| o.len() == 1) => {
                inner.clone()
            }
            _ => a,
        };
        match name {
            "list_notes" => list_notes_value(&ctx.store, &a),
            "get_notes" => get_notes_value(&ctx.store, &a),
            "set_note" => {
                let _guard = ctx.mutations.lock().await;
                let result = set_note_value(&ctx.store, &a)?;
                ctx.notify_library();
                Ok(result)
            }
            "delete_note" => {
                let _guard = ctx.mutations.lock().await;
                let result = delete_note_value(&ctx.store, &a)?;
                if result["deleted"] == true {
                    ctx.notify_library();
                }
                Ok(result)
            }
            other => Err(CommandError::new(
                crate::ErrorCode::UnknownTool,
                format!("Unknown tool: {other}"),
            )),
        }
    })
}
