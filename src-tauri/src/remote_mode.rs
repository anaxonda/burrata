//! "Connect to a Burrata server" (step U5): the desktop app can use a remote
//! daemon instead of its own library. The webview never sees the device token
//! or the certificate pin: it asks these commands, which talk to the daemon
//! through `burrata_remote` (pinned TLS, bearer token from the OS keyring).
//!
//! - pairing: `remote_parse_pairing`, `remote_probe_fingerprint`, `discover_pairing_host`, `remote_pair`;
//! - mode: `remote_status`, `remote_set_enabled`, `remote_forget`;
//! - transport: `remote_http` (one request), `remote_events_open/close`
//!   (server-sent events re-emitted as the Tauri event `remote-sse`);
//! - audio: `remote_audio_*` drive the native engine on the daemon's stream
//!   (through a loopback proxy), reporting with the Tauri event `remote-audio`.
use burrata_engine::remote_player::{RemoteAudioEvent, RemotePlayer, RemoteSource};
use burrata_providers::connections::{os_credential_store, CredentialStore};
use burrata_remote::{
    client::SseEvent, pairing::PairingPayload, proxy::AudioProxy, Connection, Fingerprint,
    RemoteClient, RemoteError,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tauri::{AppHandle, Emitter, Manager, State};

const PROFILE_FILE: &str = "remote-server.json";
const DEVICE_NAME: &str = "Burrata desktop";

/// What is remembered about the server (never the token).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub address: String,
    /// `SHA256:AB:CD:..`; empty for a loopback http server.
    pub fingerprint: String,
    pub device_id: String,
    pub name: String,
    pub tier: String,
    /// Remote mode is on (the app opens against the server).
    pub enabled: bool,
}

/// Bumped when a shared tool changes the saved server from outside the live
/// `RemoteMode` (which caches its client): the next use rebuilds from disk.
static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[derive(Default)]
struct Inner {
    generation: u64,
    client: Option<Arc<RemoteClient>>,
    proxy: Option<Arc<AudioProxy>>,
    player: Option<Arc<RemotePlayer>>,
    streams: HashMap<u32, tokio::task::JoinHandle<()>>,
}

pub struct RemoteMode {
    dir: PathBuf,
    secrets: Arc<dyn CredentialStore>,
    inner: Mutex<Inner>,
}

fn secret_name(device_id: &str) -> String {
    format!("remote-server:{device_id}")
}

fn text(error: RemoteError) -> String {
    error.to_string()
}

impl RemoteMode {
    pub fn new(dir: PathBuf) -> Self {
        burrata_remote::client::set_default_client_info(burrata_core::api_version::ClientInfo {
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            build_id: option_env!("BURRATA_BUILD_ID")
                .unwrap_or("unknown")
                .chars()
                .take(12)
                .collect(),
            contract_version: burrata_core::api_version::CONTRACT_VERSION,
        });
        Self::with_secrets(dir, os_credential_store())
    }

    pub fn with_secrets(dir: PathBuf, secrets: Arc<dyn CredentialStore>) -> Self {
        Self {
            dir,
            secrets,
            inner: Mutex::new(Inner::default()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn profile(&self) -> Option<Profile> {
        serde_json::from_slice(&std::fs::read(self.dir.join(PROFILE_FILE)).ok()?).ok()
    }

    fn save_profile(&self, profile: &Profile) -> Result<(), String> {
        let path = self.dir.join(PROFILE_FILE);
        let temp = self.dir.join(format!("{PROFILE_FILE}.tmp"));
        std::fs::write(
            &temp,
            serde_json::to_vec_pretty(profile).map_err(|e| e.to_string())?,
        )
        .and_then(|_| std::fs::rename(&temp, &path))
        .map_err(|e| format!("cannot save the server settings: {e}"))
    }

    fn status_value(&self) -> Value {
        match self.profile() {
            Some(profile) => json!({
                "paired": true,
                "enabled": profile.enabled,
                "address": profile.address,
                "fingerprint": profile.fingerprint,
                "name": profile.name,
                "tier": profile.tier,
                "deviceId": profile.device_id,
            }),
            None => json!({"paired": false, "enabled": false}),
        }
    }

    /// The client for the paired server (built once, reused).
    fn client(&self) -> Result<Arc<RemoteClient>, String> {
        let generation = GENERATION.load(std::sync::atomic::Ordering::SeqCst);
        if self.lock().generation != generation {
            self.reset();
            self.lock().generation = generation;
        }
        if let Some(client) = self.lock().client.clone() {
            return Ok(client);
        }
        let profile = self
            .profile()
            .ok_or("This app is not paired with a server.")?;
        let token = self
            .secrets
            .get(&secret_name(&profile.device_id))?
            .ok_or("The device token is missing from the system keyring. Pair again.")?;
        let fingerprint = if profile.fingerprint.is_empty() {
            None
        } else {
            Some(Fingerprint::parse(&profile.fingerprint)?)
        };
        let client = Arc::new(
            RemoteClient::new(&Connection {
                address: profile.address,
                fingerprint,
                token,
            })
            .map_err(text)?,
        );
        self.lock().client = Some(client.clone());
        Ok(client)
    }

    /// Drop everything tied to the current connection (switching, forgetting).
    fn reset(&self) {
        let mut inner = self.lock();
        for (_, task) in inner.streams.drain() {
            task.abort();
        }
        if let Some(player) = inner.player.take() {
            let _ = player.stop();
        }
        inner.proxy = None;
        inner.client = None;
    }

    pub async fn pair(
        &self,
        addresses: &[String],
        code: &str,
        fingerprint: Option<Fingerprint>,
        name: Option<&str>,
    ) -> Result<Value, String> {
        self.pair_profile(addresses, code, fingerprint, name, false)
            .await
    }

    async fn pair_profile(
        &self,
        addresses: &[String],
        code: &str,
        fingerprint: Option<Fingerprint>,
        name: Option<&str>,
        downloads: bool,
    ) -> Result<Value, String> {
        // No code: a server of the same Tailscale account (the server asks Tailscale).
        let code = if code.trim().is_empty() {
            String::new()
        } else {
            burrata_remote::pairing::normalize_code(code)?
        };
        let mut last = "Enter the server's address.".to_owned();
        for address in addresses {
            let address = burrata_remote::pairing::normalize_address(address)?;
            if downloads && (!address.starts_with("https://") || fingerprint.is_none()) {
                return Err("A download server needs HTTPS and a confirmed certificate.".into());
            }
            match RemoteClient::pair_with_access(
                &address,
                fingerprint,
                &code,
                name.unwrap_or(DEVICE_NAME),
                downloads,
            )
            .await
            {
                Ok(device) => {
                    if downloads && device.tier != "downloads" {
                        return Err("The server must support download-only pairing. Update Burrata on the server.".into());
                    }
                    std::fs::create_dir_all(&self.dir)
                        .map_err(|_| "Cannot create server profile")?;
                    self.reset();
                    // Forget the previous server's token first.
                    if let Some(previous) = self.profile() {
                        let _ = self.secrets.delete(&secret_name(&previous.device_id));
                    }
                    self.secrets
                        .set(&secret_name(&device.device_id), &device.token)?;
                    self.save_profile(&Profile {
                        address,
                        fingerprint: fingerprint.map(|f| f.to_string()).unwrap_or_default(),
                        device_id: device.device_id,
                        name: if downloads {
                            name.unwrap_or("Home").to_owned()
                        } else {
                            device.name
                        },
                        tier: device.tier,
                        enabled: false,
                    })?;
                    return Ok(self.status_value());
                }
                // A wrong or used code is final: another address will not help.
                Err(error @ RemoteError::Daemon { .. })
                | Err(error @ RemoteError::PinMismatch)
                | Err(error @ RemoteError::UpdateNeeded(_)) => return Err(text(error)),
                Err(error) => last = text(error),
            }
        }
        Err(last)
    }

    pub fn forget(&self) -> Result<Value, String> {
        self.reset();
        if let Some(profile) = self.profile() {
            self.secrets.delete(&secret_name(&profile.device_id))?;
        }
        let _ = std::fs::remove_file(self.dir.join(PROFILE_FILE));
        Ok(self.status_value())
    }

    pub async fn set_enabled(&self, enabled: bool) -> Result<Value, String> {
        let mut profile = self
            .profile()
            .ok_or("This app is not paired with a server.")?;
        if enabled {
            // Refuse to switch to a server that cannot be reached or no longer
            // accepts this device: the app would open to an empty screen.
            self.client()?
                .call_tool("get_capabilities", json!({}))
                .await
                .map_err(text)?;
        }
        self.reset();
        profile.enabled = enabled;
        self.save_profile(&profile)?;
        Ok(self.status_value())
    }

    async fn player(
        &self,
        app: &AppHandle,
    ) -> Result<(Arc<RemotePlayer>, Arc<AudioProxy>), String> {
        {
            let inner = self.lock();
            if let (Some(player), Some(proxy)) = (&inner.player, &inner.proxy) {
                return Ok((player.clone(), proxy.clone()));
            }
        }
        let client = self.client()?;
        let proxy = Arc::new(AudioProxy::start(client).await?);
        let ffmpeg = app
            .try_state::<crate::AppState>()
            .and_then(|state| state.store.settings().ok())
            .map(|settings| burrata_providers::tools::executable(&settings.ffmpeg_path, "ffmpeg"))
            .unwrap_or_else(|| burrata_providers::tools::executable("", "ffmpeg"));
        let handle = app.clone();
        let player = Arc::new(RemotePlayer::new(
            ffmpeg,
            Arc::new(move |event: RemoteAudioEvent| {
                let _ = handle.emit("remote-audio", event);
            }),
        )?);
        let mut inner = self.lock();
        inner.proxy = Some(proxy.clone());
        inner.player = Some(player.clone());
        Ok((player, proxy))
    }

    /// Resolve a stream path into a playable loopback URL plus what a HEAD
    /// request says about it.
    async fn source(
        &self,
        app: &AppHandle,
        path: &str,
    ) -> Result<(Arc<RemotePlayer>, RemoteSource), String> {
        let (player, proxy) = self.player(app).await?;
        let client = self.client()?;
        let head = client.fetch("HEAD", path, None).await.map_err(text)?;
        if head.status == 404 {
            return Err("This track has no playable source.".into());
        }
        if head.status >= 400 {
            return Err(format!(
                "The server could not stream this track (HTTP {}).",
                head.status
            ));
        }
        let header = |name: &str| {
            head.headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        };
        let source = RemoteSource {
            url: proxy.url_for(path)?,
            mime_type: header("content-type").map(|value| {
                value
                    .split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase()
            }),
            duration_seconds: header("x-burrata-duration").and_then(|v| v.parse().ok()),
            content_length: header("content-length").and_then(|v| v.parse().ok()),
        };
        Ok((player, source))
    }
}

// ------------------------------------------------------------------ commands

fn download_link(dir: &std::path::Path) -> RemoteMode {
    RemoteMode::with_secrets(dir.join("download-server"), os_credential_store())
}

pub async fn linked_call(dir: &std::path::Path, tool: &str, args: Value) -> Result<Value, String> {
    if !matches!(
        tool,
        "download_on_server"
            | "list_download_operations"
            | "resolve_album_import"
            | "find_server_candidates"
            | "download_server_status"
    ) {
        return Err("Unsupported download action".into());
    }
    let link = download_link(dir);
    if tool == "download_server_status" {
        return Ok(download_server_status(&link).await);
    }
    let profile = link
        .profile()
        .ok_or("Pair a download server in Settings.")?;
    if profile.tier != "downloads"
        || profile.fingerprint.is_empty()
        || !profile.address.starts_with("https://")
    {
        return Err("Pair your download server again.".into());
    }
    link.client()?.call_tool(tool,args).await.map_err(|error|match error{
        RemoteError::Unauthorized=>"Download server access was revoked. Pair again in Settings.".into(),
        RemoteError::PinMismatch=>"The download server certificate changed. Check it before pairing again.".into(),
        RemoteError::Daemon{..}=>"The server declined this download request. Check its version and download settings.".into(),
        _=>"Cannot reach the download server. Check the connection.".into(),
    })
}

/// Who the download link points at and whether it answers. Never an error: an
/// unlinked or unreachable server is an answer the caller needs to see.
async fn download_server_status(link: &RemoteMode) -> Value {
    let Some(profile) = link.profile() else {
        return json!({"linked": false, "reachable": false, "reason": "No download server is paired"});
    };
    let mut status = json!({
        "linked": true,
        "name": profile.name,
        "address": profile.address,
        "enabled": profile.enabled,
        "role": "device",
    });
    let probe = match link.client() {
        Ok(client) => client
            .call_tool("list_download_operations", json!({"linked": true}))
            .await
            .map(|_| ())
            .map_err(|error| match error {
                RemoteError::Unauthorized => "Access was revoked; pair again".to_string(),
                RemoteError::PinMismatch => "The server certificate changed".to_string(),
                _ => "The server did not answer".to_string(),
            }),
        Err(_) => Err("Pair your download server again".to_string()),
    };
    status["reachable"] = json!(probe.is_ok());
    if let Err(reason) = probe {
        status["reason"] = json!(reason);
    }
    status
}

#[tauri::command]
pub async fn remote_download(
    state: State<'_, RemoteMode>,
    action: String,
    args: Value,
) -> Result<Value, String> {
    let link = download_link(&state.dir);
    match action.as_str() {
        "status" => Ok(link.status_value()),
        "forget" => link.forget(),
        "pair" => {
            let addresses: Vec<String> =
                serde_json::from_value(args["addresses"].clone()).map_err(|_| "Missing address")?;
            let pin = Fingerprint::parse(args["fingerprint"].as_str().unwrap_or_default())?;
            let name = args["name"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= 64)
                .ok_or("Enter a server name.")?;
            link.pair_profile(
                &addresses,
                args["code"].as_str().unwrap_or_default(),
                Some(pin),
                Some(name),
                true,
            )
            .await
        }
        "list" => {
            linked_call(
                &state.dir,
                "list_download_operations",
                json!({"linked":true}),
            )
            .await
        }
        "start" => {
            let args = burrata_service::handlers::linked_metadata(&args)
                .map_err(|_| "Choose 1 to 500 tracks with artists and titles.")?;
            linked_call(&state.dir, "download_on_server", args).await
        }
        "candidates" => {
            let provider = args["providerId"].as_str().unwrap_or_default();
            let row = args["track"].clone();
            let mut call = json!({"track": row, "providerId": provider});
            if let Some(id) = args["requestId"].as_str().filter(|id| id.len() <= 64) {
                call["requestId"] = json!(id);
            }
            linked_call(&state.dir, "find_server_candidates", call).await
        }
        "resolve" => {
            let id = args["operationId"]
                .as_str()
                .filter(|id| id.len() == 36)
                .ok_or("Missing download operation")?;
            let action = args["action"]
                .as_str()
                .filter(|a| matches!(*a, "importNow" | "keepWaiting" | "importRecognized"))
                .ok_or("Choose Import now or Keep waiting")?;
            linked_call(
                &state.dir,
                "resolve_album_import",
                json!({"operationId": id, "action": action}),
            )
            .await
        }
        _ => Err("Unsupported download action".into()),
    }
}

#[tauri::command]
pub fn remote_parse_pairing(text: String) -> Result<Value, String> {
    let payload = PairingPayload::parse(&text)?;
    serde_json::to_value(payload).map_err(|e| e.to_string())
}

/// Show the certificate fingerprint a server presents, for the user to compare
/// with the one `burrata-daemon fingerprint` prints.
#[tauri::command]
pub async fn remote_probe_fingerprint(address: String) -> Result<String, String> {
    let address = burrata_remote::pairing::normalize_address(&address)?;
    if address.starts_with("http://") {
        return Ok(String::new());
    }
    let url = url::Url::parse(&address).map_err(|e| e.to_string())?;
    let host = url.host_str().ok_or("that address has no host")?.to_owned();
    let port = url.port_or_known_default().unwrap_or(443);
    let host = host.trim_matches(['[', ']']).to_owned();
    tokio::task::spawn_blocking(move || burrata_remote::pin::probe_fingerprint(&host, port))
        .await
        .map_err(|e| e.to_string())?
        .map(|fingerprint| fingerprint.to_string())
}

/// Find the Burrata on this network that is showing the typed 8-digit code:
/// its address and the certificate fingerprint to pin (see
/// `burrata_remote::discover`). The caller then pairs with `remote_pair`.
#[tauri::command]
pub async fn discover_pairing_host(
    code: String,
    hosts: Option<Vec<String>>,
) -> Result<Value, String> {
    burrata_service::ui_gaps::discover_pairing_host(&code, &hosts.unwrap_or_default()).await
}

/// The shared tools `get_server_link_status`, `link_server` and `unlink_server`.
fn link_target(dir: &std::path::Path, kind: &str) -> Result<RemoteMode, String> {
    match kind {
        "library" => Ok(RemoteMode::with_secrets(
            dir.to_path_buf(),
            os_credential_store(),
        )),
        "downloads" => Ok(download_link(dir)),
        _ => Err("kind must be library or downloads".into()),
    }
}

/// The shared tools `get_server_link_status`, `link_server` and
/// `unlink_server`: what Settings does for the library server and the
/// download server, for automation and the CLI. Tokens stay in the keyring.
pub async fn server_link_tool(
    dir: &std::path::Path,
    tool: &str,
    args: Value,
) -> Result<Value, String> {
    let kind = args["kind"].as_str();
    match tool {
        "get_server_link_status" => match kind {
            Some(kind) => Ok(link_target(dir, kind)?.status_value()),
            None => Ok(json!({
                "library": link_target(dir, "library")?.status_value(),
                "downloads": link_target(dir, "downloads")?.status_value(),
            })),
        },
        "unlink_server" => {
            let result = link_target(dir, kind.ok_or("kind is required")?)?.forget();
            GENERATION.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            result
        }
        "link_server" => {
            let kind = kind.ok_or("kind is required")?;
            let target = link_target(dir, kind)?;
            let payload = burrata_service::device_sync::resolve_pairing(&args).await?;
            if payload.fingerprint.is_none() {
                return Err("Give the server's certificate fingerprint (a pairing link carries it, or run `burrata-daemon fingerprint` on the server).".into());
            }
            let downloads = kind == "downloads";
            let name = args["name"]
                .as_str()
                .map(str::trim)
                .filter(|name| !name.is_empty() && name.len() <= 64)
                .unwrap_or("Home");
            let status = target
                .pair_profile(
                    &payload.addresses,
                    &payload.code,
                    payload.fingerprint,
                    downloads.then_some(name),
                    downloads,
                )
                .await;
            GENERATION.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            status
        }
        _ => Err(format!("Unknown tool: {tool}")),
    }
}

#[tauri::command]
pub async fn remote_pair(
    state: State<'_, RemoteMode>,
    addresses: Vec<String>,
    code: String,
    fingerprint: Option<String>,
) -> Result<Value, String> {
    let fingerprint = fingerprint
        .filter(|value| !value.trim().is_empty())
        .map(|value| Fingerprint::parse(&value))
        .transpose()?;
    state.pair(&addresses, &code, fingerprint, None).await
}

#[tauri::command]
pub fn remote_status(state: State<'_, RemoteMode>) -> Value {
    state.status_value()
}

#[tauri::command]
pub async fn remote_set_enabled(
    state: State<'_, RemoteMode>,
    app_state: State<'_, crate::AppState>,
    enabled: bool,
) -> Result<Value, String> {
    let status = state.set_enabled(enabled).await?;
    if enabled {
        // The local engine must not keep playing under the remote library.
        let _ = app_state.playback.execute(json!({"action": "stop"})).await;
    }
    Ok(status)
}

#[tauri::command]
pub fn remote_forget(state: State<'_, RemoteMode>) -> Result<Value, String> {
    state.forget()
}

/// One request to the paired server. Only `/v1/` API paths are allowed.
#[tauri::command]
pub async fn remote_http(
    state: State<'_, RemoteMode>,
    method: String,
    path: String,
    body: Option<String>,
) -> Result<Value, String> {
    let client = state.client()?;
    let fetched = client
        .fetch(&method, &path, body.map(String::into_bytes))
        .await
        .map_err(text)?;
    Ok(json!({
        "status": fetched.status,
        "headers": fetched.headers,
        "body": String::from_utf8_lossy(&fetched.body),
    }))
}

#[tauri::command]
pub async fn remote_events_open(
    app: AppHandle,
    state: State<'_, RemoteMode>,
    stream_id: u32,
    names: String,
    since: Option<u64>,
) -> Result<(), String> {
    let client = state.client()?;
    let mut stream = client.events(&names, since).await.map_err(text)?;
    let handle = app.clone();
    let task = tokio::spawn(async move {
        loop {
            match stream.next().await {
                Ok(Some(SseEvent { id, data })) => {
                    let _ = handle.emit(
                        "remote-sse",
                        json!({"streamId": stream_id, "id": id, "data": data}),
                    );
                }
                _ => {
                    let _ =
                        handle.emit("remote-sse", json!({"streamId": stream_id, "closed": true}));
                    return;
                }
            }
        }
    });
    if let Some(old) = state.lock().streams.insert(stream_id, task) {
        old.abort();
    }
    Ok(())
}

#[tauri::command]
pub fn remote_events_close(state: State<'_, RemoteMode>, stream_id: u32) {
    if let Some(task) = state.lock().streams.remove(&stream_id) {
        task.abort();
    }
}

/// The loopback base URL for artwork and audio (`<img src>` and the decoder).
#[tauri::command]
pub async fn remote_proxy_base(
    app: AppHandle,
    state: State<'_, RemoteMode>,
) -> Result<String, String> {
    Ok(state.player(&app).await?.1.base())
}

#[tauri::command]
pub async fn remote_audio_load(
    app: AppHandle,
    state: State<'_, RemoteMode>,
    path: String,
    position: f64,
    paused: bool,
) -> Result<u64, String> {
    let (player, source) = state.source(&app, &path).await?;
    player.load(&source, position, paused)
}

#[tauri::command]
pub async fn remote_audio_preload(
    app: AppHandle,
    state: State<'_, RemoteMode>,
    path: String,
    current: u64,
) -> Result<u64, String> {
    let (player, source) = state.source(&app, &path).await?;
    player.preload(current, &source)
}

#[tauri::command]
pub async fn remote_audio_control(
    state: State<'_, RemoteMode>,
    action: String,
    generation: Option<u64>,
    value: Option<f64>,
) -> Result<Value, String> {
    let player = state.lock().player.clone();
    if matches!(action.as_str(), "measure_signal" | "measure_music") {
        let player = player.ok_or("No active output")?;
        return player
            .measure_output_delay(
                generation.ok_or("Load a track first")?,
                action == "measure_signal",
            )
            .await;
    }
    let Some(player) = player else {
        return Ok(Value::Null);
    };
    match action.as_str() {
        "pause" => player.pause(),
        "resume" => player.resume(),
        "stop" => player.stop(),
        "seek" => player.seek(
            generation.unwrap_or_else(|| player.latest_generation()),
            value.unwrap_or(0.0),
        ),
        "volume" => player.volume(value.unwrap_or(1.0) as f32),
        "clear_preload" => player.clear_preload(generation.unwrap_or(0)),
        _ => Err("unknown audio action".into()),
    }?;
    Ok(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Memory(Mutex<HashMap<String, String>>);
    impl CredentialStore for Memory {
        fn get(&self, key: &str) -> Result<Option<String>, String> {
            Ok(self.0.lock().unwrap().get(key).cloned())
        }
        fn set(&self, key: &str, secret: &str) -> Result<(), String> {
            self.0.lock().unwrap().insert(key.into(), secret.into());
            Ok(())
        }
        fn delete(&self, key: &str) -> Result<(), String> {
            self.0.lock().unwrap().remove(key);
            Ok(())
        }
    }

    #[test]
    fn profile_round_trips_without_the_token_and_forget_clears_both() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(Memory::default());
        let mode = RemoteMode::with_secrets(dir.path().to_path_buf(), secrets.clone());
        assert_eq!(mode.status_value()["paired"], false);
        let profile = Profile {
            address: "https://10.0.0.2:7878".into(),
            fingerprint: "SHA256:AA".into(),
            device_id: "dev1".into(),
            name: "Burrata desktop abc".into(),
            tier: "control".into(),
            enabled: true,
        };
        mode.save_profile(&profile).unwrap();
        secrets.set(&secret_name("dev1"), "brt_secret").unwrap();
        assert_eq!(mode.profile(), Some(profile));
        let on_disk = std::fs::read_to_string(dir.path().join(PROFILE_FILE)).unwrap();
        assert!(!on_disk.contains("brt_secret"));
        assert_eq!(mode.status_value()["enabled"], true);
        mode.forget().unwrap();
        assert_eq!(mode.status_value()["paired"], false);
        assert_eq!(secrets.get(&secret_name("dev1")).unwrap(), None);
    }

    #[tokio::test]
    async fn linked_call_allows_resolve_album_import_and_denies_unrelated_tools() {
        let dir = tempfile::tempdir().unwrap();
        let args = json!({
            "operationId": "00000000-0000-0000-0000-000000000000",
            "action": "importNow"
        });
        let allowed = linked_call(dir.path(), "resolve_album_import", args.clone()).await;
        assert_eq!(allowed, Err("Pair a download server in Settings.".into()));
        for tool in [
            "get_download_operation",
            "retry_download_operation",
            "retry_download_import",
            "download_album",
            "link_server",
            "remote_set_enabled",
        ] {
            let denied = linked_call(dir.path(), tool, args.clone()).await;
            assert_eq!(denied, Err("Unsupported download action".into()), "{tool}");
        }
    }
}
