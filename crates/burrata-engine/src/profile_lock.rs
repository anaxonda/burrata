//! One owner of a profile (`docs/specs/profile-ownership.md`).
//!
//! Every program that opens a profile's databases holds this for its lifetime.
//! It is two OS file locks, because older versions know only one of them each:
//! the app's [`APP_LOCK_FILE`] and the daemon's [`SERVER_LOCK_FILE`].
use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};

/// Taken by every desktop app since 0.1.67.
pub const APP_LOCK_FILE: &str = ".burrata-profile.lock";
/// Taken by every daemon, and by an app of 0.1.68 while it shares.
pub const SERVER_LOCK_FILE: &str = "daemon.lock";
/// Who holds the locks: chooses a message and a wait, never exclusion. Lock
/// files themselves cannot be read by another process on Windows.
const OWNER_FILE: &str = ".burrata-owner.json";
/// The newest-started desktop app's version: marks the desktop library.
const APP_RECORD_FILE: &str = ".burrata-app.json";
/// Marks a directory a daemon made its own. A library with the app's lock file
/// and neither this nor the app record was used by an app that wrote no record.
const SERVER_MARK_FILE: &str = ".burrata-server.json";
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

/// [`acquire`] with an explicit wait (tests).
pub fn acquire_within(
    dir: &Path,
    owner: Owner,
    wait: Duration,
) -> Result<Arc<ProfileLock>, LockError> {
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
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join(name))
            .map_err(|error| LockError::Io(format!("cannot open the lock file {name}: {error}")))
    };
    // Before the lock files exist: they are part of what it looks at.
    let mark_server = owner == Owner::Server && !is_desktop_library(&dir);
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
    if mark_server {
        fs::write(dir.join(SERVER_MARK_FILE), b"{}")
            .map_err(|error| LockError::Io(format!("cannot mark the data directory: {error}")))?;
    }
    let _ = fs::write(
        dir.join(OWNER_FILE),
        format!("{{\"owner\":\"{}\"}}", owner.name()),
    );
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
    let value: serde_json::Value = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    value.get(field)?.as_str().map(str::to_owned)
}

/// The app notes, once both databases are open, which version opened them.
pub fn record_app_version(dir: &Path, version: &str) -> Result<(), String> {
    let bytes = serde_json::to_vec(&serde_json::json!({ "version": version }))
        .map_err(|error| error.to_string())?;
    let pending = dir.join(format!("{APP_RECORD_FILE}.tmp"));
    fs::write(&pending, bytes)
        .and_then(|()| fs::rename(&pending, dir.join(APP_RECORD_FILE)))
        .map_err(|error| format!("cannot record the app version: {error}"))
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

/// Whether `dir` is the desktop app's library. In doubt, it is.
pub fn is_desktop_library(dir: &Path) -> bool {
    let default = default_desktop_dir().and_then(|dir| fs::canonicalize(dir).ok());
    let present = |name: &str| dir.join(name).try_exists().unwrap_or(true);
    present(APP_RECORD_FILE)
        || (default.is_some() && fs::canonicalize(dir).ok() == default)
        // Used by an app that wrote no record (0.1.68 and earlier).
        || (present(APP_LOCK_FILE) && present(LIBRARY_FILE) && !present(SERVER_MARK_FILE))
}

/// A server may open the desktop library only after an app at least as new as
/// itself has: it must never upgrade the database under an older app. This only
/// reads, so a refused start changes nothing.
pub fn check_desktop_library(dir: &Path, own: &str) -> Result<(), String> {
    let refused = || {
        Err(format!(
            "this is the Burrata app's library: open the Burrata app {own} or newer once, close it, then try again"
        ))
    };
    let app = read_field(&dir.join(APP_RECORD_FILE), "version");
    match app.as_deref().and_then(release) {
        Some(app) if release(own).is_some_and(|own| app >= own) => {}
        _ => return refused(),
    }
    // The record can be out of date: an older app may have run since, and put an
    // older database back. The schema number is in the file's header.
    match schema_version(&dir.join(LIBRARY_FILE)) {
        Some(version) if version >= burrata_store::reader_versions::latest_library_schema() => {
            Ok(())
        }
        _ => refused(),
    }
}

/// SQLite's `user_version`, read without opening the database.
fn schema_version(path: &Path) -> Option<i64> {
    let mut header = [0u8; 100];
    File::open(path).ok()?.read_exact(&mut header).ok()?;
    if !header.starts_with(b"SQLite format 3\0") {
        return None;
    }
    Some(i64::from(u32::from_be_bytes(
        header[60..64].try_into().ok()?,
    )))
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
            let old = OpenOptions::new()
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

    /// A library file whose header carries `schema`.
    fn library(dir: &Path, schema: i64) {
        let mut header = [0u8; 100];
        header[..16].copy_from_slice(b"SQLite format 3\0");
        header[60..64].copy_from_slice(&(schema as u32).to_be_bytes());
        fs::write(dir.join(LIBRARY_FILE), header).unwrap();
    }

    #[test]
    fn a_missing_damaged_or_out_of_date_record_refuses() {
        let latest = burrata_store::reader_versions::latest_library_schema();
        let dir = tempfile::tempdir().unwrap();
        library(dir.path(), latest);
        fs::write(dir.path().join(APP_LOCK_FILE), b"").unwrap();
        // Missing: an older app's library.
        assert!(is_desktop_library(dir.path()));
        assert!(check_desktop_library(dir.path(), "0.1.69").is_err());
        for damaged in [
            &b""[..],
            b"{",
            b"{}",
            b"{\"version\":7}",
            b"{\"version\":\"x\"}",
        ] {
            fs::write(dir.path().join(APP_RECORD_FILE), damaged).unwrap();
            assert!(is_desktop_library(dir.path()));
            assert!(check_desktop_library(dir.path(), "0.1.69").is_err());
        }
        record_app_version(dir.path(), "0.1.68").unwrap();
        assert!(check_desktop_library(dir.path(), "0.1.69").is_err());
        for newer in ["0.1.69", "0.1.100", "1.0.0"] {
            record_app_version(dir.path(), newer).unwrap();
            check_desktop_library(dir.path(), "0.1.69").unwrap();
        }
        // A newer record over an older or unreadable database.
        library(dir.path(), latest - 1);
        assert!(check_desktop_library(dir.path(), "0.1.69").is_err());
        fs::write(dir.path().join(LIBRARY_FILE), b"not a database").unwrap();
        assert!(check_desktop_library(dir.path(), "0.1.69").is_err());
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

    #[test]
    fn a_daemons_own_directory_stays_its_own() {
        let dir = tempfile::tempdir().unwrap();
        drop(now(dir.path(), Owner::Server).unwrap());
        library(dir.path(), 1);
        assert!(!is_desktop_library(dir.path()));
        drop(now(dir.path(), Owner::Server).unwrap());
        assert!(!is_desktop_library(dir.path()));
    }
}
