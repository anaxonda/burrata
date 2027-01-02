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
    plain_http::DEFAULT_PLAIN_PORT,
    visibility::{self, VisibleOn},
    web::{Role, UiAssets},
    FileConfig,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    net::IpAddr,
    path::PathBuf,
    sync::{Arc, OnceLock},
    time::Duration,
};
use tauri::{AppHandle, Manager};

const CONFIG_FILE: &str = "network-share.json";
/// How many following ports are tried when the preferred one is busy.
const PORT_SEARCH: u16 = 50;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct ShareConfig {
    pub enabled: bool,
    /// The port in use, or the one to try first: chosen automatically (8787,
    /// else the next free one) and remembered here.
    pub port: u16,
    /// The user picked `port` under Advanced: it is never changed, and a
    /// conflict is an error instead of moving to a free port.
    pub port_chosen: bool,
    /// The user has read what is exposed and confirmed it once.
    pub acknowledged: bool,
    /// Party guest links use plain HTTP on the local network (on by default;
    /// off: HTTPS links).
    pub plain_http: bool,
    /// The port of the plain-HTTP guest listener, chosen automatically and
    /// remembered.
    pub plain_port: u16,
    /// Where to listen, as "Visible on" (the same choice every Burrata offers). Not saved yet:
    /// the local network, as Share on network always was.
    pub visible_on: Option<VisibleOn>,
}

impl Default for ShareConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: DEFAULT_SHARE_PORT,
            port_chosen: false,
            acknowledged: false,
            plain_http: true,
            plain_port: DEFAULT_PLAIN_PORT,
            visible_on: None,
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

/// The ports a started server actually listens on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Ports {
    https: u16,
    plain: Option<u16>,
}

trait ShareRuntime {
    fn save(&self, config: &ShareConfig) -> Result<(), String>;
    async fn running(&self) -> bool;
    /// Start serving (no-op when running); the ports in use.
    async fn start(&self, config: &ShareConfig) -> Result<Ports, String>;
    /// Switch the plain-HTTP guest listener of a running server.
    async fn set_plain_http(&self, config: &ShareConfig) -> Result<Option<u16>, String>;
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
    async fn start(&self, config: &ShareConfig) -> Result<Ports, String> {
        let mut slot = self.host.lock().await;
        if let Some(host) = slot.as_ref() {
            return Ok(Ports {
                https: host.addr().port(),
                plain: host.plain_addr().await.map(|addr| addr.port()),
            });
        }
        let automation = self
            .app
            .try_state::<crate::AppState>()
            .map(|state| state.automation.clone())
            .ok_or("The app is still starting; try again in a moment")?;
        let bus = crate::app_context::event_bus().ok_or("The event bus is not ready")?;
        let file = FileConfig::load(&self.dir)?;
        let mut options = EmbeddedConfig::new(self.dir.clone(), config.port);
        options.port_search = if config.port_chosen { 0 } else { PORT_SEARCH };
        options.physical_lan_only = true;
        options.visible = Some(config.visible_on.unwrap_or(VisibleOn {
            tailscale: false,
            local_network: true,
        }));
        options.plain_http = config.plain_http;
        options.plain_port = config.plain_port;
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
        let ports = Ports {
            https: host.addr().port(),
            plain: host.plain_addr().await.map(|addr| addr.port()),
        };
        *slot = Some(host);
        Ok(ports)
    }

    async fn set_plain_http(&self, config: &ShareConfig) -> Result<Option<u16>, String> {
        let slot = self.host.lock().await;
        match slot.as_ref() {
            Some(host) => {
                host.set_plain_http(config.plain_http, config.plain_port)
                    .await
            }
            None => Ok(None),
        }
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
        drop(transition);

        // One task for the app lifetime. A VPN route change alone leaves the
        // LAN snapshot intact, preserving open connections and invitations.
        let mut moved = Moved::default();
        loop {
            tokio::time::sleep(Duration::from_secs(15)).await;
            let mut transition = self.transition.lock().await;
            if transition.exiting {
                return;
            }
            if !transition.monitor {
                continue;
            }
            let config = self.config();
            if !config.enabled
                || (!config.plain_http && config.visible_on.is_some_and(|v| !v.local_network))
            {
                continue;
            }
            let bound = self
                .host
                .lock()
                .await
                .as_ref()
                .and_then(EmbeddedHost::lan_ip);
            let Ok(lan) =
                tokio::task::spawn_blocking(move || visibility::desktop_lan_ip_keeping(bound))
                    .await
            else {
                continue;
            };
            if !moved.settled(bound, lan) {
                continue;
            }
            transition.refresh(self, &config, bound, lan).await;
        }
    }

    /// Stop for app exit (blocking).
    pub fn shutdown_for_exit(&self) {
        tauri::async_runtime::block_on(async {
            let mut transition = self.transition.lock().await;
            transition.exiting = true;
            self.stop().await;
        });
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
        map.insert("portChosen".into(), json!(config.port_chosen));
        map.insert("plainHttpEnabled".into(), json!(config.plain_http));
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
        plain_http: Option<bool>,
    ) -> Result<Value, String> {
        let mut transition = self.transition.lock().await;
        transition
            .apply(self, self.config(), enabled, port, acknowledged, plain_http)
            .await?;
        Ok(self.status_locked(&transition).await)
    }

    /// `get_server_visibility`: the same answer a headless server gives, for this computer.
    pub async fn visibility(&self) -> Value {
        let config = self.config();
        let visible = config.visible_on.unwrap_or(VisibleOn {
            tailscale: false,
            local_network: true,
        });
        let slot = self.host.lock().await;
        let mut status = match slot.as_ref() {
            Some(host) => {
                host.visibility_status(Some(visible), config.plain_http)
                    .await
            }
            None => {
                let running = visibility::Running {
                    tailscale_ip: tokio::task::spawn_blocking(burrata_daemon::tailscale::own_ipv4)
                        .await
                        .ok()
                        .flatten(),
                    lan_ip: visibility::desktop_lan_ip(),
                    ..Default::default()
                };
                let guest = visibility::GuestHttp {
                    enabled: config.plain_http,
                    allow_ordinary_guests: false,
                    port: None,
                };
                let mut shown = visibility::render(Some(visible), Some(guest), &running, true);
                shown["visibleOn"] = json!({"tailscale": false, "localNetwork": false});
                shown["note"] =
                    json!("Not visible on any network: turn on Tailscale or Local network.");
                shown
            }
        };
        if cfg!(windows) && status["available"]["localNetwork"].is_null() {
            status["localNetworkHint"] = json!(visibility::desktop_lan_unavailable());
        }
        status
    }

    /// `set_server_visibility` here: validate with the shared rules, keep the Share on network
    /// acknowledgement as the confirmation, save the choice and move the listeners now.
    pub async fn set_visibility(&self, arguments: &Value) -> Result<Value, String> {
        let mut args = arguments.clone();
        let object = args.as_object_mut().ok_or("arguments must be an object")?;
        if object.get("localNetwork") == Some(&json!(false)) && !object.contains_key("guestHttp") {
            object.insert("guestHttp".into(), json!(false));
        }
        let acknowledged = object.remove("acknowledged").and_then(|v| v.as_bool()) == Some(true);
        let config = self.config();
        let mut current = self.visibility().await;
        let was = config.visible_on.unwrap_or(VisibleOn {
            tailscale: false,
            local_network: true,
        });
        if !config.enabled {
            // Off means nothing is visible; flags not named keep their saved value.
            current["visibleOn"] =
                json!({"tailscale": was.tailscale, "localNetwork": was.local_network});
        }
        let running = visibility::Running {
            tailscale_ip: burrata_daemon::tailscale::own_ipv4_to_bind().await,
            lan_ip: visibility::desktop_lan_ip(),
            port: config.port,
            ..Default::default()
        };
        let plan = visibility::plan(&current, &running, &args, None)?;
        let any = plan.visible.tailscale || plan.visible.local_network;
        let mut transition = self.transition.lock().await;
        let mut next = config.clone();
        next.visible_on = Some(plan.visible);
        next.plain_http = plan.guest.enabled;
        write_config(&self.dir, &next)?;
        // A running server keeps its listeners until it is restarted.
        self.stop().await;
        if let Err(error) = transition
            .apply(self, next, any, None, acknowledged, None)
            .await
        {
            // Put the previous choice back so the setting and the listeners agree.
            let _ = write_config(&self.dir, &config);
            return Err(error);
        }
        drop(transition);
        let mut result = self.visibility().await;
        result["saved"] = json!(true);
        result["restarting"] = json!(false);
        result["warnings"] = json!(plan.warnings);
        Ok(result)
    }

    pub async fn revoke_device(&self, id: &str, dry_run: bool) -> Result<Value, String> {
        let slot = self.host.lock().await;
        let host = slot
            .as_ref()
            .ok_or("Share on network is off. Turn it on first")?;
        host.control().revoke_device(id, dry_run)
    }

    /// `set_device_sync_access` / `request_device_sync_access` through the
    /// embedded server's shared tool path.
    pub async fn device_sync_tool(&self, name: &str, arguments: &Value) -> Result<Value, String> {
        let guest_defaults = matches!(name, "get_guest_access" | "set_guest_access");
        // The host slot is cleared before listener teardown finishes. Wait for
        // that transition before opening the token store for offline defaults.
        let _transition = if guest_defaults {
            Some(self.transition.lock().await)
        } else {
            None
        };
        let slot = self.host.lock().await;
        if let Some(host) = slot.as_ref() {
            return embedded::share_tool(Some(&host.control()), name, arguments)
                .map_err(|error| error.message);
        }
        if guest_defaults {
            return embedded::offline_guest_defaults(&self.dir, name, arguments);
        }
        Err("Share on network is off. Turn it on first".into())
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

/// Restarting the server interrupts guest connections, so a lost address
/// (Wi-Fi reconnecting, waking up) has to be missing on three checks in a row.
#[derive(Default)]
struct Moved(u8);

impl Moved {
    fn settled(&mut self, bound: Option<IpAddr>, lan: Option<IpAddr>) -> bool {
        if bound.is_none() || bound == lan {
            self.0 = 0;
            return true;
        }
        self.0 += 1;
        if self.0 < 3 {
            return false;
        }
        self.0 = 0;
        true
    }
}

#[derive(Default)]
struct Transition {
    error: Option<String>,
    off_save_pending: bool,
    explicit: bool,
    monitor: bool,
    exiting: bool,
}

/// The ports the server really got become the remembered ones (a busy
/// preferred port moves it to the next free one).
fn remember(mut config: ShareConfig, ports: Ports) -> ShareConfig {
    config.port = ports.https;
    if let Some(plain) = ports.plain {
        config.plain_port = plain;
    }
    config
}

impl Transition {
    async fn resume(&mut self, runtime: &impl ShareRuntime, config: &ShareConfig) {
        // A delayed startup task must never undo an explicit Stop, even if
        // the old enabled file survived a failed rename.
        if !self.explicit && !self.exiting && config.enabled {
            self.monitor = true;
            self.restore(runtime, config).await;
        }
    }

    async fn restore(&mut self, runtime: &impl ShareRuntime, config: &ShareConfig) {
        match runtime.start(config).await {
            Ok(ports) => {
                self.error = None;
                let moved = remember(config.clone(), ports);
                if moved != *config {
                    let _ = runtime.save(&moved);
                }
            }
            Err(error) => self.error = Some(error),
        }
    }

    async fn refresh(
        &mut self,
        runtime: &impl ShareRuntime,
        config: &ShareConfig,
        bound: Option<IpAddr>,
        lan: Option<IpAddr>,
    ) {
        if !self.monitor || !config.enabled || self.exiting || self.off_save_pending {
            return;
        }
        if runtime.running().await {
            if bound == lan {
                return;
            }
            runtime.stop().await;
        }
        // Leave saved consent and ports intact while offline. Never switch
        // to the route fallback, even transiently between two Wi-Fi networks.
        if lan.is_none() && !config.visible_on.is_some_and(|v| v.tailscale) {
            self.error = Some(visibility::desktop_lan_unavailable().into());
            return;
        }
        self.restore(runtime, config).await;
    }

    async fn apply(
        &mut self,
        runtime: &impl ShareRuntime,
        mut config: ShareConfig,
        enabled: bool,
        port: Option<u16>,
        acknowledged: bool,
        plain_http: Option<bool>,
    ) -> Result<(), String> {
        if let Some(port) = port {
            // 0: back to choosing automatically (8787, else the next free port).
            let (port, chosen) = match port {
                0 => (DEFAULT_SHARE_PORT, false),
                1..=1023 => return Err("Choose a port from 1024 to 65535".into()),
                port => (port, true),
            };
            if (port != config.port || chosen != config.port_chosen) && runtime.running().await {
                // A running server keeps its port until it is restarted.
                runtime.stop().await;
            }
            config.port = port;
            config.port_chosen = chosen;
        }
        let plain_changed = plain_http.is_some_and(|plain| plain != config.plain_http);
        if let Some(plain) = plain_http {
            config.plain_http = plain;
        }
        if enabled {
            if !config.acknowledged && !acknowledged {
                return Err("Turning on Share on network needs your confirmation first: it lets devices on your network and tailnet that you pair control this app and read your library".into());
            }
            self.explicit = true;
            config.acknowledged = true;
            self.error = None;
            let was_running = runtime.running().await;
            self.monitor = was_running;
            // Start first: a failure (port in use, a burrata-daemon owns the
            // data directory) leaves the share off and the setting unchanged.
            let ports = match runtime.start(&config).await {
                Ok(ports) => ports,
                Err(error) => {
                    self.error = Some(error.clone());
                    config.enabled = false;
                    let _ = runtime.save(&config);
                    return Err(error);
                }
            };
            let mut ports = ports;
            if was_running && plain_changed {
                match runtime.set_plain_http(&config).await {
                    Ok(plain) => ports.plain = plain,
                    // Guest links fall back to HTTPS; say why.
                    Err(error) => {
                        self.error = Some(error);
                        ports.plain = None;
                    }
                }
            }
            config = remember(config, ports);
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
            self.monitor = false;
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
        self.monitor = enabled;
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
) -> Result<Value, burrata_service::page_requests::ToolError> {
    let share = global().ok_or_else(|| {
        burrata_service::page_requests::ToolError::failed("Share on network is not ready")
    })?;
    share
        .party(name, arguments)
        .await
        .map_err(burrata_service::page_requests::ToolError::from)
}

/// The registry tools (`get_network_share`, `set_network_share`,
/// `create_share_invite`) as the desktop handler runs them.
pub(crate) async fn tool(
    name: &str,
    arguments: Value,
) -> Result<Value, burrata_service::page_requests::ToolError> {
    use burrata_service::page_requests::ToolError;
    let share = global().ok_or_else(|| ToolError::failed("Share on network is not ready"))?;
    let object = arguments.as_object().cloned().unwrap_or_default();
    match name {
        "get_network_share" => Ok(share.status().await),
        "list_paired_devices" => {
            // The device list is the status' clients: one shape on every host.
            let status = share.status().await;
            let items: Vec<Value> = status["clients"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|c| {
                    let kind = if c["guest"].is_null() || c["guest"] == false {
                        "device"
                    } else {
                        "guest"
                    };
                    serde_json::json!({
                        "id": c["id"], "name": c["name"], "kind": kind, "tier": c["tier"],
                        "permissions": c["access"], "lastSeenAt": c["lastUsedAt"],
                        "connected": c["connected"], "expiresAt": c["expiresAt"],
                        "syncAllowed": c["syncAllowed"], "syncRequested": c["syncRequested"],
                    })
                })
                .collect();
            let total = items.len();
            Ok(serde_json::json!({"items": items, "total": total}))
        }
        "get_server_visibility" => Ok(share.visibility().await),
        "set_server_visibility" => share
            .set_visibility(&arguments)
            .await
            .map_err(ToolError::failed),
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
                        .ok_or_else(|| {
                            ToolError::bad("port must be 0 (automatic) or 1024 to 65535")
                        })?,
                ),
            };
            let acknowledged = object
                .get("acknowledged")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let plain_http = match object.get("plainHttp") {
                None | Some(Value::Null) => None,
                Some(value) => Some(
                    value
                        .as_bool()
                        .ok_or_else(|| ToolError::bad("plainHttp must be a boolean"))?,
                ),
            };
            share
                .set_enabled(enabled, port, acknowledged, plain_http)
                .await
                .map_err(ToolError::failed)
        }
        "set_device_sync_access"
        | "request_device_sync_access"
        | "update_paired_device"
        | "get_guest_access"
        | "get_my_permissions"
        | "rename_this_device"
        | "set_guest_access"
        | "give_guest_lasting_access" => share
            .device_sync_tool(name, &arguments)
            .await
            .map_err(ToolError::failed),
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
                .map_err(burrata_service::page_requests::ToolError::from)?;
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
            async fn start(&self, config: &ShareConfig) -> Result<Ports, String> {
                self.starts.set(self.starts.get() + 1);
                self.running.set(true);
                Ok(Ports {
                    https: config.port,
                    plain: Some(config.plain_port),
                })
            }
            async fn set_plain_http(&self, _: &ShareConfig) -> Result<Option<u16>, String> {
                Ok(None)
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
            .apply(&runtime, read(), true, None, true, None)
            .await
            .is_err());
        assert!(!runtime.running.get() && !read().enabled);
        runtime.fail.set(false);
        state
            .apply(&runtime, read(), true, None, true, None)
            .await
            .unwrap();
        assert!(runtime.running.get() && read().enabled);
        runtime.fail.set(true);
        assert!(state
            .apply(&runtime, read(), false, None, false, None)
            .await
            .is_err());
        assert!(!runtime.running.get() && read().enabled && state.off_save_pending);
        state.resume(&runtime, &read()).await;
        runtime.fail.set(false);
        state
            .apply(&runtime, read(), false, None, false, None)
            .await
            .unwrap();
        assert!(!read().enabled && !state.off_save_pending && state.error.is_none());
        Transition::default().resume(&runtime, &read()).await;
        assert_eq!(runtime.starts.get(), 2);
    }

    /// A runtime whose ports 8787 and 8788 are busy.
    #[derive(Default)]
    struct Busy {
        stops: std::cell::Cell<u32>,
        disk: std::cell::RefCell<ShareConfig>,
        running: std::cell::Cell<bool>,
        plain_calls: std::cell::RefCell<Vec<bool>>,
        plain_fails: std::cell::Cell<bool>,
    }
    impl ShareRuntime for Busy {
        fn save(&self, config: &ShareConfig) -> Result<(), String> {
            self.disk.replace(config.clone());
            Ok(())
        }
        async fn running(&self) -> bool {
            self.running.get()
        }
        async fn start(&self, config: &ShareConfig) -> Result<Ports, String> {
            let busy = [8787u16, 8788];
            let mut port = config.port;
            if config.port_chosen && busy.contains(&port) {
                return Err(format!(
                    "port {port} is already in use; choose another port"
                ));
            }
            while busy.contains(&port) {
                port += 1;
            }
            let mut plain = config.plain_port;
            while plain == port || busy.contains(&plain) {
                plain += 1;
            }
            self.running.set(true);
            Ok(Ports {
                https: port,
                plain: config.plain_http.then_some(plain),
            })
        }
        async fn set_plain_http(&self, config: &ShareConfig) -> Result<Option<u16>, String> {
            self.plain_calls.borrow_mut().push(config.plain_http);
            if self.plain_fails.get() {
                return Err("cannot open the guest link listener: address in use".into());
            }
            Ok(config.plain_http.then_some(config.plain_port))
        }
        async fn stop(&self) {
            self.stops.set(self.stops.get() + 1);
            self.running.set(false);
        }
    }

    /// A runtime with every port free, recording what it was asked to listen on.
    #[derive(Default)]
    struct Free {
        asked: std::cell::RefCell<Vec<(u16, u16)>>,
    }
    impl ShareRuntime for Free {
        fn save(&self, _: &ShareConfig) -> Result<(), String> {
            Ok(())
        }
        async fn running(&self) -> bool {
            false
        }
        async fn start(&self, config: &ShareConfig) -> Result<Ports, String> {
            self.asked
                .borrow_mut()
                .push((config.port, config.plain_port));
            Ok(Ports {
                https: config.port,
                plain: Some(config.plain_port),
            })
        }
        async fn set_plain_http(&self, config: &ShareConfig) -> Result<Option<u16>, String> {
            Ok(Some(config.plain_port))
        }
        async fn stop(&self) {}
    }

    #[tokio::test]
    async fn after_a_restart_the_guest_link_keeps_the_ports_it_was_handed_out_with() {
        // Turned on while 8787 and 8788 were busy.
        let first = Busy::default();
        Transition::default()
            .apply(&first, ShareConfig::default(), true, None, true, None)
            .await
            .unwrap();
        let saved = first.disk.borrow().clone();
        // Those ports are free by the next start: the link must not move back to them.
        let next = Free::default();
        Transition::default().resume(&next, &saved).await;
        assert_eq!(*next.asked.borrow(), vec![(8789, 8790)]);
    }

    #[tokio::test]
    async fn lan_rebind_tracks_address_changes_and_respects_stop() {
        let runtime = Busy::default();
        let mut state = Transition::default();
        let config = ShareConfig {
            enabled: true,
            acknowledged: true,
            plain_http: true,
            ..Default::default()
        };
        let a = Some(IpAddr::from([10, 42, 1, 5]));
        let b = Some(IpAddr::from([10, 42, 2, 6]));
        state.resume(&runtime, &config).await;
        state.refresh(&runtime, &config, a, a).await;
        assert_eq!(runtime.stops.get(), 0);
        state.refresh(&runtime, &config, a, b).await;
        assert_eq!(runtime.stops.get(), 1);
        assert!(runtime.running().await);
        state.refresh(&runtime, &config, b, None).await;
        assert!(!runtime.running().await);
        assert!(runtime.disk.borrow().enabled);
        state.refresh(&runtime, &config, None, a).await;
        assert!(runtime.running().await && state.error.is_none());
        state
            .apply(&runtime, config.clone(), false, None, false, None)
            .await
            .unwrap();
        state.refresh(&runtime, &config, None, b).await;
        assert!(!runtime.running().await);
    }

    #[tokio::test]
    async fn a_busy_port_moves_the_server_and_the_new_port_is_remembered() {
        let runtime = Busy::default();
        let read = || runtime.disk.borrow().clone();
        let mut state = Transition::default();
        state
            .apply(&runtime, ShareConfig::default(), true, None, true, None)
            .await
            .unwrap();
        // 8787 and 8788 are busy: HTTPS took 8789, the guest listener 8790.
        let saved = read();
        assert_eq!((saved.port, saved.plain_port), (8789, 8790));
        assert!(saved.enabled && !saved.port_chosen && saved.plain_http);
        // A restart (resume) starts at the remembered port, not at 8787 again.
        runtime.running.set(false);
        Transition::default().resume(&runtime, &saved).await;
        assert_eq!(read().port, 8789);
    }

    #[tokio::test]
    async fn a_chosen_port_is_never_moved_and_zero_returns_to_automatic() {
        let runtime = Busy::default();
        let read = || runtime.disk.borrow().clone();
        let mut state = Transition::default();
        // An explicit busy port is an error (the choice is respected).
        let error = state
            .apply(
                &runtime,
                ShareConfig::default(),
                true,
                Some(8787),
                true,
                None,
            )
            .await
            .unwrap_err();
        assert!(error.contains("already in use"), "{error}");
        assert!(!read().enabled);
        state
            .apply(
                &runtime,
                ShareConfig::default(),
                true,
                Some(9443),
                true,
                None,
            )
            .await
            .unwrap();
        assert!(read().port_chosen && read().port == 9443 && read().enabled);
        assert!(runtime.running.get());
        // Back to automatic: restarts on the first free port.
        state
            .apply(&runtime, read(), true, Some(0), false, None)
            .await
            .unwrap();
        assert!(!read().port_chosen && read().port == 8789);
        assert!(state
            .apply(&runtime, read(), true, Some(80), false, None)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn the_plain_http_toggle_is_remembered_and_applied_to_a_running_share() {
        let runtime = Busy::default();
        let read = || runtime.disk.borrow().clone();
        let mut state = Transition::default();
        state
            .apply(&runtime, ShareConfig::default(), true, None, true, None)
            .await
            .unwrap();
        state
            .apply(&runtime, read(), true, None, false, Some(false))
            .await
            .unwrap();
        assert!(!read().plain_http);
        assert_eq!(*runtime.plain_calls.borrow(), vec![false]);
        // Unchanged: nothing to do.
        state
            .apply(&runtime, read(), true, None, false, Some(false))
            .await
            .unwrap();
        assert_eq!(runtime.plain_calls.borrow().len(), 1);
        state
            .apply(&runtime, read(), true, None, false, Some(true))
            .await
            .unwrap();
        assert!(read().plain_http);
    }

    #[tokio::test]
    async fn a_plain_listener_that_cannot_bind_is_reported_and_sharing_stays_on() {
        let runtime = Busy::default();
        let read = || runtime.disk.borrow().clone();
        let mut state = Transition::default();
        state
            .apply(
                &runtime,
                ShareConfig::default(),
                true,
                None,
                true,
                Some(false),
            )
            .await
            .unwrap();
        runtime.plain_fails.set(true);
        state
            .apply(&runtime, read(), true, None, false, Some(true))
            .await
            .unwrap();
        // The HTTPS share keeps running and the failure is in the status.
        assert!(runtime.running.get() && read().enabled);
        assert!(state
            .error
            .as_deref()
            .is_some_and(|error| error.contains("guest link listener")));
        // A later successful change clears it.
        runtime.plain_fails.set(false);
        state
            .apply(&runtime, read(), true, None, false, Some(false))
            .await
            .unwrap();
        state
            .apply(&runtime, read(), true, None, false, Some(true))
            .await
            .unwrap();
        assert!(state.error.is_none());
    }

    #[test]
    fn older_settings_files_get_the_new_defaults() {
        let config: ShareConfig =
            serde_json::from_str(r#"{"enabled":true,"port":8443,"acknowledged":true}"#).unwrap();
        assert!(config.enabled && config.port == 8443 && config.acknowledged);
        assert!(!config.port_chosen && config.plain_http && config.plain_port == 8788);
    }

    #[test]
    fn a_short_drop_does_not_restart_sharing() {
        let a = Some(IpAddr::from([192, 168, 1, 2]));
        let b = Some(IpAddr::from([192, 168, 1, 3]));
        let mut moved = Moved::default();
        assert!(moved.settled(None, a), "nothing is running: start at once");
        assert!(!moved.settled(a, None) && !moved.settled(a, None));
        assert!(moved.settled(a, a), "the address came back");
        assert!(!moved.settled(a, b) && !moved.settled(a, None));
        assert!(moved.settled(a, b));
    }
}
