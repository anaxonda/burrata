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
    "set_live_key_enabled",
    "set_download_layout",
    "set_playback_diagnostics_enabled",
    "burrata_update",
    "update_settings",
    "list_library_entities",
    "list_track_files",
];

/// One validated preference change of `update_settings` (a key that is not a
/// field of `Settings`). `to` is the complete new value of the key.
struct PreferenceChange {
    key: &'static str,
    from: Value,
    to: Value,
}

fn bool_value(key: &str, value: &Value) -> Result<bool, CommandError> {
    value
        .as_bool()
        .ok_or_else(|| CommandError::invalid_argument(format!("{key} must be a boolean")))
}

/// Slot map `{"1": value, ...}` (slots 1 to 9) merged over `current`.
fn merge_slots(
    key: &str,
    current: Vec<Value>,
    patch: &Value,
    valid: impl Fn(&Value) -> bool,
) -> Result<Vec<Value>, CommandError> {
    let object = patch.as_object().ok_or_else(|| {
        CommandError::invalid_argument(format!("{key} must be an object keyed by slot 1-9"))
    })?;
    let mut merged = current;
    for (slot, value) in object {
        let index = slot
            .parse::<usize>()
            .ok()
            .filter(|slot| (1..=merged.len()).contains(slot))
            .ok_or_else(|| {
                CommandError::invalid_argument(format!("{key} slot '{slot}' must be 1-9"))
            })?;
        if !valid(value) {
            return Err(CommandError::invalid_argument(format!(
                "{key} slot {slot} has an invalid value"
            )));
        }
        merged[index - 1] = value.clone();
    }
    Ok(merged)
}

fn plan_preferences(
    ctx: &ServiceCtx,
    patch: &serde_json::Map<String, Value>,
) -> Result<Vec<PreferenceChange>, CommandError> {
    let mut plan = Vec::new();
    for (key, value) in patch {
        match key.as_str() {
            "radioRecognitionEnabled" => plan.push(PreferenceChange {
                key: "radioRecognitionEnabled",
                from: ctx
                    .store
                    .get_json_preference("radioRecognitionEnabled.v1")
                    .map_err(CommandError::failed)?
                    .unwrap_or(json!(true)),
                to: json!(bool_value(key, value)?),
            }),
            "includeRadioSongsInHistory" => plan.push(PreferenceChange {
                key: "includeRadioSongsInHistory",
                from: json!(
                    burrata_engine::playback_history::include_radio_songs_in_history(&ctx.store)
                        .map_err(CommandError::failed)?
                ),
                to: json!(bool_value(key, value)?),
            }),
            "loudness" => {
                let patch = value
                    .as_object()
                    .ok_or_else(|| CommandError::invalid_argument("loudness must be an object"))?;
                let current = burrata_engine::loudness_manager::load_settings(&ctx.store)
                    .map_err(CommandError::failed)?;
                let from = serde_json::to_value(&current)
                    .map_err(|error| CommandError::failed(error.to_string()))?;
                let mut to = from.clone();
                for (field, value) in patch {
                    if from.get(field).is_none() {
                        return Err(CommandError::invalid_argument(format!(
                            "loudness.{field} is not a loudness setting"
                        )));
                    }
                    to[field] = value.clone();
                }
                let parsed: burrata_engine::loudness_manager::LoudnessSettings =
                    serde_json::from_value(to).map_err(|error| {
                        CommandError::invalid_argument(format!("Invalid loudness value: {error}"))
                    })?;
                parsed.gain_policy().map_err(|_| {
                    CommandError::invalid_argument("Loudness target or safety limits are invalid")
                })?;
                plan.push(PreferenceChange {
                    key: "loudness",
                    from,
                    to: serde_json::to_value(&parsed)
                        .map_err(|error| CommandError::failed(error.to_string()))?,
                });
            }
            "favoritesPlaylistId" => {
                let id = value.as_str().filter(|id| !id.is_empty()).ok_or_else(|| {
                    CommandError::invalid_argument("favoritesPlaylistId must be a playlist id")
                })?;
                let current = burrata_providers::playlist_preferences::load(&ctx.store)
                    .map_err(CommandError::failed)?;
                plan.push(PreferenceChange {
                    key: "favoritesPlaylistId",
                    from: json!(current.favorites_playlist_id),
                    to: json!(id),
                });
            }
            "playlistShortcuts" => {
                let current = burrata_providers::playlist_preferences::load(&ctx.store)
                    .map_err(CommandError::failed)?;
                let from: Vec<Value> = current.shortcuts.iter().map(|id| json!(id)).collect();
                let to = merge_slots(key, from.clone(), value, |v| v.is_null() || v.is_string())?;
                plan.push(PreferenceChange {
                    key: "playlistShortcuts",
                    from: json!(from),
                    to: json!(to),
                });
            }
            "playlistShortcutBindings" => {
                let current = burrata_providers::playlist_preferences::load(&ctx.store)
                    .map_err(CommandError::failed)?;
                let from: Vec<Value> = current
                    .shortcut_bindings
                    .iter()
                    .map(|binding| json!(binding))
                    .collect();
                let to = merge_slots(key, from.clone(), value, Value::is_string)?;
                plan.push(PreferenceChange {
                    key: "playlistShortcutBindings",
                    from: json!(from),
                    to: json!(to),
                });
            }
            "autotagEnabled" | "autotagShazamFallback" => {
                let host = ctx.autotag.as_ref().ok_or_else(|| {
                    CommandError::new(ErrorCode::Unsupported, "Auto-tagging is unavailable here")
                })?;
                let current = host.settings().map_err(CommandError::failed)?;
                let field = if key == "autotagEnabled" {
                    "enabled"
                } else {
                    "shazamFallback"
                };
                plan.push(PreferenceChange {
                    key: if key == "autotagEnabled" {
                        "autotagEnabled"
                    } else {
                        "autotagShazamFallback"
                    },
                    from: current[field].clone(),
                    to: json!(bool_value(key, value)?),
                });
            }
            other => {
                return Err(CommandError::invalid_argument(format!(
                    "'{other}' is not a setting"
                )))
            }
        }
    }
    Ok(plan)
}

fn apply_preference(ctx: &ServiceCtx, change: &PreferenceChange) -> Result<(), String> {
    match change.key {
        "radioRecognitionEnabled" => ctx
            .store
            .set_json_preference("radioRecognitionEnabled.v1", &change.to),
        "includeRadioSongsInHistory" => {
            burrata_engine::playback_history::set_include_radio_songs_in_history(
                &ctx.store,
                change.to.as_bool().unwrap_or(true),
            )
        }
        "loudness" => {
            let settings =
                serde_json::from_value(change.to.clone()).map_err(|error| error.to_string())?;
            match ctx.playback.as_deref() {
                Some(playback) => playback.set_loudness_settings(settings).map(|_| ()),
                None => burrata_engine::loudness_manager::save_settings(&ctx.store, &settings),
            }
        }
        "favoritesPlaylistId" => burrata_providers::playlist_preferences::set_favorites_playlist(
            &ctx.store,
            change.to.as_str().unwrap_or_default(),
        )
        .map(|_| ()),
        "playlistShortcuts" | "playlistShortcutBindings" => {
            let slots = change.to.as_array().cloned().unwrap_or_default();
            let from = change.from.as_array().cloned().unwrap_or_default();
            // Clear changed slots first so two playlists can swap slots.
            let changed: Vec<usize> = (0..slots.len())
                .filter(|index| slots[*index] != from[*index])
                .collect();
            if change.key == "playlistShortcuts" {
                for index in &changed {
                    if !slots[*index].is_null() {
                        burrata_providers::playlist_preferences::set_shortcut(
                            &ctx.store, *index, None,
                        )?;
                    }
                }
                for index in changed {
                    burrata_providers::playlist_preferences::set_shortcut(
                        &ctx.store,
                        index,
                        slots[index].as_str().map(str::to_owned),
                    )?;
                }
            } else {
                for index in changed {
                    burrata_providers::playlist_preferences::set_shortcut_binding(
                        &ctx.store,
                        index,
                        slots[index].as_str().unwrap_or_default(),
                    )?;
                }
            }
            Ok(())
        }
        "autotagEnabled" | "autotagShazamFallback" => {
            let host = ctx
                .autotag
                .as_ref()
                .ok_or("Auto-tagging is unavailable here")?;
            let current = host.settings()?;
            let (mut enabled, mut shazam) = (
                current["enabled"].as_bool().unwrap_or(true),
                current["shazamFallback"].as_bool().unwrap_or(true),
            );
            let value = change.to.as_bool().unwrap_or(true);
            if change.key == "autotagEnabled" {
                enabled = value;
            } else {
                shazam = value;
            }
            host.save_settings(enabled, shazam).map(|_| ())
        }
        _ => Err("Unknown preference".into()),
    }
}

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
                let preferences =
                    update_acquisition_preferences(&ctx.store, Some(enabled), None, None)
                        .map_err(CommandError::failed)?;
                let _ = ctx.emit_event("acquisition-preferences-changed", preferences.clone());
                preferences
            }
            "set_live_key_enabled" => {
                let enabled = a
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| CommandError::invalid_argument("enabled must be a boolean"))?;
                let preferences =
                    update_acquisition_preferences(&ctx.store, None, Some(enabled), None)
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
                let preferences =
                    update_acquisition_preferences(&ctx.store, None, None, Some(layout))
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
            "burrata_update" => {
                let action = a["action"]
                    .as_str()
                    .ok_or_else(|| CommandError::invalid_argument("Missing update action"))?;
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        name,
                        json!({"action":action,"version":a["version"]}),
                    ));
                }
                crate::app_update::change(&ctx.store, action, a["version"].as_str())
                    .await
                    .map_err(|message| {
                        if message == crate::app_update::CHECK_PAUSED {
                            CommandError::new(ErrorCode::RateLimited, message)
                        } else {
                            CommandError::failed(message)
                        }
                    })?
            }
            "update_settings" => {
                let patch = a
                    .get("settings")
                    .and_then(Value::as_object)
                    .ok_or_else(|| CommandError::invalid_argument("settings must be an object"))?;
                let (settings_patch, preference_patch) =
                    crate::shared::split_preference_patch(patch);
                let previous = ctx.store.settings().map_err(CommandError::failed)?;
                // An empty patch keeps the "allowed keys" error.
                let (next, changes) = if !settings_patch.is_empty() || preference_patch.is_empty() {
                    crate::shared::plan_settings_patch_for(
                        &previous,
                        &settings_patch,
                        ctx.ui_bridge.is_none(),
                    )
                    .map_err(CommandError::invalid_argument)?
                } else {
                    (previous.clone(), Vec::new())
                };
                let preference_plan = plan_preferences(ctx, &preference_patch)?;
                let mut diff: Vec<Value> = changes
                    .iter()
                    .map(|(key, from, to)| json!({"key":key,"from":from,"to":to}))
                    .collect();
                diff.extend(
                    preference_plan
                        .iter()
                        .filter(|change| change.from != change.to)
                        .map(|change| json!({"key":change.key,"from":change.from,"to":change.to})),
                );
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        "update_settings",
                        json!({"changed":!diff.is_empty(),"changes":diff}),
                    ));
                }
                if diff.is_empty() {
                    return Ok(json!({"changed":false,"changes":[]}));
                }
                let mut keys: Vec<String> = Vec::new();
                if !changes.is_empty() {
                    if !next.background_source_preparation {
                        burrata_providers::source_preparation::yield_to_playback();
                    }
                    ctx.store
                        .save_settings(&next)
                        .map_err(CommandError::failed)?;
                    if previous.crossfade_enabled != next.crossfade_enabled
                        || previous.soft_next_enabled != next.soft_next_enabled
                        || previous.soft_track_selection_enabled
                            != next.soft_track_selection_enabled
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
                    keys.extend(changes.iter().map(|(key, _, _)| key.clone()));
                }
                for change in preference_plan.iter().filter(|c| c.from != c.to) {
                    apply_preference(ctx, change).map_err(CommandError::failed)?;
                    keys.push(change.key.to_owned());
                }
                let _ = ctx.emit_event("settings-changed", json!({"keys":keys}));
                json!({"changed":true,"changes":diff})
            }
            "list_library_entities" => {
                let kind = a.get("kind").and_then(Value::as_str).unwrap_or("artist");
                let query = a.get("query").and_then(Value::as_str).unwrap_or("");
                let limit = usize_arg(&a, "limit", 200)?.unwrap_or(50).max(1);
                let offset = usize_arg(&a, "offset", 1_000_000)?.unwrap_or(0);
                let sort = a.get("sortField").and_then(Value::as_str).unwrap_or("name");
                // The listening sorts and "Date added" start newest first.
                let descending = a
                    .get("direction")
                    .and_then(Value::as_str)
                    .map_or(sort != "name", |direction| direction == "desc");
                let page = ctx
                    .store
                    .list_library_entities_filtered(
                        kind,
                        None,
                        query,
                        None,
                        None,
                        sort,
                        descending,
                        limit,
                        offset,
                        Default::default(),
                    )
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
                let mut files =
                    serde_json::to_value(files).map_err(|e| CommandError::failed(e.to_string()))?;
                crate::tracks::strip_file_fields_for(ctx.caller, &mut files);
                files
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
