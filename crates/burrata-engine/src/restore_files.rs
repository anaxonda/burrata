//! Every change a restore or a factory reset makes to the profile goes through here, and a
//! database is always handled together with the files SQLite keeps beside it.
use burrata_core::safe_file;
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

/// The write-ahead log, its index and the rollback journal.
pub(crate) const SIDE_FILES: [&str; 3] = ["-wal", "-shm", "-journal"];

/// Lets a test stop the work at any one change, as a crash or a full disk would.
#[cfg(test)]
pub(crate) mod fault {
    use std::cell::Cell;

    #[derive(Clone, Copy)]
    pub(crate) struct Plan {
        pub after: usize,
        /// Only that change fails; otherwise nothing works from there on.
        pub once: bool,
    }

    thread_local! {
        static PLAN: Cell<Option<Plan>> = const { Cell::new(None) };
        static DONE: Cell<usize> = const { Cell::new(0) };
        static HIT: Cell<bool> = const { Cell::new(false) };
    }

    pub(crate) fn arm(plan: Plan) {
        PLAN.set(Some(plan));
        DONE.set(0);
        HIT.set(false);
    }

    /// Whether the fault was reached.
    pub(crate) fn disarm() -> bool {
        PLAN.set(None);
        HIT.get()
    }

    pub(super) fn step() -> Result<(), String> {
        let Some(plan) = PLAN.get() else {
            return Ok(());
        };
        let done = DONE.get();
        DONE.set(done + 1);
        if done == plan.after || (done > plan.after && !plan.once) {
            HIT.set(true);
            return Err("test: stopped here".into());
        }
        Ok(())
    }
}

/// Called before every change.
pub(crate) fn step() -> Result<(), String> {
    #[cfg(test)]
    fault::step()?;
    Ok(())
}

fn cannot(what: &str, path: &Path, error: impl std::fmt::Display) -> String {
    format!("Cannot {what} {}: {error}", path.display())
}

/// Whether a plain file with this one name is there. Only "not found" means no: an error,
/// a link or a second name never does.
pub(crate) fn present(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(found) if found.is_file() => {
            if safe_file::names(path).map_err(|e| cannot("check", path, e))? != 1 {
                return Err(format!("{} has a second name", path.display()));
            }
            Ok(true)
        }
        Ok(_) => Err(format!("{} is not a plain file", path.display())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(cannot("check", path, error)),
    }
}

pub(crate) fn beside(database: &Path, suffix: &str) -> PathBuf {
    let mut name = database.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

/// The database and its side files are each absent or a plain file. Returns whether the
/// database itself is there.
pub(crate) fn check_set(database: &Path) -> Result<bool, String> {
    for suffix in SIDE_FILES {
        present(&beside(database, suffix))?;
    }
    present(database)
}

fn holds_something(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(found) => Ok(found.len() > 0),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(cannot("check", path, error)),
    }
}

/// Let SQLite finish what a crash left: open the database once, so that a hot journal is
/// applied and the log taken up. A journal SQLite does not regard as hot stays, harmless.
pub(crate) fn settle(database: &Path) -> Result<(), String> {
    if !check_set(database)? {
        return Ok(());
    }
    open_once(database, false)
}

/// [`settle`], and everything is then in the database file itself, which may be moved or
/// copied alone.
pub(crate) fn make_single(database: &Path) -> Result<(), String> {
    if !check_set(database)? {
        return Ok(());
    }
    open_once(database, true)?;
    if holds_something(&beside(database, "-wal"))? {
        return Err(format!("{} could not be checkpointed", database.display()));
    }
    Ok(())
}

fn open_once(database: &Path, checkpoint: bool) -> Result<(), String> {
    step()?;
    let connection = rusqlite::Connection::open_with_flags(
        database,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )
    .map_err(|e| cannot("open", database, e))?;
    connection
        .execute_batch("PRAGMA trusted_schema=OFF; SELECT COUNT(*) FROM sqlite_master;")
        .map_err(|e| cannot("read", database, e))?;
    if checkpoint {
        connection
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .map_err(|e| cannot("checkpoint", database, e))?;
    }
    connection
        .close()
        .map_err(|(_, e)| cannot("close", database, e))
}

pub(crate) fn remove(path: &Path) -> Result<(), String> {
    step()?;
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(cannot("remove", path, error)),
        _ => Ok(()),
    }
}

pub(crate) fn remove_side_files(database: &Path) -> Result<(), String> {
    for suffix in SIDE_FILES {
        remove(&beside(database, suffix))?;
    }
    Ok(())
}

/// The side files go first: they must never meet another database.
pub(crate) fn remove_set(database: &Path) -> Result<(), String> {
    remove_side_files(database)?;
    remove(database)
}

pub(crate) fn rename(from: &Path, to: &Path) -> Result<(), String> {
    step()?;
    safe_file::rename_over(from, to).map_err(|e| cannot("move", from, e))
}

pub(crate) fn create_dir_all(path: &Path) -> Result<(), String> {
    step()?;
    fs::create_dir_all(path).map_err(|e| cannot("create", path, e))
}

pub(crate) fn remove_dir_all(path: &Path) -> Result<(), String> {
    step()?;
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(cannot("remove", path, error)),
        _ => Ok(()),
    }
}

/// Remove the named files from `folder`, then the folder if that left it empty. Never
/// recursive: whatever else is in there, a folder or a mount included, stays.
pub(crate) fn clear_folder(folder: &Path, names: &[String]) -> Result<(), String> {
    for name in names {
        let path = folder.join(name);
        match fs::symlink_metadata(&path) {
            Ok(found) if !found.is_dir() => remove(&path)?,
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(cannot("check", &path, error)),
        }
    }
    step()?;
    match fs::remove_dir(folder) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) if fs::read_dir(folder).is_ok_and(|mut left| left.next().is_some()) => {
            eprintln!(
                "burrata: {} holds files the restore does not know; they stay ({error})",
                folder.display()
            );
            Ok(())
        }
        Err(error) => Err(cannot("remove", folder, error)),
    }
}

/// Where a folder is, and what it is where the file system can say.
fn identity(path: &Path) -> (PathBuf, Option<(u64, u64)>) {
    (
        fs::canonicalize(path).unwrap_or_else(|_| path.to_owned()),
        safe_file::file_id(path).ok().filter(|(_, file)| *file != 0),
    )
}

/// Each folder, and each one above it up to the profile, is a real folder or not there yet,
/// and no two of them, the profile included, are the same folder.
pub(crate) fn check_folders(profile: &Path, folders: &[&str]) -> Result<(), String> {
    let mut seen = vec![identity(profile)];
    let mut checked = Vec::new();
    for folder in folders {
        let mut path = profile.to_owned();
        for part in folder.split('/') {
            path.push(part);
            if checked.contains(&path) {
                continue;
            }
            match fs::symlink_metadata(&path) {
                Ok(found) if found.is_dir() => {}
                Ok(_) => return Err(format!("{} is not a real folder", path.display())),
                Err(error) if error.kind() == ErrorKind::NotFound => break,
                Err(error) => return Err(cannot("check", &path, error)),
            }
            let (place, id) = identity(&path);
            if seen
                .iter()
                .any(|(other, file)| *other == place || (id.is_some() && *file == id))
            {
                return Err(format!("{} is the same folder as another", path.display()));
            }
            seen.push((place, id));
            checked.push(path.clone());
        }
    }
    Ok(())
}
