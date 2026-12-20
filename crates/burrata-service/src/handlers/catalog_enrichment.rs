//! Catalog enrichment of YouTube tracks (item 54): list, accept, dismiss and
//! undo through the store, plus an on-demand lookup.
use crate::{
    args::{optional_str_arg, str_arg, usize_arg},
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_providers::{
    discovery::DiscoveryService,
    youtube_display_resolver,
    youtube_enrichment_apply::{self as apply, Outcome},
    youtube_enrichment_runner,
};
use burrata_store::storage::{enrichment::EnrichmentRecord, Store};
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &[
    "list_enrichment_suggestions",
    "accept_enrichment_suggestion",
    "dismiss_enrichment_suggestion",
    "undo_enrichment",
    "enrich_youtube_track",
    "set_enrichment_backfill",
    "resolve_youtube_display_artist",
];

/// A record with the track's current display fields.
pub fn describe(store: &Store, record: &EnrichmentRecord) -> Value {
    let track = store.get_track(&record.track_id).ok().flatten();
    // The merge snapshot contains private library links, not display fields.
    let retag = record.matched["source"] == "local-retag";
    let matched = if retag {
        json!({"source":"local-retag","artist":record.matched["artist"],"title":record.matched["title"],"targetId":record.matched["targetId"]})
    } else {
        record.matched.clone()
    };
    json!({
        "trackId": record.track_id,
        "state": record.state,
        "match": matched,
        "changes": if retag { None } else { Some(&record.changes) },
        "attempts": record.attempts,
        "updatedAt": record.updated_at,
        "track": track.map(|t| json!({
            "id": t.id,
            "title": t.title,
            "artist": t.artist,
            "album": t.album,
            "artworkUrl": t.artwork_url,
            "sourceUrl": t.source_url,
        })),
    })
}

pub fn list(store: &Store, a: &Value) -> Result<Value, CommandError> {
    if let Some(id) = a.get("trackId").and_then(Value::as_str) {
        let record = store
            .get_enrichment(id.trim())
            .map_err(CommandError::failed)?;
        return Ok(json!({"item": record.map(|r| describe(store, &r))}));
    }
    // The app names the filter `status`.
    let state = a
        .get("state")
        .or_else(|| a.get("status"))
        .and_then(Value::as_str)
        .unwrap_or("suggested");
    if !burrata_store::storage::enrichment::STATES.contains(&state) {
        return Err(CommandError::invalid_argument("state is not recognised"));
    }
    let limit = usize_arg(a, "limit", 100)?.unwrap_or(50).max(1);
    let offset = usize_arg(a, "offset", 1_000_000)?.unwrap_or(0);
    let items = store
        .list_enrichments(state, limit, offset)
        .map_err(CommandError::failed)?;
    let total = store
        .count_enrichments(state)
        .map_err(CommandError::failed)?;
    Ok(json!({
        "state": state,
        "total": total,
        "backfillEnabled": youtube_enrichment_runner::backfill_enabled(store),
        "items": items.iter().map(|r| describe(store, r)).collect::<Vec<_>>(),
    }))
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let result = match name {
            "list_enrichment_suggestions" => return list(&ctx.store, &a),
            "accept_enrichment_suggestion"
            | "dismiss_enrichment_suggestion"
            | "undo_enrichment" => {
                let id = str_arg(&a, "trackId", 300)?;
                let store = ctx.store.clone();
                let tool = name.to_owned();
                let record = tokio::task::spawn_blocking(move || match tool.as_str() {
                    "accept_enrichment_suggestion" => apply::accept_revision(
                        &store,
                        &id,
                        a.get("revision").and_then(Value::as_str),
                    ),
                    "dismiss_enrichment_suggestion" => apply::dismiss(&store, &id),
                    _ => apply::undo(&store, &id),
                })
                .await
                .map_err(|e| CommandError::failed(e.to_string()))?
                .map_err(CommandError::failed)?;
                ctx.notify_library();
                describe(&ctx.store, &record)
            }
            "set_enrichment_backfill" => {
                let enabled = a
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| CommandError::invalid_argument("enabled must be a boolean"))?;
                youtube_enrichment_runner::set_backfill_enabled(&ctx.store, enabled)
                    .map_err(CommandError::failed)?;
                json!({"enabled": enabled})
            }
            "resolve_youtube_display_artist" => {
                // Display-only: everything comes from the arguments, so no
                // library data is read and guests may call it.
                let video_id = str_arg(&a, "videoId", 32)?;
                if !video_id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                {
                    return Err(CommandError::invalid_argument(
                        "videoId is not a YouTube id",
                    ));
                }
                let duration = a
                    .get("durationSeconds")
                    .and_then(Value::as_f64)
                    .filter(|d| d.is_finite() && *d > 0.0 && *d < 86_400.0);
                let target = youtube_display_resolver::Target {
                    id: format!("youtube:{video_id}"),
                    title: str_arg(&a, "title", 500)?,
                    channel: optional_str_arg(&a, "channel", 300)?.unwrap_or_default(),
                    duration_seconds: duration,
                };
                let discovery = DiscoveryService::new(
                    ctx.artists.clone(),
                    ctx.acquisition.clone(),
                    ctx.store.clone(),
                    ctx.connections.clone(),
                );
                match youtube_display_resolver::resolve_cached(&ctx.store, &discovery, &target)
                    .await
                {
                    Some(resolution) => resolution.to_api(),
                    None => json!({"resolved": false}),
                }
            }
            "enrich_youtube_track" => {
                let id = str_arg(&a, "trackId", 300)?;
                let discovery = DiscoveryService::new(
                    ctx.artists.clone(),
                    ctx.acquisition.clone(),
                    ctx.store.clone(),
                    ctx.connections.clone(),
                );
                let outcome = apply::enrich_track(&discovery, &ctx.store, &id, true)
                    .await
                    .map_err(CommandError::failed)?;
                let (kind, record) = match outcome {
                    Outcome::Applied(r) => ("applied", r),
                    Outcome::Suggested(r) => ("suggested", r),
                    Outcome::NoMatch(r) => ("noMatch", r),
                    Outcome::Kept(r) => ("kept", r),
                };
                if kind == "applied" {
                    ctx.notify_library();
                }
                let mut value = describe(&ctx.store, &record);
                value["outcome"] = json!(kind);
                value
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
