//! Batch ownership queries and download preflight share the same recording decisions (burrata-service).
use crate::{AppState, Result};
use burrata_service::ownership::{DownloadSkip, OwnershipItem, OwnershipResult};

#[tauri::command]
pub(crate) async fn local_ownership(
    state: tauri::State<'_, AppState>,
    items: Vec<OwnershipItem>,
) -> Result<Vec<OwnershipResult>> {
    burrata_service::ownership::resolve(state.store.clone(), items).await
}

#[tauri::command]
pub(crate) async fn filter_owned_for_download(
    state: tauri::State<'_, AppState>,
    items: Vec<OwnershipItem>,
) -> Result<Vec<DownloadSkip>> {
    burrata_service::ownership::filter_owned_for_download(state.store.clone(), items).await
}
