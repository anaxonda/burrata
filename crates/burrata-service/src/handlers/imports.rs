//! Collection import tools (preview, apply, retry, enrich).
use crate::{
    args::{optional_str_arg, str_arg},
    BoxFuture, CollectionImportHost, CommandError, ErrorCode, ServiceCtx,
};
use serde_json::{json, Value};
use std::sync::Arc;

pub(super) const NAMES: &[&str] = &[
    "preview_collection_import",
    "preview_browser_snapshot",
    "apply_collection_import",
    "retry_import_failures",
    "enrich_import_track",
];

fn host(ctx: &ServiceCtx) -> Result<Arc<dyn CollectionImportHost>, CommandError> {
    ctx.collection_imports.clone().ok_or_else(|| {
        CommandError::new(
            ErrorCode::Unsupported,
            "Collection imports are unavailable on this host",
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
            "preview_collection_import" => {
                let url = str_arg(&a, "url", 4096)?;
                let album_urls = match a.get("albumUrls") {
                    Some(values) => Some(
                        serde_json::from_value::<Vec<String>>(values.clone()).map_err(|_| {
                            CommandError::invalid_argument(
                                "albumUrls must be public album-page URLs captured from Discover",
                            )
                        })?,
                    ),
                    None => None,
                };
                host(ctx)?
                    .preview_url(&ctx.store, &ctx.connections, &url, album_urls)
                    .await
                    .map_err(CommandError::failed)?
            }
            "preview_browser_snapshot" => {
                let raw = a
                    .get("snapshot")
                    .ok_or_else(|| CommandError::invalid_argument("snapshot is required"))?;
                if raw.to_string().len() > 1024 * 1024 {
                    return Err(CommandError::invalid_argument("Snapshot exceeds 1 MB"));
                }
                host(ctx)?.preview_snapshot(&ctx.store, raw.clone())?
            }
            "apply_collection_import" => {
                let id = str_arg(&a, "previewId", 36)?;
                let result = host(ctx)?
                    .apply_with_destination(
                        &ctx.store,
                        &id,
                        optional_str_arg(&a, "destinationCollectionId", 300)?.as_deref(),
                        optional_str_arg(&a, "duplicatePolicy", 32)?.as_deref(),
                        optional_str_arg(&a, "folderPath", 1000)?.as_deref(),
                        optional_str_arg(&a, "sectionName", 300)?.as_deref(),
                    )
                    .map_err(CommandError::failed)?;
                let _ = ctx.emit_event("browser-imported", &result);
                result
            }
            "retry_import_failures" => {
                let id = str_arg(&a, "importId", 36)?;
                host(ctx)?
                    .retry(&ctx.store, &id)
                    .await
                    .map_err(CommandError::failed)?
            }
            "enrich_import_track" => {
                let id = str_arg(&a, "trackId", 256)?;
                let result = host(ctx)?
                    .enrich(&ctx.store, &id)
                    .await
                    .map_err(CommandError::failed)?;
                let _ = ctx.emit_event("automation-library-changed", json!({"trackId":id}));
                result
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
