//! Artist place discovery reads public providers. Only the separate library tool reads membership.
use crate::{BoxFuture, CommandError, ErrorCode, ServiceCtx};
use burrata_providers::artists::{PlaceError, PlaceRelationship};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};
use std::time::Duration;

pub(super) const NAMES: &[&str] = &[
    "search_artist_areas",
    "list_artists_by_area",
    "get_artist_popularity",
    "library_artists_by_area",
];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AreaSearch {
    query: String,
    offset: Option<u32>,
    limit: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ArtistsByArea {
    area_mbid: String,
    #[serde(default)]
    relationship: PlaceRelationship,
    genre: Option<String>,
    offset: Option<u32>,
    limit: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Popularity {
    artist_mbids: Vec<String>,
}

fn args<T: DeserializeOwned>(value: Value) -> Result<T, CommandError> {
    serde_json::from_value(value)
        .map_err(|_| CommandError::invalid_argument("Check the artist place and page arguments"))
}

fn provider_error(provider: &str, error: PlaceError) -> CommandError {
    match error {
        PlaceError::Invalid => CommandError::invalid_argument(
            "Check the place query, genre tag, MusicBrainz IDs or page bounds",
        ),
        PlaceError::Unavailable => {
            CommandError::failed(format!("{provider} is temporarily unavailable"))
        }
        PlaceError::Busy => CommandError::new(
            ErrorCode::Busy,
            "MusicBrainz is busy. Try again in a moment.",
        ),
        PlaceError::InvalidResponse => CommandError::new(
            ErrorCode::InvalidResponse,
            format!("{provider} returned incomplete artist discovery metadata"),
        ),
    }
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    value: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        if name == "library_artists_by_area" {
            if burrata_store::storage::is_guest_call()
                || super::GUEST_CATALOG.try_with(|_| ()).is_ok()
                || crate::dispatch::CALLER
                    .try_with(|caller| *caller == crate::dispatch::Principal::ReadOnly)
                    .unwrap_or(false)
            {
                return Err(CommandError::new(
                    ErrorCode::TokenScopeDenied,
                    "Artist library membership is available to the library owner",
                ));
            }
            return super::artist_places_local::list(ctx, &value);
        }

        static PLACES_IN_FLIGHT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
        static POPULARITY_IN_FLIGHT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
        let (provider, permits) = if name == "get_artist_popularity" {
            ("ListenBrainz", &POPULARITY_IN_FLIGHT)
        } else {
            ("MusicBrainz", &PLACES_IN_FLIGHT)
        };
        let _permit = permits.try_acquire().map_err(|_| {
            CommandError::new(
                ErrorCode::Busy,
                format!("{provider} artist discovery is busy"),
            )
        })?;
        tokio::time::timeout(Duration::from_secs(12), public_read(ctx, name, value))
            .await
            .map_err(|_| {
                CommandError::new(
                    ErrorCode::Timeout,
                    format!("{provider} took too long to respond"),
                )
            })?
    })
}

fn with_saved_at(mut page: Value, saved_at: Option<String>) -> Value {
    if let Some(saved_at) = saved_at {
        page["savedAt"] = saved_at.into();
    }
    page
}

async fn public_read(ctx: &ServiceCtx, name: &str, value: Value) -> Result<Value, CommandError> {
    Ok(match name {
        "search_artist_areas" => {
            let args: AreaSearch = args(value)?;
            let page = ctx
                .artists
                .search_artist_areas(
                    &args.query,
                    args.offset.unwrap_or(0),
                    args.limit.unwrap_or(25),
                )
                .await
                .map_err(|error| provider_error("MusicBrainz", error))?;
            with_saved_at(
                json!({"provider":"musicbrainz","items":page.items,"nextOffset":page.next_offset}),
                page.saved_at,
            )
        }
        "list_artists_by_area" => {
            let args: ArtistsByArea = args(value)?;
            let (area, page) = ctx
                .artists
                .list_artists_by_area(
                    &args.area_mbid,
                    args.relationship,
                    args.genre.as_deref(),
                    args.offset.unwrap_or(0),
                    args.limit.unwrap_or(25),
                )
                .await
                .map_err(|error| provider_error("MusicBrainz", error))?;
            with_saved_at(
                json!({"provider":"musicbrainz","area":area,"items":page.items,
                    "nextOffset":page.next_offset,"sourceTotal":page.source_total}),
                page.saved_at,
            )
        }
        "get_artist_popularity" => {
            let args: Popularity = args(value)?;
            let items = ctx
                .artists
                .get_artist_popularity(&args.artist_mbids)
                .await
                .map_err(|error| provider_error("ListenBrainz", error))?;
            json!({"provider":"listenbrainz","items":items})
        }
        _ => {
            return Err(CommandError::new(
                ErrorCode::UnknownTool,
                "Unknown artist place tool",
            ))
        }
    })
}
