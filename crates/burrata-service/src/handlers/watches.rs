//! Soulseek download watches (wait for a source to appear) and the external
//! tool dependency check.
use crate::{
    args::{require_no_arguments, str_arg},
    support::{download_playlist_context, dry_run_requested, planned_change},
    tracks::strip_file_fields,
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_providers::acquisition::{DownloadWatch, DownloadWatchRequest};
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &[
    "list_download_watches",
    "queue_download_watch",
    "control_download_watch",
    "check_dependencies",
];

/// A watch as the tools return it: no host paths.
fn safe_watch(watch: &DownloadWatch) -> Value {
    let mut value = serde_json::to_value(watch).unwrap_or_else(|_| json!({}));
    strip_file_fields(&mut value);
    value
}

fn watch_active(watch: &DownloadWatch) -> bool {
    !matches!(watch.state.as_str(), "completed" | "cancelled")
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        match name {
            "list_download_watches" => {
                let items = ctx
                    .acquisition
                    .list_download_watches()
                    .map_err(CommandError::failed)?;
                Ok(json!({
                    "items": items.iter().map(safe_watch).collect::<Vec<_>>(),
                    "total": items.len(),
                }))
            }
            "queue_download_watch" => {
                // The app sends `{request: {track, outputProfile, requiresLossless, playlistContext}}`;
                // the tool also takes the same fields flat, with `trackId` for a saved track.
                let a = match a.get("request") {
                    Some(request) if request.is_object() => {
                        let mut flat = request.clone();
                        if let (Some(map), Some(top)) = (flat.as_object_mut(), a.as_object()) {
                            for key in ["dryRun", "idempotencyKey"] {
                                if let Some(value) = top.get(key) {
                                    map.insert(key.into(), value.clone());
                                }
                            }
                        }
                        flat
                    }
                    _ => a,
                };
                let output_profile = str_arg(&a, "outputProfile", 16)?;
                if !matches!(output_profile.as_str(), "source" | "mp3") {
                    return Err(CommandError::invalid_argument(
                        "outputProfile must be source or mp3",
                    ));
                }
                let requires_lossless = match a.get("requiresLossless") {
                    None | Some(Value::Null) => false,
                    Some(Value::Bool(value)) => *value,
                    Some(_) => {
                        return Err(CommandError::invalid_argument(
                            "requiresLossless must be a boolean",
                        ))
                    }
                };
                let track =
                    crate::download_ops::download_caller(crate::tracks::track_arg(&ctx.store, &a)?);
                let track_id = track.id.clone();
                let request = DownloadWatchRequest {
                    track,
                    output_profile,
                    playlist_context: download_playlist_context(&a)?,
                    requires_lossless,
                };
                let settings = ctx.store.settings().map_err(CommandError::failed)?;
                if dry_run_requested(&a)? {
                    // The same preconditions the real call enforces.
                    if !settings.soulseek_wait_for_source {
                        return Err(CommandError::failed(
                            "Enable waiting for Soulseek in Downloads settings first",
                        ));
                    }
                    if settings.music_directory.trim().is_empty() {
                        return Err(CommandError::failed(
                            "Configure a download destination and valid output profile first",
                        ));
                    }
                    if request.requires_lossless && request.output_profile == "mp3" {
                        return Err(CommandError::failed(
                            "Lossless waiting requires source output",
                        ));
                    }
                    return Ok(planned_change(
                        "queue_download_watch",
                        json!({
                            "trackId": track_id,
                            "outputProfile": request.output_profile,
                            "requiresLossless": request.requires_lossless,
                            "state": "waiting",
                        }),
                    ));
                }
                let _guard = ctx.mutations.lock().await;
                let watch = ctx
                    .acquisition
                    .queue_download_watch(request, &settings)
                    .await
                    .map_err(CommandError::failed)?;
                Ok(json!({"watch": safe_watch(&watch)}))
            }
            "control_download_watch" => {
                let id = str_arg(&a, "id", 300)?;
                let action = str_arg(&a, "action", 16)?;
                if !matches!(action.as_str(), "pause" | "resume" | "check" | "cancel") {
                    return Err(CommandError::invalid_argument(
                        "action must be pause, resume, check or cancel",
                    ));
                }
                if dry_run_requested(&a)? {
                    let items = ctx
                        .acquisition
                        .list_download_watches()
                        .map_err(CommandError::failed)?;
                    let watch = items.iter().find(|w| w.id == id).ok_or_else(|| {
                        CommandError::new(ErrorCode::NotFound, "Download watch not found")
                    })?;
                    if !watch_active(watch) {
                        return Err(CommandError::failed("This request has already ended"));
                    }
                    return Ok(planned_change(
                        "control_download_watch",
                        json!({
                            "id": id,
                            "action": action,
                            "previousState": watch.state,
                            "state": if action == "pause" { "paused" } else if action == "cancel" { "cancelled" } else { "waiting" },
                        }),
                    ));
                }
                let _guard = ctx.mutations.lock().await;
                ctx.acquisition
                    .control_download_watch(&id, &action)
                    .await
                    .map_err(|message| {
                        if message == "Download watch not found" {
                            CommandError::new(ErrorCode::NotFound, message)
                        } else {
                            CommandError::failed(message)
                        }
                    })?;
                let state = ctx
                    .acquisition
                    .list_download_watches()
                    .map_err(CommandError::failed)?
                    .iter()
                    .find(|w| w.id == id)
                    .map(|w| w.state.clone());
                Ok(json!({"id": id, "action": action, "state": state}))
            }
            "check_dependencies" => {
                require_no_arguments(&a, name)?;
                let settings = ctx.store.settings().map_err(CommandError::failed)?;
                let items = burrata_providers::acquisition::check_dependencies(&settings).await;
                Ok(json!({"items": items}))
            }
            other => Err(CommandError::new(
                ErrorCode::UnknownTool,
                format!("Unknown tool: {other}"),
            )),
        }
    })
}
