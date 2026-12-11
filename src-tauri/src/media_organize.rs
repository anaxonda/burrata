//! App-only organize commands. The move logic lives in
//! `burrata_providers::media::organize`; this module supplies the desktop's
//! playback probe and webview asset scope.
use burrata_core::download_organize::DownloadMoveRequest;
pub(crate) use burrata_providers::media::organize::{
    recover_current as recover_with, OrganizeHost, OrganizeJobs, OrganizePreview, OrganizeProgress,
    PlayingProbe,
};
use std::sync::Arc;
use uuid::Uuid;

use burrata_providers::media::organize::snapshot_plays_asset as playing_asset;

fn probe(automation: Arc<crate::automation::AutomationService>) -> PlayingProbe {
    Arc::new(move |asset| playing_asset(&automation.playback_tracking_snapshot(), asset))
}

#[tauri::command]
pub(crate) async fn preview_organize_downloads(
    state: tauri::State<'_, crate::AppState>,
    app: tauri::AppHandle,
) -> Result<OrganizePreview, String> {
    OrganizeJobs::preview(&host(&state, app)).await
}

fn host(state: &crate::AppState, app: tauri::AppHandle) -> OrganizeHost {
    let ctx = Arc::new(crate::app_context::TauriAppContext::new(app));
    let events = crate::app_context::AppContext::events(ctx.as_ref());
    OrganizeHost {
        store: state.store.clone(),
        events,
        is_playing: probe(state.automation.clone()),
        allow_asset_file: Arc::new(move |path| {
            let _ = crate::app_context::AppContext::allow_asset_file(ctx.as_ref(), path);
        }),
    }
}

#[tauri::command]
pub(crate) async fn start_organize_downloads(
    state: tauri::State<'_, crate::AppState>,
    app: tauri::AppHandle,
    selection: Option<Vec<DownloadMoveRequest>>,
    undo: bool,
) -> Result<OrganizeProgress, String> {
    state
        .organize_download_jobs
        .start(host(&state, app), selection, undo)
}

#[tauri::command]
pub(crate) fn get_organize_downloads(
    state: tauri::State<'_, crate::AppState>,
) -> Result<Option<OrganizeProgress>, String> {
    state.organize_download_jobs.status()
}

#[tauri::command]
pub(crate) fn cancel_organize_downloads(
    state: tauri::State<'_, crate::AppState>,
    id: Uuid,
) -> Result<(), String> {
    state.organize_download_jobs.cancel(id)
}

pub(crate) fn recover_current(
    store: &crate::storage::Store,
    automation: &crate::automation::AutomationService,
) -> Result<Vec<String>, String> {
    recover_with(store, &|asset| {
        playing_asset(&automation.playback_tracking_snapshot(), asset)
    })
}
