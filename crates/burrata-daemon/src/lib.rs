//! Headless Burrata daemon (step S6): the automation HTTP API served from the
//! Tauri-free crates, without a webview.
//!
//! [`start`] opens the store and the playback history in the daemon's own data
//! directory, builds the [`burrata_service::ServiceCtx`] with the services a
//! headless host can run, binds the listener, writes the discovery files
//! (`automation.json` full token, `automation-read.json` read-only token) and
//! serves until [`RunningDaemon::shutdown`].
pub mod admin;
pub mod discovery;
pub mod hooks;
pub mod hosts;
pub mod http;
pub mod playback;
pub mod remote;
pub mod remote_http;
pub mod service;
pub mod tls;
pub mod tokens;
pub mod web;

use burrata_core::event_sink::EventSink;
use burrata_engine::{
    analysis::AnalysisManager, playback::PlaybackService, playback_history::PlaybackHistory,
};
use burrata_providers::{
    acquisition::AcquisitionManager, artists::ArtistService, connections::ConnectionManager,
};
use burrata_service::{events::EventBus, ServiceCtx};
use burrata_store::storage::Store;
use service::DaemonService;
use std::{
    fs::File,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{sync::watch, task::JoinHandle};

pub const DEFAULT_LISTEN: &str = "127.0.0.1:0";
/// How long open SSE/WebSocket streams get to finish after shutdown starts.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(3);
pub(crate) const LOCK_FILE: &str = "daemon.lock";

#[derive(Debug, Clone)]
pub struct DaemonConfig {
    pub data_dir: PathBuf,
    pub listen: SocketAddr,
    /// Non-loopback listen addresses are refused unless this is set (the
    /// daemon config file's `listen` counts as consent). A network listen is
    /// HTTPS only, with device tokens; see [`remote`] and [`tls`]. A
    /// loopback-only HTTP listener always runs next to it for the local
    /// discovery files and the CLI.
    pub allow_network: bool,
    /// Config `remoteManage`: remote clients may call manage tools (and, with
    /// an admin token, two-step deletions). Default false.
    pub remote_manage: bool,
    /// Extra subject alternative names for a newly generated certificate.
    pub tls_sans: Vec<String>,
    /// Construct the native playback engine (cheap; the audio device is only
    /// opened when something plays).
    pub start_playback: bool,
    /// Built web UI directory served at `/` (`--web-ui`, config `webUi`);
    /// `None` falls back to a packaged `web`/`dist` next to the executable.
    pub web_ui: Option<PathBuf>,
}

impl DaemonConfig {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            listen: DEFAULT_LISTEN.parse().expect("default listen address"),
            allow_network: false,
            remote_manage: false,
            tls_sans: Vec::new(),
            start_playback: true,
            web_ui: None,
        }
    }
}

/// The daemon's own data directory. Never the desktop app's directory.
pub fn default_data_dir() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    let base = std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join("Library/Application Support"));
    #[cfg(windows)]
    let base = std::env::var_os("APPDATA").map(PathBuf::from);
    #[cfg(not(any(target_os = "macos", windows)))]
    let base = std::env::var_os("XDG_DATA_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")));
    base.map(|base| base.join("org.burrata.daemon"))
}

/// `DATA_DIR/daemon.json`, all fields optional.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FileConfig {
    /// Listen address; a non-loopback value enables the HTTPS network listener.
    pub listen: Option<String>,
    /// Allow remote manage-scope calls and admin-token deletions (default false).
    #[serde(default)]
    pub remote_manage: bool,
    /// Extra certificate names (host names or IPs).
    #[serde(default)]
    pub tls_sans: Vec<String>,
    /// Directory of the built web UI to serve at `/`.
    pub web_ui: Option<String>,
}

impl FileConfig {
    pub const FILE: &'static str = "daemon.json";

    pub fn load(data_dir: &Path) -> Result<Self, String> {
        let path = data_dir.join(Self::FILE);
        match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|error| format!("{} is invalid: {error}", path.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(format!("cannot read {}: {error}", path.display())),
        }
    }
}

pub struct RunningDaemon {
    /// The loopback HTTP listener (discovery files, the local CLI).
    pub addr: SocketAddr,
    /// The HTTPS listener, when the daemon listens on the network.
    pub network_addr: Option<SocketAddr>,
    /// Certificate fingerprint clients pin (`AB:CD:...`), when networked.
    pub tls_fingerprint: Option<String>,
    pub data_dir: PathBuf,
    pub service: Arc<DaemonService>,
    pub bus: Arc<EventBus>,
    pub tokens: http::Tokens,
    pub devices: Arc<tokens::TokenStore>,
    pub web: Arc<web::Web>,
    shutdown: watch::Sender<bool>,
    server: JoinHandle<()>,
    network_server: Option<JoinHandle<()>>,
    _lock: File,
}

impl RunningDaemon {
    /// Stop accepting calls, give streams [`SHUTDOWN_GRACE`], remove the
    /// discovery files this process wrote.
    pub async fn shutdown(self) {
        let _ = self.shutdown.send(true);
        let _ = self.server.await;
        if let Some(network) = self.network_server {
            let _ = network.await;
        }
        // Persist the queue and position (writes are otherwise coalesced).
        if let Some(playback) = &self.service.ctx.playback {
            let playback = playback.clone();
            let _ = tokio::task::spawn_blocking(move || playback.flush_checkpoint_for_exit()).await;
        }
        self.devices.flush();
        discovery::remove(&self.data_dir, &self.tokens);
    }

    /// Resolve when the server task ends on its own (it only does so after
    /// [`RunningDaemon::request_shutdown`] or a listener failure).
    pub fn request_shutdown(&self) {
        let _ = self.shutdown.send(true);
    }
}

fn lock_data_dir(data_dir: &Path) -> Result<File, String> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(data_dir.join(LOCK_FILE))
        .map_err(|error| format!("cannot open the daemon lock file: {error}"))?;
    file.try_lock()
        .map_err(|_| format!("another burrata-daemon already uses {}", data_dir.display()))?;
    Ok(file)
}

/// Open everything and start serving. Must run inside a Tokio runtime.
pub async fn start(config: DaemonConfig) -> Result<RunningDaemon, String> {
    let networked = !config.listen.ip().is_loopback();
    if networked && !config.allow_network {
        return Err(format!(
            "refusing to listen on {}: not a loopback address (pass --allow-network, or set listen in daemon.json, to serve HTTPS to the network with device tokens)",
            config.listen
        ));
    }
    let data_dir = config.data_dir.clone();
    std::fs::create_dir_all(&data_dir)
        .map_err(|error| format!("cannot create {}: {error}", data_dir.display()))?;
    let lock = lock_data_dir(&data_dir)?;

    let bus = EventBus::new(None);
    let events: Arc<dyn EventSink> = bus.clone();
    let store = Arc::new(
        Store::open(&data_dir.join("burrata.sqlite"), hooks::store_hooks())
            .map_err(|error| error.to_string())?,
    );
    let history = Arc::new(PlaybackHistory::open_with_barrier(
        &data_dir.join("playback-history.sqlite"),
        store.library_write_barrier(),
    )?);
    let connections = Arc::new(ConnectionManager::new(store.clone()));
    let acquisition = Arc::new(AcquisitionManager::new(
        Arc::new(hosts::HeadlessAcquisitionHost),
        events.clone(),
        store.clone(),
        connections.clone(),
    ));
    let artists = Arc::new(ArtistService::new(store.clone())?);
    let analysis = Arc::new(AnalysisManager::new(
        events.clone(),
        store.clone(),
        Arc::new(hosts::HeadlessAnalysisHost),
    ));
    let playback = if config.start_playback {
        // The daemon has no webview session to migrate: it owns the queue
        // natively from the start (an existing queue in this store is kept).
        if burrata_engine::native_session_migration::needs_legacy_session(&store)? {
            store
                .save_playback_checkpoint_and_engine(None, None, Some(&serde_json::json!("native")))
                .map_err(|error| format!("cannot initialise playback: {error}"))?;
        }
        match PlaybackService::new(
            Arc::new(hosts::HeadlessEngineHost),
            Arc::new(playback::PlaybackEvents {
                downstream: events.clone(),
            }),
            store.clone(),
            acquisition.clone(),
            history.clone(),
        ) {
            Ok(playback) => Some(playback),
            Err(error) => {
                eprintln!("burrata-daemon: playback engine unavailable: {error}");
                None
            }
        }
    } else {
        None
    };
    let playback_frontend = playback.as_ref().map(|service| {
        playback::DaemonPlayback::new(service.clone(), store.clone())
            as Arc<dyn burrata_service::PlaybackFrontend>
    });
    let discovery = Arc::new(burrata_providers::discovery::DiscoveryService::new(
        artists.clone(),
        acquisition.clone(),
        store.clone(),
        connections.clone(),
    ));
    let ctx = ServiceCtx {
        store,
        acquisition,
        artists,
        connections,
        analysis,
        history,
        events,
        mutations: Arc::new(tokio::sync::Mutex::new(())),
        // TODO (step T): remote playlists need a ProviderTransport (managed
        // browser session); autotag, provider session, browser import,
        // collection import, playlist enrichment, artist links, mixxx export,
        // release downloads, YouTube support and the UI bridge are app-side
        // hosts. Queued-playback receipts are not implemented (see
        // `playback.rs`).
        remote_playlists: None,
        provider_reads: Some(Arc::new(Default::default())),
        provider_session: None,
        autotag: None,
        browser: None,
        playlist_enrichment: None,
        collection_imports: None,
        artist_links: None,
        playlist_edit: None,
        playlist_export: None,
        release_downloads: None,
        ui_bridge: None,
        discovery: Some(discovery),
        youtube_support: None,
        playback,
        playback_frontend,
    };
    let service = DaemonService::new(ctx, bus.clone(), &data_dir);
    let tokens = discovery::load_or_create_tokens(&data_dir);
    let devices = Arc::new(tokens::TokenStore::open(&data_dir)?);
    let remote_state = remote_http::RemoteState::new(
        service.clone(),
        devices.clone(),
        remote::RemotePolicy {
            remote_manage: config.remote_manage,
        },
    );
    let ui_dir = config
        .web_ui
        .clone()
        .or_else(web::default_ui_dir)
        .filter(|dir| dir.join("index.html").is_file());
    let web = web::Web::new(
        ui_dir,
        data_dir.clone(),
        devices.clone(),
        config.remote_manage,
    );
    let loopback_tokens = Arc::new(tokens.clone());
    let app = http::router(
        service.clone(),
        bus.clone(),
        tokens.clone(),
        devices.clone(),
        remote_state.clone(),
    )
    .merge(web::router(
        web.clone(),
        remote_state.clone(),
        Some(loopback_tokens),
        false,
    ));

    // Loopback listener: plain HTTP for the discovery files and the local CLI.
    // With a network listen it binds its own ephemeral port; the configured
    // address then serves HTTPS only.
    let local_bind = if networked {
        "127.0.0.1:0".parse().expect("loopback address")
    } else {
        config.listen
    };
    let listener = tokio::net::TcpListener::bind(local_bind)
        .await
        .map_err(|error| format!("cannot listen on {local_bind}: {error}"))?;
    let addr = listener.local_addr().map_err(|error| error.to_string())?;
    let (shutdown, mut stop) = watch::channel(false);

    let mut network_addr = None;
    let mut advertised_sans = Vec::new();
    let mut tls_fingerprint = None;
    let mut network_server = None;
    if networked {
        let sans = tls::default_sans(config.listen, &config.tls_sans);
        let identity = tls::load_or_create(&data_dir, sans.clone())?;
        advertised_sans = sans;
        let network = tokio::net::TcpListener::bind(config.listen)
            .await
            .map_err(|error| format!("cannot listen on {}: {error}", config.listen))?;
        network_addr = Some(network.local_addr().map_err(|error| error.to_string())?);
        tls_fingerprint = Some(identity.fingerprint.clone());
        let remote_app = remote_http::router(bus.clone(), remote_state.clone()).merge(web::router(
            web.clone(),
            remote_state.clone(),
            None,
            true,
        ));
        let acceptor = identity.acceptor();
        let stop = stop.clone();
        network_server = Some(tokio::spawn(tls::serve(
            network,
            remote_app,
            acceptor,
            stop,
            SHUTDOWN_GRACE,
        )));
    }
    web.set_urls(web::advertised_urls(addr, network_addr, &advertised_sans));
    discovery::write(&data_dir, addr, &tokens)?;

    let mut serve_stop = stop.clone();
    let server = tokio::spawn(async move {
        let serve = axum::serve(listener, app).with_graceful_shutdown(async move {
            let _ = serve_stop.wait_for(|stopped| *stopped).await;
        });
        let mut serve = std::pin::pin!(std::future::IntoFuture::into_future(serve));
        tokio::select! {
            result = serve.as_mut() => {
                if let Err(error) = result {
                    eprintln!("burrata-daemon: server error: {error}");
                }
            }
            // Long-lived SSE/WebSocket streams would hold a graceful
            // shutdown open forever; give them a short grace period.
            _ = async {
                let _ = stop.wait_for(|stopped| *stopped).await;
                tokio::time::sleep(SHUTDOWN_GRACE).await;
            } => {}
        }
    });
    Ok(RunningDaemon {
        addr,
        network_addr,
        tls_fingerprint,
        data_dir,
        service,
        bus,
        tokens,
        devices,
        web,
        shutdown,
        server,
        network_server,
        _lock: lock,
    })
}
