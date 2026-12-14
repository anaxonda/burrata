//! App-only organize commands. The move logic lives in
//! `burrata_providers::media::organize`; this module supplies the desktop's
//! playback probe and webview asset scope.
pub(crate) use burrata_providers::media::organize::{
    recover_current as recover_with, OrganizeJobs,
};

use burrata_providers::media::organize::snapshot_plays_asset as playing_asset;

async fn organize_tool(
    state: &tauri::State<'_, crate::AppState>,
    tool: &str,
    args: serde_json::Value,
) -> Result<serde_json::Value, String> {
    burrata_service::handlers::call(&state.automation.service_ctx_local(), tool, args)
        .await
        .map_err(|error| error.message)
}

#[tauri::command]
pub(crate) async fn preview_organize_downloads(
    state: tauri::State<'_, crate::AppState>,
) -> Result<serde_json::Value, String> {
    burrata_service::handlers::call(
        &state.automation.service_ctx_local(),
        "preview_organize_downloads",
        serde_json::json!({}),
    )
    .await
    .map_err(|error| error.message)
}

/// Starts a reviewed preview (or the undo of the last run). The moved files live
/// outside the webview's asset scope, so the app grants it for each planned
/// destination once the shared tool accepted the run.
#[tauri::command]
pub(crate) async fn start_organize_downloads(
    state: tauri::State<'_, crate::AppState>,
    app: tauri::AppHandle,
    preview_id: Option<String>,
    asset_ids: Option<Vec<String>>,
    undo: bool,
) -> Result<serde_json::Value, String> {
    let planned: Vec<std::path::PathBuf> = match (&preview_id, undo) {
        (Some(id), false) => state
            .automation
            .service_ctx()
            .downloads
            .organize_previews
            .lock()
            .map(|previews| {
                previews
                    .iter()
                    .find(|(known, _)| known == id)
                    .map(|(_, moves)| {
                        moves
                            .iter()
                            .filter(|m| {
                                asset_ids
                                    .as_ref()
                                    .is_none_or(|wanted| wanted.contains(&m.asset_id))
                            })
                            .map(|m| std::path::PathBuf::from(&m.destination_path))
                            .collect()
                    })
                    .unwrap_or_default()
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    let progress = organize_tool(
        &state,
        "start_organize_downloads",
        serde_json::json!({"previewId": preview_id, "assetIds": asset_ids, "undo": undo}),
    )
    .await?;
    let ctx = crate::app_context::TauriAppContext::new(app);
    for path in planned {
        let _ = crate::app_context::AppContext::allow_asset_file(&ctx, &path);
    }
    Ok(progress)
}

#[tauri::command]
pub(crate) async fn get_organize_downloads(
    state: tauri::State<'_, crate::AppState>,
) -> Result<serde_json::Value, String> {
    burrata_service::handlers::call(
        &state.automation.service_ctx_local(),
        "get_organize_downloads",
        serde_json::json!({}),
    )
    .await
    .map_err(|error| error.message)
}

#[tauri::command]
pub(crate) async fn cancel_organize_downloads(
    state: tauri::State<'_, crate::AppState>,
    id: String,
) -> Result<(), String> {
    burrata_service::handlers::call(
        &state.automation.service_ctx_local(),
        "cancel_organize_downloads",
        serde_json::json!({"id": id}),
    )
    .await
    .map_err(|error| error.message)?;
    Ok(())
}

pub(crate) fn recover_current(
    store: &crate::storage::Store,
    automation: &crate::automation::AutomationService,
) -> Result<Vec<String>, String> {
    recover_with(store, &|asset| {
        playing_asset(&automation.playback_tracking_snapshot(), asset)
    })
}
