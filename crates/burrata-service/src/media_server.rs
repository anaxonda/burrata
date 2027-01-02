//! Burrata's read-only, account-scoped OpenSubsonic library and audio bridge.
use axum::{
    body::Body,
    extract::{Path as AxumPath, State},
    http::{header, HeaderMap, HeaderValue, Method, Response, StatusCode},
    routing::get,
    Router,
};
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine as _,
};
use burrata_core::models::{Settings, Track};
use burrata_engine::native_output::{AudioSource, AudioSourceDecodePolicy, AudioSourceDecoderHint};
use burrata_providers::connections::CredentialStore;
use burrata_providers::playback_sources::{ResolvedSource, ResolvedSourceOrigin};
use burrata_providers::subsonic_client::{canonical_endpoint, canonical_username, Client, Song};
use burrata_providers::{jellyfin_client, subsonic_cache, subsonic_login};
use burrata_store::storage::Store;
use futures_util::{stream, StreamExt, TryStreamExt};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

/// Where the sign-in passwords live. The desktop keeps its OS keyring entries (service and key
/// are the legacy names); everything else adapts a [`CredentialStore`] with [`StoreSecrets`].
pub trait ServerSecrets: Send + Sync {
    /// `Ok(None)` only when there is really no entry.
    fn get(&self, service: &str, key: &str) -> Result<Option<String>, String>;
    fn set(&self, service: &str, key: &str, secret: &str) -> Result<(), String>;
    /// Removing a missing entry is not an error.
    fn delete(&self, service: &str, key: &str) -> Result<(), String>;
}

/// A [`CredentialStore`] (the daemon's encrypted file store, a Keystore store) as server secrets.
pub struct StoreSecrets(pub Arc<dyn CredentialStore>);

impl ServerSecrets for StoreSecrets {
    fn get(&self, service: &str, key: &str) -> Result<Option<String>, String> {
        self.0.get(&format!("{service}:{key}"))
    }
    fn set(&self, service: &str, key: &str, secret: &str) -> Result<(), String> {
        self.0.set(&format!("{service}:{key}"), secret)
    }
    fn delete(&self, service: &str, key: &str) -> Result<(), String> {
        self.0.delete(&format!("{service}:{key}"))
    }
}

/// The desktop app's entries: OS keyring, under the `org.burrata.discovery.*` service
/// names. A daemon on the app's library reads the same ones.
pub struct KeyringSecrets;

impl ServerSecrets for KeyringSecrets {
    fn get(&self, service: &str, key: &str) -> Result<Option<String>, String> {
        burrata_providers::connections::os_secret_get(service, key)
    }
    fn set(&self, service: &str, key: &str, secret: &str) -> Result<(), String> {
        burrata_providers::connections::os_secret_set(service, key, secret)
    }
    fn delete(&self, service: &str, key: &str) -> Result<(), String> {
        burrata_providers::connections::os_secret_delete(service, key)
    }
}

/// Passwords kept in memory for this run only (tests; a host with no credential store).
#[derive(Default)]
pub struct MemoryServerSecrets(Mutex<HashMap<String, String>>);

impl ServerSecrets for MemoryServerSecrets {
    fn get(&self, service: &str, key: &str) -> Result<Option<String>, String> {
        let map = self.0.lock().map_err(|_| "credential store poisoned")?;
        Ok(map.get(&format!("{service}:{key}")).cloned())
    }
    fn set(&self, service: &str, key: &str, secret: &str) -> Result<(), String> {
        let mut map = self.0.lock().map_err(|_| "credential store poisoned")?;
        map.insert(format!("{service}:{key}"), secret.to_owned());
        Ok(())
    }
    fn delete(&self, service: &str, key: &str) -> Result<(), String> {
        let mut map = self.0.lock().map_err(|_| "credential store poisoned")?;
        map.remove(&format!("{service}:{key}"));
        Ok(())
    }
}

const PREF: &str = "subsonic.connection.v1";
const KEYRING_SERVICE: &str = "org.burrata.discovery.subsonic";
const ALBUM_PAGE: usize = 250;
const SONG_PAGE: usize = 250;
const MAX_ALBUMS: usize = 40_000;
const AUDIO_LEASE_TTL: Duration = Duration::from_secs(12 * 60 * 60);
/// Idle leases kept for reuse. Leases that are open or were used recently are
/// never evicted for a newer one (a busy shared queue must not break a seek on
/// the desktop's own track); only [`MAX_LIVE_LEASES`] bounds those.
const MAX_LEASES: usize = 64;
const MAX_LIVE_LEASES: usize = 512;
const LEASE_GRACE: Duration = Duration::from_secs(10 * 60);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Subsonic,
    Jellyfin,
}

impl Protocol {
    fn provider(self) -> &'static str {
        match self {
            Self::Subsonic => "subsonic",
            Self::Jellyfin => "jellyfin",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Subsonic => "Subsonic",
            Self::Jellyfin => "Jellyfin",
        }
    }
    fn preference(self) -> &'static str {
        match self {
            Self::Subsonic => PREF,
            Self::Jellyfin => "jellyfin.connection.v1",
        }
    }
    fn keyring_service(self) -> &'static str {
        match self {
            Self::Subsonic => KEYRING_SERVICE,
            Self::Jellyfin => "org.burrata.discovery.jellyfin",
        }
    }
    fn bridge_route(self) -> &'static str {
        match self {
            Self::Subsonic => "subsonic-audio",
            Self::Jellyfin => "jellyfin-audio",
        }
    }
}

#[derive(Clone)]
enum ServerClient {
    Subsonic(Client),
    Jellyfin(jellyfin_client::Client),
}

impl ServerClient {
    async fn connect(
        protocol: Protocol,
        endpoint: &str,
        username: &str,
        password: String,
        profile: &str,
    ) -> Result<Self, String> {
        match protocol {
            Protocol::Subsonic => Client::connect(endpoint, username, password)
                .await
                .map(Self::Subsonic),
            Protocol::Jellyfin => jellyfin_client::Client::connect_with_device_id(
                endpoint,
                username,
                password,
                profile,
                env!("CARGO_PKG_VERSION"),
            )
            .await
            .map(Self::Jellyfin),
        }
    }
    async fn song_catalog_page(
        &self,
        offset: usize,
        limit: usize,
    ) -> Result<(Vec<Song>, usize), String> {
        match self {
            Self::Subsonic(c) => c.song_catalog_page(offset, limit).await,
            Self::Jellyfin(c) => c.song_catalog_page(offset, limit).await,
        }
    }
    async fn song(&self, id: &str) -> Result<Song, String> {
        match self {
            Self::Subsonic(c) => c.song(id).await,
            Self::Jellyfin(c) => c.song(id).await,
        }
    }
    async fn album_cover_id(&self, id: &str) -> Result<Option<String>, String> {
        match self {
            Self::Subsonic(c) => c.album_cover_id(id).await,
            Self::Jellyfin(c) => c.album_cover_id(id).await,
        }
    }
    async fn cover_art(&self, id: &str) -> Result<(&'static str, Vec<u8>), String> {
        match self {
            Self::Subsonic(c) => c.cover_art(id).await,
            Self::Jellyfin(c) => c.cover_art(id).await,
        }
    }
    async fn stream(
        &self,
        id: &str,
        range: Option<HeaderValue>,
    ) -> Result<reqwest::Response, String> {
        match self {
            Self::Subsonic(c) => c.stream(id, range).await,
            Self::Jellyfin(c) => c.stream(id, range).await,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Configuration {
    endpoint: String,
    username: String,
    /// Signed in with the server's own Jellyfin API key (kept in the credential store, never
    /// shown or synced to another device) instead of a password.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    api_key: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    authenticated_account: Option<String>,
    visible: bool,
    allow_fallback: bool,
}

impl Configuration {
    fn account(&self) -> String {
        scope_hash(
            self.endpoint.as_bytes(),
            self.authenticated_account
                .as_deref()
                .unwrap_or(&self.username)
                .as_bytes(),
        )
    }
}

fn read_configuration(store: &Store, protocol: Protocol) -> Result<Option<Configuration>, String> {
    store
        .get_json_preference(protocol.preference())?
        .filter(|value| !value.is_null())
        .map(|value| {
            serde_json::from_value(value)
                .map_err(|_| format!("Invalid {} preferences", protocol.label()))
        })
        .transpose()
}

pub fn suppress_automatic_login(store: &Store) -> Result<(), String> {
    store.set_json_preference(PREF, &serde_json::Value::Null)
}

/// Library restores retain the existing device connection. The backup itself
/// contains only saved track references and never carries a connection.
pub fn preserve_current_connection(current: &Store, staged: &Store) -> Result<usize, String> {
    let mut skipped = 0;
    for protocol in [Protocol::Subsonic, Protocol::Jellyfin] {
        let key = protocol.preference();
        // Only decoding is optional. A storage failure still aborts staging.
        if let Some(raw) = current.read_json_preference_raw(key)? {
            match serde_json::from_str::<Option<Configuration>>(&raw) {
                Ok(config) => staged.set_json_preference(key, &json!(config))?,
                Err(_) => {
                    skipped += 1;
                    // Absence would prompt discovery of a different saved login.
                    if protocol == Protocol::Subsonic {
                        suppress_automatic_login(staged)?;
                    }
                }
            }
        }
    }
    Ok(skipped)
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    endpoint: Option<String>,
    username: Option<String>,
    visible: bool,
    allow_fallback: bool,
    track_count: usize,
    can_seed: bool,
    strawberry_found: bool,
    refresh_after_login: bool,
    snapshot_stale: bool,
    warning: Option<String>,
    /// Browsing with the server's Jellyfin API key rather than a password.
    uses_server_key: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    tracks: Vec<Track>,
    total: usize,
    snapshot_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", content = "trackId", rename_all = "camelCase")]
pub enum BrowseScope {
    Artist(String),
    Album(String),
}

#[derive(Clone)]
struct Lease {
    expected_etag: Option<String>,
    issued: Instant,
    account: String,
    id: String,
    used: Arc<Mutex<Instant>>,
    /// Open response bodies; a lease with any is pinned.
    open: Arc<std::sync::atomic::AtomicUsize>,
}

impl Lease {
    fn new(account: &str, id: String) -> Self {
        let now = Instant::now();
        Self {
            issued: now,
            expected_etag: None,
            account: account.into(),
            id,
            used: Arc::new(Mutex::new(now)),
            open: Arc::default(),
        }
    }

    fn touch(&self) {
        if let Ok(mut used) = self.used.lock() {
            *used = Instant::now();
        }
    }

    fn idle_for(&self) -> Option<Duration> {
        (self.open.load(Ordering::SeqCst) == 0)
            .then(|| self.used.lock().map_or(Duration::ZERO, |u| u.elapsed()))
    }
}

/// Held by a response body: keeps its lease pinned until the body is dropped.
struct LeaseOpen(Arc<std::sync::atomic::AtomicUsize>, Lease);

impl LeaseOpen {
    fn new(lease: &Lease) -> Self {
        lease.open.fetch_add(1, Ordering::SeqCst);
        Self(lease.open.clone(), lease.clone())
    }
}

impl Drop for LeaseOpen {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
        self.1.touch();
    }
}

/// Insert `lease`, evicting only idle ones beyond [`MAX_LEASES`]: the longest
/// idle first, and nothing used within [`LEASE_GRACE`] unless the hard bound
/// of [`MAX_LIVE_LEASES`] would otherwise be exceeded.
/// Refused (and nothing inserted) when every one of [`MAX_LIVE_LEASES`] is
/// open or pinned.
fn admit_lease(
    leases: &mut HashMap<String, Lease>,
    token: String,
    lease: Lease,
) -> Result<(), &'static str> {
    leases.retain(|_, lease| lease.issued.elapsed() < AUDIO_LEASE_TTL);
    while leases.len() >= MAX_LEASES {
        let hard = leases.len() >= MAX_LIVE_LEASES;
        let victim = leases
            .iter()
            .filter_map(|(key, lease)| lease.idle_for().map(|idle| (key, idle)))
            .filter(|(_, idle)| hard || *idle >= LEASE_GRACE)
            .max_by_key(|(_, idle)| *idle)
            .map(|(key, _)| key.clone());
        match victim {
            Some(key) => leases.remove(&key),
            None => break,
        };
    }
    if leases.len() >= MAX_LIVE_LEASES {
        return Err("Too many audio streams are open; try again shortly");
    }
    leases.insert(token, lease);
    Ok(())
}

pub struct Service {
    store: Arc<Store>,
    secrets: Arc<dyn ServerSecrets>,
    protocol: Protocol,
    cache_path: PathBuf,
    profile: String,
    cache: OnceLock<Mutex<Connection>>,
    configured_client: tokio::sync::Mutex<Option<(String, ServerClient)>>,
    automatic_login_attempted: AtomicBool,
    updates: tokio::sync::Mutex<()>,
    bridge_base: OnceLock<String>,
    leases: Mutex<HashMap<String, Lease>>,
}

impl Service {
    pub fn new(
        store: Arc<Store>,
        profile_dir: &Path,
        secrets: Arc<dyn ServerSecrets>,
    ) -> Arc<Self> {
        Self::new_for(store, profile_dir, Protocol::Subsonic, secrets)
    }

    pub fn new_for(
        store: Arc<Store>,
        profile_dir: &Path,
        protocol: Protocol,
        secrets: Arc<dyn ServerSecrets>,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            secrets,
            protocol,
            cache_path: profile_dir.join(protocol.provider()).join("catalog.sqlite"),
            profile: profile_scope(profile_dir),
            cache: OnceLock::new(),
            configured_client: tokio::sync::Mutex::new(None),
            automatic_login_attempted: AtomicBool::new(false),
            updates: tokio::sync::Mutex::new(()),
            bridge_base: OnceLock::new(),
            leases: Mutex::default(),
        })
    }

    pub fn router(self: &Arc<Self>) -> Router {
        Router::new()
            .route(
                &format!("/{}/{{token}}", self.protocol.bridge_route()),
                get(audio).head(audio),
            )
            .with_state(self.clone())
    }

    pub fn set_base_url(&self, url: String) {
        let _ = self.bridge_base.set(url.trim_end_matches('/').to_owned());
    }

    fn cache(&self) -> Result<&Mutex<Connection>, String> {
        if let Some(cache) = self.cache.get() {
            return Ok(cache);
        }
        let dir = self
            .cache_path
            .parent()
            .ok_or("Invalid music server cache path")?;
        std::fs::create_dir_all(dir)
            .map_err(|_| "Could not prepare the music server cache directory")?;
        let connection = subsonic_cache::open(&self.cache_path)?;
        Ok(self.cache.get_or_init(|| Mutex::new(connection)))
    }

    fn with_cache<T>(
        &self,
        read: impl FnOnce(&mut Connection) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut conn = self
            .cache()?
            .lock()
            .map_err(|_| format!("{} catalog unavailable", self.protocol.label()))?;
        read(&mut conn)
    }

    fn configuration(&self) -> Result<Option<Configuration>, String> {
        read_configuration(&self.store, self.protocol)
    }

    fn account_config(&self) -> Result<Configuration, String> {
        self.configuration()?.ok_or_else(|| {
            format!(
                "Connect a {} server in Settings first",
                self.protocol.label()
            )
        })
    }

    fn keyring_id(&self, account: &str) -> String {
        format!("{}-{account}", self.profile)
    }

    async fn client(&self, expected: &Configuration) -> Result<ServerClient, String> {
        let mut slot = self.configured_client.lock().await;
        let account = expected.account();
        self.check_current_account(&account)?;
        if let Some((active, client)) = slot.as_ref() {
            if active == &account {
                return Ok(client.clone());
            }
        }
        let key = self.keyring_id(&account);
        let protocol = self.protocol;
        let secrets = self.secrets.clone();
        let password = tokio::task::spawn_blocking(move || {
            secrets
                .get(protocol.keyring_service(), &key)
                .ok()
                .flatten()
                .ok_or_else(|| {
                    format!(
                        "{} password unavailable in the credential store",
                        protocol.label()
                    )
                })
        })
        .await
        .map_err(|_| format!("Could not read the {} password", protocol.label()))??;
        let client = if expected.api_key {
            let (jellyfin, _) = jellyfin_client::Client::connect_with_api_key(
                &expected.endpoint,
                &password,
                Some(&expected.username),
                &self.profile,
                env!("CARGO_PKG_VERSION"),
            )
            .await?;
            ServerClient::Jellyfin(jellyfin)
        } else {
            ServerClient::connect(
                protocol,
                &expected.endpoint,
                &expected.username,
                password,
                &self.profile,
            )
            .await?
        };
        if let ServerClient::Jellyfin(jellyfin) = &client {
            if expected.authenticated_account.as_deref() != Some(jellyfin.account_identity()) {
                return Err("The Jellyfin account changed. Reconnect it in Settings.".into());
            }
        }
        self.check_current_account(&account)?;
        *slot = Some((account, client.clone()));
        Ok(client)
    }

    fn check_current_account(&self, expected: &str) -> Result<(), String> {
        if self
            .configuration()?
            .is_some_and(|config| config.account() == expected)
        {
            Ok(())
        } else {
            Err(format!("The {} connection changed", self.protocol.label()))
        }
    }

    pub async fn status_with_existing_login(self: &Arc<Self>) -> Result<Status, String> {
        // A saved connection or explicit disconnect (JSON null) always wins.
        if self.protocol == Protocol::Jellyfin
            || self
                .store
                .get_json_preference(self.protocol.preference())?
                .is_some()
            || self.automatic_login_attempted.swap(true, Ordering::AcqRel)
        {
            let Ok(_update) = self.updates.try_lock() else {
                return self.status();
            };
            let configuration = self.configuration()?;
            self.sync_library_catalog(configuration.clone()).await?;
            let mut status = self.status()?;
            if let Some(config) = configuration {
                status.snapshot_stale =
                    self.with_cache(|conn| subsonic_cache::needs_refresh(conn, &config.account()))?;
            }
            return Ok(status);
        }
        let Some(login) = subsonic_login::discover_strawberry().await else {
            return self.status();
        };
        let _update = self.updates.lock().await;
        if self
            .store
            .get_json_preference(self.protocol.preference())?
            .is_some()
        {
            return self.status();
        }
        match self
            .connect_locked(&login.endpoint, &login.username, login.password)
            .await
        {
            Ok(mut status) => {
                status.refresh_after_login = true;
                Ok(status)
            }
            Err(_) => Ok(Status {
                warning: Some(
                    "Could not use Strawberry’s saved Subsonic login. You can connect manually."
                        .into(),
                ),
                ..self.status()?
            }),
        }
    }

    pub async fn connect(
        self: &Arc<Self>,
        endpoint: &str,
        username: &str,
        password: String,
    ) -> Result<Status, String> {
        let _update = self.updates.lock().await;
        let connected = self.connect_locked(endpoint, username, password).await;
        if connected.is_ok() {
            burrata_providers::connections::connections_changed_for(&self.store);
        }
        connected
    }

    async fn connect_locked(
        self: &Arc<Self>,
        endpoint: &str,
        username: &str,
        password: String,
    ) -> Result<Status, String> {
        if (self.protocol == Protocol::Subsonic && password.is_empty()) || password.len() > 4096 {
            return Err(format!("Enter a valid {} password", self.protocol.label()));
        }
        let mut config = Configuration {
            api_key: false,
            endpoint: canonical_endpoint(endpoint)?,
            username: canonical_username(username)?,
            authenticated_account: None,
            visible: true,
            allow_fallback: false,
        };
        let protocol = self.protocol;
        let client = ServerClient::connect(
            protocol,
            &config.endpoint,
            &config.username,
            password.clone(),
            &self.profile,
        )
        .await?;
        if let ServerClient::Jellyfin(jellyfin) = &client {
            config.authenticated_account = Some(jellyfin.account_identity().to_owned());
        }
        self.finish_connect(config, client, password).await
    }

    /// Browse a Jellyfin server with the API key the server already holds (the Lidarr/Jellyfin
    /// connector's key). The key goes from the connector's credential to this connection's own
    /// credential entry on this machine; it is never returned, logged or sent to a client.
    /// `user` names the Jellyfin user whose library is browsed; the first administrator otherwise.
    pub async fn connect_with_key(
        self: &Arc<Self>,
        endpoint: &str,
        user: Option<&str>,
        api_key: String,
    ) -> Result<Status, String> {
        if self.protocol != Protocol::Jellyfin {
            return Err("Only a Jellyfin server can be used with an API key".into());
        }
        let _update = self.updates.lock().await;
        let endpoint = canonical_endpoint(endpoint)?;
        let (jellyfin, name) = jellyfin_client::Client::connect_with_api_key(
            &endpoint,
            &api_key,
            user,
            &self.profile,
            env!("CARGO_PKG_VERSION"),
        )
        .await?;
        let config = Configuration {
            api_key: true,
            endpoint,
            username: name,
            authenticated_account: Some(jellyfin.account_identity().to_owned()),
            visible: true,
            allow_fallback: false,
        };
        self.finish_connect(config, ServerClient::Jellyfin(jellyfin), api_key)
            .await
    }

    async fn finish_connect(
        self: &Arc<Self>,
        mut config: Configuration,
        client: ServerClient,
        password: String,
    ) -> Result<Status, String> {
        let protocol = self.protocol;
        let account = config.account();
        let previous = self.configuration()?;
        if let Some(previous) = &previous {
            if previous.account() == account {
                config.visible = previous.visible;
                config.allow_fallback = previous.allow_fallback;
            }
        }
        // A usable cache is required before persisting a connection or password.
        self.cache()?;
        let key = self.keyring_id(&account);
        let secrets = self.secrets.clone();
        tokio::task::spawn_blocking(move || {
            secrets
                .set(protocol.keyring_service(), &key, &password)
                .map_err(|_| {
                    format!(
                        "Could not save the {} password in the credential store",
                        protocol.label()
                    )
                })
        })
        .await
        .map_err(|_| format!("Could not open the {} credential store", protocol.label()))??;
        if let Err(error) = self.store.save_server_library_connection(
            protocol.provider(),
            protocol.preference(),
            Some(&account),
            config.visible,
            &json!(&config),
        ) {
            if previous
                .as_ref()
                .is_none_or(|previous| previous.account() != account)
            {
                remove_password(&self.secrets, protocol, self.keyring_id(&account)).await;
            }
            return Err(error);
        }
        *self.configured_client.lock().await = Some((account.clone(), client));
        self.clear_leases();
        self.sync_library_catalog(Some(config)).await?;
        let mut status = self.status()?;
        status.refresh_after_login = status.track_count == 0;
        if let Some(previous) = previous.filter(|previous| previous.account() != account) {
            status.warning = remove_password(
                &self.secrets,
                protocol,
                self.keyring_id(&previous.account()),
            )
            .await;
        }
        Ok(status)
    }

    /// The saved sign-in for device sync: server, user and password, read from
    /// the system keyring. The password is never logged or shown.
    pub fn sync_export(&self) -> Option<crate::device_sync::connections::ConnItem> {
        let config = self.configuration().ok()??;
        // The server's own API key never travels to another device.
        if config.api_key {
            return None;
        }
        let password = self
            .secrets
            .get(
                self.protocol.keyring_service(),
                &self.keyring_id(&config.account()),
            )
            .ok()??;
        Some(crate::device_sync::connections::ConnItem {
            provider: match self.protocol {
                Protocol::Subsonic => "navidrome",
                Protocol::Jellyfin => "jellyfin",
            }
            .into(),
            secret: password,
            settings: json!({
                "endpoint": config.endpoint,
                "username": config.username,
                "secretKind": "password",
            }),
        })
    }

    pub fn sync_has(&self) -> bool {
        self.configuration().ok().flatten().is_some()
    }

    /// Sign in with a synced item on this device (checks the server first).
    pub async fn sync_store(
        self: &Arc<Self>,
        item: crate::device_sync::connections::ConnItem,
    ) -> Result<(), String> {
        let endpoint = item.settings["endpoint"].as_str().ok_or("missing server")?;
        // A Jellyfin password signs in with AuthenticateByName; a token or
        // API key uses the verified API-key path and stays a key connection.
        if self.protocol == Protocol::Jellyfin && !item.is_password() {
            let username = item.settings["username"].as_str();
            return self
                .connect_with_key(endpoint, username, item.secret.clone())
                .await
                .map(|_| ());
        }
        let username = item.settings["username"].as_str().ok_or("missing user")?;
        self.connect(endpoint, username, item.secret.clone())
            .await
            .map(|_| ())
    }

    pub async fn disconnect(&self) -> Result<Status, String> {
        let _update = self.updates.lock().await;
        if let Some(config) = self.configuration()? {
            self.store.save_server_library_connection(
                self.protocol.provider(),
                self.protocol.preference(),
                None,
                false,
                &serde_json::Value::Null,
            )?;
            *self.configured_client.lock().await = None;
            self.clear_leases();
            let key = self.keyring_id(&config.account());
            return Ok(Status {
                warning: remove_password(&self.secrets, self.protocol, key).await,
                ..Status::default()
            });
        }
        self.status()
    }

    fn clear_leases(&self) {
        if let Ok(mut leases) = self.leases.lock() {
            leases.clear();
        }
    }

    pub async fn preferences(
        self: &Arc<Self>,
        visible: bool,
        allow_fallback: bool,
    ) -> Result<Status, String> {
        let _update = self.updates.lock().await;
        let mut config = self.account_config()?;
        config.visible = visible;
        config.allow_fallback = allow_fallback;
        self.store.save_server_library_connection(
            self.protocol.provider(),
            self.protocol.preference(),
            Some(&config.account()),
            config.visible,
            &json!(config),
        )?;
        self.sync_library_catalog(Some(config)).await?;
        self.status()
    }

    async fn sync_library_catalog(
        self: &Arc<Self>,
        configuration: Option<Configuration>,
    ) -> Result<(), String> {
        let service = self.clone();
        tokio::task::spawn_blocking(move || {
            let provider = service.protocol.provider();
            let Some(config) = configuration.filter(|config| config.visible) else {
                return service.store.show_server_library_catalog(provider, None);
            };
            let account = config.account();
            let stored_revision = service
                .store
                .server_library_catalog_revision(provider, &account)?;
            let snapshot = service.with_cache(|conn| {
                let Some(revision) = subsonic_cache::revision(conn, &account)? else {
                    return Ok(None);
                };
                if stored_revision.as_deref() == Some(revision.as_str()) {
                    return Ok(Some((revision, None)));
                }
                Ok(Some((
                    revision,
                    Some(subsonic_cache::catalog_entries(conn, &account)?),
                )))
            })?;
            match snapshot {
                Some((revision, Some(songs))) => {
                    let tracks = songs
                        .iter()
                        .map(|song| server_track(provider, &account, song))
                        .collect::<Vec<_>>();
                    service
                        .store
                        .replace_server_library_catalog(provider, &account, &revision, &tracks)
                }
                Some((_, None)) => service
                    .store
                    .show_server_library_catalog(provider, Some(&account)),
                None => service.store.show_server_library_catalog(provider, None),
            }
        })
        .await
        .map_err(|_| {
            format!(
                "Could not synchronize the {} Library catalog",
                self.protocol.label()
            )
        })?
    }

    pub fn status(&self) -> Result<Status, String> {
        let Some(config) = self.configuration()? else {
            return Ok(Status::default());
        };
        let account = config.account();
        let (track_count, can_seed) = self.with_cache(|conn| {
            Ok((
                subsonic_cache::count(conn, &account)?,
                subsonic_cache::can_seed(conn, &account)?,
            ))
        })?;
        Ok(Status {
            endpoint: Some(config.endpoint),
            username: Some(config.username),
            visible: config.visible,
            allow_fallback: config.allow_fallback,
            track_count,
            can_seed,
            strawberry_found: self.protocol == Protocol::Subsonic
                && strawberry_default_path().is_some(),
            refresh_after_login: false,
            snapshot_stale: false,
            warning: None,
            uses_server_key: config.api_key,
        })
    }

    pub fn page(
        &self,
        query: &str,
        offset: usize,
        limit: usize,
        scope: Option<BrowseScope>,
    ) -> Result<Page, String> {
        let Some(config) = self.configuration()?.filter(|config| config.visible) else {
            return Ok(Page {
                tracks: Vec::new(),
                total: 0,
                snapshot_id: None,
            });
        };
        let account = config.account();
        let (songs, total, snapshot_id) = self.with_cache(|conn| {
            let representative = match scope.as_ref() {
                Some(BrowseScope::Artist(track_id) | BrowseScope::Album(track_id)) => {
                    let id = track_id
                        .strip_prefix(&format!("{}:", self.protocol.provider()))
                        .and_then(reference_id)
                        .filter(|(owner, _)| *owner == account)
                        .ok_or_else(|| {
                            format!(
                                "This track belongs to a different {} account",
                                self.protocol.label()
                            )
                        })?
                        .1;
                    Some(
                        subsonic_cache::catalog_song(conn, &account, &id)?.ok_or_else(|| {
                            format!(
                                "This track is no longer in the {} catalog",
                                self.protocol.label()
                            )
                        })?,
                    )
                }
                None => None,
            };
            let filter = match (scope.as_ref(), representative.as_ref()) {
                (Some(BrowseScope::Album(_)), Some(song)) => Some(subsonic_cache::Scope::Album(
                    song.album_id
                        .as_deref()
                        .ok_or("This server did not provide an album ID")?,
                )),
                (Some(BrowseScope::Artist(_)), Some(song)) => {
                    Some(match song.artist_id.as_deref() {
                        Some(id) => subsonic_cache::Scope::ArtistId(id),
                        None => subsonic_cache::Scope::ArtistName(
                            song.artist
                                .as_deref()
                                .ok_or("This server did not provide an artist")?,
                        ),
                    })
                }
                _ => None,
            };
            let (songs, total) =
                subsonic_cache::page(conn, &account, query, offset, limit, filter)?;
            Ok((songs, total, subsonic_cache::revision(conn, &account)?))
        })?;
        self.check_current_account(&account)?;
        Ok(Page {
            tracks: songs
                .iter()
                .map(|song| server_track(self.protocol.provider(), &account, song))
                .collect(),
            total,
            snapshot_id,
        })
    }

    pub async fn track_artwork(&self, track_id: &str) -> Result<Option<String>, String> {
        let Some((account, id)) = track_id
            .strip_prefix(&format!("{}:", self.protocol.provider()))
            .and_then(reference_id)
        else {
            return Ok(None);
        };
        let Some(config) = self
            .configuration()?
            .filter(|config| config.account() == account)
        else {
            return Ok(None);
        };
        let Some(cached) =
            self.with_cache(|conn| subsonic_cache::catalog_song(conn, account, &id))?
        else {
            return Ok(None);
        };
        let client = self.client(&config).await?;
        let mut attempted = HashSet::new();
        let mut album_id = cached.album_id;
        let mut cover = cached.cover_art;
        for refresh_song in [false, true] {
            self.check_current_account(account)?;
            if refresh_song {
                if let Ok(song) = client.song(&id).await {
                    cover = song.cover_art;
                    album_id = song.album_id;
                }
            }
            if let Some(cover) = cover.take().filter(|cover| attempted.insert(cover.clone())) {
                if let Ok((mime, bytes)) = client.cover_art(&cover).await {
                    self.check_current_account(account)?;
                    return Ok(Some(format!(
                        "data:{mime};base64,{}",
                        STANDARD.encode(bytes)
                    )));
                }
            }
        }
        let Some(album_id) = album_id else {
            return Ok(None);
        };
        self.check_current_account(account)?;
        let Some(cover) = client.album_cover_id(&album_id).await? else {
            return Ok(None);
        };
        if attempted.contains(&cover) {
            return Ok(None);
        }
        self.check_current_account(account)?;
        let (mime, bytes) = client.cover_art(&cover).await?;
        self.check_current_account(account)?;
        Ok(Some(format!(
            "data:{mime};base64,{}",
            STANDARD.encode(bytes)
        )))
    }

    pub async fn refresh(self: &Arc<Self>) -> Result<Status, String> {
        let _update = self
            .updates
            .try_lock()
            .map_err(|_| format!("A {} update is already running", self.protocol.label()))?;
        let config = self.account_config()?;
        self.refresh_configured(config).await
    }

    async fn refresh_configured(self: &Arc<Self>, config: Configuration) -> Result<Status, String> {
        let account = config.account();
        let client = self.client(&config).await?;
        let songs = match &client {
            ServerClient::Subsonic(client) if !client.supports_song_catalog() => {
                Self::catalog_from_albums(client).await?
            }
            _ => Self::catalog_from_songs(&client).await?,
        };
        let service = self.clone();
        tokio::task::spawn_blocking(move || {
            service.check_current_account(&account)?;
            service.with_cache(|conn| subsonic_cache::replace(conn, &account, &songs, false))
        })
        .await
        .map_err(|_| format!("Could not save the {} catalog", self.protocol.label()))??;
        self.sync_library_catalog(Some(config)).await?;
        self.status()
    }

    async fn catalog_from_songs(client: &ServerClient) -> Result<Vec<Song>, String> {
        let mut songs = Vec::new();
        let mut seen = HashSet::new();
        let mut offset = 0;
        loop {
            let (page, consumed) = client.song_catalog_page(offset, SONG_PAGE).await?;
            if consumed == 0 {
                return Ok(songs);
            }
            offset += consumed;
            if offset > subsonic_cache::MAX_SONGS {
                return Err("The server song count exceeds the supported catalog size".into());
            }
            if page.iter().any(|song| !seen.insert(song.id.clone())) {
                return Err(
                    "The server song list repeated an earlier page; previous catalog retained"
                        .into(),
                );
            }
            songs.extend(page);
        }
    }

    async fn catalog_from_albums(client: &Client) -> Result<Vec<Song>, String> {
        let mut songs = Vec::new();
        let mut seen_albums = HashSet::new();
        let mut seen_songs = HashSet::new();
        let mut offset = 0;
        loop {
            let albums = client.album_page(offset, ALBUM_PAGE).await?;
            if albums.len() > ALBUM_PAGE || offset + albums.len() > MAX_ALBUMS {
                return Err("The Subsonic album count exceeds the supported catalog size".into());
            }
            if albums
                .iter()
                .any(|album| !seen_albums.insert(album.id.clone()))
            {
                return Err(
                    "The Subsonic album list repeated an earlier page; previous catalog retained"
                        .into(),
                );
            }
            let length = albums.len();
            let pages = stream::iter(albums.into_iter().map(|album| {
                let client = client.clone();
                async move {
                    let mut tracks = client.album(&album.id).await?;
                    for track in &mut tracks {
                        if track.album_id.as_ref().is_some_and(|id| id != &album.id) {
                            return Err("Subsonic returned a track from a different album".into());
                        }
                        track.album_id = Some(album.id.clone());
                        if track.album.is_none() {
                            track.album = Some(album.title.clone());
                        }
                        if track.album_artist.is_none() {
                            track.album_artist = album.artist.clone();
                        }
                    }
                    Ok::<_, String>(tracks)
                }
            }))
            .buffered(6);
            futures_util::pin_mut!(pages);
            while let Some(mut tracks) = pages.try_next().await? {
                if tracks
                    .iter()
                    .any(|track| !seen_songs.insert(track.id.clone()))
                {
                    return Err("The Subsonic snapshot has conflicting song identities; previous catalog retained".into());
                }
                if songs.len() + tracks.len() > subsonic_cache::MAX_SONGS {
                    return Err("The Subsonic song count exceeds the supported catalog size".into());
                }
                songs.append(&mut tracks);
            }
            offset += length;
            if length < ALBUM_PAGE {
                break;
            }
        }
        Ok(songs)
    }

    pub async fn import_strawberry(
        self: &Arc<Self>,
        path: Option<PathBuf>,
    ) -> Result<Status, String> {
        let _update = self
            .updates
            .try_lock()
            .map_err(|_| "A Subsonic update is already running")?;
        let config = self.account_config()?;
        let account = config.account();
        if !self.with_cache(|conn| subsonic_cache::can_seed(conn, &account))? {
            return Err("This account already has a Burrata Subsonic catalog".into());
        }
        let path = path
            .or_else(strawberry_default_path)
            .ok_or("Choose the Strawberry database first")?;
        let songs = tokio::task::spawn_blocking(move || subsonic_cache::strawberry(&path))
            .await
            .map_err(|_| "Could not read the Strawberry cache")??;
        let client = self.client(&config).await?;
        // Strawberry has no trustworthy account field per row. Sample IDs across
        // the cache and check exact catalog metadata against the authenticated server.
        let stride = (songs.len() / 8).max(1);
        let samples = songs
            .iter()
            .step_by(stride)
            .take(8)
            .cloned()
            .collect::<Vec<_>>();
        stream::iter(samples)
            .map(|expected| {
                let client = client.clone();
                async move {
                    let found = client.song(&expected.id).await?;
                    if !seed_identity_agrees(&expected, &found) {
                        return Err(
                            "The Strawberry cache does not match the connected Subsonic account"
                                .into(),
                        );
                    }
                    Ok::<_, String>(())
                }
            })
            .buffer_unordered(4)
            .try_collect::<Vec<_>>()
            .await?;
        let service = self.clone();
        tokio::task::spawn_blocking(move || {
            service.check_current_account(&account)?;
            service.with_cache(|conn| subsonic_cache::replace(conn, &account, &songs, true))
        })
        .await
        .map_err(|_| "Could not save the Strawberry seed")??;
        self.sync_library_catalog(Some(config.clone())).await?;
        match self.refresh_configured(config).await {
            Ok(status) => Ok(status),
            Err(error) => {
                let mut status = self.status()?;
                status.warning = Some(format!(
                    "The Strawberry catalog is ready. Live reconciliation did not finish: {error}"
                ));
                Ok(status)
            }
        }
    }

    /// The listing of this ID in the current account's cached catalog. Never asks the server.
    pub fn cached_track(&self, id: &str) -> Result<Option<Track>, String> {
        let provider = self.protocol.provider();
        let Some((account, item)) = id
            .strip_prefix(&format!("{provider}:"))
            .and_then(reference_id)
        else {
            return Ok(None);
        };
        if self
            .configuration()?
            .is_none_or(|config| config.account() != account)
        {
            return Ok(None);
        }
        Ok(self
            .with_cache(|conn| subsonic_cache::catalog_song(conn, account, &item))?
            .map(|song| server_track(provider, account, &song)))
    }

    /// The catalog track for a `<provider>:<account>.<id>` this app has not saved: from the
    /// cached snapshot, else read from the server. `None` when the id is not this connection's.
    pub async fn catalog_track(self: &Arc<Self>, id: &str) -> Result<Option<Track>, String> {
        let Some((account, item)) = id
            .strip_prefix(&format!("{}:", self.protocol.provider()))
            .and_then(reference_id)
        else {
            return Ok(None);
        };
        let Some(config) = self
            .configuration()?
            .filter(|config| config.account() == account)
        else {
            return Ok(None);
        };
        let provider = self.protocol.provider();
        if let Some(song) =
            self.with_cache(|conn| subsonic_cache::catalog_song(conn, account, &item))?
        {
            return Ok(Some(server_track(provider, account, &song)));
        }
        let client = self.client(&config).await?;
        self.check_current_account(account)?;
        let song = client.song(&item).await?;
        if song.id != item {
            return Err(format!(
                "The server did not return the requested {} song",
                self.protocol.label()
            ));
        }
        Ok(Some(server_track(provider, account, &song)))
    }

    pub fn fallback_track(&self, track: &Track) -> Option<Track> {
        let (account, id) = server_track_reference(self.protocol.provider(), track)?;
        let config = self.configuration().ok()??;
        if !config.allow_fallback
            || config.account() != account
            || !self
                .store
                .has_saved_server_track(&track.id)
                .unwrap_or(false)
        {
            return None;
        }
        // Only a reconciled server snapshot can supply fallback recording
        // evidence. A reference restored from a backup does not certify tags.
        let song = self
            .with_cache(|conn| subsonic_cache::song(conn, account, &id))
            .ok()??;
        let cached = server_track(self.protocol.provider(), account, &song);
        (cached.title == track.title
            && cached.artist == track.artist
            && cached.version == track.version
            && cached.duration_seconds == track.duration_seconds)
            .then_some(cached)
    }

    /// The catalog song that is the same recording as `track` under a new
    /// server item ID. MusicBrainz recording id first, then artist, title and
    /// duration; only an unambiguous single candidate counts.
    fn find_moved(&self, account: &str, track: &Track, old_id: &str) -> Moved {
        let artist = track.artist.to_lowercase();
        let mbid = track.provenance["recordingId"]
            .as_str()
            .map(str::to_owned)
            .filter(|mbid| !mbid.is_empty());
        let searched = self.with_cache(|conn| {
            let mut by_mbid = Vec::new();
            if let Some(mbid) = &mbid {
                by_mbid = subsonic_cache::songs_by_recording_mbid(conn, account, mbid)?;
            }
            let mut by_name = Vec::new();
            for title in [track.title.to_lowercase()]
                .into_iter()
                .chain(track.title.split_once(": ").map(|(t, _)| t.to_lowercase()))
            {
                by_name.extend(subsonic_cache::songs_by_artist_title(
                    conn, account, &artist, &title,
                )?);
            }
            Ok((by_mbid, by_name))
        });
        let Ok((by_mbid, by_name)) = searched else {
            return Moved::None;
        };
        let pick = |mut candidates: Vec<Song>| {
            candidates.retain(|song| song.id != old_id);
            candidates.sort_by(|a, b| a.id.cmp(&b.id));
            candidates.dedup_by(|a, b| a.id == b.id);
            candidates
        };
        let by_mbid = pick(by_mbid);
        match by_mbid.len() {
            1 => return Moved::One(by_mbid.into_iter().next().unwrap()),
            0 => {}
            _ => return Moved::Ambiguous,
        }
        let mut named = pick(by_name);
        named.retain(|song| {
            let close = match (song.duration, track.duration_seconds) {
                (Some(a), Some(b)) => (a - b).abs() <= 1.0,
                _ => false,
            };
            close
                && (track.album.is_none()
                    || song.album.is_none()
                    || song.album.as_ref().map(|a| a.to_lowercase())
                        == track.album.as_ref().map(|a| a.to_lowercase()))
        });
        match named.len() {
            0 => Moved::None,
            1 => Moved::One(named.remove(0)),
            _ => Moved::Ambiguous,
        }
    }

    /// Point saved tracks and playlist entries whose server item ID no longer
    /// exists in the refreshed catalog at the same recording's new ID. Records
    /// are never deleted: what cannot be matched stays and is reported.
    pub async fn remap_saved(&self, dry_run: bool) -> Result<serde_json::Value, String> {
        let provider = self.protocol.provider();
        let config = self.account_config()?;
        let account = config.account();
        let store = self.store.clone();
        let (p, a) = (provider.to_owned(), account.clone());
        let stale = tokio::task::spawn_blocking(move || store.stale_saved_server_listings(&p, &a))
            .await
            .map_err(|_| "Could not list the saved tracks")?
            .map_err(|e| e.to_string())?;
        let (mut remapped, mut ambiguous) = (0usize, 0usize);
        let mut unresolved = Vec::new();
        for id in &stale {
            let Ok(Some(track)) = self.store.get_track(id) else {
                continue;
            };
            let Some((_, old)) = server_track_reference(provider, &track) else {
                continue;
            };
            match self.find_moved(&account, &track, &old) {
                Moved::One(song) => {
                    let new_id = server_track(provider, &account, &song).id;
                    if !dry_run {
                        match self.store.remap_server_listing(id, &new_id) {
                            Ok(()) => remapped += 1,
                            Err(_) => unresolved
                                .push(unresolved_row(&track, "not in the library catalog")),
                        }
                    } else {
                        remapped += 1;
                    }
                }
                Moved::Ambiguous => {
                    ambiguous += 1;
                    unresolved.push(unresolved_row(&track, "more than one match"));
                }
                Moved::None => unresolved.push(unresolved_row(&track, "no match on the server")),
            }
        }
        let unresolved_total = unresolved.len();
        unresolved.truncate(50);
        Ok(serde_json::json!({
            "provider": provider,
            "dryRun": dry_run,
            "checked": stale.len(),
            "remapped": remapped,
            "ambiguous": ambiguous,
            "unresolved": unresolved_total,
            "unresolvedTracks": unresolved,
        }))
    }

    pub async fn resolve(
        &self,
        track: &Track,
        settings: &Settings,
    ) -> Result<ResolvedSource, String> {
        self.resolve_with_metadata(track, settings)
            .await
            .map(|(source, _)| source)
    }

    async fn resolve_with_metadata(
        &self,
        track: &Track,
        settings: &Settings,
    ) -> Result<(ResolvedSource, Track), String> {
        let (account, id) = server_track_reference(self.protocol.provider(), track)
            .ok_or_else(|| format!("Invalid {} track reference", self.protocol.label()))?;
        let config = self.account_config()?;
        let client = self.client(&config).await?;
        self.check_current_account(account)?;
        let (id, song) = match client.song(&id).await {
            Ok(song) => (id, song),
            Err(error) => {
                // A server re-index can give a saved track's file a new item ID.
                // Follow it through the verified catalog only when exactly one
                // song agrees on artist, title and duration.
                let Moved::One(moved) = self.find_moved(account, track, &id) else {
                    return Err(error);
                };
                match client.song(&moved.id).await {
                    Ok(song) if song.id == moved.id => (moved.id.clone(), song),
                    _ => return Err(error),
                }
            }
        };
        if song.id != id {
            return Err(format!(
                "The server did not return the requested {} song",
                self.protocol.label()
            ));
        }
        let mut probe = client
            .stream(&id, Some(HeaderValue::from_static("bytes=0-1")))
            .await?;
        if !matches!(probe.status(), StatusCode::OK | StatusCode::PARTIAL_CONTENT) {
            return Err(format!(
                "{} did not return playable audio for the requested song",
                self.protocol.label()
            ));
        }
        self.check_current_account(account)?;
        let mime = probe
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let content_length = probe
            .headers()
            .get(header::CONTENT_RANGE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.rsplit_once('/'))
            .and_then(|(_, length)| length.parse().ok())
            .or_else(|| {
                if probe.status() == StatusCode::OK {
                    probe.content_length()
                } else {
                    None
                }
            });
        if !probe
            .chunk()
            .await
            .ok()
            .flatten()
            .is_some_and(|chunk| !chunk.is_empty())
        {
            return Err(format!(
                "The {} server returned no audio for the requested song",
                self.protocol.label()
            ));
        }
        self.check_current_account(account)?;
        let base = self
            .bridge_base
            .get()
            .ok_or_else(|| format!("The {} audio bridge is not ready", self.protocol.label()))?;
        // Both clients request original audio (static=true / format=raw).
        // Derive this before creating the ephemeral bridge lease. Never hash a URL.
        let analysis_id = rendition_id(
            account,
            &id,
            "original",
            mime.as_deref(),
            content_length,
            song.duration,
            probe.headers().get(header::ETAG).map(HeaderValue::as_bytes),
        );
        let token = uuid::Uuid::new_v4().simple().to_string();
        let mut leases = self
            .leases
            .lock()
            .map_err(|_| format!("The {} audio bridge is unavailable", self.protocol.label()))?;
        let mut lease = Lease::new(account, id);
        lease.expected_etag = probe
            .headers()
            .get(header::ETAG)
            .map(|tag| scope_hash(b"etag", tag.as_bytes()));
        admit_lease(&mut leases, token.clone(), lease).map_err(|reason| {
            format!(
                "The {} audio bridge is busy: {reason}",
                self.protocol.label()
            )
        })?;
        Ok((
            ResolvedSource {
                origin: ResolvedSourceOrigin::MediaServer,
                source: AudioSource {
                    input: format!("{base}/{}/{token}", self.protocol.bridge_route()),
                    ffmpeg: burrata_providers::tools::executable(&settings.ffmpeg_path, "ffmpeg"),
                    headers: Vec::new(),
                    decoder_hint: Some(AudioSourceDecoderHint {
                        mime_type: mime,
                        codec: None,
                        duration_seconds: song.duration,
                        content_length,
                        has_video: false,
                        decode_policy: AudioSourceDecodePolicy::Automatic,
                        decoder_fingerprint: None,
                    }),
                    cenc: None,
                    transport: Default::default(),
                },
                quality: json!({"sourceKind":"stream","provider":self.protocol.provider(),"analysisSourceId":analysis_id}),
                candidate: None,
                station: None,
                duration: song.duration,
            },
            server_track(self.protocol.provider(), account, &song),
        ))
    }
}

fn strawberry_default_path() -> Option<PathBuf> {
    Some(
        dirs::data_local_dir()?
            .join("strawberry")
            .join("strawberry")
            .join("strawberry.db"),
    )
    .filter(|path| path.is_file())
}

// A future transcoding request must supply its codec, bitrate and start in form.
fn rendition_id(
    account: &str,
    item: &str,
    form: &str,
    mime: Option<&str>,
    bytes: Option<u64>,
    duration: Option<f64>,
    etag: Option<&[u8]>,
) -> String {
    let descriptor = json!(["media-v1", item, form, mime, bytes, duration, etag]);
    scope_hash(account.as_bytes(), descriptor.to_string().as_bytes())
}

#[test]
fn rendition_id_is_opaque_and_bound_to_server_item_and_representation() {
    let account = scope_hash(b"https://secret.example", b"secret-user");
    let id = |scope: &str, item: &str, form: &str, size, tag: &[u8]| {
        rendition_id(
            scope,
            item,
            form,
            Some("audio/mp4"),
            Some(size),
            Some(180.),
            Some(tag),
        )
    };
    let tag = b"secret-etag";
    let key = id(&account, "secret-item", "original", 42, tag);
    assert_eq!(key, id(&account, "secret-item", "original", 42, tag));
    assert!(key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_ne!(
        key,
        id(
            &scope_hash(b"https://other.example", b"secret-user"),
            "secret-item",
            "original",
            42,
            tag
        )
    );
    assert_ne!(key, id(&account, "other", "original", 42, tag));
    assert_ne!(key, id(&account, "secret-item", "aac-128", 42, tag));
    assert_ne!(key, id(&account, "secret-item", "original", 43, tag));
    assert_ne!(key, id(&account, "secret-item", "original", 42, b"new"));
}

fn scope_hash(first: &[u8], second: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update((first.len() as u64).to_be_bytes());
    hash.update(first);
    hash.update(second);
    format!("{:x}", hash.finalize())
}

fn profile_scope(profile_dir: &Path) -> String {
    scope_hash(b"profile", profile_dir.as_os_str().as_encoded_bytes())
}

fn delete_password(secrets: &dyn ServerSecrets, protocol: Protocol, key: &str) -> Option<String> {
    match secrets.delete(protocol.keyring_service(), key) {
        Ok(()) => None,
        Err(_) => Some(format!(
            "The credential store could not remove the previous {} password.",
            protocol.label()
        )),
    }
}

async fn remove_password(
    secrets: &Arc<dyn ServerSecrets>,
    protocol: Protocol,
    key: String,
) -> Option<String> {
    let secrets = secrets.clone();
    tokio::task::spawn_blocking(move || delete_password(secrets.as_ref(), protocol, &key))
        .await
        .unwrap_or_else(|_| {
            Some(format!(
                "Could not open the {} credential store.",
                protocol.label()
            ))
        })
}

pub fn reset_profile_credentials(
    profile_dir: &Path,
    quarantine: &Path,
    secrets: &dyn ServerSecrets,
) -> Vec<String> {
    [Protocol::Subsonic, Protocol::Jellyfin]
        .into_iter()
        .filter_map(|protocol| {
            reset_connection_credentials(profile_dir, quarantine, protocol, secrets)
        })
        .collect()
}

fn reset_connection_credentials(
    profile_dir: &Path,
    quarantine: &Path,
    protocol: Protocol,
    secrets: &dyn ServerSecrets,
) -> Option<String> {
    let database = quarantine.join("burrata.sqlite");
    if !database.is_file() {
        return None;
    }
    let saved = (|| {
        let conn = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
        conn.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF;")
            .ok()?;
        conn.query_row(
            "SELECT value FROM settings WHERE key=?1",
            [protocol.preference()],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .ok()
    })();
    let config = match saved {
        None => {
            return Some(format!(
                "Could not check for a saved {} password during reset.",
                protocol.label()
            ))
        }
        Some(None) => return None,
        Some(Some(raw)) => match serde_json::from_str::<Option<Configuration>>(&raw) {
            Ok(config) => config?,
            Err(_) => {
                return Some(format!(
                    "Could not read {} connection metadata during reset.",
                    protocol.label()
                ))
            }
        },
    };
    delete_password(
        secrets,
        protocol,
        &format!("{}-{}", profile_scope(profile_dir), config.account()),
    )
}

fn server_track_reference<'a>(provider: &str, track: &'a Track) -> Option<(&'a str, String)> {
    if track.provider != provider || track.id != format!("{provider}:{}", track.provider_id) {
        return None;
    }
    reference_id(&track.provider_id)
}

fn reference_id(provider_id: &str) -> Option<(&str, String)> {
    let (account, encoded) = provider_id.split_once('.')?;
    if account.len() != 64
        || !account
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        || encoded.is_empty()
        || encoded.len() > 1400
    {
        return None;
    }
    let id = String::from_utf8(URL_SAFE_NO_PAD.decode(encoded).ok()?).ok()?;
    if id.is_empty()
        || id.len() > 512
        || id.chars().any(char::is_control)
        || URL_SAFE_NO_PAD.encode(id.as_bytes()) != encoded
    {
        return None;
    }
    Some((account, id))
}

fn server_track(provider: &str, account: &str, song: &Song) -> Track {
    let provider_id = format!("{account}.{}", URL_SAFE_NO_PAD.encode(song.id.as_bytes()));
    let mut title = song.title.clone();
    if let Some(movement) = &song.movement {
        if !title.to_lowercase().contains(&movement.to_lowercase()) {
            title.push_str(": ");
            title.push_str(movement);
        }
    }
    Track {
        id: format!("{provider}:{provider_id}"),
        provider: provider.into(),
        provider_id,
        title,
        artist: song.artist.clone().unwrap_or_default(),
        album: song.album.clone(),
        album_artist: song.album_artist.clone(),
        version: song.version.clone(),
        duration_seconds: song.duration,
        track_number: song.track,
        disc_number: song.disc,
        genre: song.genre.clone(),
        release_date: song.year.map(|year| year.to_string()),
        isrc: song.isrc.clone(),
        provenance: json!({
            "serverAlbumId": song.album_id,
            "serverArtistId": song.artist_id,
            "serverCoverArtId": song.cover_art,
            "subsonicAlbumId": song.album_id,
            "subsonicArtistId": song.artist_id,
            "subsonicCoverArtId": song.cover_art,
            "recordingId": song.recording_mbid,
            "artistCredits": song.performers.iter().map(|name| json!({"name":name,"role":"artist"})).collect::<Vec<_>>(),
            "workIds": song.work_mbid.iter().collect::<Vec<_>>(),
            "subsonicWork": song.work,
            "subsonicWorkMbid": song.work_mbid,
            "subsonicMovement": song.movement,
            "subsonicMovementNumber": song.movement_number,
            // Server composer credits stay out of the performer credit list
            // (declared_credit_names treats any non-performer row as
            // undeclared). Works and classical matching read these keys.
            "composers": song.composers,
            "composerCredits": song.composers.iter().map(|name| json!({"name":name,"role":"composer"})).collect::<Vec<_>>(),
        }),
        ..Track::default()
    }
}

fn seed_identity_agrees(expected: &Song, found: &Song) -> bool {
    let normal = |value: &str| {
        value
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    expected.id == found.id
        && expected.album_id.is_some()
        && expected.album_id == found.album_id
        && normal(&expected.title) == normal(&found.title)
        && expected.artist.as_deref().map(normal) == found.artist.as_deref().map(normal)
        && match (expected.duration, found.duration) {
            (Some(left), Some(right)) => (left - right).abs() <= 2.0,
            _ => true,
        }
}

pub use burrata_providers::resolved_source::verified_alternate;

fn empty(status: StatusCode) -> Response<Body> {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = status;
    response
}

impl Service {
    pub async fn open_resolved_lease(
        &self,
        input: &str,
        range: Option<&str>,
    ) -> Result<reqwest::Response, String> {
        // A conversion issues several Range requests: each refreshes the lease.
        let base = self.bridge_base.get().ok_or("Audio bridge unavailable")?;
        let prefix = format!("{base}/{}/", self.protocol.bridge_route());
        let token = input.strip_prefix(&prefix).ok_or("Unknown audio lease")?;
        let range = range
            .map(HeaderValue::from_str)
            .transpose()
            .map_err(|_| "Invalid audio range")?;
        self.open_audio(token, range)
            .await
            .map(|(response, _)| response)
            .map_err(|_| "Audio lease unavailable".into())
    }

    /// Pin the lease behind `input` for as long as the guard lives.
    pub fn pin_resolved_lease(&self, input: &str) -> Option<Box<dyn std::any::Any + Send + Sync>> {
        let base = self.bridge_base.get()?;
        let prefix = format!("{base}/{}/", self.protocol.bridge_route());
        let token = input.strip_prefix(&prefix)?;
        let lease = self.leases.lock().ok()?.get(token).cloned()?;
        lease.touch();
        Some(Box::new(LeaseOpen::new(&lease)))
    }

    async fn open_audio(
        &self,
        token: &str,
        range: Option<HeaderValue>,
    ) -> Result<(reqwest::Response, LeaseOpen), StatusCode> {
        let lease = self
            .leases
            .lock()
            .ok()
            .and_then(|leases| leases.get(token).cloned())
            .filter(|lease| lease.issued.elapsed() < AUDIO_LEASE_TTL);
        let Some(lease) = lease else {
            return Err(StatusCode::NOT_FOUND);
        };
        lease.touch();
        let open = LeaseOpen::new(&lease);
        let Ok(config) = self.account_config() else {
            return Err(StatusCode::NOT_FOUND);
        };
        if config.account() != lease.account {
            return Err(StatusCode::NOT_FOUND);
        }
        let Ok(client) = self.client(&config).await else {
            return Err(StatusCode::BAD_GATEWAY);
        };
        let Ok(upstream) = client.stream(&lease.id, range).await else {
            return Err(StatusCode::BAD_GATEWAY);
        };
        if self.check_current_account(&lease.account).is_err()
            || !self
                .leases
                .lock()
                .is_ok_and(|leases| leases.contains_key(token))
        {
            return Err(StatusCode::NOT_FOUND);
        }
        Ok((upstream, open))
    }
}

async fn audio(
    State(service): State<Arc<Service>>,
    AxumPath(token): AxumPath<String>,
    headers: HeaderMap,
    method: Method,
) -> Response<Body> {
    if token.len() != 32
        || !token.bytes().all(|byte| byte.is_ascii_hexdigit())
        || headers.get(header::ORIGIN).is_some()
    {
        return empty(StatusCode::NOT_FOUND);
    }
    let (upstream, open) = match service
        .open_audio(&token, headers.get(header::RANGE).cloned())
        .await
    {
        Ok(opened) => opened,
        Err(status) => return empty(status),
    };
    // Playback may continue if an item changed after the probe. Never let
    // the optional independent reader publish new bytes under the old key.
    if headers.contains_key("x-burrata-stream-analysis")
        && open.1.expected_etag.as_ref().is_some_and(|expected| {
            upstream
                .headers()
                .get(header::ETAG)
                .map(|t| scope_hash(b"etag", t.as_bytes()))
                .as_ref()
                != Some(expected)
        })
    {
        return empty(StatusCode::PRECONDITION_FAILED);
    }
    let status = upstream.status();
    if status == StatusCode::RANGE_NOT_SATISFIABLE {
        let mut response = empty(status);
        if let Some(range) = upstream.headers().get(header::CONTENT_RANGE) {
            response
                .headers_mut()
                .insert(header::CONTENT_RANGE, range.clone());
        }
        return response;
    }
    let forwarded = [
        header::CONTENT_TYPE,
        header::CONTENT_LENGTH,
        header::CONTENT_RANGE,
        header::ACCEPT_RANGES,
    ]
    .into_iter()
    .filter_map(|name| {
        upstream
            .headers()
            .get(&name)
            .cloned()
            .map(|value| (name, value))
    })
    .collect::<Vec<_>>();
    let body = if method == Method::HEAD {
        Body::empty()
    } else {
        // The lease stays pinned for as long as the player holds this body.
        Body::from_stream(
            upstream
                .bytes_stream()
                .map_err(|_| std::io::Error::other("Music server stream interrupted"))
                .map(move |chunk| {
                    let _ = &open;
                    chunk
                }),
        )
    };
    let mut response = Response::new(body);
    *response.status_mut() = status;
    response.headers_mut().extend(forwarded);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[cfg(test)]
#[path = "media_server_tests.rs"]
mod jellyfin_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_busy_shared_queue_never_evicts_an_open_or_recent_desktop_lease() {
        let aged = |lease: &Lease, by: Duration| {
            *lease.used.lock().unwrap() = Instant::now().checked_sub(by).unwrap();
        };
        let mut leases = HashMap::new();
        let desktop = Lease::new("acct", "desktop".into());
        let open = LeaseOpen::new(&desktop);
        aged(&desktop, Duration::from_secs(3600));
        leases.insert("desktop".to_string(), desktop.clone());
        // 200 newer resolutions from a shared queue: the open lease stays.
        for n in 0..200 {
            let _ = admit_lease(
                &mut leases,
                format!("q{n}"),
                Lease::new("acct", n.to_string()),
            );
        }
        assert!(leases.contains_key("desktop"), "an open lease was evicted");
        // Closing refreshes it, so a seek soon after is still served.
        drop(open);
        for n in 200..400 {
            let _ = admit_lease(
                &mut leases,
                format!("q{n}"),
                Lease::new("acct", n.to_string()),
            );
        }
        assert!(leases.contains_key("desktop"), "a recent lease was evicted");
        // Idle past the grace period it is the first to go, and the total
        // stays bounded however busy the queue is.
        aged(&desktop, LEASE_GRACE + Duration::from_secs(1));
        admit_lease(
            &mut leases,
            "late".into(),
            Lease::new("acct", "late".into()),
        )
        .unwrap();
        assert!(!leases.contains_key("desktop"));
        for n in 400..2000 {
            let _ = admit_lease(
                &mut leases,
                format!("q{n}"),
                Lease::new("acct", n.to_string()),
            );
        }
        assert!(leases.len() <= MAX_LIVE_LEASES);
    }

    #[test]
    fn when_every_lease_is_pinned_a_new_one_is_refused_not_added() {
        let mut leases = HashMap::new();
        let mut pins = Vec::new();
        for n in 0..MAX_LIVE_LEASES {
            let lease = Lease::new("acct", n.to_string());
            pins.push(LeaseOpen::new(&lease));
            admit_lease(&mut leases, format!("p{n}"), lease).unwrap();
        }
        let refused = admit_lease(&mut leases, "extra".into(), Lease::new("acct", "x".into()));
        assert!(refused.is_err());
        assert_eq!(leases.len(), MAX_LIVE_LEASES);
        assert!(!leases.contains_key("extra"));
        // Once one is released there is room again.
        pins.pop();
        admit_lease(&mut leases, "extra".into(), Lease::new("acct", "x".into())).unwrap();
        assert!(leases.len() <= MAX_LIVE_LEASES);
    }

    #[test]
    fn a_pinned_conversion_lease_survives_a_flood_of_new_leases() {
        let mut leases = HashMap::new();
        let conversion = Lease::new("acct", "long".into());
        *conversion.used.lock().unwrap() = Instant::now()
            .checked_sub(LEASE_GRACE + Duration::from_secs(60))
            .unwrap();
        leases.insert("long".to_string(), conversion.clone());
        let pin = LeaseOpen::new(&conversion);
        for n in 0..300 {
            let _ = admit_lease(
                &mut leases,
                format!("n{n}"),
                Lease::new("acct", n.to_string()),
            );
        }
        assert!(
            leases.contains_key("long"),
            "a pinned conversion lease was evicted"
        );
        drop(pin);
    }

    #[tokio::test]
    async fn network_share_reopens_only_current_server_leases_with_ranges() {
        use axum::{routing::post, Json};
        use burrata_providers::playback_sources_host::MediaServerPlayback;
        const ID: &str = "12345678123456781234567812345678";
        async fn audio(headers: HeaderMap) -> impl axum::response::IntoResponse {
            let probe = headers[header::RANGE] == "bytes=0-1";
            (
                StatusCode::PARTIAL_CONTENT,
                [
                    (header::CONTENT_TYPE, "audio/mpeg"),
                    (
                        header::CONTENT_RANGE,
                        if probe { "bytes 0-1/4" } else { "bytes 2-3/4" },
                    ),
                ],
                if probe { "ab" } else { "cd" },
            )
        }
        let app = Router::new()
            .route("/rest/ping.view", get(|| async { Json(json!({"subsonic-response":{"status":"ok"}})) }))
            .route("/rest/getSong.view", get(|| async { Json(json!({"subsonic-response":{"status":"ok","song":{"id":ID,"title":"Title"}}})) }))
            .route("/rest/stream.view", get(audio))
            .route("/Users/AuthenticateByName", post(|| async { Json(json!({"User":{"Id":ID},"AccessToken":"example-test"})) }))
            .route("/Items/{id}", get(|| async { Json(json!({"Id":ID,"Type":"Audio","Name":"Title"})) }))
            .route("/Audio/{id}/stream", get(audio));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(
            burrata_providers::test_support::open_store(&dir.path().join("library.sqlite"))
                .unwrap(),
        );
        for (protocol, host) in [
            (Protocol::Subsonic, "localhost"),
            (Protocol::Jellyfin, "127.0.0.1"),
        ] {
            let endpoint = format!("http://{host}:{port}");
            let client = ServerClient::connect(
                protocol,
                &endpoint,
                "listener",
                "example-test".into(),
                "example",
            )
            .await
            .unwrap();
            let config = Configuration {
                api_key: false,
                endpoint,
                username: "listener".into(),
                visible: true,
                allow_fallback: false,
                authenticated_account: match &client {
                    ServerClient::Jellyfin(c) => Some(c.account_identity().to_owned()),
                    _ => None,
                },
            };
            store
                .set_json_preference(protocol.preference(), &json!(config))
                .unwrap();
            let service = Service::new_for(
                store.clone(),
                dir.path(),
                protocol,
                Arc::new(MemoryServerSecrets::default()),
            );
            service.set_base_url("http://127.0.0.1:1".into());
            let account = config.account();
            *service.configured_client.lock().await = Some((account.clone(), client));
            let track = server_track(
                protocol.provider(),
                &account,
                &Song {
                    id: ID.into(),
                    title: "Title".into(),
                    ..Default::default()
                },
            );
            service
                .with_cache(|conn| {
                    subsonic_cache::replace(
                        conn,
                        &account,
                        &[Song {
                            id: ID.into(),
                            title: "Title".into(),
                            ..Default::default()
                        }],
                        false,
                    )
                })
                .unwrap();
            assert!(service.match_visible(&track.id));
            assert_eq!(service.matching_tracks("Title")[0].id, track.id);
            let (matched, fresh) = service
                .open_match(&track.id, &store.settings().unwrap())
                .await
                .unwrap();
            assert_eq!(fresh.id, track.id);
            assert_eq!(matched.origin, ResolvedSourceOrigin::MediaServer);
            let mut hidden = config.clone();
            hidden.visible = false;
            store
                .set_json_preference(protocol.preference(), &json!(hidden))
                .unwrap();
            assert!(!service.match_visible(&track.id));
            assert!(service.matching_tracks("Title").is_empty());
            assert!(service
                .open_match(&track.id, &store.settings().unwrap())
                .await
                .is_none());
            store
                .set_json_preference(protocol.preference(), &json!(config))
                .unwrap();
            let lease = service
                .resolve(&track, &store.settings().unwrap())
                .await
                .unwrap();
            assert_eq!(lease.origin, ResolvedSourceOrigin::MediaServer);
            let again = service
                .resolve(&track, &store.settings().unwrap())
                .await
                .unwrap();
            assert_ne!(again.source.input, lease.source.input);
            assert_eq!(
                again.quality["analysisSourceId"],
                lease.quality["analysisSourceId"]
            );
            assert_eq!(
                lease.quality["analysisSourceId"].as_str().unwrap().len(),
                64
            );
            let public = lease.quality.to_string();
            for secret in [
                "listener",
                "example-test",
                "127.0.0.1",
                "localhost",
                ID,
                lease.source.input.rsplit('/').next().unwrap(),
            ] {
                assert!(!public.contains(secret));
            }
            let url = lease.source.input;
            let response = service.open_lease(&url, Some("bytes=2-3")).await.unwrap();
            assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
            assert_eq!(response.bytes().await.unwrap().as_ref(), b"cd");
            store
                .set_json_preference(protocol.preference(), &json!(null))
                .unwrap();
            assert!(service.open_lease(&url, None).await.is_err());
        }
        server.abort();
    }

    #[tokio::test]
    async fn open_subsonic_catalog_advances_by_wire_rows_across_short_pages() {
        use axum::{extract::Query, Json};

        async fn search(Query(args): Query<HashMap<String, String>>) -> Json<serde_json::Value> {
            assert_eq!(args.get("query").map(String::as_str), Some(""));
            assert_eq!(args.get("artistCount").map(String::as_str), Some("0"));
            assert_eq!(args.get("albumCount").map(String::as_str), Some("0"));
            let songs = match args.get("songOffset").map(String::as_str) {
                Some("0") => json!([
                    {"id":"first","title":"First","albumId":"album","type":"music"},
                    {"id":"video","title":"Video","isVideo":true}
                ]),
                Some("2") => json!([{"id":"last","title":"Last","type":"music"}]),
                Some("3") => json!([]),
                offset => panic!("Unexpected search offset: {offset:?}"),
            };
            Json(json!({"subsonic-response":{"status":"ok","searchResult3":{"song":songs}}}))
        }

        let app = Router::new()
            .route(
                "/rest/ping.view",
                get(|| async {
                    Json(json!({"subsonic-response":{"status":"ok","openSubsonic":true}}))
                }),
            )
            .route("/rest/search3.view", get(search));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = Client::connect(&endpoint, "listener", "test".into())
            .await
            .unwrap();
        assert!(client.supports_song_catalog());
        let songs = Service::catalog_from_songs(&ServerClient::Subsonic(client))
            .await
            .unwrap();
        assert_eq!(
            songs
                .iter()
                .map(|song| song.id.as_str())
                .collect::<Vec<_>>(),
            ["first", "last"]
        );
        assert_eq!(songs[0].album_id.as_deref(), Some("album"));
        server.abort();
    }

    #[tokio::test]
    async fn artwork_reads_the_album_cover_from_the_connected_server_for_an_old_catalog() {
        use axum::{extract::Query, Json};

        let app = Router::new()
            .route(
                "/rest/ping.view",
                get(|| async {
                    Json(json!({"subsonic-response":{"status":"ok","openSubsonic":true}}))
                }),
            )
            .route(
                "/rest/getSong.view",
                get(|Query(args): Query<HashMap<String, String>>| async move {
                    assert_eq!(args.get("id").unwrap(), "track");
                    Json(json!({"subsonic-response":{"status":"ok","song":{
                        "id":"track","title":"Title","albumId":"album"
                    }}}))
                }),
            )
            .route(
                "/rest/getAlbum.view",
                get(|Query(args): Query<HashMap<String, String>>| async move {
                    assert_eq!(args.get("id").unwrap(), "album");
                    Json(json!({"subsonic-response":{"status":"ok","album":{
                        "id":"album","name":"Album","coverArt":"cover","song":[]
                    }}}))
                }),
            )
            .route(
                "/rest/getCoverArt.view",
                get(|Query(args): Query<HashMap<String, String>>| async move {
                    assert_eq!(args.get("id").unwrap(), "cover");
                    assert_eq!(args.get("size").unwrap(), "256");
                    assert!(args.contains_key("t"));
                    (
                        [(header::CONTENT_TYPE, "image/png")],
                        b"\x89PNG\r\n\x1a\n".as_slice(),
                    )
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(
            burrata_providers::test_support::open_store(&dir.path().join("library.sqlite"))
                .unwrap(),
        );
        let config = Configuration {
            api_key: false,
            endpoint: endpoint.clone(),
            username: "listener".into(),
            authenticated_account: None,
            visible: true,
            allow_fallback: false,
        };
        store.set_json_preference(PREF, &json!(config)).unwrap();
        let service = Service::new(store, dir.path(), Arc::new(MemoryServerSecrets::default()));
        let account = config.account();
        let client = Client::connect(&endpoint, "listener", "test".into())
            .await
            .unwrap();
        *service.configured_client.lock().await =
            Some((account.clone(), ServerClient::Subsonic(client)));
        let song = Song {
            id: "track".into(),
            title: "Title".into(),
            album_id: Some("album".into()),
            ..Song::default()
        };
        service
            .with_cache(|conn| subsonic_cache::replace(conn, &account, &[song.clone()], true))
            .unwrap();
        let track = server_track("subsonic", &account, &song);
        assert_eq!(
            service.track_artwork(&track.id).await.unwrap().as_deref(),
            Some("data:image/png;base64,iVBORw0KGgo=")
        );
        let off_account = server_track("subsonic", &"a".repeat(64), &song);
        assert!(service
            .track_artwork(&off_account.id)
            .await
            .unwrap()
            .is_none());
        // A listing comes from the current account's cache alone.
        assert_eq!(
            service.cached_track(&track.id).unwrap().unwrap().title,
            "Title"
        );
        assert!(service.cached_track(&off_account.id).unwrap().is_none());
        server.abort();
    }

    #[test]
    fn tracks_from_the_server_can_be_saved_to_a_burrata_playlist() {
        let dir = tempfile::tempdir().unwrap();
        let store = burrata_providers::test_support::open_store(&dir.path().join("library.sqlite"))
            .unwrap();
        let collection = store.create_collection("Saved server tracks").unwrap();
        let track = server_track(
            "subsonic",
            &"a".repeat(64),
            &Song {
                id: "server-track".into(),
                title: "Title".into(),
                artist: Some("Artist".into()),
                album: Some("Album".into()),
                ..Song::default()
            },
        );
        store
            .append_playlist_entries(&collection.id, &[track.clone()])
            .unwrap();
        let saved = store
            .list_tracks("collection", Some(&collection.id))
            .unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].id, track.id);
        assert_eq!(saved[0].provider_id, track.provider_id);
    }

    #[test]
    fn replacement_library_keeps_current_device_connection_and_discards_unknown_fields() {
        let dir = tempfile::tempdir().unwrap();
        let current =
            burrata_providers::test_support::open_store(&dir.path().join("current.sqlite"))
                .unwrap();
        let staged =
            burrata_providers::test_support::open_store(&dir.path().join("staged.sqlite")).unwrap();
        current
            .set_json_preference(
                PREF,
                &json!({
                    "endpoint": "https://music.example.com",
                    "username": "listener",
                    "visible": false,
                    "allowFallback": true,
                    "password": "discard-this",
                }),
            )
            .unwrap();
        let jellyfin = Protocol::Jellyfin.preference();
        current
            .set_json_preference(jellyfin, &json!({"endpoint":42}))
            .unwrap();
        assert_eq!(preserve_current_connection(&current, &staged).unwrap(), 1);
        assert_eq!(staged.get_json_preference(jellyfin).unwrap(), None);
        assert_eq!(
            staged.get_json_preference(PREF).unwrap(),
            Some(json!({
                "endpoint": "https://music.example.com",
                "username": "listener",
                "visible": false,
                "allowFallback": true,
            }))
        );
        current.set_json_preference(PREF, &json!([])).unwrap();
        assert_eq!(preserve_current_connection(&current, &staged).unwrap(), 2);
        assert_eq!(staged.get_json_preference(PREF).unwrap(), Some(json!(null)));
    }

    #[test]
    fn fallback_requires_recording_proof_and_rejects_conflicting_versions_and_works() {
        use burrata_core::models::Candidate;
        let mut source = ResolvedSource {
            origin: ResolvedSourceOrigin::Existing,
            source: AudioSource {
                input: "memory:test".into(),
                ffmpeg: PathBuf::new(),
                headers: Vec::new(),
                decoder_hint: None,
                cenc: None,
                transport: Default::default(),
            },
            quality: json!({}),
            candidate: Some(Candidate {
                source_metadata: Some(json!({"matching":{"assessment":{
                    "relationship": "exact",
                    "action": "accept",
                    "reasons": [],
                    "proofStrength": "recordingIdentifier",
                    "dimensions": {
                        "title":"agree", "artists":"agree", "guests":"agree",
                        "version":"agree", "runtime":"agree", "isrc":"agree", "work":"agree"
                    }
                }}})),
                ..Candidate::default()
            }),
            station: None,
            duration: Some(200.0),
        };
        assert!(verified_alternate(&source));
        fn metadata(source: &mut ResolvedSource) -> &mut serde_json::Value {
            source
                .candidate
                .as_mut()
                .unwrap()
                .source_metadata
                .as_mut()
                .unwrap()
        }
        metadata(&mut source)["matching"]["assessment"]["proofStrength"] = json!("metadataOnly");
        assert!(!verified_alternate(&source));
        metadata(&mut source)["matching"]["assessment"]["proofStrength"] =
            json!("recordingIdentifier");
        metadata(&mut source)["matching"]["assessment"]["dimensions"]["version"] =
            json!("conflict");
        assert!(!verified_alternate(&source));
        metadata(&mut source)["matching"]["assessment"]["dimensions"]["version"] = json!("agree");
        metadata(&mut source)["matching"]["assessment"]["dimensions"]["work"] = json!("conflict");
        assert!(!verified_alternate(&source));
    }

    #[test]
    fn account_bound_references_survive_metadata_edits_and_expose_no_credentials() {
        let account = scope_hash(b"https://one.invalid", b"user");
        assert_ne!(account, scope_hash(b"https://two.invalid", b"user"));
        assert_ne!(account, scope_hash(b"https://one.invalid", b"other-user"));
        let song = Song {
            id: "shared/ID:1".into(),
            title: "Concerto".into(),
            artist: Some("Artist".into()),
            movement: Some("II. Andante".into()),
            ..Song::default()
        };
        let mut track = server_track("subsonic", &account, &song);
        assert_eq!(track.title, "Concerto: II. Andante");
        track.title = "Manual title".into();
        assert_eq!(
            server_track_reference("subsonic", &track),
            Some((account.as_str(), song.id))
        );
        assert!(track.source_url.is_empty() && track.preview_url.is_none());
        track.id.push('x');
        assert!(server_track_reference("subsonic", &track).is_none());
    }

    #[test]
    fn strawberry_seed_requires_matching_live_track_album_and_performer() {
        let song = Song {
            id: "one".into(),
            album_id: Some("album".into()),
            title: "Title".into(),
            artist: Some("Artist".into()),
            duration: Some(175.0),
            ..Song::default()
        };
        assert!(seed_identity_agrees(&song, &song));
        assert!(!seed_identity_agrees(
            &song,
            &Song {
                album_id: Some("different".into()),
                ..song.clone()
            }
        ));
        assert!(!seed_identity_agrees(
            &song,
            &Song {
                artist: Some("Different".into()),
                ..song.clone()
            }
        ));
        assert!(!seed_identity_agrees(
            &song,
            &Song {
                duration: Some(190.0),
                ..song.clone()
            }
        ));
    }
}

/// Jellyfin and Navidrome sign-ins for device sync (desktop and daemon share this).
pub struct MediaServerSignIns {
    pub subsonic: Arc<Service>,
    pub jellyfin: Arc<Service>,
}

impl crate::device_sync::connections::SignInHost for MediaServerSignIns {
    fn export(&self) -> Vec<crate::device_sync::connections::ConnItem> {
        [&self.subsonic, &self.jellyfin]
            .into_iter()
            .filter_map(|service| service.sync_export())
            .collect()
    }
    fn has(&self, provider: &str) -> bool {
        match provider {
            "navidrome" => self.subsonic.sync_has(),
            "jellyfin" => self.jellyfin.sync_has(),
            _ => false,
        }
    }
    fn store(
        &self,
        item: crate::device_sync::connections::ConnItem,
    ) -> crate::BoxFuture<'_, Result<(), String>> {
        let service = match item.provider.as_str() {
            "navidrome" => self.subsonic.clone(),
            "jellyfin" => self.jellyfin.clone(),
            _ => return Box::pin(async { Err("not a server sign-in".to_string()) }),
        };
        Box::pin(async move { service.sync_store(item).await })
    }
}

/// Subsonic and Jellyfin share one service type, so each is registered with the acquisition
/// manager under its own wrapper.
pub struct SubsonicService(pub Arc<Service>);
pub struct JellyfinService(pub Arc<Service>);

/// Register both services where the playback resolver looks them up.
pub fn register_with(
    acquisition: &burrata_providers::acquisition::AcquisitionManager,
    subsonic: &Arc<Service>,
    jellyfin: &Arc<Service>,
) {
    acquisition.set_app_service_once(Arc::new(SubsonicService(subsonic.clone())));
    acquisition.set_app_service_once(Arc::new(JellyfinService(jellyfin.clone())));
}

pub fn media_server_service(
    acquisition: &burrata_providers::acquisition::AcquisitionManager,
    provider: &str,
) -> Option<Arc<Service>> {
    match provider {
        "subsonic" => acquisition
            .app_service::<SubsonicService>()
            .map(|service| service.0.clone()),
        "jellyfin" => acquisition
            .app_service::<JellyfinService>()
            .map(|service| service.0.clone()),
        _ => None,
    }
}

#[async_trait::async_trait]
impl burrata_providers::playback_sources_host::MediaServerPlayback for Service {
    async fn open_lease(
        &self,
        input: &str,
        range: Option<&str>,
    ) -> Result<reqwest::Response, String> {
        self.open_resolved_lease(input, range).await
    }

    fn pin_lease(&self, input: &str) -> Option<Box<dyn std::any::Any + Send + Sync>> {
        self.pin_resolved_lease(input)
    }

    fn match_visible(&self, id: &str) -> bool {
        self.account_config().is_ok_and(|config| {
            config.visible
                && id
                    .strip_prefix(&format!("{}:", self.protocol.provider()))
                    .and_then(reference_id)
                    .is_some_and(|(account, _)| config.account() == account)
        })
    }
    fn matching_tracks(&self, title: &str) -> Vec<Track> {
        if title.trim().is_empty() || !self.account_config().is_ok_and(|c| c.visible) {
            return Vec::new();
        }
        let query = title.trim().to_lowercase();
        self.page(title, 0, 16, None)
            .map(|page| {
                page.tracks
                    .into_iter()
                    .filter(|row| row.title.to_lowercase().contains(&query))
                    .collect()
            })
            .unwrap_or_default()
    }

    async fn open_match(&self, id: &str, settings: &Settings) -> Option<(ResolvedSource, Track)> {
        let allowed = || self.account_config().is_ok_and(|c| c.visible);
        if !allowed() {
            return None;
        }
        let track = self.cached_track(id).ok()??;
        let (source, fresh) = self.resolve_with_metadata(&track, settings).await.ok()?;
        (allowed() && fresh.id == id).then_some((source, fresh))
    }

    fn fallback_track(&self, track: &Track) -> Option<Track> {
        Service::fallback_track(self, track)
    }

    async fn resolve(&self, track: &Track, settings: &Settings) -> Result<ResolvedSource, String> {
        Service::resolve(self, track, settings).await
    }
}

/// What `find_moved` concluded about a saved track whose server item ID is gone.
enum Moved {
    One(Song),
    Ambiguous,
    None,
}

fn unresolved_row(track: &Track, reason: &str) -> serde_json::Value {
    serde_json::json!({"id": track.id, "title": track.title, "artist": track.artist, "reason": reason})
}

/// The connected servers as the `ServerLibraryHost` the tools use; the desktop and the daemon
/// both hand the tools this one implementation.
pub struct MediaServers {
    pub store: Arc<Store>,
    pub subsonic: Arc<Service>,
    pub jellyfin: Arc<Service>,
}

impl MediaServers {
    fn service(&self, provider: &str) -> &Arc<Service> {
        if provider == "jellyfin" {
            &self.jellyfin
        } else {
            &self.subsonic
        }
    }
}

impl crate::ServerLibraryHost for MediaServers {
    fn browse(
        &self,
        provider: &str,
        query: &str,
        offset: usize,
        limit: usize,
        scope: Option<serde_json::Value>,
    ) -> Result<serde_json::Value, String> {
        let scope = scope
            .map(serde_json::from_value::<BrowseScope>)
            .transpose()
            .map_err(|_| "scope must be {kind: artist|album, trackId}".to_owned())?;
        self.service(provider)
            .page(query, offset, limit, scope)
            .and_then(|page| serde_json::to_value(page).map_err(|e| e.to_string()))
    }

    fn refresh<'a>(
        &'a self,
        provider: &'a str,
    ) -> crate::BoxFuture<'a, Result<serde_json::Value, String>> {
        Box::pin(async move {
            let _write = self.store.try_library_write().map_err(|e| e.to_string())?;
            let status = self.service(provider).refresh().await?;
            let mut status = serde_json::to_value(status).map_err(|e| e.to_string())?;
            // A re-indexed server gives files new IDs: follow the saved ones.
            if let Ok(report) = self.service(provider).remap_saved(false).await {
                status["remap"] = report;
            }
            Ok(status)
        })
    }

    fn remap_saved<'a>(
        &'a self,
        provider: &'a str,
        dry_run: bool,
    ) -> crate::BoxFuture<'a, Result<serde_json::Value, String>> {
        Box::pin(async move {
            let _write = if dry_run {
                None
            } else {
                Some(self.store.try_library_write().map_err(|e| e.to_string())?)
            };
            self.service(provider).remap_saved(dry_run).await
        })
    }

    fn status<'a>(
        &'a self,
        provider: &'a str,
    ) -> crate::BoxFuture<'a, Result<serde_json::Value, String>> {
        Box::pin(async move {
            let service = self.service(provider);
            let status = match self.store.try_library_write() {
                Ok(_write) => service.status_with_existing_login().await?,
                Err(_) => service.status()?,
            };
            serde_json::to_value(status).map_err(|e| e.to_string())
        })
    }

    fn connect<'a>(
        &'a self,
        provider: &'a str,
        endpoint: &'a str,
        username: &'a str,
        password: String,
    ) -> crate::BoxFuture<'a, Result<serde_json::Value, String>> {
        Box::pin(async move {
            let _write = self.store.try_library_write().map_err(|e| e.to_string())?;
            let status = self
                .service(provider)
                .connect(endpoint, username, password)
                .await?;
            serde_json::to_value(status).map_err(|e| e.to_string())
        })
    }

    fn connect_with_key<'a>(
        &'a self,
        provider: &'a str,
        endpoint: &'a str,
        user: Option<&'a str>,
        api_key: String,
    ) -> crate::BoxFuture<'a, Result<serde_json::Value, String>> {
        Box::pin(async move {
            let _write = self.store.try_library_write().map_err(|e| e.to_string())?;
            let status = self
                .service(provider)
                .connect_with_key(endpoint, user, api_key)
                .await?;
            serde_json::to_value(status).map_err(|e| e.to_string())
        })
    }

    fn disconnect<'a>(
        &'a self,
        provider: &'a str,
    ) -> crate::BoxFuture<'a, Result<serde_json::Value, String>> {
        Box::pin(async move {
            let _write = self.store.try_library_write().map_err(|e| e.to_string())?;
            let status = self.service(provider).disconnect().await?;
            serde_json::to_value(status).map_err(|e| e.to_string())
        })
    }

    fn preferences<'a>(
        &'a self,
        provider: &'a str,
        visible: bool,
        allow_fallback: bool,
    ) -> crate::BoxFuture<'a, Result<serde_json::Value, String>> {
        Box::pin(async move {
            let _write = self.store.try_library_write().map_err(|e| e.to_string())?;
            let status = self
                .service(provider)
                .preferences(visible, allow_fallback)
                .await?;
            serde_json::to_value(status).map_err(|e| e.to_string())
        })
    }

    fn track_artwork<'a>(
        &'a self,
        provider: &'a str,
        track_id: &'a str,
    ) -> crate::BoxFuture<'a, Result<Option<String>, String>> {
        Box::pin(async move { self.service(provider).track_artwork(track_id).await })
    }
}
