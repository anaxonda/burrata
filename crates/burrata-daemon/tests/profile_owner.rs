//! One owner of a profile, with real processes on made-up profiles
//! (`docs/specs/profile-ownership.md`). Runs on Linux, Windows and macOS.
//!
//! Older versions are stood in for by the one lock file each of them takes:
//! apps (0.1.67 on) `.burrata-profile.lock`, daemons and 0.1.68 sharing
//! `daemon.lock`.
use burrata_engine::profile_lock::{self, Owner};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const FIXTURE: &str = "BURRATA_LOCK_FIXTURE";
const OLD_APP: &str = ".burrata-profile.lock";
const OLD_DAEMON: &str = "daemon.lock";

/// A home of its own: the desktop library of every platform lies inside it.
struct Sandbox {
    home: tempfile::TempDir,
}

impl Sandbox {
    fn new() -> Self {
        Self {
            home: tempfile::tempdir().unwrap(),
        }
    }

    fn profile(&self, name: &str) -> PathBuf {
        let path = self.home.path().join(name);
        fs::create_dir_all(&path).unwrap();
        path
    }

    /// Where this sandbox's desktop app would keep its library.
    fn desktop(&self) -> PathBuf {
        self.profile(if cfg!(target_os = "macos") {
            "Library/Application Support/org.burrata.discovery"
        } else {
            "org.burrata.discovery"
        })
    }

    fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        command
            .env("HOME", self.home.path())
            .env("XDG_DATA_HOME", self.home.path())
            .env("APPDATA", self.home.path())
            .env("LOCALAPPDATA", self.home.path())
            // No test reaches the person's keyring.
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent")
            .env_remove("BURRATA_DATA_DIR");
        command
    }

    fn daemon(&self, dir: &Path) -> Command {
        let mut command = self.command(Path::new(env!("CARGO_BIN_EXE_burrata-daemon")));
        command
            .arg("--data-dir")
            .arg(dir)
            .args(["--listen", "127.0.0.1:0", "--no-speakers"])
            .arg("--secrets-file")
            .arg(dir.join("credentials.enc"))
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        command
    }

    /// Start a daemon and wait until it serves.
    fn running_daemon(&self, dir: &Path) -> Running {
        let _ = fs::remove_file(dir.join("automation.json"));
        let log = dir.join("test-daemon.log");
        let child = self
            .daemon(dir)
            .stderr(File::create(&log).unwrap())
            .spawn()
            .unwrap();
        let mut running = Running(child);
        wait_for(&mut running.0, &dir.join("automation.json"), &log);
        running
    }

    /// A daemon that must refuse: its message.
    fn refused_daemon(&self, dir: &Path) -> String {
        let mut child = Running(self.daemon(dir).stderr(Stdio::piped()).spawn().unwrap());
        let deadline = Instant::now() + Duration::from_secs(60);
        let status = loop {
            if let Some(status) = child.0.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < deadline, "the daemon was not refused");
            std::thread::sleep(Duration::from_millis(50));
        };
        assert_eq!(status.code(), Some(1));
        let mut message = String::new();
        child
            .0
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut message)
            .unwrap();
        message
    }

    /// Another process holding a lock: `app`, or one old lock file's name.
    fn holder(&self, dir: &Path, what: &str) -> Running {
        let ready = dir.join("holder-ready");
        let _ = fs::remove_file(&ready);
        let child = self
            .command(&std::env::current_exe().unwrap())
            .args(["--exact", "lock_holder_fixture", "--nocapture"])
            .env(FIXTURE, what)
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let mut running = Running(child);
        wait_for(&mut running.0, &ready, &ready);
        running
    }
}

/// Killed when dropped, which is also how a test crashes it.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_for(child: &mut Child, file: &Path, log: &Path) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !file.exists() {
        let text = || fs::read_to_string(log).unwrap_or_default();
        if let Some(status) = child.try_wait().unwrap() {
            panic!("exited early: {status}: {}", text());
        }
        assert!(Instant::now() < deadline, "not ready: {}", text());
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Not a test by itself: the body of [`Sandbox::holder`].
#[test]
fn lock_holder_fixture() {
    let Ok(what) = std::env::var(FIXTURE) else {
        return;
    };
    let dir = std::env::current_dir().unwrap();
    let mut app = None;
    let mut old = None;
    if what == "app" {
        app = Some(profile_lock::acquire(&dir, Owner::App).unwrap());
    } else {
        // Exactly what 0.1.67 and 0.1.68 do.
        let file = open_lock(&dir, &what);
        file.try_lock().unwrap();
        old = Some(file);
    }
    File::create(dir.join("holder-ready"))
        .unwrap()
        .write_all(b"ready")
        .unwrap();
    std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink()).unwrap();
    drop((app, old));
}

fn open_lock(dir: &Path, name: &str) -> File {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(name))
        .unwrap()
}

/// Whether an old program that knows only `name` could start now.
fn old_program_can_start(dir: &Path, name: &str) -> bool {
    let file = open_lock(dir, name);
    let free = file.try_lock().is_ok();
    if free {
        file.unlock().unwrap();
    }
    free
}

#[test]
fn a_daemon_keeps_every_other_owner_out_until_it_dies() {
    let sandbox = Sandbox::new();
    let dir = sandbox.profile("server");
    let first = sandbox.running_daemon(&dir);

    assert!(sandbox.refused_daemon(&dir).contains("already uses"));
    // Old app and old daemon fail on their own lock.
    assert!(!old_program_can_start(&dir, OLD_APP));
    assert!(!old_program_can_start(&dir, OLD_DAEMON));
    // A new app is refused and told it is a background program.
    match profile_lock::acquire_within(&dir, Owner::App, Duration::from_millis(200)) {
        Err(profile_lock::LockError::Busy { holder, .. }) => {
            assert_eq!(holder, Some(Owner::Server))
        }
        other => panic!("{other:?}"),
    }
    assert!(burrata_daemon::embedded::offline_guest_defaults(
        &dir,
        "get_guest_access",
        &serde_json::json!({})
    )
    .is_err());

    // Killed, not asked to stop: the system releases the locks.
    drop(first);
    let _second = sandbox.running_daemon(&dir);
}

#[test]
fn a_running_app_keeps_daemons_out_and_a_crash_lets_them_in() {
    let sandbox = Sandbox::new();
    let dir = sandbox.profile("server");
    let app = sandbox.holder(&dir, "app");
    let message = sandbox.refused_daemon(&dir);
    assert!(
        message.contains("the Burrata app already uses"),
        "{message}"
    );
    assert!(!dir.join("burrata.sqlite").exists(), "nothing was opened");
    // A second app is refused too.
    assert!(profile_lock::acquire_within(&dir, Owner::App, Duration::from_millis(200)).is_err());
    // The device commands do not edit under a running app.
    let token = sandbox
        .command(Path::new(env!("CARGO_BIN_EXE_burrata-daemon")))
        .arg("--data-dir")
        .arg(&dir)
        .args(["token", "list"])
        .output()
        .unwrap();
    assert!(!token.status.success());
    assert!(String::from_utf8_lossy(&token.stderr).contains("the Burrata app"));

    drop(app);
    let _daemon = sandbox.running_daemon(&dir);
}

#[test]
fn an_old_version_already_running_keeps_the_new_programs_out() {
    for old in [OLD_APP, OLD_DAEMON] {
        let sandbox = Sandbox::new();
        let dir = sandbox.profile("server");
        // A restore an app has staged waits for an owner.
        let staged = dir.join(".burrata-pending-restore.json");
        fs::write(&staged, b"made up").unwrap();
        let _old = sandbox.holder(&dir, old);
        assert!(
            sandbox.refused_daemon(&dir).contains("already uses"),
            "{old}"
        );
        assert!(profile_lock::acquire_within(&dir, Owner::App, Duration::ZERO).is_err());
        assert_eq!(fs::read(&staged).unwrap(), b"made up");
        assert!(!dir.join("burrata.sqlite").exists());
        assert!(!dir.join("tmp").exists());
    }
}

#[test]
fn the_apps_own_sharing_does_not_lock_itself_out() {
    let sandbox = Sandbox::new();
    let dir = sandbox.profile("app");
    let _app = profile_lock::acquire(&dir, Owner::App).unwrap();
    burrata_daemon::embedded::offline_guest_defaults(
        &dir,
        "get_guest_access",
        &serde_json::json!({}),
    )
    .unwrap();
    assert!(!old_program_can_start(&dir, OLD_DAEMON), "still held");
}

/// Every file under `dir` with its bytes, but for the daemon's lock file: a start takes the
/// lock before it opens a database, even one it then refuses.
fn contents(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut found = std::collections::BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap().flatten() {
        if entry.file_type().unwrap().is_dir() {
            found.extend(contents(&entry.path()));
        } else if entry.file_name() != OLD_DAEMON {
            found.insert(entry.path(), fs::read(entry.path()).unwrap());
        }
    }
    found
}

/// An old app's library somewhere else (`BURRATA_APP_DATA`) is recognised by its lock file.
#[test]
fn an_old_apps_library_elsewhere_is_not_opened_either() {
    let sandbox = Sandbox::new();
    let dir = sandbox.profile("moved-library");
    drop(burrata_engine::storage_open::open_store(&dir.join("burrata.sqlite")).unwrap());
    open_lock(&dir, OLD_APP);
    let before = contents(&dir);
    assert!(sandbox
        .refused_daemon(&dir)
        .contains("open the Burrata app"));
    assert_eq!(contents(&dir), before);
}

/// `POST /automation/quit` on a daemon that accepts it, over a real socket.
#[test]
fn quitting_takes_the_full_token_and_no_web_page() {
    let sandbox = Sandbox::new();
    let dir = sandbox.profile("server");
    let log = dir.join("test-daemon.log");
    let child = sandbox
        .daemon(&dir)
        .args(["--quit-when-idle", "600"])
        .stderr(File::create(&log).unwrap())
        .spawn()
        .unwrap();
    let mut daemon = Running(child);
    wait_for(&mut daemon.0, &dir.join("automation.json"), &log);
    let read = |name: &str| -> (String, String) {
        let value: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join(name)).unwrap()).unwrap();
        let url = value["url"].as_str().unwrap();
        let address = url
            .strip_prefix("http://")
            .unwrap()
            .split('/')
            .next()
            .unwrap();
        (
            address.to_owned(),
            value["token"].as_str().unwrap().to_owned(),
        )
    };
    let (address, full) = read("automation.json");
    let (_, read_only) = read("automation-read.json");
    let post = |host: &str, extra: &str| -> String {
        let mut socket = std::net::TcpStream::connect(&address).unwrap();
        write!(
            socket,
            "POST /automation/quit HTTP/1.1\r\nHost: {host}\r\n{extra}Content-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut reply = String::new();
        socket.read_to_string(&mut reply).unwrap();
        reply.split_whitespace().nth(1).unwrap().to_owned()
    };
    let bearer = |token: &str| format!("Authorization: Bearer {token}\r\n");
    // A foreign Host is already turned away (421) before the route is reached.
    let refused =
        |status: String| assert!(["401", "403", "421"].contains(&status.as_str()), "{status}");
    refused(post(&address, ""));
    refused(post(&address, &bearer(&read_only)));
    refused(post(
        &address,
        &format!("{}Origin: http://evil.example\r\n", bearer(&full)),
    ));
    refused(post("evil.example", &bearer(&full)));
    assert!(daemon.0.try_wait().unwrap().is_none(), "still running");
    assert_eq!(post(&address, &bearer(&full)), "202");
    let deadline = Instant::now() + Duration::from_secs(60);
    while daemon.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "did not quit");
        std::thread::sleep(Duration::from_millis(50));
    }
    profile_lock::acquire_within(&dir, Owner::App, Duration::ZERO).unwrap();
}

/// What an app of `version` writes once it has opened the library.
fn note_app(dir: &Path, version: &str) {
    let store = burrata_engine::storage_open::open_store(&dir.join("burrata.sqlite")).unwrap();
    profile_lock::record_app(&store, version).unwrap();
}

/// A 0.1.67 or 0.1.68 library, then the upgrade: the daemon waits for the new app.
#[test]
fn the_desktop_library_is_opened_only_after_an_app_as_new_has_opened_it() {
    let sandbox = Sandbox::new();
    let dir = sandbox.desktop();
    // What an old app leaves behind: its databases and its lock file, no record.
    let store = burrata_engine::storage_open::open_store(&dir.join("burrata.sqlite")).unwrap();
    drop(store);
    open_lock(&dir, OLD_APP);
    let refused = sandbox.refused_daemon(&dir);
    assert!(refused.contains("open the Burrata app"), "{refused}");

    // A daemon started first leaves every byte as it was: no lock file, no log, no folder.
    let before = contents(&dir);
    sandbox.refused_daemon(&dir);
    assert_eq!(contents(&dir), before);
    assert_eq!(before.len(), 2, "the library and the old app's lock file");

    let version = burrata_daemon::version::server_info().app_version;
    note_app(&dir, "0.1.67");
    assert!(sandbox
        .refused_daemon(&dir)
        .contains("open the Burrata app"));

    // The new app has opened it, but not yet moved the old browser queue.
    note_app(&dir, &version);
    assert!(sandbox
        .refused_daemon(&dir)
        .contains("has not finished moving"));

    let store = burrata_engine::storage_open::open_store(&dir.join("burrata.sqlite")).unwrap();
    store
        .save_playback_checkpoint_and_engine(None, None, Some(&serde_json::json!("native")))
        .unwrap();
    drop(store);

    let journal = dir.join(".burrata-factory-reset.json");
    burrata_engine::factory_reset::stage(&dir, &[]).unwrap();
    assert!(sandbox.refused_daemon(&dir).contains("factory reset"));
    fs::remove_file(journal).unwrap();

    // Nor does it apply a restore that waits, or set a music folder.
    let waiting = dir.join(".burrata-pending-restore.json");
    fs::write(&waiting, b"{}").unwrap();
    assert!(sandbox.refused_daemon(&dir).contains("restore is waiting"));
    fs::remove_file(waiting).unwrap();

    let running = sandbox.running_daemon(&dir);
    let store = burrata_engine::storage_open::open_store(&dir.join("burrata.sqlite")).unwrap();
    assert_eq!(store.settings().unwrap().music_directory, "");
    drop(store);
    drop(running);
}

/// An automatic backup made without the app lacks the window's preferences, and keeping only the
/// newest few would in time delete every complete one.
#[tokio::test]
async fn no_automatic_backups_run_on_the_apps_library() {
    let dir = tempfile::tempdir().unwrap();
    for (name, app) in [("apps", true), ("servers", false)] {
        let data = dir.path().join(name);
        fs::create_dir_all(&data).unwrap();
        let store = burrata_engine::storage_open::open_store(&data.join("burrata.sqlite")).unwrap();
        store
            .save_playback_checkpoint_and_engine(None, None, Some(&serde_json::json!("native")))
            .unwrap();
        if app {
            let version = burrata_daemon::version::server_info().app_version;
            profile_lock::record_app(&store, &version).unwrap();
        }
        drop(store);
        let mut config = burrata_daemon::DaemonConfig::new(data);
        config.listen = "127.0.0.1:0".parse().unwrap();
        config.start_playback = false;
        config.server_library_claimed = !app;
        // Never this computer's keyring.
        config.secrets_file = Some(dir.path().join(format!("{name}.enc")));
        let running = burrata_daemon::start(config).await.unwrap();
        let backups = running.service.ctx.backups.as_ref().unwrap();
        assert_eq!(backups.manager.scheduling(), !app, "{name}");
        running.shutdown().await;
    }
}

/// A start that cannot listen must not have begun any work on the library.
#[tokio::test]
async fn a_port_in_use_fails_before_the_library_is_touched() {
    let dir = tempfile::tempdir().unwrap();
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut config = burrata_daemon::DaemonConfig::new(dir.path().to_path_buf());
    config.listen = taken.local_addr().unwrap();
    config.start_playback = false;
    config.secrets_file = Some(dir.path().join("secrets.enc"));
    assert!(burrata_daemon::start(config)
        .await
        .is_err_and(|error| error.contains("cannot listen")));
    assert!(!dir.path().join("burrata.sqlite").exists());
}

/// A staged factory reset keeps its backup reservation and the library frozen: stopping must not
/// wait for either, and a server's next start finishes the reset.
#[tokio::test]
async fn a_server_stops_after_a_factory_reset_and_finishes_it_at_the_next_start() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("server");
    let config = || {
        let mut config = burrata_daemon::DaemonConfig::new(data.clone());
        config.listen = "127.0.0.1:0".parse().unwrap();
        config.start_playback = false;
        config.secrets_file = Some(dir.path().join("secrets.enc"));
        config
    };
    let running = burrata_daemon::start(config()).await.unwrap();
    let ctx = &running.service.ctx;
    ctx.store
        .set_json_preference("kept.until.reset", &serde_json::json!(true))
        .unwrap();
    let permit = ctx.store.try_restore_permit().unwrap();
    ctx.backups
        .as_ref()
        .unwrap()
        .manager
        .stage_factory_reset(&[])
        .unwrap();
    std::mem::forget(permit);
    let stopped = tokio::time::timeout(Duration::from_secs(30), running.shutdown()).await;
    assert_eq!(stopped, Ok(true));

    let next = burrata_daemon::start(config()).await.unwrap();
    assert!(!burrata_engine::factory_reset::pending(&data).unwrap());
    assert!(next
        .service
        .ctx
        .store
        .get_json_preference("kept.until.reset")
        .unwrap()
        .is_none());
    assert!(next.shutdown().await);
}

/// What a program learns from a left-over file must be of no use to it.
#[tokio::test]
async fn the_token_is_new_at_every_start_and_the_file_goes_with_a_clean_stop() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("server");
    let file = data.join("automation.json");
    let mut seen = Vec::new();
    for _ in 0..2 {
        let mut config = burrata_daemon::DaemonConfig::new(data.clone());
        config.listen = "127.0.0.1:0".parse().unwrap();
        config.start_playback = false;
        config.secrets_file = Some(dir.path().join("secrets.enc"));
        let running = burrata_daemon::start(config).await.unwrap();
        let written: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(written["identity"], "server");
        assert_eq!(written["pid"], std::process::id());
        let token = written["token"].as_str().unwrap().to_owned();
        assert!(token.len() >= 64);
        seen.push(token);
        running.shutdown().await;
        assert!(!file.exists());
    }
    assert_ne!(seen[0], seen[1]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_that_fails_late_leaves_the_library_free_for_the_next_one() {
    struct NoFolders;
    impl burrata_service::saf_library::SafLibraryHost for NoFolders {
        fn folders(&self) -> Result<Vec<burrata_service::saf_library::SafFolder>, String> {
            Ok(Vec::new())
        }
        fn scan(&self, _: &str) -> Result<Vec<burrata_service::saf_library::SafAudio>, String> {
            Ok(Vec::new())
        }
        fn remove(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn delete(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn open(&self, _: &str) -> Result<File, String> {
            Err("none".into())
        }
    }
    // As on Android, where the process keeps a way to open granted folders.
    burrata_service::saf_library::set_host(std::sync::Arc::new(NoFolders));
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let blocked = dir.path().join("not-a-folder");
    fs::write(&blocked, b"").unwrap();
    let config = |music: PathBuf| {
        let mut config = burrata_daemon::DaemonConfig::new(data.clone());
        config.use_memory_credentials();
        config.start_playback = false;
        config.default_music_directory = Some(music);
        config
    };
    assert!(burrata_daemon::start(config(blocked)).await.is_err());
    let running = burrata_daemon::start(config(dir.path().join("music")))
        .await
        .expect("a second start in the same process");
    running.shutdown().await;
}

/// Import, reset, restart: nothing of a player's own sign-in is left to use.
#[tokio::test]
async fn a_factory_reset_removes_the_players_own_sign_ins() {
    use burrata_providers::connections::{CredentialStore, MemoryCredentialStore};
    const ENTRY: &str = "provider-session/spotify:31abc";
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("server");
    let keyring = MemoryCredentialStore::new();
    let config = || {
        let mut config = burrata_daemon::DaemonConfig::new(data.clone());
        config.listen = "127.0.0.1:0".parse().unwrap();
        config.start_playback = false;
        config.credentials = Some(keyring.clone());
        config
    };
    let running = burrata_daemon::start(config()).await.unwrap();
    keyring.set(ENTRY, "sp_dc=1").unwrap();
    std::fs::write(
        data.join("provider-session.json"),
        br#"{"sessionId":"0123456789abcdef","accounts":{"spotify":{"accountId":"31abc","revision":1}}}"#,
    )
    .unwrap();
    let ctx = &running.service.ctx;
    let permit = ctx.store.try_restore_permit().unwrap();
    ctx.backups
        .as_ref()
        .unwrap()
        .manager
        .stage_factory_reset(&[])
        .unwrap();
    std::mem::forget(permit);
    assert!(running.shutdown().await);

    let next = burrata_daemon::start(config()).await.unwrap();
    // Says why, should an entry stay: a reset that was refused leaves its reason here.
    let marker = std::fs::read_to_string(data.join(".burrata-factory-reset.json"));
    assert_eq!(
        keyring.get(ENTRY).unwrap(),
        None,
        "reset marker: {marker:?}"
    );
    assert!(!data.join("provider-session.json").exists());
    assert!(next.shutdown().await);
}
