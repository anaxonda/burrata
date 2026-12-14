//! YouTube support beyond status/check/update (see `diagnostics.rs`):
//! diagnosis, rollback and the automatic-update setting.
use super::library_files::strip_host_paths;
use crate::{
    args::optional_str_arg,
    support::{dry_run_requested, planned_change},
    BoxFuture, CommandError, ErrorCode, ServiceCtx, YouTubeSupportHost,
};
use serde_json::{json, Value};
use std::sync::Arc;

pub(super) const NAMES: &[&str] = &[
    "diagnose_youtube_support",
    "rollback_youtube_support",
    "set_youtube_support_auto_update",
];

fn host(ctx: &ServiceCtx) -> Result<Arc<dyn YouTubeSupportHost>, CommandError> {
    ctx.youtube_support
        .clone()
        .ok_or_else(|| CommandError::failed("YouTube support is not initialized"))
}

/// Changing the installed yt-dlp while a download runs would swap it under the
/// job (the Troubleshooting buttons refuse the same way).
pub(super) fn refuse_while_downloading(ctx: &ServiceCtx) -> Result<(), CommandError> {
    if ctx
        .store
        .list_jobs()
        .map_err(CommandError::failed)?
        .iter()
        .any(|job| !matches!(job.state.as_str(), "completed" | "failed" | "cancelled"))
    {
        return Err(CommandError::failed(
            "Finish or cancel active downloads before changing YouTube support",
        ));
    }
    Ok(())
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let host = host(ctx)?;
        match name {
            "diagnose_youtube_support" => {
                let url = optional_str_arg(&a, "url", 2048)?;
                let mut value = host
                    .diagnose(url.as_deref())
                    .await
                    .map_err(CommandError::failed)?;
                if !ctx.caller.shows_host_paths() {
                    strip_host_paths(&mut value);
                }
                Ok(value)
            }
            "rollback_youtube_support" => {
                refuse_while_downloading(ctx)?;
                if dry_run_requested(&a)? {
                    let plan = host.rollback_plan().map_err(CommandError::failed)?;
                    return Ok(planned_change("rollback_youtube_support", plan));
                }
                let _guard = ctx.mutations.lock().await;
                let mut status = host.rollback().await.map_err(CommandError::failed)?;
                if !ctx.caller.shows_host_paths() {
                    strip_host_paths(&mut status);
                }
                let _ = ctx.emit_event("youtube-support-changed", ());
                Ok(status)
            }
            "set_youtube_support_auto_update" => {
                let enabled = a
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| CommandError::invalid_argument("enabled must be a boolean"))?;
                if dry_run_requested(&a)? {
                    let current = host.status().await.map_err(CommandError::failed)?;
                    return Ok(planned_change(
                        "set_youtube_support_auto_update",
                        json!({"from": current["autoUpdate"], "to": enabled}),
                    ));
                }
                let mut status = host
                    .set_auto_update(enabled)
                    .await
                    .map_err(CommandError::failed)?;
                if !ctx.caller.shows_host_paths() {
                    strip_host_paths(&mut status);
                }
                let _ = ctx.emit_event("youtube-support-changed", ());
                Ok(status)
            }
            other => Err(CommandError::new(
                ErrorCode::UnknownTool,
                format!("Unknown tool: {other}"),
            )),
        }
    })
}
