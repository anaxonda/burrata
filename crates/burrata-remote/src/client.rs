//! HTTPS client for a paired daemon: every request carries the device token
//! and is verified against the pinned certificate fingerprint.
use crate::{pairing::normalize_address, pin::Fingerprint};
use burrata_core::api_version::{self, ClientInfo, Compatibility, ServerInfo};
use bytes::Bytes;
use serde_json::{json, Value};
use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

const MAX_BODY: usize = 16 * 1024 * 1024;
static CONNECT_TIMEOUT_MS: AtomicU64 = AtomicU64::new(8_000);
static CALL_TIMEOUT_MS: AtomicU64 = AtomicU64::new(60_000);

/// Lengthen the connect and call timeouts for this process: a test host running debug builds
/// under load (three concurrent 12,000-entry syncs) needs more than a phone on a network does.
pub fn set_timeouts(connect: Duration, call: Duration) {
    CONNECT_TIMEOUT_MS.store(connect.as_millis() as u64, Ordering::Relaxed);
    CALL_TIMEOUT_MS.store(call.as_millis() as u64, Ordering::Relaxed);
}

fn connect_timeout() -> Duration {
    Duration::from_millis(CONNECT_TIMEOUT_MS.load(Ordering::Relaxed))
}

fn call_timeout() -> Duration {
    Duration::from_millis(CALL_TIMEOUT_MS.load(Ordering::Relaxed))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteError {
    /// The server cannot be reached (offline, wrong address, not a daemon).
    Unreachable(String),
    /// The server presented a certificate other than the one paired with.
    PinMismatch,
    /// The device token was refused (revoked or never valid).
    Unauthorized,
    /// The daemon answered with an error.
    Daemon {
        status: u16,
        code: String,
        message: String,
    },
    /// A request this client refuses to send.
    Invalid(String),
    /// The server and this client are not compatible; the message says which
    /// side to update ("Update needed (server X, client Y)").
    UpdateNeeded(String),
}

impl std::fmt::Display for RemoteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreachable(message) => write!(f, "{message}"),
            Self::PinMismatch => write!(
                f,
                "The server's certificate is not the one this device was paired with. Pair again only if you trust the new certificate."
            ),
            Self::Unauthorized => write!(f, "The server no longer accepts this device. Pair again."),
            Self::Daemon { message, .. } => write!(f, "{message}"),
            Self::Invalid(message) | Self::UpdateNeeded(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for RemoteError {}

/// What a paired client needs to reach a daemon.
#[derive(Clone)]
pub struct Connection {
    /// Origin, e.g. `https://192.168.1.5:7878` (see [`normalize_address`]).
    pub address: String,
    /// Required for https; ignored for loopback http.
    pub fingerprint: Option<Fingerprint>,
    pub token: String,
}

impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connection")
            .field("address", &self.address)
            .field("fingerprint", &self.fingerprint)
            .field("token", &"[REDACTED]")
            .finish()
    }
}

/// The result of redeeming a one-time pairing code.
#[derive(Clone, PartialEq, Eq)]
pub struct PairedDevice {
    pub token: String,
    pub device_id: String,
    pub name: String,
    pub tier: String,
}

impl std::fmt::Debug for PairedDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairedDevice")
            .field("device_id", &self.device_id)
            .field("name", &self.name)
            .field("tier", &self.tier)
            .field("token", &"[REDACTED]")
            .finish()
    }
}

#[derive(Debug)]
pub struct Fetched {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub id: Option<String>,
    pub data: String,
}

pub struct RemoteClient {
    http: reqwest::Client,
    base: String,
    token: String,
    client: ClientInfo,
    server: std::sync::Mutex<Option<ServerInfo>>,
    /// Overrides the process-wide call timeout for this client (a sync batch may queue behind another).
    call_timeout: Option<Duration>,
}

static APP_INFO: std::sync::OnceLock<ClientInfo> = std::sync::OnceLock::new();

/// Register the embedding app's version and build once at start-up; every
/// client (and pairing request) then identifies as the app, not this library.
pub fn set_default_client_info(info: ClientInfo) {
    let _ = APP_INFO.set(info);
}

/// The registered app identity, else this library's own.
pub fn default_client_info() -> ClientInfo {
    if let Some(info) = APP_INFO.get() {
        return info.clone();
    }
    ClientInfo {
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        build_id: option_env!("BURRATA_BUILD_ID")
            .unwrap_or("unknown")
            .to_owned(),
        contract_version: api_version::CONTRACT_VERSION,
    }
}

/// Judge a response's `X-Burrata-Server` header (and a 426 refusal) against
/// this client. Returns the server's identity when it sent one.
async fn inspect(
    client: &ClientInfo,
    response: reqwest::Response,
) -> Result<(reqwest::Response, Option<ServerInfo>), RemoteError> {
    let server = response
        .headers()
        .get(api_version::SERVER_HEADER)
        .and_then(|value| value.to_str().ok())
        .and_then(ServerInfo::parse);
    if response.status().as_u16() == 426 {
        let body: Value = response.json().await.unwrap_or(Value::Null);
        let message = body
            .pointer("/error/message")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| "Update needed: this client is too old for the server.".to_owned());
        return Err(RemoteError::UpdateNeeded(message));
    }
    if let Some(info) = &server {
        if let Compatibility::UpdateNeeded(message) = api_version::check(client, info) {
            return Err(RemoteError::UpdateNeeded(message));
        }
    }
    Ok((response, server))
}

fn classify(error: reqwest::Error) -> RemoteError {
    // Walk the cause chain: rustls reports a failed pin as an
    // ApplicationVerificationFailure certificate error.
    let mut chain = String::new();
    let mut source: Option<&dyn std::error::Error> = Some(&error);
    while let Some(cause) = source {
        chain.push_str(&format!("{cause:?} {cause} "));
        source = cause.source();
    }
    if chain.contains("ApplicationVerificationFailure") {
        return RemoteError::PinMismatch;
    }
    if error.is_timeout() {
        return RemoteError::Unreachable("The server did not answer in time.".into());
    }
    if error.is_connect() {
        return RemoteError::Unreachable(
            "Cannot connect to the server. Check the address and that it is running.".into(),
        );
    }
    RemoteError::Unreachable(
        "The server closed the connection: it may be restarting. Try again in a few seconds."
            .into(),
    )
}

/// Only daemon API paths may be proxied: no other origin, no traversal.
pub fn check_target(target: &str) -> Result<(), RemoteError> {
    let bad = !target.starts_with("/v1/")
        || target.contains("..")
        || target.contains("//")
        || target.contains('#')
        || target.contains('\\')
        || target.chars().any(|c| c.is_control() || c == ' ');
    if bad {
        return Err(RemoteError::Invalid(
            "only Burrata server API paths can be requested".into(),
        ));
    }
    Ok(())
}

async fn daemon_error(response: reqwest::Response) -> RemoteError {
    let status = response.status().as_u16();
    if status == 401 {
        return RemoteError::Unauthorized;
    }
    let body: Value = response.json().await.unwrap_or(Value::Null);
    let error = body
        .pointer("/error")
        .or_else(|| body.pointer("/structuredContent/error"));
    RemoteError::Daemon {
        status,
        code: error
            .and_then(|e| e["code"].as_str())
            .unwrap_or("FAILED")
            .to_owned(),
        message: error
            .and_then(|e| e["message"].as_str())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("The server answered HTTP {status}.")),
    }
}

fn build(
    address: &str,
    fingerprint: Option<Fingerprint>,
) -> Result<(reqwest::Client, String), RemoteError> {
    let base = normalize_address(address).map_err(RemoteError::Invalid)?;
    let mut builder = reqwest::Client::builder()
        .connect_timeout(connect_timeout())
        // The token must never travel through a system proxy or a redirect.
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none());
    if base.starts_with("https://") {
        let pin = fingerprint.ok_or_else(|| {
            RemoteError::Invalid("an https server needs its certificate fingerprint".into())
        })?;
        let config = crate::pin::pinned_config(pin).map_err(RemoteError::Invalid)?;
        builder = builder.use_preconfigured_tls(config);
    }
    let http = builder
        .build()
        .map_err(|_| RemoteError::Invalid("cannot set up the connection".into()))?;
    Ok((http, base))
}

impl RemoteClient {
    pub fn new(connection: &Connection) -> Result<Self, RemoteError> {
        if connection.token.is_empty() {
            return Err(RemoteError::Invalid("no device token".into()));
        }
        let (http, base) = build(&connection.address, connection.fingerprint)?;
        Ok(Self {
            http,
            base,
            token: connection.token.clone(),
            client: default_client_info(),
            server: std::sync::Mutex::new(None),
            call_timeout: None,
        })
    }

    /// Allow each call of this client this long instead of the default.
    pub fn with_call_timeout(mut self, timeout: Duration) -> Self {
        self.call_timeout = Some(timeout);
        self
    }

    /// Identify the embedding app (its version and build) to the server.
    pub fn with_client_info(mut self, client: ClientInfo) -> Self {
        self.client = client;
        self
    }

    /// The server's identity from its latest response, once it has answered.
    pub fn server_info(&self) -> Option<ServerInfo> {
        self.server.lock().ok()?.clone()
    }

    /// How the latest server answer compares with this client: errors are
    /// already returned by calls, so this is for the soft warning.
    pub fn compatibility(&self) -> Compatibility {
        self.server_info()
            .map(|server| api_version::check(&self.client, &server))
            .unwrap_or(Compatibility::Compatible)
    }

    async fn checked(&self, response: reqwest::Response) -> Result<reqwest::Response, RemoteError> {
        let (response, server) = inspect(&self.client, response).await?;
        if let (Some(info), Ok(mut slot)) = (server, self.server.lock()) {
            *slot = Some(info);
        }
        Ok(response)
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    /// Redeem a one-time code for a device token (`POST /v1/pair/device`).
    /// `fingerprint` is the pin to verify (probe it first, or take it from the
    /// pairing link).
    pub async fn pair(
        address: &str,
        fingerprint: Option<Fingerprint>,
        code: &str,
        name: &str,
    ) -> Result<PairedDevice, RemoteError> {
        Self::pair_with_access(address, fingerprint, code, name, false).await
    }

    /// Pair with no code: the server accepts this device because Tailscale says it belongs to
    /// the same account as the server (`POST /v1/pair/device` with `tailnet`).
    pub async fn pair_tailnet(
        address: &str,
        fingerprint: Option<Fingerprint>,
        name: &str,
    ) -> Result<PairedDevice, RemoteError> {
        Self::pair_with_access(address, fingerprint, "", name, false).await
    }

    pub async fn pair_with_access(
        address: &str,
        fingerprint: Option<Fingerprint>,
        code: &str,
        name: &str,
        downloads_only: bool,
    ) -> Result<PairedDevice, RemoteError> {
        let (http, base) = build(address, fingerprint)?;
        let mut request = json!({"code":code,"name":name});
        if code.is_empty() {
            request["tailnet"] = json!(true);
        }
        if downloads_only {
            request["downloadsOnly"] = json!(true);
        }
        let response = http
            .post(format!("{base}/v1/pair/device"))
            .timeout(call_timeout())
            .header(
                api_version::CLIENT_HEADER,
                default_client_info().header_value(),
            )
            .json(&request)
            .send()
            .await
            .map_err(classify)?;
        let (response, _) = inspect(&default_client_info(), response).await?;
        if !response.status().is_success() {
            let status = response.status().as_u16();
            let error = daemon_error(response).await;
            // 401 here means a wrong code, not a revoked token.
            return Err(match error {
                RemoteError::Unauthorized => RemoteError::Daemon {
                    status,
                    code: "INVALID_CODE".into(),
                    message: "That code is wrong or has expired. Create a new one with `burrata-daemon pair`.".into(),
                },
                other => other,
            });
        }
        let body: Value = response
            .json()
            .await
            .map_err(|_| RemoteError::Unreachable("The server sent an unexpected reply.".into()))?;
        let field = |key: &str| body[key].as_str().map(str::to_owned);
        Ok(PairedDevice {
            token: field("token").ok_or_else(|| {
                RemoteError::Unreachable("The server sent an unexpected reply.".into())
            })?,
            device_id: field("deviceId").unwrap_or_default(),
            name: field("name").unwrap_or_default(),
            tier: field("tier").unwrap_or_default(),
        })
    }

    fn builder(&self, method: &str, target: &str) -> Result<reqwest::RequestBuilder, RemoteError> {
        check_target(target)?;
        let method = reqwest::Method::from_bytes(method.as_bytes())
            .ok()
            .filter(|m| matches!(m.as_str(), "GET" | "HEAD" | "POST"))
            .ok_or_else(|| RemoteError::Invalid("unsupported request method".into()))?;
        Ok(self
            .http
            .request(method, format!("{}{target}", self.base))
            .bearer_auth(&self.token)
            .header(api_version::CLIENT_HEADER, self.client.header_value()))
    }

    /// An authenticated request whose body the caller streams (audio).
    pub async fn stream_request(
        &self,
        method: &str,
        target: &str,
        range: Option<&str>,
    ) -> Result<reqwest::Response, RemoteError> {
        let mut request = self.builder(method, target)?;
        if let Some(range) = range {
            request = request.header(reqwest::header::RANGE, range);
        }
        let response = request.send().await.map_err(classify)?;
        self.checked(response).await
    }

    /// A buffered request (JSON calls, HEAD probes). The body is capped.
    pub async fn fetch(
        &self,
        method: &str,
        target: &str,
        body: Option<Vec<u8>>,
    ) -> Result<Fetched, RemoteError> {
        let mut request = self
            .builder(method, target)?
            .timeout(self.call_timeout.unwrap_or_else(call_timeout));
        if let Some(body) = body {
            request = request
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body);
        }
        let response = request.send().await.map_err(classify)?;
        let response = self.checked(response).await?;
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .filter(|(name, _)| {
                matches!(
                    name.as_str(),
                    "content-type"
                        | "content-length"
                        | "accept-ranges"
                        | "content-range"
                        | "x-burrata-duration"
                        | "x-burrata-start"
                        | "x-burrata-gain-db"
                )
            })
            .filter_map(|(name, value)| Some((name.to_string(), value.to_str().ok()?.to_owned())))
            .collect();
        let mut body = Vec::new();
        let mut response = response;
        while let Some(chunk) = response.chunk().await.map_err(classify)? {
            if body.len() + chunk.len() > MAX_BODY {
                return Err(RemoteError::Invalid(
                    "the server's reply is too large".into(),
                ));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Fetched {
            status,
            headers,
            body,
        })
    }

    /// Call a registry tool (`POST /v1/call`) and return its result.
    pub async fn call_tool(&self, name: &str, arguments: Value) -> Result<Value, RemoteError> {
        let body = serde_json::to_vec(&json!({"name": name, "arguments": arguments}))
            .map_err(|_| RemoteError::Invalid("arguments are not JSON".into()))?;
        let fetched = self.fetch("POST", "/v1/call", Some(body)).await?;
        let value: Value = serde_json::from_slice(&fetched.body).unwrap_or(Value::Null);
        if fetched.status == 401 {
            return Err(RemoteError::Unauthorized);
        }
        if fetched.status >= 400 || value["isError"].as_bool() == Some(true) {
            let error = value
                .pointer("/structuredContent/error")
                .or_else(|| value.pointer("/error"));
            return Err(RemoteError::Daemon {
                status: fetched.status,
                code: error
                    .and_then(|e| e["code"].as_str())
                    .unwrap_or("FAILED")
                    .to_owned(),
                message: error
                    .and_then(|e| e["message"].as_str())
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("The server answered HTTP {}.", fetched.status)),
            });
        }
        Ok(value["structuredContent"]["result"].clone())
    }

    /// Open `/v1/events` (server-sent events) for the given event names.
    pub async fn events(
        &self,
        names: &str,
        since: Option<u64>,
    ) -> Result<EventStream, RemoteError> {
        let mut target = format!(
            "/v1/events?names={}",
            url::form_urlencoded::byte_serialize(names.as_bytes()).collect::<String>()
        );
        if let Some(since) = since {
            target.push_str(&format!("&since={since}"));
        }
        let response = self
            .builder("GET", &target)?
            .header(reqwest::header::ACCEPT, "text/event-stream")
            .send()
            .await
            .map_err(classify)?;
        let response = self.checked(response).await?;
        if !response.status().is_success() {
            return Err(daemon_error(response).await);
        }
        Ok(EventStream {
            response,
            buffer: Vec::new(),
            id: None,
            data: Vec::new(),
        })
    }
}

/// A server-sent event stream, parsed incrementally.
pub struct EventStream {
    response: reqwest::Response,
    buffer: Vec<u8>,
    id: Option<String>,
    data: Vec<String>,
}

impl EventStream {
    /// The next event, `Ok(None)` when the server closed the stream.
    pub async fn next(&mut self) -> Result<Option<SseEvent>, RemoteError> {
        loop {
            while let Some(end) = self.buffer.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.buffer.drain(..=end).collect();
                let line = String::from_utf8_lossy(&line);
                let line = line.trim_end_matches(['\n', '\r']);
                if line.is_empty() {
                    if !self.data.is_empty() {
                        let event = SseEvent {
                            id: self.id.take(),
                            data: std::mem::take(&mut self.data).join("\n"),
                        };
                        return Ok(Some(event));
                    }
                    self.id = None;
                } else if let Some(value) = line.strip_prefix("data:") {
                    self.data
                        .push(value.strip_prefix(' ').unwrap_or(value).to_owned());
                } else if let Some(value) = line.strip_prefix("id:") {
                    self.id = Some(value.trim().to_owned());
                }
            }
            let chunk: Option<Bytes> = self.response.chunk().await.map_err(classify)?;
            match chunk {
                Some(chunk) => {
                    if self.buffer.len() + chunk.len() > MAX_BODY {
                        return Err(RemoteError::Invalid("event line too long".into()));
                    }
                    self.buffer.extend_from_slice(&chunk)
                }
                None => return Ok(None),
            }
        }
    }
}
