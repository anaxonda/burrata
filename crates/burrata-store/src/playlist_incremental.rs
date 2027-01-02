//! Session-local change journal and bounded metadata fingerprints for playlist sync.
//! TEMP objects never enter backups and invalidate automatically on a cold start.
use burrata_core::playlist_sync_status::PlaylistSyncStatus;
use rusqlite::Connection;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Instant,
};

#[derive(Default)]
pub struct Cache {
    pub pass: Option<(String, PlaylistSyncStatus)>,
    pub mirrors: HashMap<String, String>,
    pub verified_at: Option<Instant>,
    pub mirror_work: usize,
    pub noops: usize,
    watched: Option<((i64, i64, i64), Arc<[String]>)>,
}
#[derive(Default)]
pub struct Revisions {
    pub generation: i64,
    pub external: i64,
}

// These queries only discover which mirrors may need refreshing. The shared
// recording matcher still decides whether a file can actually be reused.
// Filter within each duration lookup so we can stream results directly to
// the INSERT OR IGNORE that deduplicates the dependency pairs.
fn potential_local_match_listings(row: &str) -> String {
    format!(
        r#"WITH asset AS MATERIALIZED (
        SELECT artist_match_key(COALESCE(json_extract(r.manual_metadata,'$.artist'),json_extract({row}.payload,'$.track.artist'))) artist,
            local_recording_title_key(COALESCE(json_extract(r.manual_metadata,'$.title'),json_extract({row}.payload,'$.track.title'))) title,
            CAST(json_extract({row}.payload,'$.durationSeconds') AS REAL) duration
        FROM recordings r WHERE r.id={row}.recording_id AND json_valid({row}.payload)
    )
    SELECT l.id FROM asset a
    CROSS JOIN catalog_listings l
    JOIN recordings r ON r.id=l.recording_id
    WHERE json_valid(l.metadata)
        AND CAST(json_extract(l.metadata,'$.durationSeconds') AS REAL)
            BETWEEN MIN(a.duration*0.9,a.duration-10) AND MAX(a.duration*1.1,a.duration+10)
        AND artist_match_key(COALESCE(json_extract(r.manual_metadata,'$.artist'),json_extract(l.metadata,'$.artist')))=a.artist
        AND local_recording_title_key(COALESCE(json_extract(r.manual_metadata,'$.title'),json_extract(l.metadata,'$.title')))=a.title
    UNION ALL
    SELECT l.id FROM asset a
    CROSS JOIN recordings r
    JOIN catalog_listings l ON l.recording_id=r.id
    WHERE json_valid(r.manual_metadata)
        AND CAST(json_extract(r.manual_metadata,'$.durationSeconds') AS REAL)
            BETWEEN MIN(a.duration*0.9,a.duration-10) AND MAX(a.duration*1.1,a.duration+10)
        AND artist_match_key(COALESCE(json_extract(r.manual_metadata,'$.artist'),json_extract(l.metadata,'$.artist')))=a.artist
        AND local_recording_title_key(COALESCE(json_extract(r.manual_metadata,'$.title'),json_extract(l.metadata,'$.title')))=a.title"#
    )
}
fn local_match_collections(row: &str) -> String {
    format!("WITH matched AS MATERIALIZED (SELECT d.listing_id,l.recording_id,r.favorite FROM local_match_dependencies d JOIN catalog_listings l ON l.id=d.listing_id JOIN recordings r ON r.id=l.recording_id WHERE d.asset_id={row}.id)
        SELECT m.collection_id FROM collection_members m JOIN matched d ON d.recording_id=m.recording_id
        UNION SELECT e.collection_id FROM playlist_ordered_entries e JOIN matched d ON d.listing_id=e.listing_id
        UNION SELECT 'favorites' WHERE EXISTS(SELECT 1 FROM matched WHERE favorite=1)")
}

pub fn install(conn: &Connection) -> Result<(), String> {
    // `matches` counts changes to which files stand in for listed songs, which
    // a read can add without changing any playlist.
    conn.execute_batch("CREATE TEMP TABLE playlist_sync_epoch(id INTEGER PRIMARY KEY,generation INTEGER NOT NULL,global INTEGER NOT NULL,matches INTEGER NOT NULL);
        INSERT INTO playlist_sync_epoch VALUES(1,0,0,0);
        CREATE TEMP TABLE playlist_sync_dirty(collection_id TEXT PRIMARY KEY,revision INTEGER NOT NULL);
        CREATE TEMP TRIGGER playlist_sync_matches_insert AFTER INSERT ON local_match_dependencies BEGIN UPDATE playlist_sync_epoch SET matches=matches+1 WHERE id=1; END;
        CREATE TEMP TRIGGER playlist_sync_matches_delete AFTER DELETE ON local_match_dependencies BEGIN UPDATE playlist_sync_epoch SET matches=matches+1 WHERE id=1; END;")
        .map_err(|e| e.to_string())?;
    let bump = "UPDATE playlist_sync_epoch SET generation=generation+1 WHERE id=1;";
    let mark = |select: &str| {
        format!("INSERT INTO playlist_sync_dirty SELECT collection_id,(SELECT generation FROM playlist_sync_epoch WHERE id=1) FROM ({select}) WHERE collection_id IS NOT NULL ON CONFLICT(collection_id) DO UPDATE SET revision=excluded.revision;")
    };
    for table in [
        "collection_members",
        "playlist_ordered_entries",
        "playlist_guest_entries",
        "collections",
        "recordings",
        "catalog_listings",
        "local_assets",
        "asset_analyses",
        "asset_autotags",
        "browser_sources",
        "chart_snapshots",
        "settings",
    ] {
        for event in ["INSERT", "UPDATE", "DELETE"] {
            let refs = if event == "INSERT" {
                vec!["NEW"]
            } else if event == "DELETE" {
                vec!["OLD"]
            } else {
                vec!["OLD", "NEW"]
            };
            let mut body = String::from(bump);
            let mut condition = String::new();
            match table {
                "collection_members" | "playlist_ordered_entries" | "playlist_guest_entries" => {
                    for row in &refs {
                        body.push_str(&mark(&format!(
                            "SELECT {row}.collection_id AS collection_id"
                        )));
                    }
                }
                "collections" => {
                    for row in &refs {
                        body.push_str(&mark(&format!("SELECT {row}.id AS collection_id")));
                    }
                    if event == "DELETE" {
                        body.push_str(
                            "DELETE FROM playlist_sync_dirty WHERE collection_id=OLD.id;",
                        );
                    }
                }
                "recordings" | "catalog_listings" | "local_assets" | "asset_analyses"
                | "asset_autotags" => {
                    if event == "UPDATE" {
                        condition = match table {
                            "recordings" => " WHEN OLD.manual_metadata IS NOT NEW.manual_metadata OR OLD.favorite IS NOT NEW.favorite OR OLD.version IS NOT NEW.version".into(),
                            "catalog_listings" => " WHEN OLD.metadata IS NOT NEW.metadata OR OLD.recording_id IS NOT NEW.recording_id OR OLD.source_url IS NOT NEW.source_url".into(),
                            "local_assets" => " WHEN OLD.payload IS NOT NEW.payload OR OLD.path IS NOT NEW.path OR OLD.recording_id IS NOT NEW.recording_id".into(),
                            _ => " WHEN OLD.payload IS NOT NEW.payload OR OLD.status IS NOT NEW.status".into(),
                        };
                    }
                    if table == "local_assets" {
                        if event != "INSERT" {
                            body.push_str(&mark(&local_match_collections("OLD")));
                            body.push_str(
                                "DELETE FROM local_match_dependencies WHERE asset_id=OLD.id;",
                            );
                        }
                        if event != "DELETE" {
                            body.push_str(&format!("INSERT OR IGNORE INTO local_match_dependencies SELECT id,NEW.id FROM ({});", potential_local_match_listings("NEW")));
                            body.push_str(&mark(&local_match_collections("NEW")));
                        }
                    }
                    let mut affected = Vec::new();
                    for row in &refs {
                        let recording = if table == "recordings" {
                            format!("{row}.id")
                        } else if table == "asset_analyses" || table == "asset_autotags" {
                            format!(
                                "(SELECT recording_id FROM local_assets WHERE id={row}.asset_id)"
                            )
                        } else {
                            format!("{row}.recording_id")
                        };
                        let select = format!("SELECT collection_id FROM collection_members WHERE recording_id={recording}
                            UNION SELECT e.collection_id FROM playlist_ordered_entries e JOIN catalog_listings l ON l.id=e.listing_id WHERE l.recording_id={recording}
                            UNION SELECT 'favorites' AS collection_id WHERE EXISTS(SELECT 1 FROM recordings WHERE id={recording} AND favorite=1)");
                        body.push_str(&mark(&select));
                        affected.push(select);
                    }
                    // Removing favorite status must also invalidate the old favorites mirror.
                    if table == "recordings" {
                        let favorite = refs
                            .iter()
                            .map(|row| format!("{row}.favorite=1"))
                            .collect::<Vec<_>>()
                            .join(" OR ");
                        let select =
                            format!("SELECT 'favorites' AS collection_id WHERE {favorite}");
                        body.push_str(&mark(&select));
                        affected.push(select);
                    }
                    let mut relevant =
                        format!("EXISTS(SELECT 1 FROM ({}))", affected.join(" UNION "));
                    if table == "recordings" && event == "UPDATE" {
                        // A user edit to registered file identity can create or
                        // remove cross-record matches. Such edits are rare;
                        // ordinary asset changes use targeted dependencies.
                        let edited_file = "(OLD.manual_metadata IS NOT NEW.manual_metadata AND EXISTS(SELECT 1 FROM local_assets WHERE recording_id=NEW.id))";
                        body.push_str(&format!("UPDATE playlist_sync_epoch SET global=generation WHERE id=1 AND {edited_file};"));
                        relevant = format!("({relevant} OR {edited_file})");
                    }
                    condition = if table == "local_assets" {
                        // The dependency map must be refreshed even if the
                        // asset's own recording has no playlist membership.
                        condition
                    } else if condition.is_empty() {
                        format!(" WHEN {relevant}")
                    } else {
                        format!(
                            " WHEN ({}) AND {relevant}",
                            condition.trim_start_matches(" WHEN ")
                        )
                    };
                }
                "browser_sources" => {
                    for row in &refs {
                        body.push_str(&mark(&format!(
                            "SELECT {row}.collection_id AS collection_id"
                        )));
                    }
                }
                "chart_snapshots" => {
                    for row in &refs {
                        body.push_str(&mark(&format!("SELECT collection_id FROM browser_sources WHERE provider={row}.provider AND source_url={row}.source_url")));
                    }
                }
                "settings" => {
                    let row = if event == "DELETE" { "OLD" } else { "NEW" };
                    // Transport, playback bookmarks, caches and volume changes do not dirty playlists.
                    condition = format!(" WHEN {row}.key IN ('playlistMirrorOptions.v1','playlistHierarchy.v1','sidebarLayout.v1','playlistPreferences.v1','playlistHistoryMirror.v1','includeRadioSongsInPlaybackHistory.v1')");
                    if event == "UPDATE" {
                        condition.push_str(" OR (NEW.key='application' AND (json_extract(OLD.value,'$.musicDirectory') IS NOT json_extract(NEW.value,'$.musicDirectory') OR json_extract(OLD.value,'$.playlistDirectories') IS NOT json_extract(NEW.value,'$.playlistDirectories') OR json_extract(OLD.value,'$.playlistMirroringEnabled') IS NOT json_extract(NEW.value,'$.playlistMirroringEnabled') OR json_extract(OLD.value,'$.matchingLevel') IS NOT json_extract(NEW.value,'$.matchingLevel') OR json_extract(OLD.value,'$.flexibleMatching') IS NOT json_extract(NEW.value,'$.flexibleMatching')))
                            OR (NEW.key='playlistSync.v1' AND json_extract(OLD.value,'$.writesPaused') IS NOT json_extract(NEW.value,'$.writesPaused'))");
                    } else {
                        condition.push_str(&format!(
                            " OR {row}.key='application' OR {row}.key='playlistSync.v1'"
                        ));
                    }
                    condition.push_str(&format!(" OR {row}.key GLOB 'preferredAsset.*'"));
                    body.push_str(&format!("UPDATE playlist_sync_epoch SET global=generation WHERE id=1 AND {row}.key NOT GLOB 'preferredAsset.*';"));
                    body.push_str(&mark(&format!("SELECT collection_id FROM collection_members WHERE recording_id=substr({row}.key,16)
                        UNION SELECT e.collection_id FROM playlist_ordered_entries e JOIN catalog_listings l ON l.id=e.listing_id WHERE l.recording_id=substr({row}.key,16)
                        UNION SELECT 'favorites' WHERE EXISTS(SELECT 1 FROM recordings WHERE id=substr({row}.key,16) AND favorite=1)")));
                }
                _ => unreachable!(),
            }
            conn.execute_batch(&format!("CREATE TEMP TRIGGER playlist_sync_{}_{} AFTER {event} ON main.{table}{condition} BEGIN {body} END;", table, event.to_lowercase())).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

pub fn revisions(conn: &Connection) -> Result<Revisions, String> {
    let generation = conn
        .query_row(
            "SELECT generation FROM playlist_sync_epoch WHERE id=1",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    let external = conn
        .query_row("PRAGMA data_version", [], |row| row.get(0))
        .map_err(|e| e.to_string())?;
    Ok(Revisions {
        generation,
        external,
    })
}

/// Where the songs of the playlists are, their own files and the ones matched
/// to them. Asked of the database again only after something changed, so a
/// check at rest costs the same however large the library is.
pub(crate) fn watched_paths(
    connection: impl Fn() -> Result<Vec<String>, String>,
    key: (i64, i64, i64),
    cache: &Mutex<Cache>,
) -> Result<Arc<[String]>, String> {
    if let Some((held, paths)) = &cache.lock().map_err(|e| e.to_string())?.watched {
        if *held == key {
            return Ok(paths.clone());
        }
    }
    let paths: Arc<[String]> = connection()?.into();
    cache.lock().map_err(|e| e.to_string())?.watched = Some((key, paths.clone()));
    Ok(paths)
}

pub(crate) const WATCHED_PATHS_SQL: &str = "WITH member(recording_id) AS (
        SELECT recording_id FROM collection_members
        UNION SELECT l.recording_id FROM playlist_ordered_entries e CROSS JOIN catalog_listings l ON l.id=e.listing_id
        UNION SELECT id FROM recordings WHERE favorite=1)
    SELECT a.path FROM member m CROSS JOIN local_assets a ON a.recording_id=m.recording_id
    UNION SELECT a.path FROM member m CROSS JOIN catalog_listings l ON l.recording_id=m.recording_id
        CROSS JOIN local_match_dependencies d ON d.listing_id=l.id CROSS JOIN local_assets a ON a.id=d.asset_id
    ORDER BY 1";
