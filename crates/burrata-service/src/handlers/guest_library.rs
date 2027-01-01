//! The library commands as a listening guest gets them. The transport sets [`GUEST_SCOPE`] and has
//! already refused every argument that is not public; rows, counts and order come from the store's
//! permitted listings.
use super::GUEST_SCOPE;
use crate::error::CommandError;
use crate::ServiceCtx;
use burrata_store::storage::{GuestQuery, GuestScope};
use serde_json::{json, Value};

pub(super) fn scope() -> Option<GuestScope> {
    GUEST_SCOPE.try_with(|scope| *scope).ok()
}

/// Whether this call is a library list. Playlist views keep their own rules.
pub(super) fn serves(tool: &str, args: &Value) -> bool {
    match tool {
        "list_tracks_page" | "ui_list_tracks_page" => args["view"] == "library",
        "ui_list_library_entities" | "list_library_entity_tracks" | "get_library_entity" => true,
        _ => false,
    }
}

/// The request's paging, search and order. The two command families name these differently.
fn request(args: &Value) -> Result<GuestQuery, CommandError> {
    let text = |names: [&str; 2]| {
        names
            .iter()
            .find_map(|name| args[*name].as_str())
            .map(str::to_owned)
    };
    let seconds = |names: [&str; 2]| {
        names
            .iter()
            .find_map(|name| args[*name].as_f64())
            .map(|value| value.clamp(0.0, f64::from(u32::MAX)) as u32)
    };
    Ok(GuestQuery {
        release: crate::args::release_window(args)?,
        query: text(["query", "query"]),
        sort: text(["sortField", "sort"]),
        descending: args["direction"].as_str() == Some("desc")
            || args["descending"].as_bool() == Some(true),
        provider: text(["provider", "source"]),
        min_duration_seconds: seconds(["minDurationSeconds", "minDuration"]),
        max_duration_seconds: seconds(["maxDurationSeconds", "maxDuration"]),
        limit: args["limit"].as_u64().unwrap_or(100) as usize,
        offset: args["offset"].as_u64().unwrap_or(0) as usize,
    })
}

fn failed(error: String) -> CommandError {
    if error.starts_with("Unsupported") || error.starts_with("Unknown") {
        CommandError::invalid_argument(error)
    } else {
        CommandError::failed("The shared library could not be loaded")
    }
}

pub(super) fn run(
    ctx: &ServiceCtx,
    scope: GuestScope,
    tool: &str,
    args: &Value,
) -> Result<Value, CommandError> {
    let request = request(args)?;
    let (offset, limit) = (request.offset, request.limit.clamp(1, 1000));
    let text = |name: &str| args[name].as_str();
    match tool {
        "list_tracks_page" | "ui_list_tracks_page" => {
            let (tracks, total) = ctx
                .store
                .guest_tracks_page(scope, &request)
                .map_err(failed)?;
            let count = tracks.len();
            let rows: Vec<Value> = tracks.into_iter().map(crate::tracks::safe_track).collect();
            Ok(if tool == "list_tracks_page" {
                json!({"items": rows, "total": total, "offset": offset, "limit": limit,
                    "hasMore": offset.saturating_add(count) < total})
            } else {
                json!({"tracks": rows, "total": total, "offset": offset, "limit": limit,
                    "sortAvailability": null, "sortAvailabilityPending": false, "sortPending": false})
            })
        }
        "list_library_entity_tracks" => {
            let (tracks, total) = ctx
                .store
                .guest_entity_tracks(scope, text("id").unwrap_or_default(), &request)
                .map_err(failed)?;
            let rows: Vec<Value> = tracks.into_iter().map(crate::tracks::safe_track).collect();
            Ok(json!({"tracks": rows, "total": total}))
        }
        "ui_list_library_entities" => {
            let page = ctx
                .store
                .guest_entities(
                    scope,
                    text("kind").unwrap_or_default(),
                    &request,
                    None,
                    text("artistId"),
                )
                .map_err(failed)?;
            serde_json::to_value(page).map_err(|error| failed(error.to_string()))
        }
        "get_library_entity" => {
            let id = text("id").unwrap_or_default();
            let kind = if id.starts_with("guest-artist:") {
                "artist"
            } else {
                "album"
            };
            let request = GuestQuery {
                limit: 1,
                ..Default::default()
            };
            let page = ctx
                .store
                .guest_entities(scope, kind, &request, Some(id), None)
                .map_err(failed)?;
            serde_json::to_value(page.items.into_iter().next())
                .map_err(|error| failed(error.to_string()))
        }
        _ => Err(CommandError::invalid_argument("Unknown library list")),
    }
}
