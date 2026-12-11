//! Acquisition/diagnostic preference toggles and library entity listings.
use crate::{
    args::{str_arg, usize_arg},
    support::{dry_run_requested, planned_change, update_acquisition_preferences},
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_core::models::DownloadLayout;
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &[
    "set_live_bpm_enabled",
    "set_download_layout",
    "set_playback_diagnostics_enabled",
    "update_settings",
    "list_library_entities",
    "list_track_files",
];

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let result = match name {
            "set_live_bpm_enabled" => {
                let enabled = a
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| CommandError::invalid_argument("enabled must be a boolean"))?;
                let preferences = update_acquisition_preferences(&ctx.store, Some(enabled), None)
                    .map_err(CommandError::failed)?;
                let _ = ctx.emit_event("acquisition-preferences-changed", preferences.clone());
                preferences
            }
            "set_download_layout" => {
                let layout = match str_arg(&a, "layout", 32)?.as_str() {
                    "flat" => DownloadLayout::Flat,
                    "playlist" => DownloadLayout::Playlist,
                    "artistAlbum" | "lidarrJellyfin" => DownloadLayout::LidarrJellyfin,
                    _ => {
                        return Err(CommandError::invalid_argument(
                            "layout must be flat, artistAlbum, playlist, or lidarrJellyfin",
                        ))
                    }
                };
                if dry_run_requested(&a)? {
                    let settings = ctx.store.settings().map_err(CommandError::failed)?;
                    return Ok(planned_change(
                        "set_download_layout",
                        json!({
                            "previousLayout":settings.download_layout,
                            "downloadLayout":layout,
                            "changed":settings.download_layout != layout
                        }),
                    ));
                }
                let preferences = update_acquisition_preferences(&ctx.store, None, Some(layout))
                    .map_err(CommandError::failed)?;
                let _ = ctx.emit_event("acquisition-preferences-changed", preferences.clone());
                preferences
            }
            "set_playback_diagnostics_enabled" => {
                let enabled = a
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| CommandError::invalid_argument("enabled is required"))?;
                json!(
                    crate::shared::set_playback_diagnostics_enabled(&ctx.store, enabled)
                        .map_err(CommandError::failed)?
                )
            }
            "update_settings" => {
                let patch = a
                    .get("settings")
                    .and_then(Value::as_object)
                    .ok_or_else(|| CommandError::invalid_argument("settings must be an object"))?;
                let previous = ctx.store.settings().map_err(CommandError::failed)?;
                let (next, changes) = crate::shared::plan_settings_patch(&previous, patch)
                    .map_err(CommandError::invalid_argument)?;
                let diff: Vec<Value> = changes
                    .iter()
                    .map(|(key, from, to)| json!({"key":key,"from":from,"to":to}))
                    .collect();
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        "update_settings",
                        json!({"changed":!diff.is_empty(),"changes":diff}),
                    ));
                }
                if diff.is_empty() {
                    return Ok(json!({"changed":false,"changes":[]}));
                }
                if !next.background_source_preparation {
                    burrata_providers::source_preparation::yield_to_playback();
                }
                ctx.store
                    .save_settings(&next)
                    .map_err(CommandError::failed)?;
                if previous.crossfade_enabled != next.crossfade_enabled
                    || previous.soft_next_enabled != next.soft_next_enabled
                    || previous.soft_track_selection_enabled != next.soft_track_selection_enabled
                    || previous.crossfade_seconds != next.crossfade_seconds
                    || previous.matching_level != next.matching_level
                    || previous.flexible_matching != next.flexible_matching
                {
                    if let Some(playback) = ctx.playback.as_deref() {
                        playback.crossfade_settings_changed();
                    }
                }
                burrata_providers::playback_diagnostics::set_enabled(
                    next.playback_diagnostics_enabled,
                );
                let keys: Vec<&str> = changes.iter().map(|(key, _, _)| key.as_str()).collect();
                let _ = ctx.emit_event("settings-changed", json!({"keys":keys}));
                json!({"changed":true,"changes":diff})
            }
            "list_library_entities" => {
                let kind = a.get("kind").and_then(Value::as_str).unwrap_or("artist");
                let query = a.get("query").and_then(Value::as_str).unwrap_or("");
                let limit = usize_arg(&a, "limit", 200)?.unwrap_or(50).max(1);
                let offset = usize_arg(&a, "offset", 1_000_000)?.unwrap_or(0);
                let page = ctx
                    .store
                    .list_library_entities(kind, None, query, limit, offset)
                    .map_err(CommandError::failed)?;
                serde_json::to_value(page)
                    .map_err(|error| CommandError::failed(error.to_string()))?
            }
            "list_track_files" => {
                let track_id = str_arg(&a, "trackId", 300)?;
                let files = ctx
                    .store
                    .list_track_files(&track_id)
                    .map_err(CommandError::failed)?;
                serde_json::to_value(files).map_err(|e| CommandError::failed(e.to_string()))?
            }
            _ => {
                return Err(CommandError::new(
                    ErrorCode::UnknownTool,
                    format!("Unknown tool: {name}"),
                ));
            }
        };
        Ok(result)
    })
}
