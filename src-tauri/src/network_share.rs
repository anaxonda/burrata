//! The desktop app's side of "Share on network": what it lends to
//! [`burrata_daemon::app_share`], and its commands.
use burrata_daemon::{
    app_share::{AppShare, ShareHost},
    events::EventBus,
    web::UiAssets,
};
use burrata_service::ServiceCtx;
use serde_json::Value;
use std::{
    path::PathBuf,
    sync::{Arc, OnceLock},
};
use tauri::{AppHandle, Manager};

pub type NetworkShare = AppShare;

/// The web UI the app embeds, served to browsers.
struct TauriAssets {
    app: AppHandle,
}

impl UiAssets for TauriAssets {
    fn get(&self, path: &str) -> Option<Vec<u8>> {
        let key = path.trim_start_matches('/');
        self.app
            .asset_resolver()
            .get(key.to_owned())
            .map(|asset| asset.bytes.to_vec())
    }
}

struct AppLender(AppHandle);

impl ShareHost for AppLender {
    fn services(&self) -> Result<(ServiceCtx, Arc<EventBus>), String> {
        let automation = self
            .0
            .try_state::<crate::AppState>()
            .map(|state| state.automation.clone())
            .ok_or("The app is still starting; try again in a moment")?;
        let bus = crate::app_context::event_bus().ok_or("The event bus is not ready")?;
        Ok((automation.service_ctx(), bus))
    }

    fn web_ui(&self) -> Option<Arc<dyn UiAssets>> {
        let assets = TauriAssets {
            app: self.0.clone(),
        };
        assets
            .get("/index.html")
            .is_some()
            .then(|| Arc::new(assets) as Arc<dyn UiAssets>)
    }
}

static GLOBAL: OnceLock<Arc<NetworkShare>> = OnceLock::new();

pub fn global() -> Option<Arc<NetworkShare>> {
    GLOBAL.get().cloned()
}

/// Create the manager (once) and start the share when it was left on.
pub fn install(app: &AppHandle, dir: PathBuf) -> Arc<NetworkShare> {
    let share = AppShare::new(dir, Box::new(AppLender(app.clone())));
    let _ = GLOBAL.set(share.clone());
    share
}

/// Stop for app exit (blocking).
pub(crate) fn shutdown_for_exit(share: &NetworkShare) {
    tauri::async_runtime::block_on(share.shutdown());
}

/// A sharing or party tool as the desktop runs it (the share server is app-owned state).
pub(crate) async fn tool(
    name: &str,
    arguments: Value,
) -> Result<Value, burrata_service::page_requests::ToolError> {
    let share = global().ok_or_else(|| {
        burrata_service::page_requests::ToolError::failed("Share on network is not ready")
    })?;
    share
        .call(name, arguments)
        .await
        .map_err(burrata_service::page_requests::ToolError::from)
}

#[tauri::command]
pub async fn get_network_share() -> Result<Value, String> {
    app_side_tool("get_network_share", serde_json::json!({})).await
}

/// The registry tool as the desktop runs it (the share server is app-owned state).
async fn app_side_tool(name: &str, arguments: Value) -> Result<Value, String> {
    tool(name, arguments)
        .await
        .map_err(|error| burrata_service::CommandError::from(error).message)
}

#[tauri::command]
pub async fn set_network_share(
    share: tauri::State<'_, Arc<NetworkShare>>,
    enabled: bool,
    port: Option<u16>,
    acknowledged: Option<bool>,
    plain_http: Option<bool>,
) -> Result<Value, String> {
    share
        .set_enabled(enabled, port, acknowledged.unwrap_or(false), plain_http)
        .await
}

#[tauri::command]
pub async fn create_share_invite(
    role: String,
    ttl_seconds: Option<u64>,
    network_wide: Option<bool>,
) -> Result<Value, String> {
    app_side_tool(
        "create_share_invite",
        serde_json::json!({"role": role, "ttlSeconds": ttl_seconds, "networkWide": network_wide}),
    )
    .await
}

#[tauri::command]
pub async fn party_start(
    share: tauri::State<'_, Arc<NetworkShare>>,
    arguments: Option<Value>,
) -> Result<Value, String> {
    share
        .call("party_start", arguments.unwrap_or(Value::Null))
        .await
        .map_err(|error| error.message)
}

#[tauri::command]
pub async fn party_end(
    share: tauri::State<'_, Arc<NetworkShare>>,
    arguments: Option<Value>,
) -> Result<Value, String> {
    share
        .call("party_end", arguments.unwrap_or(Value::Null))
        .await
        .map_err(|error| error.message)
}

#[tauri::command]
pub async fn get_party(
    share: tauri::State<'_, Arc<NetworkShare>>,
    arguments: Option<Value>,
) -> Result<Value, String> {
    share
        .call("get_party", arguments.unwrap_or(Value::Null))
        .await
        .map_err(|error| error.message)
}

#[tauri::command]
pub async fn set_party_settings(
    share: tauri::State<'_, Arc<NetworkShare>>,
    arguments: Option<Value>,
) -> Result<Value, String> {
    share
        .call("set_party_settings", arguments.unwrap_or(Value::Null))
        .await
        .map_err(|error| error.message)
}

#[tauri::command]
pub async fn party_block_guest(
    share: tauri::State<'_, Arc<NetworkShare>>,
    arguments: Option<Value>,
) -> Result<Value, String> {
    share
        .call("party_block_guest", arguments.unwrap_or(Value::Null))
        .await
        .map_err(|error| error.message)
}

#[tauri::command]
pub async fn party_remove_queue_item(
    share: tauri::State<'_, Arc<NetworkShare>>,
    arguments: Option<Value>,
) -> Result<Value, String> {
    share
        .call("party_remove_queue_item", arguments.unwrap_or(Value::Null))
        .await
        .map_err(|error| error.message)
}
