//! Window-only tools, group D: agents driving the window, and the system's media controls.
//! Names listed here are offered to the desktop window alone ([`super::window_only`]).
use crate::{BoxFuture, CommandError, ErrorCode, ServiceCtx};
use serde_json::Value;

/// What the host does for this group.
pub trait WindowBridgeHost: Send + Sync {}

pub(super) const NAMES: &[&str] = &[];

pub(super) fn call<'a>(
    _ctx: &'a ServiceCtx,
    name: &'a str,
    _arguments: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        Err(CommandError::new(
            ErrorCode::UnknownTool,
            format!("Unknown tool: {name}"),
        ))
    })
}
