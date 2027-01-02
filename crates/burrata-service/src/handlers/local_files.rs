//! Window-only tools, group A: files on this computer, the downloads list, background library work and diagnostics.
//! Names listed here are offered to the desktop window alone ([`super::window_only`]).
use crate::{local_files, BoxFuture, CommandError, ErrorCode, ServiceCtx};
use serde::Serialize;
use serde_json::{json, Value};

/// What the host does for this group.
pub trait LocalFilesHost: Send + Sync {
    /// Problems found while this host started.
    fn diagnostics(&self) -> Vec<String>;
}

pub(super) const NAMES: &[&str] = &[
    "list_jobs",
    "get_diagnostics",
    "list_assets_for_paths",
    "list_asset_presence_for_paths",
    "get_analysis_status_for_assets",
];

/// Most paths or asset ids in one call.
const MAX_LISTED: usize = 200;

fn encode<T: Serialize>(value: &T) -> Result<Value, CommandError> {
    serde_json::to_value(value).map_err(|_| CommandError::failed("Result could not be encoded"))
}

fn strings(a: &Value, key: &str) -> Result<Vec<String>, CommandError> {
    let invalid = || CommandError::invalid_argument(format!("{key} must be a list of text"));
    let items = a.get(key).and_then(Value::as_array).ok_or_else(invalid)?;
    if items.len() > MAX_LISTED {
        return Err(CommandError::invalid_argument(format!(
            "{key} may hold at most {MAX_LISTED} entries"
        )));
    }
    items
        .iter()
        .map(|item| item.as_str().map(str::to_owned).ok_or_else(invalid))
        .collect()
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        match name {
            "list_jobs" => encode(&ctx.store.list_jobs().map_err(CommandError::failed)?),
            "get_diagnostics" => Ok(json!(ctx
                .local_files
                .as_ref()
                .map(|host| host.diagnostics())
                .unwrap_or_default())),
            "list_assets_for_paths" => encode(
                &ctx.store
                    .list_assets_for_paths(&strings(&a, "paths")?)
                    .map_err(CommandError::failed)?,
            ),
            "list_asset_presence_for_paths" => encode(
                &local_files::asset_presence_for_paths(&ctx.store, &strings(&a, "paths")?)
                    .map_err(CommandError::failed)?,
            ),
            "get_analysis_status_for_assets" => encode(
                &ctx.analysis
                    .status_for_assets(&strings(&a, "assetIds")?)
                    .map_err(|error| CommandError::failed(error.to_string()))?,
            ),
            _ => Err(CommandError::new(
                ErrorCode::UnknownTool,
                format!("Unknown tool: {name}"),
            )),
        }
    })
}
