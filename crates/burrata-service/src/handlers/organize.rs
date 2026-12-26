//! Re-organise finished downloads into the library layout (and undo it).
//! A preview lists the moves; applying one needs the preview's id, so the
//! caller never names host paths. Results show paths relative to the music
//! folder only.
use crate::{
    args::{require_no_arguments, str_arg, string_array},
    support::{dry_run_requested, planned_change},
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_core::download_organize::DownloadMoveRequest;
use burrata_providers::media::organize::{
    recover_current, snapshot_plays_asset, OrganizeHost, OrganizeJobs, OrganizePreview,
    PlayingProbe,
};
use serde_json::{json, Value};
use std::{path::Path, sync::Arc};

pub(super) const NAMES: &[&str] = &[
    "preview_organize_downloads",
    "start_organize_downloads",
    "get_organize_downloads",
    "cancel_organize_downloads",
];

const KEPT_PREVIEWS: usize = 5;

fn host(ctx: &ServiceCtx) -> OrganizeHost {
    let playback = ctx.playback.clone();
    let is_playing: PlayingProbe = Arc::new(move |asset| {
        playback
            .as_ref()
            .is_some_and(|playback| snapshot_plays_asset(&playback.snapshot_page(0, 1), asset))
    });
    OrganizeHost {
        store: ctx.store.clone(),
        events: ctx.events.clone(),
        is_playing,
        // No webview to grant file access to.
        allow_asset_file: Arc::new(|_: &Path| {}),
    }
}

/// Finish or undo the organize move a crash interrupted. Problems left for review come back as text.
pub fn recover_interrupted(ctx: &ServiceCtx) -> Result<Vec<String>, String> {
    let host = host(ctx);
    recover_current(&host.store, &*host.is_playing)
}

fn relative(root: &Path, path: &str) -> String {
    Path::new(path)
        .strip_prefix(root)
        .map(|p| p.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/"))
        .unwrap_or_else(|_| {
            Path::new(path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        })
}

fn rows_json(root: &Path, rows: &Value) -> Vec<Value> {
    rows.as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| {
                    json!({
                        "assetId": row["assetId"],
                        "status": row["status"],
                        "from": row["sourcePath"].as_str().map(|p| relative(root, p)),
                        "to": row["destinationPath"].as_str().map(|p| relative(root, p)),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn requests(rows: &Value) -> Vec<DownloadMoveRequest> {
    rows.as_array()
        .map(|rows| {
            rows.iter()
                .filter(|row| matches!(row["status"].as_str(), Some("ready" | "downloadActive")))
                .filter_map(|row| {
                    Some(DownloadMoveRequest {
                        asset_id: row["assetId"].as_str()?.to_owned(),
                        source_path: row["sourcePath"].as_str()?.to_owned(),
                        destination_path: row["destinationPath"].as_str()?.to_owned(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        match name {
            "preview_organize_downloads" => {
                require_no_arguments(&a, name)?;
                let preview: OrganizePreview = OrganizeJobs::preview(&host(ctx))
                    .await
                    .map_err(CommandError::failed)?;
                let value = serde_json::to_value(&preview)
                    .map_err(|e| CommandError::failed(e.to_string()))?;
                let id = uuid::Uuid::new_v4().to_string();
                let movable = requests(&value["rows"]);
                {
                    let mut previews = ctx
                        .downloads
                        .organize_previews
                        .lock()
                        .map_err(|_| CommandError::failed("Previews are unavailable"))?;
                    previews.push((id.clone(), movable.clone()));
                    while previews.len() > KEPT_PREVIEWS {
                        previews.remove(0);
                    }
                }
                Ok(json!({
                    "previewId": id,
                    "movable": movable.len(),
                    "rows": rows_json(&preview.root, &value["rows"]),
                    "undoRows": rows_json(&preview.root, &value["undoRows"]),
                }))
            }
            "start_organize_downloads" => {
                let undo = a.get("undo").and_then(Value::as_bool).unwrap_or(false);
                let selection = if undo {
                    None
                } else {
                    let preview_id = str_arg(&a, "previewId", 64).map_err(|_| {
                        CommandError::invalid_argument(
                            "previewId is required: preview the moves first",
                        )
                    })?;
                    let stored = ctx
                        .downloads
                        .organize_previews
                        .lock()
                        .map_err(|_| CommandError::failed("Previews are unavailable"))?
                        .iter()
                        .find(|(id, _)| *id == preview_id)
                        .map(|(_, moves)| moves.clone())
                        .ok_or_else(|| {
                            CommandError::new(
                                ErrorCode::NotFound,
                                "Preview was not found; preview the moves again",
                            )
                        })?;
                    let wanted = a
                        .get("assetIds")
                        .map(|_| string_array(&a, "assetIds", 5000))
                        .transpose()?;
                    Some(
                        stored
                            .into_iter()
                            .filter(|m| wanted.as_ref().is_none_or(|ids| ids.contains(&m.asset_id)))
                            .collect::<Vec<_>>(),
                    )
                };
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        name,
                        json!({"undo": undo, "moves": selection.as_ref().map(Vec::len)}),
                    ));
                }
                let progress = ctx
                    .downloads
                    .organize
                    .start(host(ctx), selection, undo)
                    .map_err(|e| CommandError::new(ErrorCode::Busy, e))?;
                serde_json::to_value(progress).map_err(|e| CommandError::failed(e.to_string()))
            }
            "get_organize_downloads" => {
                require_no_arguments(&a, name)?;
                let status = ctx
                    .downloads
                    .organize
                    .status()
                    .map_err(CommandError::failed)?;
                Ok(json!({"progress": status}))
            }
            "cancel_organize_downloads" => {
                let id = uuid::Uuid::parse_str(&str_arg(&a, "id", 36)?)
                    .map_err(|_| CommandError::invalid_argument("id must be a UUID"))?;
                ctx.downloads
                    .organize
                    .cancel(id)
                    .map_err(CommandError::failed)?;
                Ok(json!({"cancelled": true}))
            }
            _ => Err(CommandError::new(
                ErrorCode::UnknownTool,
                format!("Unknown tool: {name}"),
            )),
        }
    })
}
