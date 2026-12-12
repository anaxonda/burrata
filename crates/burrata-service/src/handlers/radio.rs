//! Internet radio station library tools.
use crate::{
    args::{optional_str_arg, str_arg, usize_arg},
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &[
    "list_radio_stations",
    "search_radio_stations",
    "get_station_details",
    "poll_radio_station",
    "identify_radio_station",
    "get_radio_playlist_option",
    "list_radio_playlist_targets",
    "set_radio_playlist_option",
    "add_radio_station",
    "add_custom_radio_station",
    "edit_radio_station_url",
    "remove_radio_station",
    "rename_radio_station",
];

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let result = match name {
            "list_radio_stations" => {
                let stations = burrata_providers::radio::get_radio_stations_saved(&ctx.store)
                    .map_err(CommandError::failed)?;
                json!({"stations":stations})
            }
            "search_radio_stations" => {
                let query = optional_str_arg(&a, "query", 120)?;
                let country = optional_str_arg(&a, "country", 80)?;
                let tag = optional_str_arg(&a, "tag", 80)?;
                if [query.as_deref(), country.as_deref(), tag.as_deref()]
                    .into_iter()
                    .all(|value| value.map_or(true, |value| value.trim().is_empty()))
                {
                    return Err(CommandError::invalid_argument(
                        "Provide a query, country, or tag",
                    ));
                }
                let limit = usize_arg(&a, "limit", 50)?.unwrap_or(20).clamp(1, 50);
                let stations = burrata_providers::radio::search_radio_stations(
                    query.unwrap_or_default(),
                    country,
                    tag,
                    Some(limit),
                )
                .await
                .map_err(CommandError::failed)?;
                json!({"stations":stations,"count":stations.len()})
            }
            "get_station_details" => {
                let station_id = str_arg(&a, "stationId", 120)?;
                let details = burrata_providers::radio::get_station_details(station_id, &ctx.store)
                    .await
                    .map_err(CommandError::failed)?;
                serde_json::to_value(details).map_err(|e| CommandError::failed(e.to_string()))?
            }
            "poll_radio_station" => {
                let station_id = str_arg(&a, "stationId", 120)?;
                let recognize = a.get("recognize").and_then(Value::as_bool).unwrap_or(false);
                let enabled = ctx
                    .store
                    .get_json_preference("radioRecognitionEnabled.v1")
                    .map_err(CommandError::failed)?
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let metadata = burrata_providers::radio::poll_radio_station(
                    station_id,
                    recognize && enabled,
                    &ctx.store,
                )
                .await
                .map_err(CommandError::failed)?;
                serde_json::to_value(metadata).map_err(|e| CommandError::failed(e.to_string()))?
            }
            "identify_radio_station" => {
                let station_id = str_arg(&a, "stationId", 120)?;
                let metadata =
                    burrata_providers::radio::identify_radio_station(station_id, &ctx.store)
                        .await
                        .map_err(CommandError::failed)?;
                serde_json::to_value(metadata).map_err(|e| CommandError::failed(e.to_string()))?
            }
            "get_radio_playlist_option" => {
                let station_id = str_arg(&a, "stationId", 120)?;
                serde_json::to_value(
                    burrata_providers::radio::get_radio_playlist_option(&ctx.store, &station_id)
                        .map_err(CommandError::failed)?,
                )
                .map_err(|error| CommandError::failed(error.to_string()))?
            }
            "list_radio_playlist_targets" => serde_json::to_value(
                burrata_providers::radio::list_radio_playlist_targets(&ctx.store)
                    .map_err(CommandError::failed)?,
            )
            .map_err(|error| CommandError::failed(error.to_string()))?,
            "set_radio_playlist_option" => {
                let station_id = str_arg(&a, "stationId", 120)?;
                let enabled = a
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| CommandError::invalid_argument("enabled must be a boolean"))?;
                let collection_id = a
                    .get("collectionId")
                    .map(|value| {
                        value
                            .as_str()
                            .filter(|id| id.chars().count() <= 120)
                            .ok_or_else(|| {
                                CommandError::invalid_argument(
                                    "collectionId must be text of at most 120 characters",
                                )
                            })
                    })
                    .transpose()?;
                let _guard = ctx.mutations.lock().await;
                let option = burrata_providers::radio::set_radio_playlist_option(
                    &ctx.store,
                    &station_id,
                    enabled,
                    collection_id,
                )
                .map_err(CommandError::failed)?;
                ctx.notify_library();
                serde_json::to_value(option)
                    .map_err(|error| CommandError::failed(error.to_string()))?
            }
            "add_radio_station" => {
                let station: burrata_providers::radio::RadioStation = serde_json::from_value(
                    a.get("station")
                        .cloned()
                        .ok_or_else(|| CommandError::invalid_argument("station is required"))?,
                )
                .map_err(|e| CommandError::invalid_argument(format!("Invalid station: {e}")))?;
                let _guard = ctx.mutations.lock().await;
                let stations = burrata_providers::radio::add_radio_station(station, &ctx.store)
                    .map_err(CommandError::failed)?;
                let _ = ctx.emit_event("radio-stations-changed", json!({"stations":stations}));
                json!({"stations":stations})
            }
            "add_custom_radio_station" => {
                let name = str_arg(&a, "name", 160)?;
                let url = str_arg(&a, "url", 2048)?;
                let _guard = ctx.mutations.lock().await;
                let stations =
                    burrata_providers::radio::add_custom_radio_station(name, url, &ctx.store)
                        .await
                        .map_err(CommandError::failed)?;
                let _ = ctx.emit_event("radio-stations-changed", json!({"stations":stations}));
                json!({"stations":stations})
            }
            "edit_radio_station_url" => {
                let station_id = str_arg(&a, "stationId", 120)?;
                let url = str_arg(&a, "url", 2048)?;
                let _guard = ctx.mutations.lock().await;
                let stations =
                    burrata_providers::radio::edit_radio_station_url(station_id, url, &ctx.store)
                        .await
                        .map_err(CommandError::failed)?;
                let _ = ctx.emit_event("radio-stations-changed", json!({"stations":stations}));
                json!({"stations":stations})
            }
            "remove_radio_station" => {
                let station_id = str_arg(&a, "stationId", 120)?;
                let _guard = ctx.mutations.lock().await;
                let stations =
                    burrata_providers::radio::remove_radio_station(station_id, &ctx.store)
                        .map_err(CommandError::failed)?;
                let _ = ctx.emit_event("radio-stations-changed", json!({"stations":stations}));
                json!({"stations":stations})
            }
            "rename_radio_station" => {
                let station_id = str_arg(&a, "stationId", 120)?;
                let name = str_arg(&a, "name", 160)?;
                let _guard = ctx.mutations.lock().await;
                let stations =
                    burrata_providers::radio::rename_radio_station(station_id, name, &ctx.store)
                        .map_err(CommandError::failed)?;
                let _ = ctx.emit_event("radio-stations-changed", json!({"stations":stations}));
                json!({"stations":stations})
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
