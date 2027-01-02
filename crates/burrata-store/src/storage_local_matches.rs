//! Read-only reuse of registered files across catalog listings. The recording
//! graph is never merged: each request is checked against the current policy.
use super::*;
use burrata_core::ownership_types::{Decision, Evidence, RecordingQuery};
use burrata_core::recording_match::{
    Comparison, MatchAction, MatchLevel, MatchRelationship, MatchStage,
};
const CANDIDATE_LIMIT: usize = 64;
const LISTING_LIMIT: usize = 256;

const CANDIDATE_SQL: &str = r#"
SELECT a.id,a.path,a.hash,a.payload FROM local_assets a
JOIN recordings r ON r.id=a.recording_id
WHERE json_valid(a.payload)
  AND CAST(json_extract(a.payload,'$.durationSeconds') AS REAL) BETWEEN ?1 AND ?2
  AND artist_match_key(COALESCE(json_extract(r.manual_metadata,'$.artist'),
      json_extract(a.payload,'$.track.artist'))) IN (SELECT artist_key FROM request_local_match_artist_keys)
  AND local_recording_title_key(COALESCE(json_extract(r.manual_metadata,'$.title'),
      json_extract(a.payload,'$.track.title')))=?3
  AND length(a.payload)<=262144
ORDER BY a.rowid LIMIT ?4
"#;

/// The same candidates as [`CANDIDATE_SQL`], read from the persisted keys of
/// [`ensure_asset_keys`] instead of parsing every asset's JSON for each request.
const KEYED_CANDIDATE_SQL: &str = r#"
SELECT a.id,a.path,a.hash,a.payload FROM local_asset_match_keys k
JOIN local_assets a ON a.id=k.asset_id
WHERE k.title_key=?3 AND k.duration BETWEEN ?1 AND ?2
  AND k.artist_key IN (SELECT artist_key FROM request_local_match_artist_keys)
ORDER BY a.rowid LIMIT ?4
"#;

const LISTING_SQL: &str = r#"
SELECT l.id,l.metadata,r.favorite,r.disposition,r.manual_metadata
FROM catalog_listings l JOIN recordings r ON r.id=l.recording_id
JOIN page_local_match_keys k ON k.listing_id=l.id
-- Candidate listing lookup intentionally keys only title/runtime here; each
-- bounded candidate is rechecked by `find` using request-scoped verified
-- artist aliases and the same exact relationship scorer as direct reuse.
WHERE k.duration BETWEEN ?1 AND ?2 AND k.title=?3
AND length(l.metadata)<=262144
LIMIT ?4
"#;

pub(super) fn title_key(value: &str) -> Option<String> {
    let parsed = burrata_core::recording_identity::parse_recording_text(value);
    (!parsed.parsing_incomplete)
        .then_some(parsed.normalized_title_key)
        .flatten()
}

pub(super) fn register_title_key(conn: &Connection) -> Result<()> {
    // Query-only function: persisted indexes intentionally do not depend on it.
    conn.create_scalar_function(
        "local_recording_title_key",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |context| {
            Ok(context
                .get::<Option<String>>(0)?
                .as_deref()
                .and_then(title_key))
        },
    )
    .map_err(err)
}

pub(super) fn install(conn: &Connection) -> Result<()> {
    // Persistent indexes use only SQLite built-ins. Backup/restore and older
    // executables can read/write the profile without app-specific functions.
    conn.execute_batch("DROP INDEX IF EXISTS local_asset_artist_runtime_v1;
        DROP INDEX IF EXISTS local_listing_artist_runtime_v1;
        DROP INDEX IF EXISTS local_manual_artist_v1;
        CREATE INDEX IF NOT EXISTS local_asset_runtime_v1 ON local_assets(CAST(json_extract(payload,'$.durationSeconds') AS REAL)) WHERE json_valid(payload);
        CREATE INDEX IF NOT EXISTS local_listing_runtime_v1 ON catalog_listings(CAST(json_extract(metadata,'$.durationSeconds') AS REAL)) WHERE json_valid(metadata);
        CREATE INDEX IF NOT EXISTS local_manual_runtime_v1 ON recordings(CAST(json_extract(manual_metadata,'$.durationSeconds') AS REAL)) WHERE json_valid(manual_metadata);
        CREATE TEMP TABLE IF NOT EXISTS local_match_dependencies(listing_id TEXT NOT NULL,asset_id TEXT NOT NULL,PRIMARY KEY(listing_id,asset_id));
        CREATE INDEX IF NOT EXISTS local_match_dependencies_asset ON local_match_dependencies(asset_id);
        CREATE TABLE IF NOT EXISTS local_asset_match_keys(asset_id TEXT PRIMARY KEY,artist_key TEXT,title_key TEXT,duration REAL,revision INTEGER NOT NULL);
        CREATE INDEX IF NOT EXISTS local_asset_match_keys_title_runtime ON local_asset_match_keys(title_key,duration);
        -- The files still to be keyed, noted by the triggers, so a read need
        -- not look through every file to learn that none is. The state row
        -- says a whole pass was made for this key revision.
        CREATE TABLE IF NOT EXISTS local_asset_match_keys_pending(asset_id TEXT PRIMARY KEY);
        CREATE TABLE IF NOT EXISTS local_asset_match_keys_state(id INTEGER PRIMARY KEY CHECK(id=1), revision INTEGER NOT NULL);
        CREATE TRIGGER IF NOT EXISTS local_asset_match_keys_pending_insert AFTER INSERT ON local_assets
            BEGIN INSERT INTO local_asset_match_keys_pending(asset_id) SELECT NEW.id WHERE NOT EXISTS(SELECT 1 FROM local_asset_match_keys_pending WHERE asset_id=NEW.id); END;
        CREATE TRIGGER IF NOT EXISTS local_asset_match_keys_pending_update AFTER UPDATE OF id,recording_id,payload ON local_assets
            BEGIN INSERT INTO local_asset_match_keys_pending(asset_id) SELECT NEW.id WHERE NOT EXISTS(SELECT 1 FROM local_asset_match_keys_pending WHERE asset_id=NEW.id); END;
        CREATE TRIGGER IF NOT EXISTS local_asset_match_keys_pending_key_delete AFTER DELETE ON local_asset_match_keys
            BEGIN INSERT INTO local_asset_match_keys_pending(asset_id) SELECT OLD.asset_id WHERE NOT EXISTS(SELECT 1 FROM local_asset_match_keys_pending WHERE asset_id=OLD.asset_id); END;
        CREATE TRIGGER IF NOT EXISTS local_asset_match_keys_asset_update AFTER UPDATE OF id,recording_id,payload ON local_assets
            BEGIN DELETE FROM local_asset_match_keys WHERE asset_id=OLD.id; END;
        CREATE TRIGGER IF NOT EXISTS local_asset_match_keys_asset_delete AFTER DELETE ON local_assets
            BEGIN DELETE FROM local_asset_match_keys WHERE asset_id=OLD.id; END;
        CREATE TRIGGER IF NOT EXISTS local_asset_match_keys_manual_update AFTER UPDATE OF manual_metadata ON recordings
            WHEN OLD.manual_metadata IS NOT NEW.manual_metadata
            BEGIN DELETE FROM local_asset_match_keys WHERE asset_id IN (SELECT id FROM local_assets WHERE recording_id=NEW.id); END;")
        .map_err(err)?;
    // Backfill once for an existing library: later opens find nothing stale.
    // Each open still looks once through every file, reading only: keys can be
    // lost where no trigger sees it, and the state row must not hide that.
    let lost: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM local_assets a JOIN recordings r ON r.id=a.recording_id
             WHERE NOT EXISTS(SELECT 1 FROM local_asset_match_keys k WHERE k.asset_id=a.id AND k.revision=?1))",
            [KEY_REVISION],
            |row| row.get(0),
        )
        .map_err(err)?;
    if lost {
        conn.execute("DELETE FROM local_asset_match_keys_state", [])
            .map_err(err)?;
    }
    ensure_asset_keys(conn)
}

const DEPENDENCY_TABLE_DDL: &str = "CREATE TEMP TABLE IF NOT EXISTS local_match_dependencies(listing_id TEXT NOT NULL,asset_id TEXT NOT NULL,PRIMARY KEY(listing_id,asset_id));";

/// Scratch copy of the dependency table on a reader connection. Rows found
/// there are moved to the writer's table by `drain_dependency_scratch` and
/// `record_dependencies`, so the writer's table stays the single source.
pub(super) fn install_dependency_scratch(conn: &Connection) -> Result<()> {
    conn.execute_batch(DEPENDENCY_TABLE_DDL).map_err(err)
}

pub(super) fn drain_dependency_scratch(conn: &Connection) -> Result<Vec<(String, String)>> {
    let rows = {
        let mut statement = conn
            .prepare("SELECT listing_id,asset_id FROM local_match_dependencies")
            .map_err(err)?;
        let rows = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(err)?
            .collect::<std::result::Result<Vec<(String, String)>, _>>()
            .map_err(err)?;
        rows
    };
    conn.execute("DELETE FROM local_match_dependencies", [])
        .map_err(err)?;
    Ok(rows)
}

pub(super) fn record_dependencies(conn: &Connection, rows: &[(String, String)]) -> Result<()> {
    let mut insert = conn
        .prepare_cached(
            "INSERT OR IGNORE INTO local_match_dependencies(listing_id,asset_id) VALUES(?1,?2)",
        )
        .map_err(err)?;
    for (listing, asset) in rows {
        insert.execute(params![listing, asset]).map_err(err)?;
    }
    Ok(())
}

fn runtime_window(duration: f64) -> (f64, f64) {
    let margin = (duration * 0.1).max(10.);
    (duration - margin, duration + margin)
}

fn artist_keys(request: &Track, aliases: &[Track]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    std::iter::once(&request.artist)
        .chain(aliases.iter().map(|alias| &alias.artist))
        .map(|artist| normalize_artist_name(artist))
        .filter(|key| !key.is_empty() && seen.insert(key.clone()))
        .take(64)
        .collect()
}

fn install_artist_keys(conn: &Connection, keys: &[String]) -> Result<()> {
    conn.execute_batch("CREATE TEMP TABLE IF NOT EXISTS request_local_match_artist_keys(artist_key TEXT PRIMARY KEY); DELETE FROM request_local_match_artist_keys;")
        .map_err(err)?;
    let mut insert = conn
        .prepare_cached(
            "INSERT OR IGNORE INTO request_local_match_artist_keys(artist_key) VALUES(?1)",
        )
        .map_err(err)?;
    for key in keys {
        insert.execute([key]).map_err(err)?;
    }
    Ok(())
}

fn candidate(asset: &LocalAsset) -> Option<Candidate> {
    // Prefer the acquired source's retained observations over tags copied from
    // a requested catalog entry. They remain tied to this registered file.
    if let Some(raw) = asset
        .track
        .provenance
        .get("audioCandidate")
        .filter(|v| !v.is_null())
    {
        let mut candidate: Candidate = serde_json::from_value(raw.clone()).ok()?;
        candidate.duration_seconds = asset.duration_seconds;
        candidate.permission = "owned".into();
        if let Some(metadata) = candidate
            .source_metadata
            .as_mut()
            .and_then(|v| v.as_object_mut())
        {
            metadata.insert("duration".into(), serde_json::json!(asset.duration_seconds));
        }
        return Some(candidate);
    }
    let t = &asset.track;
    let title = t
        .version
        .as_deref()
        .filter(|v| !v.trim().is_empty())
        .map(|v| format!("{} ({v})", t.title))
        .unwrap_or_else(|| t.title.clone());
    let duration = asset.duration_seconds;
    Some(Candidate {
        id: format!("local:{}", asset.id),
        provider: "local".into(),
        url: format!("local:{}", asset.id),
        title: title.clone(),
        uploader: Some(t.artist.clone()),
        duration_seconds: duration,
        permission: "owned".into(),
        source_metadata: Some(serde_json::json!({"track":title,"artist":t.artist,
            "duration":duration,"isrc":t.isrc,"sourceMetadataOrigin":"registeredLocalAsset"})),
        ..Default::default()
    })
}

pub(super) fn accepts(request: &Track, asset: &LocalAsset, settings: &Settings) -> bool {
    accepts_with_aliases(request, asset, settings, &crate::hooks::NoAliasContext)
}

#[doc(hidden)]
pub fn accepts_with_aliases(
    request: &Track,
    asset: &LocalAsset,
    settings: &Settings,
    aliases: &dyn crate::hooks::ArtistAliasContext,
) -> bool {
    let exact_youtube_music =
        burrata_core::playback_selection::exact_youtube_music_selection(request);
    if matches!(
        request.provider.as_str(),
        "local" | "radio" | "soundcloud" | "import" | "relisten" | "archive78"
    ) || (!exact_youtube_music
        && (request.provider == "youtube"
            || burrata_core::playback_selection::source_resolution_is_pinned(
                request, false, settings, false,
            )))
        || request.provenance.get("portablePlaybackSource").is_some()
        || request.playback_range.is_some()
        || asset.track.playback_range.is_some()
        || asset.track.provenance["automaticExcerpt"].is_object()
        || asset.track.provenance["chapter"].is_object()
        || !request
            .duration_seconds
            .is_some_and(|d| d.is_finite() && d > 0.)
        || !asset
            .duration_seconds
            .is_some_and(|d| d.is_finite() && d > 0.)
    {
        return false;
    }
    let Some(candidate) = candidate(asset) else {
        return false;
    };
    if exact_youtube_music {
        return candidate.provider == "youtube"
            && candidate.id == request.id
            && burrata_core::source_url::validate_source_url(&candidate.url, "youtube").is_ok()
            && burrata_core::source_url::youtube_video_id(&candidate.url).as_deref()
                == Some(request.provider_id.as_str())
            && request
                .duration_seconds
                .zip(asset.duration_seconds)
                .is_some_and(|(expected, actual)| (expected - actual).abs() <= 2.0);
    }
    let exact_accept = |assessment: burrata_core::recording_match::MatchAssessment| {
        assessment.action == MatchAction::Accept
            && assessment.relationship == MatchRelationship::Exact
    };
    let assessment_accepted = exact_accept(burrata_core::recording_match::assess_with_options(
        request,
        &candidate,
        settings.matching_level,
        MatchStage::Resolved,
        &settings.flexible_matching,
    )) || aliases.tracks().iter().any(|alias| {
        let Some(credits) = aliases.matching_verified_credit_names(request, &alias.artist) else {
            return false;
        };
        exact_accept(
            burrata_core::recording_match::assess_with_primary_credit_override_and_options(
                alias,
                &candidate,
                settings.matching_level,
                MatchStage::Resolved,
                &credits,
                &settings.flexible_matching,
            ),
        )
    });
    // A downloaded badge describes this recording, not an optional substitute.
    assessment_accepted
}

fn effective_asset(conn: &Connection, row: &AssetHydrationRow) -> Result<Option<LocalAsset>> {
    if !burrata_core::local_source::is_file_without_host(Path::new(&row.1)) {
        return Ok(None);
    }
    let mut asset: LocalAsset = decode(row.3.clone())?;
    // Apply saved user edits without recursively hydrating another local match.
    let (values,recording_id): (RecordingHydration,String) = conn.query_row("SELECT r.favorite,r.disposition,r.manual_metadata,r.id FROM recordings r JOIN local_assets a ON a.recording_id=r.id WHERE a.id=?1", [&row.0],
        |r| Ok(((r.get(0)?,r.get(1)?,r.get(2)?),r.get(3)?))).map_err(err)?;
    asset.id = row.0.clone();
    asset.recording_id = recording_id;
    asset.track = apply_hydration_metadata(asset.track, values)?.0;
    asset.path = row.1.clone();
    asset.hash = row.2.clone();
    Ok(Some(asset))
}

pub(super) fn effective_file(conn: &Connection, row: &AssetHydrationRow) -> Result<LocalAsset> {
    let mut asset = effective_asset(conn, row)?.ok_or("Local file disappeared during matching")?;
    asset.track.local_path = Some(asset.path.clone());
    asset.track.asset_id = Some(asset.id.clone());
    asset.track.local_availability = "available".into();
    Ok(asset)
}

pub(super) fn find(
    hooks: &dyn crate::hooks::StoreHooks,
    conn: &Connection,
    request: &Track,
    settings: &Settings,
) -> Result<Option<AssetHydrationRow>> {
    // A read-only connection cannot refresh the keys: it scans the payloads instead.
    let keyed = ensure_asset_keys(conn).is_ok();
    find_with_keys(hooks, conn, request, settings, keyed)
}

/// Bump when the key functions change meaning: every stored key is then recomputed.
const KEY_REVISION: i64 = 1;

/// Brings the persisted match keys up to date: one row per asset holding the normalized
/// artist and title keys and the runtime that [`CANDIDATE_SQL`] derives from its payload.
/// Whether any row is missing is remembered in the database: looking through
/// every file on each read cost gigabytes of reading per song in a big library.
/// Triggers (built-in SQL only, so older executables keep them valid) delete a row when
/// the asset's payload or recording, or the recording's manual metadata, changes; this
/// recomputes only the missing or outdated rows, so it is cheap when nothing changed.
/// Assets whose payload the candidate query would skip keep NULL keys and never match.
pub(super) fn ensure_asset_keys(conn: &Connection) -> Result<()> {
    #[cfg(any(test, feature = "test-support"))]
    history_counts::checked_keys();
    key_noted_files(conn)
}

/// [`ensure_asset_keys`] for a caller getting the writes out of the way
/// before it reads; not counted as one of its lookups.
pub(super) fn key_noted_files(conn: &Connection) -> Result<()> {
    // A note whose recording is not there yet cannot be settled and does not
    // count: writing on every read for it kept the database locked.
    let (whole, waiting): (bool, bool) = conn
        .query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM local_asset_match_keys_state WHERE revision=?1),
                EXISTS(SELECT 1 FROM local_asset_match_keys_pending p WHERE
                    NOT EXISTS(SELECT 1 FROM local_assets a WHERE a.id=p.asset_id)
                    OR EXISTS(SELECT 1 FROM local_assets a JOIN recordings r ON r.id=a.recording_id
                        WHERE a.id=p.asset_id))",
            [KEY_REVISION],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(err)?;
    if !whole && !waiting {
        return Ok(());
    }
    if whole {
        // A batch at a time, so that other writers get their turn. A file saved
        // meanwhile is noted by its trigger, and the state row comes last.
        while fill_keys(
            conn,
            "SELECT * FROM local_assets",
            "NOT EXISTS(SELECT 1 FROM local_asset_match_keys k WHERE k.asset_id=a.id AND k.revision=?1)",
            KEY_BATCH,
        )? == KEY_BATCH as usize
        {}
    }
    // One transaction: a file saved in between must not be counted as keyed.
    conn.execute_batch("SAVEPOINT match_keys").map_err(err)?;
    let settled = settle_noted(conn, whole);
    conn.execute_batch(if settled.is_ok() {
        "RELEASE match_keys"
    } else {
        "ROLLBACK TO match_keys; RELEASE match_keys"
    })
    .map_err(err)?;
    settled
}

/// Keys the noted files and drops the notes that are done with.
fn settle_noted(conn: &Connection, whole: bool) -> Result<()> {
    // Noted files are keyed again even where a key is there: a row replaced in
    // place fires no delete. They are looked up by id, not by reading them all.
    fill_keys(
        conn,
        "SELECT * FROM local_assets WHERE id IN (SELECT asset_id FROM local_asset_match_keys_pending)",
        "a.id IN (SELECT asset_id FROM local_asset_match_keys_pending)",
        -1,
    )?;
    conn.execute(
        "DELETE FROM local_asset_match_keys_pending WHERE
            NOT EXISTS(SELECT 1 FROM local_assets a WHERE a.id=local_asset_match_keys_pending.asset_id)
            OR EXISTS(SELECT 1 FROM local_asset_match_keys k WHERE k.asset_id=local_asset_match_keys_pending.asset_id AND k.revision=?1)",
        [KEY_REVISION],
    )
    .map_err(err)?;
    if whole {
        // Files whose recording is missing are noted, to be keyed when it appears.
        conn.execute_batch(
            "INSERT INTO local_asset_match_keys_pending(asset_id) SELECT a.id FROM local_assets a
             WHERE NOT EXISTS(SELECT 1 FROM recordings r WHERE r.id=a.recording_id)
                AND NOT EXISTS(SELECT 1 FROM local_asset_match_keys_pending p WHERE p.asset_id=a.id)",
        )
        .map_err(err)?;
        conn.execute(
            "INSERT OR REPLACE INTO local_asset_match_keys_state(id,revision) VALUES(1,?1)",
            [KEY_REVISION],
        )
        .map_err(err)?;
    }
    Ok(())
}

const KEY_BATCH: i64 = 1000;

/// Writes keys for one batch of `files` that meet `which`; returns how many.
/// A negative `limit` means all of them.
fn fill_keys(conn: &Connection, files: &str, which: &str, limit: i64) -> Result<usize> {
    conn.execute(
        &format!("INSERT OR REPLACE INTO local_asset_match_keys(asset_id,artist_key,title_key,duration,revision)
         SELECT a.id,
            CASE WHEN eligible THEN artist_match_key(COALESCE(json_extract(r.manual_metadata,'$.artist'),
                json_extract(a.payload,'$.track.artist'))) END,
            CASE WHEN eligible THEN local_recording_title_key(COALESCE(json_extract(r.manual_metadata,'$.title'),
                json_extract(a.payload,'$.track.title'))) END,
            CASE WHEN eligible THEN CAST(json_extract(a.payload,'$.durationSeconds') AS REAL) END,
            ?1
         FROM (SELECT f.*, (json_valid(f.payload) AND length(f.payload)<=262144) AS eligible FROM ({files}) f) a
         JOIN recordings r ON r.id=a.recording_id
         WHERE {which} LIMIT {limit}"),
        [KEY_REVISION],
    )
    .map_err(err)
}

pub(super) fn find_with_keys(
    hooks: &dyn crate::hooks::StoreHooks,
    conn: &Connection,
    request: &Track,
    settings: &Settings,
    keyed: bool,
) -> Result<Option<AssetHydrationRow>> {
    #[cfg(any(test, feature = "test-support"))]
    history_counts::matched();
    if title_key(&request.title).is_none() {
        return Ok(None);
    }
    if matches!(
        request.provider.as_str(),
        "local" | "radio" | "soundcloud" | "import" | "relisten" | "archive78"
    ) || (request.provider == "youtube"
        && !burrata_core::playback_selection::exact_youtube_music_selection(request))
    {
        return Ok(None);
    }
    let Some(duration) = request
        .duration_seconds
        .filter(|d| d.is_finite() && *d > 0.)
    else {
        return Ok(None);
    };
    let artist = normalize_artist_name(&request.artist);
    if artist.is_empty() {
        return Ok(None);
    }
    let (min, max) = runtime_window(duration);
    let aliases = hooks.cached_local_playback_artist_aliases(conn, request);
    install_artist_keys(conn, &artist_keys(request, aliases.tracks()))?;
    let mut stmt = conn
        .prepare_cached(if keyed {
            KEYED_CANDIDATE_SQL
        } else {
            CANDIDATE_SQL
        })
        .map_err(err)?;
    let rows = stmt
        .query_map(
            params![
                min,
                max,
                title_key(&request.title),
                (CANDIDATE_LIMIT + 1) as i64
            ],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .map_err(err)?
        .collect::<std::result::Result<Vec<AssetHydrationRow>, _>>()
        .map_err(err)?;
    if rows.len() > CANDIDATE_LIMIT {
        return Ok(None);
    }
    // Remember candidate dependencies, including currently missing files. This
    // stores no matching decision and never changes catalog recording identity.
    // The existing mirror watcher uses them for cheap file metadata stamps.
    for row in &rows {
        conn.execute("INSERT OR IGNORE INTO local_match_dependencies SELECT id,?2 FROM catalog_listings WHERE id=?1", params![request.id,row.0]).map_err(err)?;
    }
    let mut found = None;
    for row in rows {
        if let Some(asset) = effective_asset(conn, &row)? {
            if accepts_with_aliases(request, &asset, settings, aliases.as_ref()) {
                if found.is_some() {
                    return Ok(None);
                } // ambiguous files fail closed
                found = Some(row);
            }
        }
    }
    Ok(found)
}

pub(super) fn selected_with_keys(
    hooks: &dyn crate::hooks::StoreHooks,
    conn: &Connection,
    request: &Track,
    settings: &Settings,
    keyed: bool,
) -> Result<Option<SelectedHydrationAsset>> {
    let Some(row) = find_with_keys(hooks, conn, request, settings, keyed)? else {
        return Ok(None);
    };
    // File reuse only supplies a path/badge. Keep catalog metadata and its sort
    // projections intact; technical facts remain available via the file list.
    Ok(Some((row, None, true)))
}

pub(super) fn populate_available(
    hooks: &dyn crate::hooks::StoreHooks,
    conn: &Connection,
    settings: &Settings,
) -> Result<()> {
    conn.execute_batch("CREATE TEMP TABLE IF NOT EXISTS page_local_matches(listing_id TEXT PRIMARY KEY); DELETE FROM page_local_matches;").map_err(err)?;
    conn.execute_batch("CREATE TEMP TABLE IF NOT EXISTS page_local_match_checks(listing_id TEXT PRIMARY KEY); DELETE FROM page_local_match_checks;").map_err(err)?;
    // Build small, disposable keys once for this filter request. Keeping these
    // in SQLite avoids repeatedly normalizing every duration-compatible listing
    // for each asset, without persistent UDF indexes or stale background caches.
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS page_local_match_keys(
        listing_id TEXT PRIMARY KEY, artist TEXT, duration REAL, title TEXT);
        CREATE INDEX IF NOT EXISTS page_local_match_keys_artist_runtime
        ON page_local_match_keys(artist,duration);
        CREATE INDEX IF NOT EXISTS page_local_match_keys_title_runtime
        ON page_local_match_keys(title,duration);
        DELETE FROM page_local_match_keys;
        INSERT INTO page_local_match_keys(listing_id,artist,duration,title)
        SELECT l.id,artist_match_key(COALESCE(json_extract(r.manual_metadata,'$.artist'),
            json_extract(l.metadata,'$.artist'))),
            CAST(COALESCE(json_extract(r.manual_metadata,'$.durationSeconds'),
            json_extract(l.metadata,'$.durationSeconds')) AS REAL),
            local_recording_title_key(COALESCE(json_extract(r.manual_metadata,'$.title'),
            json_extract(l.metadata,'$.title')))
        FROM catalog_listings l JOIN recordings r ON r.id=l.recording_id
        WHERE json_valid(l.metadata) AND json_valid(r.manual_metadata)
            AND length(l.metadata)<=262144;",
    )
    .map_err(err)?;
    // Stream assets rather than materializing the entire library's payloads.
    let mut assets = conn
        .prepare_cached(
            "SELECT id,path,hash,payload FROM local_assets WHERE length(payload)<=262144",
        )
        .map_err(err)?;
    let rows = assets
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .map_err(err)?;
    for row in rows {
        let row: AssetHydrationRow = row.map_err(err)?;
        let Some(asset) = effective_asset(conn, &row)? else {
            continue;
        };
        let Some(duration) = asset.duration_seconds.filter(|d| d.is_finite() && *d > 0.) else {
            continue;
        };
        if normalize_artist_name(&asset.track.artist).is_empty() {
            continue;
        }
        let (min, max) = runtime_window(duration);
        let rows = {
            let mut stmt = conn.prepare_cached(LISTING_SQL).map_err(err)?;
            let mapped = stmt
                .query_map(
                    params![
                        min,
                        max,
                        title_key(&asset.track.title),
                        (LISTING_LIMIT + 1) as i64
                    ],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            (r.get(2)?, r.get(3)?, r.get(4)?),
                        ))
                    },
                )
                .map_err(err)?;
            mapped
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(err)?
        };
        if rows.len() > LISTING_LIMIT {
            continue;
        }
        for (id, raw, values) in rows {
            if conn
                .execute(
                    "INSERT OR IGNORE INTO page_local_match_checks(listing_id) VALUES(?1)",
                    [&id],
                )
                .map_err(err)?
                == 0
            {
                continue;
            }
            let request = apply_hydration_metadata(decode(raw)?, values)?.0;
            if find(hooks, conn, &request, settings)?.is_some() {
                conn.execute(
                    "INSERT OR IGNORE INTO page_local_matches(listing_id) VALUES(?1)",
                    [id],
                )
                .map_err(err)?;
            }
        }
    }
    Ok(())
}

// Parse the stored metadata once per batch. Only the bounded matching rows
// bring full payloads into Rust. A capped request is ambiguous even if one
// visible row proves ownership: omitted rows could change the count or identity.
const OWNERSHIP_SQL: &str = r#"
WITH asset_keys AS MATERIALIZED (
    SELECT a.rowid AS asset_row,
        local_recording_title_key(COALESCE(json_extract(r.manual_metadata,'$.title'),
            json_extract(a.payload,'$.track.title'))) AS title,
        artist_match_key(COALESCE(json_extract(r.manual_metadata,'$.artist'),
            json_extract(a.payload,'$.track.artist'))) AS artist,
        CAST(json_extract(a.payload,'$.durationSeconds') AS REAL) AS duration,
        upper(replace(trim(COALESCE(
            json_extract(a.payload,'$.track.provenance.audioCandidate.sourceMetadata.isrc'),
            json_extract(a.payload,'$.track.isrc')
        )), '-', '')) AS isrc,
        CASE WHEN json_extract(a.payload,'$.track.provenance.catalog.verified') = 1
             AND json_extract(a.payload,'$.track.provenance.catalog.provider') = 'musicbrainz'
             THEN lower(json_extract(a.payload,'$.track.provenance.catalog.recordingId'))
             WHEN json_extract(a.payload,'$.track.provider') = 'musicbrainz'
             THEN lower(json_extract(a.payload,'$.track.providerId'))
        END AS mbid,
        json_extract(a.payload,'$.track.provider') AS provider,
        json_extract(a.payload,'$.track.providerId') AS provider_id
    FROM local_assets a JOIN recordings r ON r.id = a.recording_id
    WHERE length(a.payload) <= 262144 AND json_valid(a.payload)
), candidates AS MATERIALIZED (
    SELECT request.key AS request_index, (
        SELECT json_group_array(asset_row) FROM (
            SELECT k.asset_row FROM asset_keys k
            WHERE (k.title = json_extract(request.value,'$.title')
                AND k.artist = json_extract(request.value,'$.artist')
                AND k.duration BETWEEN json_extract(request.value,'$.minDuration')
                                   AND json_extract(request.value,'$.maxDuration'))
                OR k.isrc = json_extract(request.value,'$.isrc')
                OR k.mbid IN (SELECT value FROM json_each(request.value,'$.recordingMbids'))
                OR (k.provider, k.provider_id) IN (
                    SELECT json_extract(value,'$.provider'), json_extract(value,'$.id')
                    FROM json_each(request.value,'$.providerRefs'))
            LIMIT ?2
        )
    ) AS asset_rows
    FROM json_each(?1) request
)
SELECT c.request_index, json_array_length(c.asset_rows), a.id, a.path, a.payload,
    r.favorite, r.disposition, r.manual_metadata, a.recording_id, s.value
FROM candidates c
JOIN json_each(CASE WHEN json_array_length(c.asset_rows) = ?2
    THEN '[null]' ELSE c.asset_rows END) hit
LEFT JOIN local_assets a ON a.rowid = hit.value
LEFT JOIN recordings r ON r.id = a.recording_id
LEFT JOIN settings s ON s.key = ('preferredAsset.' || a.recording_id)
"#;

impl Store {
    pub fn ownership_decisions(&self, queries: &[RecordingQuery]) -> Result<Vec<Decision>> {
        if queries.is_empty() {
            return Ok(Vec::new());
        }
        let mut matches: Vec<_> = queries
            .iter()
            .map(|_| OwnershipMatches::default())
            .collect();
        let keys: Vec<_> = queries
            .iter()
            .map(|query| {
                let track = &query.track;
                let duration = track.duration_seconds.map(runtime_window);
                serde_json::json!({
                    "title": title_key(&track.title),
                    "artist": normalize_artist_name(&track.artist),
                    "minDuration": duration.map(|bounds| bounds.0),
                    "maxDuration": duration.map(|bounds| bounds.1),
                    "isrc": track.isrc,
                    "recordingMbids": query.recording_mbids,
                    "providerRefs": query.provider_refs,
                })
            })
            .collect();
        let conn = self.lock_connection()?;
        let mut statement = conn.prepare_cached(OWNERSHIP_SQL).map_err(err)?;
        let mut rows = statement
            .query(params![
                serde_json::to_string(&keys).map_err(err)?,
                (CANDIDATE_LIMIT + 1) as i64
            ])
            .map_err(err)?;
        while let Some(row) = rows.next().map_err(err)? {
            let index: usize = row.get(0).map_err(err)?;
            let count: usize = row.get(1).map_err(err)?;
            let matches = &mut matches[index];
            matches.ambiguous |= count > CANDIDATE_LIMIT;
            if matches.ambiguous {
                continue;
            }
            let path: String = row.get(3).map_err(err)?;
            if !burrata_core::local_source::is_file_without_host(Path::new(&path)) {
                continue;
            }
            let mut asset: LocalAsset = decode(row.get(4).map_err(err)?)?;
            let values: RecordingHydration = (
                row.get(5).map_err(err)?,
                row.get(6).map_err(err)?,
                row.get(7).map_err(err)?,
            );
            asset.track = apply_hydration_metadata(asset.track, values)?.0;
            if let Some(evidence) = ownership_evidence(&queries[index], &asset) {
                let id: String = row.get(2).map_err(err)?;
                let recording_id: String = row.get(8).map_err(err)?;
                let preferred: Option<String> = row.get(9).map_err(err)?;
                let preferred = preferred.map(decode::<String>).transpose()?;
                matches.add(recording_id, id, evidence, &asset, preferred.as_deref());
            }
        }
        Ok(matches
            .into_iter()
            .map(OwnershipMatches::decision)
            .collect())
    }
}

type AssetQuality = (bool, bool, u32, u32, u32);

struct OwnedCopy {
    id: String,
    evidence: Evidence,
    quality: AssetQuality,
}

#[derive(Default)]
struct OwnershipMatches {
    recording_id: Option<String>,
    best: Option<OwnedCopy>,
    copies: usize,
    ambiguous: bool,
}

impl OwnershipMatches {
    fn add(
        &mut self,
        recording_id: String,
        id: String,
        evidence: Evidence,
        asset: &LocalAsset,
        preferred: Option<&str>,
    ) {
        if self
            .recording_id
            .as_ref()
            .is_some_and(|known| *known != recording_id)
        {
            self.ambiguous = true;
            return;
        }
        self.recording_id = Some(recording_id);
        self.copies += 1;
        let quality = asset_quality(asset, preferred == Some(id.as_str()));
        if self
            .best
            .as_ref()
            .is_none_or(|best| quality > best.quality || (quality == best.quality && id < best.id))
        {
            self.best = Some(OwnedCopy {
                id,
                evidence,
                quality,
            });
        }
    }

    fn decision(self) -> Decision {
        if self.ambiguous {
            return Decision::Ambiguous;
        }
        match self.best {
            Some(best) => Decision::Owned {
                evidence: best.evidence,
                local_asset_id: best.id,
                copies: self.copies,
            },
            None => Decision::NotOwned,
        }
    }
}

/// Honor a saved preference first. For lossless copies compare bit depth
/// and sample rate. For lossy copies use encoded bitrate, not file size.
fn asset_quality(asset: &LocalAsset, preferred: bool) -> AssetQuality {
    let codec = asset.final_codec.to_ascii_lowercase();
    let lossless = matches!(
        codec.as_str(),
        "flac" | "alac" | "wav" | "aiff" | "wavpack" | "ape"
    ) || codec.starts_with("pcm_");
    let bitrate = asset
        .final_bitrate
        .filter(|rate| {
            rate.is_finite()
                && *rate > 0.
                && asset.bitrate_origin.as_deref() != Some("file-size-estimate")
        })
        .unwrap_or_default() as u32;
    if lossless {
        (
            preferred,
            true,
            asset.bit_depth.unwrap_or_default(),
            asset.sample_rate.unwrap_or_default(),
            0,
        )
    } else {
        (preferred, false, 0, 0, bitrate)
    }
}

fn ownership_evidence(query: &RecordingQuery, asset: &LocalAsset) -> Option<Evidence> {
    let local = &asset.track;
    if local.playback_range.is_some()
        || local.provider == "chapter"
        || local.provenance["automaticExcerpt"].is_object()
        || local.provenance["chapter"].is_object()
    {
        return None;
    }
    let candidate = candidate(asset)?;
    if candidate
        .source_metadata
        .as_ref()
        .is_some_and(|metadata| metadata["isPreview"] == true)
    {
        return None;
    }
    let assessment = burrata_core::recording_match::assess_with_options(
        &query.track,
        &candidate,
        MatchLevel::Exact,
        MatchStage::Resolved,
        &Default::default(),
    );
    let dimensions = assessment.dimensions;
    let local_isrc = candidate
        .source_metadata
        .as_ref()
        .and_then(|metadata| metadata["isrc"].as_str())
        .and_then(burrata_core::recording_identity::normalize_isrc);
    let compared_isrc = query.track.isrc.as_ref().zip(local_isrc.as_ref());
    let catalog = &local.provenance["catalog"];
    let local_mbid = if catalog["provider"] == "musicbrainz" && catalog["verified"] == true {
        catalog["recordingId"].as_str()
    } else if local.provider == "musicbrainz" {
        Some(local.provider_id.as_str())
    } else {
        None
    }
    .filter(|id| crate::spotify_mb_crosswalk::valid_mbid(id));
    let mbid_matches = local_mbid.is_some_and(|id| {
        query
            .recording_mbids
            .iter()
            .any(|requested| requested.eq_ignore_ascii_case(id))
    });
    if dimensions.runtime == Comparison::Conflict
        || dimensions.artists == Comparison::Conflict
        || dimensions.version == Comparison::Conflict
        || compared_isrc.is_some_and(|(requested, actual)| requested != actual)
        || (local_mbid.is_some() && !query.recording_mbids.is_empty() && !mbid_matches)
    {
        return None;
    }
    if compared_isrc.is_some_and(|(requested, actual)| requested == actual) {
        return Some(Evidence::Isrc);
    }
    if mbid_matches {
        return Some(Evidence::Mbid);
    }
    if dimensions.title != Comparison::Agree
        || dimensions.artists != Comparison::Agree
        || dimensions.runtime != Comparison::Agree
        || assessment.action != MatchAction::Accept
        || assessment.relationship != MatchRelationship::Exact
    {
        return None;
    }
    if query
        .provider_refs
        .iter()
        .any(|reference| reference.provider == local.provider && reference.id == local.provider_id)
    {
        return Some(Evidence::VerifiedAlias);
    }
    Some(Evidence::ExactPolicy)
}

#[cfg(test)]
mod ownership_tests {
    use super::*;

    fn request(duration: f64, artist: &str, isrc: Option<&str>) -> RecordingQuery {
        RecordingQuery {
            track: Track {
                id: "spotify:track:catalog".into(),
                title: "Example Recording".into(),
                artist: artist.into(),
                provider: "spotify".into(),
                provider_id: "catalog".into(),
                duration_seconds: Some(duration),
                isrc: isrc.map(str::to_owned),
                ..Track::default()
            },
            recording_mbids: Vec::new(),
            provider_refs: Vec::new(),
        }
    }

    fn add_copy(
        store: &Store,
        directory: &Path,
        id: &str,
        track_id: &str,
        codec: &str,
    ) -> std::path::PathBuf {
        let path = directory.join(format!("{id}.{codec}"));
        std::fs::write(&path, b"registered fixture").unwrap();
        store
            .save_asset(&LocalAsset {
                id: id.into(),
                recording_id: format!("bandcamp:{track_id}"),
                path: path.to_string_lossy().into_owned(),
                hash: id.into(),
                source_codec: codec.into(),
                final_codec: codec.into(),
                source_bitrate: None,
                final_bitrate: None,
                sample_rate: None,
                channels: None,
                bit_depth: None,
                duration_seconds: Some(180.0),
                size_bytes: None,
                bitrate_origin: None,
                processing: "copied".into(),
                track: Track {
                    id: format!("bandcamp:{track_id}"),
                    provider: "bandcamp".into(),
                    provider_id: track_id.into(),
                    isrc: Some("US-ABC-24-12345".into()),
                    ..request(180.0, "Example Artist", None).track
                },
            })
            .unwrap();
        path
    }

    #[test]
    fn ownership_batch_checks_cross_provider_identifiers_editions_and_namesakes() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open_for_test(&directory.path().join("library.sqlite")).unwrap();
        add_copy(&store, directory.path(), "copy", "download", "flac");
        let decisions = store
            .ownership_decisions(&[
                request(180.0, "Example Artist", Some("USABC2412345")),
                request(181.0, "Example Artist", None),
                request(202.0, "Example Artist", Some("USABC2412345")),
                request(180.0, "Another Artist", None),
            ])
            .unwrap();
        assert_eq!(
            decisions,
            vec![
                Decision::Owned {
                    evidence: Evidence::Isrc,
                    local_asset_id: "copy".into(),
                    copies: 1
                },
                Decision::Owned {
                    evidence: Evidence::ExactPolicy,
                    local_asset_id: "copy".into(),
                    copies: 1
                },
                Decision::NotOwned,
                Decision::NotOwned,
            ]
        );
    }

    #[test]
    fn ownership_batch_prefers_the_selected_copy_and_counts_only_present_files() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open_for_test(&directory.path().join("library.sqlite")).unwrap();
        let flac = add_copy(&store, directory.path(), "flac-copy", "download", "flac");
        let mp3 = add_copy(&store, directory.path(), "mp3-copy", "download", "mp3");
        let queries = [request(180.0, "Example Artist", Some("USABC2412345"))];
        let owned = |id: &str, copies| {
            [Decision::Owned {
                evidence: Evidence::Isrc,
                local_asset_id: id.into(),
                copies,
            }]
        };
        assert_eq!(
            store.ownership_decisions(&queries).unwrap(),
            owned("flac-copy", 2)
        );
        store
            .set_preferred_track_file("bandcamp:download", "mp3-copy")
            .unwrap();
        assert_eq!(
            store.ownership_decisions(&queries).unwrap(),
            owned("mp3-copy", 2)
        );
        std::fs::remove_file(mp3).unwrap();
        assert_eq!(
            store.ownership_decisions(&queries).unwrap(),
            owned("flac-copy", 1)
        );
        std::fs::remove_file(flac).unwrap();
        assert_eq!(
            store.ownership_decisions(&queries).unwrap(),
            [Decision::NotOwned]
        );
    }

    #[test]
    fn ownership_batch_keeps_distinct_recordings_ambiguous() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open_for_test(&directory.path().join("library.sqlite")).unwrap();
        add_copy(
            &store,
            directory.path(),
            "first-copy",
            "first-edition",
            "flac",
        );
        add_copy(
            &store,
            directory.path(),
            "second-copy",
            "second-edition",
            "flac",
        );
        let queries = [request(180.0, "Example Artist", Some("USABC2412345"))];
        assert_eq!(
            store.ownership_decisions(&queries).unwrap(),
            [Decision::Ambiguous]
        );
    }
}
