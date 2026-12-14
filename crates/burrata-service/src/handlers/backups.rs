//! Backups: create, estimate, inspect, schedule, list and restore. Results
//! carry no host paths (file names and ids only). `restore_backup` replaces
//! the profile: it is a destructive, local-only tool (never offered to
//! network clients) and needs the confirmation token of its own dry run.
use super::library_files::{safe_message, strip_host_paths};
use crate::{
    args::{optional_str_arg, str_arg, string_array},
    support::{dry_run_requested, planned_change},
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_engine::backup_manager::{
    BackupInterval, BackupSchedule, RestorePreviewOptions, RestoreRequest,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{path::PathBuf, sync::Arc};

pub(super) const NAMES: &[&str] = &[
    "get_backup_job",
    "estimate_backup",
    "list_backups",
    "get_backup_schedule",
    "inspect_backup",
    "preview_backup_restore",
    "create_backup",
    "cancel_backup_job",
    "set_backup_schedule",
    "register_backup_restore_root",
    "restore_backup",
];

fn service(ctx: &ServiceCtx) -> Result<crate::backups::BackupService, CommandError> {
    ctx.backups.as_deref().cloned().ok_or_else(|| {
        CommandError::new(
            ErrorCode::Unsupported,
            "Backups are not available on this host",
        )
    })
}

fn failed(message: String) -> CommandError {
    if message.contains("was not found") || message.contains("expired") {
        CommandError::new(ErrorCode::NotFound, safe_message(&message))
    } else {
        CommandError::failed(safe_message(&message))
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, CommandError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| CommandError::failed("The operation did not finish"))?
        .map_err(failed)
}

fn sanitized<T: serde::Serialize>(ctx: &ServiceCtx, value: &T) -> Result<Value, CommandError> {
    let mut value = serde_json::to_value(value)
        .map_err(|_| CommandError::failed("Result could not be encoded"))?;
    if !ctx.caller.shows_host_paths() {
        strip_host_paths(&mut value);
    }
    Ok(value)
}

fn bool_arg(a: &Value, key: &str) -> Result<Option<bool>, CommandError> {
    match a.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(CommandError::invalid_argument(format!(
            "{key} must be a boolean"
        ))),
    }
}

fn count_arg(a: &Value, key: &str, max: u64) -> Result<Option<u64>, CommandError> {
    match a.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .filter(|n| *n >= 1 && *n <= max)
            .map(Some)
            .ok_or_else(|| {
                CommandError::invalid_argument(format!("{key} must be an integer from 1 to {max}"))
            }),
    }
}

/// The schedule as returned: the destination is reported by folder name.
fn schedule_json(ctx: &ServiceCtx, schedule: &BackupSchedule) -> Result<Value, CommandError> {
    let mut value = sanitized(ctx, schedule)?;
    value["destinationName"] = json!(schedule
        .destination
        .as_ref()
        .and_then(|path| path.file_name())
        .map(|name| name.to_string_lossy().into_owned()));
    value["destinationSet"] = json!(schedule.destination.is_some());
    if let Some(object) = value.as_object_mut() {
        object.remove("destinationMarker");
    }
    Ok(value)
}

fn parse<T: serde::de::DeserializeOwned>(a: &Value, keys: &[&str]) -> Result<T, CommandError> {
    let mut object = serde_json::Map::new();
    for key in keys {
        if let Some(value) = a.get(*key) {
            object.insert((*key).to_owned(), value.clone());
        }
    }
    serde_json::from_value(Value::Object(object)).map_err(|error| {
        CommandError::invalid_argument(format!("Invalid restore selection: {error}"))
    })
}

/// Binds a real restore to its dry run: the same preview, mode, components
/// and destinations.
fn confirmation_token(a: &Value) -> String {
    let mut ids: Vec<String> = a
        .get("componentIds")
        .and_then(Value::as_array)
        .map(|ids| {
            ids.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    ids.sort();
    let binding = json!({
        "previewId": a.get("previewId"),
        "mode": a.get("mode"),
        "componentIds": ids,
        "pathMappings": a.get("pathMappings"),
    });
    let digest = Sha256::digest(crate::dispatch::canonical(&binding).as_bytes());
    digest.iter().take(10).map(|b| format!("{b:02x}")).collect()
}

/// Lifts the fields of `a[key]` to the top level, keeping the other keys
/// (`dryRun`, `previewId`) as they are.
fn flatten(mut a: Value, key: &str) -> Value {
    if let Some(Value::Object(inner)) = a.get(key).cloned() {
        if let Some(outer) = a.as_object_mut() {
            outer.remove(key);
            for (field, value) in inner {
                if !value.is_null() {
                    outer.entry(field).or_insert(value);
                }
            }
        }
    }
    a
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        // The app wraps its fields in `options` / `schedule`; a client may send them flat.
        let a = match name {
            "create_backup" | "preview_backup_restore" => flatten(a, "options"),
            "set_backup_schedule" => flatten(a, "schedule"),
            _ => a,
        };
        let backups = service(ctx)?;
        let manager = backups.manager.clone();
        match name {
            "get_backup_job" => {
                let job_id = optional_str_arg(&a, "jobId", 300)?;
                let status = match job_id {
                    Some(id) => Some(manager.status(&id).map_err(failed)?),
                    None => manager.active_job_status().map_err(failed)?,
                };
                Ok(json!({"job": status.map(|s| sanitized(ctx, &s)).transpose()?}))
            }
            "estimate_backup" => {
                let include_media = bool_arg(&a, "includeMedia")?.unwrap_or(false);
                let estimate = blocking(move || manager.estimate(include_media)).await?;
                sanitized(ctx, &estimate)
            }
            "list_backups" => {
                let items = blocking(move || manager.list_archives()).await?;
                Ok(json!({"items": sanitized(ctx, &items)?, "total": items.len()}))
            }
            "get_backup_schedule" => {
                let schedule = blocking(move || manager.get_schedule()).await?;
                schedule_json(ctx, &schedule)
            }
            "inspect_backup" => {
                let path = PathBuf::from(str_arg(&a, "path", 4096)?);
                let preview = blocking(move || manager.inspect_path(&path)).await?;
                sanitized(ctx, &preview)
            }
            "preview_backup_restore" => {
                let preview_id = str_arg(&a, "previewId", 300)?;
                let options: RestorePreviewOptions =
                    parse(&a, &["mode", "componentIds", "pathMappings"])?;
                let summary =
                    blocking(move || manager.preview_restore_selection(&preview_id, options))
                        .await?;
                sanitized(ctx, &summary)
            }
            "create_backup" => {
                let include_media = bool_arg(&a, "includeMedia")?.unwrap_or(false);
                let mut destination = match optional_str_arg(&a, "path", 4096)? {
                    Some(path) => PathBuf::from(path),
                    None => backups.default_dir.join(format!(
                        "Burrata-{}.burrata-backup",
                        chrono::Utc::now().format("%Y%m%d-%H%M%S")
                    )),
                };
                if destination.extension().and_then(|v| v.to_str()) != Some("burrata-backup") {
                    let mut name = destination.file_name().unwrap_or_default().to_os_string();
                    name.push(".burrata-backup");
                    destination.set_file_name(name);
                }
                let file_name = destination
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                // The desktop's own save dialog has already asked about replacing a file it chose.
                let chosen_in_app_dialog =
                    ctx.caller.shows_host_paths() && optional_str_arg(&a, "path", 4096)?.is_some();
                if destination.exists() && !chosen_in_app_dialog {
                    return Err(CommandError::failed("A file with that name already exists"));
                }
                if dry_run_requested(&a)? {
                    let m = manager.clone();
                    let estimate = blocking(move || m.estimate(include_media)).await?;
                    return Ok(planned_change(
                        "create_backup",
                        json!({
                            "fileName": file_name,
                            "includeMedia": include_media,
                            "estimate": sanitized(ctx, &estimate)?,
                        }),
                    ));
                }
                if let Some(parent) = destination.parent().filter(|p| !p.as_os_str().is_empty()) {
                    std::fs::create_dir_all(parent)
                        .map_err(|_| CommandError::failed("Cannot create the backup folder"))?;
                }
                let events = ctx.events.clone();
                let job_id = manager
                    .start_create(events, destination, include_media, false)
                    .map_err(failed)?;
                Ok(json!({"jobId": job_id, "fileName": file_name}))
            }
            "cancel_backup_job" => {
                let job_id = str_arg(&a, "jobId", 300)?;
                manager.cancel(&job_id).map_err(failed)?;
                Ok(json!({"jobId": job_id, "cancelRequested": true}))
            }
            "set_backup_schedule" => {
                let mut schedule = manager.get_schedule().map_err(failed)?;
                if let Some(enabled) = bool_arg(&a, "enabled")? {
                    schedule.enabled = enabled;
                }
                if let Some(path) = optional_str_arg(&a, "destination", 4096)? {
                    schedule.destination = Some(PathBuf::from(path));
                }
                if let Some(interval) = optional_str_arg(&a, "interval", 16)? {
                    schedule.interval = match interval.as_str() {
                        "daily" => BackupInterval::Daily,
                        "weekly" => BackupInterval::Weekly,
                        "custom" => BackupInterval::Custom,
                        _ => {
                            return Err(CommandError::invalid_argument(
                                "interval must be daily, weekly or custom",
                            ))
                        }
                    };
                }
                if let Some(days) = count_arg(&a, "intervalDays", 365)? {
                    schedule.interval_days = days as u16;
                }
                if let Some(include) = bool_arg(&a, "includeMedia")? {
                    schedule.include_media = include;
                }
                if let Some(keep) = count_arg(&a, "retentionDaily", 365)? {
                    schedule.retention_daily = keep as usize;
                }
                if let Some(keep) = count_arg(&a, "retentionWeekly", 104)? {
                    schedule.retention_weekly = keep as usize;
                }
                if schedule.enabled && schedule.destination.is_none() {
                    return Err(CommandError::failed("Choose a backup destination first"));
                }
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        "set_backup_schedule",
                        json!({"schedule": schedule_json(ctx, &schedule)?}),
                    ));
                }
                let _guard = ctx.mutations.lock().await;
                let saved = blocking(move || manager.set_schedule(schedule)).await?;
                schedule_json(ctx, &saved)
            }
            "register_backup_restore_root" => {
                let preview_id = str_arg(&a, "previewId", 300)?;
                let root_key = str_arg(&a, "rootKey", 300)?;
                let path = PathBuf::from(str_arg(&a, "path", 4096)?);
                if dry_run_requested(&a)? {
                    return Err(CommandError::invalid_argument(
                        "register_backup_restore_root does not support dryRun",
                    ));
                }
                let root =
                    blocking(move || manager.register_restore_root(&preview_id, &root_key, &path))
                        .await?;
                sanitized(ctx, &root)
            }
            "restore_backup" => {
                let preview_id = str_arg(&a, "previewId", 300)?;
                let _ = string_array(&a, "componentIds", 20_100)?;
                let request: RestoreRequest = parse(&a, &["mode", "componentIds", "pathMappings"])?;
                let token = confirmation_token(&a);
                if dry_run_requested(&a)? {
                    let options: RestorePreviewOptions =
                        parse(&a, &["mode", "componentIds", "pathMappings"])?;
                    let m = manager.clone();
                    let id = preview_id.clone();
                    let summary =
                        blocking(move || m.preview_restore_selection(&id, options)).await?;
                    return Ok(planned_change(
                        "restore_backup",
                        json!({
                            "summary": sanitized(ctx, &summary)?,
                            "confirmationToken": token,
                            "restartRequired": true,
                            "warning": "Restoring stages the selected data and restarts the process to apply it",
                        }),
                    ));
                }
                if a.get("confirmationToken").and_then(Value::as_str) != Some(token.as_str()) {
                    return Err(CommandError::new(
                        ErrorCode::ConfirmationRequired,
                        "Run restore_backup with dryRun first and repeat it with the confirmationToken it returns",
                    ));
                }
                let _guard = ctx.mutations.lock().await;
                let host: Arc<dyn burrata_engine::backup_manager::RestoreHost> =
                    backups.host.clone();
                let job_id = manager
                    .start_restore(host, preview_id, request)
                    .map_err(failed)?;
                Ok(json!({"jobId": job_id, "restartRequired": true}))
            }
            other => Err(CommandError::new(
                ErrorCode::UnknownTool,
                format!("Unknown tool: {other}"),
            )),
        }
    })
}
