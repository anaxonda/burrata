//! Unified music discovery and track search over `DiscoveryService`.
use crate::{
    args::{str_arg, string_array, usize_arg},
    support::{discovery_cursor_arg, validate_discovery_sources},
    tracks::safe_track,
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_providers::discovery::{DiscoveryRequest, DiscoveryService};
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &["discover_music", "search_tracks"];

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let result = match name {
            "discover_music" => {
                let query = str_arg(&a, "query", 500)?;
                let source_ids = if a.get("sourceIds").is_some() {
                    string_array(&a, "sourceIds", 20)?
                } else {
                    vec![]
                };
                let kinds = if a.get("kinds").is_some() {
                    string_array(&a, "kinds", 10)?
                } else {
                    vec![]
                };
                validate_discovery_sources(&source_ids)?;
                if kinds.iter().any(|kind| {
                    ![
                        "artist", "album", "track", "video", "set", "file", "playlist", "profile",
                        "channel",
                    ]
                    .contains(&kind.as_str())
                }) {
                    return Err(CommandError::invalid_argument(
                        "kinds contains an unsupported result kind",
                    ));
                }
                let request = DiscoveryRequest {
                    query,
                    source_ids,
                    kinds,
                    cursor: discovery_cursor_arg(&a)?,
                    limit: usize_arg(&a, "limit", 100)?.or(Some(25)),
                    isrc: a.get("isrc").and_then(Value::as_str).map(str::to_owned),
                    exact_video_url: false,
                    uploaded: None,
                };
                let discovery = DiscoveryService::new(
                    ctx.artists.clone(),
                    ctx.acquisition.clone(),
                    ctx.store.clone(),
                    ctx.connections.clone(),
                );
                if let Some(remote) = ctx.remote_playlists.clone() {
                    discovery.set_remote_service(remote);
                }
                let pages = discovery.async_shared_search(request).await;
                for page in &pages {
                    for result in &page.results {
                        if let Some(track) = &result.track {
                            ctx.store.cache_track(track).map_err(CommandError::failed)?;
                        }
                    }
                }
                json!({"pages":pages,"partial":pages.iter().any(|page|!page.complete),"hasWarnings":pages.iter().any(|page|!page.warnings.is_empty())})
            }
            "search_tracks" => {
                let query = str_arg(&a, "query", 300)?;
                let ids = if a.get("providers").is_some() {
                    string_array(&a, "providers", 20)?
                } else {
                    vec![]
                };
                if ids.iter().any(|id| {
                    ![
                        "library",
                        "musicbrainz",
                        "youtube",
                        "soundcloud",
                        "bandcamp",
                        "soulseek",
                        "monochrome",
                    ]
                    .contains(&id.as_str())
                }) {
                    return Err(CommandError::invalid_argument(
                        "Choose a searchable track source or library",
                    ));
                }
                let discovery = DiscoveryService::new(
                    ctx.artists.clone(),
                    ctx.acquisition.clone(),
                    ctx.store.clone(),
                    ctx.connections.clone(),
                );
                let pages = discovery
                    .async_shared_search(DiscoveryRequest {
                        query,
                        source_ids: ids,
                        kinds: vec!["track".into()],
                        cursor: None,
                        limit: Some(50),
                        isrc: None,
                        exact_video_url: false,
                        uploaded: None,
                    })
                    .await;
                let mut found = Vec::new();
                let mut seen = std::collections::HashSet::new();
                let mut warnings = Vec::new();
                for page in &pages {
                    warnings.extend(page.warnings.clone());
                    for result in &page.results {
                        if let Some(track) = &result.track {
                            if seen.insert(track.id.clone()) && found.len() < 100 {
                                found.push(
                                    ctx.store.cache_track(track).map_err(CommandError::failed)?,
                                );
                            }
                        }
                    }
                }
                json!({"items":found.into_iter().map(safe_track).collect::<Vec<_>>(),"warnings":warnings,"pages":pages,"partial":pages.iter().any(|page|!page.complete)})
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
