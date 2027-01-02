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
    client::SseEvent, pairing::PairingPayload, proxy::AudioProxy, Fingerprint, RemoteClient,
};
use burrata_service::server_link::{self, Profile, ServerLink};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tauri::{AppHandle, Emitter, Manager, State};

#[derive(Default)]
struct Inner {
    /// What the connection below was made for; a player may link another server.
    profile: Option<Profile>,
    proxy: Option<Arc<AudioProxy>>,
    player: Option<Arc<RemotePlayer>>,
    streams: HashMap<u32, tokio::task::JoinHandle<()>>,
}

pub struct RemoteMode {
    dir: PathBuf,
    link: ServerLink,
    inner: Mutex<Inner>,
}

fn text(error: burrata_remote::RemoteError) -> String {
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
            link: ServerLink::new(dir.clone(), secrets),
            dir,
            inner: Mutex::new(Inner::default()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn status_value(&self) -> Value {
        self.link.status_value()
    }

    fn client(&self) -> Result<Arc<RemoteClient>, String> {
        let profile = self.link.profile();
        if self.lock().profile != profile {
            self.reset();
            self.lock().profile = profile;
        }
        self.link.client()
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
        inner.profile = None;
    }

    pub async fn pair(
        &self,
        addresses: &[String],
        code: &str,
        fingerprint: Option<Fingerprint>,
        name: Option<&str>,
    ) -> Result<Value, String> {
        let status = self.link.pair(addresses, code, fingerprint, name).await?;
        self.reset();
        Ok(status)
    }

    pub fn forget(&self) -> Result<Value, String> {
        self.reset();
        self.link.forget()
    }

    pub async fn set_enabled(&self, enabled: bool) -> Result<Value, String> {
        let status = self.link.set_enabled(enabled).await?;
        self.reset();
        Ok(status)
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

pub async fn linked_call(dir: &std::path::Path, tool: &str, args: Value) -> Result<Value, String> {
    server_link::linked_call(dir, os_credential_store(), tool, args).await
}

#[tauri::command]
pub async fn remote_download(
    state: State<'_, RemoteMode>,
    action: String,
    args: Value,
) -> Result<Value, String> {
    let link = server_link::download_link(&state.dir, os_credential_store());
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
pub async fn server_link_tool(
    dir: &std::path::Path,
    tool: &str,
    args: Value,
) -> Result<Value, String> {
    server_link::server_link_tool(dir, os_credential_store(), tool, args).await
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
