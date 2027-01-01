//! Library reads: browser imports, change feed, track pages, playlists.
use crate::{
    args::{optional_str_arg, optional_u32_arg, str_arg, usize_arg, MAX_PAGE},
    tracks::{
        bounded_query_track_page, query_track_availability, query_track_fields, required_track,
        safe_track,
    },
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &[
    "list_browser_imports",
    "get_changes",
    "search_library",
    "list_tracks_page",
    "query_tracks",
    "get_track",
    "library_stats",
    "list_playlists",
    "get_playlist",
];

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let result = match name {
            "list_browser_imports" => serde_json::to_value(
                ctx.store
                    .list_browser_imports()
                    .map_err(CommandError::failed)?,
            )
            .map_err(|e| CommandError::failed(e.to_string()))?,
            "get_changes" => {
                let since = a
                    .get("sinceRevision")
                    .and_then(Value::as_u64)
                    .filter(|revision| *revision <= 9_007_199_254_740_991)
                    .ok_or_else(|| {
                        CommandError::invalid_argument(
                            "sinceRevision must be a nonnegative safe integer",
                        )
                    })?;
                let limit =
                    usize_arg(&a, "limit", burrata_store::change_feed::MAX_PAGE)?.unwrap_or(100);
                if limit == 0 {
                    return Err(CommandError::invalid_argument("limit must be at least 1"));
                }
                json!(ctx
                    .store
                    .automation_changes(since, limit)
                    .map_err(CommandError::failed)?)
            }
            "search_library" => {
                let q = str_arg(&a, "query", 500)?;
                let offset = usize_arg(&a, "offset", 100000)?.unwrap_or(0);
                let limit = usize_arg(&a, "limit", MAX_PAGE)?.unwrap_or(25).max(1);
                let (rows, total) = ctx
                    .store
                    .search_library_tracks(&[q], limit, offset)
                    .map_err(CommandError::failed)?;
                json!({"items":rows.into_iter().map(safe_track).collect::<Vec<_>>(),"total":total,"offset":offset,"limit":limit,"hasMore":offset.saturating_add(limit)<total})
            }
            "list_tracks_page" | "query_tracks" => {
                let projected = name == "query_tracks";
                let view = optional_str_arg(&a, "view", 20)?.unwrap_or_else(|| "library".into());
                let _ = projected;
                let store_view = match view.as_str() {
                    "library" | "favorites" | "shortlist" => view.as_str(),
                    "collection" | "collections" => "collection",
                    _ => {
                        return Err(CommandError::invalid_argument(
                            "view must be library, favorites, shortlist, or collections",
                        ));
                    }
                };
                let collection_id = optional_str_arg(&a, "collectionId", 256)?;
                if store_view == "collection" && collection_id.is_none() {
                    return Err(CommandError::invalid_argument(
                        "collectionId is required for the collections view",
                    ));
                }
                if store_view != "collection" && collection_id.is_some() {
                    return Err(CommandError::invalid_argument(
                        "collectionId is only valid for the collections view",
                    ));
                }
                if let Some(id) = &collection_id {
                    super::require_shared_playlist(id)?;
                }
                let query = optional_str_arg(&a, "query", 500)?;
                let sort_field = optional_str_arg(&a, "sortField", 32)?;
                let sort_field = sort_field
                    .map(|field| match field.as_str() {
                        "rank" => Ok("sourceOrder".to_owned()),
                        "durationSeconds" => Ok("duration".to_owned()),
                        _ if matches!(
                            field.as_str(),
                            "sourceOrder"
                                | "title"
                                | "artist"
                                | "album"
                                | "duration"
                                | "releaseDate"
                                | "dateAdded"
                                | "bpm"
                                | "key"
                                | "plays"
                                | "views"
                                | "lastPlayed"
                                | "myPlays"
                        ) =>
                        {
                            Ok(field)
                        }
                        _ => Err(CommandError::invalid_argument("Unsupported sortField")),
                    })
                    .transpose()?;
                let direction = optional_str_arg(&a, "direction", 4)?;
                if direction
                    .as_deref()
                    .is_some_and(|value| !matches!(value, "asc" | "desc"))
                {
                    return Err(CommandError::invalid_argument(
                        "direction must be asc or desc",
                    ));
                }
                let release = crate::args::release_window(&a)?;
                let min_duration = optional_u32_arg(&a, "minDurationSeconds")?;
                let max_duration = optional_u32_arg(&a, "maxDurationSeconds")?;
                if min_duration
                    .zip(max_duration)
                    .is_some_and(|(min, max)| min > max)
                {
                    return Err(CommandError::invalid_argument(
                        "minDurationSeconds cannot exceed maxDurationSeconds",
                    ));
                }
                let availability = optional_str_arg(&a, "availability", 16)?;
                if availability.as_deref().is_some_and(|value| {
                    !matches!(value, "all" | "local" | "not-local" | "missing")
                }) {
                    return Err(CommandError::invalid_argument(
                        "availability must be all, local, not-local, or missing",
                    ));
                }
                let provider = optional_str_arg(&a, "provider", 80)?;
                let offset = usize_arg(&a, "offset", 1_000_000)?;
                let cursor = if projected {
                    usize_arg(&a, "cursor", 1_000_000)?
                } else {
                    None
                };
                if cursor.is_some() && offset.is_some() {
                    return Err(CommandError::invalid_argument(
                        "Use cursor or offset, not both",
                    ));
                }
                let offset = cursor.or(offset).unwrap_or(0);
                let limit = usize_arg(&a, "limit", 200)?.unwrap_or(50).max(1);
                let fields = projected.then(|| query_track_fields(&a)).transpose()?;
                let owned = if projected {
                    match a.get("owned") {
                        None => None,
                        Some(value) => Some(value.as_bool().ok_or_else(|| {
                            CommandError::invalid_argument("owned must be a boolean")
                        })?),
                    }
                } else {
                    None
                };
                let has_note = match a.get("hasNote") {
                    None => false,
                    Some(value) => value.as_bool().ok_or_else(|| {
                        CommandError::invalid_argument("hasNote must be a boolean")
                    })?,
                };
                let (availability, no_matches) =
                    query_track_availability(availability.as_deref(), owned);
                let guest_rows = collection_id.as_deref().and_then(super::guest_rows);
                let (rows, total) = if let Some(rows) = guest_rows {
                    super::guest_listing_page(
                        rows,
                        |entries| ctx.store.collection_entry_tracks(entries),
                        query.as_deref(),
                        sort_field.as_deref(),
                        direction.as_deref(),
                        min_duration,
                        max_duration,
                        release,
                        provider.as_deref(),
                        offset,
                        limit,
                    )
                    .map_err(CommandError::failed)?
                } else if no_matches {
                    (Vec::new(), 0)
                } else if has_note || release.is_some() {
                    // Automation has no pending-sort response. Resolve the exact
                    // filtered page synchronously even during a sort backfill.
                    let (rows, total, _, _) = ctx
                        .store
                        .track_page_rows_filtered(
                            store_view,
                            collection_id.as_deref(),
                            limit,
                            offset,
                            query.as_deref(),
                            sort_field.as_deref(),
                            direction.as_deref(),
                            min_duration,
                            max_duration,
                            availability,
                            provider.as_deref(),
                            None,
                            has_note,
                            true,
                            false,
                            false,
                            release,
                        )
                        .map_err(CommandError::failed)?;
                    (
                        rows.into_iter().filter_map(|row| row.track).collect(),
                        total,
                    )
                } else {
                    ctx.store
                        .list_tracks_page_exact_cached(
                            store_view,
                            collection_id.as_deref(),
                            limit,
                            offset,
                            query.as_deref(),
                            sort_field.as_deref(),
                            direction.as_deref(),
                            min_duration,
                            max_duration,
                            availability,
                            provider.as_deref(),
                        )
                        .map_err(CommandError::failed)?
                };
                if let Some(fields) = fields {
                    bounded_query_track_page(rows, &fields, total, offset, limit)?
                } else {
                    json!({"items":rows.into_iter().map(safe_track).collect::<Vec<_>>(),"total":total,"offset":offset,"limit":limit,"hasMore":offset.saturating_add(limit)<total})
                }
            }
            "get_track" => {
                let id = str_arg(&a, "trackId", 300)?;
                let track = required_track(&ctx.store, &id)?;
                json!({"track":safe_track(track)})
            }
            "library_stats" => {
                let (tracks, assets, playlists) =
                    ctx.store.library_counts().map_err(CommandError::failed)?;
                json!({"tracks":tracks,"assets":assets,"playlists":playlists})
            }
            "list_playlists" => {
                let offset = usize_arg(&a, "offset", 100000)?.unwrap_or(0);
                let limit = usize_arg(&a, "limit", MAX_PAGE)?.unwrap_or(25).max(1);
                let collections = ctx.store.list_collections().map_err(CommandError::failed)?;
                let shared_scope = super::VISIBLE_SHARED_PLAYLIST_IDS.try_with(|_| ()).is_ok();
                let imports = if shared_scope {
                    Vec::new()
                } else {
                    ctx.store
                        .list_browser_imports()
                        .map_err(CommandError::failed)?
                };
                let mut visible = collections
                    .into_iter()
                    .filter(|collection| super::visible_playlist(&collection.id))
                    .collect::<Vec<_>>();
                super::sort_playlists(&ctx.store, &a, &mut visible, |collection| &collection.id)?;
                let total = visible.len();
                let page = visible
                    .into_iter()
                    .skip(offset)
                    .take(limit)
                    .collect::<Vec<_>>();
                let mut v = Vec::new();
                for c in page {
                    let snaps = imports
                        .iter()
                        .filter(|s| s.collection_id == c.id)
                        .collect::<Vec<_>>();
                    v.push(json!({"playlist":c,"browserSource":!shared_scope && ctx.store.is_browser_source_collection(&c.id).unwrap_or(false),"latestFetchedAt":snaps.first().map(|s|s.fetched_at.clone()),"sourceProvider":snaps.first().map(|s|s.provider.clone()),"sourceUrl":snaps.first().map(|s|s.source_url.clone()),"latestSnapshotId":snaps.first().map(|s|s.id.clone()),"entryCount":snaps.first().map(|s|s.captured_count),"versions":snaps.len()}));
                }
                json!({"items":v,"offset":offset,"limit":limit,"total":total,"hasMore":offset.saturating_add(limit)<total})
            }
            "get_playlist" => {
                let id = str_arg(&a, "playlistId", 300)?;
                super::require_shared_playlist(&id)?;
                let offset = usize_arg(&a, "offset", 100000)?.unwrap_or(0);
                let limit = usize_arg(&a, "limit", MAX_PAGE)?.unwrap_or(25).max(1);
                let collection = ctx
                    .store
                    .list_collections()
                    .map_err(CommandError::failed)?
                    .into_iter()
                    .find(|p| p.id == id)
                    .ok_or_else(|| {
                        CommandError::new(ErrorCode::NotFound, "Playlist was not found")
                    })?;
                if ctx
                    .store
                    .is_browser_source_collection(&id)
                    .map_err(CommandError::failed)?
                {
                    let imports = ctx
                        .store
                        .list_browser_imports()
                        .map_err(CommandError::failed)?
                        .into_iter()
                        .filter(|s| s.collection_id == id)
                        .collect::<Vec<_>>();
                    let snapshot_id = a
                        .get("snapshotId")
                        .map(|v| {
                            v.as_str().ok_or_else(|| {
                                CommandError::invalid_argument("snapshotId must be a string")
                            })
                        })
                        .transpose()?;
                    let info = if let Some(snapshot_id) = snapshot_id {
                        imports.iter().find(|s| s.id == snapshot_id)
                    } else {
                        imports.first()
                    }
                    .ok_or_else(|| {
                        CommandError::new(
                            ErrorCode::NotFound,
                            "Browser playlist snapshot was not found",
                        )
                    })?;
                    let chart = ctx
                        .store
                        .load_browser_import(&info.id)
                        .map_err(CommandError::failed)?;
                    let total = chart.tracks.len();
                    let tracks = chart
                        .tracks
                        .into_iter()
                        .skip(offset)
                        .take(limit)
                        .collect::<Vec<_>>();
                    let versions=imports.iter().map(|v|json!({"snapshotId":v.id,"fetchedAt":v.fetched_at,"title":v.title,"complete":v.complete})).collect::<Vec<_>>();
                    json!({"playlist":collection,"snapshot":{"snapshotId":info.id,"fetchedAt":info.fetched_at,"title":info.title,"sourceUrl":info.source_url,"complete":info.complete},"versions":versions,"tracks":tracks.into_iter().map(safe_track).collect::<Vec<_>>(),"offset":offset,"limit":limit,"total":total,"hasMore":offset.saturating_add(limit)<total})
                } else {
                    let all =
                        super::playlist_rows(&ctx.store, &id).map_err(CommandError::failed)?;
                    let total = all.len();
                    let tracks = all.into_iter().skip(offset).take(limit).collect::<Vec<_>>();
                    json!({"playlist":collection,"tracks":tracks.into_iter().map(safe_track).collect::<Vec<_>>(),"offset":offset,"limit":limit,"total":total,"hasMore":offset.saturating_add(limit)<total})
                }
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
