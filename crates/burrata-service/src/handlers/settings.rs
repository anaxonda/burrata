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
                let mut settings = ctx.store.settings().map_err(CommandError::failed)?;
                settings.playback_diagnostics_enabled = enabled;
                ctx.store
                    .save_settings(&settings)
                    .map_err(CommandError::failed)?;
                burrata_providers::playback_diagnostics::set_enabled(enabled);
                json!(burrata_providers::playback_diagnostics::status())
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
