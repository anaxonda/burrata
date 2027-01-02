//! Window-only tools, group B: settings, backups, restore, reset and upgrades.
//! Names listed here are offered to the desktop window alone ([`super::window_only`]).
use crate::{BoxFuture, CommandError, ErrorCode, ServiceCtx};
use serde_json::Value;

/// What the host does for this group.
pub trait RestoredHost: Send + Sync {
    /// Move the queue an older app kept in its page into the library, once. `legacy` is null to
    /// ask whether that is still needed.
    fn migrate_native_playback<'a>(&'a self, legacy: Value)
        -> BoxFuture<'a, Result<Value, String>>;
}

pub(super) const NAMES: &[&str] = &["migrate_native_playback"];

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    arguments: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let host = ctx.restored.clone().ok_or_else(|| {
            CommandError::new(ErrorCode::Unsupported, "This player has no window to serve")
        })?;
        match name {
            "migrate_native_playback" => {
                let legacy = arguments.get("legacy").cloned().unwrap_or(Value::Null);
                host.migrate_native_playback(legacy)
                    .await
                    .map_err(CommandError::failed)
            }
            _ => Err(CommandError::new(
                ErrorCode::UnknownTool,
                format!("Unknown tool: {name}"),
            )),
        }
    })
}
