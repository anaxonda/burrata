//! Small remaining tools: chart memberships of a track, the track a radio
//! station is playing as a library track, and the favourites/shortcut
//! playlist preferences.
use super::library_files::{safe_message, strip_host_paths};
use crate::{
    args::str_arg,
    support::{dry_run_requested, planned_change},
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_providers::playlist_preferences;
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &[
    "get_chart_memberships",
    "get_radio_song_track",
    "get_playlist_preferences",
    "set_playlist_shortcut",
    "set_playlist_shortcut_binding",
    "set_favorites_playlist",
];

fn failed(message: String) -> CommandError {
    if message.contains("not found") {
        CommandError::new(ErrorCode::NotFound, safe_message(&message))
    } else {
        CommandError::failed(safe_message(&message))
    }
}

fn encode<T: serde::Serialize>(ctx: &ServiceCtx, value: &T) -> Result<Value, CommandError> {
    let mut value = serde_json::to_value(value)
        .map_err(|_| CommandError::failed("Result could not be encoded"))?;
    if !ctx.caller.shows_host_paths() {
        strip_host_paths(&mut value);
    }
    Ok(value)
}

fn slot(a: &Value) -> Result<usize, CommandError> {
    a.get("slot")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .ok_or_else(|| CommandError::invalid_argument("slot must be a number"))
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        match name {
            "get_chart_memberships" => {
                let id = str_arg(&a, "trackId", 300)?;
                let store = ctx.store.clone();
                let items = tokio::task::spawn_blocking(move || store.chart_memberships(&id))
                    .await
                    .map_err(|_| CommandError::failed("The operation did not finish"))?
                    .map_err(failed)?;
                Ok(json!({"memberships": encode(ctx, &items)?}))
            }
            "get_radio_song_track" => {
                let station_id = str_arg(&a, "stationId", 120)?;
                let metadata: burrata_core::radio_types::RadioTrackMetadata =
                    serde_json::from_value(a.get("metadata").cloned().unwrap_or(Value::Null))
                        .map_err(|e| {
                            CommandError::invalid_argument(format!("Invalid metadata: {e}"))
                        })?;
                let store = ctx.store.clone();
                let track = tokio::task::spawn_blocking(move || {
                    let station = burrata_providers::radio::get_radio_stations_saved(&store)?
                        .into_iter()
                        .find(|s| s.id == station_id)
                        .ok_or("Radio station not found")?;
                    if metadata.station_id != station.id {
                        return Err("Station metadata does not match".to_owned());
                    }
                    let mut track = burrata_providers::radio::radio_song_track(&station, &metadata);
                    if let Some(saved) = store.get_track(&track.id)? {
                        track.favorite = saved.favorite;
                        track.local_path = saved.local_path;
                        track.local_availability = saved.local_availability;
                        track.asset_id = saved.asset_id;
                        track.duration_seconds = track.duration_seconds.or(saved.duration_seconds);
                        if track.isrc.is_none() {
                            track.isrc = saved.isrc;
                        }
                        track.bpm = saved.bpm;
                        track.key = saved.key;
                        if track.artwork_url.is_none() {
                            track.artwork_url = saved.artwork_url;
                        }
                    }
                    Ok(track)
                })
                .await
                .map_err(|_| CommandError::failed("The operation did not finish"))?
                .map_err(failed)?;
                let mut value = encode(ctx, &track)?;
                crate::tracks::strip_file_fields_for(ctx.caller, &mut value);
                Ok(value)
            }
            "get_playlist_preferences" => encode(
                ctx,
                &playlist_preferences::load(&ctx.store).map_err(failed)?,
            ),
            "set_playlist_shortcut" => {
                let slot = slot(&a)?;
                let collection = a
                    .get("collectionId")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        name,
                        json!({"slot":slot,"collectionId":collection}),
                    ));
                }
                let _guard = ctx.mutations.lock().await;
                encode(
                    ctx,
                    &playlist_preferences::set_shortcut(&ctx.store, slot, collection)
                        .map_err(failed)?,
                )
            }
            "set_playlist_shortcut_binding" => {
                let slot = slot(&a)?;
                let binding = str_arg(&a, "binding", 64)?;
                if dry_run_requested(&a)? {
                    return Ok(planned_change(name, json!({"slot":slot,"binding":binding})));
                }
                let _guard = ctx.mutations.lock().await;
                encode(
                    ctx,
                    &playlist_preferences::set_shortcut_binding(&ctx.store, slot, &binding)
                        .map_err(failed)?,
                )
            }
            "set_favorites_playlist" => {
                let id = str_arg(&a, "collectionId", 300)?;
                if dry_run_requested(&a)? {
                    return Ok(planned_change(name, json!({"collectionId":id})));
                }
                let _guard = ctx.mutations.lock().await;
                encode(
                    ctx,
                    &playlist_preferences::set_favorites_playlist(&ctx.store, &id)
                        .map_err(failed)?,
                )
            }
            other => Err(CommandError::new(
                ErrorCode::UnknownTool,
                format!("Unknown tool: {other}"),
            )),
        }
    })
}
