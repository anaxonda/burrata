//! Tool handlers moved out of the app's `AutomationService::execute`, one
//! module per group. Each group owns a list of names and a `call` that holds
//! the original match arms verbatim (same JSON, errors and ordering).
use crate::{BoxFuture, CommandError, ServiceCtx};
use serde_json::Value;

mod artists;
mod downloads;
mod history;
mod library;
mod radio;
mod settings;

type Call =
    for<'a> fn(&'a ServiceCtx, &'a str, Value) -> BoxFuture<'a, Result<Value, CommandError>>;

const GROUPS: &[(&[&str], Call)] = &[
    (library::NAMES, library::call),
    (history::NAMES, history::call),
    (artists::NAMES, artists::call),
    (downloads::NAMES, downloads::call),
    (radio::NAMES, radio::call),
    (settings::NAMES, settings::call),
];

/// Whether `name` has been migrated to a service handler.
pub fn handles(name: &str) -> bool {
    GROUPS.iter().any(|(names, _)| names.contains(&name))
}

/// Every migrated tool name, in group order.
pub fn migrated_names() -> impl Iterator<Item = &'static str> {
    GROUPS.iter().flat_map(|(names, _)| names.iter().copied())
}

/// Run a migrated tool. Callers check [`handles`] first.
pub async fn call(ctx: &ServiceCtx, name: &str, arguments: Value) -> Result<Value, CommandError> {
    match GROUPS.iter().find(|(names, _)| names.contains(&name)) {
        Some((_, call)) => call(ctx, name, arguments).await,
        None => Err(CommandError::new(
            crate::ErrorCode::UnknownTool,
            format!("Unknown tool: {name}"),
        )),
    }
}
