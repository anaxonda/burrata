//! Window-only tools, group C: sign-ins, Monochrome, the browser companion and linked servers.
//! Names listed here are offered to the desktop window alone ([`super::window_only`]).
use crate::{collection_imports, BoxFuture, CommandError, ErrorCode, ServiceCtx};
use burrata_core::{browser_import::BrowserSnapshot, models::Track};
use serde_json::Value;

/// What the host does for this group.
pub trait CompanionHost: Send + Sync {}

pub(super) const NAMES: &[&str] = &["import_browser_snapshot", "add_browser_track_to_playlist"];

fn argument<T: serde::de::DeserializeOwned>(
    arguments: &Value,
    key: &str,
) -> Result<T, CommandError> {
    serde_json::from_value(arguments.get(key).cloned().unwrap_or(Value::Null))
        .map_err(|error| CommandError::invalid_argument(format!("{key}: {error}")))
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    arguments: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let _guard = ctx.mutations.lock().await;
        let result = match name {
            "import_browser_snapshot" => {
                let snapshot = argument::<BrowserSnapshot>(&arguments, "snapshot")?;
                collection_imports::import_snapshot(&ctx.store, &snapshot)
                    .and_then(|result| serde_json::to_value(result).map_err(|e| e.to_string()))
            }
            "add_browser_track_to_playlist" => {
                let collection: String = argument(&arguments, "collectionId")?;
                let track = argument::<Track>(&arguments, "track")?;
                collection_imports::append_track(&ctx.store, &collection, &track)
            }
            other => {
                return Err(CommandError::new(
                    ErrorCode::UnknownTool,
                    format!("Unknown tool: {other}"),
                ))
            }
        }
        .map_err(CommandError::failed)?;
        ctx.notify_library();
        Ok(result)
    })
}
