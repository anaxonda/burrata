//! Managed yt-dlp support and anonymous BgUtils token-provider lifecycle.
//!
//! All managed updater state lives below app data. The bundled executable and
//! arbitrary system executables are only ever read, never modified.
use futures_util::StreamExt;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256, Sha512};
use std::{
    fs::{self, File},
    io::Write,
    path::{Component, Path, PathBuf},
    process::Stdio,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    process::{Child, Command},
    sync::Mutex,
};

use burrata_core::{
    ytdlp_health,
    ytdlp_update_state::{
        AutoInstallContext, CachedCheck, CheckTrigger, UpdateState, STARTUP_DELAY_SECS,
    },
};

#[path = "youtube_provider_broker.rs"]
mod provider_broker;
pub use provider_broker::ProviderInvocation;

const STABLE_REPO: &str = "yt-dlp/yt-dlp";
const NIGHTLY_REPO: &str = "yt-dlp/yt-dlp-nightly-builds";
const RECOMMENDED_REPO_API: &str =
    "https://api.github.com/repos/anaxonda/burrata/releases?per_page=10";
const IDLE_TIMEOUT: Duration = Duration::from_secs(120);
const BGUTIL_VERSION: &str = "2.0.2";
const HELPER_HOST: &str = "127.0.0.1";
const HELPER_PORT: u16 = 4416;
/// Probes are 250 ms apart. The bundled Node server measured 3.5-4 s to its
/// first /ping on a loaded machine, so allow about 15 s before giving up.
const HELPER_PROBE_ATTEMPTS: usize = 60;
/// Hard wall-clock limit for readiness. Each probe can itself take 2 s, so the
/// attempt count alone is not a time bound.
const HELPER_READY_DEADLINE: Duration = Duration::from_secs(20);
const HELPER_STILL_STARTING: &str = "BgUtils helper is still starting. Try again in a few seconds.";
const MAX_UPSTREAM_ASSET_BYTES: usize = 120 * 1024 * 1024;
/// Upper bound for the unpacked one-dir tree (the official Linux build is ~95 MB).
const MAX_ONEDIR_UNPACKED_BYTES: u64 = 600 * 1024 * 1024;
/// Only Burrata's own scratch directories are ever touched, and only when old.
const STALE_HELPER_TEMP_PREFIX: &str = "burrata-yt-dlp-";
const STALE_HELPER_TEMP_AGE: Duration = Duration::from_secs(60 * 60);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SupportStatus {
    pub bundled_version: Option<String>,
    pub managed_version: Option<String>,
    pub active_version: Option<String>,
    pub active_source: String,
    /// From the cached stable check; `None` until a check has succeeded.
    pub update_available: Option<bool>,
    #[serde(default)]
    pub latest_version: Option<String>,
    #[serde(default)]
    pub last_checked_at_ms: Option<i64>,
    #[serde(default)]
    pub last_check_message: Option<String>,
    /// Keep yt-dlp updated automatically (default on).
    #[serde(default)]
    pub auto_update: bool,
    #[serde(default)]
    pub auto_update_message: Option<String>,
    /// Repeated extraction failures suggest the installed yt-dlp is outdated.
    #[serde(default)]
    pub suspect_outdated: bool,
    pub recommended_update: String,
    pub advanced_update: String,
    pub provider: ProviderStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProviderStatus {
    pub version: String,
    pub available: bool,
    pub helper_running: bool,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheck {
    pub channel: String,
    pub version: Option<String>,
    pub published_at: Option<String>,
    pub available: bool,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "stage",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum UpdateProgress {
    Checking,
    Downloading {
        received_bytes: u64,
        total_bytes: Option<u64>,
    },
    Verifying,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum DiagnosisCategory {
    Ready,
    InvalidUrl,
    MissingRuntime,
    MissingEjs,
    TokenProvider,
    LoginRequired,
    Http403,
    ExpiredStream,
    VideoUnavailable,
    Network,
    Unsupported,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SupportDiagnosis {
    pub ok: bool,
    pub category: DiagnosisCategory,
    pub yt_dlp_version: Option<String>,
    pub provider_available: bool,
    pub audio_accessible: bool,
    pub message: String,
}

/// The versions a rollback switches between (`@bundled` is the packaged one).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RollbackPlan {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VersionPointer {
    version: String,
    executable: String,
    previous: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecommendedManifest {
    version: String,
    targets: std::collections::HashMap<String, RecommendedTarget>,
}
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecommendedTarget {
    asset: String,
    sha256: String,
    sha512: String,
}

#[derive(Debug, Clone)]
struct ReleaseAsset {
    name: String,
    url: String,
}

/// What a verified download contains. The one-dir form keeps the PyInstaller
/// runtime unpacked beside the launcher, so each run no longer re-extracts a
/// ~95 MB tree into helper-tmp (about 0.6 s instead of 1.2+ s warm, and no
/// 95 MB of disk writes per invocation).
enum Payload<'a> {
    SingleFile(&'a [u8]),
    OnedirZip {
        bytes: &'a [u8],
        /// Launcher name inside the archive, e.g. `yt-dlp_linux`.
        launcher: &'a str,
    },
}

impl Payload<'_> {
    fn is_onedir(&self) -> bool {
        matches!(self, Payload::OnedirZip { .. })
    }

    fn launcher_bytes(&self) -> Result<Vec<u8>, String> {
        match self {
            Payload::SingleFile(bytes) => Ok(bytes.to_vec()),
            Payload::OnedirZip { bytes, launcher } => read_zip_launcher(bytes, launcher),
        }
    }

    fn write_to(&self, dir: &Path) -> Result<(), String> {
        match self {
            Payload::SingleFile(bytes) => {
                let staged_exe = dir.join(executable_filename());
                let mut f = File::create(&staged_exe)
                    .map_err(|e| format!("Could not create staged executable: {e}"))?;
                f.write_all(bytes)
                    .map_err(|e| format!("Could not write staged executable: {e}"))?;
                f.sync_all()
                    .map_err(|e| format!("Could not flush staged executable: {e}"))?;
                set_executable(&staged_exe)
            }
            Payload::OnedirZip { bytes, launcher } => extract_onedir_zip(bytes, launcher, dir),
        }
    }
}

#[derive(Clone)]
pub struct YouTubeSupportManager {
    data_dir: PathBuf,
    bundled_executable: PathBuf,
    node_executable: Option<PathBuf>,
    helper_script: Option<PathBuf>,
    plugin_dir: Option<PathBuf>,
    helper: Arc<Mutex<Option<Child>>>,
    uses: Arc<std::sync::Mutex<provider_broker::Uses>>,
    exiting: Arc<AtomicBool>,
    helper_port: Arc<AtomicU64>,
    helper_generation: Arc<AtomicU64>,
    last_used: Arc<AtomicU64>,
    update_lock: Arc<Mutex<()>>,
    provider_verified: Arc<AtomicBool>,
    update_state: Arc<std::sync::Mutex<UpdateState>>,
}

/// What the background updater needs from the app.
pub struct UpdateEnvironment {
    /// The configured yt-dlp is the copy Burrata manages.
    pub uses_managed: Box<dyn Fn() -> bool + Send + Sync>,
    pub active_downloads: Box<dyn Fn() -> bool + Send + Sync>,
    pub playback_starting: Box<dyn Fn() -> bool + Send + Sync>,
    /// Called after every state change (check, install, setting).
    pub changed: Box<dyn Fn(&SupportStatus) + Send + Sync>,
}

impl YouTubeSupportManager {
    /// `bundled_executable`, Node, server script and plugin directory are
    /// read-only resources supplied by packaging. Node/provider can be absent.
    pub fn new(
        data_dir: impl Into<PathBuf>,
        bundled_executable: impl Into<PathBuf>,
        node_executable: Option<PathBuf>,
        helper_script: Option<PathBuf>,
        plugin_dir: Option<PathBuf>,
    ) -> Self {
        let data_dir: PathBuf = data_dir.into();
        let update_state = UpdateState::load(&data_dir.join("youtube-support"));
        Self {
            data_dir,
            bundled_executable: bundled_executable.into(),
            node_executable,
            helper_script,
            plugin_dir,
            helper: Arc::new(Mutex::new(None)),
            uses: Arc::new(std::sync::Mutex::new(provider_broker::Uses::default())),
            exiting: Arc::new(AtomicBool::new(false)),
            helper_port: Arc::new(AtomicU64::new(HELPER_PORT.into())),
            helper_generation: Arc::new(AtomicU64::new(0)),
            last_used: Arc::new(AtomicU64::new(now_secs())),
            update_lock: Arc::new(Mutex::new(())),
            provider_verified: Arc::new(AtomicBool::new(false)),
            update_state: Arc::new(std::sync::Mutex::new(update_state)),
        }
    }

    pub(crate) fn helper_temp_root(&self) -> PathBuf {
        self.data_dir.join("helper-tmp")
    }

    fn managed_executable(&self, pointer: &VersionPointer) -> Option<PathBuf> {
        if pointer.version == "@bundled" {
            return None;
        }
        let executable = self.safe_version_executable(pointer);
        executable.is_file().then_some(executable)
    }

    pub fn active_executable(&self) -> PathBuf {
        self.read_pointer("current.json")
            .and_then(|pointer| self.managed_executable(&pointer))
            .unwrap_or_else(|| self.bundled_executable.clone())
    }

    fn executable_command(
        &self,
        executable: &Path,
    ) -> Result<(Command, tempfile::TempDir), String> {
        let temp = crate::acquisition::owned_helper_temp_dir(Some(&self.helper_temp_root()))?;
        let mut command = Command::new(executable);
        command
            .env("TMPDIR", temp.path())
            .env("TMP", temp.path())
            .env("TEMP", temp.path());
        Ok((command, temp))
    }

    async fn version(&self, executable: &Path) -> Result<String, String> {
        if !executable.is_file() {
            return Err("executable missing".into());
        }
        let (mut command, _temp) = self.executable_command(executable)?;
        command
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let output = run_capped(command, Duration::from_secs(10), 4096).await?;
        let version = String::from_utf8_lossy(&output.stdout);
        let version = version.trim();
        if !output.status.success() || version.is_empty() {
            return Err("version probe failed".into());
        }
        Ok(version.to_owned())
    }

    pub async fn status(&self) -> SupportStatus {
        let pointer = self.read_pointer("current.json");
        let managed = pointer
            .as_ref()
            .and_then(|pointer| self.managed_executable(pointer));
        let bundled = self.version(&self.bundled_executable).await.ok();
        let active_version = match &managed {
            Some(active) => self.version(active).await.ok(),
            None => bundled.clone(),
        };
        let running = {
            let mut helper = self.helper.lock().await;
            let exited = match helper.as_mut() {
                Some(child) => child.try_wait().ok().flatten().is_some(),
                None => false,
            };
            if exited {
                *helper = None;
            }
            helper.is_some()
        };
        let provider_ok = self.provider_assets_ready();
        ytdlp_health::set_active_version(active_version.clone());
        let cached = self.update_state_snapshot();
        SupportStatus {
            bundled_version: bundled,
            managed_version: pointer
                .filter(|pointer| pointer.version != "@bundled")
                .map(|pointer| pointer.version),
            active_version: active_version.clone(),
            active_source: if managed.is_some() {
                "managed"
            } else {
                "bundled"
            }
            .into(),
            update_available: cached.update_available(active_version.as_deref()),
            latest_version: cached
                .last_check
                .as_ref()
                .filter(|check| check.ok)
                .and_then(|check| check.latest_version.clone()),
            last_checked_at_ms: cached.last_checked_ms(),
            last_check_message: cached.last_check.as_ref().map(|check| check.message.clone()),
            auto_update: cached.auto_update,
            auto_update_message: cached.last_auto_install_message.clone(),
            suspect_outdated: ytdlp_health::suspect_outdated(),
            recommended_update:
                "Check the recommended update feed from Burrata's configured trusted GitHub release.".into(),
            advanced_update: "Check GitHub for the official yt-dlp nightly build.".into(),
            provider: ProviderStatus {
                version: BGUTIL_VERSION.into(),
                available: provider_ok && self.provider_verified.load(Ordering::Relaxed),
                helper_running: running,
                message: if provider_ok && self.provider_verified.load(Ordering::Relaxed) {
                    "Anonymous BgUtils provider passed a live compatibility probe. Tokens are generated locally without an account or cookies.".into()
                } else if provider_ok {
                    "Anonymous BgUtils assets are packaged, but live token-provider compatibility has not been verified yet.".into()
                } else {
                    "Anonymous BgUtils provider is unavailable. Package the matching provider 2.0.2 plugin, server build, and bundled Node runtime.".into()
                },
            },
        }
    }

    /// Recommended updates remain explicitly unavailable until Burrata
    /// publishes its configured trusted manifest feed. No third-party manifest is
    /// accepted as a normal update source.
    pub async fn check_recommended_update(&self) -> UpdateCheck {
        match self.load_recommended().await {
            Ok(Some((release_version, published))) => {
                let current = self.version(&self.active_executable()).await.ok();
                let available = recommended_update_available(current.as_deref(), &release_version);
                let message = if available {
                    "Recommended yt-dlp update came from the configured Burrata GitHub release and includes both SHA2 checksums.".into()
                } else {
                    format!(
                        "The installed yt-dlp {} is already the same as or newer than the recommended {release_version}; installing it would be a rollback, not an update.",
                        current.as_deref().unwrap_or("version")
                    )
                };
                UpdateCheck { channel: "recommended".into(),
                    available,
                    version: Some(release_version), published_at: published,
                    message }
            }
            Ok(None) => UpdateCheck {
                channel: "recommended".into(),
                version: None,
                published_at: None,
                available: false,
                message:
                    "The selected published Burrata release does not publish youtube-support.json yet."
                        .into(),
            },
            Err(message) => UpdateCheck {
                channel: "recommended".into(),
                version: None,
                published_at: None,
                available: false,
                message,
            },
        }
    }

    /// Checks the stable channel and caches the outcome (also failures, so the
    /// UI can show when it last tried) for `updateAvailable` and the scheduler.
    pub async fn check_stable_update(&self) -> Result<UpdateCheck, String> {
        let result = self.check_official_update(STABLE_REPO, "stable").await;
        let now = chrono::Utc::now().timestamp_millis();
        let cached = match &result {
            Ok(check) => CachedCheck {
                channel: "stable".into(),
                latest_version: check.version.clone(),
                published_at: check.published_at.clone(),
                ok: true,
                message: if check.available {
                    "A newer yt-dlp release is available.".into()
                } else {
                    "yt-dlp is up to date.".into()
                },
                checked_at_ms: now,
            },
            Err(error) => CachedCheck {
                channel: "stable".into(),
                latest_version: None,
                published_at: None,
                ok: false,
                message: format!("Could not check for updates: {error}"),
                checked_at_ms: now,
            },
        };
        self.mutate_update_state(|state| state.record_check(cached));
        result
    }

    fn update_state_snapshot(&self) -> UpdateState {
        self.update_state
            .lock()
            .map(|state| state.clone())
            .unwrap_or_default()
    }

    fn mutate_update_state(&self, change: impl FnOnce(&mut UpdateState)) {
        if let Ok(mut state) = self.update_state.lock() {
            change(&mut state);
            let _ = state.save(&self.managed_root());
        }
    }

    /// Startup (+30 s), every 24 h and on suspicion (at most hourly) the
    /// stable channel is checked; a newer release is installed automatically
    /// when the setting is on and the app is idle. Never installs nightly.
    pub fn spawn_update_scheduler(&self, env: UpdateEnvironment) {
        let manager = self.clone();
        let wake = Arc::new(tokio::sync::Notify::new());
        let listener_wake = wake.clone();
        ytdlp_health::set_suspect_listener(Arc::new(move || listener_wake.notify_one()));
        burrata_core::rt::spawn(async move {
            // Before the startup delay and before any yt-dlp child exists.
            let root = manager.helper_temp_root();
            let _ = tokio::task::spawn_blocking(move || {
                clean_stale_helper_temp(&root, STALE_HELPER_TEMP_AGE)
            })
            .await;
            tokio::time::sleep(Duration::from_secs(STARTUP_DELAY_SECS)).await;
            let _ = manager.status().await;
            manager.update_cycle(&env, CheckTrigger::Startup).await;
            // The tick also retries an install that was deferred while busy;
            // the network is only touched when a check is due.
            while !manager.exiting.load(Ordering::SeqCst) {
                let trigger = tokio::select! {
                    _ = wake.notified() => CheckTrigger::Suspicion,
                    _ = tokio::time::sleep(Duration::from_secs(10 * 60)) => CheckTrigger::Periodic,
                };
                manager.update_cycle(&env, trigger).await;
            }
        });
    }

    async fn update_cycle(&self, env: &UpdateEnvironment, trigger: CheckTrigger) {
        if self.exiting.load(Ordering::SeqCst) || !(env.uses_managed)() {
            return;
        }
        let now = chrono::Utc::now().timestamp_millis();
        if self.update_state_snapshot().check_due(trigger, now) {
            let _ = self.check_stable_update().await;
            (env.changed)(&self.status().await);
        } else if trigger == CheckTrigger::Startup {
            // Give the UI the cached state (badge, last check) without a request.
            (env.changed)(&self.status().await);
        }
        self.auto_install_if_allowed(env).await;
        if trigger == CheckTrigger::Startup {
            self.upgrade_layout_if_idle(env).await;
        }
    }

    /// One-time, best-effort move of an existing one-file managed copy to the
    /// official one-dir build of the same version (same checksums, probe and
    /// rollback as any update). Skipped while playback or downloads are busy.
    async fn upgrade_layout_if_idle(&self, env: &UpdateEnvironment) {
        let Some(version) = self
            .read_pointer("current.json")
            .map(|pointer| pointer.version)
            .filter(|version| self.active_is_legacy_one_file(version))
        else {
            return;
        };
        if (env.active_downloads)() || (env.playback_starting)() {
            return;
        }
        // Nightly versions carry a time component (2026.10.10.233141).
        let nightly = version.split('.').count() > 3;
        let _ = if nightly {
            self.update_advanced(|_| {}).await
        } else {
            self.update_stable(|_| {}).await
        };
        (env.changed)(&self.status().await);
    }

    async fn auto_install_if_allowed(&self, env: &UpdateEnvironment) {
        let context = AutoInstallContext {
            installed: ytdlp_health::active_version(),
            managed: true,
            active_downloads: (env.active_downloads)(),
            playback_starting: (env.playback_starting)(),
            channel: "stable".into(),
        };
        let now = chrono::Utc::now().timestamp_millis();
        if !self
            .update_state_snapshot()
            .auto_install_allowed(&context, now)
        {
            return;
        }
        self.mutate_update_state(|state| {
            state.last_auto_install_ms = Some(now);
            state.last_auto_install_message = Some("Updating yt-dlp automatically…".into());
        });
        (env.changed)(&self.status().await);
        // Same verified path as the manual update: checksums, compatibility
        // probe and rollback to the previous version on failure.
        let message = match self.update_stable(|_| {}).await {
            Ok(status) => format!(
                "Updated yt-dlp to {} automatically.",
                status
                    .active_version
                    .as_deref()
                    .unwrap_or("the latest release")
            ),
            Err(error) => {
                format!("Automatic yt-dlp update failed; the previous version was kept: {error}")
            }
        };
        self.mutate_update_state(|state| state.last_auto_install_message = Some(message));
        (env.changed)(&self.status().await);
    }

    pub fn set_auto_update(&self, enabled: bool) {
        self.mutate_update_state(|state| state.auto_update = enabled);
    }

    pub async fn check_advanced_update(&self) -> Result<UpdateCheck, String> {
        self.check_official_update(NIGHTLY_REPO, "official-nightly")
            .await
    }

    async fn check_official_update(
        &self,
        repo: &str,
        channel: &str,
    ) -> Result<UpdateCheck, String> {
        let release = fetch_official_release(&github_client()?, repo).await?;
        let release_version = official_release_version(&release)?;
        let assets = parse_assets(&release)?;
        select_official_payload(&assets, repo, release_version)?;
        for name in ["SHA2-256SUMS", "SHA2-512SUMS"] {
            official_release_asset(&assets, repo, release_version, name)?;
        }
        let current = self.version(&self.active_executable()).await.ok();
        Ok(UpdateCheck {
            channel: channel.into(),
            available: official_update_available(repo, current.as_deref(), release_version)?,
            version: Some(release_version.into()),
            published_at: release["published_at"].as_str().map(str::to_owned),
            message: "Official yt-dlp release metadata is available.".into(),
        })
    }

    pub async fn update_stable(
        &self,
        progress: impl Fn(UpdateProgress) + Sync,
    ) -> Result<SupportStatus, String> {
        self.update_official(STABLE_REPO, progress).await
    }

    pub async fn update_advanced(
        &self,
        progress: impl Fn(UpdateProgress) + Sync,
    ) -> Result<SupportStatus, String> {
        self.update_official(NIGHTLY_REPO, progress).await
    }

    /// Both official channels verify the platform binary against the upstream
    /// manifests before using the existing compatibility probe and activation.
    async fn update_official(
        &self,
        repo: &str,
        progress: impl Fn(UpdateProgress) + Sync,
    ) -> Result<SupportStatus, String> {
        let _update_guard = self.update_lock.lock().await;
        progress(UpdateProgress::Checking);
        let client = github_client()?;
        let release = fetch_official_release(&client, repo).await?;
        let release_version = official_release_version(&release)?;
        let current = self.version(&self.active_executable()).await.ok();
        let layout_upgrade = self.active_is_legacy_one_file(release_version);
        if !layout_upgrade && !official_update_available(repo, current.as_deref(), release_version)?
        {
            return Ok(self.status().await);
        }
        let assets = parse_assets(&release)?;
        let (binary_name, binary_url, onedir) =
            select_official_payload(&assets, repo, release_version)?;
        self.install_official_payload(
            &client,
            repo,
            release_version,
            &assets,
            binary_name,
            binary_url,
            onedir,
            &progress,
        )
        .await
    }

    /// True when the active managed copy is exactly `version` but still the
    /// slow one-file build and this platform has an official one-dir build.
    fn active_is_legacy_one_file(&self, version: &str) -> bool {
        onedir_asset_name().is_some()
            && self.read_pointer("current.json").is_some_and(|pointer| {
                pointer.version == version
                    && self
                        .managed_executable(&pointer)
                        .and_then(|exe| exe.parent().map(|dir| !dir.join("_internal").is_dir()))
                        .unwrap_or(false)
            })
    }

    #[allow(clippy::too_many_arguments)]
    async fn install_official_payload(
        &self,
        client: &Client,
        repo: &str,
        release_version: &str,
        assets: &[ReleaseAsset],
        binary_name: &str,
        binary_url: &str,
        onedir: bool,
        progress: &(impl Fn(UpdateProgress) + Sync),
    ) -> Result<SupportStatus, String> {
        let [binary, sums256, sums512] = [
            binary_url,
            official_release_asset(assets, repo, release_version, "SHA2-256SUMS")?,
            official_release_asset(assets, repo, release_version, "SHA2-512SUMS")?,
        ];
        let (bytes, manifest256, manifest512) = tokio::try_join!(
            fetch_bytes_with_progress(client, binary, |received_bytes, total_bytes| {
                progress(UpdateProgress::Downloading {
                    received_bytes,
                    total_bytes,
                });
            }),
            fetch_bytes(client, sums256),
            fetch_bytes(client, sums512),
        )?;
        progress(UpdateProgress::Verifying);
        verify_manifest_sha256(binary_name, &bytes, &manifest256)?;
        verify_manifest_sha512(binary_name, &bytes, &manifest512)?;
        let payload = payload_for(binary_name, onedir, &bytes);
        self.stage_activate(release_version, &payload).await
    }

    pub async fn update_recommended(&self) -> Result<SupportStatus, String> {
        let _update_guard = self.update_lock.lock().await;
        let (target, asset, version) = self.load_recommended_bundle().await?;
        let current = self.version(&self.active_executable()).await.ok();
        if !recommended_update_available(current.as_deref(), &version) {
            // Never silently downgrade a newer managed yt-dlp; rollback() is the explicit path.
            return Ok(self.status().await);
        }
        let bytes = fetch_bytes(&github_client()?, &asset.url).await?;
        verify_digest_hex("SHA256", &target.sha256, &bytes)?;
        verify_digest_hex("SHA512", &target.sha512, &bytes)?;
        let payload = payload_for(&target.asset, target.asset.ends_with(".zip"), &bytes);
        self.stage_activate(&version, &payload).await
    }

    async fn stage_activate(
        &self,
        version: &str,
        payload: &Payload<'_>,
    ) -> Result<SupportStatus, String> {
        let manager = self;
        let status = self
            .stage_payload_with_probe(version, payload, move |path| async move {
                manager.probe_candidate(&path).await
            })
            .await?;
        // A working newer extractor ends any outdated-extractor suspicion.
        ytdlp_health::set_active_version(status.active_version.clone());
        ytdlp_health::clear_suspicion();
        Ok(status)
    }

    async fn stage_activate_with_probe<F, Fut>(
        &self,
        expected_version: &str,
        bytes: &[u8],
        probe: F,
    ) -> Result<SupportStatus, String>
    where
        F: FnOnce(PathBuf) -> Fut,
        Fut: std::future::Future<Output = Result<(), String>>,
    {
        self.stage_payload_with_probe(expected_version, &Payload::SingleFile(bytes), probe)
            .await
    }

    async fn stage_payload_with_probe<F, Fut>(
        &self,
        expected_version: &str,
        payload: &Payload<'_>,
        probe: F,
    ) -> Result<SupportStatus, String>
    where
        F: FnOnce(PathBuf) -> Fut,
        Fut: std::future::Future<Output = Result<(), String>>,
    {
        validate_version(expected_version)?;
        let root = self.managed_root();
        fs::create_dir_all(root.join("versions"))
            .map_err(|e| format!("Could not create managed YouTube support directory: {e}"))?;
        let version_dir = root.join("versions").join(expected_version);
        // A one-file copy of this version is upgraded in place to the one-dir
        // layout; every other existing copy must match the verified download.
        let layout_upgrade =
            payload.is_onedir() && version_dir.is_dir() && !version_dir.join("_internal").is_dir();
        if version_dir.exists() && !layout_upgrade {
            let existing = version_dir.join(executable_filename());
            let existing_bytes = fs::read(&existing)
                .map_err(|e| format!("Could not read existing managed version: {e}"))?;
            if existing_bytes != payload.launcher_bytes()? {
                return Err("Existing managed version differs from the verified download; active version was kept.".into());
            }
            let actual = self.version(&existing).await.map_err(|e| {
                format!("Existing managed version probe failed; active version was kept: {e}")
            })?;
            if actual != expected_version {
                return Err(format!("Existing managed version reported {actual}, expected {expected_version}; active version was kept."));
            }
            probe(existing)
                .await
                .map_err(|e| format!("Compatibility probe failed; active version was kept: {e}"))?;
            let previous = self
                .read_pointer("current.json")
                .map(|p| p.version)
                .unwrap_or_else(|| "@bundled".into());
            if previous != expected_version {
                self.write_pointer_atomically(
                    "current.json",
                    &VersionPointer {
                        version: expected_version.to_owned(),
                        executable: executable_filename().to_owned(),
                        previous: Some(previous),
                    },
                )?;
            }
            return Ok(self.status().await);
        }
        let staging = root
            .join("versions")
            .join(format!(".staging-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&staging).map_err(|e| format!("Could not create staging directory: {e}"))?;
        let staged_exe = staging.join(executable_filename());
        if let Err(e) = payload.write_to(&staging) {
            let _ = fs::remove_dir_all(&staging);
            return Err(e);
        }
        let actual_version = match self.version(&staged_exe).await {
            Ok(actual) => actual,
            Err(error) => {
                let _ = fs::remove_dir_all(&staging);
                return Err(format!(
                    "Staged yt-dlp version probe failed; active version was kept: {error}"
                ));
            }
        };
        if actual_version != expected_version {
            let _ = fs::remove_dir_all(&staging);
            return Err(format!(
                "Staged yt-dlp reported version {actual_version}, expected {expected_version}; active version was kept."
            ));
        }
        if let Err(e) = probe(staged_exe.clone()).await {
            let _ = fs::remove_dir_all(&staging);
            return Err(format!(
                "Compatibility probe failed; active version was kept: {e}"
            ));
        }
        let replaced = if layout_upgrade {
            let aside = root
                .join("versions")
                .join(format!(".old-{}", uuid::Uuid::new_v4()));
            fs::rename(&version_dir, &aside).map_err(|e| {
                let _ = fs::remove_dir_all(&staging);
                format!("Could not replace the one-file copy; active version was kept: {e}")
            })?;
            Some(aside)
        } else {
            None
        };
        if let Err(e) = fs::rename(&staging, &version_dir) {
            let _ = fs::remove_dir_all(&staging);
            if let Some(aside) = &replaced {
                let _ = fs::rename(aside, &version_dir);
            }
            return Err(format!("Could not commit staged version: {e}"));
        }
        if let Some(aside) = replaced {
            let _ = fs::remove_dir_all(aside);
        }
        let previous = self
            .read_pointer("current.json")
            .map(|p| p.version)
            .unwrap_or_else(|| "@bundled".into());
        if layout_upgrade && previous == expected_version {
            // Same version, same executable path: the pointer (and its
            // rollback target) stays exactly as it was.
            return Ok(self.status().await);
        }
        let pointer = VersionPointer {
            version: expected_version.to_owned(),
            executable: executable_filename().to_owned(),
            previous: Some(previous),
        };
        if let Err(e) = self.write_pointer_atomically("current.json", &pointer) {
            let _ = fs::remove_dir_all(&version_dir);
            return Err(e);
        }
        Ok(self.status().await)
    }

    async fn load_recommended(&self) -> Result<Option<(String, Option<String>)>, String> {
        let release = self.fetch_recommended_release().await?;
        let published = release["published_at"].as_str().map(str::to_owned);
        match self
            .load_recommended_manifest_from_release(&release)
            .await?
        {
            Some((_, _, version)) => Ok(Some((version, published))),
            None => Ok(None),
        }
    }

    async fn load_recommended_bundle(
        &self,
    ) -> Result<(RecommendedTarget, ReleaseAsset, String), String> {
        let release = self.fetch_recommended_release().await?;
        self.load_recommended_manifest_from_release(&release)
            .await?
            .ok_or_else(|| {
                "The selected published Burrata release does not publish youtube-support.json yet."
                    .to_owned()
            })
    }

    async fn fetch_recommended_release(&self) -> Result<Value, String> {
        let releases: Value = github_client()?
            .get(RECOMMENDED_REPO_API)
            .send()
            .await
            .map_err(|e| format!("Could not check Burrata's recommended update feed: {e}"))?
            .error_for_status()
            .map_err(|e| format!("Could not check Burrata's recommended update feed: {e}"))?
            .json()
            .await
            .map_err(|e| format!("Burrata's recommended release metadata is invalid: {e}"))?;
        select_recommended_release(&releases)
            .cloned()
            .ok_or_else(|| {
                "No published Burrata release in the latest 10 releases contains youtube-support.json."
                    .to_owned()
            })
    }

    async fn load_recommended_manifest_from_release(
        &self,
        release: &Value,
    ) -> Result<Option<(RecommendedTarget, ReleaseAsset, String)>, String> {
        let assets = parse_assets(release)?;
        let Some(feed_asset) = assets.iter().find(|a| a.name == "youtube-support.json") else {
            return Ok(None);
        };
        let feed = fetch_bytes(&github_client()?, &feed_asset.url).await?;
        let manifest: RecommendedManifest = serde_json::from_slice(&feed)
            .map_err(|e| format!("Burrata youtube-support.json is invalid: {e}"))?;
        validate_version(&manifest.version)?;
        let target = manifest
            .targets
            .get(target_triple())
            .ok_or_else(|| format!("Recommended feed has no artifact for {}", target_triple()))?;
        validate_checksum(&target.sha256, 64, "SHA256")?;
        validate_checksum(&target.sha512, 128, "SHA512")?;
        let asset = assets
            .iter()
            .find(|a| a.name == target.asset)
            .cloned()
            .ok_or("Recommended feed names an asset absent from this release")?;
        let asset_url =
            url::Url::parse(&asset.url).map_err(|_| "Recommended feed asset URL is invalid")?;
        if asset_url.scheme() != "https"
            || asset_url.host_str() != Some("github.com")
            || !asset_url
                .path()
                .starts_with("/anaxonda/burrata/releases/download/")
        {
            return Err(
                "Recommended feed asset is outside the configured Burrata GitHub release source"
                    .into(),
            );
        }
        Ok(Some((
            RecommendedTarget {
                asset: target.asset.clone(),
                sha256: target.sha256.clone(),
                sha512: target.sha512.clone(),
            },
            asset,
            manifest.version,
        )))
    }

    /// What [`rollback`](Self::rollback) would switch from and to, after the
    /// same checks (no change is made).
    pub fn rollback_plan(&self) -> Result<RollbackPlan, String> {
        let current = self
            .read_pointer("current.json")
            .ok_or("No managed YouTube version is active; bundled version is already protected")?;
        let previous = current
            .previous
            .clone()
            .ok_or("No previous managed YouTube version is available")?;
        if previous != "@bundled" {
            validate_version(&previous)?;
            let prior_path = self
                .managed_root()
                .join("versions")
                .join(&previous)
                .join(executable_filename());
            if !prior_path.is_file() {
                return Err(
                    "Previous managed version is missing; current version remains active".into(),
                );
            }
        }
        Ok(RollbackPlan {
            from: current.version,
            to: previous,
        })
    }

    pub async fn rollback(&self) -> Result<SupportStatus, String> {
        let _update_guard = self.update_lock.lock().await;
        let plan = self.rollback_plan()?;
        let next = VersionPointer {
            version: plan.to,
            executable: executable_filename().to_owned(),
            previous: Some(plan.from),
        };
        self.write_pointer_atomically("current.json", &next)?;
        Ok(self.status().await)
    }

    /// Ensure the bundled server is answering at the loopback URL. Caller must
    /// include `--extractor-args youtubepot-bgutilhttp:base_url=...` and the
    /// trusted plugin package search root for yt-dlp invocations.
    pub async fn ensure_provider(&self) -> Result<String, String> {
        self.ensure_provider_with_probe_gate(|_| std::future::ready(Ok(())))
            .await
    }

    /// Start the helper before the first YouTube request needs it, so the first
    /// cold extraction or mpv launch does not also pay for its startup. Errors
    /// are ignored: the on-demand path reports them when playback needs them.
    pub async fn warm_provider(&self) {
        if self.provider_assets_ready() {
            let _ = self.ensure_provider().await;
        }
    }

    async fn ensure_provider_with_probe_gate<F, Fut>(
        &self,
        before_probe: F,
    ) -> Result<String, String>
    where
        F: Fn(bool) -> Fut,
        Fut: std::future::Future<Output = Result<(), String>>,
    {
        self.ensure_provider_with_limits(before_probe, HELPER_READY_DEADLINE)
            .await
    }

    async fn ensure_provider_with_limits<F, Fut>(
        &self,
        before_probe: F,
        ready_deadline: Duration,
    ) -> Result<String, String>
    where
        F: Fn(bool) -> Fut,
        Fut: std::future::Future<Output = Result<(), String>>,
    {
        let deadline = tokio::time::Instant::now() + ready_deadline;
        let result = tokio::time::timeout_at(deadline, self.probe_provider(before_probe)).await;
        // A synchronous setup step can overrun without yielding to the timer.
        if tokio::time::Instant::now() >= deadline {
            return Err(HELPER_STILL_STARTING.into());
        }
        result.unwrap_or_else(|_| Err(HELPER_STILL_STARTING.into()))
    }

    async fn probe_provider<F, Fut>(&self, before_probe: F) -> Result<String, String>
    where
        F: Fn(bool) -> Fut,
        Fut: std::future::Future<Output = Result<(), String>>,
    {
        self.ensure_helper_admission()?;
        if !self.provider_assets_ready() {
            return Err("BgUtils provider is unavailable. Install/package the matching 2.0.2 plugin, server build and bundled Node runtime.".into());
        }
        let _ = self.stop_helper_if_idle().await;
        let mut helper = self.start_or_reuse_helper().await?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(2))
            .build()
            .map_err(|e| e.to_string())?;
        let mut retried = false;
        for attempt in 1..=HELPER_PROBE_ATTEMPTS {
            let (port, generation) = helper;
            let url = format!("http://{HELPER_HOST}:{port}");
            before_probe(retried).await?;
            let ready = match client.get(format!("{url}/ping")).send().await {
                Ok(response) if response.status().is_success() => response
                    .json::<Value>()
                    .await
                    .is_ok_and(|body| body["version"].as_str() == Some(BGUTIL_VERSION)),
                _ => false,
            };
            let mut lock = self.helper.lock().await;
            self.ensure_helper_admission()?;
            let current_generation = self.helper_generation.load(Ordering::Relaxed);
            if generation != current_generation && lock.is_some() {
                retried = true;
                helper = (
                    self.helper_port.load(Ordering::Relaxed) as u16,
                    current_generation,
                );
                continue;
            }
            let Some(child) = lock.as_mut() else {
                return Err("BgUtils helper was unavailable before readiness".into());
            };
            if ready {
                return Ok(url);
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    *lock = None;
                    self.provider_verified.store(false, Ordering::Relaxed);
                    // The bundled server uses exit 1 when its only bind fails.
                    // A terminated child can be replaced without killing an
                    // in-use worker. Reuse the remaining probe attempts.
                    if status.code() != Some(1) || retried || attempt == HELPER_PROBE_ATTEMPTS {
                        return Err("BgUtils helper exited before readiness".into());
                    }
                    retried = true;
                    helper = self.spawn_helper(&mut lock).await?;
                }
                Ok(None) => {
                    drop(lock);
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                Err(_) => {
                    self.provider_verified.store(false, Ordering::Relaxed);
                    return Err("Could not inspect BgUtils helper readiness state".into());
                }
            }
        }
        // Invocation leases own cleanup. A failed readiness probe must not
        // terminate a worker still in use by another independent invocation.
        let lock = self.helper.lock().await;
        if lock.is_some() && self.helper_generation.load(Ordering::Relaxed) == helper.1 {
            self.provider_verified.store(false, Ordering::Relaxed);
        }
        // The child is alive but has not answered yet: a slow start, not
        // evidence of a broken build.
        Err(HELPER_STILL_STARTING.into())
    }

    async fn start_or_reuse_helper(&self) -> Result<(u16, u64), String> {
        let mut lock = self.helper.lock().await;
        self.ensure_helper_admission()?;
        if let Some(child) = lock.as_mut() {
            if child
                .try_wait()
                .map_err(|e| format!("Could not check BgUtils helper: {e}"))?
                .is_some()
            {
                *lock = None;
            }
        }
        if lock.is_none() {
            return self.spawn_helper(&mut lock).await;
        }
        self.last_used.store(now_secs(), Ordering::Relaxed);
        Ok((
            self.helper_port.load(Ordering::Relaxed) as u16,
            self.helper_generation.load(Ordering::Relaxed),
        ))
    }

    async fn spawn_helper(&self, helper: &mut Option<Child>) -> Result<(u16, u64), String> {
        let port = pick_port().await?;
        self.ensure_helper_admission()?;
        let node = self.node_executable.as_ref().expect("checked assets");
        let script = self.helper_script.as_ref().expect("checked assets");
        let mut command = Command::new(node);
        crate::tools::configure_no_console_tokio(&mut command);
        let child = command
            .arg(script)
            .args(["--port", &port.to_string(), "--host", HELPER_HOST])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| {
                format!("Could not start bundled BgUtils helper with bundled Node: {e}")
            })?;
        *helper = Some(child);
        self.helper_port.store(port.into(), Ordering::Relaxed);
        let generation = self.helper_generation.fetch_add(1, Ordering::Relaxed) + 1;
        self.last_used.store(now_secs(), Ordering::Relaxed);
        self.start_idle_monitor();
        Ok((port, generation))
    }

    /// Reduce readiness failures to stable, non-sensitive diagnostic labels.
    /// The underlying error text can include OS paths and is never copied to
    /// playback diagnostics.
    pub(crate) fn provider_readiness_failure_category(error: &str) -> &'static str {
        if error.starts_with("BgUtils helper exited before readiness") {
            "helper_exited"
        } else if error.starts_with("Could not inspect BgUtils helper readiness state") {
            "helper_status_check_failed"
        } else if error.starts_with("BgUtils helper was unavailable before readiness") {
            "helper_missing"
        } else if error.starts_with("Could not start bundled BgUtils helper") {
            "helper_spawn_failed"
        } else if error.starts_with("BgUtils helper started but its /ping probe did not succeed")
            || error.starts_with("BgUtils helper is still starting")
        {
            "ping_timeout"
        } else if error.starts_with("Could not reserve local BgUtils port") {
            "port_reservation_failed"
        } else if error.starts_with("Provider readiness cancelled or deadline exceeded") {
            "cancelled_or_deadline"
        } else if error.starts_with("BgUtils provider is unavailable")
            || error.starts_with("BgUtils provider bundle is incomplete")
        {
            "assets_unavailable"
        } else {
            "other"
        }
    }

    /// Args to append to each yt-dlp invocation that can use YouTube. This
    /// starts the local provider on demand and points yt-dlp at only the
    /// packaged, trusted plugin package search root. yt-dlp enumerates child
    /// directories of `--plugin-dirs`, so this must be the parent of the
    /// packaged `plugin/yt_dlp_plugins` tree.
    pub async fn provider_invocation(&self) -> Result<ProviderInvocation, String> {
        provider_broker::ordinary(self).await
    }
    pub(crate) async fn playback_provider_invocation(
        &self,
        deadline: tokio::time::Instant,
        cancel: tokio::sync::watch::Receiver<bool>,
        trace: Option<crate::trace_sink::TraceHandle>,
    ) -> Result<ProviderInvocation, String> {
        provider_broker::playback(self, deadline, cancel, trace).await
    }
    async fn provider_args(&self) -> Result<Vec<std::ffi::OsString>, String> {
        if !self.provider_assets_present() {
            return Ok(Vec::new());
        }
        if !self.provider_assets_ready() {
            return Err("BgUtils provider bundle is incomplete. Package its matching plugin 2.0.2, server build, and bundled Node runtime.".into());
        }
        let url = self.ensure_provider().await?;
        let plugin_root = self
            .plugin_search_root()
            .ok_or("Trusted BgUtils plugin directory is not packaged")?;
        Ok(vec![
            "--plugin-dirs".into(),
            plugin_root.as_os_str().to_owned(),
            "--js-runtimes".into(),
            format!(
                "node:{}",
                self.node_executable
                    .as_ref()
                    .ok_or("Bundled Node runtime is not packaged")?
                    .display()
            )
            .into(),
            "--extractor-args".into(),
            format!("youtubepot-bgutilhttp:base_url={url}").into(),
        ])
    }

    pub async fn stop_helper_if_idle(&self) -> Result<bool, String> {
        if self.uses.lock().unwrap_or_else(|e| e.into_inner()).count > 0 {
            return Ok(false);
        }

        if now_secs().saturating_sub(self.last_used.load(Ordering::Relaxed))
            < IDLE_TIMEOUT.as_secs()
        {
            return Ok(false);
        }
        let mut lock = self.helper.lock().await;
        let active = self.uses.lock().unwrap_or_else(|e| e.into_inner());
        if active.count > 0 {
            return Ok(false);
        }
        if let Some(child) = lock.as_mut() {
            crate::tools::kill_group(child);
            child
                .start_kill()
                .map_err(|e| format!("Could not stop idle BgUtils helper: {e}"))?;
            *lock = None;
            return Ok(true);
        }
        Ok(false)
    }

    pub async fn probe_candidate(&self, executable: &Path) -> Result<(), String> {
        if !self.provider_assets_ready() {
            return Err("Cannot verify candidate without the packaged Node, BgUtils server, and trusted plugin assets.".into());
        }
        let result = self
            .diagnose_executable(executable, "https://www.youtube.com/watch?v=jNQXAC9IVRw")
            .await;
        if candidate_probe_succeeded(&result) {
            Ok(())
        } else {
            Err(format!(
                "YouTube audio compatibility probe failed ({:?}): {}",
                result.category, result.message
            ))
        }
    }

    /// Run a real public YouTube extraction through the packaged plugin and
    /// local helper. Version checks alone do not mark provider support healthy.
    pub async fn capability_check(&self) -> Result<SupportStatus, String> {
        self.probe_candidate(&self.active_executable()).await?;
        Ok(self.status().await)
    }

    /// Diagnose a caller-selected YouTube URL (or use the known public test
    /// video when `None`). Metadata extraction is followed by a 1-byte ranged
    /// request to the selected audio stream. Never returns the URL or raw
    /// yt-dlp output because both may contain short-lived query tokens.
    pub async fn diagnose_url(&self, url: Option<&str>) -> SupportDiagnosis {
        let sample = "https://www.youtube.com/watch?v=jNQXAC9IVRw";
        let url = url.unwrap_or(sample);
        if !is_supported_youtube_url(url) {
            return diagnosis(
                false,
                DiagnosisCategory::InvalidUrl,
                None,
                self.provider_assets_ready(),
                false,
                "Enter an HTTPS YouTube video URL to run this support check.",
            );
        }
        self.diagnose_executable(&self.active_executable(), url)
            .await
    }

    async fn diagnose_executable(&self, executable: &Path, url: &str) -> SupportDiagnosis {
        let version = self.version(executable).await.ok();
        let provider = self.provider_invocation().await;
        let provider_available =
            !provider.as_ref().is_ok_and(|v| v.args.is_empty()) && self.provider_assets_ready();
        let mut invocation = match provider {
            Ok(invocation) => invocation,
            Err(_) => {
                return diagnosis(
                    false,
                    DiagnosisCategory::TokenProvider,
                    version,
                    false,
                    false,
                    "The bundled anonymous token provider could not start. Check the provider bundle and Node runtime.",
                );
            }
        };
        let (mut command, _temp) = match self.executable_command(executable) {
            Ok(command) => command,
            Err(_) => {
                return diagnosis(
                    false,
                    DiagnosisCategory::MissingRuntime,
                    version,
                    provider_available,
                    false,
                    "Could not create a private temporary directory for yt-dlp.",
                );
            }
        };
        command.args([
            "--ignore-config",
            "--no-cache-dir",
            "--no-playlist",
            "--no-warnings",
            "-f",
            "bestaudio",
            "-g",
        ]);
        command
            .args(&invocation.args)
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let output = match run_capped(command, Duration::from_secs(45), 64 * 1024).await {
            Err(e) if e.contains("timed out") => {
                return diagnosis(
                    false,
                    DiagnosisCategory::Network,
                    version,
                    provider_available,
                    false,
                    "YouTube extraction exceeded 45 seconds. Check your connection and retry.",
                );
            }
            Err(e) if e.contains("output limit") => {
                return diagnosis(
                    false,
                    DiagnosisCategory::Unsupported,
                    version,
                    provider_available,
                    false,
                    "yt-dlp returned an unexpectedly large response; no data was retained.",
                );
            }
            Err(_) => {
                return diagnosis(
                    false,
                    DiagnosisCategory::MissingRuntime,
                    version,
                    provider_available,
                    false,
                    "yt-dlp could not start. Check the bundled or configured yt-dlp executable.",
                );
            }
            Ok(output) => output,
        };
        if !output.status.success() {
            let category = classify_ytdlp_error(&String::from_utf8_lossy(&output.stderr));
            let message = diagnosis_message(&category);
            return diagnosis(false, category, version, provider_available, false, message);
        }
        invocation.complete();
        let stream = String::from_utf8_lossy(&output.stdout)
            .lines()
            .next()
            .unwrap_or_default()
            .trim()
            .to_owned();
        let stream_url = match url::Url::parse(&stream) {
            Ok(value)
                if value.scheme() == "https"
                    && value.host_str().is_some_and(|h| {
                        h == "googlevideo.com" || h.ends_with(".googlevideo.com")
                    }) =>
            {
                value
            }
            _ => {
                return diagnosis(
                    false,
                    DiagnosisCategory::Unsupported,
                    version,
                    provider_available,
                    false,
                    "yt-dlp did not return a recognized YouTube audio stream URL.",
                );
            }
        };
        let client = match Client::builder().timeout(Duration::from_secs(15)).build() {
            Ok(c) => c,
            Err(_) => {
                return diagnosis(
                    false,
                    DiagnosisCategory::Network,
                    version,
                    provider_available,
                    false,
                    "Could not initialize the audio stream check.",
                );
            }
        };
        let response = client
            .get(stream_url)
            .header(reqwest::header::RANGE, "bytes=0-0")
            .send()
            .await;
        match response {
            Ok(response)
                if response.status().is_success()
                    && (response.status() == reqwest::StatusCode::PARTIAL_CONTENT
                        || response
                            .headers()
                            .get(reqwest::header::CONTENT_TYPE)
                            .and_then(|v| v.to_str().ok())
                            .is_some_and(|v| {
                                v.starts_with("audio/")
                                    || v.starts_with("video/")
                                    || v == "application/octet-stream"
                            })) =>
            {
                if provider_available {
                    self.provider_verified.store(true, Ordering::Relaxed);
                }
                diagnosis(
                    true,
                    DiagnosisCategory::Ready,
                    version,
                    provider_available,
                    true,
                    "YouTube metadata extraction and a short audio stream access check both succeeded.",
                )
            }
            Ok(response) if response.status() == reqwest::StatusCode::FORBIDDEN => diagnosis(
                false,
                DiagnosisCategory::ExpiredStream,
                version,
                provider_available,
                false,
                "YouTube returned 403 for the selected audio stream. The stream URL may have expired; retry extraction.",
            ),
            Ok(response) => diagnosis(
                false,
                DiagnosisCategory::Network,
                version,
                provider_available,
                false,
                &format!(
                    "The selected audio stream did not accept a short access check (HTTP {}).",
                    response.status().as_u16()
                ),
            ),
            Err(_) => diagnosis(
                false,
                DiagnosisCategory::Network,
                version,
                provider_available,
                false,
                "The selected audio stream could not be reached. Check your connection and retry.",
            ),
        }
    }

    /// Call on application exit. Child kill-on-drop is also enabled as a
    /// fallback, while this method gives shutdown code a deterministic stop.
    pub async fn shutdown(&self) -> Result<(), String> {
        let mut guard = self.helper.lock().await;
        if let Some(mut child) = guard.take() {
            crate::tools::kill_group(&child);
            child
                .start_kill()
                .map_err(|e| format!("Could not stop BgUtils helper during shutdown: {e}"))?;
            tokio::time::timeout(Duration::from_secs(2), child.wait())
                .await
                .map_err(|_| {
                    "BgUtils helper shutdown exceeded its two-second reap deadline".to_owned()
                })?
                .map_err(|e| format!("Could not reap BgUtils helper during shutdown: {e}"))?;
        }
        Ok(())
    }

    /// Terminal application shutdown, unlike a recoverable provider-start reset.
    pub async fn shutdown_for_exit(&self) -> Result<(), String> {
        self.exiting.store(true, Ordering::Release);
        self.shutdown().await
    }
    fn ensure_helper_admission(&self) -> Result<(), String> {
        if self.exiting.load(Ordering::Acquire) {
            Err("YouTube support is shutting down".into())
        } else {
            Ok(())
        }
    }

    fn provider_assets_ready(&self) -> bool {
        self.node_executable.as_ref().is_some_and(|p| p.is_file())
            && self.helper_script.as_ref().is_some_and(|p| p.is_file())
            && self
                .plugin_dir
                .as_ref()
                .is_some_and(|p| p.is_dir() || p.is_file())
    }
    /// True when packaging started shipping BgUtils assets but omitted one or
    /// more required pieces. Playback may then use a system yt-dlp fallback.
    pub fn provider_assets_incomplete(&self) -> bool {
        self.provider_assets_present() && !self.provider_assets_ready()
    }
    fn plugin_search_root(&self) -> Option<&Path> {
        // `plugin_dir` intentionally remains the exact packaged directory
        // (`.../bgutil/plugin`) used by readiness/presence checks. yt-dlp's
        // candidate_plugin_paths() enumerates the *children* of each path
        // passed to --plugin-dirs, so give it `.../bgutil`; its child `plugin`
        // contains the required `yt_dlp_plugins` namespace folder.
        self.plugin_dir.as_deref()?.parent()
    }
    fn provider_assets_present(&self) -> bool {
        self.node_executable.as_ref().is_some_and(|p| p.exists())
            || self.helper_script.as_ref().is_some_and(|p| p.exists())
            || self.plugin_dir.as_ref().is_some_and(|p| p.exists())
    }
    fn managed_root(&self) -> PathBuf {
        self.data_dir.join("youtube-support")
    }
    fn pointer_path(&self, name: &str) -> PathBuf {
        self.managed_root().join(name)
    }
    fn read_pointer(&self, name: &str) -> Option<VersionPointer> {
        let data = fs::read(self.pointer_path(name)).ok()?;
        let pointer: VersionPointer = serde_json::from_slice(&data).ok()?;
        if pointer.version != "@bundled" {
            validate_version(&pointer.version).ok()?;
        }
        Some(pointer)
    }
    fn safe_version_executable(&self, pointer: &VersionPointer) -> PathBuf {
        if pointer.version == "@bundled" {
            return self.bundled_executable.clone();
        }
        let name = Path::new(&pointer.executable);
        if name.components().count() != 1
            || name
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
        {
            return PathBuf::new();
        }
        self.managed_root()
            .join("versions")
            .join(&pointer.version)
            .join(name)
    }
    fn write_pointer_atomically(&self, name: &str, pointer: &VersionPointer) -> Result<(), String> {
        let root = self.managed_root();
        fs::create_dir_all(&root)
            .map_err(|e| format!("Could not create pointer directory: {e}"))?;
        let temp = root.join(format!(".{name}.{}.tmp", uuid::Uuid::new_v4()));
        let mut f =
            File::create(&temp).map_err(|e| format!("Could not create pointer temp file: {e}"))?;
        serde_json::to_writer(&mut f, pointer)
            .map_err(|e| format!("Could not serialize version pointer: {e}"))?;
        f.sync_all()
            .map_err(|e| format!("Could not flush pointer: {e}"))?;
        replace_atomically(&temp, &self.pointer_path(name)).map_err(|e| {
            let _ = fs::remove_file(&temp);
            format!("Could not atomically switch YouTube version pointer: {e}")
        })
    }
    fn start_idle_monitor(&self) {
        let helper = self.helper.clone();
        let last_used = self.last_used.clone();
        let uses = self.uses.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(15)).await;
                if now_secs().saturating_sub(last_used.load(Ordering::Relaxed))
                    < IDLE_TIMEOUT.as_secs()
                {
                    continue;
                }
                let mut guard = helper.lock().await;
                let active = uses.lock().unwrap_or_else(|e| e.into_inner());
                if active.count > 0 {
                    continue;
                }
                if let Some(child) = guard.as_mut() {
                    crate::tools::kill_group(child);
                    let _ = child.start_kill();
                    *guard = None;
                }
                break;
            }
        });
    }
}

impl crate::managed_youtube::ProviderInvocationHandle for ProviderInvocation {
    fn args(&self) -> &[std::ffi::OsString] {
        &self.args
    }
    fn complete(&mut self) {
        ProviderInvocation::complete(self)
    }
}

#[async_trait::async_trait]
impl crate::managed_youtube::ManagedYoutube for YouTubeSupportManager {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn active_executable(&self) -> PathBuf {
        YouTubeSupportManager::active_executable(self)
    }
    fn helper_temp_root(&self) -> PathBuf {
        YouTubeSupportManager::helper_temp_root(self)
    }
    fn provider_assets_incomplete(&self) -> bool {
        YouTubeSupportManager::provider_assets_incomplete(self)
    }
    async fn provider_invocation(
        &self,
    ) -> Result<crate::managed_youtube::ProviderInvocation, String> {
        Ok(Box::new(
            YouTubeSupportManager::provider_invocation(self).await?,
        ))
    }
    async fn playback_provider_invocation(
        &self,
        deadline: tokio::time::Instant,
        cancel: tokio::sync::watch::Receiver<bool>,
        trace: Option<crate::trace_sink::TraceHandle>,
    ) -> Result<crate::managed_youtube::ProviderInvocation, String> {
        Ok(Box::new(
            YouTubeSupportManager::playback_provider_invocation(self, deadline, cancel, trace)
                .await?,
        ))
    }
}

/// Process-wide manager hook. The application initializes this once during
/// Tauri setup with resolved paths under `resources/tools/<target>/...` and
/// app data. Individual modules can then request the active executable and
/// async provider arguments without changing their public command contracts.
pub fn initialize_global(manager: YouTubeSupportManager) -> Result<(), String> {
    crate::managed_youtube::initialize_global(Arc::new(manager))
}
pub fn global() -> Option<&'static YouTubeSupportManager> {
    crate::managed_youtube::global()?
        .as_any()
        .downcast_ref::<YouTubeSupportManager>()
}
pub fn active_executable() -> PathBuf {
    crate::managed_youtube::active_executable()
}

pub fn verify_manifest_sha256(name: &str, bytes: &[u8], manifest: &[u8]) -> Result<(), String> {
    let expected = manifest_digest(name, manifest)?;
    let actual = format!("{:x}", Sha256::digest(bytes));
    if actual.eq_ignore_ascii_case(&expected) {
        Ok(())
    } else {
        Err(format!(
            "SHA256 mismatch for {name}; downloaded bytes were discarded"
        ))
    }
}
pub fn verify_manifest_sha512(name: &str, bytes: &[u8], manifest: &[u8]) -> Result<(), String> {
    let expected = manifest_digest(name, manifest)?;
    let actual = format!("{:x}", Sha512::digest(bytes));
    if actual.eq_ignore_ascii_case(&expected) {
        Ok(())
    } else {
        Err(format!(
            "SHA512 mismatch for {name}; downloaded bytes were discarded"
        ))
    }
}
fn manifest_digest(name: &str, manifest: &[u8]) -> Result<String, String> {
    let text = std::str::from_utf8(manifest).map_err(|_| "Checksum manifest is not UTF-8")?;
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let digest = fields.next().unwrap_or("").trim_start_matches('*');
        let file = fields.next().unwrap_or("").trim_start_matches('*');
        if file == name && digest.chars().all(|c| c.is_ascii_hexdigit()) {
            return Ok(digest.to_owned());
        }
    }
    Err(format!(
        "Official checksum manifest does not contain {name}"
    ))
}

fn validate_checksum(value: &str, length: usize, label: &str) -> Result<(), String> {
    if value.len() != length || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!(
            "Recommended feed contains an invalid {label} checksum"
        ));
    }
    Ok(())
}
fn verify_digest_hex(label: &str, expected: &str, bytes: &[u8]) -> Result<(), String> {
    let actual = if label == "SHA256" {
        format!("{:x}", Sha256::digest(bytes))
    } else if label == "SHA512" {
        format!("{:x}", Sha512::digest(bytes))
    } else {
        return Err("Unsupported checksum algorithm".into());
    };
    if actual.eq_ignore_ascii_case(expected) {
        Ok(())
    } else {
        Err(format!(
            "{label} mismatch for recommended yt-dlp; downloaded bytes were discarded"
        ))
    }
}
fn target_triple() -> &'static str {
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "x86_64-unknown-linux-gnu"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "aarch64-unknown-linux-gnu"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "aarch64-apple-darwin"
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        "x86_64-apple-darwin"
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        "x86_64-pc-windows-msvc"
    } else {
        "unsupported-target"
    }
}
fn is_supported_youtube_url(value: &str) -> bool {
    url::Url::parse(value).is_ok_and(|url| {
        url.scheme() == "https"
            && url.host_str().is_some_and(|h| {
                matches!(
                    h,
                    "youtube.com"
                        | "www.youtube.com"
                        | "music.youtube.com"
                        | "youtu.be"
                        | "m.youtube.com"
                )
            })
    })
}
fn classify_ytdlp_error(stderr: &str) -> DiagnosisCategory {
    let s = stderr.to_ascii_lowercase();
    if s.contains("video unavailable")
        || s.contains("this video is unavailable")
        || s.contains("video has been removed")
    {
        DiagnosisCategory::VideoUnavailable
    } else if s.contains("javascript runtime")
        || s.contains("js runtime")
        || s.contains("node not found")
        || s.contains("deno not found")
    {
        DiagnosisCategory::MissingRuntime
    } else if s.contains("ejs")
        || s.contains("javascript challenge")
        || s.contains("challenge solver")
    {
        DiagnosisCategory::MissingEjs
    } else if s.contains("token provider")
        || s.contains("bgutil")
        || s.contains("po token")
        || s.contains("pot provider")
    {
        DiagnosisCategory::TokenProvider
    } else if s.contains("sign in")
        || s.contains("login required")
        || s.contains("authentication required")
        || s.contains("confirm you're not a bot")
    {
        DiagnosisCategory::LoginRequired
    } else if s.contains("403") || s.contains("forbidden") {
        DiagnosisCategory::Http403
    } else if s.contains("expired") || s.contains("signature has expired") {
        DiagnosisCategory::ExpiredStream
    } else if s.contains("unsupported url") || s.contains("not a valid url") {
        DiagnosisCategory::Unsupported
    } else {
        DiagnosisCategory::Network
    }
}
fn diagnosis_message(category: &DiagnosisCategory) -> &'static str {
    match category {
        DiagnosisCategory::MissingRuntime => {
            "yt-dlp could not find a usable JavaScript runtime. Check the bundled Node runtime."
        }
        DiagnosisCategory::MissingEjs => {
            "The yt-dlp JavaScript challenge solver (EJS) is missing or could not run."
        }
        DiagnosisCategory::TokenProvider => {
            "The anonymous BgUtils token provider failed. Check its matching plugin, helper, and Node runtime."
        }
        DiagnosisCategory::LoginRequired => {
            "YouTube requires sign-in for this video or network. Burrata does not use account cookies."
        }
        DiagnosisCategory::Http403 => {
            "YouTube returned HTTP 403. Retry with the current yt-dlp nightly or run this check again later."
        }
        DiagnosisCategory::ExpiredStream => {
            "YouTube returned an expired stream. Re-extract the video to get a fresh audio URL."
        }
        DiagnosisCategory::VideoUnavailable => {
            "YouTube reports that this video is unavailable. Check that it is public and playable in your region."
        }
        DiagnosisCategory::Unsupported => "yt-dlp did not recognize this video URL.",
        _ => "YouTube extraction failed. Check your connection and try again.",
    }
}
fn diagnosis(
    ok: bool,
    category: DiagnosisCategory,
    version: Option<String>,
    provider_available: bool,
    audio_accessible: bool,
    message: &str,
) -> SupportDiagnosis {
    SupportDiagnosis {
        ok,
        category,
        yt_dlp_version: version,
        provider_available,
        audio_accessible,
        message: message.to_owned(),
    }
}
fn candidate_probe_succeeded(result: &SupportDiagnosis) -> bool {
    result.ok && result.audio_accessible
}

async fn run_capped(
    mut command: Command,
    timeout: Duration,
    byte_limit: usize,
) -> Result<std::process::Output, String> {
    tokio::time::timeout(timeout, async {
        // Another concurrent fork can briefly retain a close-on-exec writer for
        // a freshly staged file. Retry only the transient Unix ETXTBSY spawn
        // failure; the original overall process deadline still applies.
        let mut retries = 0;
        let mut guard = loop {
            match crate::tools::ToolChild::spawn(&mut command) {
                Ok(child) => break child,
                Err(error) => {
                    #[cfg(unix)]
                    let busy = error.raw_os_error() == Some(26);
                    #[cfg(not(unix))]
                    let busy = false;
                    if !busy || retries >= 3 {
                        return Err(format!("could not start process: {error}"));
                    }
                    retries += 1;
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
        };
        let child = guard.child();
        let stdout = child.stdout.take().ok_or("stdout pipe was not created")?;
        let stderr = child.stderr.take().ok_or("stderr pipe was not created")?;
        let out_task = tokio::spawn(read_bounded(stdout, byte_limit));
        let err_task = tokio::spawn(read_bounded(stderr, byte_limit));
        // Keep the leader unreaped while descendants can hold the pipes.
        let (stdout, stderr) = tokio::join!(out_task, err_task);
        let status = child.wait().await;
        let status = status.map_err(|e| format!("process wait failed: {e}"))?;
        let (stdout, out_exceeded) = stdout
            .map_err(|e| format!("stdout reader failed: {e}"))?
            .map_err(|e| format!("stdout read failed: {e}"))?;
        let (stderr, err_exceeded) = stderr
            .map_err(|e| format!("stderr reader failed: {e}"))?
            .map_err(|e| format!("stderr read failed: {e}"))?;
        if out_exceeded || err_exceeded {
            return Err("process output limit exceeded".to_owned());
        }
        Ok(std::process::Output {
            status,
            stdout,
            stderr,
        })
    })
    .await
    .map_err(|_| "process timed out".to_owned())?
}

async fn read_bounded<R>(mut reader: R, limit: usize) -> Result<(Vec<u8>, bool), std::io::Error>
where
    R: tokio::io::AsyncRead + Unpin,
{
    use tokio::io::AsyncReadExt;
    let mut output = Vec::with_capacity(limit.min(8192));
    let mut overflow = false;
    let mut buffer = [0u8; 8192];
    loop {
        let read = reader.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        let remaining = limit.saturating_sub(output.len());
        output.extend_from_slice(&buffer[..read.min(remaining)]);
        overflow |= read > remaining;
    }
    Ok((output, overflow))
}

fn github_client() -> Result<Client, String> {
    Client::builder()
        .timeout(Duration::from_secs(45))
        .user_agent("Burrata-YouTube-Support/1.0")
        .build()
        .map_err(|e| e.to_string())
}
async fn fetch_bytes(client: &Client, url: &str) -> Result<Vec<u8>, String> {
    fetch_bytes_with_progress(client, url, |_, _| {}).await
}

async fn fetch_bytes_with_progress(
    client: &Client,
    url: &str,
    progress: impl Fn(u64, Option<u64>),
) -> Result<Vec<u8>, String> {
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("Could not request upstream release asset: {e}"))?;
    let response = response
        .error_for_status()
        .map_err(|e| format!("Could not fetch upstream release asset: {e}"))?;
    let total = response.content_length().filter(|size| *size > 0);
    if total.is_some_and(|n| n > MAX_UPSTREAM_ASSET_BYTES as u64) {
        return Err("Upstream YouTube support asset exceeds the 120 MiB size limit".into());
    }
    let mut stream = response.bytes_stream();
    let mut output = Vec::new();
    progress(0, total);
    let mut last_report = std::time::Instant::now();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("Could not read upstream release asset: {e}"))?;
        if output.len().saturating_add(chunk.len()) > MAX_UPSTREAM_ASSET_BYTES {
            return Err("Upstream YouTube support asset exceeds the 120 MiB size limit".into());
        }
        output.extend_from_slice(&chunk);
        if last_report.elapsed() >= Duration::from_millis(100) {
            progress(output.len() as u64, total);
            last_report = std::time::Instant::now();
        }
    }
    progress(output.len() as u64, total);
    Ok(output)
}
async fn fetch_official_release(client: &Client, repo: &str) -> Result<Value, String> {
    let release: Value = client
        .get(format!(
            "https://api.github.com/repos/{repo}/releases/latest"
        ))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|error| format!("Could not check the official yt-dlp release: {error}"))?
        .json()
        .await
        .map_err(|error| format!("Invalid yt-dlp release metadata: {error}"))?;
    if release["draft"] != false || (repo == STABLE_REPO && release["prerelease"] != false) {
        return Err("The official yt-dlp channel returned an unpublished release".into());
    }
    Ok(release)
}

fn official_release_version(release: &Value) -> Result<&str, String> {
    let version = release["tag_name"]
        .as_str()
        .ok_or("yt-dlp release has no version")?;
    validate_version(version)?;
    Ok(version)
}

fn numeric_yt_dlp_version(version: &str) -> Option<Vec<u32>> {
    let fields = version
        .split('.')
        .map(str::parse)
        .collect::<Result<Vec<u32>, _>>()
        .ok()?;
    (3..=4).contains(&fields.len()).then_some(fields)
}

/// The recommended channel only offers strictly newer builds. When either side
/// is not a numeric yt-dlp version, any difference still counts as available so
/// an unknown or corrupt installed version can be repaired.
fn recommended_update_available(current: Option<&str>, recommended: &str) -> bool {
    match (
        current.and_then(numeric_yt_dlp_version),
        numeric_yt_dlp_version(recommended),
    ) {
        (Some(installed), Some(recommended)) => installed < recommended,
        _ => current != Some(recommended),
    }
}

fn official_update_available(
    repo: &str,
    current: Option<&str>,
    newest: &str,
) -> Result<bool, String> {
    if repo == STABLE_REPO {
        let newest = numeric_yt_dlp_version(newest)
            .ok_or("The stable yt-dlp release has an unexpected version")?;
        Ok(current
            .and_then(numeric_yt_dlp_version)
            .is_none_or(|installed| installed < newest))
    } else {
        Ok(current != Some(newest))
    }
}

fn official_release_asset<'a>(
    assets: &'a [ReleaseAsset],
    repo: &str,
    version: &str,
    name: &str,
) -> Result<&'a str, String> {
    let expected = format!("https://github.com/{repo}/releases/download/{version}/{name}");
    assets
        .iter()
        .find(|asset| asset.name == name && asset.url == expected)
        .map(|asset| asset.url.as_str())
        .ok_or_else(|| format!("Official yt-dlp release has no verified location for {name}"))
}

fn parse_assets(release: &Value) -> Result<Vec<ReleaseAsset>, String> {
    release["assets"]
        .as_array()
        .ok_or("Release has no assets")?
        .iter()
        .map(|a| {
            Ok(ReleaseAsset {
                name: a["name"]
                    .as_str()
                    .ok_or("Release asset has no name")?
                    .into(),
                url: a["browser_download_url"]
                    .as_str()
                    .ok_or("Release asset has no download URL")?
                    .into(),
            })
        })
        .collect()
}
fn select_recommended_release(releases: &Value) -> Option<&Value> {
    releases.as_array()?.iter().find(|release| {
        release["draft"].as_bool() == Some(false)
            && release["published_at"].as_str().is_some()
            && release["assets"].as_array().is_some_and(|assets| {
                assets
                    .iter()
                    .any(|asset| asset["name"] == "youtube-support.json")
            })
    })
}
#[cfg(test)]
fn validate_nightly_assets(release: &Value) -> Result<(), String> {
    let assets = parse_assets(release)?;
    let binary = platform_asset_name()?;
    let preferred = onedir_asset_name().filter(|name| assets.iter().any(|a| a.name == *name));
    for name in [preferred.unwrap_or(binary), "SHA2-256SUMS", "SHA2-512SUMS"] {
        if !assets.iter().any(|asset| asset.name == name) {
            return Err(format!(
                "Official nightly has no required {name} asset for this platform"
            ));
        }
    }
    Ok(())
}

/// The official one-dir archive for this platform, if one is published.
/// Only Linux is switched over: the macOS and Windows archives would also
/// need signing/quarantine and loader-path validation that cannot be proven
/// from here, so they keep the verified one-file build.
fn onedir_asset_name() -> Option<&'static str> {
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("yt-dlp_linux.zip")
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        Some("yt-dlp_linux_aarch64.zip")
    } else {
        None
    }
}

/// Prefer the one-dir archive; fall back to the one-file build when a release
/// lacks it. Returns (asset name, url, is_onedir).
fn select_official_payload<'a>(
    assets: &'a [ReleaseAsset],
    repo: &str,
    version: &str,
) -> Result<(&'static str, &'a str, bool), String> {
    if let Some(name) = onedir_asset_name() {
        if let Ok(url) = official_release_asset(assets, repo, version, name) {
            return Ok((name, url, true));
        }
    }
    let name = platform_asset_name()?;
    official_release_asset(assets, repo, version, name).map(|url| (name, url, false))
}

fn payload_for<'a>(asset_name: &'a str, onedir: bool, bytes: &'a [u8]) -> Payload<'a> {
    if onedir {
        Payload::OnedirZip {
            bytes,
            launcher: asset_name.strip_suffix(".zip").unwrap_or(asset_name),
        }
    } else {
        Payload::SingleFile(bytes)
    }
}

fn read_zip_launcher(bytes: &[u8], launcher: &str) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|e| format!("yt-dlp archive is not a valid zip: {e}"))?;
    let entry = archive
        .by_name(launcher)
        .map_err(|_| format!("yt-dlp archive has no {launcher} launcher"))?;
    let mut out = Vec::new();
    entry
        .take(MAX_UPSTREAM_ASSET_BYTES as u64)
        .read_to_end(&mut out)
        .map_err(|e| format!("Could not read the yt-dlp launcher from the archive: {e}"))?;
    Ok(out)
}

/// Unpacks `<launcher>` (renamed to the managed executable name) and the
/// `_internal/` runtime tree into `dest`. Entries are confined to `dest`,
/// symlinks and unknown top-level names are refused, and the unpacked size is
/// capped; the archive itself was checksum-verified before this runs.
fn extract_onedir_zip(bytes: &[u8], launcher: &str, dest: &Path) -> Result<(), String> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|e| format!("yt-dlp archive is not a valid zip: {e}"))?;
    let mut total: u64 = 0;
    let mut saw_launcher = false;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|e| format!("Could not read yt-dlp archive entry: {e}"))?;
        let relative = entry
            .enclosed_name()
            .ok_or_else(|| "yt-dlp archive contains an unsafe path".to_owned())?;
        let mut parts = relative.components();
        let target = match parts.next() {
            Some(Component::Normal(first)) if first == "_internal" => dest.join(&relative),
            Some(Component::Normal(first))
                if first == launcher && parts.next().is_none() && !entry.is_dir() =>
            {
                saw_launcher = true;
                dest.join(executable_filename())
            }
            _ => continue,
        };
        if entry.is_symlink() {
            return Err("yt-dlp archive contains a symlink; refusing to unpack".into());
        }
        if entry.is_dir() {
            fs::create_dir_all(&target)
                .map_err(|e| format!("Could not create yt-dlp runtime directory: {e}"))?;
            continue;
        }
        total = total.saturating_add(entry.size());
        if total > MAX_ONEDIR_UNPACKED_BYTES {
            return Err("yt-dlp archive unpacks larger than the allowed size".into());
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Could not create yt-dlp runtime directory: {e}"))?;
        }
        let mode = entry.unix_mode();
        let mut file = File::create(&target)
            .map_err(|e| format!("Could not create yt-dlp runtime file: {e}"))?;
        let expected = entry.size();
        let written = std::io::copy(
            &mut std::io::Read::take(&mut entry, expected + 1),
            &mut file,
        )
        .map_err(|e| format!("Could not unpack yt-dlp runtime file: {e}"))?;
        if written != expected {
            return Err("yt-dlp archive entry size mismatch".into());
        }
        file.sync_all()
            .map_err(|e| format!("Could not flush yt-dlp runtime file: {e}"))?;
        drop(file);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let executable = mode.is_some_and(|m| m & 0o111 != 0);
            fs::set_permissions(
                &target,
                fs::Permissions::from_mode(if executable { 0o755 } else { 0o644 }),
            )
            .map_err(|e| format!("Could not set yt-dlp runtime permissions: {e}"))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
    }
    if !saw_launcher {
        return Err(format!("yt-dlp archive has no {launcher} launcher"));
    }
    set_executable(&dest.join(executable_filename()))
}

/// Remove Burrata's own `burrata-yt-dlp-*` scratch directories that are older
/// than `max_age`. Run once at startup, before any yt-dlp child exists, so a
/// live extraction can never be removed. Returns how many were removed.
pub(crate) fn clean_stale_helper_temp(root: &Path, max_age: Duration) -> usize {
    let Ok(meta) = fs::symlink_metadata(root) else {
        return 0;
    };
    if !meta.file_type().is_dir() {
        return 0;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with(STALE_HELPER_TEMP_PREFIX) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if !meta.file_type().is_dir() {
            continue;
        }
        let old_enough = meta
            .modified()
            .ok()
            .and_then(|modified| SystemTime::now().duration_since(modified).ok())
            .is_some_and(|age| age >= max_age);
        if old_enough && fs::remove_dir_all(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

fn platform_asset_name() -> Result<&'static str, String> {
    if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        Ok("yt-dlp.exe")
    } else if cfg!(target_os = "macos") {
        Ok("yt-dlp_macos")
    } else if cfg!(target_os = "linux") && cfg!(target_arch = "x86_64") {
        Ok("yt-dlp_linux")
    } else if cfg!(target_os = "linux") && cfg!(target_arch = "aarch64") {
        Ok("yt-dlp_linux_aarch64")
    } else {
        Err("Official yt-dlp updates are unavailable for this operating system/architecture; the bundled baseline remains active".into())
    }
}
fn executable_filename() -> &'static str {
    if cfg!(target_os = "windows") {
        "yt-dlp.exe"
    } else {
        "yt-dlp"
    }
}
fn set_executable(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("Could not mark staged yt-dlp executable: {e}"))?;
    }
    Ok(())
}
fn replace_atomically(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
        const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
        #[link(name = "Kernel32")]
        extern "system" {
            fn MoveFileExW(existing: *const u16, replacement: *const u16, flags: u32) -> i32;
        }
        let source: Vec<u16> = from.as_os_str().encode_wide().chain(Some(0)).collect();
        let destination: Vec<u16> = to.as_os_str().encode_wide().chain(Some(0)).collect();
        // SAFETY: both strings are NUL-terminated UTF-16 buffers valid for this call.
        let ok = unsafe {
            MoveFileExW(
                source.as_ptr(),
                destination.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        fs::rename(from, to)
    }
}
fn validate_version(version: &str) -> Result<(), String> {
    if version.is_empty()
        || version == "."
        || version == ".."
        || version.len() > 80
        || !version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_')
    {
        return Err("Unsafe release version string".into());
    }
    Ok(())
}
async fn pick_port() -> Result<u16, String> {
    let listener = tokio::net::TcpListener::bind((HELPER_HOST, 0))
        .await
        .map_err(|e| format!("Could not reserve local BgUtils port: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    drop(listener);
    Ok(port)
}
fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    /// Same helper the app uses to hand SIGTERM to its exit path (the app
    /// keeps its own copy next to the Tauri wiring).
    #[cfg(unix)]
    async fn handoff_once(
        termination: impl std::future::Future<Output = bool>,
        mut stop: tokio::sync::watch::Receiver<bool>,
        request_exit: impl FnOnce(),
    ) -> bool {
        let cancelled = async {
            loop {
                if *stop.borrow() {
                    break;
                }
                if stop.changed().await.is_err() {
                    break;
                }
            }
        };
        tokio::select! {
            biased;
            _ = cancelled => false,
            received = termination => {
                if received { request_exit(); }
                received
            }
        }
    }

    use super::*;
    #[tokio::test]
    async fn helper_reset_remains_recoverable_but_exit_closes_admission() {
        let dir = tempfile::tempdir().unwrap();
        let manager =
            YouTubeSupportManager::new(dir.path(), dir.path().join("unused"), None, None, None);
        manager.shutdown().await.unwrap();
        assert!(
            manager.ensure_helper_admission().is_ok(),
            "transient startup reset must allow retries"
        );
        manager.shutdown_for_exit().await.unwrap();
        assert!(manager
            .ensure_provider()
            .await
            .unwrap_err()
            .contains("shutting down"));
        tokio::time::timeout(Duration::from_millis(100), manager.shutdown_for_exit())
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn exit_blocks_provider_already_waiting_for_helper_lock() {
        let dir = tempfile::tempdir().unwrap();
        let node = dir.path().join("non-executable-stub");
        fs::write(&node, b"must never launch").unwrap();
        let script = dir.path().join("server.js");
        fs::write(&script, b"must never launch").unwrap();
        let plugin = dir.path().join("plugin");
        fs::create_dir(&plugin).unwrap();
        let manager = YouTubeSupportManager::new(
            dir.path(),
            dir.path().join("unused"),
            Some(node),
            Some(script),
            Some(plugin),
        );
        let held = manager.helper.lock().await;
        let provider = manager.ensure_provider();
        tokio::pin!(provider);
        assert!(matches!(
            futures_util::poll!(provider.as_mut()),
            std::task::Poll::Pending
        ));
        let exit = manager.shutdown_for_exit();
        tokio::pin!(exit);
        assert!(matches!(
            futures_util::poll!(exit.as_mut()),
            std::task::Poll::Pending
        ));
        assert!(manager.exiting.load(Ordering::Acquire));
        drop(held);
        let (provider, exit) = tokio::time::timeout(Duration::from_millis(200), async {
            tokio::join!(provider, exit)
        })
        .await
        .unwrap();
        assert!(provider.unwrap_err().contains("shutting down"));
        exit.unwrap();
        assert!(manager.helper.lock().await.is_none());
    }

    // Runs with real signals ONLY as the explicitly selected disposable subprocess.
    #[cfg(unix)]
    #[tokio::test]
    async fn sigterm_handoff_fixture() {
        if std::env::var("BURRATA_SHUTDOWN_SIGNAL_FIXTURE").as_deref()
            != Ok("owned-disposable-test")
            || !std::env::args().any(|arg| arg == "youtube_support::tests::sigterm_handoff_fixture")
        {
            return;
        }
        let mut termination =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let manager =
            YouTubeSupportManager::new(dir.path(), dir.path().join("unused"), None, None, None);
        let child = Command::new("/bin/sleep")
            .arg("2")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let child_pid = child.id().unwrap();
        *manager.helper.lock().await = Some(child);
        let (_cancel, stop) = tokio::sync::watch::channel(false);
        let (exit_requested, request) = tokio::sync::oneshot::channel();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let called = calls.clone();
        let listener = tokio::spawn(handoff_once(
            async move { termination.recv().await.is_some() },
            stop,
            move || {
                called.fetch_add(1, Ordering::SeqCst);
                let _ = exit_requested.send(());
            },
        ));
        // Only this disposable subprocess receives these signals; duplicate TERM
        // must not bypass the normal cleanup callback or request a second exit.
        unsafe {
            assert_eq!(libc::raise(libc::SIGTERM), 0);
        }
        tokio::time::timeout(Duration::from_secs(2), request)
            .await
            .unwrap()
            .unwrap();
        // Deliver the duplicate after handoff, when the listener has consumed
        // the first signal, while cleanup still has to reap the owned helper.
        unsafe {
            assert_eq!(libc::raise(libc::SIGTERM), 0);
        }
        manager.shutdown_for_exit().await.unwrap();
        assert!(listener.await.unwrap());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(manager.helper.lock().await.is_none());
        assert_eq!(
            unsafe { libc::kill(child_pid as libc::pid_t, 0) },
            -1,
            "helper must be reaped before fixture exit"
        );
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
        assert!(manager
            .ensure_provider()
            .await
            .unwrap_err()
            .contains("shutting down"));
    }

    #[cfg(unix)]
    #[test]
    fn graceful_sigterm_runs_cleanup_and_reaps_helper_in_disposable_process() {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "youtube_support::tests::sigterm_handoff_fixture",
                "--nocapture",
            ])
            .env("BURRATA_SHUTDOWN_SIGNAL_FIXTURE", "owned-disposable-test")
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(8);
        loop {
            if child.try_wait().unwrap().is_some() {
                break;
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("disposable SIGTERM handoff exceeded its deadline");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "signal cleanup fixture failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[tokio::test]
    async fn update_download_reports_bytes_with_and_without_a_known_length() {
        use std::sync::Mutex;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        for total in [Some(4), None] {
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                .await
                .unwrap();
            let url = format!("http://{}/asset", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = [0; 1024];
                assert!(socket.read(&mut request).await.unwrap() > 0);
                let header = if total.is_some() {
                    "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\n"
                } else {
                    "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n"
                };
                socket.write_all(header.as_bytes()).await.unwrap();
                socket.write_all(b"test").await.unwrap();
                socket.shutdown().await.unwrap();
            });
            let client = Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(3))
                .build()
                .unwrap();
            let reports = Mutex::new(Vec::new());
            let result = fetch_bytes_with_progress(&client, &url, |bytes, size| {
                reports.lock().unwrap().push((bytes, size));
            })
            .await
            .unwrap();
            server.await.unwrap();
            assert_eq!(result, b"test");
            let reports = reports.into_inner().unwrap();
            assert_eq!(reports.first(), Some(&(0, total)));
            assert_eq!(reports.last(), Some(&(4, total)));
        }
    }

    #[test]
    fn verifies_upstream_checksum_manifest_entries() {
        let bytes = b"managed yt-dlp";
        let sha256 = format!("{}  yt-dlp_linux\n", format!("{:x}", Sha256::digest(bytes)));
        let sha512 = format!("{} *yt-dlp_linux\n", format!("{:x}", Sha512::digest(bytes)));
        assert!(verify_manifest_sha256("yt-dlp_linux", bytes, sha256.as_bytes()).is_ok());
        assert!(verify_manifest_sha512("yt-dlp_linux", bytes, sha512.as_bytes()).is_ok());
        assert!(verify_manifest_sha256("yt-dlp_linux", b"tampered", sha256.as_bytes()).is_err());
        assert!(
            verify_digest_hex("SHA256", &format!("{:x}", Sha256::digest(bytes)), bytes).is_ok()
        );
        assert!(
            verify_digest_hex("SHA512", &format!("{:x}", Sha512::digest(bytes)), bytes).is_ok()
        );
    }

    #[test]
    fn rejects_path_traversal_in_release_pointer() {
        assert!(validate_version("../system").is_err());
        let pointer = VersionPointer {
            version: "nightly.1".into(),
            executable: "../../usr/bin/yt-dlp".into(),
            previous: None,
        };
        let manager = YouTubeSupportManager::new("/tmp/data", "/usr/bin/yt-dlp", None, None, None);
        assert!(manager
            .safe_version_executable(&pointer)
            .as_os_str()
            .is_empty());
    }

    #[test]
    fn plugin_search_root_discovers_packaged_bgutil_namespace() {
        let tmp = tempfile::tempdir().unwrap();
        let bgutil = tmp.path().join("resources/youtube-support/bgutil");
        let plugin_package = bgutil.join("plugin");
        let namespace = plugin_package.join("yt_dlp_plugins");
        let extractor = namespace.join("extractor");
        fs::create_dir_all(&extractor).unwrap();
        fs::write(extractor.join("bgutil.py"), "# fixture plugin").unwrap();

        let manager = YouTubeSupportManager::new(
            tmp.path().join("data"),
            tmp.path().join("resources/yt-dlp"),
            None,
            None,
            Some(plugin_package.clone()),
        );
        let search_root = manager.plugin_search_root().unwrap();
        assert_eq!(search_root, bgutil);

        // yt-dlp's candidate_plugin_paths implementation enumerates immediate
        // children of --plugin-dirs, then looks for yt_dlp_plugins beneath
        // each candidate package directory.
        let discovered = fs::read_dir(search_root)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path().join("yt_dlp_plugins/extractor/bgutil.py"))
            .any(|path| path.is_file());
        assert!(discovered);
    }

    #[tokio::test]
    #[ignore = "uses the official GitHub release and public YouTube audio"]
    async fn live_stable_update_uses_packaged_tools_and_isolated_app_data() {
        let resources = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src-tauri/resources");
        let tools = resources.join("tools").join(target_triple());
        let bgutil = resources.join("youtube-support/bgutil");
        let data = tempfile::tempdir().unwrap();
        let manager = YouTubeSupportManager::new(
            data.path(),
            tools.join(executable_filename()),
            Some(tools.join(if cfg!(windows) { "node.exe" } else { "node" })),
            Some(bgutil.join("server/build/main.js")),
            Some(bgutil.join("plugin")),
        );
        let original = manager.status().await;
        let result = manager.update_stable(|_| {}).await;
        manager.shutdown().await.unwrap();
        match result {
            Ok(updated) => {
                assert_eq!(
                    updated.active_source, "managed",
                    "no newer stable build to test"
                );
                assert_ne!(updated.active_version, original.active_version);
                let repeated = manager.update_stable(|_| {}).await.unwrap();
                assert_eq!(repeated.active_version, updated.active_version);
                let restored = manager.rollback().await.unwrap();
                assert_eq!(restored.active_version, original.active_version);
                assert_eq!(restored.active_source, "bundled");
            }
            Err(error) => {
                assert_eq!(
                    manager.status().await.active_version,
                    original.active_version
                );
                panic!("Stable yt-dlp update could not be qualified: {error}");
            }
        }
    }

    #[test]
    fn recommended_update_is_only_available_for_a_strictly_newer_version() {
        assert!(!recommended_update_available(
            Some("2026.11.23"),
            "2026.10.10.233141"
        ));
        assert!(!recommended_update_available(
            Some("2026.10.10.233141"),
            "2026.10.10.233141"
        ));
        assert!(recommended_update_available(
            Some("2026.10.10.233141"),
            "2026.11.23"
        ));
        assert!(recommended_update_available(None, "2026.11.23"));
    }

    #[test]
    fn stable_release_does_not_replace_a_newer_nightly() {
        let stable = numeric_yt_dlp_version("2026.10.26").unwrap();
        assert!(numeric_yt_dlp_version("2026.10.10.233141").unwrap() < stable);
        assert!(numeric_yt_dlp_version("2026.11.20.232656").unwrap() > stable);
        assert_eq!(numeric_yt_dlp_version("2026.10.26"), Some(stable));
        assert!(numeric_yt_dlp_version("unknown").is_none());
    }

    #[test]
    fn official_release_assets_require_exact_channel_version_and_filename() {
        let asset = ReleaseAsset {
            name: "SHA2-256SUMS".into(),
            url: "https://github.com/yt-dlp/yt-dlp/releases/download/2026.10.26/SHA2-256SUMS"
                .into(),
        };
        let assets = [asset];
        assert!(official_release_asset(&assets, STABLE_REPO, "2026.10.26", "SHA2-256SUMS").is_ok());
        assert!(
            official_release_asset(&assets, NIGHTLY_REPO, "2026.10.26", "SHA2-256SUMS").is_err()
        );
        assert!(
            official_release_asset(&assets, STABLE_REPO, "2026.10.25", "SHA2-256SUMS").is_err()
        );
        assert!(
            official_release_asset(&assets, STABLE_REPO, "2026.10.26", "SHA2-512SUMS").is_err()
        );
    }

    #[test]
    fn nightly_check_requires_platform_binary_and_both_checksum_assets() {
        let Ok(binary) = platform_asset_name() else {
            return;
        };
        let asset = |name: &str| serde_json::json!({"name":name,"browser_download_url":"https://github.com/example"});
        let complete = serde_json::json!({"assets":[asset(binary),asset("SHA2-256SUMS"),asset("SHA2-512SUMS")]});
        assert!(validate_nightly_assets(&complete).is_ok());
        for missing in [binary, "SHA2-256SUMS", "SHA2-512SUMS"] {
            let assets = complete["assets"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|value| value["name"] != missing)
                .cloned()
                .collect::<Vec<_>>();
            assert!(
                validate_nightly_assets(&serde_json::json!({"assets":assets})).is_err(),
                "{missing}"
            );
        }
    }

    fn fake_onedir_zip(launcher: &str, launcher_bytes: &[u8], extra: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write as _;
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let exec = zip::write::SimpleFileOptions::default().unix_permissions(0o755);
        let plain = zip::write::SimpleFileOptions::default().unix_permissions(0o644);
        writer.add_directory("_internal/", exec).unwrap();
        writer.start_file(launcher, exec).unwrap();
        writer.write_all(launcher_bytes).unwrap();
        writer.start_file("_internal/libpython.so", plain).unwrap();
        writer.write_all(b"runtime").unwrap();
        for (name, data) in extra {
            writer.start_file(*name, plain).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    #[test]
    fn onedir_zip_unpacks_launcher_and_runtime_and_refuses_unsafe_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let zip_bytes = fake_onedir_zip("yt-dlp_linux", b"launcher", &[("ignored.txt", b"x")]);
        extract_onedir_zip(&zip_bytes, "yt-dlp_linux", tmp.path()).unwrap();
        assert_eq!(
            fs::read(tmp.path().join(executable_filename())).unwrap(),
            b"launcher"
        );
        assert_eq!(
            fs::read(tmp.path().join("_internal/libpython.so")).unwrap(),
            b"runtime"
        );
        assert!(!tmp.path().join("ignored.txt").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &str| {
                fs::metadata(tmp.path().join(p))
                    .unwrap()
                    .permissions()
                    .mode()
            };
            assert_eq!(mode(executable_filename()) & 0o111, 0o111);
            assert_eq!(mode("_internal/libpython.so") & 0o111, 0);
        }
        let missing = tempfile::tempdir().unwrap();
        assert!(extract_onedir_zip(&zip_bytes, "other", missing.path())
            .unwrap_err()
            .contains("no other launcher"));
        let traversal = fake_onedir_zip("yt-dlp_linux", b"l", &[("_internal/../../evil", b"x")]);
        let victim = tempfile::tempdir().unwrap();
        assert!(extract_onedir_zip(&traversal, "yt-dlp_linux", &victim.path().join("a")).is_err());
        assert!(!victim.path().join("evil").exists());
        assert!(extract_onedir_zip(b"not a zip", "yt-dlp_linux", missing.path()).is_err());
    }

    #[test]
    fn payload_selection_prefers_onedir_only_where_published() {
        let asset = |name: &str| ReleaseAsset {
            name: name.into(),
            url: format!("https://github.com/{STABLE_REPO}/releases/download/2026.12.06/{name}"),
        };
        let one_file = platform_asset_name().unwrap();
        let mut assets = vec![asset(one_file)];
        let (name, _, onedir) =
            select_official_payload(&assets, STABLE_REPO, "2026.12.06").unwrap();
        assert_eq!((name, onedir), (one_file, false));
        if let Some(zip_name) = onedir_asset_name() {
            assets.push(asset(zip_name));
            let (name, _, onedir) =
                select_official_payload(&assets, STABLE_REPO, "2026.12.06").unwrap();
            assert_eq!((name, onedir), (zip_name, true));
            assert!(matches!(
                payload_for(zip_name, true, b""),
                Payload::OnedirZip { launcher, .. } if launcher == zip_name.trim_end_matches(".zip")
            ));
        }
        assert!(select_official_payload(&[], STABLE_REPO, "2026.12.06").is_err());
    }

    // Setting a directory's mtime needs backup semantics on Windows; the
    // cleanup itself only matters for the Linux one-file helper.
    #[cfg(unix)]
    #[test]
    fn stale_helper_temp_cleanup_only_removes_old_burrata_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("helper-tmp");
        fs::create_dir(&root).unwrap();
        let old = SystemTime::now() - Duration::from_secs(3 * 60 * 60);
        let make = |name: &str, old_dir: bool| {
            let dir = root.join(name);
            fs::create_dir_all(dir.join("_MEI1")).unwrap();
            if old_dir {
                File::open(&dir).unwrap().set_modified(old).unwrap();
            }
            dir
        };
        let stale = make("burrata-yt-dlp-stale", true);
        let fresh = make("burrata-yt-dlp-fresh", false);
        let foreign = make("someone-else-old", true);
        let file = root.join("burrata-yt-dlp-file");
        fs::write(&file, b"x").unwrap();
        assert_eq!(clean_stale_helper_temp(&root, STALE_HELPER_TEMP_AGE), 1);
        assert!(!stale.exists());
        assert!(fresh.exists() && foreign.exists() && file.exists());
        assert_eq!(
            clean_stale_helper_temp(&tmp.path().join("missing"), STALE_HELPER_TEMP_AGE),
            0
        );
    }

    #[tokio::test]
    async fn onedir_install_activates_and_upgrades_a_one_file_copy_in_place() {
        let tmp = tempfile::tempdir().unwrap();
        let bundled = tmp.path().join(executable_filename());
        fs::write(&bundled, native_updater_fixture()).unwrap();
        set_executable(&bundled).unwrap();
        let manager =
            YouTubeSupportManager::new(tmp.path().join("data"), &bundled, None, None, None);
        manager
            .stage_activate_with_probe("fixture.1", native_updater_fixture(), |_| async { Ok(()) })
            .await
            .unwrap();
        let version_dir = tmp.path().join("data/youtube-support/versions/fixture.1");
        assert!(!version_dir.join("_internal").exists());
        assert!(manager.active_is_legacy_one_file("fixture.1") == onedir_asset_name().is_some());
        let zip_bytes = fake_onedir_zip("yt-dlp_linux", native_updater_fixture(), &[]);
        let payload = Payload::OnedirZip {
            bytes: &zip_bytes,
            launcher: "yt-dlp_linux",
        };
        manager
            .stage_payload_with_probe("fixture.1", &payload, |path| async move {
                assert!(path.parent().unwrap().join("_internal").is_dir());
                Ok(())
            })
            .await
            .unwrap();
        assert!(version_dir.join("_internal/libpython.so").is_file());
        assert_eq!(
            manager.active_executable(),
            version_dir.join(executable_filename())
        );
        assert!(!manager.active_is_legacy_one_file("fixture.1"));
        // Same-version upgrade keeps the original rollback target.
        assert_eq!(
            manager
                .read_pointer("current.json")
                .unwrap()
                .previous
                .as_deref(),
            Some("@bundled")
        );
        let leftovers: Vec<_> = fs::read_dir(version_dir.parent().unwrap())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with('.'))
            .collect();
        assert!(leftovers.is_empty());
        // A failing probe leaves the existing copy untouched.
        let wrong = Payload::OnedirZip {
            bytes: &fake_onedir_zip("yt-dlp_linux", b"other", &[]),
            launcher: "yt-dlp_linux",
        };
        assert!(manager
            .stage_payload_with_probe("fixture.1", &wrong, |_| async { Ok(()) })
            .await
            .is_err());
        assert!(version_dir.join("_internal").is_dir());
    }

    #[test]
    fn pointer_is_app_data_scoped_and_switches_atomically() {
        let tmp = tempfile::tempdir().unwrap();
        let manager = YouTubeSupportManager::new(tmp.path(), "/usr/bin/yt-dlp", None, None, None);
        let root = manager.managed_root();
        fs::create_dir_all(root.join("versions/v1")).unwrap();
        let executable = executable_filename();
        fs::write(root.join("versions/v1").join(&executable), b"fixture").unwrap();
        let p = VersionPointer {
            version: "v1".into(),
            executable: executable.into(),
            previous: None,
        };
        manager
            .write_pointer_atomically("current.json", &p)
            .unwrap();
        assert_eq!(
            manager.active_executable(),
            root.join("versions/v1").join(executable_filename())
        );
        assert!(root.join("current.json").is_file());
    }

    // Compile a real host executable so Windows tests exercise CreateProcess
    // and MoveFileExW, not a Unix-only shell script or a mocked version check.
    fn native_updater_fixture() -> &'static [u8] {
        static FIXTURE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
        FIXTURE.get_or_init(|| {
            let tmp = tempfile::tempdir().unwrap();
            let source = tmp.path().join("fixture.rs");
            let binary = tmp.path().join(executable_filename());
            fs::write(
                &source,
                r#"fn main() {
                match std::env::args().nth(1).as_deref() {
                    Some("--version") => {
                        let scratch = std::env::var_os("TMPDIR").expect("private temporary directory");
                        let scratch = std::path::Path::new(&scratch);
                        assert_eq!(scratch.parent().unwrap().file_name().unwrap(), "helper-tmp");
                        assert!(scratch.is_dir());
                        println!("fixture.1");
                    }
                    Some("--fixture-probe") => (),
                    _ => std::process::exit(1),
                }
            }"#,
            )
            .unwrap();
            let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
            let output = std::process::Command::new(rustc)
                .arg(&source)
                .arg("-o")
                .arg(&binary)
                .output()
                .expect("run rustc for updater fixture");
            assert!(
                output.status.success(),
                "fixture compilation failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            fs::read(binary).unwrap()
        })
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn version_probe_retries_a_temporarily_busy_executable() {
        let tmp = tempfile::tempdir().unwrap();
        let executable = tmp.path().join(executable_filename());
        fs::write(&executable, native_updater_fixture()).unwrap();
        set_executable(&executable).unwrap();
        let writer = std::fs::OpenOptions::new()
            .write(true)
            .open(&executable)
            .unwrap();
        let release = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            drop(writer);
        });
        let manager = YouTubeSupportManager::new(tmp.path(), &executable, None, None, None);
        assert_eq!(manager.version(&executable).await.unwrap(), "fixture.1");
        release.await.unwrap();
    }

    #[tokio::test]
    async fn native_fixture_stage_probe_activate_and_rollback() {
        let tmp = tempfile::tempdir().unwrap();
        let bundled = tmp.path().join(executable_filename());
        fs::write(&bundled, native_updater_fixture()).unwrap();
        set_executable(&bundled).unwrap();
        let manager =
            YouTubeSupportManager::new(tmp.path().join("data"), &bundled, None, None, None);
        let wrong = manager
            .stage_activate_with_probe("wrong.1", native_updater_fixture(), |_| async {
                panic!("compatibility probe must not run on version mismatch");
                #[allow(unreachable_code)]
                Ok(())
            })
            .await
            .unwrap_err();
        assert!(wrong.contains("reported version fixture.1"));
        assert_eq!(manager.active_executable(), bundled);
        let rejected = manager
            .stage_activate_with_probe("fixture.1", native_updater_fixture(), |path| async move {
                let mut command = Command::new(path);
                command
                    .arg("--reject")
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                let output = run_capped(command, Duration::from_secs(10), 4096).await?;
                if output.status.success() {
                    Ok(())
                } else {
                    Err("fixture probe rejected".into())
                }
            })
            .await
            .unwrap_err();
        assert!(rejected.contains("Compatibility probe failed"));
        assert_eq!(manager.active_executable(), bundled);
        assert!(!manager.managed_root().join("versions/fixture.1").exists());
        manager
            .stage_activate_with_probe("fixture.1", native_updater_fixture(), |path| async move {
                let mut command = Command::new(path);
                command
                    .arg("--fixture-probe")
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                let output = run_capped(command, Duration::from_secs(10), 4096).await?;
                if output.status.success() {
                    Ok(())
                } else {
                    Err("fixture probe failed".into())
                }
            })
            .await
            .unwrap();
        let managed = manager
            .managed_root()
            .join("versions/fixture.1")
            .join(executable_filename());
        assert_eq!(manager.active_executable(), managed);
        assert_eq!(manager.version(&managed).await.unwrap(), "fixture.1");
        manager.rollback().await.unwrap();
        assert_eq!(manager.active_executable(), bundled);
        let differing = manager
            .stage_activate_with_probe("fixture.1", b"different", |_| async { Ok(()) })
            .await;
        assert!(differing.is_err());
        assert_eq!(manager.active_executable(), bundled);
        let rejected = manager
            .stage_activate_with_probe("fixture.1", native_updater_fixture(), |_| async {
                Err("rejected again".into())
            })
            .await;
        assert!(rejected.is_err());
        assert_eq!(manager.active_executable(), bundled);
        manager
            .stage_activate_with_probe("fixture.1", native_updater_fixture(), |path| async move {
                let mut command = Command::new(path);
                command
                    .arg("--fixture-probe")
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                let output = run_capped(command, Duration::from_secs(10), 4096).await?;
                if output.status.success() {
                    Ok(())
                } else {
                    Err("fixture probe failed".into())
                }
            })
            .await
            .unwrap();
        assert_eq!(manager.active_executable(), managed);
        manager.rollback().await.unwrap();
        assert_eq!(manager.active_executable(), bundled);
        manager.rollback().await.unwrap();
        assert_eq!(manager.active_executable(), managed);
    }

    #[tokio::test]
    async fn rollback_rejects_unsafe_previous_version_without_replacing_current_pointer() {
        let tmp = tempfile::tempdir().unwrap();
        let manager =
            YouTubeSupportManager::new(tmp.path(), tmp.path().join("bundled"), None, None, None);
        let root = manager.managed_root();
        fs::create_dir_all(root.join("versions/current")).unwrap();
        fs::write(
            root.join("versions/current").join(executable_filename()),
            b"fixture",
        )
        .unwrap();
        manager
            .write_pointer_atomically(
                "current.json",
                &VersionPointer {
                    version: "current".into(),
                    executable: executable_filename().into(),
                    previous: Some("..".into()),
                },
            )
            .unwrap();
        assert!(manager.rollback().await.is_err());
        assert_eq!(
            manager.read_pointer("current.json").unwrap().version,
            "current"
        );
        assert_eq!(
            manager.active_executable(),
            root.join("versions/current").join(executable_filename())
        );
        assert!(validate_version(".").is_err());
        assert!(validate_version("..").is_err());
    }

    #[tokio::test]
    async fn rollback_returns_to_bundled_baseline_then_toggles_back() {
        let tmp = tempfile::tempdir().unwrap();
        let bundled = tmp.path().join("resources/yt-dlp");
        fs::create_dir_all(bundled.parent().unwrap()).unwrap();
        fs::write(&bundled, b"bundled fixture").unwrap();
        let manager =
            YouTubeSupportManager::new(tmp.path().join("data"), &bundled, None, None, None);
        let root = manager.managed_root();
        fs::create_dir_all(root.join("versions/v2")).unwrap();
        fs::write(
            root.join("versions/v2").join(executable_filename()),
            b"managed fixture",
        )
        .unwrap();
        manager
            .write_pointer_atomically(
                "current.json",
                &VersionPointer {
                    version: "v2".into(),
                    executable: executable_filename().into(),
                    previous: Some("@bundled".into()),
                },
            )
            .unwrap();
        manager.rollback().await.unwrap();
        assert_eq!(manager.active_executable(), bundled);
        let bundled_pointer = manager.read_pointer("current.json").unwrap();
        assert_eq!(bundled_pointer.version, "@bundled");
        assert_eq!(bundled_pointer.previous.as_deref(), Some("v2"));
        manager.rollback().await.unwrap();
        assert_eq!(
            manager.active_executable(),
            root.join("versions/v2").join(executable_filename())
        );
        let managed_pointer = manager.read_pointer("current.json").unwrap();
        assert_eq!(managed_pointer.version, "v2");
        assert_eq!(managed_pointer.previous.as_deref(), Some("@bundled"));
    }

    #[tokio::test]
    async fn corrupt_pointer_falls_back_to_bundled_and_cannot_be_rolled_back() {
        let tmp = tempfile::tempdir().unwrap();
        let bundled = tmp.path().join("resources/yt-dlp");
        fs::create_dir_all(bundled.parent().unwrap()).unwrap();
        fs::write(&bundled, b"bundled fixture").unwrap();
        let manager =
            YouTubeSupportManager::new(tmp.path().join("data"), &bundled, None, None, None);
        fs::create_dir_all(manager.managed_root()).unwrap();
        fs::write(manager.pointer_path("current.json"), b"{ broken pointer").unwrap();

        assert!(manager.read_pointer("current.json").is_none());
        assert_eq!(manager.active_executable(), bundled);
        assert!(manager.rollback().await.is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failed_candidate_probe_keeps_existing_active_pointer() {
        let tmp = tempfile::tempdir().unwrap();
        let bundled = tmp.path().join("resources/yt-dlp");
        fs::create_dir_all(bundled.parent().unwrap()).unwrap();
        fs::write(&bundled, b"bundled fixture").unwrap();
        let manager =
            YouTubeSupportManager::new(tmp.path().join("data"), &bundled, None, None, None);
        let root = manager.managed_root();
        let active_dir = root.join("versions/active.1");
        fs::create_dir_all(&active_dir).unwrap();
        let active = active_dir.join(executable_filename());
        fs::write(&active, b"existing managed fixture").unwrap();
        manager
            .write_pointer_atomically(
                "current.json",
                &VersionPointer {
                    version: "active.1".into(),
                    executable: executable_filename().into(),
                    previous: Some("@bundled".into()),
                },
            )
            .unwrap();

        let staged_script = b"#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo candidate.2; exit 0; fi\nexit 1\n";
        let failure = manager
            .stage_activate_with_probe("candidate.2", staged_script, |_| async {
                Err("mock YouTube extraction failure".into())
            })
            .await
            .unwrap_err();

        assert!(
            failure.contains("Compatibility probe failed"),
            "candidate failure came from an unexpected stage: {failure}"
        );
        assert!(failure.contains("mock YouTube extraction failure"));
        assert_eq!(manager.active_executable(), active);
        assert_eq!(
            manager.read_pointer("current.json").unwrap().version,
            "active.1"
        );
        assert!(!root.join("versions/candidate.2").exists());
        let version_dirs = fs::read_dir(root.join("versions"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        assert_eq!(version_dirs.len(), 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn staged_binary_must_report_the_requested_release_version() {
        let tmp = tempfile::tempdir().unwrap();
        let bundled = tmp.path().join("resources/yt-dlp");
        fs::create_dir_all(bundled.parent().unwrap()).unwrap();
        fs::write(&bundled, b"bundled fixture").unwrap();
        let manager =
            YouTubeSupportManager::new(tmp.path().join("data"), &bundled, None, None, None);

        let script = b"#!/bin/sh\necho wrong.version\n";
        let failure = manager
            .stage_activate_with_probe("expected.version", script, |_| async {
                panic!("compatibility probe must not run when version differs");
                #[allow(unreachable_code)]
                Ok(())
            })
            .await
            .unwrap_err();

        assert!(
            failure.contains("reported version wrong.version"),
            "unexpected staging failure: {failure}"
        );
        assert!(
            failure.contains("expected expected.version"),
            "unexpected staging failure: {failure}"
        );
        assert_eq!(manager.active_executable(), bundled);
        assert!(manager.read_pointer("current.json").is_none());
        let version_dirs = fs::read_dir(manager.managed_root().join("versions"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        assert!(version_dirs.is_empty());
    }

    #[test]
    fn diagnostics_classify_common_failures_without_echoing_input() {
        assert_eq!(
            classify_ytdlp_error("No supported JavaScript runtime could be found"),
            DiagnosisCategory::MissingRuntime
        );
        assert_eq!(
            classify_ytdlp_error("yt-dlp-ejs is required to solve challenge"),
            DiagnosisCategory::MissingEjs
        );
        assert_eq!(
            classify_ytdlp_error("BgUtil token provider could not fetch POT"),
            DiagnosisCategory::TokenProvider
        );
        assert_eq!(
            classify_ytdlp_error("Sign in to confirm you are not a bot"),
            DiagnosisCategory::LoginRequired
        );
        assert_eq!(
            classify_ytdlp_error("ERROR: [youtube] Video unavailable"),
            DiagnosisCategory::VideoUnavailable
        );
        assert!(!is_supported_youtube_url(
            "http://youtube.com/watch?v=secret"
        ));
        assert!(!is_supported_youtube_url(
            "https://example.com/watch?v=secret"
        ));
    }

    #[test]
    fn candidate_activation_requires_audio_access_not_metadata_only() {
        let metadata_only = diagnosis(
            true,
            DiagnosisCategory::Ready,
            Some("candidate".into()),
            true,
            false,
            "metadata extracted",
        );
        assert!(!candidate_probe_succeeded(&metadata_only));

        let audio_verified = diagnosis(
            true,
            DiagnosisCategory::Ready,
            Some("candidate".into()),
            true,
            true,
            "audio reachable",
        );
        assert!(candidate_probe_succeeded(&audio_verified));
    }

    #[test]
    fn recommended_feed_selects_newest_published_release_including_prereleases() {
        let releases = serde_json::json!([
            {"tag_name":"draft","draft":true,"prerelease":false,"published_at":null,
             "assets":[{"name":"youtube-support.json"}]},
            {"tag_name":"candidate","draft":false,"prerelease":true,"published_at":"2026-10-12T12:00:00Z",
             "assets":[{"name":"youtube-support.json"}]},
            {"tag_name":"older","draft":false,"prerelease":false,"published_at":"2026-10-10T12:00:00Z",
             "assets":[{"name":"youtube-support.json"}]}
        ]);
        let selected = select_recommended_release(&releases).unwrap();
        assert_eq!(selected["tag_name"], "candidate");
    }

    #[test]
    fn recommended_feed_without_published_manifest_is_not_selected() {
        let releases = serde_json::json!([
            {"tag_name":"draft","draft":true,"published_at":null,
             "assets":[{"name":"youtube-support.json"}]},
            {"tag_name":"published-without-feed","draft":false,"published_at":"2026-10-12T12:00:00Z",
             "assets":[{"name":"burrata.tar.gz"}]}
        ]);
        assert!(select_recommended_release(&releases).is_none());
        assert!(select_recommended_release(&serde_json::json!([])).is_none());
    }

    #[test]
    fn provider_readiness_diagnostics_use_safe_categories() {
        assert_eq!(
            YouTubeSupportManager::provider_readiness_failure_category(
                "BgUtils helper exited before readiness"
            ),
            "helper_exited"
        );
        assert_eq!(
            YouTubeSupportManager::provider_readiness_failure_category(
                "BgUtils helper started but its /ping probe did not succeed. Check the bundled provider server build."
            ),
            "ping_timeout"
        );
        assert_eq!(
            YouTubeSupportManager::provider_readiness_failure_category(
                "Could not start bundled BgUtils helper with bundled Node: private path details"
            ),
            "helper_spawn_failed"
        );
        assert_eq!(
            YouTubeSupportManager::provider_readiness_failure_category(
                "Provider readiness cancelled or deadline exceeded"
            ),
            "cancelled_or_deadline"
        );
    }

    #[cfg(unix)]
    fn helper_test_manager(dir: &Path, python_body: &str) -> YouTubeSupportManager {
        use std::os::unix::fs::PermissionsExt;
        let node = dir.join("fake-node");
        crate::test_script::write(&node, "#!/bin/sh\nexec python3 \"$@\"\n").unwrap();
        fs::set_permissions(&node, fs::Permissions::from_mode(0o755)).unwrap();
        let script = dir.join("server.py");
        fs::write(&script, python_body).unwrap();
        let plugin = dir.join("plugin");
        fs::create_dir(&plugin).unwrap();
        YouTubeSupportManager::new(
            dir,
            dir.join("unused-yt-dlp"),
            Some(node),
            Some(script),
            Some(plugin),
        )
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn immediately_exited_helper_fails_without_waiting_for_probe_window() {
        let dir = tempfile::tempdir().unwrap();
        let manager = helper_test_manager(dir.path(), "raise SystemExit(0)\n");
        let started = std::time::Instant::now();
        let error = manager.ensure_provider().await.unwrap_err();
        assert_eq!(
            YouTubeSupportManager::provider_readiness_failure_category(&error),
            "helper_exited"
        );
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "an exited child should not consume the 20-attempt readiness loop"
        );
        manager.shutdown().await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn successful_ping_still_wins_if_helper_exits_after_response() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let dir = tempfile::tempdir().unwrap();
        let manager = helper_test_manager(dir.path(), "");
        crate::test_script::write(dir.path().join("fake-node"), "#!/bin/sh\nexec sleep 60\n")
            .unwrap();

        let (listener_tx, mut listener_rx) = tokio::sync::mpsc::channel(1);
        let readiness = manager.ensure_provider_with_probe_gate(|_| {
            let manager = &manager;
            let listener_tx = &listener_tx;
            async move {
                let port = manager.helper_port.load(Ordering::Relaxed) as u16;
                let listener = tokio::net::TcpListener::bind((HELPER_HOST, port))
                    .await
                    .map_err(|error| format!("Could not bind BgUtils fixture: {error}"))?;
                listener_tx
                    .send(listener)
                    .await
                    .map_err(|_| "BgUtils fixture closed before probing".to_owned())
            }
        });
        let responder = async {
            let listener = listener_rx.recv().await.expect("BgUtils fixture listener");
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") && request.len() < 8192 {
                request.push(stream.read_u8().await.unwrap());
            }
            assert!(request.starts_with(b"GET /ping HTTP/1.1\r\n"));
            assert!(request.ends_with(b"\r\n\r\n"));

            // Hold the state lock until the child has exited. The real HTTP
            // response is available first, but the readiness check must observe
            // both facts together when it gets the lock.
            let mut helper = manager.helper.lock().await;
            let child = helper.as_mut().expect("BgUtils fixture child");
            let body = r#"{"version":"2.0.2"}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
            child.start_kill().unwrap();
            child.wait().await.unwrap();
        };

        let (ready, ()) = tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(readiness, responder)
        })
        .await
        .expect("BgUtils fixture did not complete");
        let ready = ready.unwrap();
        assert!(ready.starts_with("http://127.0.0.1:"));
        assert!(!ready.contains('?'));
        manager.shutdown().await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_valid_ping_body_after_deadline_cannot_win() {
        let dir = tempfile::tempdir().unwrap();
        let manager = helper_test_manager(
            dir.path(),
            r#"import http.server, sys, time
class Handler(http.server.BaseHTTPRequestHandler):
 def do_GET(self):
  self.send_response(200)
  self.end_headers()
  time.sleep(1)
  self.wfile.write(b'{"version":"2.0.2"}')
with http.server.HTTPServer(('127.0.0.1', int(sys.argv[2])), Handler) as server:
 server.handle_request()
"#,
        );
        let started = std::time::Instant::now();
        let error = manager
            .ensure_provider_with_limits(|_| std::future::ready(Ok(())), Duration::from_millis(700))
            .await
            .unwrap_err();
        assert_eq!(error, HELPER_STILL_STARTING);
        assert!(
            started.elapsed() < Duration::from_millis(950),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(
            YouTubeSupportManager::provider_readiness_failure_category(&error),
            "ping_timeout"
        );
        manager.shutdown().await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn readiness_uses_ipv4_and_retries_one_failed_bind() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let dir = tempfile::tempdir().unwrap();
        let manager = helper_test_manager(dir.path(), "");
        crate::test_script::write(
            dir.path().join("fake-node"),
            r#"#!/bin/sh
[ "$2" = "--port" ] && [ "$4" = "--host" ] && [ "$5" = "127.0.0.1" ] || exit 2
launches="${0%/*}/launches"
first=0
[ -f "$launches" ] || first=1
printf '%s\n' "$3" >> "$launches" || exit 2
[ "$first" -ne 1 ] || exit 1
exec sleep 60
"#,
        )
        .unwrap();

        let ready = manager
            .ensure_provider_with_probe_gate(|retried| {
                let manager = &manager;
                async move {
                    if !retried {
                        // Synchronize on the actual first child exit. The
                        // manager still observes exit 1 and spawns its replacement.
                        let mut helper = manager.helper.lock().await;
                        let child = helper.as_mut().ok_or("First BgUtils fixture child was absent")?;
                        let status = tokio::time::timeout(Duration::from_secs(5), child.wait())
                            .await.map_err(|_| "First BgUtils fixture child did not exit")?
                            .map_err(|error| error.to_string())?;
                        if status.code() != Some(1) {
                            return Err(format!("First BgUtils fixture child exited with {status}"));
                        }
                        return Ok(());
                    }

                    // Let the test runtime own the replacement listener so its
                    // bind and readiness cannot be lost behind child stderr.
                    let port = manager.helper_port.load(Ordering::Relaxed) as u16;
                    let listener = tokio::net::TcpListener::bind((HELPER_HOST, port))
                        .await.map_err(|error| format!("Could not bind replacement BgUtils fixture: {error}"))?;
                    tokio::spawn(async move {
                        let (mut stream, _) = listener.accept().await.unwrap();
                        let mut request = Vec::new();
                        while !request.ends_with(b"\r\n\r\n") && request.len() < 8192 {
                            request.push(stream.read_u8().await.unwrap());
                        }
                        assert!(request.starts_with(b"GET /ping HTTP/1.1\r\n"));
                        let body = r#"{"version":"2.0.2"}"#;
                        let reply = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        stream.write_all(reply.as_bytes()).await.unwrap();
                    });
                    Ok(())
                }
            })
            .await
            .unwrap();
        let launch_log = dir.path().join("launches");
        let launches = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let launches = fs::read_to_string(&launch_log).unwrap();
                if launches.lines().count() >= 2 {
                    break launches;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("Replacement BgUtils fixture did not record its IPv4 arguments");
        let ports: Vec<_> = launches.lines().collect();
        assert_eq!(ports.len(), 2);
        assert_eq!(ready, format!("http://127.0.0.1:{}", ports[1]));
        manager.shutdown().await.unwrap();
    }
}
