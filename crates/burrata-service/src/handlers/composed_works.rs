//! Read-only pages for public MusicBrainz works and their linked recordings.
use crate::{BoxFuture, CommandError, ErrorCode, ServiceCtx};
use burrata_providers::artists::{WorksError, MAX_WORK_PAGE};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};
use std::time::Duration;

pub(super) const NAMES: &[&str] = &[
    "list_composer_works",
    "get_catalog_work",
    "list_work_recordings",
];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ComposerPage {
    artist_mbid: String,
    offset: Option<u32>,
    limit: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WorkPage {
    work_mbid: String,
    offset: Option<u32>,
    limit: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WorkDetails {
    work_mbid: String,
}

fn args<T: DeserializeOwned>(value: Value) -> Result<T, CommandError> {
    serde_json::from_value(value)
        .map_err(|_| CommandError::invalid_argument("Check the MusicBrainz ID and page arguments"))
}

fn error(cause: WorksError) -> CommandError {
    match cause {
        WorksError::Invalid => CommandError::invalid_argument(format!(
            "Use a MusicBrainz ID and a page limit between 1 and {MAX_WORK_PAGE}"
        )),
        WorksError::Unavailable => CommandError::failed("MusicBrainz is temporarily unavailable"),
        WorksError::InvalidResponse => CommandError::new(
            ErrorCode::InvalidResponse,
            "MusicBrainz returned incomplete works metadata",
        ),
    }
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    value: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        static IN_FLIGHT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
        let _permit = IN_FLIGHT
            .try_acquire()
            .map_err(|_| CommandError::new(ErrorCode::Busy, "MusicBrainz works lookup is busy"))?;
        tokio::time::timeout(Duration::from_secs(12), execute(ctx, name, value))
            .await
            .map_err(|_| {
                CommandError::new(ErrorCode::Timeout, "MusicBrainz took too long to respond")
            })?
    })
}

async fn execute(ctx: &ServiceCtx, name: &str, value: Value) -> Result<Value, CommandError> {
    Ok(match name {
        "list_composer_works" => {
            let args: ComposerPage = args(value)?;
            let page = ctx
                .artists
                .list_composer_works(
                    &args.artist_mbid,
                    args.offset.unwrap_or(0),
                    args.limit.unwrap_or(25),
                )
                .await
                .map_err(error)?;
            json!({"provider":"musicbrainz", "items":page.items, "sourceTotal":page.source_total,
                "hasMore":page.has_more, "nextOffset":page.next_offset})
        }
        "get_catalog_work" => {
            let args: WorkDetails = args(value)?;
            let work = ctx
                .artists
                .catalog_work(&args.work_mbid)
                .await
                .map_err(error)?;
            json!({"provider":"musicbrainz", "work":work})
        }
        "list_work_recordings" => {
            let args: WorkPage = args(value)?;
            let page = ctx
                .artists
                .list_work_recordings(
                    &args.work_mbid,
                    args.offset.unwrap_or(0),
                    args.limit.unwrap_or(25),
                )
                .await
                .map_err(error)?;
            json!({"provider":"musicbrainz", "items":page.items, "sourceTotal":page.source_total,
                "hasMore":page.has_more, "nextOffset":page.next_offset})
        }
        _ => {
            return Err(CommandError::new(
                ErrorCode::UnknownTool,
                "Unknown MusicBrainz works tool",
            ))
        }
    })
}
