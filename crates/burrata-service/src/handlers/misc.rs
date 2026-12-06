//! Provider URL/reference resolution and song radio.
use crate::{
    args::{str_arg, usize_arg},
    tracks::required_track,
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_core::models::Candidate;
use burrata_providers::automation_resolve::{resolve, ResolveError};
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &[
    "resolve_any",
    "get_song_radio",
    "preview_artist_links",
    "export_mixxx_playlist",
    "download_loaded_catalog_release_album",
    "download_loaded_local_playlist",
    "get_catalog_release_download_status",
    "get_local_playlist_download_status",
];

fn unsupported(what: &str) -> CommandError {
    CommandError::new(
        ErrorCode::Unsupported,
        format!("{what} is unavailable on this host"),
    )
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let result = match name {
            "resolve_any" => {
                let object = a
                    .as_object()
                    .filter(|object| object.len() == 1)
                    .ok_or_else(|| {
                        CommandError::invalid_argument("Supply exactly one of text or url")
                    })?;
                let key = if object.contains_key("url") {
                    "url"
                } else {
                    "text"
                };
                let input = str_arg(&a, key, 2048)?;
                if key == "url" && !input.contains("://") {
                    return Err(CommandError::invalid_argument(
                        "url must contain a supported provider URL",
                    ));
                }
                let entity = resolve(&input).await.map_err(|error| match error {
                    ResolveError::Unsupported => CommandError::invalid_argument(
                        "Use a supported provider URL or an unambiguous provider:kind:id reference",
                    ),
                    ResolveError::LookupFailed => CommandError::failed(
                        "The public Bandcamp page did not resolve to the requested entity",
                    ),
                })?;
                json!({"entity":entity})
            }
            "get_song_radio" => {
                let track = required_track(&ctx.store, &str_arg(&a, "trackId", 300)?)?;
                let candidate: Candidate =
                    serde_json::from_value(a.get("candidate").cloned().ok_or_else(|| {
                        CommandError::invalid_argument("A YouTube seed candidate is required")
                    })?)
                    .map_err(|e| CommandError::invalid_argument(e.to_string()))?;
                let mut result = burrata_providers::radio::start_song_radio(
                    &track,
                    &candidate,
                    &ctx.store.settings().map_err(CommandError::failed)?,
                    usize_arg(&a, "limit", 50)?.unwrap_or(25),
                    &burrata_providers::acquisition::YtDlpMixSource,
                )
                .await
                .map_err(CommandError::failed)?;
                result.tracks = result
                    .tracks
                    .iter()
                    .map(|item| ctx.store.cache_track(item).map_err(CommandError::failed))
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                json!(result)
            }
            "preview_artist_links" => {
                let host = ctx
                    .artist_links
                    .as_ref()
                    .ok_or_else(|| CommandError::failed("Artist link preview is unavailable"))?;
                host.preview_artist_links(&a).await?
            }
            "export_mixxx_playlist" => {
                let collection_id = str_arg(&a, "playlistId", 300)?;
                let host = ctx
                    .playlist_export
                    .as_ref()
                    .ok_or_else(|| unsupported("Playlist export"))?;
                host.export_mixxx_playlist(
                    &ctx.store,
                    &ctx.store.settings().map_err(CommandError::failed)?,
                    &collection_id,
                )
                .map_err(CommandError::failed)?
            }
            "download_loaded_catalog_release_album" => ctx
                .release_downloads
                .as_ref()
                .ok_or_else(|| unsupported("Release downloads"))?
                .start_release_download(&a)?,
            "download_loaded_local_playlist" => ctx
                .release_downloads
                .as_ref()
                .ok_or_else(|| unsupported("Release downloads"))?
                .start_local_playlist_download(&a)?,
            "get_catalog_release_download_status" | "get_local_playlist_download_status" => ctx
                .release_downloads
                .as_ref()
                .ok_or_else(|| unsupported("Release downloads"))?
                .download_status(&a)?,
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
