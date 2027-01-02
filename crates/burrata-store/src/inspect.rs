//! What a library database says about itself, read without migrating or changing it.
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::Value;
use std::path::Path;

/// Preference naming whose library a database is: `{"owner":"app"|"server","version":…}`.
pub const IDENTITY_KEY: &str = "library.identity.v1";

pub struct LibraryFacts {
    /// `user_version` as SQLite reads it, the write-ahead log included.
    pub schema: i64,
    pub identity: Option<Value>,
    /// Songs, local files, playlist entries or downloads.
    pub has_content: bool,
}

/// `None` when there is no database.
pub fn inspect(path: &Path) -> Result<Option<LibraryFacts>, String> {
    if !path.try_exists().map_err(|error| error.to_string())? {
        return Ok(None);
    }
    let connection = open_read_only(path)?;
    let text = |error: rusqlite::Error| format!("cannot read {}: {error}", path.display());
    let schema = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(text)?;
    let has_table = |name: &str| {
        connection
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1",
                [name],
                |_| Ok(()),
            )
            .optional()
            .map(|found| found.is_some())
    };
    let mut has_content = false;
    for table in [
        "catalog_listings",
        "local_assets",
        "collection_members",
        "download_jobs",
    ] {
        if has_table(table).map_err(text)? {
            has_content |= connection
                .query_row(
                    &format!("SELECT EXISTS(SELECT 1 FROM {table})"),
                    [],
                    |row| row.get::<_, bool>(0),
                )
                .map_err(text)?;
        }
    }
    Ok(Some(LibraryFacts {
        schema,
        identity: preference(&connection, IDENTITY_KEY).map_err(text)?,
        has_content,
    }))
}

/// One preference of the database, read the same way.
pub fn read_preference(path: &Path, key: &str) -> Result<Option<Value>, String> {
    preference(&open_read_only(path)?, key)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))
}

fn preference(connection: &Connection, key: &str) -> rusqlite::Result<Option<Value>> {
    let table: Option<i64> = connection
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='settings'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if table.is_none() {
        return Ok(None);
    }
    Ok(connection
        .query_row("SELECT value FROM settings WHERE key=?1", [key], |row| {
            row.get::<_, String>(0)
        })
        .optional()?
        .and_then(|text| serde_json::from_str(&text).ok()))
}

/// Without a write-ahead log or a rollback journal the file alone is the database, and
/// `immutable` reads it without creating anything beside it. With either, SQLite must read
/// that too, and a journal a crash left has to be applied, which takes a writable handle.
fn open_read_only(path: &Path) -> Result<Connection, String> {
    let holds = |suffix: &str| -> Result<bool, String> {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        match std::fs::metadata(&name) {
            Ok(data) => Ok(data.len() > 0),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(format!(
                "cannot check {}: {error}",
                Path::new(&name).display()
            )),
        }
    };
    let (logged, journalled) = (holds("-wal")?, holds("-journal")?);
    if journalled {
        // Before anything is opened writable: plain files with one name, never a link.
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let mut name = path.as_os_str().to_owned();
            name.push(suffix);
            let name = Path::new(&name);
            let refused =
                |why: &dyn std::fmt::Display| format!("cannot open {}: {why}", name.display());
            match std::fs::symlink_metadata(name) {
                Ok(data) if !data.is_file() => return Err(refused(&"it is not a plain file")),
                Ok(_) => {
                    if burrata_core::safe_file::names(name).map_err(|e| refused(&e))? != 1 {
                        return Err(refused(&"it has a second name"));
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(refused(&error)),
            }
        }
    }
    let access = if journalled {
        OpenFlags::SQLITE_OPEN_READ_WRITE
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    let flags = access | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let opened = match path.to_str() {
        Some(text) if !logged && !journalled => {
            Connection::open_with_flags(immutable_uri(text), flags | OpenFlags::SQLITE_OPEN_URI)
        }
        _ => Connection::open_with_flags(path, flags),
    };
    opened.map_err(|error| format!("cannot open {}: {error}", path.display()))
}

fn immutable_uri(path: &str) -> String {
    let plain = path.strip_prefix(r"\\?\").unwrap_or(path);
    let mut text = plain
        .replace('%', "%25")
        .replace('?', "%3f")
        .replace('#', "%23");
    if cfg!(windows) {
        text = text.replace('\\', "/");
    }
    // An empty authority, so that a path starting `//` stays a path.
    let root = if text.starts_with('/') { "" } else { "/" };
    format!("file://{root}{text}?immutable=1")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_journal_with_a_second_name_is_not_opened_writable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.sqlite");
        Connection::open(&path)
            .unwrap()
            .execute_batch("PRAGMA user_version=3;")
            .unwrap();
        let journal = dir.path().join("library.sqlite-journal");
        std::fs::write(&journal, [0; 512]).unwrap();
        assert_eq!(inspect(&path).unwrap().unwrap().schema, 3);
        std::fs::hard_link(&journal, dir.path().join("second")).unwrap();
        assert!(inspect(&path).is_err());
    }

    #[test]
    fn the_log_is_read_and_nothing_is_migrated_or_created() {
        let dir = tempfile::tempdir().unwrap();
        // A name that a URI would cut short. Windows allows no '?' in a name.
        let name = if cfg!(windows) {
            "a #1%.sqlite"
        } else {
            "a #1?.sqlite"
        };
        let path = dir.path().join(name);
        let writer = Connection::open(&path).unwrap();
        writer.execute_batch("PRAGMA user_version=3;").unwrap();
        drop(writer);
        let names = || std::fs::read_dir(dir.path()).unwrap().count();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(inspect(&path).unwrap().unwrap().schema, 3);
        assert_eq!((names(), std::fs::read(&path).unwrap()), (1, bytes));
        let writer = Connection::open(&path).unwrap();
        writer
            .execute_batch("PRAGMA journal_mode=WAL; PRAGMA user_version=5;")
            .unwrap();
        assert_eq!(inspect(&path).unwrap().unwrap().schema, 5);
    }
}
