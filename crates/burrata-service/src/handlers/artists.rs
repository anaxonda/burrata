//! Artist and release catalog reads.
use crate::{
    args::{artist_arg, cursor_arg, optional_str_arg, release_arg},
    artist_support::{artist_credentials, search_artist_payload},
    tracks::track_for,
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_providers::artists::ArtistCredentials;
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &[
    "get_artist_discography",
    "get_release_editions",
    "get_release_tracks",
    "get_artist_tracks",
    "get_artist_collaborations",
    "get_artist_profile",
    "search_artists",
];

async fn credentials(ctx: &ServiceCtx) -> Result<ArtistCredentials, CommandError> {
    artist_credentials(ctx.connections.clone())
        .await
        .map_err(CommandError::failed)
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let result = match name {
            "get_artist_discography" => {
                let artist = artist_arg(&a)?;
                let cursor = cursor_arg(&a)?;
                let credentials = credentials(ctx).await?;
                let request_id = optional_str_arg(&a, "requestId", 64)?;
                let read = || async {
                    ctx.artists
                        .get_artist_discography(&artist, cursor, &credentials)
                        .await
                };
                let found = match (&ctx.provider_reads, request_id) {
                    (Some(reads), Some(id)) => reads.run(Some(id), read).await,
                    _ => read().await,
                }
                .map_err(CommandError::failed)?;
                json!(found)
            }
            "get_release_editions" => {
                let artist = artist_arg(&a)?;
                let release = release_arg(&a)?;
                let cursor = cursor_arg(&a)?;
                let found = ctx
                    .artists
                    .get_release_editions(&release, &artist, cursor, &credentials(ctx).await?)
                    .await
                    .map_err(CommandError::failed)?;
                json!(found)
            }
            "get_release_tracks" => {
                // The artist is optional (the release carries its own identity).
                let artist = a.get("artist").map(|_| artist_arg(&a)).transpose()?;
                let release = release_arg(&a)?;
                let tracks = crate::shared::release_tracks(
                    &ctx.store,
                    &ctx.artists,
                    &release,
                    artist.as_ref(),
                    &credentials(ctx).await?,
                )
                .await
                .map_err(CommandError::failed)?;
                let saved: Vec<_> = tracks
                    .into_iter()
                    .map(|t| track_for(ctx.caller, t))
                    .collect();
                let total = saved.len();
                json!({"tracks":saved,"total":total})
            }
            "get_artist_tracks" => {
                let artist = artist_arg(&a)?;
                let mut page = if let Some(query) = optional_str_arg(&a, "query", 300)? {
                    ctx.artists
                        .search_artist_tracks(&artist, cursor_arg(&a)?, &query)
                        .await
                } else {
                    ctx.artists
                        .get_artist_tracks(&artist, cursor_arg(&a)?, &credentials(ctx).await?)
                        .await
                }
                .map_err(CommandError::failed)?;
                let mut saved = Vec::new();
                for mut track in page.items.drain(..) {
                    match crate::shared::catalog_result(&ctx.store, &track) {
                        Ok(value) => {
                            track = value;
                            saved.push(track_for(ctx.caller, track));
                        }
                        Err(e) => page
                            .warnings
                            .push(format!("A recording could not be saved: {e}")),
                    }
                }
                artist_track_page_json(page, saved)
            }
            "get_artist_collaborations" => {
                let artist = artist_arg(&a)?;
                let page = ctx
                    .artists
                    .get_artist_collaborations(&artist, cursor_arg(&a)?, &credentials(ctx).await?)
                    .await
                    .map_err(CommandError::failed)?;
                json!(page)
            }
            "get_artist_profile" => {
                let artist = artist_arg(&a)?;
                let credentials = credentials(ctx).await?;
                let request_id = optional_str_arg(&a, "requestId", 64)?;
                let read = || async { ctx.artists.get_artist_profile(&artist, &credentials).await };
                let mut profile = match (&ctx.provider_reads, request_id) {
                    (Some(reads), Some(id)) => reads.run(Some(id), read).await,
                    _ => read().await,
                }
                .map_err(CommandError::failed)?;
                let mut saved = Vec::new();
                for mut track in profile.top_tracks.drain(..) {
                    match crate::shared::catalog_result(&ctx.store, &track) {
                        Ok(value) => {
                            track = value;
                            saved.push(track_for(ctx.caller, track));
                        }
                        Err(e) => profile
                            .warnings
                            .push(format!("A top track could not be saved: {e}")),
                    }
                }
                profile.top_tracks = Vec::new();
                let mut value = serde_json::to_value(profile)
                    .map_err(|e| CommandError::failed(e.to_string()))?;
                value["topTracks"] = json!(saved);
                value
            }
            "search_artists" => {
                search_artist_payload(&ctx.artists, ctx.connections.clone(), &a).await?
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

/// The page the app and remote clients read, with the saved (caller-scoped) items in place of the raw ones.
/// Every field of the typed page is carried: a client decoding it into that type must not miss one.
fn artist_track_page_json(
    page: burrata_providers::artists::ArtistTrackPage,
    items: Vec<Value>,
) -> Value {
    json!({
        "artist": page.artist,
        "items": items,
        "nextCursor": page.next_cursor,
        "source": page.source,
        "warnings": page.warnings,
        "catalogSearchAvailable": page.catalog_search_available,
    })
}

#[cfg(test)]
mod page_shape_tests {
    use super::*;

    #[test]
    fn the_artist_track_page_carries_every_field_of_the_typed_page() {
        let page: burrata_providers::artists::ArtistTrackPage = serde_json::from_value(json!({
            "artist": {"provider": "musicbrainz", "id": "a1", "name": "A"},
            "items": [], "nextCursor": null, "source": "musicbrainz", "warnings": [],
            "catalogSearchAvailable": false
        }))
        .expect("fixture page");
        let typed = serde_json::to_value(&page).unwrap();
        let shaped = artist_track_page_json(page, Vec::new());
        let keys = |v: &Value| -> Vec<String> { v.as_object().unwrap().keys().cloned().collect() };
        assert_eq!(keys(&shaped), keys(&typed));
        assert_eq!(shaped["catalogSearchAvailable"], json!(false));
    }
}
