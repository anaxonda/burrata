//! Managed yt-dlp for Android: the official pure-Python yt-dlp zipapp, run by a
//! tiny CPython launcher shipped as a native library (`libpylauncher.so`; Android 10+
//! only lets an app execute files from its native library directory).
//!
//! It follows the desktop managed-runtime model without an app release: the newest
//! release zipapp is downloaded, verified against the release's `SHA2-256SUMS`, probed
//! (it must run and report a version), then activated; the previous version is kept
//! for rollback and the active one is re-probed at start.

use crate::managed_youtube::{ManagedYoutube, ProviderInvocation, ProviderInvocationHandle};
use crate::trace_sink::TraceHandle;
use async_trait::async_trait;
use sha2::{Digest, Sha256};
use std::{
    any::Any,
    ffi::OsString,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::Duration,
};

const RELEASE_BASE: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download";
const MAX_ZIPAPP_BYTES: usize = 32 * 1024 * 1024;
/// Where the Android app tells the outcome of this start's unpack of the Python
/// helper (`PyBundle.STATUS`): "ready" or "failed". It removes the last start's
/// answer before the Rust side starts.
const PYTHON_STATUS_FILE: &str = "py.status";
/// Far longer than an unpack takes; only so that a lost answer is not waited for forever.
const PYTHON_WAIT: Duration = Duration::from_secs(180);
/// Set by the app to a value of this process start; the outcome it writes carries it.
const PYTHON_START_ENV: &str = "BURRATA_PYTHON_START";
const PYTHON_MISSING: &str =
    "The Python helper could not be installed. Restart Burrata to try again.";

/// How to run a Python zipapp: the launcher and the environment it needs.
#[derive(Clone)]
pub struct Launch {
    pub launcher: PathBuf,
    pub env: Vec<(String, String)>,
    /// The install outcome to wait for; `None` where Python is already there.
    pub python_status: Option<PathBuf>,
}

impl Launch {
    /// Wait until the app has unpacked the Python helper. Everything that runs
    /// Python calls this first.
    pub async fn python_ready(&self) -> Result<(), String> {
        match &self.python_status {
            Some(status) => wait_for_start(status).await,
            None => Ok(()),
        }
    }
}

/// As [`Launch::python_ready`], for code that runs the launcher itself.
pub async fn python_ready(files_dir: &Path) -> Result<(), String> {
    wait_for_start(&files_dir.join(PYTHON_STATUS_FILE)).await
}

async fn wait_for_start(status: &Path) -> Result<(), String> {
    // One limit for every caller, from the first wait: a lost answer is waited for once.
    static DEADLINE: OnceLock<tokio::time::Instant> = OnceLock::new();
    let deadline = *DEADLINE.get_or_init(|| tokio::time::Instant::now() + PYTHON_WAIT);
    let start = std::env::var(PYTHON_START_ENV).unwrap_or_default();
    wait_for_status(status, &start, deadline).await
}

async fn wait_for_status(
    status: &Path,
    start: &str,
    deadline: tokio::time::Instant,
) -> Result<(), String> {
    let (ready, failed) = (format!("ready {start}"), format!("failed {start}"));
    loop {
        match std::fs::read_to_string(status).as_deref() {
            Ok(text) if text == ready => return Ok(()),
            Ok(text) if text == failed => return Err(PYTHON_MISSING.into()),
            _ if tokio::time::Instant::now() >= deadline => return Err(PYTHON_MISSING.into()),
            _ => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
}

static LAUNCH: OnceLock<Launch> = OnceLock::new();

/// If `program` is the managed Android zipapp, the launcher to run it with.
pub fn wrap(program: &Path) -> Option<&'static Launch> {
    let launch = LAUNCH.get()?;
    (program.file_name().is_some_and(|n| n == "yt-dlp")
        && program.extension().is_none()
        && program
            .components()
            .any(|c| c.as_os_str() == "youtube-support"))
    .then_some(launch)
}

struct NoArgs;
impl ProviderInvocationHandle for NoArgs {
    fn args(&self) -> &[OsString] {
        &[]
    }
    fn complete(&mut self) {}
}

pub struct AndroidYtdlp {
    root: PathBuf,
    launch: Launch,
}

impl AndroidYtdlp {
    /// `files_dir`: app-private files; `native_dir`: the app's nativeLibraryDir.
    pub fn new(files_dir: &Path, native_dir: &Path) -> Arc<Self> {
        let root = files_dir.join("youtube-support");
        let env = vec![
            (
                "PYTHONHOME".into(),
                files_dir.join("py").display().to_string(),
            ),
            ("LD_LIBRARY_PATH".into(), native_dir.display().to_string()),
            ("HOME".into(), files_dir.join("home").display().to_string()),
            (
                "XDG_CACHE_HOME".into(),
                root.join("cache").display().to_string(),
            ),
            (
                "SSL_CERT_FILE".into(),
                root.join("cacert.pem").display().to_string(),
            ),
            ("PYTHONDONTWRITEBYTECODE".into(), "0".into()),
        ];
        let launch = Launch {
            launcher: native_dir.join("libpylauncher.so"),
            env,
            python_status: Some(files_dir.join(PYTHON_STATUS_FILE)),
        };
        let _ = LAUNCH.set(launch.clone());
        Arc::new(Self { root, launch })
    }

    fn active(&self) -> PathBuf {
        self.root.join("active/yt-dlp")
    }
    fn previous(&self) -> PathBuf {
        self.root.join("previous/yt-dlp")
    }

    /// Build a PEM bundle from the system trust store: OpenSSL in CPython does not read it.
    pub fn ensure_ca_bundle(&self) -> Result<usize, String> {
        std::fs::create_dir_all(self.root.join("cache")).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(self.root.join("tmp")).map_err(|e| e.to_string())?;
        let out = self.root.join("cacert.pem");
        if out.is_file() {
            return Ok(0);
        }
        let dir = [
            "/apex/com.android.conscrypt/cacerts",
            "/system/etc/security/cacerts",
        ]
        .into_iter()
        .find(|d| Path::new(d).is_dir())
        .ok_or("no system CA directory")?;
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|e| e.path())
            .collect();
        names.sort();
        let (mut pem, mut n) = (String::new(), 0);
        for path in names {
            if let Ok(text) = std::fs::read_to_string(&path) {
                if let Some(i) = text.find("-----BEGIN CERTIFICATE-----") {
                    pem.push_str(&text[i..]);
                    pem.push('\n');
                    n += 1;
                }
            }
        }
        std::fs::write(&out, pem).map_err(|e| e.to_string())?;
        Ok(n)
    }

    /// Run the zipapp with `--version`; the output must look like a release date version.
    pub async fn probe(&self, zipapp: &Path) -> Result<String, String> {
        self.launch.python_ready().await?;
        let mut cmd = tokio::process::Command::new(&self.launch.launcher);
        // A downloaded program gets only the variables it needs (no inherited app secrets).
        cmd.env_clear()
            .arg(zipapp)
            .arg("--version")
            .envs(self.launch.env.iter().cloned());
        cmd.stdin(std::process::Stdio::null()).kill_on_drop(true);
        let out = tokio::time::timeout(Duration::from_secs(60), cmd.output())
            .await
            .map_err(|_| "yt-dlp probe timed out".to_string())?
            .map_err(|e| format!("yt-dlp probe could not start: {e}"))?;
        let version = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let ok = out.status.success() && is_release_version(&version);
        if ok {
            Ok(version)
        } else {
            Err(format!("yt-dlp probe failed ({})", out.status))
        }
    }

    /// Start-up health check: keep the active version if it runs, otherwise roll back.
    pub async fn health_check(&self) -> Result<String, String> {
        // First: a missing Python must not look like a broken yt-dlp and roll it back.
        self.launch.python_ready().await?;
        self.ensure_ca_bundle()?;
        self.recover_interrupted_swap();
        if self.active().is_file() {
            match self.probe(&self.active()).await {
                Ok(v) => return Ok(v),
                Err(error) => {
                    if self.rollback().is_ok() {
                        return self
                            .probe(&self.active())
                            .await
                            .map_err(|e| format!("{error}; after rollback: {e}"));
                    }
                    return Err(error);
                }
            }
        }
        Err("no yt-dlp installed yet".into())
    }

    /// An update interrupted between "active -> previous" and "staging -> active" leaves no active
    /// slot; bring the previous version back so the app is never stranded without a working one.
    pub fn recover_interrupted_swap(&self) {
        if !self.active().is_file() && self.previous().is_file() {
            let _ = std::fs::remove_dir_all(self.root.join("active"));
            let _ = std::fs::rename(self.root.join("previous"), self.root.join("active"));
        }
    }

    /// The stored program still has the hash recorded when it was installed.
    fn active_matches_sidecar(&self) -> bool {
        let Ok(bytes) = std::fs::read(self.active()) else {
            return false;
        };
        let want = std::fs::read_to_string(self.root.join("active/sha256")).unwrap_or_default();
        format!("{:x}", Sha256::digest(&bytes)) == want.trim()
    }

    /// Hashes of releases that failed their probe: never reinstalled automatically.
    fn rejected_hashes(&self) -> Vec<String> {
        std::fs::read_to_string(self.root.join("rejected-hashes"))
            .map(|text| text.lines().map(str::to_owned).collect())
            .unwrap_or_default()
    }

    fn quarantine(&self, hash: &str) {
        let mut all = self.rejected_hashes();
        if !all.iter().any(|h| h == hash) {
            all.push(hash.to_owned());
            let _ = std::fs::write(self.root.join("rejected-hashes"), all.join("\n"));
        }
    }

    pub fn rollback(&self) -> Result<(), String> {
        // Remember what is being rolled back so the updater does not immediately reinstall it.
        if let Ok(hash) = std::fs::read_to_string(self.root.join("active/sha256")) {
            self.quarantine(hash.trim());
        }
        if !self.previous().is_file() {
            return Err("no previous yt-dlp to roll back to".into());
        }
        let bad = self.root.join("rejected");
        let _ = std::fs::remove_dir_all(&bad);
        std::fs::rename(self.root.join("active"), &bad).map_err(|e| e.to_string())?;
        std::fs::rename(self.root.join("previous"), self.root.join("active"))
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn slot_version(&self, slot: &str) -> Option<String> {
        std::fs::read_to_string(self.root.join(slot).join("version"))
            .ok()
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    }

    pub fn active_version(&self) -> Option<String> {
        self.slot_version("active")
    }

    pub fn previous_version(&self) -> Option<String> {
        self.slot_version("previous")
    }

    /// Automatic updates are on unless the user turned them off.
    pub fn auto_update(&self) -> bool {
        !self.root.join("auto-update-off").exists()
    }

    pub fn set_auto_update(&self, enabled: bool) {
        let flag = self.root.join("auto-update-off");
        if enabled {
            let _ = std::fs::remove_file(flag);
        } else {
            let _ = std::fs::create_dir_all(&self.root);
            let _ = std::fs::write(flag, "");
        }
    }

    /// Record the outcome of the last update attempt for the support panel.
    pub fn note_update_result(&self, message: &str) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let _ = std::fs::create_dir_all(&self.root);
        let _ = std::fs::write(self.root.join("last-update"), format!("{now}\n{message}"));
    }

    /// `(checked at ms, message)` of the last update attempt.
    pub fn last_update(&self) -> Option<(i64, String)> {
        let text = std::fs::read_to_string(self.root.join("last-update")).ok()?;
        let (at, msg) = text.split_once('\n')?;
        Some((at.parse().ok()?, msg.to_owned()))
    }

    /// Update and remember the outcome (used by the startup loop and the panel's button).
    pub async fn update_and_note(
        &self,
        client: &reqwest::Client,
    ) -> Result<Option<String>, String> {
        let result = self.update(client).await;
        self.note_update_result(&match &result {
            Ok(Some(v)) => format!("Updated to {v}."),
            Ok(None) => "yt-dlp is up to date.".to_owned(),
            Err(e) => format!("Update failed: {e}"),
        });
        result
    }

    /// Download the latest release, verify it, probe it and activate it (keeping the old one).
    /// Returns the activated version, or `None` when already current.
    pub async fn update(&self, client: &reqwest::Client) -> Result<Option<String>, String> {
        // Before anything is probed: a release refused for lack of Python would stay refused.
        self.launch.python_ready().await?;
        self.ensure_ca_bundle()?;
        let sums = client
            .get(format!("{RELEASE_BASE}/SHA2-256SUMS"))
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|e| format!("yt-dlp checksum list: {e}"))?
            .text()
            .await
            .map_err(|e| e.to_string())?;
        let want = parse_sums(&sums, "yt-dlp").ok_or("yt-dlp missing from SHA2-256SUMS")?;
        let current = std::fs::read_to_string(self.root.join("active/sha256")).unwrap_or_default();
        if current.trim() == want && self.active_matches_sidecar() {
            return Ok(None);
        }
        if self.rejected_hashes().iter().any(|h| *h == want) {
            return Ok(None); // this exact release already failed here; wait for a newer one
        }
        let mut response = client
            .get(format!("{RELEASE_BASE}/yt-dlp"))
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|e| format!("yt-dlp download: {e}"))?;
        if response
            .content_length()
            .is_some_and(|n| n as usize > MAX_ZIPAPP_BYTES)
        {
            return Err("yt-dlp download is unexpectedly large".into());
        }
        // Bounded while streaming: an endless or oversized body is cut off, never buffered whole.
        let mut bytes: Vec<u8> = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
            if bytes.len() + chunk.len() > MAX_ZIPAPP_BYTES {
                return Err("yt-dlp download is unexpectedly large".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        let got = format!("{:x}", Sha256::digest(&bytes));
        if got != want {
            return Err("yt-dlp checksum mismatch".into());
        }
        let staging = self.root.join("staging");
        let _ = std::fs::remove_dir_all(&staging);
        std::fs::create_dir_all(&staging).map_err(|e| e.to_string())?;
        std::fs::write(staging.join("yt-dlp"), &bytes).map_err(|e| e.to_string())?;
        std::fs::write(staging.join("sha256"), &got).map_err(|e| e.to_string())?;
        let version = match self.probe(&staging.join("yt-dlp")).await {
            Ok(version) => version,
            Err(error) => {
                self.quarantine(&got);
                let _ = std::fs::remove_dir_all(&staging);
                return Err(error);
            }
        };
        std::fs::write(staging.join("version"), &version).map_err(|e| e.to_string())?;
        let (active, previous) = (self.root.join("active"), self.root.join("previous"));
        let _ = std::fs::remove_dir_all(&previous);
        if active.is_dir() {
            std::fs::rename(&active, &previous).map_err(|e| e.to_string())?;
        }
        if let Err(e) = std::fs::rename(&staging, &active) {
            let _ = std::fs::rename(&previous, &active);
            return Err(e.to_string());
        }
        Ok(Some(version))
    }
}

/// `YYYY.MM.DD` optionally followed by `.N` build parts (what yt-dlp prints), not "........".
fn is_release_version(version: &str) -> bool {
    let mut parts = version.split('.');
    let year_ok = parts
        .next()
        .is_some_and(|y| y.len() == 4 && y.bytes().all(|b| b.is_ascii_digit()));
    let month_ok = parts
        .next()
        .is_some_and(|m| m.len() == 2 && m.bytes().all(|b| b.is_ascii_digit()));
    let day_ok = parts
        .next()
        .is_some_and(|d| d.len() == 2 && d.bytes().all(|b| b.is_ascii_digit()));
    let rest_ok =
        parts.all(|r| !r.is_empty() && r.len() <= 8 && r.bytes().all(|b| b.is_ascii_digit()));
    year_ok && month_ok && day_ok && rest_ok
}

fn parse_sums(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (hash, file) = line.split_once(char::is_whitespace)?;
        (file.trim().trim_start_matches('*') == name).then(|| hash.to_ascii_lowercase())
    })
}

#[async_trait]
impl ManagedYoutube for AndroidYtdlp {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn active_executable(&self) -> PathBuf {
        self.active()
    }
    fn helper_temp_root(&self) -> PathBuf {
        self.root.join("tmp")
    }
    fn provider_assets_incomplete(&self) -> bool {
        false
    }
    async fn provider_invocation(&self) -> Result<ProviderInvocation, String> {
        Ok(Box::new(NoArgs))
    }
    async fn playback_provider_invocation(
        &self,
        _deadline: tokio::time::Instant,
        _cancel: tokio::sync::watch::Receiver<bool>,
        _trace: Option<TraceHandle>,
    ) -> Result<ProviderInvocation, String> {
        Ok(Box::new(NoArgs))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_interrupted_swap_is_recovered_and_a_rolled_back_release_is_quarantined() {
        let dir = std::env::temp_dir().join(format!("burrata-ytdlp-swap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (files, native) = (dir.join("files"), dir.join("native"));
        std::fs::create_dir_all(&native).unwrap();
        let manager = AndroidYtdlp::new(&files, &native);
        // Interrupted: only `previous` exists.
        std::fs::create_dir_all(manager.root.join("previous")).unwrap();
        std::fs::write(manager.root.join("previous/yt-dlp"), b"old").unwrap();
        manager.recover_interrupted_swap();
        assert!(manager.active().is_file());
        assert!(!manager.root.join("previous").exists());
        // Rolling back records the rejected hash.
        std::fs::write(manager.root.join("active/sha256"), "abc123").unwrap();
        std::fs::create_dir_all(manager.root.join("previous")).unwrap();
        std::fs::write(manager.root.join("previous/yt-dlp"), b"older").unwrap();
        manager.rollback().unwrap();
        assert_eq!(manager.rejected_hashes(), vec!["abc123".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn python_is_run_only_after_the_app_says_it_is_installed() {
        let dir = tempfile::tempdir().unwrap();
        let status = dir.path().join(PYTHON_STATUS_FILE);
        let later = tokio::time::Instant::now() + PYTHON_WAIT;
        // Left by an earlier start.
        std::fs::write(&status, "ready s0").unwrap();
        let wait = {
            let status = status.clone();
            tokio::spawn(async move { wait_for_status(&status, "s1", later).await })
        };
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert!(!wait.is_finished());
        std::fs::write(&status, "ready s1").unwrap();
        wait.await.unwrap().unwrap();
        std::fs::write(&status, "failed s1").unwrap();
        assert_eq!(
            wait_for_status(&status, "s1", later).await.unwrap_err(),
            PYTHON_MISSING
        );
        // Past the shared limit a caller gets its answer at once.
        std::fs::remove_file(&status).unwrap();
        let past = tokio::time::Instant::now();
        assert!(wait_for_status(&status, "s1", past).await.is_err());
    }

    #[tokio::test]
    async fn a_failed_python_install_leaves_the_installed_yt_dlp_alone() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = fixture(dir.path());
        let start = std::env::var(PYTHON_START_ENV).unwrap_or_default();
        let failed = format!("failed {start}");
        std::fs::write(dir.path().join(PYTHON_STATUS_FILE), failed).unwrap();
        Arc::get_mut(&mut m).unwrap().launch.python_status =
            Some(dir.path().join(PYTHON_STATUS_FILE));
        install(&m, "active", "exit 3");
        install(&m, "previous", "echo 2026.10.26");
        assert_eq!(m.health_check().await.unwrap_err(), PYTHON_MISSING);
        assert!(m.previous().is_file());
        assert!(m.rejected_hashes().is_empty());
    }

    #[test]
    fn version_check_rejects_dots_and_garbage() {
        assert!(is_release_version("2026.12.06"));
        assert!(is_release_version("2026.12.06.233141"));
        assert!(!is_release_version("........"));
        assert!(!is_release_version("26.12.6"));
        assert!(!is_release_version("2026.12.06 extra"));
    }

    #[test]
    fn parses_checksum_lines() {
        let sums = "AA11  yt-dlp_linux\nbb22 *yt-dlp\ncc33  yt-dlp.exe\n";
        assert_eq!(parse_sums(sums, "yt-dlp").as_deref(), Some("bb22"));
        assert_eq!(parse_sums(sums, "missing"), None);
    }

    /// Run a host script in place of the Android Python launcher while exercising the real probe.
    fn fixture(dir: &Path) -> Arc<AndroidYtdlp> {
        let root = dir.join("youtube-support");
        #[cfg(not(windows))]
        let launcher = PathBuf::from("/bin/sh");
        #[cfg(windows)]
        let launcher = {
            let launcher = dir.join("launcher.cmd");
            std::fs::write(
                &launcher,
                "@echo off\r\nif not exist \"%~1\" exit /b 2\r\ncall \"%~1.cmd\" %2\r\nexit /b %errorlevel%\r\n",
            )
            .unwrap();
            launcher
        };
        let launch = Launch {
            launcher,
            env: vec![],
            python_status: None,
        };
        Arc::new(AndroidYtdlp { root, launch })
    }

    fn install(manager: &AndroidYtdlp, slot: &str, body: &str) {
        let slot = manager.root.join(slot);
        std::fs::create_dir_all(&slot).unwrap();
        std::fs::write(slot.join("yt-dlp"), body).unwrap();
        #[cfg(windows)]
        {
            // The batch script follows its zipapp when the slot is promoted or rolled back.
            let body = match body {
                "exit 3" => "exit /b 3",
                body => body,
            };
            std::fs::write(slot.join("yt-dlp.cmd"), format!("@echo off\r\n{body}\r\n")).unwrap();
        }
    }

    #[tokio::test]
    async fn health_check_keeps_a_working_version() {
        let dir = tempfile::tempdir().unwrap();
        let m = fixture(dir.path());
        install(&m, "active", "echo 2026.12.06");
        // ensure_ca_bundle needs a system store; the host has none of the Android paths.
        std::fs::create_dir_all(m.root.join("cache")).unwrap();
        std::fs::write(m.root.join("cacert.pem"), "").unwrap();
        assert_eq!(m.health_check().await.unwrap(), "2026.12.06");
    }

    #[tokio::test]
    async fn health_check_rolls_back_a_broken_active_version() {
        let dir = tempfile::tempdir().unwrap();
        let m = fixture(dir.path());
        install(&m, "active", "exit 3");
        install(&m, "previous", "echo 2026.10.26");
        std::fs::create_dir_all(m.root.join("cache")).unwrap();
        std::fs::write(m.root.join("cacert.pem"), "").unwrap();
        assert_eq!(m.health_check().await.unwrap(), "2026.10.26");
        assert!(m.active().is_file());
        assert!(!m.previous().exists());
    }

    #[tokio::test]
    async fn probe_rejects_non_version_output() {
        let dir = tempfile::tempdir().unwrap();
        let m = fixture(dir.path());
        install(&m, "active", "echo hello");
        let error = m.probe(&m.active()).await.unwrap_err();
        assert!(error.starts_with("yt-dlp probe failed ("), "{error}");
    }

    #[test]
    fn wrap_matches_only_the_managed_zipapp_once_registered() {
        let launch = Launch {
            launcher: PathBuf::from("/native/libpylauncher.so"),
            env: vec![],
            python_status: None,
        };
        let _ = LAUNCH.set(launch);
        assert!(wrap(Path::new("/files/youtube-support/active/yt-dlp")).is_some());
        assert!(wrap(Path::new("/usr/bin/yt-dlp")).is_none());
        assert!(wrap(Path::new("/files/youtube-support/active/yt-dlp.exe")).is_none());
    }
}
