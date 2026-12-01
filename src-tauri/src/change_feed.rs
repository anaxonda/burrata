//! Durable automation cursors use a bounded ring rather than the process-local
//! playlist generation. Minimum API reader: 0.1.67. Older library readers can
//! open the database because the journal is additive and its triggers are TEMP.
use rusqlite::{functions::FunctionFlags, Connection};
use serde::Serialize;
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};

const CAPACITY: usize = 1_000;
pub(crate) const MAX_PAGE: usize = 500;

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum Kind {
    Library,
    Playlist,
    Settings,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Event {
    revision: u64,
    kind: Kind,
    entity_id: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Page {
    events: Vec<Event>,
    current_revision: u64,
    next_revision: u64,
    has_more: bool,
    reset_required: bool,
}

#[derive(Default)]
pub(crate) struct Ring {
    latest: u64,
    events: VecDeque<Event>,
}

pub(crate) fn install(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS automation_change_feed(
            slot INTEGER PRIMARY KEY,
            revision INTEGER UNIQUE NOT NULL,
            batch BLOB NOT NULL,
            kind INTEGER NOT NULL CHECK(kind IN (1,2,3)),
            entity_id TEXT NOT NULL,
            UNIQUE(batch,kind,entity_id)
        );",
    )?;

    // Shared across this writer's transaction lifecycle. The random prefix
    // prevents batch collisions across connections and profile restarts.
    let generation = Arc::new(AtomicU64::new(0));
    let batch_generation = generation.clone();
    let mut batch = [0; 24];
    batch[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    conn.create_scalar_function(
        "automation_feed_batch",
        0,
        FunctionFlags::SQLITE_UTF8,
        move |_| {
            batch[16..].copy_from_slice(&batch_generation.load(Ordering::Relaxed).to_le_bytes());
            Ok(batch.to_vec())
        },
    )?;
    let after_commit = generation.clone();
    conn.commit_hook(Some(move || {
        after_commit.fetch_add(1, Ordering::Relaxed);
        false
    }));
    conn.rollback_hook(Some(move || {
        generation.fetch_add(1, Ordering::Relaxed);
    }));

    for (table, id, kind, permitted, update) in [
        ("recordings", "id", 1, "1", "favorite,disposition,manual_metadata"),
        ("local_assets", "recording_id", 1, "1", "path,hash,payload,recording_id"),
        ("collections", "id", 2, "1", ""),
        ("collection_members", "collection_id", 2, "1", ""),
        ("playlist_ordered_entries", "collection_id", 2, "1", ""),
        ("settings", "key", 3, "ROW.key IN ('application','connections','playlistPreferences.v1','playlistHierarchy.v1','sidebarLayout.v1','playlistMirrorOptions.v1','playlistHistoryMirror.v1','playlistSync.v1','loudness.v1','playbackEngine.v1','includeRadioSongsInPlaybackHistory.v1') OR ROW.key GLOB 'preferredAsset.*'", "value"),
    ] {
        for (event, row) in [("INSERT", "NEW"), ("UPDATE", "NEW"), ("DELETE", "OLD")] {
            // A recording insert (including transient catalog cache entries)
            // becomes visible through the saved listing or local asset write.
            if table == "recordings" && event != "UPDATE" {
                continue;
            }
            let event_clause = if event == "UPDATE" && !update.is_empty() {
                format!("UPDATE OF {update}")
            } else {
                event.to_owned()
            };
            let mut guard = permitted.replace("ROW", row);
            if event == "UPDATE" && !update.is_empty() {
                let changed = update.split(',').map(|column|
                    format!("OLD.{column} IS NOT NEW.{column}")
                ).collect::<Vec<_>>().join(" OR ");
                guard = format!("({guard}) AND ({changed})");
            }
            conn.execute_batch(&trigger_sql(table, event, &event_clause, row, id, kind, &guard))?;
        }
    }
    install_listing_triggers(conn)
}

fn install_listing_triggers(conn: &Connection) -> rusqlite::Result<()> {
    for (event, clause, row, guard) in [
        ("INSERT", "INSERT", "NEW", "NEW.in_library=1"),
        ("UPDATE", "UPDATE OF in_library,metadata,recording_id", "NEW", "(NEW.in_library=1 OR OLD.in_library=1) AND (OLD.in_library IS NOT NEW.in_library OR OLD.metadata IS NOT NEW.metadata OR OLD.recording_id IS NOT NEW.recording_id)"),
        ("DELETE", "DELETE", "OLD", "OLD.in_library=1"),
    ] {
        conn.execute_batch(&trigger_sql("catalog_listings", event, clause, row, "recording_id", 1, guard))?;
    }
    Ok(())
}

fn trigger_sql(
    table: &str,
    event: &str,
    clause: &str,
    row: &str,
    id: &str,
    kind: u8,
    guard: &str,
) -> String {
    // Slot reuse is constant-size pruning. Large imports never accumulate
    // overflow rows and make no per-row DELETE or range sweep.
    format!(
        "CREATE TEMP TRIGGER automation_feed_{table}_{event}
         AFTER {clause} ON main.{table}
         WHEN ({guard}) AND length({row}.{id}) BETWEEN 1 AND 512
         BEGIN
            INSERT INTO automation_change_feed(slot,revision,batch,kind,entity_id)
            SELECT next % {CAPACITY},next,automation_feed_batch(),{kind},{row}.{id}
            FROM (SELECT coalesce(max(revision),0)+1 AS next FROM automation_change_feed)
            WHERE true
            ON CONFLICT(batch,kind,entity_id) DO NOTHING
            ON CONFLICT(slot) DO UPDATE SET revision=excluded.revision,batch=excluded.batch,
                kind=excluded.kind,entity_id=excluded.entity_id;
         END;"
    )
}

/// The library import already knows its complete input. Avoid writing journal
/// entries that would be evicted before the enclosing transaction commits.
pub(crate) fn mute_for_bulk_library(
    conn: &Connection,
    track_ids_json: &str,
) -> rusqlite::Result<bool> {
    let needs_triggers: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM json_each(?1) ids CROSS JOIN catalog_listings l ON l.id=ids.value) OR EXISTS(SELECT 1 FROM json_each(?1) WHERE length(value) NOT BETWEEN 1 AND 512)",
        [track_ids_json],
        |row| row.get(0),
    )?;
    if needs_triggers {
        // Let normal triggers compare actual old and new state for mixed imports.
        return Ok(false);
    }
    // TEMP trigger DDL is also transactional. A rollback restores the triggers,
    // while a successful import reinstalls them before the caller commits.
    conn.execute_batch(
        "DROP TRIGGER temp.automation_feed_catalog_listings_INSERT;
        DROP TRIGGER temp.automation_feed_catalog_listings_UPDATE;
        DROP TRIGGER temp.automation_feed_catalog_listings_DELETE;",
    )?;
    Ok(true)
}

pub(crate) fn worth_bulk_library(count: usize) -> bool {
    count > CAPACITY
}

pub(crate) fn record_bulk_library(conn: &Connection, track_ids_json: &str) -> rusqlite::Result<()> {
    conn.execute(
        "WITH baseline AS MATERIALIZED (
            SELECT coalesce(max(revision),0) AS revision FROM automation_change_feed
        ), tail AS (
            SELECT value AS recording_id, baseline.revision + CAST(key AS INTEGER) + 1 AS revision
            FROM baseline CROSS JOIN json_each(?1)
            WHERE CAST(key AS INTEGER) >= json_array_length(?1) - ?2
        )
        INSERT INTO automation_change_feed(slot,revision,batch,kind,entity_id)
        SELECT revision % ?2,revision,automation_feed_batch(),1,recording_id
        FROM tail WHERE true
        ON CONFLICT(batch,kind,entity_id) DO NOTHING
        ON CONFLICT(slot) DO UPDATE SET revision=excluded.revision,batch=excluded.batch,
            kind=excluded.kind,entity_id=excluded.entity_id",
        rusqlite::params![track_ids_json, CAPACITY as i64],
    )?;
    install_listing_triggers(conn)
}

impl Ring {
    pub(crate) fn page(
        &mut self,
        conn: &Connection,
        since: u64,
        limit: usize,
    ) -> rusqlite::Result<Page> {
        let latest: u64 = conn.query_row(
            "SELECT coalesce(max(revision),0) FROM automation_change_feed",
            [],
            |row| row.get(0),
        )?;
        if latest != self.latest {
            let mut statement = conn.prepare(
                "SELECT revision,kind,entity_id FROM automation_change_feed ORDER BY revision",
            )?;
            self.events = statement
                .query_map([], |row| {
                    let kind = match row.get::<_, u8>(1)? {
                        1 => Kind::Library,
                        2 => Kind::Playlist,
                        _ => Kind::Settings,
                    };
                    Ok(Event {
                        revision: row.get(0)?,
                        kind,
                        entity_id: row.get(2)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
            self.latest = self.events.back().map_or(0, |event| event.revision);
        }
        let current_revision = self.latest;
        let first = self.events.front().map_or(1, |event| event.revision);
        let reset_required = since < first.saturating_sub(1) || since > current_revision;
        let events: Vec<_> = if reset_required {
            Vec::new()
        } else {
            self.events
                .iter()
                .filter(|event| event.revision > since)
                .take(limit.clamp(1, MAX_PAGE))
                .cloned()
                .collect()
        };
        let next_revision = if reset_required {
            current_revision
        } else {
            events.last().map_or(since, |event| event.revision)
        };
        Ok(Page {
            events,
            current_revision,
            next_revision,
            has_more: next_revision < current_revision,
            reset_required,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn init(conn: &Connection) {
        conn.execute_batch(include_str!("schema.sql")).unwrap();
        conn.execute_batch("ALTER TABLE catalog_listings ADD COLUMN in_library INTEGER NOT NULL DEFAULT 0;
            CREATE TABLE playlist_ordered_entries(collection_id TEXT, position INTEGER, listing_id TEXT);
            PRAGMA foreign_keys=ON;").unwrap();
    }

    fn import(conn: &mut Connection, count: usize, journal: bool) {
        let staged = (0..count)
            .map(|index| format!("spotify:{index}"))
            .collect::<Vec<_>>();
        let tx = conn.transaction().unwrap();
        let ids = serde_json::to_string(&staged).unwrap();
        if journal && worth_bulk_library(count) {
            assert!(mute_for_bulk_library(&tx, &ids).unwrap());
        }
        for id in &staged {
            tx.prepare_cached("INSERT INTO works(id,title,artist) VALUES(?1,'Track','Artist')")
                .unwrap()
                .execute([id])
                .unwrap();
            tx.prepare_cached("INSERT INTO recordings(id,work_id) VALUES(?1,?1)")
                .unwrap()
                .execute([id])
                .unwrap();
            tx.prepare_cached("INSERT INTO catalog_listings(id,provider,provider_id,recording_id,source_url,metadata,updated_at)
                VALUES(?1,'spotify',?1,?1,'https://example.invalid',?2,'fixture')").unwrap().execute(
                rusqlite::params![id, serde_json::json!({"title":"Track","artist":"Artist","provenance":{"source":"catalog"}}).to_string()],
            ).unwrap();
            tx.prepare_cached("UPDATE catalog_listings SET in_library=1,metadata=json_set(metadata,'$.dateAdded','fixture') WHERE id=?1").unwrap().execute([id]).unwrap();
        }
        if journal && worth_bulk_library(count) {
            record_bulk_library(&tx, &ids).unwrap();
        }
        tx.commit().unwrap();
    }

    #[test]
    fn transaction_coalescing_restart_and_excluded_tables() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("feed.sqlite");
        let mut conn = Connection::open(&path).unwrap();
        init(&conn);
        install(&conn).unwrap();
        import(&mut conn, 2, true);
        let tx = conn.transaction().unwrap();
        tx.execute_batch(
            "UPDATE recordings SET favorite=1 WHERE id='spotify:0';
            UPDATE recordings SET disposition='shortlist' WHERE id='spotify:0';
            INSERT INTO collections VALUES ('playlist','Mix');
            INSERT INTO collection_members VALUES ('playlist','spotify:0',0);
            INSERT INTO settings VALUES ('application','{\"value\":\"secret\"}');
            INSERT INTO settings VALUES ('nativePlaybackSession.v1','{}');",
        )
        .unwrap();
        tx.commit().unwrap();
        let tx = conn.transaction().unwrap();
        tx.execute("DELETE FROM settings", []).unwrap();
        tx.rollback().unwrap();
        let page = Ring::default().page(&conn, 2, 500).unwrap();
        assert_eq!(page.current_revision, 5);
        assert_eq!(
            page.events
                .iter()
                .map(|event| event.kind)
                .collect::<Vec<_>>(),
            [Kind::Library, Kind::Playlist, Kind::Settings]
        );
        assert!(!serde_json::to_string(&page).unwrap().contains("secret"));
        drop(conn);
        let conn = Connection::open(&path).unwrap();
        install(&conn).unwrap();
        let page = Ring::default().page(&conn, 2, 1).unwrap();
        assert_eq!(page.next_revision, 3);
        assert!(page.has_more);
    }

    #[test]
    fn bulk_import_retains_only_the_tail_and_signals_reset() {
        let mut conn = Connection::open_in_memory().unwrap();
        init(&conn);
        install(&conn).unwrap();
        import(&mut conn, 1_200, true);
        let mut ring = Ring::default();
        let stale = ring.page(&conn, 0, 500).unwrap();
        assert!(stale.reset_required);
        assert_eq!(stale.next_revision, 1200);
        let retained = ring.page(&conn, 200, 501).unwrap();
        assert_eq!(retained.events.len(), 500);
        assert_eq!(retained.events[0].revision, 201);
        assert_eq!(ring.events.len(), CAPACITY);
    }

    #[test]
    fn aborted_bulk_import_restores_transactional_listing_triggers() {
        let mut conn = Connection::open_in_memory().unwrap();
        init(&conn);
        install(&conn).unwrap();
        let tx = conn.transaction().unwrap();
        assert!(mute_for_bulk_library(&tx, r#"["spotify:0"]"#).unwrap());
        tx.rollback().unwrap();

        import(&mut conn, 2, true);
        let page = Ring::default().page(&conn, 0, 500).unwrap();
        assert_eq!(page.current_revision, 2);
        assert_eq!(page.events.len(), 2);
    }

    #[test]
    #[ignore = "local 10,000-track change-feed overhead benchmark"]
    fn import_10000_overhead() {
        let mut baseline = Vec::new();
        let mut journal = Vec::new();
        for sample in 0..8 {
            for enabled in [sample % 2 == 1, sample % 2 == 0] {
                let mut conn = Connection::open_in_memory().unwrap();
                init(&conn);
                if enabled {
                    install(&conn).unwrap();
                }
                let start = std::time::Instant::now();
                import(&mut conn, 10_000, enabled);
                let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                if sample != 0 {
                    if enabled {
                        journal.push(elapsed);
                    } else {
                        baseline.push(elapsed);
                    }
                }
            }
        }
        baseline.sort_by(f64::total_cmp);
        journal.sort_by(f64::total_cmp);
        let baseline_ms = baseline[baseline.len() / 2];
        let journal_ms = journal[journal.len() / 2];
        let overhead = 100.0 * (journal_ms / baseline_ms - 1.0);
        println!("10k import, 7 paired samples, median baseline {baseline_ms:.2} ms, feed {journal_ms:.2} ms, overhead {overhead:.2}%");
        assert!(overhead < 10.0, "change-feed import overhead exceeded 10%");
    }
}
