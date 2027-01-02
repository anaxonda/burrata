//! Headless Burrata daemon (step S6): the automation HTTP API served from the
//! Tauri-free crates, without a webview.
//!
//! [`start`] opens the store and the playback history in the daemon's own data
//! directory, builds the [`burrata_service::ServiceCtx`] with the services a
//! headless host can run, binds the listener, writes the discovery files
//! (`automation.json` full token, `automation-read.json` read-only token) and
//! serves until [`RunningDaemon::shutdown`].
#[cfg(all(test, unix))]
#[path = "../../../tests/fixtures/test_script.rs"]
mod test_script;

pub mod acme;
pub mod admin;
pub mod app_share;
pub mod artwork;
pub mod backups;
pub mod ca;
pub mod chain;
pub mod cli;
mod companion_transport;
pub mod credential_file;
pub mod credential_keystore;
mod desktop_duties;
pub mod device_access;
pub mod discovery;
pub mod dns;
pub mod embedded;
pub mod guest_access;
pub mod guest_activity;
pub mod hooks;
pub mod hosts;
pub mod http;
mod lan;
mod local_files_host;
pub mod local_http;
pub mod net_policy;
pub mod party;
pub mod plain_http;
pub mod playback;
pub mod provider_session_stores;
mod quit;
pub mod remote;
pub mod remote_http;
mod restored_host;
mod save_window;
pub mod secrets;
pub mod service;
pub mod stream;
pub mod sync_peers;
pub mod tailscale;
pub mod tls;
pub mod tokens;
pub mod version;
pub mod visibility;
pub mod web;
pub mod window_access;
mod window_host;
mod window_life;
mod window_monochrome;
/// For local tools: checking that a player holds the value in its file.
pub use burrata_service::local_credential;

use burrata_core::event_sink::EventSink;
use burrata_engine::profile_lock::{self, ProfileLock};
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
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{sync::watch, task::JoinHandle};

pub const DEFAULT_LISTEN: &str = "127.0.0.1:0";
/// Run a short blocking store read from request code without pinning an async
/// worker: on a multi-thread runtime the worker's other tasks move to a new
/// thread while it waits (a small runtime, like a phone's two workers, would
/// otherwise stop accepting connections behind a busy store).
pub(crate) fn off_worker<T>(operation: impl FnOnce() -> T) -> T {
    let multi = tokio::runtime::Handle::try_current()
        .is_ok_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread);
    if multi {
        tokio::task::block_in_place(operation)
    } else {
        operation()
    }
}

/// How long open SSE/WebSocket streams get to finish after shutdown starts.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(3);
pub(crate) const LOCK_FILE: &str = burrata_engine::profile_lock::SERVER_LOCK_FILE;

#[derive(Clone)]
pub struct DaemonConfig {
    pub data_dir: PathBuf,
    pub listen: SocketAddr,
    /// More HTTPS addresses served with the same certificate and routes (Tailscale and the
    /// local network each get their own, so nothing else on the machine is exposed).
    pub extra_listen: Vec<SocketAddr>,
    /// The plain-HTTP guest page, on the local network address only.
    pub guest_http: Option<SocketAddr>,
    pub allow_ordinary_lan_guests: bool,
    /// Pairing without a code for devices of the same Tailscale account (None: off).
    pub tailnet_identity: Option<Arc<dyn tailscale::TailnetIdentity>>,
    /// What the file or command line resolved to, for `get_server_visibility`.
    pub visibility: visibility::Running,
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
    /// Resolve browser streams through the direct YouTube route first (see `stream`).
    pub direct_youtube_streams: bool,
    /// The label for this host when the UI runs on the same device (Android: "This phone").
    pub own_device_label: Option<String>,
    /// Where downloads go until the user picks a music folder: created and saved when the setting is
    /// empty (the Android app uses a folder in its own storage so a download works out of the box).
    pub default_music_directory: Option<PathBuf>,
    /// Replaces the desktop yt-dlp support host (Android's managed zipapp).
    pub youtube_support_host: Option<Arc<dyn burrata_service::YouTubeSupportHost>>,
    /// Replaces the stream-based slice reader that browser-player detection uses (tests).
    pub source_slice_host: Option<Arc<dyn burrata_service::SourceSliceHost>>,
    /// Android: move finished downloads from `default_music_directory` into shared storage.
    pub storage_exporter: Option<Arc<dyn burrata_service::storage_export::StorageExporter>>,
    /// Let the owner switch the LAN listener on and off at runtime (`set_network_share`),
    /// as the Android app does. Off by default; `listen`/`allow_network` stay the static route.
    pub share_toggle: bool,
    /// Mount the owner window's routes (`window_access`). Off unless a window will use
    /// this player: a headless server has none.
    pub window_access: bool,
    /// The web interface built into the program, for a player's "Share on network".
    pub web_assets: Option<Arc<dyn web::UiAssets>>,
    /// Serves Monochrome's encrypted audio to the decoder, for a player behind a window.
    pub monochrome_relay:
        Option<Arc<dyn burrata_providers::monochrome_playback::MonochromeResourceRegistrar>>,
    /// `--server-library`: take a database that cannot tell whose it is as this server's.
    pub server_library_claimed: bool,
    /// Connected Subsonic/Jellyfin sessions, when the host owns them (the desktop app does).
    pub server_library: Option<Arc<dyn burrata_service::ServerLibraryHost>>,
    /// Offer this machine's speakers to clients as an output target
    /// (`--no-speakers`, config `speakers: false` turn it off). Needs
    /// `start_playback` and an audio output device. Turning it off also
    /// means no playback engine is built: the daemon never opens a local
    /// audio output and the playback tools answer `UNSUPPORTED`.
    pub speakers: bool,
    /// Built web UI directory served at `/` (`--web-ui`, config `webUi`);
    /// `None` falls back to a packaged `web`/`dist` next to the executable.
    pub web_ui: Option<PathBuf>,
    /// Browser TLS chain and the opt-in plain-HTTP listener (see [`chain`]).
    pub chain: chain::ChainConfig,
    /// Encrypted credentials file (`--secrets-file`, config `secretsFile`).
    /// `None`: the OS keyring when it works, else
    /// `DATA_DIR/secrets/credentials.enc` (see [`credential_file`]).
    pub secrets_file: Option<PathBuf>,
    /// Credential store for source connections; `None` picks one (see
    /// `secrets_file`).
    /// Tests inject an in-memory one so they never touch the real keyring.
    pub credentials: Option<Arc<dyn burrata_providers::connections::CredentialStore>>,
    /// Name this device shows to sync peers; `None` uses the host name.
    pub sync_name: Option<String>,
    /// A hub relays sync between devices and, by default, does not receive
    /// connection secrets. `None`: a hub unless this is an embedded app.
    pub sync_hub: Option<bool>,
    /// The window a host opens to sign in to Spotify or YouTube (Android's WebView). A server
    /// has none and signs in by importing a captured browser session.
    pub login_surface: Option<Arc<dyn burrata_provider_session::traits::LoginSurface>>,
    /// What the UI is told about where Spotify and YouTube sign-ins are stored
    /// (`"android-keystore"` on Android); `None` derives it from the credential store in use.
    pub credential_storage_label: Option<&'static str>,
    /// The HTTP the provider checks use; `None` is the shared reqwest client. Tests inject
    /// recorded answers so nothing reaches Spotify or YouTube.
    pub provider_http: Option<Arc<dyn burrata_provider_session::http::Http>>,
    /// A daemon the CLI started (`--quit-when-idle`): the full token may ask it to quit.
    pub quit_on_request: bool,
}

impl std::fmt::Debug for DaemonConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DaemonConfig")
            .field("data_dir", &self.data_dir)
            .field("listen", &self.listen)
            .finish_non_exhaustive()
    }
}

impl DaemonConfig {
    /// Keep connector credentials in memory only. Every test config calls this:
    /// a test must never read or write the real OS keyring (see
    /// `burrata_providers::connections::forbid_real_keyring_in_tests`).
    pub fn use_memory_credentials(&mut self) -> &mut Self {
        self.credentials = Some(burrata_providers::connections::MemoryCredentialStore::new());
        self
    }

    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            listen: DEFAULT_LISTEN.parse().expect("default listen address"),
            extra_listen: Vec::new(),
            guest_http: None,
            allow_ordinary_lan_guests: false,
            tailnet_identity: None,
            visibility: Default::default(),
            allow_network: false,
            remote_manage: false,
            tls_sans: Vec::new(),
            start_playback: true,
            direct_youtube_streams: false,
            own_device_label: None,
            default_music_directory: None,
            youtube_support_host: None,
            source_slice_host: None,
            storage_exporter: None,
            share_toggle: false,
            window_access: false,
            web_assets: None,
            monochrome_relay: None,
            server_library_claimed: false,
            server_library: None,
            speakers: true,
            web_ui: None,
            chain: chain::ChainConfig::default(),
            secrets_file: None,
            credentials: None,
            login_surface: None,
            credential_storage_label: None,
            provider_http: None,
            sync_name: None,
            sync_hub: None,
            quit_on_request: false,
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
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FileConfig {
    /// Listen address; a non-loopback value enables the HTTPS network listener.
    pub listen: Option<String>,
    /// Old switch for remote manage-scope calls. Owner devices now manage by
    /// default, so this is still read (old files stay valid) but no longer
    /// restricts anything: use `onlyLocalChanges` to lock the server.
    #[serde(default)]
    pub remote_manage: bool,
    /// Server lock "Only allow changes from this machine" (default false): paired
    /// devices, owners included, cannot call manage-scope tools; only the
    /// machine itself can change settings and connections.
    #[serde(default)]
    pub only_local_changes: bool,
    /// Extra certificate names (host names or IPs).
    #[serde(default)]
    pub tls_sans: Vec<String>,
    /// Directory of the built web UI to serve at `/`.
    pub web_ui: Option<String>,
    /// Own domain for automatic Let's Encrypt (DNS-01). Needs `dnsProvider`
    /// and an API token stored with `burrata-daemon tls set-dns-token`.
    pub domain: Option<String>,
    /// DNS provider for the challenge (`cloudflare`).
    pub dns_provider: Option<String>,
    /// Cloudflare zone id, when the token cannot list zones.
    pub dns_zone_id: Option<String>,
    /// Use the Let's Encrypt staging endpoint (testing).
    #[serde(default)]
    pub acme_staging: bool,
    /// Explicit ACME directory URL (overrides staging/production).
    pub acme_directory: Option<String>,
    pub acme_email: Option<String>,
    /// Bring your own certificate chain and key (PEM paths).
    pub tls_cert: Option<String>,
    pub tls_key: Option<String>,
    /// Opt-in plain HTTP on the LAN (testing only; shows a warning).
    #[serde(default)]
    pub allow_plain_http: bool,
    /// Port for the plain-HTTP listener (default: listen port + 1).
    pub plain_http_port: Option<u16>,
    /// Do not look for Tailscale.
    #[serde(default)]
    pub disable_tailscale: bool,
    /// Turn off pairing without a code for devices of the same Tailscale account.
    #[serde(default)]
    pub disable_tailnet_pairing: bool,
    /// Where this server is reachable from (`tailscale`, `localNetwork`); when present it
    /// decides the listen addresses, keeping the port of `listen`.
    pub visible_on: Option<visibility::VisibleOn>,
    /// The plain-HTTP guest page on the local network (`enabled`, `port`).
    pub guest_http: Option<visibility::GuestHttp>,
    /// Encrypted credentials file instead of the OS keyring (see
    /// `--secrets-file`).
    pub secrets_file: Option<String>,
    /// Offer the server's speakers to clients (default true).
    #[serde(default = "default_true")]
    pub speakers: bool,
}

fn default_true() -> bool {
    true
}

impl Default for FileConfig {
    /// No `daemon.json` behaves exactly like an empty one (a derived `Default` would
    /// turn `speakers` off, contradicting its documented default).
    fn default() -> Self {
        serde_json::from_str("{}").expect("an empty daemon.json is valid")
    }
}

impl FileConfig {
    /// Whether paired owner devices may call manage-scope tools: always, unless
    /// the server is locked to this machine.
    pub fn owners_may_manage(&self) -> bool {
        !self.only_local_changes
    }

    /// The TLS chain settings of the file.
    pub fn chain(&self) -> chain::ChainConfig {
        chain::ChainConfig {
            domain: self.domain.clone().map(|d| d.trim().to_ascii_lowercase()),
            dns_provider: self.dns_provider.clone(),
            dns_zone_id: self.dns_zone_id.clone(),
            dns_api_url: None,
            acme_staging: self.acme_staging,
            acme_directory: self.acme_directory.clone(),
            acme_email: self.acme_email.clone(),
            tls_cert: self.tls_cert.clone().map(PathBuf::from),
            tls_key: self.tls_key.clone().map(PathBuf::from),
            allow_plain_http: self.allow_plain_http,
            plain_http_port: self.plain_http_port,
            disable_tailscale: self.disable_tailscale,
        }
    }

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

/// How long a stopping daemon waits for a backup or restore.
const BACKUP_GRACE: Duration = Duration::from_secs(60);

/// One deadline for the whole shutdown: a backup's grace and a little for the rest.
const SHUTDOWN_DEADLINE: Duration = Duration::from_secs(BACKUP_GRACE.as_secs() + 15);

/// `work`, or `None` once the deadline passed. Work left running may still write, so the
/// profile's lock is then kept until the process ends.
async fn within<T>(
    deadline: Duration,
    lock: Arc<ProfileLock>,
    work: impl std::future::Future<Output = T>,
) -> Option<T> {
    let done = tokio::time::timeout(deadline, work).await;
    if done.is_err() {
        std::mem::forget(lock);
    }
    done.ok()
}

struct PlayerLender {
    ctx: ServiceCtx,
    bus: Arc<EventBus>,
    web_ui: Option<Arc<dyn web::UiAssets>>,
}

impl app_share::ShareHost for PlayerLender {
    fn services(&self) -> Result<(ServiceCtx, Arc<EventBus>), String> {
        Ok((self.ctx.clone(), self.bus.clone()))
    }

    fn web_ui(&self) -> Option<Arc<dyn web::UiAssets>> {
        self.web_ui.clone()
    }
}

pub struct RunningDaemon {
    youtube_support: burrata_providers::youtube_support::YouTubeSupportManager,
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
    /// Set when a staged restore asks for a restart; `main` then exits with
    /// [`backups::RESTART_EXIT_CODE`].
    pub restart: Arc<backups::RestartSignal>,
    shutdown: watch::Sender<bool>,
    server: JoinHandle<()>,
    network_server: Option<JoinHandle<()>>,
    /// The other HTTPS addresses (Tailscale and the local network each have one).
    extra_servers: Vec<JoinHandle<()>>,
    /// The plain-HTTP guest page, when on.
    pub guest_http_addr: Option<SocketAddr>,
    guest_server: Option<JoinHandle<()>>,
    /// The opt-in plain-HTTP LAN listener, when `allowPlainHttp` is on.
    pub plain_http_addr: Option<SocketAddr>,
    plain_server: Option<JoinHandle<()>>,
    chain_task: Option<JoinHandle<()>>,
    sync_task: JoinHandle<()>,
    /// Takes up interrupted Soulseek downloads after the start.
    resume_task: JoinHandle<()>,
    share_manager: Option<Arc<embedded::ShareManager>>,
    app_share: Option<Arc<app_share::AppShare>>,
    app_share_task: Option<JoinHandle<()>>,
    /// The window's side, on a player a window can use.
    window: Option<Arc<window_host::DaemonWindow>>,
    /// Stands in for the desktop app.
    as_desktop: bool,
    duties: Vec<JoinHandle<()>>,
    /// Answers devices on the network that search for a typed owner code.
    _announce: Option<burrata_remote::discover::Responder>,
    /// Set by `POST /automation/quit` (see [`DaemonConfig::quit_on_request`]).
    pub quit: Arc<tokio::sync::Notify>,
    /// Writers on plain threads; all have ended before the profile can be taken over.
    workers: Vec<burrata_core::worker::Worker>,
    _lock: Arc<ProfileLock>,
}

impl RunningDaemon {
    /// For a host that takes over what the window did: answers whether the window has left
    /// and "keep playing when it is closed" is on. `None` on a player no window can use.
    pub fn window_left_playing(&self) -> Option<impl Fn() -> bool + Send + 'static> {
        let window = self.window.clone()?;
        Some(move || {
            player_holds_controls(
                window.has_window(),
                window.gone_for().is_some(),
                window.keeps_playing(),
            )
        })
    }

    /// Stop accepting calls, give streams [`SHUTDOWN_GRACE`], remove the
    /// discovery files this process wrote. `false`: a backup or restore did not end within
    /// [`BACKUP_GRACE`]; end the process now, which releases the profile.
    pub async fn shutdown(self) -> bool {
        let data_dir = self.data_dir.clone();
        let tokens = [
            (
                burrata_service::discovery::FULL_FILE,
                self.tokens.full.clone(),
            ),
            (
                burrata_service::discovery::READ_FILE,
                self.tokens.read_only.clone(),
            ),
        ];
        let lock = self._lock.clone();
        let stage = Arc::new(std::sync::Mutex::new("open requests"));
        match within(SHUTDOWN_DEADLINE, lock, self.stop(stage.clone())).await {
            Some(drained) => drained,
            None => {
                eprintln!(
                    "burrata-daemon: {} have not ended after {} s; stopping anyway",
                    stage.lock().map(|stage| *stage).unwrap_or("some tasks"),
                    SHUTDOWN_DEADLINE.as_secs()
                );
                for (name, token) in &tokens {
                    burrata_service::discovery::remove_own(&data_dir, name, token);
                }
                false
            }
        }
    }

    async fn stop(self, stage: Arc<std::sync::Mutex<&'static str>>) -> bool {
        let now = |next: &'static str| {
            if let Ok(mut stage) = stage.lock() {
                *stage = next;
            }
        };
        self.service.stream.close();
        self.service.writers.send_replace(true);
        let _ = self.shutdown.send(true);
        // Close admission before waiting for requests and workers. The
        // process-wide broker and idle monitor can outlive both.
        if let Some(share) = &self.share_manager {
            share.disable().await;
        }
        if let Some(share) = &self.app_share {
            share.shutdown().await;
        }
        if let Some(task) = self.app_share_task {
            task.abort();
        }
        if let Err(error) = self.youtube_support.shutdown_for_exit().await {
            eprintln!("burrata-daemon: {error}");
        }
        let _ = self.server.await;
        if let Some(network) = self.network_server {
            let _ = network.await;
        }
        for extra in self.extra_servers {
            let _ = extra.await;
        }
        if let Some(guest) = self.guest_server {
            let _ = guest.await;
        }
        if let Some(plain) = self.plain_server {
            let _ = plain.await;
        }
        now("background tasks");
        for task in &self.duties {
            task.abort();
        }
        self.sync_task.abort();
        self.resume_task.abort();
        let _ = self.resume_task.await;
        if let Some(task) = self.chain_task {
            task.abort();
            let _ = task.await;
        }
        let _ = self.sync_task.await;
        if let Some(sync) = &self.service.ctx.device_sync {
            sync.wait_for_store_idle().await;
        }
        // Stop the download workers (and wait for them) before the data-dir
        // lock is released, so a successor never races a ghost worker that
        // still moves staged files or rewrites job rows.
        now("downloads and analyses");
        self.service.ctx.shutdown_workers().await;
        self.service.writers.closed().await;
        now("a backup or restore");
        let mut drained = true;
        if let Some(backups) = &self.service.ctx.backups {
            drained = backups.manager.shutdown(BACKUP_GRACE).await;
            if !drained {
                eprintln!(
                    "burrata-daemon: a backup or restore has not ended after {} s; stopping anyway",
                    BACKUP_GRACE.as_secs()
                );
            }
        }
        now("the play queue's last save");
        // Persist the queue and position (writes are otherwise coalesced).
        if let Some(playback) = &self.service.ctx.playback {
            let playback = playback.clone();
            let _ = tokio::task::spawn_blocking(move || playback.flush_checkpoint_for_exit()).await;
        }
        self.devices.flush();
        // The app keeps its discovery files, and with them the automation token.
        discovery::remove(&self.data_dir, &self.tokens);
        now("library maintenance");
        let workers = self.workers;
        let _ = tokio::task::spawn_blocking(move || {
            workers
                .into_iter()
                .for_each(|worker| worker.stop_and_wait())
        })
        .await;
        if drained {
            self._lock.retire();
        }
        drained
    }

    /// Whether this computer plays.
    fn sounding(&self) -> bool {
        self.service.ctx.playback.as_ref().is_some_and(|playback| {
            matches!(
                playback.snapshot()["status"].as_str(),
                Some("playing" | "buffering" | "resolving")
            )
        })
    }

    /// One look at the window: `true` when the player is to end now.
    pub(crate) async fn window_ends_it(
        &self,
        departure: &mut window_life::Departure,
    ) -> Option<bool> {
        let window = self.window.as_ref()?;
        if window.has_window() {
            quit::note_activity();
        }
        let verdict = departure.verdict(
            window.gone_for(),
            window.keeps_playing(),
            self.sounding(),
            // Somebody else's listening does not keep a player whose window is gone.
            self.working(false),
            quit::active_within(window_life::Departure::ends_after()),
        );
        match verdict {
            window_life::Verdict::Usual => None,
            window_life::Verdict::Stay => Some(false),
            window_life::Verdict::End => Some(true),
            window_life::Verdict::Pause => {
                let pause = serde_json::json!({"command": {"action": "pause"}});
                if let Err(error) =
                    burrata_service::handlers::call(&self.service.ctx, "playback_command", pause)
                        .await
                {
                    eprintln!(
                        "burrata-daemon: could not stop the sound: {}",
                        error.message
                    );
                }
                Some(false)
            }
        }
    }

    /// The app's unasked background work, on a player that stands in for it. For the program
    /// to call once; it ends with the process.
    pub(crate) fn start_desktop_duties(&mut self) {
        if self.as_desktop {
            self.duties = desktop_duties::start(&self.service.ctx, self.data_dir.clone());
        }
    }

    /// Sound or running work: what keeps an idle player from quitting besides requests.
    pub(crate) fn busy(&self) -> bool {
        self.working(true)
    }

    /// [`Self::busy`], with or without the sound being sent to other devices and guests.
    fn working(&self, streams: bool) -> bool {
        let ctx = &self.service.ctx;
        let playing = self.sounding();
        let work = || burrata_service::app_status::Work {
            backup: ctx
                .backups
                .as_ref()
                .is_some_and(|backups| matches!(backups.manager.active_job_status(), Ok(Some(_)))),
            syncing: ctx
                .device_sync
                .as_ref()
                .is_some_and(|sync| sync.exchanging()),
            transfers: streams && guest_activity::open_streams() > 0
                || ctx.acquisition.active_transfers() > 0
                || ctx.downloads.working(),
            writing: self.service.writers.receiver_count() > 0,
            analyses: ctx.analysis.pending_count() > 0
                || ctx.analysis_jobs.as_ref().is_some_and(|jobs| jobs.active()),
        };
        playing || burrata_service::app_status::work_running(&work())
    }

    /// Resolve when the server task ends on its own (it only does so after
    /// [`RunningDaemon::request_shutdown`] or a listener failure).
    pub fn request_shutdown(&self) {
        let _ = self.shutdown.send(true);
    }
}

/// The lock for a server part: inside the app, the app's own.
pub(crate) fn lock_for_host(data_dir: &Path) -> Result<Arc<ProfileLock>, String> {
    profile_lock::join(data_dir).map_err(|error| error.to_string())
}

struct Listeners {
    /// Loopback: plain HTTP for the discovery files and the local CLI. With a network
    /// listen it has its own ephemeral port; the configured address then serves HTTPS only.
    local: tokio::net::TcpListener,
    network: Option<tokio::net::TcpListener>,
    extra: Vec<tokio::net::TcpListener>,
    plain: Option<tokio::net::TcpListener>,
}

impl Listeners {
    async fn bind(config: &DaemonConfig, networked: bool) -> Result<Self, String> {
        let bind = |address: SocketAddr| async move {
            tokio::net::TcpListener::bind(address)
                .await
                .map_err(|error| format!("cannot listen on {address}: {error}"))
        };
        let local = bind(if networked {
            "127.0.0.1:0".parse().expect("loopback address")
        } else {
            config.listen
        })
        .await?;
        let mut listeners = Self {
            local,
            network: None,
            extra: Vec::new(),
            plain: None,
        };
        if !networked {
            return Ok(listeners);
        }
        let network = bind(config.listen).await?;
        let port = network
            .local_addr()
            .map_err(|error| error.to_string())?
            .port();
        listeners.network = Some(network);
        for address in &config.extra_listen {
            // The same port on each address, so one name works on all of them.
            listeners
                .extra
                .push(bind(SocketAddr::new(address.ip(), port)).await?);
        }
        if config.chain.allow_plain_http {
            // Cleartext carries pairing codes and tokens: loopback only, never
            // the network interface the HTTPS listener uses.
            let ip = std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
            let explicit = config.chain.plain_http_port;
            // Unset: listen port + 1, or an ephemeral port when that is
            // impossible (ephemeral listen port, or the neighbour is taken).
            let first = explicit.unwrap_or(if config.listen.port() == 0 {
                0
            } else {
                port.wrapping_add(1)
            });
            let plain = match bind(SocketAddr::new(ip, first)).await {
                Ok(plain) => plain,
                Err(_) if explicit.is_none() && first != 0 => bind(SocketAddr::new(ip, 0)).await?,
                Err(error) => return Err(format!("{error} (plain HTTP)")),
            };
            listeners.plain = Some(plain);
        }
        Ok(listeners)
    }
}

/// Turn the user permission switch `manage` on, keeping read and control as
/// they are.
pub fn enable_manage_permission(store: &Store) -> Result<(), String> {
    let mut permissions: service::Permissions = store
        .get_json_preference(service::PERMISSIONS_KEY)?
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default();
    if permissions.manage {
        return Ok(());
    }
    permissions.manage = true;
    store.set_json_preference(
        service::PERMISSIONS_KEY,
        &serde_json::to_value(permissions).map_err(|error| error.to_string())?,
    )
}

/// The credential store: an injected one (tests), the explicit secrets file,
/// else one chosen on first use (the OS keyring when it works, otherwise the
/// daemon's own encrypted file).
fn select_credential_store(
    config: &DaemonConfig,
    data_dir: &Path,
) -> Arc<dyn burrata_providers::connections::CredentialStore> {
    if let Some(credentials) = config.credentials.clone() {
        return credentials;
    }
    if let Some(path) = &config.secrets_file {
        return Arc::new(credential_file::FileCredentialStore::new(path.clone()));
    }
    Arc::new(credential_file::AutoCredentialStore::new(
        data_dir.to_path_buf(),
    ))
}

/// Open everything and start serving. Must run inside a Tokio runtime.
pub async fn start(mut config: DaemonConfig) -> Result<RunningDaemon, String> {
    let networked = !config.listen.ip().is_loopback();
    if networked && !config.allow_network {
        return Err(format!(
            "refusing to listen on {}: not a loopback address (pass --allow-network, or set listen in daemon.json, to serve HTTPS to the network with device tokens)",
            config.listen
        ));
    }
    config.chain.validate()?;
    burrata_service::handlers::register_task_context(&party::CALLER_CONTEXT);
    stream::set_direct_youtube_streams(config.direct_youtube_streams);
    // One spelling of the path for everything, as the app uses: aliases and relative paths
    // would name other journals and other per-library credentials.
    std::fs::create_dir_all(&config.data_dir)
        .map_err(|error| format!("cannot create {}: {error}", config.data_dir.display()))?;
    config.data_dir = std::fs::canonicalize(&config.data_dir)
        .map_err(|error| format!("cannot resolve {}: {error}", config.data_dir.display()))?;
    let data_dir = config.data_dir.clone();
    // The desktop app's library is opened only when nothing is left for the app to do first.
    // Asked before the lock, so that a refused start leaves no file behind.
    let app_version = version::server_info().app_version;
    // A host that is the library's app (Android) owns it.
    let claimed = config.server_library_claimed || config.own_device_label.is_some();
    // On the app's library a player with the app's keyring can finish what the app staged.
    let duties = profile_lock::Duties {
        finishes: config.credentials.is_some() || config.secrets_file.is_none(),
        own_window: config.window_access,
    };
    let examine = || profile_lock::examine_as(&data_dir, &app_version, claimed, duties);
    examine()?;
    let lock = profile_lock::acquire(&data_dir, profile_lock::Owner::Server)
        .map_err(|error| error.to_string())?;
    let desktop = examine()? == profile_lock::Library::Desktop;
    burrata_store::sqlite_tmp::init(&data_dir);
    // A server finishes its own factory reset and restore, and the app's when it can do it
    // completely (otherwise a pending one was refused above). Only the holder of the lock gets
    // here, and the journals make each happen once.
    let finishes = !desktop || duties.finishes;
    // No database and nothing begun that would put one back: this start creates the library, so
    // no older window can be holding its play queue.
    let new_library = !data_dir.join("burrata.sqlite").exists()
        && !burrata_engine::backup_manager::pending_restore_exists(&data_dir)?
        && !burrata_engine::factory_reset::pending(&data_dir)?;
    let reset = finishes
        .then(|| {
            burrata_engine::factory_reset::prepare_startup(
                &data_dir,
                burrata_engine::backup_manager::pending_restore_exists(&data_dir)?,
            )
        })
        .transpose()?;

    // A restore staged by `restore_backup` is applied now, before anything
    // opens the databases, and cleaned up once they are open.
    let backup_staging = burrata_engine::backup_staging::BackupStaging::open(&data_dir)
        .map_err(|error| format!("cannot open the backup staging area: {error}"))?;
    backup_staging
        .cleanup_abandoned()
        .map_err(|error| format!("cannot clean up the backup staging area: {error}"))?;
    let restored = finishes
        && burrata_engine::backup_manager::apply_pending_restore_with_staging(
            &data_dir,
            &backup_staging,
        )?;

    let bus = EventBus::new(None);
    let events: Arc<dyn EventSink> = bus.clone();
    // Every address is taken before anything starts working on the library.
    let Listeners {
        local: listener,
        network,
        extra: extra_listeners,
        plain,
    } = Listeners::bind(&config, networked).await?;
    let store = Arc::new(
        Store::open(&data_dir.join("burrata.sqlite"), hooks::store_hooks())
            .map_err(|error| error.to_string())?,
    );
    // The lock outlives every worker that can still write.
    store.hold(lock.clone());
    let reset_applied = matches!(
        reset,
        Some(burrata_engine::factory_reset::Startup::ApplyCredentials { .. })
    );
    if !desktop {
        profile_lock::record_server(&store)?;
    } else {
        // A new library, or the empty one a reset leaves: still the app's, with no old queue.
        if new_library || reset_applied {
            store
                .save_playback_checkpoint_and_engine(None, None, Some(&serde_json::json!("native")))
                .map_err(|error| format!("cannot initialise playback: {error}"))?;
        }
        if reset_applied || config.window_access {
            profile_lock::record_app(&store, &app_version)?;
        }
    }
    // As the app after a restore: automatic work waits until the user has looked.
    if desktop && restored {
        use burrata_engine::restore_work_policy::{self as policy, AutomaticWorkKind as Kind};
        let unpaused = [
            Kind::MetadataRetagAnalysis,
            Kind::AssetAutotag,
            Kind::BackgroundSourcePreparation,
        ]
        .into_iter()
        .any(|kind| !policy::is_paused(&store, kind));
        if unpaused {
            policy::pause_all_after_restore(
                &store,
                "startup-recovered-restore",
                &burrata_service::playlist_enrichment::progress,
            )?;
        }
    }
    let mut workers: Vec<_> = store
        .spawn_background_maintenance(std::time::Duration::from_secs(60))
        .into_iter()
        .collect();
    let history = Arc::new(PlaybackHistory::open_with_barrier(
        &data_dir.join("playback-history.sqlite"),
        store.library_write_barrier(),
    )?);
    // Before the statistics thread, which holds the history alone.
    history.hold(lock.clone());
    store.set_play_stats_source(history.clone());
    workers.extend(history.spawn_stats_backfill());
    if finishes {
        if let Err(error) = burrata_engine::backup_manager::finalize_pending_restore(&data_dir) {
            eprintln!("burrata-daemon: restore cleanup needs review: {error}");
        }
    }
    burrata_engine::failure_log::initialize(&data_dir);
    // The recorder is off in a new process whatever the setting says.
    burrata_providers::playback_diagnostics::set_enabled(
        store.settings()?.playback_diagnostics_enabled,
    );
    // Where the app keeps its secrets, unless the caller chose another place.
    let app_keyring = desktop && config.credentials.is_none() && config.secrets_file.is_none();
    let credentials = if app_keyring {
        burrata_providers::connections::os_credential_store()
    } else {
        select_credential_store(&config, &data_dir)
    };
    let connections = Arc::new(ConnectionManager::with_keyring(
        store.clone(),
        credentials.clone(),
    ));
    let analysis = Arc::new(AnalysisManager::new(
        events.clone(),
        store.clone(),
        Arc::new(hosts::HeadlessAnalysisHost),
    ));
    // Downloads on this host land on the server. The tap runs post-download
    // hooks for every finished job, whoever queued it.
    // On Android the daemon is the phone's own host: its downloads land on the device, not on
    // a download server, and are recorded that way.
    let downloads = burrata_service::download_ops::DownloadService::new(
        if desktop || config.own_device_label.is_some() {
            burrata_service::download_ops::DESTINATION_DEVICE
        } else {
            burrata_service::download_ops::DESTINATION_SERVER
        },
    );
    burrata_service::download_ops::spawn_finished_cleanup(&store);
    if let Some(exporter) = &config.storage_exporter {
        burrata_service::storage_export::set_host_exporter(exporter.clone());
    }
    if let (Some(exporter), Some(root)) =
        (&config.storage_exporter, &config.default_music_directory)
    {
        downloads.add_hook(Arc::new(burrata_service::storage_export::ExportHook::new(
            store.clone(),
            exporter.clone(),
            root.clone(),
        )));
    }
    let artists = Arc::new(ArtistService::new(store.clone())?);
    let autotagger = burrata_engine::autotag::AutoTagger::deferred(
        events.clone(),
        store.clone(),
        artists.clone(),
        connections.clone(),
        None,
    );
    let autotag: Arc<dyn burrata_service::AutoTagHost> = autotagger.clone();
    store.enable_download_imports()?;
    downloads.set_connector(Arc::new(
        burrata_service::connectors::LibraryConnector::new(
            store.clone(),
            connections.clone(),
            events.clone(),
        ),
    ));
    let playback_owner = Arc::new(std::sync::OnceLock::new());
    let acquisition = Arc::new(AcquisitionManager::new(
        Arc::new(hosts::HeadlessAcquisitionHost {
            analysis: analysis.clone(),
            autotag: Some(autotag.clone()),
            playback: playback_owner.clone(),
        }),
        downloads.event_tap(events.clone()),
        store.clone(),
        connections.clone(),
    ));
    acquisition.set_app_service_once(artists.clone());
    // `--no-speakers` (or config `speakers: false`) means this host never
    // opens a local audio output: no playback engine is constructed at all, so
    // no tool path (play_tracks, resume, speakers_take, native output
    // inspection, ...) can reach the machine's audio device.
    let local_output = config.start_playback && config.speakers;
    let raw_playback = window_access::raw_playback();
    let playback = if local_output {
        // The daemon has no webview session to migrate: it owns the queue
        // natively from the start (an existing queue in this store is kept).
        // Never on the app's library: an unmoved queue is still in the window's browser
        // storage, and marking it moved would lose it (`migrate_native_playback`).
        if !desktop && burrata_engine::native_session_migration::needs_legacy_session(&store)? {
            store
                .save_playback_checkpoint_and_engine(None, None, Some(&serde_json::json!("native")))
                .map_err(|error| format!("cannot initialise playback: {error}"))?;
        }
        match PlaybackService::new(
            Arc::new(hosts::HeadlessEngineHost {
                data_dir: data_dir.clone(),
            }),
            Arc::new(playback::PlaybackEvents {
                downstream: events.clone(),
                window: raw_playback.clone(),
            }),
            store.clone(),
            acquisition.clone(),
            history.clone(),
        ) {
            Ok(playback) => {
                let _ = playback_owner.set(Arc::downgrade(&playback));
                Some(playback)
            }
            Err(error) => {
                eprintln!("burrata-daemon: playback engine unavailable: {error}");
                None
            }
        }
    } else {
        None
    };
    let speaker_info = if playback.is_some() {
        // Probing opens the default output device for an instant (cached).
        let device =
            tokio::task::spawn_blocking(burrata_engine::native_output::output_device_available)
                .await
                .unwrap_or(false);
        playback::speaker_availability(true, device, &playback::server_name())
    } else if local_output {
        let mut info = playback::speaker_availability(false, false, &playback::server_name());
        info.reason = Some("The server's playback engine could not start".into());
        info
    } else {
        playback::speaker_availability(false, false, &playback::server_name())
    };
    let mut speaker_info = speaker_info;
    speaker_info.own_device = config.own_device_label.clone();
    let playback_frontend = match playback.as_ref() {
        Some(service) => {
            playback::DaemonPlayback::new(service.clone(), store.clone(), speaker_info)
                as Arc<dyn burrata_service::PlaybackFrontend>
        }
        None => playback::NoOutputPlayback::new(speaker_info)
            as Arc<dyn burrata_service::PlaybackFrontend>,
    };
    let playback_frontend = Some(playback_frontend);
    let discovery = Arc::new(burrata_providers::discovery::DiscoveryService::new(
        artists.clone(),
        acquisition.clone(),
        store.clone(),
        connections.clone(),
    ));
    if let Some(engine) = &playback {
        engine.start_youtube_display_resolver(discovery.clone());
    }
    tokio::spawn(burrata_service::app_update::schedule(Arc::downgrade(
        &store,
    )));
    // Managed yt-dlp: the daemon updates it on its own (stable channel, with
    // checksums, a compatibility probe and rollback) while idle. The packaged
    // yt-dlp, Node and BgUtils token provider are used when they sit next to
    // the executable (`youtube-support/bgutil`, `tools/`); otherwise the
    // system tools are.
    let youtube_support = hosts::youtube_support(&data_dir);
    {
        // The update task can sleep through shutdown. Its idle callbacks
        // must not keep the profile databases alive across a restart.
        let jobs_store = Arc::downgrade(&store);
        let settings_store = jobs_store.clone();
        let playing = playback.as_ref().map(Arc::downgrade);
        let bus_events = events.clone();
        youtube_support.spawn_update_scheduler(
            burrata_providers::youtube_support::UpdateEnvironment {
                uses_managed: Box::new(move || {
                    settings_store
                        .upgrade()
                        .and_then(|store| store.settings().ok())
                        .is_some_and(|s| {
                            burrata_providers::acquisition::uses_managed_ytdlp(&s.yt_dlp_path)
                        })
                }),
                active_downloads: Box::new(move || {
                    jobs_store
                        .upgrade()
                        .and_then(|store| store.list_jobs().ok())
                        .map(|jobs| {
                            jobs.iter().any(|j| {
                                !matches!(j.state.as_str(), "completed" | "failed" | "cancelled")
                            })
                        })
                        .unwrap_or(true)
                }),
                playback_starting: Box::new(move || {
                    playing
                        .as_ref()
                        .and_then(|playback| playback.upgrade())
                        .is_some_and(|playback| {
                            matches!(
                                playback.snapshot()["status"].as_str(),
                                Some("resolving" | "buffering")
                            )
                        })
                }),
                changed: Box::new(move |status| {
                    burrata_core::event_sink::emit(
                        bus_events.as_ref(),
                        "youtube-support-state",
                        status,
                    )
                }),
            },
        );
    }
    let restart = Arc::new(backups::RestartSignal::default());
    let window_for_backups = Arc::new(std::sync::OnceLock::<Arc<window_host::DaemonWindow>>::new());
    let backup_manager = Arc::new(
        burrata_engine::backup_manager::BackupManager::with_optional_playback_and_staging(
            data_dir.clone(),
            store.clone(),
            history.clone(),
            playback.clone(),
            backup_staging,
        )
        .with_hooks(backups::hooks(
            desktop && config.window_access,
            // Filled in below, once the window's side exists.
            Some(Arc::new({
                let window = window_for_backups.clone();
                move || window.get().and_then(|window| window.left_behind())
            })),
        )),
    );
    // On the app's library the schedule waits for a window (`backups::follow_window`).
    let app_backups = desktop.then(|| Arc::downgrade(&backup_manager));
    if !desktop {
        backup_manager.start_scheduler(events.clone());
    }
    let backup_service = Arc::new(burrata_service::backups::BackupService {
        manager: backup_manager,
        host: Arc::new(backups::DaemonRestoreHost {
            events: events.clone(),
            signal: restart.clone(),
        }),
        default_dir: data_dir.join("backups"),
    });
    let directory_browser = Arc::new(burrata_providers::directory_browser::DirectoryBrowser::new(
        store.clone(),
    ));
    let media_secrets: Arc<dyn burrata_service::media_server::ServerSecrets> = if app_keyring {
        Arc::new(burrata_service::media_server::KeyringSecrets)
    } else {
        Arc::new(burrata_service::media_server::StoreSecrets(
            credentials.clone(),
        ))
    };
    if let Some(burrata_engine::factory_reset::Startup::ApplyCredentials { quarantine }) = reset {
        // As the app: keyring entries are removed only for its default profile; a copied
        // profile shares their names, so there they are only switched off.
        let default_profile = desktop
            && profile_lock::default_desktop_dir().and_then(|dir| std::fs::canonicalize(dir).ok())
                == std::fs::canonicalize(&data_dir).ok();
        let mut warnings = if app_keyring {
            burrata_providers::connections::reset_profile_credentials(&store, default_profile)?
        } else {
            burrata_providers::connections::reset_credentials_in(&store, credentials.as_ref())?
        };
        #[cfg(not(target_os = "android"))]
        if app_keyring && default_profile {
            warnings.extend(burrata_provider_session::reset::reset_profile_credentials(
                &quarantine,
                &burrata_providers::connections::delete_os_entry,
            ));
        }
        // Sign-ins a player kept itself: switched off with the moved file, and removed unless
        // a copied app profile shares their names with the original.
        if !app_keyring || default_profile {
            warnings.extend(burrata_provider_session::reset::reset_player_credentials(
                &quarantine,
                &|name| credentials.delete(name).is_ok(),
            ));
        }
        if desktop {
            burrata_service::media_server::suppress_automatic_login(&store)?;
        }
        warnings.extend(burrata_service::media_server::reset_profile_credentials(
            &data_dir,
            &quarantine,
            media_secrets.as_ref(),
        ));
        burrata_engine::factory_reset::finish(&data_dir, warnings)?;
    }
    let subsonic = burrata_service::media_server::Service::new(
        store.clone(),
        &data_dir,
        media_secrets.clone(),
    );
    let jellyfin = burrata_service::media_server::Service::new_for(
        store.clone(),
        &data_dir,
        burrata_service::media_server::Protocol::Jellyfin,
        media_secrets,
    );
    burrata_service::media_server::register_with(&acquisition, &subsonic, &jellyfin);
    // Spotify and YouTube sign-ins: the shared keeper (no Node worker), verified over HTTP.
    let session_keeper = {
        let http: Arc<dyn burrata_provider_session::http::Http> = match &config.provider_http {
            Some(http) => http.clone(),
            None => Arc::new(burrata_service::session_http::ReqwestHttp::new()?),
        };
        let verifier =
            Arc::new(burrata_provider_session::verifier::HttpVerifier::with_system_clock(http));
        let operations = verifier.clone();
        let storage_kind =
            config
                .credential_storage_label
                .unwrap_or(if config.credentials.is_some() {
                    "host-store"
                } else {
                    "encrypted-file"
                });
        // On the app's library, the app's own sign-ins: its keyring entries and state file.
        use provider_session_stores::{
            AppSignInEntries, ConnectorBackedCredentials, JsonSessionState,
        };
        let (sign_ins, state, storage_kind) = if app_keyring {
            (
                ConnectorBackedCredentials::of_app(Arc::new(AppSignInEntries)),
                JsonSessionState::of_app(&data_dir),
                "os-keyring",
            )
        } else {
            (
                ConnectorBackedCredentials::new(credentials.clone(), storage_kind),
                JsonSessionState::in_dir(&data_dir),
                storage_kind,
            )
        };
        let keeper = Arc::new(burrata_provider_session::keeper::SessionKeeper::new(
            Arc::new(sign_ins),
            Arc::new(state),
            config.login_surface.clone(),
            verifier,
        ));
        (keeper, storage_kind, operations)
    };
    let provider_session_host: Arc<dyn burrata_service::ProviderSessionHost> = Arc::new(
        burrata_service::keeper_host::KeeperProviderSession::new(
            session_keeper.0.clone(),
            session_keeper.1,
            config.login_surface.is_some(),
        )
        .with_operations(session_keeper.2.clone(), data_dir.clone()),
    );
    let device_sync = burrata_service::device_sync::DeviceSyncService::new(
        store.clone(),
        Arc::new(sync_peers::StoredPeerDirectory::new(
            &data_dir,
            credentials.clone(),
        )),
        Arc::new(sync_peers::CredentialSecrets(credentials.clone())),
        Arc::new(
            burrata_service::device_sync::connections::BuiltinConnections {
                store: store.clone(),
                manager: connections.clone(),
                sign_ins: Some(Arc::new(
                    burrata_service::device_sync::session_sign_ins::SessionSignIns {
                        servers: burrata_service::media_server::MediaServerSignIns {
                            subsonic: subsonic.clone(),
                            jellyfin: jellyfin.clone(),
                        },
                        keeper: session_keeper.0.clone(),
                    },
                )),
            },
        ),
        config.sync_name.clone().unwrap_or_else(|| {
            std::env::var("HOSTNAME").unwrap_or_else(|_| {
                if desktop {
                    "Burrata desktop".into()
                } else {
                    "Burrata server".into()
                }
            })
        }),
        config.sync_hub.unwrap_or(!config.share_toggle && !desktop),
    );
    let _ = store.register_sync_domain(Arc::new(burrata_engine::playback_history::HistorySync(
        history.clone(),
    )));
    device_sync.set_event_sink(events.clone());
    let server_library: Option<Arc<dyn burrata_service::ServerLibraryHost>> =
        config.server_library.clone().or_else(|| {
            Some(Arc::new(burrata_service::media_server::MediaServers {
                store: store.clone(),
                subsonic: subsonic.clone(),
                jellyfin: jellyfin.clone(),
            }))
        });
    let slice_host = Arc::new(stream::SliceHost::default());
    // Only a player started for a window can ask one.
    let window = config.window_access.then(|| {
        Arc::new(window_host::DaemonWindow::new(
            store.clone(),
            playback.clone(),
            data_dir.clone(),
        ))
    });
    if let Some(window) = &window {
        let _ = window_for_backups.set(window.clone());
        if let Some(manager) = app_backups {
            backups::follow_window(window, manager, events.clone());
        }
    }
    let signed_in: Arc<dyn burrata_providers::provider_transport::ProviderTransport> =
        Arc::new(burrata_service::keeper_transport::KeeperTransport::new(
            session_keeper.0.clone(),
            session_keeper.2.clone(),
        ));
    let transport: Arc<dyn burrata_providers::provider_transport::ProviderTransport> = match &window
    {
        // The browser companion is in the window's process.
        Some(window) => Arc::new(companion_transport::CompanionTransport::new(
            signed_in,
            window.clone(),
        )),
        None => signed_in,
    };
    // The person's check is done in the window, which lends what it earned.
    if let (Some(window), Some(relay)) = (&window, &config.monochrome_relay) {
        let auth = Arc::new(window_monochrome::WindowAuth::new(window.clone()));
        if let Ok(service) = burrata_providers::monochrome_playback::MonochromePlaybackService::new(
            "https://monochrome.st",
            auth,
            relay.clone(),
        ) {
            acquisition.set_app_service(Some(Arc::new(service)));
        }
    }
    let remote_playlists = Some(Arc::new(
        burrata_providers::remote_playlists::RemotePlaylistService::new(store.clone(), transport),
    ));
    // Search asks the same service: without it Spotify was offered as a source and every search refused.
    if let Some(remote) = &remote_playlists {
        discovery.set_remote_service(remote.clone());
        // Matching evidence for Spotify songs. A guest's request does not reach it (see
        // `AcquisitionManager::without_host_accounts`).
        acquisition.set_remote_playlist_service(remote.clone());
    }
    // The sort-order projection is built from the library in batches. The app has its own worker; the
    // daemon runs this one (once shortly after start, then whenever a listing finds a sort pending).
    let sort_backfill = burrata_service::StoreSortBackfill::new(store.clone(), events.clone());
    {
        let backfill = Arc::downgrade(&sort_backfill);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(20)).await;
            if let Some(backfill) = backfill.upgrade() {
                burrata_service::LibraryBackfillHost::request_sort_availability(backfill.as_ref());
            }
        });
    }
    let local_files = Arc::new(local_files_host::DaemonLocalFiles::new(subsonic.clone()));
    // A daemon that stands in for the desktop app does its background library work: the
    // playlist folder watcher and the playlist enrichment. A server or a phone does not.
    let as_desktop = (config.window_access || desktop) && config.own_device_label.is_none();
    let ctx = ServiceCtx {
        caller: Default::default(),
        store,
        acquisition,
        artists,
        connections,
        analysis,
        history,
        events,
        mutations: Arc::new(tokio::sync::Mutex::new(())),
        // Remote playlists run over the shared keeper (no browser companion). Browser import and
        // artist links are app-side hosts. The UI bridge, release downloads and mixxx export
        // are offered only with a window. Queued-playback receipts are not implemented (see
        // `playback.rs`).
        remote_playlists,
        provider_reads: Some(Arc::new(Default::default())),
        provider_session: Some(provider_session_host),
        autotag: Some(autotag),
        browser: None,
        playlist_enrichment: as_desktop.then(|| {
            Arc::new(burrata_service::playlist_enrichment::ServiceHost)
                as Arc<dyn burrata_service::PlaylistEnrichmentHost>
        }),
        collection_imports: Some(Arc::new(burrata_service::collection_imports::ServiceHost)),
        artist_links: None,
        playlist_edit: Some(Arc::new(burrata_service::PlaylistEdit)),
        playlist_export: config.window_access.then(|| {
            Arc::new(burrata_service::MixxxExport) as Arc<dyn burrata_service::PlaylistExportHost>
        }),
        release_downloads: window
            .clone()
            .map(|host| host as Arc<dyn burrata_service::ReleaseDownloadHost>),
        downloads,
        ui_bridge: window
            .clone()
            .map(|host| host as Arc<dyn burrata_service::UiBridge>),
        discovery: Some(discovery),
        youtube_support: Some(match config.youtube_support_host.clone() {
            Some(host) => host,
            None => Arc::new(burrata_service::youtube_host::ManagedYouTubeSupport::of(
                youtube_support.clone(),
            )),
        }),
        directory_browser: Some(directory_browser),
        analysis_jobs: Some(Arc::new(burrata_service::analysis_jobs::AnalysisJobs::new())),
        backups: Some(backup_service),
        playback: playback.clone(),
        playback_frontend,
        local_guard: None,
        server_library,
        library_backfill: Some(sort_backfill.clone()),
        source_slices: Some(match config.source_slice_host.clone() {
            Some(host) => host,
            None => slice_host.clone(),
        }),
        device_sync: Some(device_sync.clone()),
        local_files: Some(local_files.clone()),
        restored: Some(Arc::new(restored_host::DaemonRestored {
            data_dir: data_dir.clone(),
            autotag: autotagger.clone(),
        })),
        companion: None,
        window_bridge: window
            .clone()
            .map(|host| host as Arc<dyn burrata_service::handlers::WindowBridgeHost>),
    };
    // Remote management enabled on the server (daemon.json `remoteManage` or
    // --remote-manage) also turns the manage permission switch on; without it
    // every manage tool answers PERMISSION_DENIED whatever the token tier.
    // Not on the desktop library: its switches are the user's, set in the app.
    if config.remote_manage && !desktop {
        enable_manage_permission(&ctx.store)?;
    }
    let service = DaemonService::new(ctx, bus.clone(), &data_dir);
    if desktop {
        burrata_remote::client::set_default_client_info(burrata_core::api_version::ClientInfo {
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            build_id: option_env!("BURRATA_BUILD_ID")
                .unwrap_or("unknown")
                .chars()
                .take(12)
                .collect(),
            contract_version: burrata_core::api_version::CONTRACT_VERSION,
        });
        let _ = service
            .server_links
            .set((data_dir.clone(), credentials.clone()));
        if let Some(window) = &window {
            window.link_servers(credentials.clone());
        }
    }
    {
        let host = Arc::downgrade(&service);
        service.ctx.acquisition.set_album_lookup(Arc::new(
            burrata_service::album_fallback::Lookup::new(move || {
                host.upgrade().map(|service| service.ctx.clone())
            }),
        ));
    }
    slice_host.bind(&service);
    let tokens = discovery::new_tokens();
    let devices = tokens::TokenStore::open(&data_dir)?;
    // Behind a window this is the desktop app's library, which admits no new device on behalf
    // of one it syncs with; its shared listener only tells sync what a device may do.
    if !config.window_access {
        device_sync.set_token_minter(Arc::new(sync_peers::OwnerMinter(devices.clone())));
    }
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
    service
        .party
        .bind_server(web.clone(), devices.clone(), &service.ctx)
        .await;
    if let Some(identity) = config.tailnet_identity.clone() {
        web.set_tailnet_identity(identity);
    }
    let remote_state = remote_http::RemoteState::new(
        service.clone(),
        devices.clone(),
        remote::RemotePolicy {
            remote_manage: config.remote_manage,
        },
        web.signer(),
    );
    let _ = service.device_tools.set(Arc::new(embedded::DeviceTools {
        devices: devices.clone(),
        web: web.clone(),
        remote_manage: config.remote_manage,
    }));
    let share_manager = config.share_toggle.then(|| {
        // Devices paired over the network never manage this host (only its loopback owner
        // does), whatever `remote_manage` says for the loopback listener.
        let network_state = remote_http::RemoteState::new(
            service.clone(),
            devices.clone(),
            remote::RemotePolicy {
                remote_manage: false,
            },
            web.signer(),
        );
        let manager = embedded::ShareManager::new(
            web.clone(),
            devices.clone(),
            network_state,
            bus.clone(),
            service.ctx.store.clone(),
            data_dir.clone(),
            false,
            config.tls_sans.clone(),
            service.party.clone(),
        );
        let _ = service.share.set(manager.clone());
        let _ = service.share_manager.set(manager.clone());
        manager
    });
    // A player behind a window shares as the desktop app does: same saved choice, same answers.
    let app_share = config.window_access.then(|| {
        let share = app_share::AppShare::new(
            data_dir.clone(),
            Box::new(PlayerLender {
                // Taken before the service knows the share, so neither holds the other.
                ctx: service.ctx.clone(),
                bus: bus.clone(),
                web_ui: config.web_assets.clone(),
            }),
        );
        let _ = service.app_share.set(share.clone());
        share
    });
    // The window's own value, apart from the tools': neither opens the other's routes.
    let window_credential = config
        .window_access
        .then(burrata_service::local_credential::LocalCredential::generate)
        .transpose()?;
    let loopback_tokens = Arc::new(tokens.clone());
    let quit = Arc::new(tokio::sync::Notify::new());
    let app = http::router(
        service.clone(),
        bus.clone(),
        tokens.clone(),
        devices.clone(),
        remote_state.clone(),
        config.window_access,
    )
    // Behind a window this listener offers what the desktop app offers programs on this
    // computer: no web interface, pairing, invitation or audio stream.
    .merge(if config.window_access {
        axum::Router::new()
    } else {
        web::router(
            web.clone(),
            remote_state.clone(),
            Some(loopback_tokens),
            false,
        )
    })
    .layer(axum::middleware::from_fn(version::negotiate))
    .merge(if config.quit_on_request {
        // Behind a window only the window may end the player.
        let may = window_credential
            .as_ref()
            .map_or_else(|| tokens.full.clone(), |value| value.expose().to_owned());
        quit::router(may, quit.clone())
    } else {
        axum::Router::new()
    })
    // The loopback audio relay the playback engine reads Subsonic and Jellyfin streams through
    // (lease tokens in the path; no other client is told the address).
    .merge(subsonic.router())
    .merge(jellyfin.router());

    let addr = listener.local_addr().map_err(|error| error.to_string())?;
    subsonic.set_base_url(format!("http://{addr}"));
    jellyfin.set_base_url(format!("http://{addr}"));
    let app = web::guard_host(app, addr, None);
    let (shutdown, mut stop) = watch::channel(false);
    let app = if let Some(credential) = window_credential.clone() {
        app.merge(window_access::router(
            service.clone(),
            bus.clone(),
            raw_playback,
            shutdown.subscribe(),
            credential,
            [tokens.full.clone(), tokens.read_only.clone()],
            window.clone(),
            addr,
        )?)
    } else {
        app
    };

    let mut network_addr = None;
    let mut advertised_sans = Vec::new();
    let mut tls_fingerprint = None;
    let mut network_server = None;
    let mut extra_servers_pending = Vec::new();
    let mut guest_server_pending = None;
    let mut guest_http_addr = None;
    let mut plain_http_addr = None;
    let mut plain_server = None;
    let mut chain_task = None;
    if networked {
        // Explicit addresses, including Tailscale-only configurations, must
        // not acquire a LAN alias just because a LAN interface is available.
        let mut sans = tls::default_sans(config.listen, &config.tls_sans);
        if config.listen.ip().is_unspecified() {
            if let Some(lan) = config
                .visibility
                .lan_ip
                .or_else(visibility::local_network_ip)
            {
                sans.push(lan.to_string());
                sans.sort();
                sans.dedup();
            }
        }
        let identity = Arc::new(tls::load_or_create(&data_dir, sans.clone())?);
        advertised_sans = sans;
        let network = network.ok_or("the network listener is missing")?;
        let bound = network.local_addr().map_err(|error| error.to_string())?;
        network_addr = Some(bound);
        tls_fingerprint = Some(identity.fingerprint.clone());
        web.set_fingerprint(identity.fingerprint.clone());
        web.set_identity(identity.clone());
        let remote_app = remote_http::router_with_shutdown(
            bus.clone(),
            remote_state.clone(),
            Some(stop.clone()),
        )
        .merge(web::router(web.clone(), remote_state.clone(), None, true))
        .layer(axum::middleware::from_fn(version::negotiate));
        let remote_app = web::guard_host(
            remote_app,
            bound,
            Some((web.clone(), advertised_sans.clone())),
        );
        if let Some(plain) = plain {
            plain_http_addr = Some(plain.local_addr().map_err(|error| error.to_string())?);
            let plain_app = remote_http::router_with_shutdown(
                bus.clone(),
                remote_state.clone(),
                Some(stop.clone()),
            )
            .merge(web::router(web.clone(), remote_state.clone(), None, false))
            .layer(axum::middleware::from_fn(version::negotiate))
            .layer(axum::middleware::from_fn(web::loopback_only));
            let plain_app =
                web::guard_host(plain_app, plain_http_addr.expect("bound listener"), None);
            let mut plain_stop = stop.clone();
            let plain_grace = stop.clone();
            plain_server = Some(async move {
                let serve = axum::serve(
                    plain,
                    plain_app.into_make_service_with_connect_info::<SocketAddr>(),
                )
                .with_graceful_shutdown(async move {
                    let _ = plain_stop.wait_for(|stopped| *stopped).await;
                });
                let mut serve = std::pin::pin!(std::future::IntoFuture::into_future(serve));
                let mut grace_stop = plain_grace.clone();
                tokio::select! {
                    _ = serve.as_mut() => {}
                    _ = async {
                        let _ = grace_stop.wait_for(|stopped| *stopped).await;
                        tokio::time::sleep(SHUTDOWN_GRACE).await;
                    } => {}
                }
            });
        }
        let token = secrets::dns_token(&data_dir);
        let dns = match (&config.chain.dns_provider, token) {
            (Some(name), Some(token)) => Some(dns::provider(
                name,
                token,
                config.chain.dns_zone_id.clone(),
                config.chain.dns_api_url.clone(),
            )?),
            _ => None,
        };
        let env = Arc::new(chain::Env {
            data_dir: data_dir.clone(),
            tailscale: Arc::new(tailscale::TailscaleCli),
            acme: Arc::new(acme::InstantAcme),
            dns,
            sans: chain::lan_sans(config.listen, &advertised_sans, None),
            propagation: Duration::from_secs(15),
        });
        web.set_setup(chain::pending_status(&config.chain));
        let publisher = web.clone();
        chain_task = Some(chain::run(
            env,
            config.chain.clone(),
            identity.clone(),
            bound.port(),
            plain_http_addr,
            Arc::new(move |status| publisher.set_setup(status)),
        ));
        let acceptor = identity.acceptor();
        for listener in extra_listeners {
            extra_servers_pending.push(tls::serve(
                listener,
                remote_app.clone(),
                acceptor.clone(),
                stop.clone(),
                SHUTDOWN_GRACE,
            ));
        }
        if let Some(wanted) = config.guest_http {
            // LAN guests never share the owner HTTPS listener or its cookies.
            match plain_http::bind_searching(wanted.ip(), wanted.port(), 50, Some(bound.port()))
                .await
            {
                Ok(listener) => {
                    let address = listener.local_addr().map_err(|error| error.to_string())?;
                    let remote = if config.allow_ordinary_lan_guests {
                        remote_state.clone().for_lan_guests()
                    } else {
                        remote_state.clone()
                    };
                    let api = remote_http::router_with_shutdown(
                        bus.clone(),
                        remote.clone(),
                        Some(stop.clone()),
                    );
                    let remote_for_window = remote.clone();
                    let app = if config.allow_ordinary_lan_guests {
                        let app = api.merge(web::lan_guest_router(web.clone(), remote.clone()));
                        plain_http::lan_guest_scope(app, remote)
                    } else {
                        let app = api.merge(web::party_router(web.clone(), remote.clone()));
                        plain_http::scope(app, remote)
                    };
                    let app = app.layer(axum::middleware::from_fn(version::negotiate));
                    let app = web::guard_host(app, address, None);
                    let url = format!("http://{address}");
                    if config.allow_ordinary_lan_guests {
                        web.set_ordinary_lan_url(Some(url.clone()));
                    }
                    web.set_plain_url(Some(url));
                    // Party guests may not download, so their own listener needs no window.
                    let window = if config.allow_ordinary_lan_guests {
                        save_window::open(&remote_for_window, address, Some(bound.port())).await
                    } else {
                        None
                    };
                    web.set_save_window_port(window.as_ref().map(|(.., port)| *port));
                    guest_server_pending = Some(plain_http::serve_with_window(
                        listener,
                        app,
                        window,
                        stop.clone(),
                        true,
                    ));
                    guest_http_addr = Some(address);
                }
                Err(error) => eprintln!("burrata: cannot open the guest page on {wanted}: {error}"),
            }
        }
        let stop = stop.clone();
        network_server = Some(tls::serve(
            network,
            remote_app,
            acceptor,
            stop,
            SHUTDOWN_GRACE,
        ));
    } else {
        let status = chain::ChainStatus {
            state: "loopback".into(),
            message: "The daemon listens on this machine only (plain HTTP on loopback is a secure context for browsers here). Set listen in daemon.json to serve the network over HTTPS.".into(),
            updated_at: chain::now_unix(),
            ..Default::default()
        };
        chain::write_status(&data_dir, &status);
        web.set_setup(status);
    }
    let mut urls = web::advertised_urls(addr, network_addr, &advertised_sans);
    for extra in &config.extra_listen {
        let url = format!(
            "https://{}:{}",
            extra.ip(),
            network_addr.map_or(extra.port(), |a| a.port())
        );
        if !urls.contains(&url) {
            urls.push(url);
        }
    }
    if let Some(plain) = plain_http_addr {
        urls.push(format!("http://{plain}"));
    }
    web.set_urls(urls);
    {
        let mut running = config.visibility.clone();
        running.https = network_addr
            .into_iter()
            .chain(
                config
                    .extra_listen
                    .iter()
                    .map(|a| SocketAddr::new(a.ip(), network_addr.map_or(a.port(), |n| n.port()))),
            )
            .collect();
        running.guest = guest_http_addr;
        running.ordinary_lan_guests = guest_http_addr.is_some() && config.allow_ordinary_lan_guests;
        running.port = network_addr.map_or(running.port, |a| a.port());
        let _ = service.visibility.set(running);
        let _ = service.restart_signal.set(restart.clone());
    }
    let identity = if desktop { "app" } else { "server" };

    // Restore only after every fallible startup step, under the host lease.
    let mut settings = service.ctx.store.settings()?;
    if let Some(default_dir) = &config.default_music_directory {
        // Also repair a value saved by an earlier build: the unresolved spelling of the same folder.
        let stored = settings.music_directory.trim();
        if stored.is_empty() || std::path::Path::new(stored) == default_dir.as_path() {
            std::fs::create_dir_all(default_dir)
                .map_err(|e| format!("cannot create {}: {e}", default_dir.display()))?;
            // The download code refuses a path that crosses a symlink (Android's /data/user/0 is one),
            // so keep the resolved location.
            let resolved = std::fs::canonicalize(default_dir)
                .map_err(|e| format!("cannot resolve {}: {e}", default_dir.display()))?;
            settings.music_directory = resolved.to_string_lossy().into_owned();
            service
                .ctx
                .store
                .save_settings(&settings)
                .map_err(|e| e.to_string())?;
        }
    }
    // Never on the desktop library, whose folders are the user's choice.
    if !desktop
        && config.default_music_directory.is_none()
        && settings.music_directory.trim().is_empty()
    {
        // A headless host has no folder picker: give it a working default under its data
        // directory instead of refusing every download, and say so.
        let default_dir = data_dir.join("music");
        std::fs::create_dir_all(&default_dir)
            .map_err(|e| format!("cannot create {}: {e}", default_dir.display()))?;
        let resolved = std::fs::canonicalize(&default_dir)
            .map_err(|e| format!("cannot resolve {}: {e}", default_dir.display()))?;
        settings.music_directory = resolved.to_string_lossy().into_owned();
        service
            .ctx
            .store
            .save_settings(&settings)
            .map_err(|e| e.to_string())?;
        eprintln!(
            "burrata-daemon: no music directory was set; downloads go to {} until you choose another (set it in Settings or with the update_settings tool)",
            resolved.display()
        );
    }
    // The last step that can fail is behind: a start that failed has left no loop running,
    // and nothing that lasts as long as the process holds the library.
    // Files of folders granted through the Android folder picker are opened through the host.
    if let Some(host) = burrata_service::saf_library::host() {
        burrata_core::local_source::set_opener(Arc::new(burrata_service::saf_library::SafOpener {
            store: service.ctx.store.clone(),
            host,
        }));
        // Which granted-folder files are gone is checked off the database lock, in the background.
        let check = service.ctx.store.clone();
        std::thread::spawn(move || {
            // The host can still be coming up right after launch (a folder opened too early reads as missing), so a
            // file reported missing is checked again a few times before it is left flagged.
            for wait in [0u64, 3, 10, 30] {
                std::thread::sleep(std::time::Duration::from_secs(wait));
                if burrata_service::saf_library::refresh_availability(&check) == 0 {
                    break;
                }
            }
        });
    }
    // Without a file that keeps the values private, programs here cannot connect; the player still runs.
    if let Err(error) = discovery::write(
        &data_dir,
        addr,
        &tokens,
        identity,
        window_credential.as_ref(),
    ) {
        eprintln!("burrata-daemon: {error}");
    }
    let sync_task = device_sync.spawn();
    // Before anything reads or changes the music files: the workers below, the folder index and
    // the first request. A problem here (a read-only folder, a file changed by hand) is reported
    // and leaves its journal for the next start; it does not keep the server down.
    {
        let (ctx, settings) = (service.ctx.clone(), settings.clone());
        let recovered = tokio::task::spawn_blocking(move || {
            let mut issues =
                burrata_service::startup_recovery::recover_interrupted_files(&ctx.store, &settings);
            match burrata_service::handlers::recover_interrupted_organize(&ctx) {
                Ok(errors) => issues.extend(
                    errors
                        .into_iter()
                        .map(|error| format!("Download organize recovery: {error}")),
                ),
                Err(error) => issues.push(format!("Download organize recovery: {error}")),
            }
            let held = ctx.store.list_retryable_jobs().and_then(|jobs| {
                burrata_providers::verification_staging::inventory_interrupted(
                    &ctx.store,
                    std::path::Path::new(&settings.music_directory),
                    &jobs,
                )
            });
            if let Err(error) = held {
                issues.push(format!("Unverified transfers need review: {error}"));
            }
            issues
        })
        .await;
        match recovered {
            Ok(issues) => {
                for issue in issues {
                    eprintln!("burrata-daemon: {issue}");
                    local_files.note(&issue);
                }
            }
            Err(error) => eprintln!("burrata-daemon: file recovery stopped: {error}"),
        }
    }
    // The library the window shows: one watcher of the playlist folders and one filler of
    // playlist songs for the whole program, after the recovery above. A plain server has neither.
    if as_desktop {
        local_files.start_workers(
            service.ctx.events.clone(),
            service.ctx.store.clone(),
            service.ctx.history.clone(),
            service.ctx.acquisition.clone(),
        );
    }
    // Music folders index themselves into the library and stay current (a watcher per registered root).
    burrata_service::folder_index::start_all(&service.ctx);
    autotagger.start_workers();
    service.ctx.downloads.restore(&service.ctx);
    if let Some(manager) = share_manager.clone() {
        // Back on after a restart when the owner left it on (needs the earlier acknowledgement).
        tokio::spawn(async move { manager.restore().await });
    }
    let app_share_task = app_share.clone().map(|share| {
        // Back on when it was left on, and moved along with the network after that.
        tokio::spawn(async move { share.resume().await })
    });
    // Accept no network commands while startup can still return an error.
    let network_server = network_server.map(tokio::spawn);
    let extra_servers: Vec<JoinHandle<()>> = extra_servers_pending
        .into_iter()
        .map(tokio::spawn)
        .collect();
    let guest_server = guest_server_pending.map(tokio::spawn);
    let plain_server = plain_server.map(tokio::spawn);
    let chain_task = chain_task.map(tokio::spawn);
    let mut serve_stop = stop.clone();
    let behind_window = window_credential.is_some();
    let server = tokio::spawn(async move {
        if behind_window {
            let app = local_http::protect(app, addr);
            return local_http::serve(listener, app, async move {
                let _ = serve_stop.wait_for(|stopped| *stopped).await;
            })
            .await;
        }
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
    // Once the server is accepting connections: finish the cleanup of earlier transfers and take
    // up the Soulseek downloads the last stop interrupted.
    let resume_task = {
        let (ctx, settings) = (service.ctx.clone(), settings.clone());
        tokio::spawn(async move {
            match ctx.acquisition.resume_soulseek_and_watches(settings).await {
                Ok(0) => {}
                Ok(_) => ctx.downloads.follow_resumed(&ctx),
                Err(error) => eprintln!("burrata-daemon: Soulseek job recovery failed: {error}"),
            }
        })
    };
    let announce = network_addr.and_then(|addr| web.announce_pairing(addr.port()));
    Ok(RunningDaemon {
        youtube_support,
        addr,
        network_addr,
        tls_fingerprint,
        data_dir,
        service,
        bus,
        tokens,
        devices,
        web,
        restart,
        shutdown,
        server,
        network_server,
        extra_servers,
        guest_http_addr,
        guest_server,
        plain_http_addr,
        plain_server,
        chain_task,
        sync_task,
        resume_task,
        share_manager,
        app_share,
        app_share_task,
        window,
        as_desktop,
        duties: Vec::new(),
        _announce: announce,
        quit,
        workers,
        _lock: lock,
    })
}

/// Where a window holds the media controls, the player holds them only after the last one left
/// with music meant to go on: never both, and not while a first window is still starting.
fn player_holds_controls(has_window: bool, one_left: bool, keep_playing: bool) -> bool {
    !has_window && one_left && keep_playing
}

#[test]
fn the_player_holds_the_media_controls_only_after_the_window_left_playing() {
    assert!(player_holds_controls(false, true, true));
    assert!(!player_holds_controls(true, false, true));
    assert!(!player_holds_controls(false, false, true));
    assert!(!player_holds_controls(false, true, false));
}

#[test]
fn daemon_defaults_to_loopback_without_guest_sharing() {
    let config = DaemonConfig::new(PathBuf::new());
    assert!(config.listen.ip().is_loopback());
    assert!(config.extra_listen.is_empty());
    assert!(config.guest_http.is_none());
    assert!(!config.allow_ordinary_lan_guests);
    assert!(!config.allow_network);
}

#[cfg(test)]
mod shutdown_tests {
    use super::*;

    #[tokio::test]
    async fn a_shutdown_past_its_deadline_keeps_the_profile() {
        let dir = tempfile::tempdir().unwrap();
        let lock = profile_lock::acquire(dir.path(), profile_lock::Owner::Server).unwrap();
        let held = lock.clone();
        let stuck = async move {
            let _held = held;
            std::future::pending::<()>().await
        };
        assert!(within(Duration::from_millis(20), lock, stuck)
            .await
            .is_none());
        assert!(profile_lock::acquire(dir.path(), profile_lock::Owner::App).is_err());
    }
}

/// When a caller that keeps an idle player awake was last served. For tests.
#[doc(hidden)]
pub fn last_activity() -> Option<std::time::Instant> {
    quit::last_activity()
}

#[cfg(test)]
mod departure_tests {
    use super::*;

    #[tokio::test]
    async fn sound_sent_elsewhere_is_not_work_that_keeps_a_windowless_player() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = DaemonConfig::new(dir.path().to_path_buf());
        config.use_memory_credentials();
        config.start_playback = false;
        let daemon = start(config).await.unwrap();
        let guest = guest_activity::counted(axum::body::Body::from("sound"));
        assert!(daemon.busy());
        assert!(!daemon.working(false));
        drop(guest);
        daemon.shutdown().await;
    }
}
