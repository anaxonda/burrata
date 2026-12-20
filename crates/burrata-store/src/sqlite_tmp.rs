//! Where SQLite puts its temporary files (sorts, indexes, big queries).
//!
//! SQLite defaults to `/var/tmp` (or `/tmp`) on Unix, which can be a full or tiny
//! filesystem even when the profile's disk is fine; searches then fail with
//! "database or disk is full". Every process that opens a database calls
//! [`init`] at start so temp files land in `<data dir>/tmp` instead.

use std::path::{Path, PathBuf};

const ENV: &str = "SQLITE_TMPDIR";

/// Points SQLite temp files at `<data_dir>/tmp` unless `SQLITE_TMPDIR` is already set.
/// Creates the folder and removes stale files left by a previous run. Returns the folder in use.
/// Call before opening databases, ideally before other threads start.
pub fn init(data_dir: &Path) -> Option<PathBuf> {
    if let Some(existing) = std::env::var_os(ENV).filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(existing));
    }
    let dir = data_dir.join("tmp");
    if std::fs::create_dir_all(&dir).is_err() {
        return None;
    }
    clean(&dir);
    // SAFETY: called during startup before database work begins.
    unsafe { std::env::set_var(ENV, &dir) };
    Some(dir)
}

fn clean(dir: &Path) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_file()) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

/// The folder SQLite temp files go to right now.
pub fn current() -> PathBuf {
    std::env::var_os(ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/var/tmp"))
}

/// Adds where the full disk is to SQLite's terse "database or disk is full" message.
pub fn explain(message: String) -> String {
    if message.contains("database or disk is full") {
        format!(
            "{message} (the disk holding {} is full; free some space and try again)",
            current().display()
        )
    } else {
        message
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_sets_folder_cleans_stale_files_and_respects_existing_value() {
        let data = tempfile::tempdir().unwrap();
        let stale_dir = data.path().join("tmp");
        std::fs::create_dir_all(&stale_dir).unwrap();
        std::fs::write(stale_dir.join("etilqs_stale"), b"x").unwrap();

        unsafe { std::env::remove_var(ENV) };
        let used = init(data.path()).unwrap();
        assert_eq!(used, stale_dir);
        assert_eq!(std::env::var_os(ENV).unwrap(), stale_dir.as_os_str());
        assert!(!stale_dir.join("etilqs_stale").exists());
        assert!(
            explain("database or disk is full".into()).contains(&stale_dir.display().to_string())
        );
        assert_eq!(explain("other".into()), "other");

        // An already-set value wins and nothing is created.
        let other = tempfile::tempdir().unwrap();
        unsafe { std::env::set_var(ENV, other.path()) };
        let again = tempfile::tempdir().unwrap();
        assert_eq!(init(again.path()).unwrap(), other.path());
        assert!(!again.path().join("tmp").exists());
        unsafe { std::env::remove_var(ENV) };
    }
}
