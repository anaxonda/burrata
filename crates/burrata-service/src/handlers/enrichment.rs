//! Playlist enrichment status and toggle.
use crate::{BoxFuture, CommandError, ErrorCode, PlaylistEnrichmentHost, ServiceCtx};
use serde_json::Value;
use std::sync::Arc;

pub(super) const NAMES: &[&str] = &[
    "get_playlist_enrichment_status",
    "set_playlist_enrichment_enabled",
];

fn host(ctx: &ServiceCtx) -> Result<Arc<dyn PlaylistEnrichmentHost>, CommandError> {
    ctx.playlist_enrichment.clone().ok_or_else(|| {
        CommandError::new(
            ErrorCode::Unsupported,
            "Playlist enrichment is unavailable on this host",
        )
    })
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let result = match name {
            "get_playlist_enrichment_status" => {
                let host = host(ctx)?;
                let store = ctx.store.clone();
                tokio::task::spawn_blocking(move || host.status(&store))
                    .await
                    .map_err(|e| CommandError::failed(e.to_string()))?
            }
            "set_playlist_enrichment_enabled" => {
                let enabled = a
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| CommandError::invalid_argument("enabled must be a boolean"))?;
                let host = host(ctx)?;
                let store = ctx.store.clone();
                tokio::task::spawn_blocking(move || host.set_enabled(&store, enabled))
                    .await
                    .map_err(|e| CommandError::failed(e.to_string()))?
                    .map_err(CommandError::failed)?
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
