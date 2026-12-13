//! Library maintenance tools: Soulseek metadata repair and MP3 export.
use crate::{
    args::str_arg,
    download_ops,
    support::{dry_run_requested, planned_change},
    tracks::strip_file_fields,
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &[
    "prepare_download_match_identity",
    "repair_soulseek_metadata",
    "export_mp3",
    "redownload_legacy_chapters",
];

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        match name {
            "prepare_download_match_identity" => {
                let track = crate::tracks::track_arg(&ctx.store, &a)?;
                let eligible =
                    burrata_providers::artist_alias_lookup::download_identity_eligible(&track)
                        && burrata_providers::artist_alias_lookup::enabled();
                let request_id = crate::args::optional_str_arg(&a, "requestId", 64)?;
                let (guard, cancel) = match (&ctx.provider_reads, request_id) {
                    (Some(reads), Some(id)) => {
                        let guard = reads.begin(id).map_err(CommandError::failed)?;
                        let cancel = guard.cancellation();
                        (Some(guard), cancel)
                    }
                    _ => (None, tokio::sync::watch::channel(false).1),
                };
                let outcome = download_ops::prepare_identity(ctx, &track, cancel).await;
                drop(guard);
                outcome.map_err(CommandError::failed)?;
                Ok(json!({"trackId": track.id, "aliasLookup": eligible}))
            }
            "redownload_legacy_chapters" => {
                let collection_id = str_arg(&a, "collectionId", 300)?;
                let _guard = ctx.mutations.lock().await;
                let receipt = crate::legacy_chapters::redownload_legacy_chapters(
                    ctx.store.clone(),
                    &ctx.acquisition,
                    collection_id,
                )
                .await
                .map_err(CommandError::failed)?;
                serde_json::to_value(receipt).map_err(|e| CommandError::failed(e.to_string()))
            }
            "repair_soulseek_metadata" => {
                let store = ctx.store.clone();
                if dry_run_requested(&a)? {
                    let pending =
                        tokio::task::spawn_blocking(move || store.soulseek_repair_preview())
                            .await
                            .map_err(|e| CommandError::failed(e.to_string()))?
                            .map_err(CommandError::failed)?;
                    return Ok(planned_change(
                        "repair_soulseek_metadata",
                        json!({"rowsInNextBatch": pending, "finished": pending == 0}),
                    ));
                }
                let report = tokio::task::spawn_blocking(move || {
                    store.repair_soulseek_missing_metadata_job()
                })
                .await
                .map_err(|e| CommandError::failed(e.to_string()))?
                .map_err(CommandError::failed)?;
                if report.repaired_count > 0 {
                    let _ = ctx.emit_event("asset-facts-updated", "");
                    let _ = ctx.emit_event("sort-availability-updated", json!(null));
                    ctx.notify_library();
                }
                serde_json::to_value(report).map_err(|e| CommandError::failed(e.to_string()))
            }
            "export_mp3" => {
                let id = str_arg(&a, "assetId", 300)?;
                let asset = ctx
                    .store
                    .get_asset_by_id(&id)
                    .map_err(CommandError::failed)?
                    .ok_or_else(|| CommandError::new(ErrorCode::NotFound, "Asset not found"))?;
                let settings = ctx.store.settings().map_err(CommandError::failed)?;
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        "export_mp3",
                        json!({
                            "assetId": asset.id,
                            "title": asset.track.title,
                            "artist": asset.track.artist,
                            "output": "MP3 320 kbps copy next to the original",
                        }),
                    ));
                }
                let _writer = ctx
                    .store
                    .try_library_write()
                    .map_err(CommandError::failed)?;
                let exported = burrata_providers::media::export_mp3(&asset, &settings)
                    .await
                    .map_err(CommandError::failed)?;
                ctx.store
                    .save_asset(&exported)
                    .map_err(CommandError::failed)?;
                burrata_providers::media::acknowledge_publication(&settings, &exported.id)
                    .map_err(CommandError::failed)?;
                ctx.notify_library();
                let mut value = serde_json::to_value(&exported)
                    .map_err(|e| CommandError::failed(e.to_string()))?;
                if !ctx.caller.shows_host_paths() {
                    strip_file_fields(&mut value);
                    // The processing note names the source file's path.
                    if let Some(note) = value["processing"].as_str() {
                        let note = note
                            .split_once("; source preserved at ")
                            .map_or(note.to_owned(), |(head, _)| {
                                format!("{head}; source preserved")
                            });
                        value["processing"] = json!(note);
                    }
                }
                Ok(value)
            }
            _ => Err(CommandError::new(
                ErrorCode::UnknownTool,
                format!("Unknown tool: {name}"),
            )),
        }
    })
}
