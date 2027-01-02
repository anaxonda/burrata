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
    "get_radio_playlist_option",
    "list_radio_playlist_targets",
    "set_radio_playlist_option",
    "add_radio_station",
    "add_custom_radio_station",
    "edit_radio_station_url",
    "remove_radio_station",
    "rename_radio_station",
];

/// Scope temporary tunes to the same owner and engine as the search.
/// Neither the device identity nor its grants come from command arguments.
pub(super) fn directory_owner(ctx: &ServiceCtx) -> Option<String> {
    if burrata_store::storage::is_guest_call() {
        return None;
    }
    if ctx.caller == crate::tracks::CallerScope::LocalApp {
        return Some("desktop".into());
    }
    crate::device_sync::CALLER
        .try_with(|caller| caller.owner.then(|| format!("device:{}", caller.device_id)))
        .ok()
        .flatten()
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let result = match name {
            "list_radio_stations" => {
                if let Some(scope) = burrata_store::storage::guest_search_scope() {
                    let stations = burrata_providers::radio::shared_stations(&ctx.store)
                        .map_err(|_| CommandError::failed("Could not load stations"))?;
                    let rows: Vec<_> = stations
                        .into_iter()
                        .filter(|s| {
                            scope.radio_all
                                || scope
                                    .radio_ids
                                    .iter()
                                    .any(|id| Some(id.as_str()) == s.id.strip_prefix("shared:"))
                        })
                        .map(|s| json!({"id":s.id,"name":s.name,"streamUrl":"","sourceUrl":""}))
                        .collect();
                    return Ok(json!({"stations":rows}));
                }
                if a["includeShareability"] == true
                    && crate::dispatch::CALLER
                        .try_with(|principal| *principal == crate::Principal::Full)
                        .unwrap_or(false)
                {
                    let stations = burrata_providers::radio::station_shareability(&ctx.store)
                        .map_err(|_| {
                            CommandError::failed("Could not check which stations can be shared")
                        })?
                        .into_iter()
                        .map(|(row, shareable)| {
                            json!({"id":row.id,"name":row.name,"shareable":shareable})
                        })
                        .collect::<Vec<_>>();
                    return Ok(json!({"stations":stations,"shareability":true}));
                }
                let stations = burrata_providers::radio::get_radio_stations_saved(&ctx.store)
                    .map_err(CommandError::failed)?;
                json!({"stations":stations})
            }
            "search_radio_stations" if a.get("world").is_some() => {
                only_with_empty_query(&a, "world", |value| value == &json!(true))?;
                // Asked before and after: a guest's permission can end during a long download.
                let allowed = || {
                    burrata_store::storage::radio_directory_allowed()
                        .then_some(())
                        .ok_or_else(|| {
                            CommandError::failed("Online search is not allowed for guests")
                        })
                };
                allowed()?;
                let directory = ctx
                    .store
                    .data_directory()
                    .ok_or_else(|| CommandError::failed("The station map is unavailable"))?
                    .to_path_buf();
                let world = burrata_providers::radio_world::stations(directory)
                    .await
                    .map_err(CommandError::failed)?;
                allowed()?;
                json!({"stations":&*world})
            }
            "search_radio_stations" if a.get("stationId").is_some() => {
                only_with_empty_query(&a, "stationId", Value::is_string)?;
                let id = a["stationId"].as_str().unwrap_or_default();
                let station = burrata_providers::radio::picked_station(id)
                    .await
                    .map_err(CommandError::failed)?;
                json!({"stations":station.into_iter().collect::<Vec<_>>()})
            }
            "search_radio_stations" => {
                let stations = if worldwide_browse(&a)? {
                    burrata_providers::radio::browse_radio_stations().await
                } else {
                    let query = optional_str_arg(&a, "query", 120)?;
                    let country = optional_str_arg(&a, "country", 80)?;
                    let tag = optional_str_arg(&a, "tag", 200)?;
                    let all_tags = match optional_str_arg(&a, "tagMatch", 3)?.as_deref() {
                        None | Some("any") => false,
                        Some("all") => true,
                        Some(_) => {
                            return Err(CommandError::invalid_argument(
                                "tagMatch must be any or all",
                            ))
                        }
                    };
                    if [query.as_deref(), country.as_deref(), tag.as_deref()]
                        .into_iter()
                        .all(|value| value.map_or(true, |value| value.trim().is_empty()))
                    {
                        return Err(CommandError::invalid_argument(
                            "Provide a query, country, or tag",
                        ));
                    }
                    let limit = usize_arg(&a, "limit", 50)?.unwrap_or(20).clamp(1, 50);
                    burrata_providers::radio::search_radio_stations_matching(
                        query.unwrap_or_default(),
                        country,
                        tag,
                        all_tags,
                        Some(limit),
                    )
                    .await
                }
                .map_err(CommandError::failed)?;
                if let (Some(playback), Some(owner)) =
                    (ctx.playback.as_deref(), directory_owner(ctx))
                {
                    playback
                        .remember_directory_radio(&owner, stations.iter().map(|row| &row.station));
                }
                json!({"stations":stations,"count":stations.len()})
            }
            "get_station_details" => {
                let station_id = str_arg(&a, "stationId", 120)?;
                let details = if burrata_store::storage::is_guest_call() {
                    burrata_providers::radio::guest_station_details(station_id, &ctx.store).await
                } else {
                    burrata_providers::radio::get_station_details(station_id, &ctx.store).await
                }
                .map_err(CommandError::failed)?;
                serde_json::to_value(details).map_err(|e| CommandError::failed(e.to_string()))?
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

fn worldwide_browse(args: &Value) -> Result<bool, CommandError> {
    let Some(browse) = args.get("browse") else {
        return Ok(false);
    };
    if browse == true && args["query"] == "" && args.as_object().is_some_and(|a| a.len() == 2) {
        Ok(true)
    } else {
        Err(CommandError::invalid_argument(
            "Worldwide discovery requires exactly an empty query and browse set to true",
        ))
    }
}

fn only_with_empty_query(
    args: &Value,
    name: &str,
    accepts: impl Fn(&Value) -> bool,
) -> Result<(), CommandError> {
    if args["query"] == "" && accepts(&args[name]) && args.as_object().is_some_and(|a| a.len() == 2)
    {
        Ok(())
    } else {
        Err(CommandError::invalid_argument(format!(
            "{name} takes exactly an empty query beside it"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_requests_take_nothing_else() {
        let yes = |value: &Value| value == &json!(true);
        assert!(only_with_empty_query(&json!({"query":"","world":true}), "world", yes).is_ok());
        for bad in [
            json!({"query":"jazz","world":true}),
            json!({"query":"","world":false}),
            json!({"query":"","world":true,"tag":"jazz"}),
            json!({"world":true}),
        ] {
            assert!(only_with_empty_query(&bad, "world", yes).is_err(), "{bad}");
        }
    }

    #[test]
    fn worldwide_browse_requires_the_exact_opt_in() {
        assert!(worldwide_browse(&json!({"query":"","browse":true})).unwrap());
        for ordinary in [json!({}), json!({"query":""}), json!({"tag":"jazz"})] {
            assert!(!worldwide_browse(&ordinary).unwrap());
        }
        for malformed in [
            json!({"browse":true}),
            json!({"query":null,"browse":true}),
            json!({"query":" ","browse":true}),
            json!({"query":"jazz","browse":true}),
            json!({"query":"","browse":false}),
            json!({"query":"","browse":"true"}),
            json!({"query":"","browse":null}),
            json!({"query":"","browse":true,"country":"CA"}),
            json!({"query":"","browse":true,"tag":""}),
            json!({"query":"","browse":true,"limit":150}),
            json!({"query":"","browse":true,"limit":null}),
            json!({"query":"","browse":true,"other":true}),
        ] {
            assert_eq!(
                worldwide_browse(&malformed).unwrap_err().code,
                ErrorCode::InvalidArgument,
                "{malformed}"
            );
        }
    }
}
