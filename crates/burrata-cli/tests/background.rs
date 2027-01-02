//! `burrata-cli start` and `stop` with the real programs on a made-up desktop
//! library. Needs `burrata-daemon` built beside the CLI, as in
//! `cargo test --workspace` or `-p burrata-daemon -p burrata-cli`.
use burrata_engine::profile_lock::{self, Owner};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::Duration,
};

struct Sandbox {
    home: tempfile::TempDir,
}

impl Sandbox {
    fn new() -> Self {
        Self {
            home: tempfile::tempdir().unwrap(),
        }
    }

    fn library(&self) -> PathBuf {
        self.home.path().join(if cfg!(target_os = "macos") {
            "Library/Application Support/org.burrata.discovery"
        } else {
            "org.burrata.discovery"
        })
    }

    /// A desktop library as an app leaves it; `recorded` is the version it notes.
    fn made_by_app(&self, recorded: Option<&str>) -> PathBuf {
        let dir = self.library();
        fs::create_dir_all(&dir).unwrap();
        let store = burrata_engine::storage_open::open_store(&dir.join("burrata.sqlite")).unwrap();
        store
            .save_playback_checkpoint_and_engine(None, None, Some(&serde_json::json!("native")))
            .unwrap();
        if let Some(version) = recorded {
            profile_lock::record_app(&store, version).unwrap();
        }
        drop(store);
        fs::write(dir.join(".burrata-profile.lock"), b"").unwrap();
        dir
    }

    fn cli(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_burrata-cli"))
            .args(args)
            .env("HOME", self.home.path())
            .env("XDG_DATA_HOME", self.home.path())
            .env("APPDATA", self.home.path())
            .env("LOCALAPPDATA", self.home.path())
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent")
            .env_remove("BURRATA_DATA_DIR")
            .stdin(Stdio::null())
            // Returning at all shows the daemon did not keep these pipes.
            .output()
            .unwrap()
    }
}

/// A failed test must not leave a daemon behind.
impl Drop for Sandbox {
    fn drop(&mut self) {
        if self.library().is_dir() {
            let _ = self.cli(&["stop"]);
        }
    }
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// Without the lock's own files: a start takes the lock before it opens a database.
fn contents(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fs::read_dir(dir)
        .unwrap()
        .flatten()
        .filter(|entry| {
            ![
                ".burrata-profile.lock",
                "daemon.lock",
                ".burrata-owner.json",
            ]
            .iter()
            .any(|name| entry.file_name() == *name)
        })
        .map(|entry| (entry.path(), fs::read(entry.path()).unwrap()))
        .collect()
}

#[test]
fn start_never_creates_a_library() {
    let sandbox = Sandbox::new();
    let output = sandbox.cli(&["start", "--no-audio"]);
    assert!(!output.status.success());
    assert!(
        text(&output).contains("no Burrata library"),
        "{}",
        text(&output)
    );
    assert!(!sandbox.library().exists());
}

#[test]
fn start_on_an_older_apps_library_refuses_and_changes_nothing() {
    let sandbox = Sandbox::new();
    let dir = sandbox.made_by_app(None);
    let before = contents(&dir);
    let output = sandbox.cli(&["start", "--no-audio"]);
    assert!(!output.status.success());
    assert!(
        text(&output).contains("open the Burrata app"),
        "{}",
        text(&output)
    );
    assert_eq!(contents(&dir), before);
}

#[test]
fn start_runs_one_daemon_on_the_library_until_stop() {
    let daemon = Path::new(env!("CARGO_BIN_EXE_burrata-cli"))
        .with_file_name(format!("burrata-daemon{}", std::env::consts::EXE_SUFFIX));
    assert!(daemon.is_file(), "build burrata-daemon first: {daemon:?}");
    let sandbox = Sandbox::new();
    let dir = sandbox.made_by_app(Some(env!("BURRATA_APP_VERSION")));

    let started = sandbox.cli(&["start", "--no-audio"]);
    assert!(started.status.success(), "{}", text(&started));
    assert!(profile_lock::acquire_within(&dir, Owner::App, Duration::ZERO).is_err());
    let again = sandbox.cli(&["start", "--no-audio"]);
    assert!(text(&again).contains("already running"), "{}", text(&again));
    assert!(dir.join("automation.json").exists());
    let tools = sandbox.cli(&["tools"]);
    assert!(tools.status.success(), "{}", text(&tools));

    let stopped = sandbox.cli(&["stop"]);
    assert!(stopped.status.success(), "{}", text(&stopped));
    profile_lock::acquire_within(&dir, Owner::App, Duration::from_secs(10)).unwrap();
    // The token ended with the process, and a clean stop takes its file away.
    assert!(!dir.join("automation.json").exists());
    assert!(text(&sandbox.cli(&["stop"])).contains("not running"));
}
