//! Which Burrata release can read a profile: the library schema table, the
//! settings formats that raise the minimum reader, and the guard that refuses a
//! database written by a newer Burrata. Used through `StoreHooks` by the
//! desktop app and the headless daemon alike.
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;

pub const LIBRARY_SCHEMA_MIN_READERS: &[(i64, &str)] = &[
    (1, "0.1.0"),
    (2, "0.1.0"),
    (3, "0.1.0"),
    (4, "0.1.0"),
    (5, "0.1.0"),
    (6, "0.1.0"),
    (7, "0.1.1"),
    (8, "0.1.1"),
    (9, "0.1.1"),
    (10, "0.1.4"),
    (11, "0.1.9"),
    (12, "0.1.12"),
    (13, "0.1.12"),
    (14, "0.1.12"),
    (15, "0.1.66"),
    (16, "0.1.67"),
    (17, "0.1.67"),
];

pub const SETTINGS_MIN_READERS: &[(SettingsFormat, &str)] = &[
    (SettingsFormat::ApplicationKey("artistLinking"), "0.1.67"),
    // The prior release could read this value. The new naming rules and
    // conversion from ArtistAlbum begin in 0.1.67.
    (
        SettingsFormat::ApplicationValue("downloadLayout", "lidarrJellyfin"),
        "0.1.66",
    ),
    (
        SettingsFormat::NativeKey("libraryFiles.lastOrganizeBatch.v1"),
        "0.1.67",
    ),
    (
        SettingsFormat::NativePrefix("libraryFiles.organizeEntry.v1."),
        "0.1.67",
    ),
    (
        SettingsFormat::NativeKey("libraryFiles.lastRelocateBatch"),
        "0.1.67",
    ),
    (
        SettingsFormat::NativeKey("migration.libraryAssetDuration.v1"),
        "0.1.67",
    ),
    (
        SettingsFormat::NativeKey("migration.soulseekMetadataRepair.v1"),
        "0.1.67",
    ),
    (
        SettingsFormat::NativeKey("migration.soulseekMetadataRepair.cursor.v1"),
        "0.1.67",
    ),
    (
        SettingsFormat::FrontendKey("burrata.layout.sidebar-collapsed.v1"),
        "0.1.67",
    ),
    (
        SettingsFormat::FrontendKey("burrata.playback-display.v1"),
        "0.1.67",
    ),
];

#[derive(Clone, Copy)]
pub enum SettingsFormat {
    ApplicationValue(&'static str, &'static str),
    ApplicationKey(&'static str),
    NativeKey(&'static str),
    NativePrefix(&'static str),
    FrontendKey(&'static str),
}

pub fn latest_library_schema() -> i64 {
    LIBRARY_SCHEMA_MIN_READERS
        .last()
        .expect("library reader versions")
        .0
}

pub fn reader_version(version: &str) -> Vec<u32> {
    version
        .split('.')
        .map(|part| part.parse().expect("release reader version"))
        .collect()
}

pub fn later_reader(
    left: Option<&'static str>,
    right: Option<&'static str>,
) -> Option<&'static str> {
    left.into_iter()
        .chain(right)
        .max_by_key(|version| reader_version(version))
}

pub fn library_minimum_reader(schema: i64) -> Option<&'static str> {
    LIBRARY_SCHEMA_MIN_READERS
        .iter()
        .find(|(id, _)| *id == schema)
        .map(|(_, version)| *version)
}

pub fn settings_minimum_reader(
    mut minimum: Option<&'static str>,
    mut present: impl FnMut(SettingsFormat) -> Result<bool, String>,
) -> Result<Option<&'static str>, String> {
    for &(format, version) in SETTINGS_MIN_READERS {
        if later_reader(minimum, Some(version)) != minimum && present(format)? {
            minimum = Some(version);
        }
    }
    Ok(minimum)
}

pub fn profile_minimum_reader(conn: &Connection) -> Result<Option<&'static str>, String> {
    let schema = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|error| error.to_string())?;
    settings_minimum_reader(library_minimum_reader(schema), |format| {
        match format {
            SettingsFormat::NativeKey(key) => conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM settings WHERE key=?1)",
                    [key],
                    |row| row.get(0),
                )
                .map_err(|error| error.to_string()),
            SettingsFormat::NativePrefix(prefix) => conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM settings WHERE key GLOB ?1)",
                    [format!("{prefix}*")],
                    |row| row.get(0),
                )
                .map_err(|error| error.to_string()),
            SettingsFormat::ApplicationKey(key) => conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM settings WHERE key='application' AND json_valid(value) AND json_type(value, ?1) IS NOT NULL)",
                    [format!("$.{key}")],
                    |row| row.get(0),
                )
                .map_err(|error| error.to_string()),
            SettingsFormat::ApplicationValue(key, value) => {
                let application: Option<String> = conn
                    .query_row(
                        "SELECT value FROM settings WHERE key='application'",
                        [],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(|error| error.to_string())?;
                Ok(application
                    .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                    .is_some_and(|raw| raw.get(key).and_then(Value::as_str) == Some(value)))
            }
            // Current library schema already requires the release that introduced this WebView key.
            SettingsFormat::FrontendKey(_) => Ok(false),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_table_is_contiguous_and_parses() {
        let ids: Vec<i64> = LIBRARY_SCHEMA_MIN_READERS
            .iter()
            .map(|(id, _)| *id)
            .collect();
        assert_eq!(ids, (1..=latest_library_schema()).collect::<Vec<_>>());
        for (_, version) in LIBRARY_SCHEMA_MIN_READERS {
            assert!(!reader_version(version).is_empty());
        }
        assert_eq!(library_minimum_reader(17), Some("0.1.67"));
        assert_eq!(library_minimum_reader(999), None);
    }

    #[test]
    fn profile_minimum_reader_follows_schema_and_settings() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT);")
            .unwrap();
        conn.pragma_update(None, "user_version", 15).unwrap();
        assert_eq!(profile_minimum_reader(&conn).unwrap(), Some("0.1.66"));
        conn.execute(
            "INSERT INTO settings(key, value) VALUES('libraryFiles.lastRelocateBatch','{}')",
            [],
        )
        .unwrap();
        assert_eq!(profile_minimum_reader(&conn).unwrap(), Some("0.1.67"));
    }
}
