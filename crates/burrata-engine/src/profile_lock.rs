//! One owner of a profile (`docs/specs/profile-ownership.md`).
//!
//! Every program that opens a profile's databases holds this for its lifetime.
//! It is two OS file locks, because older versions know only one of them each:
//! the app's [`APP_LOCK_FILE`] and the daemon's [`SERVER_LOCK_FILE`].
use burrata_core::safe_file;
use burrata_store::inspect::{self, IDENTITY_KEY};
use burrata_store::storage::Store;
use std::{
    fs::{self, File, TryLockError},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, Weak,
    },
    time::{Duration, Instant},
};

/// Taken by every desktop app since 0.1.67.
pub const APP_LOCK_FILE: &str = ".burrata-profile.lock";
/// Taken by every daemon, and by an app of 0.1.68 while it shares.
pub const SERVER_LOCK_FILE: &str = "daemon.lock";
/// Who holds the locks: chooses a message and a wait, never exclusion. Lock
/// files themselves cannot be read by another process on Windows.
const OWNER_FILE: &str = ".burrata-owner.json";
const LIBRARY_FILE: &str = "burrata.sqlite";

/// A restarting app starts its successor before it has exited.
const APP_WAIT: Duration = Duration::from_secs(30);
/// A background player that is only quitting lets go within this.
const APP_WAIT_FOR_SERVER: Duration = Duration::from_secs(5);
/// A child being started can keep a released lock for a moment.
const SERVER_WAIT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    App,
    Server,
}

impl Owner {
    fn name(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Server => "server",
        }
    }
}

#[derive(Debug)]
pub enum LockError {
    /// Another owner has the profile; `holder` is unknown for older versions.
    Busy {
        dir: PathBuf,
        holder: Option<Owner>,
    },
    Io(String),
}

impl std::fmt::Display for LockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy { dir, holder } => {
                let who = match holder {
                    Some(Owner::App) => "the Burrata app",
                    Some(Owner::Server) => "another burrata-daemon",
                    None => "another Burrata program",
                };
                write!(f, "{who} already uses {}", dir.display())
            }
            Self::Io(message) => f.write_str(message),
        }
    }
}

/// The exclusive claim on a profile, released on drop or when the process dies.
#[derive(Debug)]
pub struct ProfileLock {
    dir: PathBuf,
    owner: Owner,
    files: [File; 2],
    /// The server that took it has stopped; only its workers still hold it.
    retired: AtomicBool,
}

impl ProfileLock {
    /// Say who holds the profile. Nobody listens for one that was free, so what an ended
    /// process left is stale.
    pub fn announce(&self) {
        for name in ["automation.json", "automation-read.json"] {
            let _ = fs::remove_file(self.dir.join(name));
        }
        let _ = safe_file::replace(
            &self.dir.join(OWNER_FILE),
            format!("{{\"owner\":\"{}\"}}", self.owner.name()).as_bytes(),
        );
    }

    pub fn owner(&self) -> Owner {
        self.owner
    }

    /// A server stopped. What still holds the lock keeps other programs out, but a server
    /// started later in this process may take it over.
    pub fn retire(&self) {
        self.retired.store(true, Ordering::Release);
    }
}

impl Drop for ProfileLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.dir.join(OWNER_FILE));
        // Closing is not enough: a child being started holds a copy of the
        // handle until it has replaced itself. Unlocking releases every copy.
        for file in self.files.iter().rev() {
            let _ = file.unlock();
        }
    }
}

/// The app's lock in this process, so that its own sharing can join it.
static APP_HELD: Mutex<Vec<Weak<ProfileLock>>> = Mutex::new(Vec::new());

/// Server locks of this process, for [`ProfileLock::retire`].
static SERVER_HELD: Mutex<Vec<Weak<ProfileLock>>> = Mutex::new(Vec::new());

fn held(
    list: &'static Mutex<Vec<Weak<ProfileLock>>>,
) -> std::sync::MutexGuard<'static, Vec<Weak<ProfileLock>>> {
    list.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Take the profile for the lifetime of the returned lock.
pub fn acquire(dir: &Path, owner: Owner) -> Result<Arc<ProfileLock>, LockError> {
    let wait = match owner {
        Owner::App => APP_WAIT,
        Owner::Server => SERVER_WAIT,
    };
    acquire_within(dir, owner, wait)
}

/// For a server part running inside a host: the app's own lock when this
/// process holds it for `dir`, else a server's.
pub fn join(dir: &Path) -> Result<Arc<ProfileLock>, LockError> {
    let canonical = canonical(dir)?;
    let held = held(&APP_HELD)
        .iter()
        .filter_map(Weak::upgrade)
        .find(|lock| lock.dir == canonical);
    match held {
        Some(lock) => Ok(lock),
        None => acquire(&canonical, Owner::Server),
    }
}

/// [`acquire`] for a server that may yet find the library is not its to open: nothing but the
/// lock files is written or removed until [`ProfileLock::announce`].
pub fn acquire_unannounced(dir: &Path) -> Result<Arc<ProfileLock>, LockError> {
    take(dir, Owner::Server, SERVER_WAIT)
}

/// [`acquire`] with an explicit wait (tests).
pub fn acquire_within(
    dir: &Path,
    owner: Owner,
    wait: Duration,
) -> Result<Arc<ProfileLock>, LockError> {
    let lock = take(dir, owner, wait)?;
    lock.announce();
    Ok(lock)
}

fn take(dir: &Path, owner: Owner, wait: Duration) -> Result<Arc<ProfileLock>, LockError> {
    let dir = canonical(dir)?;
    if owner == Owner::Server {
        let stopped = held(&SERVER_HELD)
            .iter()
            .filter_map(Weak::upgrade)
            .find(|lock| {
                lock.dir == dir
                    && lock
                        .retired
                        .compare_exchange(true, false, Ordering::AcqRel, Ordering::Acquire)
                        .is_ok()
            });
        if let Some(lock) = stopped {
            return Ok(lock);
        }
    }
    let open = |name: &str| {
        safe_file::open_lock(&dir.join(name))
            .map_err(|error| LockError::Io(format!("cannot open the lock file {name}: {error}")))
    };
    let (app, server) = (open(APP_LOCK_FILE)?, open(SERVER_LOCK_FILE)?);
    let started = Instant::now();
    loop {
        let holder = match try_both(&app, &server)? {
            Attempt::Held => break,
            Attempt::AppBusy => holder(&dir),
            // The app's file was free: only a daemon holds this one alone.
            Attempt::ServerBusy => Some(Owner::Server),
        };
        let wait = match (owner, holder) {
            (Owner::App, Some(Owner::Server)) => wait.min(APP_WAIT_FOR_SERVER),
            _ => wait,
        };
        if started.elapsed() >= wait {
            return Err(LockError::Busy { dir, holder });
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let lock = Arc::new(ProfileLock {
        dir,
        owner,
        files: [app, server],
        retired: AtomicBool::new(false),
    });
    {
        let mut locks = held(match owner {
            Owner::App => &APP_HELD,
            Owner::Server => &SERVER_HELD,
        });
        locks.retain(|lock| lock.strong_count() > 0);
        locks.push(Arc::downgrade(&lock));
    }
    Ok(lock)
}

enum Attempt {
    Held,
    AppBusy,
    ServerBusy,
}

/// Both locks, or neither: nothing waits while it holds one.
fn try_both(app: &File, server: &File) -> Result<Attempt, LockError> {
    let attempt = |file: &File| match file.try_lock() {
        Ok(()) => Ok(true),
        Err(TryLockError::WouldBlock) => Ok(false),
        Err(TryLockError::Error(error)) => {
            Err(LockError::Io(format!("cannot lock the profile: {error}")))
        }
    };
    if !attempt(app)? {
        return Ok(Attempt::AppBusy);
    }
    let second = attempt(server);
    if !matches!(second, Ok(true)) {
        let _ = app.unlock();
    }
    Ok(if second? {
        Attempt::Held
    } else {
        Attempt::ServerBusy
    })
}

fn canonical(dir: &Path) -> Result<PathBuf, LockError> {
    fs::canonicalize(dir)
        .map_err(|error| LockError::Io(format!("cannot resolve {}: {error}", dir.display())))
}

/// What the current holder said it is (only meaningful while the lock is busy).
pub fn holder(dir: &Path) -> Option<Owner> {
    match read_field(&dir.join(OWNER_FILE), "owner")?.as_str() {
        "app" => Some(Owner::App),
        "server" => Some(Owner::Server),
        _ => None,
    }
}

fn read_field(path: &Path, field: &str) -> Option<String> {
    let bytes = burrata_core::safe_file::read_bounded(path, 4 * 1024).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    value.get(field)?.as_str().map(str::to_owned)
}

/// Whose library a data directory holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Library {
    /// A server's own (or not there yet).
    Server,
    /// The desktop app's, found fit for a server to open.
    Desktop,
}

/// The app notes, once the database is open, that it is its own and which version opened it.
pub fn record_app(store: &Store, version: &str) -> Result<(), String> {
    record(
        store,
        serde_json::json!({"owner": "app", "version": version}),
    )
}

/// A server notes that a database is its own.
pub fn record_server(store: &Store) -> Result<(), String> {
    record(store, serde_json::json!({"owner": "server"}))
}

fn record(store: &Store, identity: serde_json::Value) -> Result<(), String> {
    if store.get_json_preference(IDENTITY_KEY)?.as_ref() == Some(&identity) {
        return Ok(());
    }
    store.set_json_preference(IDENTITY_KEY, &identity)
}

/// Where the desktop app keeps its library unless told otherwise.
pub fn default_desktop_dir() -> Option<PathBuf> {
    if cfg!(target_os = "android") {
        return None;
    }
    let base = if cfg!(target_os = "macos") {
        PathBuf::from(std::env::var_os("HOME")?).join("Library/Application Support")
    } else if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA")?)
    } else {
        match std::env::var_os("XDG_DATA_HOME").filter(|value| !value.is_empty()) {
            Some(value) => PathBuf::from(value),
            None => PathBuf::from(std::env::var_os("HOME")?).join(".local/share"),
        }
    };
    Some(base.join("org.burrata.discovery"))
}

/// Whose library `dir` is, and whether a server of version `own` may open it. A server must
/// never upgrade the desktop library's database under an older app. This only reads, so a
/// refused start changes nothing. `claimed`: the caller says it is a server's library.
pub fn examine(dir: &Path, own: &str, claimed: bool) -> Result<Library, String> {
    examine_as(dir, own, claimed, Duties::default())
}

/// What the server asking may do for the app on the app's library. Nothing by default.
#[derive(Debug, Clone, Copy, Default)]
pub struct Duties {
    /// It uses the app's keyring, so it can carry out a staged reset or restore completely.
    pub finishes: bool,
    /// It is the player the app started for its own window: it upgrades the library as the
    /// app does, and the window moves an old play queue over.
    pub own_window: bool,
}

const NEWER: &str = "A newer Burrata has used this library. Update Burrata to open it.";

/// [`examine`] for a server with [`Duties`] on the app's library.
pub fn examine_as(dir: &Path, own: &str, claimed: bool, duties: Duties) -> Result<Library, String> {
    if !dir.try_exists().map_err(|error| error.to_string())? {
        return Ok(Library::Server);
    }
    // A relative path would name another file in the read-only address.
    let dir = &fs::canonicalize(dir).map_err(|error| error.to_string())?;
    let default = default_desktop_dir().and_then(|dir| fs::canonicalize(dir).ok());
    let default = default.as_ref() == Some(dir);
    let database = dir.join(LIBRARY_FILE);
    let read = inspect::inspect(&database);
    // A restore or factory reset cut short may have moved the database that says whose
    // this is, and may have left only part of one in its place.
    let moved = interrupted_databases(dir)?;
    let set_aside: Vec<_> = moved
        .iter()
        .filter_map(|database| inspect::inspect(database).ok().flatten())
        .collect();
    let facts = match read {
        Ok(facts) => facts,
        Err(_) if !set_aside.is_empty() => None,
        Err(error) => return Err(error),
    };
    // Asked before anything pending is carried out, whoever's library it is: this version
    // must know every database involved.
    let latest = burrata_store::reader_versions::latest_library_schema();
    if facts
        .iter()
        .chain(&set_aside)
        .any(|facts| facts.schema > latest)
    {
        return Err(NEWER.into());
    }
    let mut identity = facts.as_ref().and_then(|facts| facts.identity.clone());
    if identity.is_none() {
        identity = set_aside.iter().find_map(|facts| facts.identity.clone());
    }
    let owner = identity
        .as_ref()
        .and_then(|identity| identity.get("owner"))
        .and_then(serde_json::Value::as_str);
    let server = !default
        && match owner {
            Some(owner) => owner == "server",
            // A database that says nothing is anybody's: someone has to claim it. The app's
            // own player takes it as the app's.
            None => !duties.own_window && (claimed || (facts.is_none() && moved.is_empty())),
        };
    if server {
        return Ok(Library::Server);
    }
    let refused = |what: &str| {
        Err(format!(
            "{what}: open the Burrata app {own} or newer once, close it, then try again"
        ))
    };
    // Every app before 0.1.69 left its own directory unmarked.
    let unmarked = owner.is_none() && duties.own_window;
    if owner != Some("app") && !unmarked {
        return refused(
            "this is the Burrata app's library, or it cannot be told whose it is (start a server's own library once with --server-library)",
        );
    }
    let app = identity
        .as_ref()
        .and_then(|identity| identity.get("version"))
        .and_then(serde_json::Value::as_str);
    // Asked again under the lock: only a program that can finish it all opens a library with
    // something begun.
    let resetting = crate::factory_reset::pending(dir)?;
    let restoring = crate::backup_manager::pending_restore_exists(dir)?;
    if resetting && !duties.finishes {
        return refused("a factory reset is waiting in the Burrata app's library");
    }
    // A staged or half-applied restore swaps in other databases.
    if restoring && !duties.finishes {
        return refused("a backup restore is waiting in the Burrata app's library");
    }
    // As the app itself: any version opens a library whose schema it knows.
    if duties.own_window {
        return Ok(Library::Desktop);
    }
    let app = app.and_then(release);
    let current = facts.as_ref().is_some_and(|facts| facts.schema >= latest);
    let version_fits = matches!((app, release(own)), (Some(app), Some(own)) if app >= own);
    // While something is unfinished the database in place may be missing or half there.
    let unfinished = resetting || restoring;
    if !version_fits || !(current || unfinished) {
        return refused("this is the Burrata app's library");
    }
    if !unfinished && !crate::native_session_migration::has_native_session(&database)? {
        return refused("the Burrata app has not finished moving its play queue");
    }
    Ok(Library::Desktop)
}

/// Databases set aside by a restore or a factory reset that has not finished.
fn interrupted_databases(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let restoring = crate::backup_manager::pending_restore_exists(dir)?;
    let resetting = crate::factory_reset::pending(dir)?;
    let entries = |folder: &Path| {
        fs::read_dir(folder)
            .map_err(|error| error.to_string())?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<std::io::Result<Vec<_>>>()
            .map_err(|error| error.to_string())
    };
    let mut folders = Vec::new();
    for path in entries(dir)? {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        if resetting && name.starts_with(".burrata-factory-reset-") {
            folders.push(path);
        } else if restoring && name == ".backup-restore-recovery" {
            folders.extend(entries(&path)?);
        }
    }
    Ok(folders
        .into_iter()
        .map(|folder| folder.join(LIBRARY_FILE))
        .filter(|database| database.is_file())
        .collect())
}

fn release(version: &str) -> Option<(u64, u64, u64)> {
    let mut parts = version.split(['-', '+']).next()?.split('.');
    let mut next = || parts.next()?.parse().ok();
    Some((next()?, next()?, next()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A worker that outlives its host still holds the store, so the lock must stay.
    #[test]
    fn the_lock_lasts_as_long_as_a_database_is_open_and_a_stopped_server_can_be_taken_over() {
        let dir = tempfile::tempdir().unwrap();
        let store = burrata_store::storage::Store::open(
            &dir.path().join(LIBRARY_FILE),
            Arc::new(burrata_store::hooks::NoopStoreHooks),
        )
        .unwrap();
        let lock = now(dir.path(), Owner::Server).unwrap();
        store.hold(lock.clone());
        drop(lock);
        assert!(now(dir.path(), Owner::Server).is_err());
        assert!(now(dir.path(), Owner::App).is_err());
        let first = held(&SERVER_HELD)
            .iter()
            .filter_map(Weak::upgrade)
            .find(|lock| lock.dir == canonical(dir.path()).unwrap())
            .unwrap();
        first.retire();
        drop(first);
        assert!(
            now(dir.path(), Owner::App).is_err(),
            "only a server takes over"
        );
        let next = now(dir.path(), Owner::Server).unwrap();
        assert!(now(dir.path(), Owner::Server).is_err(), "only once");
        drop((next, store));
        now(dir.path(), Owner::App).unwrap();
    }

    fn now(dir: &Path, owner: Owner) -> Result<Arc<ProfileLock>, LockError> {
        acquire_within(dir, owner, Duration::ZERO)
    }

    #[test]
    fn one_owner_at_a_time_and_the_next_one_gets_it_after_a_drop() {
        let dir = tempfile::tempdir().unwrap();
        let first = now(dir.path(), Owner::Server).unwrap();
        for owner in [Owner::App, Owner::Server] {
            assert!(matches!(
                now(dir.path(), owner),
                Err(LockError::Busy {
                    holder: Some(Owner::Server),
                    ..
                })
            ));
        }
        drop(first);
        assert_eq!(holder(dir.path()), None);
        now(dir.path(), Owner::App).unwrap();
    }

    #[test]
    fn either_older_lock_excludes_and_a_failed_try_keeps_nothing() {
        // A daemon's lock held alone can only be a daemon.
        for (name, seen) in [
            (APP_LOCK_FILE, None),
            (SERVER_LOCK_FILE, Some(Owner::Server)),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let old = fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(dir.path().join(name))
                .unwrap();
            old.try_lock().unwrap();
            assert!(matches!(
                now(dir.path(), Owner::Server),
                Err(LockError::Busy { holder, .. }) if holder == seen
            ));
            old.unlock().unwrap();
            now(dir.path(), Owner::Server).unwrap();
        }
    }

    #[test]
    fn only_the_apps_own_lock_can_be_joined() {
        let dir = tempfile::tempdir().unwrap();
        let app = now(dir.path(), Owner::App).unwrap();
        let joined = join(dir.path()).unwrap();
        assert_eq!(joined.owner(), Owner::App);
        drop(joined);
        assert!(now(dir.path(), Owner::Server).is_err(), "the app kept it");
        drop(app);
        let server = join(dir.path()).unwrap();
        assert_eq!(server.owner(), Owner::Server);
        assert!(join(dir.path()).is_err(), "a server's lock is not shared");
    }

    #[test]
    fn a_copied_handle_does_not_keep_a_dropped_lock() {
        let dir = tempfile::tempdir().unwrap();
        let lock = now(dir.path(), Owner::Server).unwrap();
        // A starting child process shares the open file in the same way.
        let copies = [
            lock.files[0].try_clone().unwrap(),
            lock.files[1].try_clone().unwrap(),
        ];
        drop(lock);
        now(dir.path(), Owner::Server).unwrap();
        drop(copies);
    }

    fn open(dir: &Path) -> Store {
        let store = Store::open(
            &dir.join(LIBRARY_FILE),
            Arc::new(burrata_store::hooks::NoopStoreHooks),
        )
        .unwrap();
        store
            .save_playback_checkpoint_and_engine(None, None, Some(&serde_json::json!("native")))
            .unwrap();
        store
    }

    /// A crash during a rollback leaves part of a database: the one set aside answers.
    #[test]
    fn a_half_restored_library_is_judged_by_the_recovery_copy() {
        let dir = tempfile::tempdir().unwrap();
        let recovery = dir.path().join(".backup-restore-recovery/one");
        fs::create_dir_all(&recovery).unwrap();
        let store = open(&recovery);
        record_app(&store, "0.1.69").unwrap();
        drop(store);
        fs::write(dir.path().join(LIBRARY_FILE), [7u8; 4096]).unwrap();
        assert!(examined(dir.path()).is_err(), "nothing is pending");
        let journal = serde_json::json!({
            "transactionId": "00000000-0000-4000-8000-000000000001",
            "snapshotId": "00000000-0000-4000-8000-000000000002",
            "stageDirectory": "", "recoveryDirectory": "", "recoveryArchive": "",
            "mode": "replace", "phase": "swapping", "hadLibrary": true, "hadHistory": true,
        });
        let path = dir.path().join(".burrata-pending-restore.json");
        fs::write(&path, journal.to_string()).unwrap();
        let duties = Duties {
            finishes: true,
            own_window: false,
        };
        assert_eq!(
            examine_as(dir.path(), "0.1.69", false, duties),
            Ok(Library::Desktop)
        );
        // A newer program's database stops everything, before anything is moved.
        rusqlite::Connection::open(recovery.join(LIBRARY_FILE))
            .unwrap()
            .execute_batch("PRAGMA user_version=100000")
            .unwrap();
        let refused = examine_as(dir.path(), "0.1.69", false, duties).unwrap_err();
        assert!(refused.contains("newer Burrata"), "{refused}");
    }

    fn examined(dir: &Path) -> Result<Library, String> {
        examine(dir, "0.1.69", false)
    }

    /// One song: something a wrong guess could harm.
    fn add_download(store: &Store) {
        store
            .with_backup_connection(|connection| {
                connection
                    .execute(
                        "INSERT INTO download_jobs(id,state,payload) VALUES('j','completed','{}')",
                        [],
                    )
                    .map_err(|error| error.to_string())
            })
            .unwrap();
    }

    #[test]
    fn the_windows_player_opens_what_the_app_would() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(dir.path());
        // A newer app with the same schema: today's app opens it too.
        record_app(&store, "0.9.0").unwrap();
        drop(store);
        let window = Duties {
            finishes: true,
            own_window: true,
        };
        assert_eq!(
            examine_as(dir.path(), "0.1.69", false, window),
            Ok(Library::Desktop)
        );
        rusqlite::Connection::open(dir.path().join(LIBRARY_FILE))
            .unwrap()
            .pragma_update(None, "user_version", 1_000_000)
            .unwrap();
        let refused = examine_as(dir.path(), "0.1.69", false, window).unwrap_err();
        assert!(refused.contains("Update Burrata"), "{refused}");
    }

    #[test]
    fn a_library_that_cannot_tell_whose_it_is_stays_closed() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(examined(dir.path()), Ok(Library::Server), "nothing there");
        let store = open(dir.path());
        // Not even the file every server start writes makes it one.
        fs::create_dir_all(dir.path().join("tls")).unwrap();
        fs::write(dir.path().join("tls/status.json"), b"{}").unwrap();
        assert!(examined(dir.path()).is_err());
        assert_eq!(examine(dir.path(), "0.1.69", true), Ok(Library::Server));
        record_server(&store).unwrap();
        assert_eq!(examined(dir.path()), Ok(Library::Server));
        // A restore cut short has moved the database away: the copy still tells.
        record_app(&store, "0.1.68").unwrap();
        drop(store);
        let recovery = dir.path().join(".backup-restore-recovery/one");
        fs::create_dir_all(&recovery).unwrap();
        fs::rename(dir.path().join(LIBRARY_FILE), recovery.join(LIBRARY_FILE)).unwrap();
        assert_eq!(
            examined(dir.path()),
            Ok(Library::Server),
            "no restore waits"
        );
        fs::write(dir.path().join(".burrata-pending-restore.json"), b"{}").unwrap();
        assert!(examined(dir.path()).is_err());
    }

    #[test]
    fn the_apps_database_asks_for_an_app_as_new_wherever_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(dir.path());
        for older in ["0.1.68", "x", ""] {
            record_app(&store, older).unwrap();
            assert!(examined(dir.path()).is_err(), "{older}");
        }
        for newer in ["0.1.69", "0.1.100", "1.0.0"] {
            record_app(&store, newer).unwrap();
            assert_eq!(examined(dir.path()), Ok(Library::Desktop), "{newer}");
        }
        // The identity is the app's whatever the caller claims.
        assert_eq!(examine(dir.path(), "0.1.69", true), Ok(Library::Desktop));
        let journal = dir.path().join(".burrata-pending-restore.json");
        fs::write(&journal, b"{}").unwrap();
        assert!(
            examined(dir.path()).is_err(),
            "a restore is the app's to apply"
        );
        fs::remove_file(journal).unwrap();
        // An older database under a newer note.
        drop(store);
        rusqlite::Connection::open(dir.path().join(LIBRARY_FILE))
            .unwrap()
            .execute_batch("PRAGMA user_version=1;")
            .unwrap();
        assert!(examined(dir.path()).is_err());
        fs::write(dir.path().join(LIBRARY_FILE), b"not a database").unwrap();
        assert!(examined(dir.path()).is_err());
    }

    #[test]
    fn what_the_owner_file_says_never_decides_who_gets_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        for stale in [
            &b"{\"owner\":\"app\"}"[..],
            b"{\"owner\":\"server\"}",
            b"junk",
        ] {
            // Free, whatever is written there.
            fs::write(dir.path().join(OWNER_FILE), stale).unwrap();
            let held = now(dir.path(), Owner::Server).unwrap();
            // Held, even with the file gone or wrong.
            fs::write(dir.path().join(OWNER_FILE), stale).unwrap();
            assert!(now(dir.path(), Owner::App).is_err());
            fs::remove_file(dir.path().join(OWNER_FILE)).unwrap();
            assert!(now(dir.path(), Owner::Server).is_err());
            drop(held);
        }
    }
}
