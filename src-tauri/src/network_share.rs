//! "Share on network" (item 73b): the desktop app runs the Burrata server
//! (the `burrata-daemon` crate's routers, device-token auth, pairing, guests,
//! TLS chain and web UI) inside the app, on the app's own services, so web
//! clients on the LAN/tailnet control this app's playback, queue and library.
//!
//! - state: `<profile>/network-share.json` (`enabled`, `port`, `acknowledged`),
//!   so a share left on comes back after a restart;
//! - tokens, TLS and the daemon lock live in the profile directory, exactly
//!   where a `burrata-daemon --data-dir <profile>` would keep them: the lock
//!   makes the two mutually exclusive, and paired devices carry over;
//! - `daemon.json` in the profile (when present) supplies the existing
//!   opt-ins (`remoteManage`, TLS chain settings, `tlsSans`);
//! - the toggle is also the registry tools `get_network_share`,
//!   `set_network_share` and `create_share_invite` (CLI parity).
use burrata_daemon::{
    embedded::{self, EmbeddedConfig, EmbeddedHost, InviteRequest, DEFAULT_SHARE_PORT},
    web::{Role, UiAssets},
    FileConfig,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::{Arc, OnceLock},
    time::Duration,
};
use tauri::{AppHandle, Manager};

const CONFIG_FILE: &str = "network-share.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct ShareConfig {
    pub enabled: bool,
    pub port: u16,
    /// The user has read what is exposed and confirmed it once.
    pub acknowledged: bool,
}

impl Default for ShareConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: DEFAULT_SHARE_PORT,
            acknowledged: false,
        }
    }
}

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

pub struct NetworkShare {
    app: AppHandle,
    dir: PathBuf,
    host: tokio::sync::Mutex<Option<EmbeddedHost>>,
    /// Serializes on/off transitions (start, save and rollback are one unit).
    transition: tokio::sync::Mutex<Transition>,
}

static GLOBAL: OnceLock<Arc<NetworkShare>> = OnceLock::new();

pub fn global() -> Option<Arc<NetworkShare>> {
    GLOBAL.get().cloned()
}

/// Create the manager (once) and start the share when it was left on.
pub fn install(app: &AppHandle, dir: PathBuf) -> Arc<NetworkShare> {
    let share = Arc::new(NetworkShare {
        app: app.clone(),
        dir,
        host: tokio::sync::Mutex::new(None),
        transition: Default::default(),
    });
    let _ = GLOBAL.set(share.clone());
    share
}

/// Write the share configuration atomically (unique temporary file).
pub(crate) fn write_config(dir: &std::path::Path, config: &ShareConfig) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(config).map_err(|error| error.to_string())?;
    let path = dir.join(CONFIG_FILE);
    let tmp = dir.join(format!(
        "{CONFIG_FILE}.{}.tmp",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::write(&tmp, bytes).map_err(|error| format!("cannot save {CONFIG_FILE}: {error}"))?;
    std::fs::rename(&tmp, &path).map_err(|error| {
        let _ = std::fs::remove_file(&tmp);
        format!("cannot save {CONFIG_FILE}: {error}")
    })
}

/// What the user is told when the on/off setting cannot be written.
pub(crate) fn save_failure_message(enabling: bool, error: &str) -> String {
    if enabling {
        format!("Share on network was not turned on: the setting could not be saved ({error})")
    } else {
        format!(
            "Share on network is stopped, but turning it off could not be saved ({error}); it may start again the next time the app opens. Try again"
        )
    }
}

impl NetworkShare {
    pub fn config(&self) -> ShareConfig {
        std::fs::read(self.dir.join(CONFIG_FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }
}

trait ShareRuntime {
    fn save(&self, config: &ShareConfig) -> Result<(), String>;
    async fn running(&self) -> bool;
    async fn start(&self, config: &ShareConfig) -> Result<(), String>;
    async fn stop(&self);
}

impl ShareRuntime for NetworkShare {
    fn save(&self, config: &ShareConfig) -> Result<(), String> {
        write_config(&self.dir, config)
    }

    async fn running(&self) -> bool {
        self.host.lock().await.is_some()
    }

    /// Start serving (no-op when running). Errors are for the user.
    async fn start(&self, config: &ShareConfig) -> Result<(), String> {
        let mut slot = self.host.lock().await;
        if slot.is_some() {
            return Ok(());
        }
        let automation = self
            .app
            .try_state::<crate::AppState>()
            .map(|state| state.automation.clone())
            .ok_or("The app is still starting; try again in a moment")?;
        let bus = crate::app_context::event_bus().ok_or("The event bus is not ready")?;
        let file = FileConfig::load(&self.dir)?;
        let mut options = EmbeddedConfig::new(self.dir.clone(), config.port);
        options.remote_manage = file.remote_manage;
        options.chain = file.chain();
        options.tls_sans = file.tls_sans.clone();
        let assets = TauriAssets {
            app: self.app.clone(),
        };
        if assets.get("/index.html").is_some() {
            options.ui_assets = Some(Arc::new(assets));
        } else {
            // A development build serves its UI from Vite: use a built
            // `dist` (BURRATA_WEB_UI_DIR, or one next to the executable).
            options.ui_dir = std::env::var_os("BURRATA_WEB_UI_DIR")
                .map(PathBuf::from)
                .or_else(burrata_daemon::web::default_ui_dir);
        }
        let host = embedded::start_embedded(automation.service_ctx(), bus, options).await?;
        *slot = Some(host);
        Ok(())
    }

    async fn stop(&self) {
        let host = self.host.lock().await.take();
        if let Some(host) = host {
            host.stop().await;
        }
    }
}

impl NetworkShare {
    pub async fn resume(&self) {
        let mut transition = self.transition.lock().await;
        transition.resume(self, &self.config()).await;
    }

    /// Stop for app exit (blocking).
    pub fn shutdown_for_exit(&self) {
        tauri::async_runtime::block_on(self.stop());
    }

    pub async fn status(&self) -> Value {
        let transition = self.transition.lock().await;
        self.status_locked(&transition).await
    }

    async fn status_locked(&self, transition: &Transition) -> Value {
        let config = self.config();
        let slot = self.host.lock().await;
        let mut status = match slot.as_ref() {
            Some(host) => host.status(),
            None => json!({"running": false}),
        };
        let map = status.as_object_mut().expect("status is an object");
        map.insert("enabled".into(), json!(config.enabled));
        map.insert("configuredPort".into(), json!(config.port));
        map.insert("acknowledged".into(), json!(config.acknowledged));
        map.insert("offSavePending".into(), json!(transition.off_save_pending));
        if let Some(error) = &transition.error {
            map.insert("error".into(), json!(error));
        }
        status
    }

    pub async fn set_enabled(
        &self,
        enabled: bool,
        port: Option<u16>,
        acknowledged: bool,
    ) -> Result<Value, String> {
        let mut transition = self.transition.lock().await;
        transition
            .apply(self, self.config(), enabled, port, acknowledged)
            .await?;
        Ok(self.status_locked(&transition).await)
    }

    pub async fn revoke_device(&self, id: &str, dry_run: bool) -> Result<Value, String> {
        let slot = self.host.lock().await;
        let host = slot
            .as_ref()
            .ok_or("Share on network is off. Turn it on first")?;
        host.control().revoke_device(id, dry_run)
    }

    pub async fn invite(
        &self,
        role: &str,
        ttl_seconds: Option<u64>,
        network_wide: Option<bool>,
    ) -> Result<Value, String> {
        let role = match role {
            "owner" => Role::Owner,
            "guest" => Role::Guest,
            _ => return Err("role must be owner or guest".into()),
        };
        if network_wide == Some(true) && role != Role::Guest {
            return Err("networkWide applies to guest invitations only".into());
        }
        let slot = self.host.lock().await;
        let host = slot
            .as_ref()
            .ok_or("Share on network is off. Turn it on first")?;
        host.invite(InviteRequest {
            role,
            ttl: ttl_seconds.map(Duration::from_secs),
            network_wide,
        })
    }
}

#[derive(Default)]
struct Transition {
    error: Option<String>,
    off_save_pending: bool,
    explicit: bool,
}

impl Transition {
    async fn resume(&mut self, runtime: &impl ShareRuntime, config: &ShareConfig) {
        // A delayed startup task must never undo an explicit Stop, even if
        // the old enabled file survived a failed rename.
        if !self.explicit && config.enabled {
            if let Err(error) = runtime.start(config).await {
                self.error = Some(error);
            }
        }
    }

    async fn apply(
        &mut self,
        runtime: &impl ShareRuntime,
        mut config: ShareConfig,
        enabled: bool,
        port: Option<u16>,
        acknowledged: bool,
    ) -> Result<(), String> {
        if let Some(port) = port {
            if port < 1024 {
                return Err("Choose a port from 1024 to 65535".into());
            }
            if port != config.port && runtime.running().await {
                // A running server keeps its port until it is restarted.
                runtime.stop().await;
            }
            config.port = port;
        }
        if enabled {
            if !config.acknowledged && !acknowledged {
                return Err("Turning on Share on network needs your confirmation first: it lets devices on your network and tailnet that you pair control this app and read your library".into());
            }
            self.explicit = true;
            config.acknowledged = true;
            self.error = None;
            let was_running = runtime.running().await;
            // Start first: a failure (port in use, a burrata-daemon owns the
            // data directory) leaves the share off and the setting unchanged.
            if let Err(error) = runtime.start(&config).await {
                self.error = Some(error.clone());
                config.enabled = false;
                let _ = runtime.save(&config);
                return Err(error);
            }
            config.enabled = true;
            if let Err(error) = runtime.save(&config) {
                // Never leave a listener running that the setting does not
                // record: roll back a host this call started.
                if !was_running {
                    runtime.stop().await;
                }
                let message = save_failure_message(true, &error);
                self.error = Some(message.clone());
                return Err(message);
            }
        } else {
            self.explicit = true;
            runtime.stop().await;
            self.error = None;
            config.enabled = false;
            if let Err(error) = runtime.save(&config) {
                self.off_save_pending = true;
                // Stopped now, but startup would reopen it: say so.
                let message = save_failure_message(false, &error);
                self.error = Some(message.clone());
                return Err(message);
            }
        }
        self.off_save_pending = false;
        Ok(())
    }
}

impl NetworkShare {
    /// A party tool run on the embedded server's own service (local callers:
    /// the UI, MCP and the CLI; party guests reach it over HTTP instead).
    pub async fn party(
        &self,
        name: &str,
        arguments: Value,
    ) -> Result<Value, burrata_service::CommandError> {
        let slot = self.host.lock().await;
        let host = slot.as_ref().ok_or_else(|| {
            burrata_service::CommandError::new(
                burrata_service::ErrorCode::Unsupported,
                "Share on network is off. Turn it on first",
            )
        })?;
        host.service
            .party
            .tool(&host.service.ctx, name, &arguments)
            .await
    }
}

pub(crate) async fn party_tool(
    name: &str,
    arguments: Value,
) -> Result<Value, crate::automation::ToolError> {
    let share = global()
        .ok_or_else(|| crate::automation::ToolError::failed("Share on network is not ready"))?;
    share
        .party(name, arguments)
        .await
        .map_err(crate::automation::ToolError::from)
}

/// The registry tools (`get_network_share`, `set_network_share`,
/// `create_share_invite`) as the desktop handler runs them.
pub(crate) async fn tool(
    name: &str,
    arguments: Value,
) -> Result<Value, crate::automation::ToolError> {
    use crate::automation::ToolError;
    let share = global().ok_or_else(|| ToolError::failed("Share on network is not ready"))?;
    let object = arguments.as_object().cloned().unwrap_or_default();
    match name {
        "get_network_share" => Ok(share.status().await),
        "set_network_share" => {
            let enabled = object
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or_else(|| ToolError::bad("enabled must be a boolean"))?;
            let port = match object.get("port") {
                None | Some(Value::Null) => None,
                Some(value) => Some(
                    value
                        .as_u64()
                        .and_then(|p| u16::try_from(p).ok())
                        .ok_or_else(|| ToolError::bad("port must be 1024 to 65535"))?,
                ),
            };
            let acknowledged = object
                .get("acknowledged")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            share
                .set_enabled(enabled, port, acknowledged)
                .await
                .map_err(ToolError::failed)
        }
        "revoke_paired_device" => {
            let id = object
                .get("deviceId")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty() && id.len() <= 64)
                .ok_or_else(|| ToolError::bad("deviceId is required"))?;
            let dry_run = object
                .get("dryRun")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            share
                .revoke_device(id, dry_run)
                .await
                .map_err(ToolError::failed)
        }
        _ => {
            let request = embedded::parse_invite_request(&arguments)
                .map_err(crate::automation::ToolError::from)?;
            share
                .invite(
                    request.role.as_str(),
                    request.ttl.map(|ttl| ttl.as_secs()),
                    request.network_wide,
                )
                .await
                .map_err(ToolError::failed)
        }
    }
}

#[tauri::command]
pub async fn get_network_share(
    share: tauri::State<'_, Arc<NetworkShare>>,
) -> Result<Value, String> {
    Ok(share.status().await)
}

#[tauri::command]
pub async fn set_network_share(
    share: tauri::State<'_, Arc<NetworkShare>>,
    enabled: bool,
    port: Option<u16>,
    acknowledged: Option<bool>,
) -> Result<Value, String> {
    share
        .set_enabled(enabled, port, acknowledged.unwrap_or(false))
        .await
}

#[tauri::command]
pub async fn create_share_invite(
    share: tauri::State<'_, Arc<NetworkShare>>,
    role: String,
    ttl_seconds: Option<u64>,
    network_wide: Option<bool>,
) -> Result<Value, String> {
    share.invite(&role, ttl_seconds, network_wide).await
}

#[tauri::command]
pub async fn party_start(
    share: tauri::State<'_, Arc<NetworkShare>>,
    arguments: Option<Value>,
) -> Result<Value, String> {
    share
        .party("party_start", arguments.unwrap_or(Value::Null))
        .await
        .map_err(|error| error.message)
}

#[tauri::command]
pub async fn party_end(
    share: tauri::State<'_, Arc<NetworkShare>>,
    arguments: Option<Value>,
) -> Result<Value, String> {
    share
        .party("party_end", arguments.unwrap_or(Value::Null))
        .await
        .map_err(|error| error.message)
}

#[tauri::command]
pub async fn get_party(
    share: tauri::State<'_, Arc<NetworkShare>>,
    arguments: Option<Value>,
) -> Result<Value, String> {
    share
        .party("get_party", arguments.unwrap_or(Value::Null))
        .await
        .map_err(|error| error.message)
}

#[tauri::command]
pub async fn set_party_settings(
    share: tauri::State<'_, Arc<NetworkShare>>,
    arguments: Option<Value>,
) -> Result<Value, String> {
    share
        .party("set_party_settings", arguments.unwrap_or(Value::Null))
        .await
        .map_err(|error| error.message)
}

#[tauri::command]
pub async fn party_block_guest(
    share: tauri::State<'_, Arc<NetworkShare>>,
    arguments: Option<Value>,
) -> Result<Value, String> {
    share
        .party("party_block_guest", arguments.unwrap_or(Value::Null))
        .await
        .map_err(|error| error.message)
}

#[tauri::command]
pub async fn party_remove_queue_item(
    share: tauri::State<'_, Arc<NetworkShare>>,
    arguments: Option<Value>,
) -> Result<Value, String> {
    share
        .party("party_remove_queue_item", arguments.unwrap_or(Value::Null))
        .await
        .map_err(|error| error.message)
}

#[cfg(test)]
mod persistence_tests {
    use super::*;

    #[test]
    fn a_config_that_cannot_be_written_is_an_error_with_an_honest_message() {
        let dir = tempfile::tempdir().unwrap();
        // The target is a directory, so the rename fails.
        std::fs::create_dir(dir.path().join(CONFIG_FILE)).unwrap();
        let error = write_config(dir.path(), &ShareConfig::default()).unwrap_err();
        assert!(error.contains("cannot save"), "{error}");
        // No temporary files are left behind.
        let leftovers = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .count();
        assert_eq!(leftovers, 0);
        assert!(save_failure_message(true, &error).contains("was not turned on"));
        let off = save_failure_message(false, &error);
        assert!(
            off.contains("stopped") && off.contains("start again"),
            "{off}"
        );
    }

    #[tokio::test]
    async fn save_failure_rolls_back_enable_and_stop_can_be_retried_without_restarting() {
        use std::cell::{Cell, RefCell};
        #[derive(Default)]
        struct Fake {
            disk: RefCell<ShareConfig>,
            starts: Cell<usize>,
            running: Cell<bool>,
            fail: Cell<bool>,
        }
        impl ShareRuntime for Fake {
            fn save(&self, config: &ShareConfig) -> Result<(), String> {
                if self.fail.get() {
                    return Err("rename failed".into());
                }
                self.disk.replace(config.clone());
                Ok(())
            }
            async fn running(&self) -> bool {
                self.running.get()
            }
            async fn start(&self, _: &ShareConfig) -> Result<(), String> {
                self.starts.set(self.starts.get() + 1);
                self.running.set(true);
                Ok(())
            }
            async fn stop(&self) {
                self.running.set(false);
            }
        }
        let runtime = Fake::default();
        let read = || runtime.disk.borrow().clone();
        let mut state = Transition::default();
        runtime.fail.set(true);
        assert!(state
            .apply(&runtime, read(), true, None, true)
            .await
            .is_err());
        assert!(!runtime.running.get() && !read().enabled);
        runtime.fail.set(false);
        state
            .apply(&runtime, read(), true, None, true)
            .await
            .unwrap();
        assert!(runtime.running.get() && read().enabled);
        runtime.fail.set(true);
        assert!(state
            .apply(&runtime, read(), false, None, false)
            .await
            .is_err());
        assert!(!runtime.running.get() && read().enabled && state.off_save_pending);
        state.resume(&runtime, &read()).await;
        runtime.fail.set(false);
        state
            .apply(&runtime, read(), false, None, false)
            .await
            .unwrap();
        assert!(!read().enabled && !state.off_save_pending && state.error.is_none());
        Transition::default().resume(&runtime, &read()).await;
        assert_eq!(runtime.starts.get(), 2);
    }
}
