//! Local playlist synchronization and stable M3U mirrors.
//!
//! The source files remain user-owned. This module records canonical source bindings,
//! keeps immutable content snapshots in the application database, and writes app-owned
//! mirrors atomically under `Music/Playlists`.

#[path = "dj_playlist_xml.rs"]
mod dj_playlist_xml;
use crate::{
    models::{Candidate, Settings, Track},
    playlist_files,
    storage::Store,
};
use burrata_core::portable_playlist::is_placeholder_link;
use burrata_store::storage::Replacement;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::Mutex;
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, String>;
const MAX_BYTES: u64 = 2 * 1024 * 1024;
// The portable serializer caps its body at MAX_BYTES. History mirror rendering
// adds this fixed marker and default playlist-name suffix afterward.
const HISTORY_MIRROR_HEADER_OVERHEAD: u64 =
    ("#BURRATA-MIRROR\n#PLAYLIST:Listening History\n").len() as u64;
const MAX_HISTORY_MIRROR_BYTES: u64 = MAX_BYTES + HISTORY_MIRROR_HEADER_OVERHEAD;
const MAX_ENTRIES: usize = 10_000;
const HISTORY_MIRROR_OPTIONS_KEY: &str = "playlistHistoryMirror.v1";
static PLAYLIST_SYNC_LOCK: Mutex<()> = Mutex::new(());
static PLAYLIST_EXPORT_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HistoryMirrorOptions {
    pub schema_version: u32,
    #[serde(default)]
    pub recent_days: Option<u32>,
}

pub fn get_history_mirror_options(store: &Store) -> Result<HistoryMirrorOptions> {
    let Some(value) = store.get_json_preference(HISTORY_MIRROR_OPTIONS_KEY)? else {
        return Ok(HistoryMirrorOptions {
            schema_version: 1,
            recent_days: None,
        });
    };
    let options: HistoryMirrorOptions =
        serde_json::from_value(value).map_err(|error| error.to_string())?;
    validate_history_mirror_options(&options)?;
    Ok(options)
}

pub fn set_history_mirror_options(
    store: &Store,
    options: HistoryMirrorOptions,
) -> Result<HistoryMirrorOptions> {
    let _library_write = store.try_library_write()?;
    validate_history_mirror_options(&options)?;
    let mut options = options;
    options.schema_version = 1;
    store.set_json_preference(
        HISTORY_MIRROR_OPTIONS_KEY,
        &serde_json::to_value(&options).map_err(|error| error.to_string())?,
    )?;
    Ok(options)
}

fn validate_history_mirror_options(options: &HistoryMirrorOptions) -> Result<()> {
    if options.schema_version != 0 && options.schema_version != 1 {
        return Err("Unsupported history mirror options version".into());
    }
    if options
        .recent_days
        .is_some_and(|days| !(1..=3650).contains(&days))
    {
        return Err("Recent history scope must be between 1 and 3,650 days".into());
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NamedExportIndexEntry {
    filename: String,
    sha256: String,
}

pub use burrata_core::playlist_sync_status::{PlaylistSourceStatus, PlaylistSyncStatus};
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MixxxMissingTrack {
    pub id: String,
    pub artist: String,
    pub title: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MixxxPlaylistExport {
    pub path: String,
    pub exported: usize,
    pub missing: Vec<MixxxMissingTrack>,
    pub total: usize,
}
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct SyncState {
    sources: HashMap<String, SourceState>,
    #[serde(default)]
    mirror_hashes: HashMap<String, String>,
    #[serde(default)]
    mirror_paths: HashMap<String, String>,
    #[serde(default, skip_serializing)]
    mirror_snapshots: HashMap<String, Vec<SourceSnapshot>>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    mirror_snapshot_refs: HashMap<String, Vec<SnapshotReference>>,
    #[serde(default)]
    protected_copies: HashMap<String, String>,
    /// The revision of each personal copy when it was made, or last given a file edit of its original.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    personal_baselines: HashMap<String, String>,
    /// The revision of each playlist when its own mirror file was last written or accepted. A file edit replaces a
    /// playlist only while it still has the revision stored for that file.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    mirror_revisions: HashMap<String, String>,
    /// Full-backup source/mirror history is deliberately inert after restore.
    /// It contains only portable snapshots and basename relink hints; keeping it
    /// here prevents ordinary runtime state writes from discarding it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    backup_projection: Option<serde_json::Value>,
    /// Restored state must not start publishing mirrors until the user explicitly
    /// resumes synchronization on this device.
    #[serde(default)]
    writes_paused: bool,
    #[serde(skip)]
    preserve_mirrors: HashSet<String>,
    #[serde(skip)]
    changed_sources: HashSet<String>,
    #[serde(skip)]
    paused_mirrors: HashSet<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
struct SnapshotReference {
    key: String,
    revision: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct SourceState {
    collection_id: Option<String>,
    personal_collection_id: Option<String>,
    original_name: Option<String>,
    last_source_hash: Option<String>,
    last_mirror_hash: Option<String>,
    snapshots: Vec<SourceSnapshot>,
}

fn source_reconciliation_target_excluded(
    policy: &crate::playlist_mirror_options::PlaylistMirrorPolicy,
    source: &SourceState,
) -> bool {
    [
        source.collection_id.as_deref(),
        source.personal_collection_id.as_deref(),
    ]
    .into_iter()
    .flatten()
    .any(|id| {
        policy
            .playlists
            .get(id)
            .is_some_and(|options| !options.included)
    })
}

fn mapped_personal_collection_id<'a>(state: &'a SyncState, collection_id: &str) -> Option<&'a str> {
    state
        .sources
        .values()
        .find(|source| source.collection_id.as_deref() == Some(collection_id))
        .and_then(|source| source.personal_collection_id.as_deref())
        .or_else(|| {
            state
                .protected_copies
                .get(collection_id)
                .map(String::as_str)
        })
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceSnapshot {
    pub revision: String,
    pub captured_at: String,
    pub contents: String,
}

/// Scan configured playlist roots and synchronize readable playlist files to one-time imports.
/// Errors are reported per source so one unavailable directory does not hide the others.
pub fn sync_playlists(store: &Store, settings: &Settings) -> Result<PlaylistSyncStatus> {
    sync_incremental(store, settings, None, false)
}

pub fn sync_playlists_with_history(
    store: &Store,
    settings: &Settings,
    history: &crate::playback_history::PlaybackHistory,
) -> Result<PlaylistSyncStatus> {
    sync_incremental(store, settings, Some(history), false)
}

/// Explicit user reconciliation also verifies bodies on filesystems with weak timestamps.
pub fn force_sync_playlists_with_history(
    store: &Store,
    settings: &Settings,
    history: &crate::playback_history::PlaybackHistory,
) -> Result<PlaylistSyncStatus> {
    sync_incremental(store, settings, Some(history), true)
}

pub enum DjChoice {
    Replace,
    KeepBoth,
    Cancel,
}
type DjPrompt<'a> = &'a dyn Fn(&str) -> DjChoice;

pub fn sync_interactive(
    store: &Store,
    settings: &Settings,
    history: &crate::playback_history::PlaybackHistory,
    prompt: DjPrompt<'_>,
) -> Result<PlaylistSyncStatus> {
    sync_with_prompt(store, settings, Some(history), true, Some(prompt))
}

fn sync_incremental(
    store: &Store,
    settings: &Settings,
    history: Option<&crate::playback_history::PlaybackHistory>,
    force: bool,
) -> Result<PlaylistSyncStatus> {
    sync_with_prompt(store, settings, history, force, None)
}

fn sync_with_prompt(
    store: &Store,
    settings: &Settings,
    history: Option<&crate::playback_history::PlaybackHistory>,
    force: bool,
    prompt: Option<DjPrompt<'_>>,
) -> Result<PlaylistSyncStatus> {
    let _library_write = store.try_library_write()?;
    let _guard = PLAYLIST_SYNC_LOCK
        .lock()
        .map_err(|_| "Playlist sync lock is unavailable")?;
    let policy = crate::playlist_mirror_options::get_playlist_mirror_policy(store)?;
    if !settings.playlist_mirroring_enabled {
        return sync_dj_xml_only(store, settings, &policy, prompt);
    }
    if force {
        *store
            .playlist_incremental
            .lock()
            .map_err(|e| e.to_string())? = Default::default();
    }
    let started = std::time::Instant::now();
    let revisions = store.playlist_sync_revisions()?;
    let history_revision = history.map(|h| h.mirror_revision()).transpose()?;
    let mut roots = playlist_files::effective_directories(settings);
    let mirror_root = mirrors_dir(settings);
    if let Some(root) = &mirror_root {
        roots.push(root.clone());
    }
    roots.sort();
    roots.dedup();
    let archive_root = mirror_root.as_ref().map(|root| root.join("Archives"));
    let files = crate::playlist_incremental::fingerprint(&roots, archive_root.as_deref())?;
    let mut dependency_hash = Sha256::new();
    dependency_hash.update(files.as_bytes());
    for path in store.local_match_dependency_paths()? {
        crate::playlist_incremental::stamp_path(&mut dependency_hash, Path::new(&path));
    }
    let files = format!("{:x}", dependency_hash.finalize());
    let mut dj_playlists = dj_playlist_ids(&policy).collect::<Vec<_>>();
    dj_playlists.sort_unstable();
    let token = format!(
        "{}:{}:{:?}:{}:{:?}:{:?}:{:?}:{:?}",
        revisions.generation,
        revisions.external,
        history_revision,
        files,
        roots,
        chrono::Utc::now().date_naive(),
        dj_playlists,
        settings.dj_xml_target_music_root
    );
    {
        let mut cache = store
            .playlist_incremental
            .lock()
            .map_err(|e| e.to_string())?;
        // Periodic body verification remains a safety net for lost events and network filesystems.
        if cache
            .verified_at
            .is_none_or(|at| at.elapsed() >= std::time::Duration::from_secs(900))
        {
            cache.pass = None;
            cache.mirrors.clear();
            cache.verified_at = Some(started);
        }
        if let Some((previous, status)) = &cache.pass {
            if previous == &token {
                let mut status = status.clone();
                cache.noops += 1;
                status.synchronized = 0;
                status.repaired_track_metadata = 0;
                status.migrated_generated_imports = 0;
                if std::env::var_os("BURRATA_PERF_TRACE").is_some() {
                    eprintln!(
                        "[perf] playlist_sync.noop elapsed_ms={}",
                        started.elapsed().as_millis()
                    );
                }
                return Ok(status);
            }
        }
    }
    let scan = playlist_files::scan_local_playlists(settings)?;
    let status = match reconcile_scan(store, settings, scan, history, prompt) {
        Ok(status) => status,
        Err(error) => {
            // A failed pass may have created archives not yet committed to state.
            // Do not let partial cache entries skip their reconciliation on retry.
            *store
                .playlist_incremental
                .lock()
                .map_err(|e| e.to_string())? = Default::default();
            return Err(error);
        }
    };
    if store.sync_pending_playlists()?.is_empty()
        && store.playlist_sync_revisions()?.generation == revisions.generation
        && history.map(|h| h.mirror_revision()).transpose()? == history_revision
    {
        // Keep the *input* file token: concurrent edits can never be mistaken for our own writes.
        store
            .playlist_incremental
            .lock()
            .map_err(|e| e.to_string())?
            .pass = Some((token, status.clone()));
    }
    if std::env::var_os("BURRATA_PERF_TRACE").is_some() {
        eprintln!(
            "[perf] playlist_sync.total elapsed_ms={}",
            started.elapsed().as_millis()
        );
    }
    Ok(status)
}

fn sync_playlists_with_scan(
    store: &Store,
    settings: &Settings,
    scan: playlist_files::LocalPlaylistScan,
) -> Result<PlaylistSyncStatus> {
    sync_playlists_with_scan_and_history(store, settings, scan, None)
}

fn sync_playlists_with_scan_and_history(
    store: &Store,
    settings: &Settings,
    scan: playlist_files::LocalPlaylistScan,
    history: Option<&crate::playback_history::PlaybackHistory>,
) -> Result<PlaylistSyncStatus> {
    let _library_write = store.try_library_write()?;
    let _guard = PLAYLIST_SYNC_LOCK
        .lock()
        .map_err(|_| "Playlist sync lock is unavailable")?;
    if !settings.playlist_mirroring_enabled {
        let policy = crate::playlist_mirror_options::get_playlist_mirror_policy(store)?;
        return sync_dj_xml_only(store, settings, &policy, None);
    }
    reconcile_scan(store, settings, scan, history, None)
}

fn reconcile_scan(
    store: &Store,
    settings: &Settings,
    scan: playlist_files::LocalPlaylistScan,
    history: Option<&crate::playback_history::PlaybackHistory>,
    prompt: Option<DjPrompt<'_>>,
) -> Result<PlaylistSyncStatus> {
    let perf_trace = std::env::var_os("BURRATA_PERF_TRACE").is_some();
    let reconcile_started = std::time::Instant::now();
    let mut status = PlaylistSyncStatus::default();
    status.warnings.extend(scan.warnings);
    let state_started = std::time::Instant::now();
    let mut state = read_runtime_state(store)?;
    let mirror_policy = crate::playlist_mirror_options::get_playlist_mirror_policy(store)?;
    if state.writes_paused {
        status.warnings.push(restored_pause_message());
        return Ok(status);
    }
    if perf_trace {
        eprintln!(
            "[perf] playlist_sync.read_state sources={} elapsed_ms={}",
            state.sources.len(),
            state_started.elapsed().as_millis()
        );
    }
    if !state.personal_baselines.is_empty() || !state.mirror_revisions.is_empty() {
        // A deleted playlist can be restored, so it keeps its revisions.
        let kept = store
            .list_collections()?
            .into_iter()
            .chain(store.list_deleted_collections()?)
            .map(|collection| collection.id)
            .collect::<HashSet<_>>();
        state.personal_baselines.retain(|id, _| kept.contains(id));
        state.mirror_revisions.retain(|id, _| kept.contains(id));
    }
    let migration_started = std::time::Instant::now();
    status.migrated_generated_imports = migrate_generated_imports(store, settings, &mut state)?;
    if perf_trace {
        eprintln!(
            "[perf] playlist_sync.migration migrated={} elapsed_ms={}",
            status.migrated_generated_imports,
            migration_started.elapsed().as_millis()
        );
    }
    let mut legacy_mirror_paths = state
        .mirror_paths
        .values()
        .filter_map(|path| fs::canonicalize(path).ok())
        .collect::<HashSet<_>>();
    if state.mirror_hashes.contains_key("favorites") {
        if let Some(path) = mirrors_dir(settings).map(|dir| dir.join("Liked Songs.m3u8")) {
            if let Ok(path) = fs::canonicalize(path) {
                legacy_mirror_paths.insert(path);
            }
        }
    }
    let files = scan
        .files
        .into_iter()
        .filter(|file| {
            fs::canonicalize(&file.path)
                .map(|path| !legacy_mirror_paths.contains(&path))
                .unwrap_or(true)
        })
        .collect::<Vec<_>>();
    status.scanned = files.len();
    state.preserve_mirrors.clear();
    state.changed_sources.clear();
    state.paused_mirrors.clear();
    let mut present_sources = HashSet::new();
    let source_count = files.len();
    let source_started = std::time::Instant::now();
    for file in files {
        let canonical = match fs::canonicalize(&file.path) {
            Ok(p) => p,
            Err(e) => {
                status.warnings.push(format!("{}: {e}", file.path));
                continue;
            }
        };
        let key = canonical.to_string_lossy().into_owned();
        present_sources.insert(key.clone());
        let read = read_playlist(&canonical);
        let mut entry_count = 0;
        let (state_name, warning, revision) = match read {
            Err(message) => ("unavailable".to_owned(), Some(message), None),
            Ok(contents) => {
                let hash = digest(contents.as_bytes());
                entry_count = count_entries(&contents);
                let mut source_changed = false;
                if let Some(source) = state.sources.get_mut(&key) {
                    if source.last_source_hash.as_deref() != Some(&hash) {
                        source_changed = source.collection_id.is_some();
                        source.snapshots.push(SourceSnapshot {
                            revision: hash.clone(),
                            captured_at: chrono::Utc::now().to_rfc3339(),
                            contents: contents.clone(),
                        });
                        source.last_source_hash = Some(hash.clone());
                    }
                } else {
                    state.sources.insert(
                        key.clone(),
                        SourceState {
                            collection_id: None,
                            personal_collection_id: None,
                            original_name: Some(file.name.clone()),
                            last_source_hash: Some(hash.clone()),
                            last_mirror_hash: None,
                            snapshots: vec![SourceSnapshot {
                                revision: hash.clone(),
                                captured_at: chrono::Utc::now().to_rfc3339(),
                                contents: contents.clone(),
                            }],
                        },
                    );
                }
                if source_changed {
                    state.changed_sources.insert(key.clone());
                }
                let mut import_warning = None;
                if entry_count > 0
                    && entry_count <= MAX_ENTRIES
                    && !source_changed
                    && state.sources.get(&key).is_some_and(|source| {
                        source.collection_id.is_none()
                            && !source_reconciliation_target_excluded(&mirror_policy, source)
                    })
                {
                    match playlist_files::import_local_playlist(settings, store, &key) {
                        Ok(imported) => {
                            if let Some(source) = state.sources.get_mut(&key) {
                                source.collection_id = Some(imported.collection.id.clone());
                                source.original_name = Some(imported.collection.name.clone());
                            }
                            import_warning = imported.warning;
                        }
                        Err(error) => {
                            import_warning = Some(format!("Automatic import failed: {error}"));
                        }
                    }
                }
                // A same-revision M3U may already be bound to placeholder URL
                // tracks imported before plain artist/title comments were parsed.
                // Repair those records in place; changed source revisions remain
                // archived for review and never mutate the bound collection here.
                if !source_changed {
                    if let Some(source) = state.sources.get(&key) {
                        let collection_id = source.collection_id.as_deref();
                        if let Some(collection_id) = collection_id.filter(|_| {
                            !source_reconciliation_target_excluded(&mirror_policy, source)
                        }) {
                            status.repaired_track_metadata +=
                                playlist_files::repair_placeholder_url_metadata(
                                    store,
                                    collection_id,
                                    &contents,
                                )?;
                        }
                    }
                }
                let bound_id = state
                    .sources
                    .get(&key)
                    .and_then(|source| source.collection_id.as_ref());
                let bound_collection_deleted = if let Some(id) = bound_id {
                    !store
                        .list_collections()?
                        .iter()
                        .any(|collection| &collection.id == id)
                } else {
                    false
                };
                let source = state.sources.get(&key).unwrap();
                let warning = if entry_count > MAX_ENTRIES {
                    Some(format!("Playlist exceeds the {MAX_ENTRIES} entry limit"))
                } else if bound_collection_deleted {
                    Some("Collection was deleted; the source binding is retained and will not recreate it".into())
                } else if entry_count == 0 {
                    None
                } else if source_changed {
                    Some("Source contents changed; the new revision was archived for review".into())
                } else if source.collection_id.is_none() {
                    import_warning.or_else(|| {
                        Some("Playlist has not been imported into a collection yet".into())
                    })
                } else {
                    import_warning
                };
                (
                    if bound_collection_deleted {
                        "deleted"
                    } else if entry_count == 0 {
                        "empty"
                    } else if warning.is_some() {
                        "needsReview"
                    } else {
                        "bound"
                    }
                    .to_owned(),
                    warning,
                    Some(hash),
                )
            }
        };
        if let Some(w) = &warning {
            status.warnings.push(format!("{}: {w}", file.path));
        }
        let source = state.sources.get(&key);
        status.sources.push(PlaylistSourceStatus {
            path: key,
            name: file.name,
            entry_count,
            state: state_name,
            warning,
            collection_id: source.and_then(|s| s.collection_id.clone()),
            revision,
        });
    }
    for (path, source) in &state.sources {
        if !present_sources.contains(path) && source.collection_id.is_some() {
            let warning = "Source file is missing; collection binding is paused".to_owned();
            status.warnings.push(format!("{path}: {warning}"));
            status.sources.push(PlaylistSourceStatus {
                path: path.clone(),
                name: source
                    .original_name
                    .clone()
                    .unwrap_or_else(|| "Missing playlist".into()),
                entry_count: source
                    .snapshots
                    .last()
                    .map(|snapshot| count_entries(&snapshot.contents))
                    .unwrap_or(0),
                state: "paused".into(),
                warning: Some(warning),
                collection_id: source.collection_id.clone(),
                revision: source.last_source_hash.clone(),
            });
        }
    }
    if perf_trace {
        eprintln!(
            "[perf] playlist_sync.source_reconcile sources={} elapsed_ms={}",
            source_count,
            source_started.elapsed().as_millis()
        );
    }
    // Missing paths are retained as paused bindings: a temporary disconnect never deletes
    // the corresponding collection or its snapshots.
    let persist_started = std::time::Instant::now();
    persist_state(store, &state)?;
    if perf_trace {
        eprintln!(
            "[perf] playlist_sync.persist_state pass=before_mirrors elapsed_ms={}",
            persist_started.elapsed().as_millis()
        );
    }
    let mirror_started = std::time::Instant::now();
    if state.writes_paused {
        status.warnings.push(
            "Playlist mirror writes are paused after restore; review and explicitly resume them on this device".into(),
        );
    } else {
        match write_mirrors(store, settings, &mut state, &mut status.warnings, history) {
            Ok(directory) => status.mirrors_directory = directory,
            Err(error) => {
                // Files written before the failure must stay known as Burrata's own.
                let _ = persist_state(store, &state);
                return Err(error);
            }
        }
        update_dj_xml(
            store,
            settings,
            &mirror_policy,
            &mut status.warnings,
            prompt,
        );
    }
    if perf_trace {
        eprintln!(
            "[perf] playlist_sync.mirror_write elapsed_ms={}",
            mirror_started.elapsed().as_millis()
        );
    }
    status.paused_mirrors = state.paused_mirrors.iter().cloned().collect();
    status.paused_mirrors.sort_unstable();
    let persist_started = std::time::Instant::now();
    persist_state(store, &state)?;
    if perf_trace {
        eprintln!(
            "[perf] playlist_sync.persist_state pass=after_mirrors elapsed_ms={}",
            persist_started.elapsed().as_millis()
        );
    }
    status.synchronized = status.sources.iter().filter(|s| s.state == "bound").count();
    if perf_trace {
        eprintln!(
            "[perf] playlist_sync.reconcile_counts sources={} collections_bound={} migrated={} repaired={} elapsed_ms={}",
            status.sources.len(),
            status.synchronized,
            status.migrated_generated_imports,
            status.repaired_track_metadata,
            reconcile_started.elapsed().as_millis()
        );
    }
    Ok(status)
}

/// Detach old imports of Burrata-owned mirror/archive files so they are not treated as
/// user sources. Soft-delete only a provably untouched auto-imported collection.
fn migrate_generated_imports(
    store: &Store,
    settings: &Settings,
    state: &mut SyncState,
) -> Result<usize> {
    if settings.music_directory.trim().is_empty() {
        return Ok(0);
    }
    let mirror_root = Path::new(&settings.music_directory).join("Playlists");
    let mirror_root = match fs::canonicalize(mirror_root) {
        Ok(path) => path,
        Err(_) => return Ok(0),
    };
    let mirror_policy = crate::playlist_mirror_options::get_playlist_mirror_policy(store)?;
    let mut recorded_mirror_paths = state
        .mirror_paths
        .values()
        .map(PathBuf::from)
        .map(|path| fs::canonicalize(&path).unwrap_or(path))
        .collect::<HashSet<_>>();
    if state.mirror_hashes.contains_key("favorites") {
        let favorite_path = mirror_root.join("Liked Songs.m3u8");
        recorded_mirror_paths.insert(fs::canonicalize(&favorite_path).unwrap_or(favorite_path));
    }
    let generated_paths = state
        .sources
        .iter()
        .filter(|(_, source)| source.collection_id.is_some())
        .map(|(path, _)| path)
        .filter(|source| {
            let path = Path::new(source);
            let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
            recorded_mirror_paths.contains(&canonical)
                || (path.starts_with(&mirror_root)
                    && playlist_files::is_burrata_generated_playlist(path, &mirror_root))
        })
        .filter(|source| {
            state
                .sources
                .get(*source)
                .and_then(|source| source.collection_id.as_deref())
                .and_then(|id| mirror_policy.playlists.get(id))
                .is_none_or(|options| options.included)
        })
        .cloned()
        .collect::<Vec<_>>();
    let mut migrated = 0;
    for path in generated_paths {
        let Some(source) = state.sources.get(&path).cloned() else {
            continue;
        };
        if let Some(collection_id) = source.collection_id.as_deref() {
            if generated_import_is_unchanged(store, settings, state, &path, collection_id, &source)
            {
                // Soft deletion preserves collection membership and every referenced audio asset.
                if store
                    .list_collections()?
                    .iter()
                    .any(|collection| collection.id == collection_id)
                {
                    store.delete_collection(collection_id)?;
                }
            }
        }
        if let Some(source) = state.sources.get_mut(&path) {
            source.collection_id = None;
            source.personal_collection_id = None;
        }
        migrated += 1;
    }
    Ok(migrated)
}

fn generated_import_is_unchanged(
    store: &Store,
    settings: &Settings,
    state: &SyncState,
    source_path: &str,
    collection_id: &str,
    source: &SourceState,
) -> bool {
    if source.personal_collection_id.is_some()
        || state.protected_copies.contains_key(collection_id)
        || state
            .protected_copies
            .values()
            .any(|id| id == collection_id)
        || state.sources.iter().any(|(path, other)| {
            path != source_path && other.collection_id.as_deref() == Some(collection_id)
        })
        || store
            .is_browser_source_collection(collection_id)
            .unwrap_or(true)
    {
        return false;
    }
    let Some(original_name) = source.original_name.as_deref() else {
        return false;
    };
    if Path::new(source_path)
        .file_stem()
        .and_then(|stem| stem.to_str())
        != Some(original_name)
    {
        return false;
    }
    let Some(snapshot) = source.snapshots.last() else {
        return false;
    };
    if source.last_source_hash.as_deref() != Some(&snapshot.revision)
        || digest(snapshot.contents.as_bytes()) != snapshot.revision
    {
        return false;
    }
    let Ok(collections) = store.list_collections() else {
        return false;
    };
    let Some(collection) = collections.iter().find(|item| item.id == collection_id) else {
        return false;
    };
    if collection.name != original_name {
        return false;
    }
    let Ok((expected_tracks, _, _)) = playlist_files::preview_playlist_tracks(
        settings,
        store,
        Path::new(source_path),
        &snapshot.contents,
    ) else {
        return false;
    };
    let Ok(current_tracks) = store.list_tracks("collection", Some(collection_id)) else {
        return false;
    };
    expected_tracks
        .iter()
        .map(|track| &track.id)
        .eq(current_tracks.iter().map(|track| &track.id))
}

/// Refuse to go on when one of these mirrors' files was edited or cannot be read. A missing file is fine.
fn refuse_edited_files<'a>(
    state: &SyncState,
    keys: impl IntoIterator<Item = &'a String>,
) -> Result<()> {
    for key in keys {
        let Some(path) = state.mirror_paths.get(key).map(Path::new) else {
            continue;
        };
        let known = state
            .mirror_hashes
            .get(key)
            .cloned()
            .into_iter()
            .collect::<Vec<_>>();
        let changed = match file_at(path) {
            FileAtPath::Missing => false,
            FileAtPath::Text(text) => !known.contains(&digest(text.as_bytes())),
            FileAtPath::Unreadable(_) => true,
        };
        if changed {
            return Err(format!(
                "{}: contains external edits; review or move it before restoring the mirror",
                path.display()
            ));
        }
    }
    Ok(())
}

/// Write the file of one section again after it was deleted or moved away.
fn resume_section_mirror(
    store: &Store,
    settings: &Settings,
    state: &mut SyncState,
    dir: &Path,
    key: &str,
    owner: &str,
) -> Result<String> {
    refuse_edited_files(state, [&key.to_owned()])?;
    let options = restore_render_options(store, settings, state, owner)?;
    let (name, tracks) = if owner == "favorites" {
        (
            "Liked Songs".to_owned(),
            store.list_tracks("favorites", None)?,
        )
    } else {
        let collection = store
            .list_collections()?
            .into_iter()
            .find(|item| item.id == owner)
            .ok_or("Collection not found")?;
        (collection.name, current_collection_tracks(store, owner)?)
    };
    if state
        .mirror_paths
        .get(key)
        .is_some_and(|path| matches!(file_at(Path::new(path)), FileAtPath::Missing))
    {
        state.mirror_paths.remove(key);
        state.mirror_hashes.remove(key);
    }
    let playlist_dir = dir.join(mirror_relative_directory(store, state, owner, &tracks)?);
    let mut warnings = Vec::new();
    write_section_mirrors(
        store,
        state,
        owner,
        &name,
        &tracks,
        &playlist_dir,
        dir,
        &mut warnings,
        &options,
        Some(key),
    )?;
    persist_state(store, state)?;
    match state.mirror_paths.get(key) {
        Some(path) if !state.preserve_mirrors.contains(key) => Ok(path.clone()),
        _ if warnings.is_empty() => Err("This section no longer exists".into()),
        _ => Err(warnings.join("; ")),
    }
}

/// Recreate a deliberately deleted mirror from its current database contents and resume sync. `id` is a playlist,
/// `favorites`, or the `section:<playlist>:<section>` key a paused section is reported with.
pub fn resume_playlist_mirror(store: &Store, settings: &Settings, id: &str) -> Result<String> {
    require_playlist_mirroring_enabled(settings)?;
    let _library_write = store.try_library_write()?;
    let _guard = PLAYLIST_SYNC_LOCK
        .lock()
        .map_err(|_| "Playlist sync lock is unavailable")?;
    let dir = mirrors_dir(settings).ok_or("Music directory is not configured")?;
    let mut state = read_state(store)?;
    if state.writes_paused {
        return Err(restored_pause_message().into());
    }
    if let Some((owner, _)) = parse_section_mirror_key(id) {
        return resume_section_mirror(store, settings, &mut state, &dir, id, owner);
    }
    let section_keys = state
        .mirror_paths
        .keys()
        .filter(|key| key.starts_with(&format!("section:{id}:")))
        .cloned()
        .collect::<Vec<_>>();
    refuse_edited_files(&state, &section_keys)?;
    let options = restore_render_options(store, settings, &state, id)?;
    let (path, name, tracks) = if id == "favorites" {
        let tracks = store.list_tracks("favorites", None)?;
        let relative_dir = mirror_relative_directory(store, &state, id, &tracks)?;
        (
            dir.join(relative_dir).join("Liked Songs.m3u8"),
            "Liked Songs".to_owned(),
            tracks,
        )
    } else {
        let collection = store
            .list_collections()?
            .into_iter()
            .find(|item| item.id == id)
            .ok_or("Collection not found")?;
        let tracks = current_collection_tracks(store, id)?;
        let relative_dir = mirror_relative_directory(store, &state, id, &tracks)?;
        let path = dir.join(relative_dir).join(format!("{id}.m3u8"));
        (path, collection.name, tracks)
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let body = render_managed_playlist_m3u_with_options(
        store,
        id,
        &name,
        &tracks,
        path.parent().unwrap_or(&dir),
        &options,
    )?;
    match fs::symlink_metadata(&path) {
        Ok(metadata) => {
            if !metadata.is_file() || metadata.file_type().is_symlink() {
                return Err(format!(
                    "{}: mirror destination is not a regular file; review or move it before restoring",
                    path.display()
                ));
            }
            let current = fs::read_to_string(&path).map_err(|error| {
                format!(
                    "{}: cannot read the existing mirror safely ({error}); review or move it before restoring",
                    path.display()
                )
            })?;
            let baseline_matches = state
                .mirror_hashes
                .get(id)
                .is_some_and(|baseline| digest(current.as_bytes()) == *baseline);
            if !baseline_matches && current != body {
                return Err(format!(
                    "{}: contains external edits; review or move it before restoring the mirror",
                    path.display()
                ));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(format!(
                "{}: cannot inspect the existing mirror safely ({error}); review or move it before restoring",
                path.display()
            ));
        }
    }
    atomic_write(&path, body.as_bytes())?;
    for key in section_keys {
        if let Some(section_path) = state.mirror_paths.get(&key).map(PathBuf::from) {
            if let Ok(contents) = fs::read_to_string(&section_path) {
                archive_mirror(
                    &mut state,
                    &dir,
                    "Sections",
                    &key.replace(':', "__"),
                    &contents,
                )?;
                fs::remove_file(section_path).map_err(|error| error.to_string())?;
            }
        }
        state.mirror_paths.remove(&key);
        state.mirror_hashes.remove(&key);
        state.paused_mirrors.remove(&key);
        state.preserve_mirrors.remove(&key);
    }
    let mut warnings = Vec::new();
    write_section_mirrors(
        store,
        &mut state,
        id,
        &name,
        &tracks,
        path.parent().unwrap_or(&dir),
        &dir,
        &mut warnings,
        &options,
        None,
    )?;
    state.paused_mirrors.remove(id);
    state.preserve_mirrors.remove(id);
    state
        .mirror_paths
        .insert(id.to_owned(), path.to_string_lossy().into_owned());
    state
        .mirror_hashes
        .insert(id.to_owned(), digest(body.as_bytes()));
    persist_state(store, &state)?;
    Ok(path.to_string_lossy().into_owned())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistMirrorMigrationPreview {
    pub id: String,
    pub path: String,
    pub source_hash: String,
    pub already_portable: bool,
    pub search_link_count: usize,
    pub entry_count: usize,
    pub warnings: Vec<String>,
}

/// Preview conversion of a legacy mirror. Applying it requires the exact reviewed
/// file hash and a match with the saved mirror baseline, so editor changes survive.
pub fn preview_playlist_mirror_migration(
    store: &Store,
    settings: &Settings,
    id: &str,
) -> Result<PlaylistMirrorMigrationPreview> {
    let state = read_state(store)?;
    let path = state
        .mirror_paths
        .get(id)
        .map(PathBuf::from)
        .or_else(|| mirrors_dir(settings).map(|dir| dir.join(format!("{id}.m3u8"))))
        .ok_or("Music directory is not configured")?;
    let text = fs::read_to_string(&path).map_err(|error| format!("Cannot read mirror: {error}"))?;
    let parsed = crate::portable_playlist::parse(&text).ok();
    let entry_count = parsed.as_ref().map_or_else(
        || {
            text.lines()
                .filter(|line| line.trim().starts_with("#EXTINF:"))
                .count()
        },
        |playlist| playlist.entries.len(),
    );
    let search_link_count = text
        .lines()
        .filter(|line| line.trim().starts_with("ytdl://ytsearch"))
        .count();
    Ok(PlaylistMirrorMigrationPreview {
        id: id.to_owned(),
        path: path.to_string_lossy().into_owned(),
        source_hash: digest(text.as_bytes()),
        already_portable: crate::portable_playlist::is_portable_playlist(&text),
        search_link_count,
        entry_count,
        warnings: if search_link_count > 0 {
            vec!["Legacy search links are inert metadata and will become identity placeholders unless explicitly opted in".into()]
        } else {
            Vec::new()
        },
    })
}

pub fn migrate_playlist_mirror_v1(
    store: &Store,
    id: &str,
    expected_source_hash: &str,
) -> Result<String> {
    let settings = store.settings()?;
    require_playlist_mirroring_enabled(&settings)?;
    let _library_write = store.try_library_write()?;
    let _guard = PLAYLIST_SYNC_LOCK
        .lock()
        .map_err(|_| "Playlist sync lock is unavailable")?;
    let mut state = read_state(store)?;
    if state.writes_paused {
        return Err(restored_pause_message().into());
    }
    if state.paused_mirrors.contains(id) {
        return Err("Mirror is paused; explicitly resume it before migration".into());
    }
    let path = state
        .mirror_paths
        .get(id)
        .map(PathBuf::from)
        .ok_or("Mirror has no saved path binding")?;
    let old = fs::read_to_string(&path).map_err(|error| format!("Cannot read mirror: {error}"))?;
    let current_hash = digest(old.as_bytes());
    if current_hash != expected_source_hash
        || state
            .mirror_hashes
            .get(id)
            .is_some_and(|baseline| baseline != &current_hash)
    {
        return Err(
            "Mirror changed since preview or has unsaved external edits; it was preserved".into(),
        );
    }
    if crate::portable_playlist::is_portable_playlist(&old) {
        return Ok(path.to_string_lossy().into_owned());
    }
    let (name, tracks) = if id == "favorites" {
        (
            "Liked Songs".to_owned(),
            store.list_tracks("favorites", None)?,
        )
    } else {
        let collection = store
            .list_collections()?
            .into_iter()
            .find(|item| item.id == id)
            .ok_or("Collection not found")?;
        (collection.name, store.list_tracks("collection", Some(id))?)
    };
    let body = render_managed_playlist_m3u_with_options(
        store,
        id,
        &name,
        &tracks,
        path.parent().unwrap_or(Path::new(".")),
        &saved_mirror_options(store, id)?,
    )?;
    archive_mirror(
        &mut state,
        &path.parent().unwrap_or(Path::new(".")),
        "Migration",
        id,
        &old,
    )?;
    atomic_write(&path, body.as_bytes())?;
    state
        .mirror_hashes
        .insert(id.to_owned(), digest(body.as_bytes()));
    persist_state(store, &state)?;
    Ok(path.to_string_lossy().into_owned())
}

/// Explicitly recreate the one-way history mirror after its file was deleted or moved away.
pub fn resume_history_mirror(
    store: &Store,
    history: &crate::playback_history::PlaybackHistory,
    settings: &Settings,
) -> Result<String> {
    require_playlist_mirroring_enabled(settings)?;
    let _library_write = store.try_library_write()?;
    let _guard = PLAYLIST_SYNC_LOCK
        .lock()
        .map_err(|_| "Playlist sync lock is unavailable")?;
    let dir = mirrors_dir(settings).ok_or("Music directory is not configured")?;
    fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let mut state = read_state(store)?;
    if state.writes_paused {
        return Err(restored_pause_message().into());
    }
    let old_keys = state
        .mirror_paths
        .keys()
        .filter(|key| *key == "history" || key.starts_with("history:"))
        .cloned()
        .collect::<Vec<_>>();
    refuse_edited_files(&state, &old_keys)?;
    let options = restore_render_options(store, settings, &state, "history")?;
    for key in old_keys {
        if let Some(path) = state.mirror_paths.get(&key).map(PathBuf::from) {
            if let Ok(contents) = fs::read_to_string(&path) {
                archive_mirror(
                    &mut state,
                    &dir,
                    "History",
                    &key.replace(':', "__"),
                    &contents,
                )?;
                fs::remove_file(path).map_err(|error| error.to_string())?;
            }
        }
        state.mirror_paths.remove(&key);
        state.mirror_hashes.remove(&key);
        state.paused_mirrors.remove(&key);
        state.preserve_mirrors.remove(&key);
    }
    state.paused_mirrors.remove("history");
    state.preserve_mirrors.remove("history");
    let mut warnings = Vec::new();
    write_history_mirror(store, history, &dir, &mut state, &mut warnings, &options)?;
    persist_state(store, &state)?;
    let path = state
        .mirror_paths
        .get("history")
        .or_else(|| {
            state
                .mirror_paths
                .iter()
                .find(|(key, _)| key.starts_with("history:"))
                .map(|(_, path)| path)
        })
        .cloned()
        .ok_or_else(|| warnings.join("; ").trim().to_owned())?;
    Ok(path)
}

/// Import a discovered source only once. Reopening its canonical path returns the original
/// collection binding, including after the source file has temporarily disappeared.
/// Register the local audio files a playlist file points at (read-only,
/// already-known files are skipped) and then import or refresh the playlist.
/// `allow_file` lets a host widen its file access scope for each file first.
pub async fn import_local_playlist_with_files(
    store: &Store,
    path: &str,
    refresh: bool,
    mut allow_file: impl FnMut(&Path) -> Result<()>,
) -> Result<playlist_files::LocalPlaylistImport> {
    let _library_write = store.try_library_write()?;
    let settings = store.settings()?;
    let existing = store
        .list_asset_paths()?
        .into_iter()
        .map(std::path::PathBuf::from)
        .collect::<std::collections::HashSet<_>>();
    for file in playlist_files::referenced_local_files(&settings, path)? {
        allow_file(&file)?;
        if existing.contains(&file) {
            continue;
        }
        let Ok(mut track) = crate::media::inspect_local_file(&file, &settings).await else {
            continue;
        };
        track.provenance["readOnly"] = serde_json::json!(true);
        let hash = track
            .id
            .strip_prefix("local:")
            .unwrap_or(&track.id)
            .to_owned();
        let codec = track.provenance["codec"]
            .as_str()
            .unwrap_or("unknown")
            .to_owned();
        let asset = crate::models::LocalAsset {
            sample_rate: None,
            channels: None,
            bit_depth: None,
            duration_seconds: None,
            size_bytes: None,
            bitrate_origin: None,
            id: uuid::Uuid::new_v4().to_string(),
            recording_id: track.id.clone(),
            path: file.to_string_lossy().into_owned(),
            hash,
            source_codec: codec.clone(),
            final_codec: codec,
            source_bitrate: track.provenance["bitrateKbps"].as_f64(),
            final_bitrate: track.provenance["bitrateKbps"].as_f64(),
            processing: "external-readonly".into(),
            track,
        };
        store.save_asset(&asset)?;
    }
    if refresh {
        refresh_discovered_playlist(store, &settings, path)
    } else {
        import_discovered_playlist(store, &settings, path)
    }
}

pub fn import_discovered_playlist(
    store: &Store,
    settings: &Settings,
    path: &str,
) -> Result<playlist_files::LocalPlaylistImport> {
    let _library_write = store.try_library_write()?;
    let _guard = PLAYLIST_SYNC_LOCK
        .lock()
        .map_err(|_| "Playlist sync lock is unavailable")?;
    let canonical = fs::canonicalize(path).map_err(|_| "Playlist file is unavailable")?;
    let key = canonical.to_string_lossy().into_owned();
    let mut state = read_state(store)?;
    if let Some(id) = state
        .sources
        .get(&key)
        .and_then(|s| s.collection_id.clone())
    {
        let collection = store
            .list_collections()?
            .into_iter()
            .find(|c| c.id == id)
            .ok_or("Playlist collection binding is missing")?;
        return Ok(playlist_files::LocalPlaylistImport {
            imported_count: collection.track_count as usize,
            unmatched_count: 0,
            collection,
            warning: None,
        });
    }
    let imported = playlist_files::import_local_playlist(settings, store, &key)?;
    let contents = read_playlist(&canonical)?;
    let hash = digest(contents.as_bytes());
    let source = state.sources.entry(key).or_default();
    source.collection_id = Some(imported.collection.id.clone());
    source.original_name = Some(imported.collection.name.clone());
    source.last_source_hash = Some(hash.clone());
    if !source.snapshots.iter().any(|s| s.revision == hash) {
        source.snapshots.push(SourceSnapshot {
            revision: hash,
            captured_at: chrono::Utc::now().to_rfc3339(),
            contents,
        });
    }
    persist_state(store, &state)?;
    Ok(imported)
}

/// Explicitly refresh a changed source into a new collection version, keeping the old
/// collection and every prior snapshot intact. The source binding advances only after import succeeds.
pub fn refresh_discovered_playlist(
    store: &Store,
    settings: &Settings,
    path: &str,
) -> Result<playlist_files::LocalPlaylistImport> {
    let _library_write = store.try_library_write()?;
    let _guard = PLAYLIST_SYNC_LOCK
        .lock()
        .map_err(|_| "Playlist sync lock is unavailable")?;
    let canonical = fs::canonicalize(path).map_err(|_| "Playlist file is unavailable")?;
    let key = canonical.to_string_lossy().into_owned();
    let contents = read_playlist(&canonical)?;
    let hash = digest(contents.as_bytes());
    let mut state = read_state(store)?;
    let existing = state
        .sources
        .get(&key)
        .and_then(|source| source.collection_id.clone());
    if existing.is_none() {
        return Err("Import this playlist once before refreshing it".into());
    }
    let imported = playlist_files::import_local_playlist(settings, store, &key)?;
    let source = state.sources.entry(key).or_default();
    source.collection_id = Some(imported.collection.id.clone());
    source.personal_collection_id = None;
    source.original_name = Some(imported.collection.name.clone());
    source.last_source_hash = Some(hash.clone());
    if !source
        .snapshots
        .iter()
        .any(|snapshot| snapshot.revision == hash)
    {
        source.snapshots.push(SourceSnapshot {
            revision: hash,
            captured_at: chrono::Utc::now().to_rfc3339(),
            contents,
        });
    }
    persist_state(store, &state)?;
    Ok(imported)
}

/// Stable path used by the user-facing playlist export command.
pub fn export_playlist_path(
    store: &Store,
    settings: &Settings,
    collection_id: &str,
) -> Result<String> {
    let _library_write = store.try_library_write()?;
    let collection = store
        .list_collections()?
        .into_iter()
        .find(|item| item.id == collection_id)
        .ok_or("Collection not found")?;
    let tracks = current_collection_tracks(store, collection_id)?;
    let mirrors = mirrors_dir(settings).ok_or("Choose a music directory first")?;
    let export_root = mirrors.join("Exports");
    let body = if settings.playlist_mirroring_enabled {
        sync_playlists(store, settings)?;
        let state = read_state(store)?;
        let relative_dir = mirror_relative_directory(store, &state, collection_id, &tracks)?;
        let mirror_path = mirrors
            .join(relative_dir)
            .join(format!("{}.m3u8", collection.id));
        let bytes =
            fs::read(&mirror_path).map_err(|e| format!("Cannot read playlist mirror: {e}"))?;
        if state
            .mirror_hashes
            .get(collection_id)
            .is_some_and(|baseline| *baseline == digest(&bytes))
        {
            bytes
        } else {
            // The file there is somebody else's or was edited, and was kept: export the playlist itself.
            render_managed_playlist_m3u_with_options(
                store,
                collection_id,
                &collection.name,
                &tracks,
                &export_root,
                &saved_mirror_options(store, collection_id)?,
            )?
            .into_bytes()
        }
    } else {
        render_managed_playlist_m3u_with_options(
            store,
            collection_id,
            &collection.name,
            &tracks,
            &export_root,
            &saved_mirror_options(store, collection_id)?,
        )?
        .into_bytes()
    };
    let path = write_named_export(&export_root, &collection.id, &collection.name, &body)?;
    Ok(path.to_string_lossy().into_owned())
}

/// Build an export DTO from current ordered playlist data and explicit hierarchy
/// metadata. Collection/provider IDs and raw provenance never become export IDs.
pub fn portable_playlist_input(
    store: &Store,
    collection_id: &str,
) -> Result<crate::portable_playlist::PlaylistInput> {
    portable_playlist_input_for_purpose(
        store,
        collection_id,
        crate::portable_playlist::PlaylistPurpose::LocalMirror,
    )
}

fn portable_playlist_input_for_purpose(
    store: &Store,
    collection_id: &str,
    purpose: crate::portable_playlist::PlaylistPurpose,
) -> Result<crate::portable_playlist::PlaylistInput> {
    if collection_id == "favorites" {
        let name = crate::sidebar_layout::load(store)
            .ok()
            .and_then(|layout| layout.names.get("favorites").cloned())
            .unwrap_or_else(|| "Liked Songs".into());
        let tracks = store.list_tracks("favorites", None)?;
        let mut input = crate::portable_playlist::PlaylistInput {
            id: "favorites".into(),
            name,
            folder_ancestry: crate::playlist_hierarchy::folder_ancestry(store, "favorites")?,
            sections: crate::playlist_hierarchy::sections(store, "favorites")?,
            entries: tracks
                .iter()
                .map(|track| crate::portable_playlist::PortableEntry {
                    track: crate::portable_playlist::PortableTrack::from_track(track),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        if purpose == crate::portable_playlist::PlaylistPurpose::LocalMirror {
            attach_local_mirror_resources(store, &mut input, &tracks)?;
        }
        return Ok(input);
    }
    let collection = store
        .list_collections()?
        .into_iter()
        .find(|item| item.id == collection_id)
        .ok_or("Playlist not found")?;
    require_finished_playlist(store, collection_id)?;
    let tracks = store.list_tracks("collection", Some(collection_id))?;
    let mut input =
        portable_playlist_input_for_tracks_base(store, collection_id, collection.name, &tracks)?;
    attach_user_notes(store, collection_id, purpose, &mut input)?;
    if purpose == crate::portable_playlist::PlaylistPurpose::LocalMirror {
        attach_local_mirror_resources(store, &mut input, &tracks)?;
    }
    Ok(input)
}

/// Carry the user's notes into the export: entry notes fill an entry's note
/// (which the writer only emits when notes are included), and the playlist's
/// note becomes its description unless a share-purpose export is requested.
fn attach_user_notes(
    store: &Store,
    collection_id: &str,
    purpose: crate::portable_playlist::PlaylistPurpose,
    input: &mut crate::portable_playlist::PlaylistInput,
) -> Result<()> {
    let prefix = format!("{collection_id}/");
    for note in store.list_playlist_entry_notes(collection_id)? {
        let Some(occurrence) = note.target_key.strip_prefix(&prefix) else {
            continue;
        };
        if let Some(entry) = input
            .entries
            .iter_mut()
            .find(|entry| entry.id == occurrence && entry.note.is_none())
        {
            entry.note = Some(note.body);
        }
    }
    if purpose != crate::portable_playlist::PlaylistPurpose::Share && input.description.is_none() {
        if let Some(note) = store.get_note("playlist", collection_id)? {
            // The portable format caps a description at 4 KiB.
            let mut end = note.body.len().min(4000);
            while !note.body.is_char_boundary(end) {
                end -= 1;
            }
            input.description = Some(note.body[..end].to_owned());
        }
    }
    Ok(())
}

fn portable_playlist_input_for_tracks(
    store: &Store,
    collection_id: &str,
    name: String,
    tracks: &[Track],
) -> Result<crate::portable_playlist::PlaylistInput> {
    let mut input = portable_playlist_input_for_tracks_base(store, collection_id, name, tracks)?;
    attach_local_mirror_resources(store, &mut input, tracks)?;
    Ok(input)
}

fn portable_playlist_input_for_tracks_base(
    store: &Store,
    collection_id: &str,
    name: String,
    tracks: &[Track],
) -> Result<crate::portable_playlist::PlaylistInput> {
    let input = crate::portable_playlist::PlaylistInput {
        id: collection_id.to_owned(),
        name,
        folder_ancestry: crate::playlist_hierarchy::folder_ancestry(store, collection_id)?,
        sections: crate::playlist_hierarchy::sections(store, collection_id)?,
        entries: crate::playlist_hierarchy::portable_entries(store, collection_id, tracks)?,
        ..crate::portable_playlist::PlaylistInput::default()
    };
    Ok(input)
}

fn attach_local_mirror_resources(
    store: &Store,
    input: &mut crate::portable_playlist::PlaylistInput,
    tracks: &[Track],
) -> Result<()> {
    let music_directory = store.settings()?.music_directory;
    let directory = (!music_directory.trim().is_empty())
        .then(|| PathBuf::from(music_directory).join("Playlists"));
    attach_local_resources_at(store, input, tracks, directory.as_deref())
}

fn attach_local_resources_at(
    store: &Store,
    input: &mut crate::portable_playlist::PlaylistInput,
    tracks: &[Track],
    directory: Option<&Path>,
) -> Result<()> {
    let paths = tracks
        .iter()
        .filter_map(|track| track.local_path.clone())
        .collect::<Vec<_>>();
    let assets = store.registered_asset_paths(&paths)?;
    for (entry, track) in input.entries.iter_mut().zip(tracks) {
        if let (Some(directory), Some(path)) = (directory, track.local_path.as_deref()) {
            if assets.contains(path) {
                if let Ok(resource) = relative_path_resource(directory, Path::new(path)) {
                    entry.resolved_resource = Some(resource);
                }
            }
        }
        // A remembered audio candidate is an explicit user-selected playback
        // source. Keep it in local mirrors when there is no available local file.
        if entry.resolved_resource.is_none() {
            entry.resolved_resource = track
                .provenance
                .get("candidateUrl")
                .and_then(serde_json::Value::as_str)
                .filter(|url| url.starts_with("https://") && !url.chars().any(char::is_control))
                .map(str::to_owned);
        }
    }
    Ok(())
}

fn export_tracks(store: &Store, collection_id: &str) -> Result<Vec<Track>> {
    if collection_id == "favorites" {
        store.list_tracks("favorites", None)
    } else {
        store.list_tracks("collection", Some(collection_id))
    }
}

fn attach_local_export_resources(
    store: &Store,
    input: &mut crate::portable_playlist::PlaylistInput,
    tracks: &[Track],
    export_dir: &Path,
) {
    let Ok(assets) = store.list_assets() else {
        return;
    };
    for (entry, track) in input.entries.iter_mut().zip(tracks) {
        entry.resolved_resource = track
            .local_path
            .as_deref()
            .and_then(|path| assets.iter().find(|asset| asset.path == path))
            .and_then(|asset| relative_path_resource(export_dir, Path::new(&asset.path)).ok());
    }
}

pub fn preview_portable_playlist_export(
    store: &Store,
    collection_id: &str,
    options: &crate::portable_playlist::PlaylistExportOptions,
) -> Result<crate::portable_playlist::PlaylistExportPreview> {
    let input = portable_playlist_input_for_purpose(store, collection_id, options.purpose)?;
    crate::portable_playlist::preview_export(&input, options)
}

pub fn render_portable_playlist_export(
    store: &Store,
    collection_id: &str,
    options: &crate::portable_playlist::PlaylistExportOptions,
) -> Result<String> {
    let input = portable_playlist_input_for_purpose(store, collection_id, options.purpose)?;
    render_portable_m3u(&input, options)
}

pub fn export_portable_playlist_path(
    store: &Store,
    collection_id: &str,
    options: &crate::portable_playlist::PlaylistExportOptions,
) -> Result<String> {
    export_portable_playlist_path_with_fallback(store, collection_id, options, None)
}

pub fn export_portable_playlist_path_with_fallback(
    store: &Store,
    collection_id: &str,
    options: &crate::portable_playlist::PlaylistExportOptions,
    fallback_download_dir: Option<&Path>,
) -> Result<String> {
    let _library_write = store.try_library_write()?;
    let settings = store.settings()?;
    let export_dir = if let Some(mirrors) = mirrors_dir(&settings) {
        mirrors.join("Exports")
    } else if options.purpose == crate::portable_playlist::PlaylistPurpose::Share {
        fallback_download_dir
            .map(Path::to_path_buf)
            .ok_or("Choose a music directory or Downloads folder first")?
    } else {
        return Err("Choose a music directory first".into());
    };
    fs::create_dir_all(&export_dir).map_err(|error| error.to_string())?;
    let mut input = portable_playlist_input_for_purpose(store, collection_id, options.purpose)?;
    if options.purpose == crate::portable_playlist::PlaylistPurpose::LocalMirror {
        let tracks = export_tracks(store, collection_id)?;
        attach_local_export_resources(store, &mut input, &tracks, &export_dir);
    }
    let mut body = render_portable_m3u(&input, options)?;
    body = body.replacen("#EXTM3U\n", "#EXTM3U\n#BURRATA-EXPORT\n", 1);
    let path = write_named_export(&export_dir, collection_id, &input.name, body.as_bytes())?;
    Ok(path.to_string_lossy().into_owned())
}

/// The preview of the whole history, the number of files it needs, and the mark of exactly these plays.
pub fn preview_history_export(
    history: &crate::playback_history::PlaybackHistory,
    options: &crate::portable_playlist::PlaylistExportOptions,
) -> Result<(
    crate::portable_playlist::PlaylistExportPreview,
    usize,
    String,
)> {
    let input = history_playlist_input(history, None)?;
    let snapshot = history_snapshot(&input.entries);
    let (preview, files) = preview_history_files(input, options)?;
    Ok((preview, files, snapshot))
}

/// The number of plays and a hash of their identities in order.
fn history_snapshot(entries: &[crate::portable_playlist::PortableEntry]) -> String {
    let ids = entries.iter().map(|entry| entry.id.as_str());
    let ids = ids.collect::<Vec<_>>().join("\n");
    format!("{}-{}", entries.len(), &digest(ids.as_bytes())[..32])
}

fn preview_history_files(
    input: crate::portable_playlist::PlaylistInput,
    options: &crate::portable_playlist::PlaylistExportOptions,
) -> Result<(crate::portable_playlist::PlaylistExportPreview, usize)> {
    let files = history_export_files(input, options)?;
    let mut total: Option<crate::portable_playlist::PlaylistExportPreview> = None;
    for (file, _) in &files {
        let part = crate::portable_playlist::preview_export(file, options)?;
        total = Some(match total {
            None => part,
            Some(mut sum) => {
                sum.entry_count += part.entry_count;
                sum.local_entries += part.local_entries;
                sum.identity_placeholders += part.identity_placeholders;
                sum.search_links += part.search_links;
                sum.requires_burrata |= part.requires_burrata;
                sum
            }
        });
    }
    Ok((total.unwrap_or_default(), files.len()))
}

/// Which part of a long history to render.
#[derive(Debug, Clone, Default)]
pub struct HistoryExportPart {
    /// The file, counted from 1 (newest plays first). Without it the history must fit in one.
    pub file: Option<usize>,
    /// The preview's mark: plays since then are left out, and any other change is refused, so that all files of
    /// one export fit together.
    pub snapshot: Option<String>,
}

pub fn render_history_export(
    history: &crate::playback_history::PlaybackHistory,
    options: &crate::portable_playlist::PlaylistExportOptions,
    part: HistoryExportPart,
) -> Result<String> {
    render_history_part(history_playlist_input(history, None)?, options, part)
}

fn render_history_part(
    mut input: crate::portable_playlist::PlaylistInput,
    options: &crate::portable_playlist::PlaylistExportOptions,
    part: HistoryExportPart,
) -> Result<String> {
    if let Some(snapshot) = &part.snapshot {
        // A sync can add older plays in between; only plays at the newest end can be left out.
        let plays = snapshot
            .split('-')
            .next()
            .and_then(|plays| plays.parse::<usize>().ok());
        let newer = plays
            .and_then(|plays| input.entries.len().checked_sub(plays))
            .filter(|newer| history_snapshot(&input.entries[*newer..]) == *snapshot)
            .ok_or("The listening history changed during the export. Start it again")?;
        input.entries.drain(..newer);
    }
    let mut files = history_export_files(input, options)?;
    let count = files.len();
    match part.file {
        None if count > 1 => Err(format!(
            "The listening history needs {count} files. Ask for one of them with file 1 to {count}"
        )),
        None => Ok(files.swap_remove(0).1),
        Some(file) if (1..=count).contains(&file) => Ok(files.swap_remove(file - 1).1),
        Some(_) => Err(format!("The listening history has {count} files")),
    }
}

/// A long history as several playlist files that Burrata can import again, each with its text.
/// They are filled from the oldest play on, so that a new play changes the first file only.
fn history_export_files(
    input: crate::portable_playlist::PlaylistInput,
    options: &crate::portable_playlist::PlaylistExportOptions,
) -> Result<Vec<(crate::portable_playlist::PlaylistInput, String)>> {
    let too_large = |entries: usize, error: &String| {
        entries > MAX_ENTRIES
            || error
                .to_string()
                .contains(crate::portable_playlist::TOO_LARGE)
    };
    // The lines added after the format's own check count as well.
    let render = |input: &crate::portable_playlist::PlaylistInput| {
        let text = render_portable_m3u(input, options)?;
        if text.len() as u64 > MAX_BYTES {
            return Err(crate::portable_playlist::TOO_LARGE.into());
        }
        Ok(text)
    };
    match render(&input) {
        Ok(text) => return Ok(vec![(input, text)]),
        Err(error) if !too_large(input.entries.len(), &error) => return Err(error),
        Err(_) => {}
    }
    let mut input = input;
    let mut rest = std::mem::take(&mut input.entries);
    let mut files = Vec::new();
    while !rest.is_empty() {
        let mut size = MAX_ENTRIES;
        loop {
            let from = rest.len().saturating_sub(size);
            let mut part = crate::portable_playlist::PlaylistInput {
                entries: rest[from..].to_vec(),
                ..input.clone()
            };
            // Room for the final number in the name.
            part.name = format!("{} 999 of 999", input.name);
            match render(&part) {
                Ok(_) => {
                    rest.truncate(from);
                    files.push(part);
                    break;
                }
                Err(error) if size > 1 && too_large(part.entries.len(), &error) => size /= 2,
                Err(error) => return Err(error),
            }
        }
    }
    files.reverse();
    let count = files.len();
    files
        .into_iter()
        .enumerate()
        .map(|(index, mut part)| {
            part.id = format!("{}-{}", input.id, index + 1);
            part.name = format!("{} {} of {count}", input.name, index + 1);
            let text = render(&part)?;
            Ok((part, text))
        })
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortablePlaylistImportPreview {
    pub preview_id: String,
    pub source_hash: String,
    pub name: String,
    pub entry_count: usize,
    pub duplicate_occurrences: usize,
    pub exact_local_matches: usize,
    pub ambiguous_local_matches: usize,
    pub unresolved_entries: usize,
    pub provider_match_suggestions: usize,
    pub provider_ambiguous_entries: usize,
    pub provider_conflict_entries: usize,
    pub matching_level: crate::recording_match::MatchLevel,
    pub mode: PortablePlaylistImportMode,
    pub target_collection_id: Option<String>,
    pub target_name: Option<String>,
    pub target_entry_count: usize,
    pub target_fingerprint: Option<String>,
    pub projected_added_entries: usize,
    pub projected_skipped_duplicates: usize,
    pub folder_ancestry: Vec<String>,
    pub sections: Vec<PortablePlaylistSectionPreview>,
    pub entries: Vec<PortablePlaylistEntryPreview>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum PortablePlaylistImportMode {
    #[default]
    Create,
    Update,
    Merge,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum PortablePlaylistDuplicatePolicy {
    #[default]
    Keep,
    Skip,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortablePlaylistImportOptions {
    #[serde(default)]
    pub matching_level: crate::recording_match::MatchLevel,
    #[serde(default)]
    pub mode: PortablePlaylistImportMode,
    #[serde(default)]
    pub target_collection_id: Option<String>,
    #[serde(default)]
    pub duplicate_policy: PortablePlaylistDuplicatePolicy,
    #[serde(default)]
    pub destination_name: Option<String>,
    #[serde(default)]
    pub destination_folder_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortablePlaylistEntryPreview {
    pub entry_order: usize,
    pub order: usize,
    pub title: String,
    pub artists: Vec<String>,
    pub version: Option<String>,
    pub duration_seconds: Option<f64>,
    pub section_name: Option<String>,
    pub status: String,
    pub provider: Option<String>,
    pub provider_title: Option<String>,
    pub provider_artist: Option<String>,
    pub provider_version: Option<String>,
    pub provider_duration_seconds: Option<f64>,
    pub relationship: Option<String>,
    pub reason: Option<String>,
    pub conflicts: Vec<String>,
    #[serde(default)]
    pub provider_options: Vec<PortablePlaylistProviderOption>,
    pub suggested_selection: Option<PortablePlaylistProviderSelection>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortablePlaylistProviderOption {
    pub provider: String,
    pub source_id: String,
    pub title: String,
    pub artist: Option<String>,
    pub version: Option<String>,
    pub duration_seconds: Option<f64>,
    pub relationship: String,
    pub action: String,
    pub evidence: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PortablePlaylistProviderSelection {
    pub entry_order: usize,
    pub provider: String,
    pub source_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortablePlaylistSectionPreview {
    pub name: String,
    pub entry_count: usize,
}

/// Preview a share file without writing to the library, history, or favorites.
pub fn preview_portable_playlist_import(
    store: &Store,
    text: &str,
) -> Result<PortablePlaylistImportPreview> {
    let input = crate::portable_playlist::parse(text).map_err(|error| error.to_string())?;
    let (tracks, exact, ambiguous) = resolve_portable_import_tracks(store, &input)?;
    let unique_ids = tracks.iter().map(|track| &track.id).collect::<HashSet<_>>();
    let duplicate_occurrences = tracks.len().saturating_sub(unique_ids.len());
    let unresolved_entries = tracks
        .iter()
        .filter(|track| track.provider == "import")
        .count();
    let mut warnings = Vec::new();
    if unresolved_entries > 0 {
        warnings.push(format!(
            "{unresolved_entries} entries will retain unverified metadata and will not be downloaded"
        ));
    }
    if ambiguous > 0 {
        warnings.push(format!(
            "{ambiguous} entries match multiple local recordings and will remain unresolved"
        ));
    }
    Ok(PortablePlaylistImportPreview {
        preview_id: String::new(),
        source_hash: digest(text.as_bytes()),
        name: input.name,
        entry_count: tracks.len(),
        duplicate_occurrences,
        exact_local_matches: exact,
        ambiguous_local_matches: ambiguous,
        unresolved_entries,
        provider_match_suggestions: 0,
        provider_ambiguous_entries: 0,
        provider_conflict_entries: 0,
        matching_level: crate::recording_match::MatchLevel::Balanced,
        mode: PortablePlaylistImportMode::Create,
        target_collection_id: None,
        target_name: None,
        target_entry_count: 0,
        target_fingerprint: None,
        projected_added_entries: tracks.len(),
        projected_skipped_duplicates: 0,
        folder_ancestry: input
            .folder_ancestry
            .iter()
            .map(|folder| folder.name.clone())
            .collect(),
        sections: input
            .sections
            .iter()
            .map(|section| PortablePlaylistSectionPreview {
                name: section.name.clone(),
                entry_count: input
                    .entries
                    .iter()
                    .filter(|entry| entry.section_id.as_deref() == Some(section.id.as_str()))
                    .count(),
            })
            .collect(),
        entries: input
            .entries
            .iter()
            .enumerate()
            .map(|(index, entry)| PortablePlaylistEntryPreview {
                entry_order: index + 1,
                order: index + 1,
                title: entry.track.title.clone(),
                artists: entry
                    .track
                    .artists
                    .iter()
                    .map(|artist| artist.name.clone())
                    .collect(),
                version: entry.track.version.clone(),
                duration_seconds: entry.track.duration_seconds,
                section_name: entry.section_id.as_deref().and_then(|id| {
                    input
                        .sections
                        .iter()
                        .find(|section| section.id == id)
                        .map(|section| section.name.clone())
                }),
                status: if tracks
                    .get(index)
                    .is_some_and(|track| track.provider != "import")
                {
                    "exactLocal"
                } else {
                    "unresolved"
                }
                .into(),
                provider: None,
                provider_title: None,
                provider_artist: None,
                provider_version: None,
                provider_duration_seconds: None,
                relationship: None,
                reason: None,
                conflicts: Vec::new(),
                provider_options: Vec::new(),
                suggested_selection: None,
            })
            .collect(),
        warnings,
    })
}

/// Review local assets first, then inspect configured streaming providers with
/// the shared recording resolver policy. Provider choices are bound by a fresh
/// lookup when applied; ephemeral URLs are never stored in preview state.
pub async fn preview_portable_playlist_import_with_options(
    store: &Store,
    acquisition: &crate::acquisition::AcquisitionManager,
    settings: &Settings,
    text: &str,
    options: PortablePlaylistImportOptions,
) -> Result<PortablePlaylistImportPreview> {
    if text.len() > 2 * 1024 * 1024 {
        return Err("Portable playlist imports are limited to 2 MB".into());
    }
    validate_portable_import_override(options.destination_name.as_deref(), 120)?;
    validate_portable_import_override(options.destination_folder_path.as_deref(), 2048)?;
    let input = crate::portable_playlist::parse(text).map_err(|error| error.to_string())?;
    let (tracks, exact, ambiguous) = resolve_portable_import_tracks(store, &input)?;
    let mut entries = input
        .entries
        .iter()
        .enumerate()
        .map(|(index, entry)| PortablePlaylistEntryPreview {
            entry_order: index + 1,
            order: index + 1,
            title: entry.track.title.clone(),
            artists: entry
                .track
                .artists
                .iter()
                .map(|artist| artist.name.clone())
                .collect(),
            version: entry.track.version.clone(),
            duration_seconds: entry.track.duration_seconds,
            section_name: entry.section_id.as_deref().and_then(|id| {
                input
                    .sections
                    .iter()
                    .find(|section| section.id == id)
                    .map(|section| section.name.clone())
            }),
            status: if entry.track.concert_track().is_some() {
                "exactSource".into()
            } else if tracks
                .get(index)
                .is_some_and(|track| track.provider != "import")
            {
                "exactLocal".into()
            } else {
                "unresolved".into()
            },
            provider: None,
            provider_title: None,
            provider_artist: None,
            provider_version: None,
            provider_duration_seconds: None,
            relationship: None,
            reason: None,
            conflicts: Vec::new(),
            provider_options: Vec::new(),
            suggested_selection: None,
        })
        .collect::<Vec<_>>();
    let provider_ids = portable_import_providers(settings);
    let mut provider_matches = 0;
    let mut provider_ambiguous = 0;
    let mut provider_conflicts = 0;
    let mut searched = HashSet::new();
    let mut provider_failures = 0usize;
    if !provider_ids.is_empty() {
        for (index, entry) in input.entries.iter().enumerate() {
            if matches!(entries[index].status.as_str(), "exactLocal" | "exactSource")
                || !searched.insert(tracks[index].id.clone())
            {
                continue;
            }
            // Bound latency and provider traffic for large files. Each repeated
            // recording shares the first occurrence's safe result summary.
            if searched.len() > 32 {
                break;
            }
            let requested = entry.track.to_track();
            let candidates = match tokio::time::timeout(
                std::time::Duration::from_secs(8),
                acquisition.prefetch_preview_candidates(&requested, &provider_ids, settings),
            )
            .await
            {
                Ok(Ok(candidates)) => candidates,
                Ok(Err(_)) | Err(_) => {
                    provider_failures += 1;
                    Vec::new()
                }
            };
            let assessed = assess_portable_provider_candidates(
                store,
                &requested,
                candidates,
                options.matching_level,
            );
            let suggestions = assessed
                .iter()
                .filter(|(_, assessment)| {
                    assessment.action != crate::recording_match::MatchAction::Reject
                        && assessment.relationship
                            != crate::recording_match::MatchRelationship::Unresolved
                })
                .collect::<Vec<_>>();
            let row = &mut entries[index];
            row.provider_options = suggestions
                .iter()
                .filter_map(|(candidate, assessment)| {
                    let source_id = portable_provider_source_id(candidate)?;
                    Some(PortablePlaylistProviderOption {
                        provider: candidate.provider.clone(),
                        source_id,
                        title: safe_import_display(&candidate.title, 512),
                        artist: candidate
                            .uploader
                            .as_deref()
                            .map(|value| safe_import_display(value, 512)),
                        version: candidate
                            .source_metadata
                            .as_ref()
                            .and_then(|metadata| {
                                metadata
                                    .get("version")
                                    .or_else(|| metadata.get("versionTitle"))
                            })
                            .and_then(serde_json::Value::as_str)
                            .map(|value| safe_import_display(value, 256))
                            .filter(|value| !value.is_empty()),
                        duration_seconds: candidate.duration_seconds.filter(|value| {
                            value.is_finite() && *value > 0.0 && *value <= 604_800.0
                        }),
                        relationship: format!("{:?}", assessment.relationship),
                        action: format!("{:?}", assessment.action),
                        evidence: assessment
                            .reasons
                            .iter()
                            .map(|reason| format!("{:?}", reason))
                            .take(8)
                            .collect(),
                    })
                })
                .collect();
            if options.matching_level == crate::recording_match::MatchLevel::Exact
                && suggestions.len() == 1
                && suggestions[0].1.action == crate::recording_match::MatchAction::Accept
            {
                if let Some(source_id) = portable_provider_source_id(&suggestions[0].0) {
                    row.suggested_selection = Some(PortablePlaylistProviderSelection {
                        entry_order: row.entry_order,
                        provider: suggestions[0].0.provider.clone(),
                        source_id,
                    });
                }
            }
            if suggestions.len() == 1 {
                let (candidate, assessment) = suggestions[0];
                row.status = "providerSuggestion".into();
                row.provider = Some(candidate.provider.clone());
                row.provider_title = Some(safe_import_display(&candidate.title, 512));
                row.provider_artist = candidate
                    .uploader
                    .as_deref()
                    .map(|value| safe_import_display(value, 512));
                row.provider_duration_seconds = candidate
                    .duration_seconds
                    .filter(|value| value.is_finite() && *value > 0.0 && *value <= 604_800.0);
                row.relationship = Some(format!("{:?}", assessment.relationship));
                row.conflicts = Vec::new();
                row.reason = assessment
                    .reasons
                    .first()
                    .map(|reason| format!("{:?}", reason));
                provider_matches += 1;
            } else if suggestions.len() > 1 {
                row.status = "providerAmbiguous".into();
                row.reason =
                    Some("Multiple provider results satisfy the selected match policy".into());
                provider_ambiguous += 1;
            } else if !assessed.is_empty() {
                let conflicts = assessed
                    .iter()
                    .filter(|(_, assessment)| {
                        assessment.action == crate::recording_match::MatchAction::Reject
                    })
                    .collect::<Vec<_>>();
                if !conflicts.is_empty() {
                    row.status = "providerConflict".into();
                    row.conflicts = conflicts
                        .first()
                        .map(|(_, assessment)| {
                            assessment
                                .reasons
                                .iter()
                                .map(|reason| format!("{:?}", reason))
                                .take(8)
                                .collect()
                        })
                        .unwrap_or_default();
                    provider_conflicts += 1;
                }
            }
        }
    }
    // Replicated source occurrences carry the same evidence without another
    // provider lookup, while keeping one safe per-occurrence review row.
    let mut first_by_identity = HashMap::<String, usize>::new();
    for index in 0..input.entries.len() {
        let identity = tracks[index].id.clone();
        if let Some(first) = first_by_identity.get(&identity).copied() {
            if entries[index].status == "unresolved" {
                entries[index].status = entries[first].status.clone();
                entries[index].provider = entries[first].provider.clone();
                entries[index].provider_title = entries[first].provider_title.clone();
                entries[index].provider_artist = entries[first].provider_artist.clone();
                entries[index].provider_version = entries[first].provider_version.clone();
                entries[index].provider_duration_seconds = entries[first].provider_duration_seconds;
                entries[index].relationship = entries[first].relationship.clone();
                entries[index].reason = entries[first].reason.clone();
                entries[index].conflicts = entries[first].conflicts.clone();
                entries[index].provider_options = entries[first].provider_options.clone();
                entries[index].suggested_selection = entries[first]
                    .suggested_selection
                    .clone()
                    .map(|mut selection| {
                        selection.entry_order = entries[index].entry_order;
                        selection
                    });
            }
        } else {
            first_by_identity.insert(identity, index);
        }
    }
    provider_matches = entries
        .iter()
        .filter(|row| row.status == "providerSuggestion")
        .count();
    provider_ambiguous = entries
        .iter()
        .filter(|row| row.status == "providerAmbiguous")
        .count();
    provider_conflicts = entries
        .iter()
        .filter(|row| row.status == "providerConflict")
        .count();
    let target = portable_import_target(store, &options)?;
    let folder_ancestry = if let Some(path) = options.destination_folder_path.as_deref() {
        split_folder_names(path)
    } else if let Some(target) = target.as_ref() {
        collection_folder_ancestry(store, &target.0.id)?
    } else {
        input
            .folder_ancestry
            .iter()
            .map(|folder| folder.name.clone())
            .collect()
    };
    let source_hash = digest(text.as_bytes());
    let preview_id = uuid::Uuid::new_v4().to_string();
    let local_ambiguous = ambiguous;
    let unresolved_entries = entries
        .iter()
        .filter(|row| {
            matches!(
                row.status.as_str(),
                "unresolved" | "providerConflict" | "providerAmbiguous"
            )
        })
        .count();
    let mut projected_added = tracks.len();
    let mut skipped = 0;
    if options.mode == PortablePlaylistImportMode::Merge
        && options.duplicate_policy == PortablePlaylistDuplicatePolicy::Skip
    {
        let existing = store
            .list_tracks("collection", options.target_collection_id.as_deref())?
            .iter()
            .map(|track| track.id.clone())
            .collect::<HashSet<_>>();
        let destination_ids = existing;
        projected_added = 0;
        for track in &tracks {
            if destination_ids.contains(&track.id) {
                skipped += 1;
            } else {
                projected_added += 1;
            }
        }
    }
    let mut warnings = Vec::new();
    if unresolved_entries > 0 {
        warnings.push(format!("{unresolved_entries} entries remain unavailable or uncertain; review any provider choices before applying. Import does not download audio."));
    }
    if local_ambiguous > 0 {
        warnings.push(format!(
            "{local_ambiguous} entries match multiple local recordings"
        ));
    }
    if provider_failures > 0 {
        warnings.push(format!(
            "Provider lookup did not complete for {provider_failures} entries"
        ));
    }
    if searched.len() > 32 {
        warnings.push("Provider lookup was limited to 32 distinct unmatched recordings".into());
    }
    let preview = PortablePlaylistImportPreview {
        preview_id: preview_id.clone(),
        source_hash: source_hash.clone(),
        name: input.name.clone(),
        entry_count: tracks.len(),
        duplicate_occurrences: tracks.len().saturating_sub(
            tracks
                .iter()
                .map(|track| &track.id)
                .collect::<HashSet<_>>()
                .len(),
        ),
        exact_local_matches: exact,
        ambiguous_local_matches: ambiguous,
        unresolved_entries,
        provider_match_suggestions: provider_matches,
        provider_ambiguous_entries: provider_ambiguous,
        provider_conflict_entries: provider_conflicts,
        matching_level: options.matching_level,
        mode: options.mode,
        target_collection_id: target.as_ref().map(|target| target.0.id.clone()),
        target_name: target.as_ref().map(|target| target.0.name.clone()),
        target_entry_count: target.as_ref().map_or(0, |target| target.1),
        target_fingerprint: target.as_ref().map(|target| target.2.clone()),
        projected_added_entries: projected_added,
        projected_skipped_duplicates: skipped,
        folder_ancestry,
        sections: input
            .sections
            .iter()
            .map(|section| PortablePlaylistSectionPreview {
                name: section.name.clone(),
                entry_count: input
                    .entries
                    .iter()
                    .filter(|entry| entry.section_id.as_deref() == Some(section.id.as_str()))
                    .count(),
            })
            .collect(),
        entries,
        warnings,
    };
    let binding = serde_json::json!({
        "sourceHash": source_hash,
        "matchingLevel": options.matching_level,
        "mode": options.mode,
        "targetCollectionId": target.as_ref().map(|target| &target.0.id),
        "targetFingerprint": target.as_ref().map(|target| &target.2),
        "duplicatePolicy": options.duplicate_policy,
        "destinationName": options.destination_name,
        "destinationFolderPath": options.destination_folder_path,
        "providerOptions": preview.entries.iter().map(|entry| serde_json::json!({
            "entryOrder": entry.entry_order,
            "providerOptions": entry.provider_options.iter().map(|option| serde_json::json!({
                "provider": option.provider,
                "sourceId": option.source_id,
                "action": option.action,
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    });
    store.set_provider_cache(
        "portable-playlist-import-preview.v1",
        &preview_id,
        &binding,
        1800,
    )?;
    Ok(preview)
}

fn portable_import_providers(settings: &Settings) -> Vec<String> {
    let mut providers = Vec::new();
    for provider in std::iter::once(&settings.preferred_streaming_source).chain(
        settings
            .streaming_fallback_enabled
            .then_some(settings.streaming_fallback_sources.as_slice())
            .into_iter()
            .flatten(),
    ) {
        if matches!(provider.as_str(), "youtube" | "soundcloud" | "monochrome")
            && !providers.contains(provider)
        {
            providers.push(provider.clone());
        }
    }
    providers
}

fn assess_portable_provider_candidates(
    store: &Store,
    requested: &Track,
    candidates: Vec<Candidate>,
    matching_level: crate::recording_match::MatchLevel,
) -> Vec<(Candidate, crate::recording_match::MatchAssessment)> {
    candidates
        .into_iter()
        .map(|candidate| {
            let assessment = crate::recording_match_context::assess(
                store,
                requested,
                &candidate,
                matching_level,
                crate::recording_match::MatchStage::Search,
            );
            (candidate, assessment)
        })
        .collect()
}

fn safe_import_display(value: &str, max_chars: usize) -> String {
    value
        .chars()
        .filter(|character| !character.is_control())
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn portable_provider_source_id(candidate: &Candidate) -> Option<String> {
    if !matches!(
        candidate.provider.as_str(),
        "youtube" | "soundcloud" | "monochrome"
    ) {
        return None;
    }
    let prefix = format!("{}:", candidate.provider);
    let source_id = candidate.id.strip_prefix(&prefix).unwrap_or(&candidate.id);
    if source_id.is_empty()
        || source_id.len() > 256
        || !source_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'))
    {
        return None;
    }
    Some(source_id.to_owned())
}

fn portable_provider_selection_id(provider: &str, source_id: &str) -> Option<String> {
    if !matches!(provider, "youtube" | "soundcloud" | "monochrome")
        || source_id.is_empty()
        || source_id.len() > 256
        || !source_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'))
    {
        return None;
    }
    Some(format!("{provider}:{source_id}"))
}

fn portable_candidate_matches_selection(
    candidate: &Candidate,
    provider: &str,
    source_id: &str,
) -> bool {
    candidate.provider == provider
        && portable_provider_source_id(candidate).as_deref() == Some(source_id)
}

/// Resolve only a previously reviewed portable playback identity. The durable
/// track stores a provider and opaque source ID, never an ephemeral URL.
pub async fn resolve_portable_playback_candidate(
    store: &Store,
    acquisition: &crate::acquisition::AcquisitionManager,
    track: &Track,
    settings: &Settings,
    cancel: tokio::sync::watch::Receiver<bool>,
) -> Result<Option<Candidate>> {
    let Some(source) = track.provenance.get("portablePlaybackSource") else {
        return Ok(None);
    };
    let provider = source["provider"]
        .as_str()
        .filter(|provider| matches!(*provider, "youtube" | "soundcloud" | "monochrome"))
        .ok_or("Saved portable playback provider is invalid")?;
    let source_id = source["sourceId"]
        .as_str()
        .filter(|id| {
            !id.is_empty()
                && id.len() <= 256
                && id.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':')
                })
        })
        .ok_or("Saved portable playback source ID is invalid")?;
    let matching_level: crate::recording_match::MatchLevel =
        serde_json::from_value(source["matchingLevel"].clone())
            .map_err(|_| "Saved portable playback matching policy is invalid")?;
    let source_hash = source["sourceHash"]
        .as_str()
        .filter(|value| value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or("Saved portable playback source hash is invalid")?;
    let _ = source_hash;
    if !portable_import_providers(settings)
        .iter()
        .any(|configured| configured == provider)
    {
        return Err("The reviewed portable playback provider is no longer configured".into());
    }
    let candidates = tokio::time::timeout(std::time::Duration::from_secs(8), async {
        if provider == "youtube" {
            match crate::acquisition::inspect_portable_youtube_id_cancelled(
                track,
                source_id,
                settings,
                cancel.clone(),
            )
            .await
            {
                Ok(candidate) => Ok(vec![candidate]),
                // Retain the existing fresh-search route for installations
                // where direct extraction is unavailable. The final gate
                // below still requires the reviewed provider/source ID.
                Err(_) => {
                    acquisition
                        .find_fresh_preview_candidates_cancelled(
                            track,
                            &[provider.to_owned()],
                            settings,
                            cancel.clone(),
                        )
                        .await
                }
            }
        } else {
            acquisition
                .find_fresh_preview_candidates_cancelled(
                    track,
                    &[provider.to_owned()],
                    settings,
                    cancel.clone(),
                )
                .await
        }
    })
    .await
    .map_err(|_| "Portable playback source lookup timed out")??;
    if *cancel.borrow() {
        return Err("Cancelled".into());
    }
    let Some(candidate) = candidates
        .into_iter()
        .find(|candidate| portable_candidate_matches_selection(candidate, provider, source_id))
    else {
        return Err("The reviewed portable playback source is no longer available".into());
    };
    let assessment = crate::recording_match_context::assess(
        store,
        track,
        &candidate,
        matching_level,
        crate::recording_match::MatchStage::Search,
    );
    if assessment.action == crate::recording_match::MatchAction::Reject
        || assessment.relationship == crate::recording_match::MatchRelationship::Unresolved
    {
        return Err("Portable playback candidate no longer matches the reviewed track".into());
    }
    Ok(Some(candidate))
}

fn portable_import_target(
    store: &Store,
    options: &PortablePlaylistImportOptions,
) -> Result<Option<(crate::models::Collection, usize, String)>> {
    match options.mode {
        PortablePlaylistImportMode::Create => {
            if options.target_collection_id.is_some() {
                return Err("Create mode cannot target an existing playlist".into());
            }
            Ok(None)
        }
        PortablePlaylistImportMode::Update | PortablePlaylistImportMode::Merge => {
            let id = options
                .target_collection_id
                .as_deref()
                .filter(|id| !id.trim().is_empty())
                .ok_or("Choose an existing playlist for update or merge")?;
            if id.len() > 256 || ["favorites", "history", "downloads"].contains(&id) {
                return Err("Choose a regular named playlist".into());
            }
            let collection = store
                .list_collections()?
                .into_iter()
                .find(|collection| collection.id == id)
                .ok_or("Destination playlist was deleted or is unavailable")?;
            require_finished_playlist(store, id)?;
            let sync_state = read_state(store)?;
            if sync_state
                .sources
                .values()
                .any(|source| source.collection_id.as_deref() == Some(id))
                || store.is_browser_source_collection(id)?
            {
                return Err("This playlist is a protected source; choose its personal copy or another playlist".into());
            }
            let favorites_id = store
                .get_json_preference("playlistPreferences.v1")?
                .and_then(|value| value["favoritesPlaylistId"].as_str().map(str::to_owned));
            if favorites_id.as_deref() == Some(id) {
                return Err("Choose a regular named playlist instead of Liked Songs".into());
            }
            let tracks = store.list_tracks("collection", Some(id))?;
            let hierarchy = crate::playlist_hierarchy::load(store)?;
            let placement = hierarchy
                .playlists
                .iter()
                .find(|playlist| playlist.collection_id == id);
            let fingerprint = digest(
                &serde_json::to_vec(&serde_json::json!({
                    "collectionId":&collection.id,
                    "name":&collection.name,
                    "tracks":tracks.iter().map(|track| &track.id).collect::<Vec<_>>(),
                    "placement":placement,
                }))
                .map_err(|error| error.to_string())?,
            );
            Ok(Some((collection, tracks.len(), fingerprint)))
        }
    }
}

fn collection_folder_ancestry(store: &Store, collection_id: &str) -> Result<Vec<String>> {
    let hierarchy = crate::playlist_hierarchy::load(store)?;
    let Some(mut folder_id) = hierarchy
        .playlists
        .iter()
        .find(|placement| placement.collection_id == collection_id)
        .and_then(|placement| placement.folder_id.clone())
    else {
        return Ok(Vec::new());
    };
    let mut result = Vec::new();
    for _ in 0..32 {
        let Some(folder) = hierarchy
            .folders
            .iter()
            .find(|folder| folder.id == folder_id)
        else {
            return Err("Destination playlist has invalid folder placement".into());
        };
        result.push(folder.name.clone());
        let Some(parent) = folder.parent_id.clone() else {
            break;
        };
        folder_id = parent;
    }
    result.reverse();
    Ok(result)
}

fn validate_portable_import_override(value: Option<&str>, max_chars: usize) -> Result<()> {
    if value.is_some_and(|value| {
        value.trim().is_empty()
            || value.chars().count() > max_chars
            || value.chars().any(char::is_control)
    }) {
        return Err("Playlist destination override is invalid".into());
    }
    Ok(())
}

/// Apply reviewed playlist metadata, exact local matches, and provider identity
/// selections. No candidate URLs or audio downloads are persisted.
pub fn apply_portable_playlist_import(
    store: &Store,
    text: &str,
    preview_id: &str,
    expected_source_hash: &str,
    destination_name: Option<&str>,
    destination_folder_path: Option<&str>,
) -> Result<playlist_files::LocalPlaylistImport> {
    apply_portable_playlist_import_core(
        store,
        text,
        preview_id,
        expected_source_hash,
        destination_name,
        destination_folder_path,
        &HashMap::new(),
    )
}

/// Apply a preview after freshly resolving every explicitly reviewed provider
/// selection. Selected IDs are rechecked against the preview and matching
/// policy; candidates and URLs themselves are never trusted from the caller.
pub async fn apply_portable_playlist_import_with_providers(
    store: &Store,
    acquisition: &crate::acquisition::AcquisitionManager,
    settings: &Settings,
    text: &str,
    preview_id: &str,
    expected_source_hash: &str,
    destination_name: Option<&str>,
    destination_folder_path: Option<&str>,
    provider_selections: &[PortablePlaylistProviderSelection],
) -> Result<playlist_files::LocalPlaylistImport> {
    let binding = store
        .get_provider_cache("portable-playlist-import-preview.v1", preview_id)?
        .ok_or("Playlist preview expired; review the import again")?;
    if binding["sourceHash"].as_str() != Some(expected_source_hash)
        || digest(text.as_bytes()) != expected_source_hash
    {
        return Err("Playlist changed after preview; review the import again".into());
    }
    let input = crate::portable_playlist::parse(text).map_err(|error| error.to_string())?;
    let matching_level: crate::recording_match::MatchLevel =
        serde_json::from_value(binding["matchingLevel"].clone())
            .map_err(|_| "Playlist preview has an invalid matching policy")?;
    let (local_tracks, _, _) = resolve_portable_import_tracks(store, &input)?;
    let reviewed_options = binding["providerOptions"]
        .as_array()
        .ok_or("Playlist preview has no reviewed provider options")?;
    let configured_providers = portable_import_providers(settings);
    let mut selections_by_order = HashMap::new();
    let mut provider_sources = HashMap::new();
    let mut lookup_cache = HashMap::<(String, String, String), bool>::new();
    for selection in provider_selections {
        if selection.entry_order == 0
            || selection.entry_order > input.entries.len()
            || selections_by_order
                .insert(selection.entry_order, selection)
                .is_some()
        {
            return Err("Provider selections contain an invalid or repeated entry order".into());
        }
        if local_tracks[selection.entry_order - 1].provider != "import" {
            return Err("A provider selection cannot replace an exact local match".into());
        }
        if !configured_providers
            .iter()
            .any(|provider| provider == &selection.provider)
            || portable_provider_selection_id(&selection.provider, &selection.source_id).is_none()
        {
            return Err("Provider selection is invalid or no longer configured".into());
        }
        let row = reviewed_options
            .iter()
            .find(|row| row["entryOrder"].as_u64() == Some(selection.entry_order as u64))
            .ok_or("Selected provider option was not part of the reviewed preview")?;
        let option_was_reviewed = row["providerOptions"].as_array().is_some_and(|options| {
            options.iter().any(|option| {
                option["provider"].as_str() == Some(selection.provider.as_str())
                    && option["sourceId"].as_str() == Some(selection.source_id.as_str())
                    && option["action"].as_str() != Some("Reject")
            })
        });
        if !option_was_reviewed {
            return Err("Selected provider option was not part of the reviewed preview".into());
        }
        let track = &input.entries[selection.entry_order - 1].track;
        let lookup_key = (
            track.to_track().id,
            selection.provider.clone(),
            selection.source_id.clone(),
        );
        if !lookup_cache.contains_key(&lookup_key) {
            if lookup_cache.len() >= 32 {
                return Err(
                    "Provider selection validation is limited to 32 distinct recordings".into(),
                );
            }
            let (_cancel_tx, cancel) = tokio::sync::watch::channel(false);
            let candidates = tokio::time::timeout(
                std::time::Duration::from_secs(8),
                acquisition.find_fresh_preview_candidates_cancelled(
                    &track.to_track(),
                    std::slice::from_ref(&selection.provider),
                    settings,
                    cancel,
                ),
            )
            .await
            .map_err(|_| "Provider selection validation timed out")??;
            let matched = candidates.into_iter().find(|candidate| {
                portable_candidate_matches_selection(
                    candidate,
                    &selection.provider,
                    &selection.source_id,
                )
            });
            let valid = if let Some(candidate) = matched {
                let assessment = crate::recording_match_context::assess(
                    store,
                    &track.to_track(),
                    &candidate,
                    matching_level,
                    crate::recording_match::MatchStage::Search,
                );
                assessment.action != crate::recording_match::MatchAction::Reject
                    && assessment.relationship
                        != crate::recording_match::MatchRelationship::Unresolved
            } else {
                false
            };
            lookup_cache.insert(lookup_key.clone(), valid);
        }
        if !lookup_cache.get(&lookup_key).copied().unwrap_or(false) {
            return Err("Selected provider candidate no longer matches the reviewed track".into());
        }
        provider_sources.insert(
            selection.entry_order - 1,
            serde_json::json!({
                "provider": selection.provider,
                "sourceId": selection.source_id,
                "matchingLevel": matching_level,
                "sourceHash": expected_source_hash,
            }),
        );
    }
    apply_portable_playlist_import_core(
        store,
        text,
        preview_id,
        expected_source_hash,
        destination_name,
        destination_folder_path,
        &provider_sources,
    )
}

fn apply_portable_playlist_import_core(
    store: &Store,
    text: &str,
    preview_id: &str,
    expected_source_hash: &str,
    destination_name: Option<&str>,
    destination_folder_path: Option<&str>,
    provider_sources: &HashMap<usize, serde_json::Value>,
) -> Result<playlist_files::LocalPlaylistImport> {
    let _library_write = store.try_library_write()?;
    let binding = store
        .get_provider_cache("portable-playlist-import-preview.v1", preview_id)?
        .ok_or("Playlist preview expired; review the import again")?;
    if digest(text.as_bytes()) != expected_source_hash
        || binding["sourceHash"].as_str() != Some(expected_source_hash)
        || binding["destinationName"] != serde_json::json!(destination_name)
        || binding["destinationFolderPath"] != serde_json::json!(destination_folder_path)
    {
        return Err("Playlist changed after preview; review the import again".into());
    }
    let input = crate::portable_playlist::parse(text).map_err(|error| error.to_string())?;
    let mode: PortablePlaylistImportMode = serde_json::from_value(binding["mode"].clone())
        .map_err(|_| "Playlist preview has an invalid import mode")?;
    let matching_level: crate::recording_match::MatchLevel =
        serde_json::from_value(binding["matchingLevel"].clone())
            .map_err(|_| "Playlist preview has an invalid matching policy")?;
    let duplicate_policy: PortablePlaylistDuplicatePolicy =
        serde_json::from_value(binding["duplicatePolicy"].clone())
            .map_err(|_| "Playlist preview has an invalid duplicate policy")?;
    let target_collection_id = binding["targetCollectionId"].as_str().map(str::to_owned);
    let options = PortablePlaylistImportOptions {
        matching_level,
        mode,
        target_collection_id,
        duplicate_policy,
        destination_name: destination_name.map(str::to_owned),
        destination_folder_path: destination_folder_path.map(str::to_owned),
    };
    validate_portable_import_override(destination_name, 120)?;
    validate_portable_import_override(destination_folder_path, 2048)?;
    let reviewed_target = portable_import_target(store, &options)?;
    if binding["targetFingerprint"].as_str()
        != reviewed_target.as_ref().map(|target| target.2.as_str())
    {
        return Err("Destination playlist changed after preview; review the import again".into());
    }
    let (mut resolved_tracks, exact, ambiguous) = resolve_portable_import_tracks(store, &input)?;
    // Check any pre-existing placeholder rows before mutating clones or collection state.
    store.validate_portable_sources_for_import(&resolved_tracks, provider_sources)?;
    for (index, source) in provider_sources {
        let Some(track) = resolved_tracks.get_mut(*index) else {
            return Err("Provider selection entry is outside the imported playlist".into());
        };
        track.provenance["portablePlaybackSource"] = source.clone();
    }
    let (collection_id, tracks, metadata_input) = match mode {
        PortablePlaylistImportMode::Create => {
            let name = destination_name
                .map(str::trim)
                .unwrap_or(input.name.as_str());
            let collection = store.create_collection(name)?;
            store.replace_playlist_entries_with_portable_sources(
                &collection.id,
                &resolved_tracks,
                &provider_sources,
            )?;
            (collection.id, resolved_tracks, Some(input.clone()))
        }
        PortablePlaylistImportMode::Update => {
            let target_id = options
                .target_collection_id
                .as_deref()
                .ok_or("Choose a playlist to update")?;
            let collection_id = ensure_editable_collection(store, target_id)?;
            if let Some(name) = destination_name.map(str::trim) {
                let current = store
                    .list_collections()?
                    .into_iter()
                    .find(|item| item.id == collection_id)
                    .ok_or("Destination playlist was deleted")?;
                if current.name != name {
                    store.rename_collection(&collection_id, name)?;
                }
            }
            store.replace_playlist_entries_with_portable_sources(
                &collection_id,
                &resolved_tracks,
                &provider_sources,
            )?;
            (collection_id, resolved_tracks, Some(input.clone()))
        }
        PortablePlaylistImportMode::Merge => {
            let target_id = options
                .target_collection_id
                .as_deref()
                .ok_or("Choose a playlist to merge into")?;
            let collection_id = ensure_editable_collection(store, target_id)?;
            let existing = store.list_tracks("collection", Some(&collection_id))?;
            let destination_ids = existing
                .iter()
                .map(|track| track.id.clone())
                .collect::<HashSet<_>>();
            if duplicate_policy == PortablePlaylistDuplicatePolicy::Skip
                && resolved_tracks.iter().enumerate().any(|(index, track)| {
                    provider_sources.contains_key(&index) && destination_ids.contains(&track.id)
                })
            {
                return Err(
                    "The reviewed provider source would be skipped by the merge duplicate policy; choose Append or Update to apply it"
                        .into(),
                );
            }
            if let Some(name) = destination_name.map(str::trim) {
                let current = store
                    .list_collections()?
                    .into_iter()
                    .find(|item| item.id == collection_id)
                    .ok_or("Destination playlist was deleted")?;
                if current.name != name {
                    store.rename_collection(&collection_id, name)?;
                }
            }
            let mut appended = Vec::new();
            let mut incoming_indices = Vec::new();
            for (index, track) in resolved_tracks.into_iter().enumerate() {
                if duplicate_policy == PortablePlaylistDuplicatePolicy::Skip
                    && destination_ids.contains(&track.id)
                {
                    continue;
                }
                appended.push(track);
                incoming_indices.push(index);
            }
            let appended_sources = incoming_indices
                .iter()
                .enumerate()
                .filter_map(|(appended_index, incoming_index)| {
                    provider_sources
                        .get(incoming_index)
                        .map(|source| (appended_index, source.clone()))
                })
                .collect::<HashMap<_, _>>();
            store.append_playlist_entries_with_portable_sources(
                &collection_id,
                &appended,
                &appended_sources,
            )?;
            let mut selected_input = input.clone();
            selected_input.entries = incoming_indices
                .iter()
                .map(|index| input.entries[*index].clone())
                .collect();
            (collection_id, appended, Some(selected_input))
        }
    };
    if mode == PortablePlaylistImportMode::Create {
        let folder_names = destination_folder_path
            .map(split_folder_names)
            .unwrap_or_else(|| {
                input
                    .folder_ancestry
                    .iter()
                    .map(|item| item.name.clone())
                    .collect()
            });
        crate::playlist_hierarchy::set_folder_ancestry(store, &collection_id, &folder_names)?;
    } else if let Some(path) = destination_folder_path {
        crate::playlist_hierarchy::set_folder_ancestry(
            store,
            &collection_id,
            &split_folder_names(path),
        )?;
    }
    if mode == PortablePlaylistImportMode::Merge {
        if !tracks.is_empty() {
            if let Some(metadata) = metadata_input.as_ref() {
                merge_portable_playlist_metadata(store, &collection_id, metadata)?;
            }
        }
    } else if let Some(metadata) = metadata_input.as_ref() {
        crate::playlist_hierarchy::import_portable_metadata(store, &collection_id, metadata)?;
    }
    let unmatched = tracks.len().saturating_sub(exact);
    let warning = (unmatched > 0 || ambiguous > 0).then(|| {
        format!("{unmatched} entries remain unverified; {ambiguous} local matches were ambiguous")
    });
    Ok(playlist_files::LocalPlaylistImport {
        collection: store
            .list_collections()?
            .into_iter()
            .find(|collection| collection.id == collection_id)
            .ok_or("Imported playlist could not be loaded")?,
        imported_count: tracks.len(),
        unmatched_count: unmatched,
        warning,
    })
}

fn split_folder_names(path: &str) -> Vec<String> {
    path.split('/')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Merge imported annotations onto the appended occurrence tail while keeping
/// all existing section definitions and occurrence annotations intact.
fn merge_portable_playlist_metadata(
    store: &Store,
    collection_id: &str,
    input: &crate::portable_playlist::PlaylistInput,
) -> Result<()> {
    if input.entries.is_empty() {
        return Ok(());
    }
    let mut hierarchy = crate::playlist_hierarchy::load(store)?;
    let current_sections = hierarchy
        .playlists
        .iter()
        .find(|placement| placement.collection_id == collection_id)
        .map(|placement| {
            placement
                .sections
                .iter()
                .map(|section| crate::portable_playlist::NamedItem {
                    id: section.id.clone(),
                    name: section.name.clone(),
                    ..Default::default()
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let mut combined = current_sections.clone();
    for section in &input.sections {
        if !combined
            .iter()
            .any(|known| known.name.eq_ignore_ascii_case(&section.name))
        {
            combined.push(section.clone());
        }
    }
    crate::playlist_hierarchy::set_sections(store, collection_id, &combined)?;
    hierarchy = crate::playlist_hierarchy::load(store)?;
    let placement = hierarchy
        .playlists
        .iter_mut()
        .find(|placement| placement.collection_id == collection_id)
        .ok_or("Destination playlist placement not found")?;
    let section_map = input
        .sections
        .iter()
        .filter_map(|source| {
            placement
                .sections
                .iter()
                .find(|target| target.name.eq_ignore_ascii_case(&source.name))
                .map(|target| (source.id.as_str(), target.id.as_str()))
        })
        .collect::<HashMap<_, _>>();
    let ordered = store.list_playlist_occurrences(collection_id)?;
    if ordered.len() < input.entries.len() {
        return Err("Merged playlist occurrence count changed during metadata application".into());
    }
    let start = ordered.len() - input.entries.len();
    for (row, incoming) in ordered[start..].iter().zip(&input.entries) {
        let section_id = incoming
            .section_id
            .as_deref()
            .and_then(|source| section_map.get(source).copied())
            .map(str::to_owned);
        if let Some(existing) = placement
            .occurrences
            .iter_mut()
            .find(|occurrence| occurrence.id == row.occurrence_id)
        {
            // append_playlist_entries synchronizes an empty overlay row inside
            // its transaction. Replace only that new row's importable fields;
            // existing target occurrences and their annotations stay intact.
            existing.section_id = section_id;
            existing.note = incoming.note.clone();
            existing.cue_points = incoming.cue_points.clone();
            existing.playback_range = incoming.playback_range.clone();
        } else {
            placement
                .occurrences
                .push(crate::playlist_hierarchy::OccurrenceMetadata {
                    id: row.occurrence_id.clone(),
                    section_id,
                    note: incoming.note.clone(),
                    cue_points: incoming.cue_points.clone(),
                    playback_range: incoming.playback_range.clone(),
                });
        }
    }
    crate::playlist_hierarchy::save(store, &hierarchy)?;
    Ok(())
}

fn resolve_portable_import_tracks(
    store: &Store,
    input: &crate::portable_playlist::PlaylistInput,
) -> Result<(Vec<Track>, usize, usize)> {
    let assets = store.list_assets()?;
    let mut tracks = Vec::with_capacity(input.entries.len());
    let mut exact = 0;
    let mut ambiguous = 0;
    for entry in &input.entries {
        // A concert song is that song on that tape: no library copy of the name stands in.
        if let Some(track) = entry.track.concert_track() {
            tracks.push(match store.get_track(&track.id)? {
                Some(saved) => ReadSong::Known(saved),
                None => ReadSong::New(track),
            });
            continue;
        }
        let candidates = assets
            .iter()
            .filter(|asset| portable_identity_matches(&entry.track, &asset.track))
            .map(|asset| &asset.track)
            .fold(HashMap::<&str, &Track>::new(), |mut unique, track| {
                unique.entry(&track.id).or_insert(track);
                unique
            });
        if candidates.len() == 1 {
            let track = *candidates.values().next().expect("one exact match");
            exact += 1;
            tracks.push(ReadSong::Known(track.clone()));
        } else {
            if candidates.len() > 1 {
                ambiguous += 1;
            }
            tracks.push(ReadSong::New(entry.track.to_track()));
        }
    }
    Ok((name_read_songs(store, tracks)?, exact, ambiguous))
}

fn portable_identity_matches(
    portable: &crate::portable_playlist::PortableTrack,
    local: &Track,
) -> bool {
    let normalized = |value: &str| value.trim().to_lowercase();
    // The same recording code and length: names in another script are a translation then.
    let same_recording = portable
        .isrc
        .as_deref()
        .and_then(crate::recording_identity::normalize_isrc)
        .is_some_and(|code| {
            local
                .isrc
                .as_deref()
                .and_then(crate::recording_identity::normalize_isrc)
                == Some(code)
        })
        && portable
            .duration_seconds
            .zip(local.duration_seconds)
            .is_some_and(|(remote, saved)| (remote - saved).abs() <= 2.0);
    let translated = |remote: &str, saved: &str| {
        same_recording && burrata_core::text_fold::in_different_scripts(remote, saved)
    };
    let title_differs = normalized(&portable.title) != normalized(&local.title);
    if title_differs && !translated(&portable.title, &local.title)
        || normalized(portable.version.as_deref().unwrap_or_default())
            != normalized(local.version.as_deref().unwrap_or_default())
    {
        return false;
    }
    let artist =
        portable
            .artists
            .iter()
            .enumerate()
            .fold(String::new(), |mut value, (index, credit)| {
                value.push_str(&credit.name);
                if let Some(join) = credit.join_phrase.as_deref() {
                    value.push_str(join);
                } else if index + 1 < portable.artists.len() {
                    value.push_str(", ");
                }
                value
            });
    let primary = portable
        .artists
        .first()
        .map(|artist| normalized(&artist.name))
        .unwrap_or_default();
    let artist_differs =
        normalized(&artist) != normalized(&local.artist) && primary != normalized(&local.artist);
    if artist_differs && !translated(&artist, &local.artist) {
        return false;
    }
    if title_differs || artist_differs {
        // A recording code can be wrong, so nothing else may speak against it, and with no name
        // left in common something else must agree: a catalog's own id, or one of the performers.
        // Unrelated albums share a name such as "Greatest Hits".
        let local = crate::portable_playlist::PortableTrack::from_track(local);
        let own = recording_keys(portable);
        let saved = recording_keys(&local);
        let catalog = |keys: &[(&'static str, String)]| {
            keys.iter()
                .filter(|(kind, _)| *kind != "isrc")
                .cloned()
                .collect::<Vec<_>>()
        };
        let (own, saved) = (catalog(&own), catalog(&saved));
        let shared = own.iter().any(|key| saved.contains(key));
        let conflict = own.iter().any(|(kind, _)| {
            let of_kind = |key: &&(&'static str, String)| key.0 == *kind;
            saved.iter().any(|key| of_kind(&key))
                && !own.iter().filter(of_kind).any(|key| saved.contains(key))
        });
        let same_performer = portable.artists.iter().any(|credit| {
            let name = normalized(&credit.name);
            !name.is_empty()
                && local
                    .artists
                    .iter()
                    .any(|other| normalized(&other.name) == name)
        });
        if conflict || title_differs && artist_differs && !shared && !same_performer {
            return false;
        }
    }
    if let (Some(remote), Some(saved)) = (portable.isrc.as_deref(), local.isrc.as_deref()) {
        if crate::recording_identity::normalize_isrc(remote)
            != crate::recording_identity::normalize_isrc(saved)
        {
            return false;
        }
    }
    if let (Some(remote), Some(saved)) = (portable.duration_seconds, local.duration_seconds) {
        let tolerance = 5.0_f64.max(remote.max(saved) * 0.02);
        if (remote - saved).abs() > tolerance {
            return false;
        }
    }
    true
}

fn history_playlist_input(
    history: &crate::playback_history::PlaybackHistory,
    recent_days: Option<u32>,
) -> Result<crate::portable_playlist::PlaylistInput> {
    let mut entries = Vec::new();
    let mut offset = 0u32;
    loop {
        let page = history.list(500, offset)?;
        if page.is_empty() {
            break;
        }
        for row in &page {
            if !history_entry_in_scope(&row.played_at, recent_days, chrono::Utc::now()) {
                continue;
            }
            entries.push(crate::portable_playlist::PortableEntry {
                // Stable IDs keep older monthly mirrors unchanged when a new session is inserted.
                id: format!("h-{}", digest(row.session_id.as_bytes())),
                history: Some(crate::portable_playlist::HistoryOccurrence {
                    occurrence_id: Some(format!("h-{}", digest(row.session_id.as_bytes()))),
                    played_at: Some(row.played_at.clone()),
                    ..Default::default()
                }),
                resolved_resource: row
                    .track
                    .local_path
                    .as_deref()
                    .filter(|path| Path::new(path).is_file())
                    .map(str::to_owned)
                    .or_else(|| {
                        row.track
                            .provenance
                            .get("candidateUrl")
                            .and_then(serde_json::Value::as_str)
                            .filter(|url| {
                                url.starts_with("https://") && !url.chars().any(char::is_control)
                            })
                            .map(str::to_owned)
                    }),
                track: crate::portable_playlist::PortableTrack::from_track(&row.track),
                ..Default::default()
            });
        }
        offset = offset.saturating_add(page.len() as u32);
        if page.len() < 500 {
            break;
        }
    }
    let scope_description =
        recent_days.map(|days| format!("Configured recent-history scope: last {days} days."));
    Ok(crate::portable_playlist::PlaylistInput {
        id: "history".into(),
        name: recent_days.map_or_else(
            || "Listening History".into(),
            |days| format!("Listening History (Recent {days} days)"),
        ),
        description: scope_description,
        entries,
        ..Default::default()
    })
}

fn history_entry_in_scope(
    played_at: &str,
    recent_days: Option<u32>,
    now: chrono::DateTime<chrono::Utc>,
) -> bool {
    let Some(days) = recent_days else {
        return true;
    };
    chrono::DateTime::parse_from_rfc3339(played_at)
        .ok()
        .is_none_or(|played_at| {
            played_at.with_timezone(&chrono::Utc) >= now - chrono::Duration::days(days as i64)
        })
}

#[derive(Debug, Clone)]
struct HistoryMirrorDocument {
    key: String,
    relative_path: PathBuf,
    body: String,
}

fn history_mirror_documents(
    input: &crate::portable_playlist::PlaylistInput,
    recent_days: Option<u32>,
) -> Result<Vec<HistoryMirrorDocument>> {
    history_mirror_documents_with_options(
        input,
        recent_days,
        &crate::playlist_mirror_options::PlaylistMirrorOptions::default(),
    )
}

fn history_mirror_documents_with_options(
    input: &crate::portable_playlist::PlaylistInput,
    recent_days: Option<u32>,
    mirror_options: &crate::playlist_mirror_options::PlaylistMirrorOptions,
) -> Result<Vec<HistoryMirrorDocument>> {
    let options = crate::portable_playlist::PlaylistExportOptions {
        purpose: crate::portable_playlist::PlaylistPurpose::History,
        include_history_dates: true,
        include_media_links: Some(mirror_options.include_media_links.unwrap_or(false)),
        include_ytdlp_search: mirror_options.include_ytdlp_search.unwrap_or(false),
        ..Default::default()
    };
    match render_portable_m3u(input, &options) {
        Ok(body) => {
            let filename = recent_days.map_or_else(
                || "Listening History.m3u8".to_owned(),
                |days| format!("Listening History - Recent {days} days.m3u8"),
            );
            return Ok(vec![HistoryMirrorDocument {
                key: "history".into(),
                relative_path: PathBuf::from(filename),
                body,
            }]);
        }
        Err(error) if input.entries.len() > MAX_ENTRIES || error.contains("2 MB") => {}
        Err(error) => return Err(error),
    }

    let mut months: std::collections::BTreeMap<
        String,
        Vec<crate::portable_playlist::PortableEntry>,
    > = std::collections::BTreeMap::new();
    for entry in &input.entries {
        let month = entry
            .history
            .as_ref()
            .and_then(|history| history.played_at.as_deref())
            .and_then(|played_at| chrono::DateTime::parse_from_rfc3339(played_at).ok())
            .map(|played_at| played_at.format("%Y-%m").to_string())
            .unwrap_or_else(|| "Undated".into());
        months.entry(month).or_default().push(entry.clone());
    }
    let mut documents = Vec::with_capacity(months.len());
    for (month, entries) in months {
        let name = match recent_days {
            Some(days) => format!("Listening History (Recent {days} days) — {month}"),
            None => format!("Listening History — {month}"),
        };
        let partition = crate::portable_playlist::PlaylistInput {
            id: format!("history-{month}"),
            name,
            description: input.description.clone(),
            entries,
            ..Default::default()
        };
        let body = render_portable_m3u(&partition, &options).map_err(|_| {
            format!("History partition {month} exceeds portable playlist limits; choose a shorter recent-history scope")
        })?;
        let scope = recent_days.map_or_else(String::new, |days| format!("recent{days}:"));
        let partition_directory = recent_days.map_or_else(
            || PathBuf::from("Listening History"),
            |days| PathBuf::from(format!("Listening History - Recent {days} days")),
        );
        documents.push(HistoryMirrorDocument {
            key: format!("history:{scope}{month}"),
            relative_path: partition_directory.join(format!("{month}.m3u8")),
            body,
        });
    }
    Ok(documents)
}

fn render_portable_m3u(
    input: &crate::portable_playlist::PlaylistInput,
    options: &crate::portable_playlist::PlaylistExportOptions,
) -> Result<String> {
    let body = crate::portable_playlist::serialize(input, options)?;
    let marker = if matches!(
        options.purpose,
        crate::portable_playlist::PlaylistPurpose::LocalMirror
            | crate::portable_playlist::PlaylistPurpose::History
    ) {
        "#BURRATA-MIRROR\n"
    } else {
        ""
    };
    let name = input.name.replace(['\r', '\n'], " ");
    Ok(body.replacen(
        "#EXTM3U\n",
        &format!("#EXTM3U\n{marker}#PLAYLIST:{name}\n"),
        1,
    ))
}

fn relative_mirror_resource(music_root: &Path, asset: &Path) -> Result<String> {
    let root = fs::canonicalize(music_root).map_err(|_| "Music directory is unavailable")?;
    relative_path_resource(&root.join("Playlists"), asset)
}

fn relative_path_resource(mirror_directory: &Path, asset: &Path) -> Result<String> {
    let mirror_directory = fs::canonicalize(mirror_directory)
        .map_err(|_| "Playlist mirror directory is unavailable")?;
    let asset = fs::canonicalize(asset).map_err(|_| "Playlist asset is unavailable")?;
    if !asset.is_file() {
        return Err("Playlist asset is unavailable".into());
    }
    let from = mirror_directory.components().collect::<Vec<_>>();
    let to = asset.components().collect::<Vec<_>>();
    let common = from
        .iter()
        .zip(&to)
        .take_while(|(left, right)| left == right)
        .count();
    let mut relative = PathBuf::new();
    for _ in common..from.len() {
        relative.push("..");
    }
    for component in to.iter().skip(common) {
        relative.push(component.as_os_str());
    }
    Ok(relative.to_string_lossy().replace('\\', "/"))
}

/// Export available local files to a deterministic Mixxx-compatible M3U8 location.
/// Remote and unavailable entries are reported and never emitted as stream URLs.
pub fn validate_dj_xml_target_root(value: &str) -> Result<()> {
    burrata_core::dj_target_root::target_root(value).map(|_| ())
}

fn dj_xml_path(settings: &Settings) -> Option<PathBuf> {
    mirrors_dir(settings).map(|root| root.join(dj_playlist_xml::ITUNES_NAME))
}

fn dj_receipt_key(target: &Path) -> String {
    format!(
        "djXml.last.{}",
        digest(target.as_os_str().as_encoded_bytes())
    )
}

fn dj_name(index: u64) -> String {
    if index == 1 {
        dj_playlist_xml::ITUNES_NAME.to_owned()
    } else {
        format!("Burrata iTunes Library ({index}).xml")
    }
}

fn dj_export_exists(store: &Store, settings: &Settings) -> Result<bool> {
    let Some(target) = dj_xml_path(settings) else {
        return Ok(false);
    };
    let receipt = store
        .get_json_preference(&dj_receipt_key(&target))?
        .unwrap_or_default();
    Ok(target.is_file()
        || receipt["index"]
            .as_u64()
            .is_some_and(|index| target.with_file_name(dj_name(index)).is_file()))
}

fn dj_playlist_ids(
    policy: &crate::playlist_mirror_options::PlaylistMirrorPolicy,
) -> impl Iterator<Item = &str> {
    policy
        .playlists
        .iter()
        .filter(|(id, options)| id.as_str() != "history" && options.include_dj_xml)
        .map(|(id, _)| id.as_str())
}

pub fn automatic_mirrors_enabled(store: &Store, settings: &Settings) -> Result<bool> {
    if settings.playlist_mirroring_enabled {
        return Ok(true);
    }
    let policy = crate::playlist_mirror_options::get_playlist_mirror_policy(store)?;
    Ok(dj_playlist_ids(&policy).next().is_some() || dj_export_exists(store, settings)?)
}

fn sync_dj_xml_only(
    store: &Store,
    settings: &Settings,
    policy: &crate::playlist_mirror_options::PlaylistMirrorPolicy,
    prompt: Option<DjPrompt<'_>>,
) -> Result<PlaylistSyncStatus> {
    let mut status = PlaylistSyncStatus::default();
    if dj_playlist_ids(policy).next().is_none() && !dj_export_exists(store, settings)? {
        return Ok(status);
    }
    if read_runtime_state(store)?.writes_paused {
        status.warnings.push("DJ XML updates are paused after restore. Review and resume playlist sync on this device.".into());
    } else {
        update_dj_xml(store, settings, policy, &mut status.warnings, prompt);
    }
    Ok(status)
}

fn update_dj_xml(
    store: &Store,
    settings: &Settings,
    policy: &crate::playlist_mirror_options::PlaylistMirrorPolicy,
    warnings: &mut Vec<String>,
    prompt: Option<DjPrompt<'_>>,
) {
    match write_dj_xml(store, settings, policy, prompt, warnings) {
        Ok(skipped) if skipped > 0 => warnings.push(format!(
            "DJ XML skipped {skipped} playlist entries without an available local file"
        )),
        Ok(_) => {}
        Err(error) => warnings.push(format!("Could not update DJ XML: {error}")),
    }
}

// Leave the displaced path recoverable even if verification fails or the process exits.
#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios"
))]
fn exchange_dj_xml(staged: &Path, target: &Path) -> std::io::Result<PathBuf> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let from = CString::new(staged.as_os_str().as_bytes())?;
    let to = CString::new(target.as_os_str().as_bytes())?;
    #[cfg(all(test, any(target_os = "linux", target_os = "android")))]
    if DJ_EXCHANGE_UNAVAILABLE.with(|flag| flag.replace(false)) {
        return Err(std::io::Error::from_raw_os_error(libc::ENOSYS));
    }
    // SAFETY: both paths are live, NUL-terminated strings for the duration of the call.
    #[cfg(target_os = "linux")]
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    // Android 10 lacks the API 30 renameat2 wrapper. Use the kernel ABI directly.
    #[cfg(target_os = "android")]
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_EXCHANGE as libc::c_uint,
        )
    };
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let result = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_SWAP) };
    if result != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(staged.to_owned())
}

#[cfg(windows)]
fn exchange_dj_xml(staged: &Path, target: &Path) -> std::io::Result<PathBuf> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;
    // Windows can refuse to replace a destination still open for reading.
    // Race the exchange after the final digest handle has closed.
    #[cfg(test)]
    if let Some(save) = DJ_EXTERNAL_SAVE.with(|hook| hook.take()) {
        save(target).map_err(std::io::Error::other)?;
    }
    let backup = target.with_file_name(format!("Burrata recovery {}.xml", uuid::Uuid::new_v4()));
    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>()
    };
    let (to, from, saved) = (wide(target), wide(staged), wide(&backup));
    // SAFETY: the three UTF-16 buffers are NUL-terminated and live through the call.
    if unsafe {
        ReplaceFileW(
            to.as_ptr(),
            from.as_ptr(),
            saved.as_ptr(),
            0,
            std::ptr::null(),
            std::ptr::null(),
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error());
    }
    Ok(backup)
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    windows
)))]
fn exchange_dj_xml(_: &Path, _: &Path) -> std::io::Result<PathBuf> {
    Err(std::io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
thread_local! {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    static DJ_EXCHANGE_UNAVAILABLE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static DJ_EXTERNAL_SAVE: std::cell::Cell<Option<fn(&Path) -> std::io::Result<()>>> = const { std::cell::Cell::new(None) };
}

fn dj_file_digest(path: &Path) -> std::io::Result<String> {
    let mut file = fs::File::open(path)?;
    #[cfg(all(test, not(windows)))]
    if let Some(save) = DJ_EXTERNAL_SAVE.with(|hook| hook.take()) {
        save(path).map_err(std::io::Error::other)?;
    }
    let mut hash = Sha256::new();
    let mut buffer = [0; 16384];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            return Ok(format!("{:x}", hash.finalize()));
        }
        hash.update(&buffer[..n]);
    }
}

fn write_dj_xml(
    store: &Store,
    settings: &Settings,
    policy: &crate::playlist_mirror_options::PlaylistMirrorPolicy,
    prompt: Option<DjPrompt<'_>>,
    warnings: &mut Vec<String>,
) -> Result<usize> {
    let mut selected = dj_playlist_ids(policy).collect::<HashSet<_>>();
    let Some(root) = mirrors_dir(settings) else {
        return if selected.is_empty() {
            Ok(0)
        } else {
            Err("Choose a music directory first".into())
        };
    };
    let target = root.join(dj_playlist_xml::ITUNES_NAME);
    let clearing = selected.is_empty();
    let favorites = selected.remove("favorites");
    let mut playlists = Vec::new();
    if !selected.is_empty() {
        let mut collections = store.list_collections()?;
        // The XML file is shared by all selected playlists.
        if store
            .sync_pending_playlists()?
            .iter()
            .any(|id| selected.contains(id.as_str()))
        {
            return Ok(0);
        }
        collections.sort_unstable_by(|left, right| left.id.cmp(&right.id));
        for collection in collections {
            if selected.contains(collection.id.as_str()) {
                let tracks = current_collection_tracks(store, &collection.id)?;
                playlists.push((collection.id, collection.name, tracks));
            }
        }
    }
    if favorites {
        playlists.push((
            "favorites".into(),
            "Liked Songs".into(),
            store.list_tracks("favorites", None)?,
        ));
    }
    let key = dj_receipt_key(&target);
    let receipt = store.get_json_preference(&key)?.unwrap_or_default();
    let previous = receipt["index"].as_u64();
    let start = if clearing { previous.unwrap_or(1) } else { 1 };
    if (clearing && previous.is_none())
        || (playlists.is_empty() && !root.join(dj_name(start)).exists())
    {
        return Ok(0);
    }
    let destination = dj_playlist_xml::target_root(&settings.dj_xml_target_music_root)?;
    let document = dj_playlist_xml::render(
        playlists,
        Path::new(&settings.music_directory),
        destination.as_ref(),
    )?;
    fs::create_dir_all(&root)
        .map_err(|error| format!("Cannot create playlist mirror folder: {error}"))?;
    let bytes = document.body.as_bytes();
    let hash = digest(bytes);
    for index in start..=10000 {
        let name = dj_name(index);
        let path = root.join(&name);
        let last = receipt["hash"].as_str().filter(|_| previous == Some(index));
        let existing = match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() => Some(dj_file_digest(&path).map_err(|e| e.to_string())?),
            Ok(_) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.to_string()),
        };
        if let Some(current) = &existing {
            if last != Some(current.as_str()) {
                match prompt
                    .filter(|_| index == start)
                    .map_or(DjChoice::KeepBoth, |ask| ask(&name))
                {
                    DjChoice::Cancel => return Ok(0),
                    DjChoice::KeepBoth => continue,
                    DjChoice::Replace => {}
                }
            } else if current == &hash {
                if index > 1 {
                    warnings.push(format!("DJ XML saved as {name}."));
                }
                return Ok(document.skipped);
            }
        }
        let write = || -> std::io::Result<()> {
            let mut tmp = tempfile::Builder::new()
                .prefix("Burrata recovery ")
                .suffix(".xml")
                .tempfile_in(&root)?;
            tmp.write_all(bytes)?;
            tmp.as_file().sync_all()?;
            if let Some(current) = existing {
                if !fs::symlink_metadata(&path)?.is_file() || dj_file_digest(&path)? != current {
                    return Err(std::io::ErrorKind::AlreadyExists.into());
                }
                // Disarm tempfile cleanup before the exchange: its path can now hold someone else's file.
                let staged = tmp.into_temp_path().keep().map_err(|e| e.error)?;
                let displaced = match exchange_dj_xml(&staged, &path) {
                    Ok(file) => file,
                    Err(error) => {
                        let _ = fs::remove_file(staged);
                        #[cfg(any(target_os = "linux", target_os = "android"))]
                        if error.raw_os_error() == Some(libc::ENOSYS) {
                            return Err(std::io::ErrorKind::AlreadyExists.into());
                        }
                        if matches!(
                            error.kind(),
                            std::io::ErrorKind::Unsupported | std::io::ErrorKind::InvalidInput
                        ) {
                            return Err(std::io::ErrorKind::AlreadyExists.into());
                        }
                        return Err(error);
                    }
                };
                if !(fs::symlink_metadata(&displaced).is_ok_and(|meta| meta.is_file())
                    && dj_file_digest(&displaced).is_ok_and(|hash| hash == current)
                    && fs::remove_file(&displaced).is_ok())
                {
                    warnings.push(format!(
                        "Previous DJ XML kept as {}.",
                        displaced.file_name().unwrap_or_default().to_string_lossy()
                    ));
                }
            } else {
                tmp.persist_noclobber(&path).map_err(|e| e.error)?;
            }
            Ok(())
        };
        match write() {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
            Ok(()) => {}
        }
        store.set_json_preference(&key, &serde_json::json!({"index":index,"hash":hash}))?;
        if index > 1 {
            warnings.push(format!("DJ XML saved as {name}."));
        }
        return Ok(document.skipped);
    }
    Err("No free DJ XML filename.".into())
}

pub fn export_mixxx_playlist(
    store: &Store,
    settings: &Settings,
    collection_id: &str,
) -> Result<MixxxPlaylistExport> {
    let _library_write = store.try_library_write()?;
    let _guard = PLAYLIST_SYNC_LOCK
        .lock()
        .map_err(|_| "Playlist sync lock is unavailable")?;
    if settings.music_directory.trim().is_empty() {
        return Err("Choose a music directory first".into());
    }
    let collection = store
        .list_collections()?
        .into_iter()
        .find(|item| item.id == collection_id)
        .ok_or("Collection not found")?;
    let tracks = current_collection_tracks(store, collection_id)?;
    let root = Path::new(&settings.music_directory)
        .join("Playlists")
        .join("Mixxx");
    fs::create_dir_all(&root).map_err(|e| format!("Cannot create Mixxx export directory: {e}"))?;
    let title = collection.name.replace(['\r', '\n'], " ");
    let mut body = format!("#EXTM3U\n#BURRATA-MIRROR\n#PLAYLIST:{title}\n");
    let mut exported = 0;
    let mut missing = Vec::new();
    for track in &tracks {
        let local_path = track
            .local_path
            .as_deref()
            .and_then(|path| fs::canonicalize(path).ok())
            .filter(|path| path.is_file());
        let Some(local_path) = local_path else {
            missing.push(MixxxMissingTrack {
                id: track.id.clone(),
                artist: track.artist.clone(),
                title: track.title.clone(),
            });
            continue;
        };
        body.push_str(&format!(
            "#EXTINF:{},{} - {}{}\n{}\n",
            track
                .duration_seconds
                .map(|seconds| seconds.round() as i64)
                .unwrap_or(-1),
            track.artist,
            track.title,
            track
                .version
                .as_deref()
                .map(|version| format!(" ({version})"))
                .unwrap_or_default(),
            local_path.to_string_lossy()
        ));
        exported += 1;
    }
    let path = write_named_export(&root, &collection.id, &collection.name, body.as_bytes())?;
    Ok(MixxxPlaylistExport {
        path: path.to_string_lossy().into_owned(),
        exported,
        missing,
        total: tracks.len(),
    })
}

/// Write a user-facing export using a portable title while retaining distinct files
/// for collections whose names collide on case-insensitive filesystems.
fn write_named_export(root: &Path, owner_id: &str, title: &str, body: &[u8]) -> Result<PathBuf> {
    let _guard = PLAYLIST_EXPORT_LOCK
        .lock()
        .map_err(|_| "Playlist export lock is unavailable")?;
    fs::create_dir_all(root)
        .map_err(|e| format!("Cannot create playlist export directory: {e}"))?;
    let base = safe_playlist_filename(title);
    let index_path = root.join(".burrata-exports.json");
    let mut index: HashMap<String, NamedExportIndexEntry> = fs::read(&index_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    if let Some(entry) = index.get(owner_id) {
        let entry = entry.clone();
        let path = root.join(&entry.filename);
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        let safe_component = Path::new(&entry.filename).components().count() == 1
            && Path::new(&entry.filename).file_name().is_some();
        let valid_extension = path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("m3u8"));
        if safe_component
            && valid_extension
            && (stem == base
                || stem
                    .strip_prefix(&base)
                    .is_some_and(|tail| tail.starts_with(" (")))
        {
            match fs::symlink_metadata(&path) {
                Ok(metadata)
                    if metadata.file_type().is_file()
                        && digest(&fs::read(&path).unwrap_or_default()) == entry.sha256 =>
                {
                    atomic_write(&path, body)?;
                    index.insert(
                        owner_id.to_owned(),
                        NamedExportIndexEntry {
                            filename: entry.filename.clone(),
                            sha256: digest(body),
                        },
                    );
                    write_export_index(&index_path, &index)?;
                    return Ok(path);
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    atomic_write(&path, body)?;
                    index.insert(
                        owner_id.to_owned(),
                        NamedExportIndexEntry {
                            filename: entry.filename.clone(),
                            sha256: digest(body),
                        },
                    );
                    write_export_index(&index_path, &index)?;
                    return Ok(path);
                }
                _ => {}
            }
        }
    }
    let mut suffix = 1usize;
    loop {
        if suffix > 10_000 {
            return Err("Too many playlists share this title".into());
        }
        let filename = if suffix == 1 {
            base.clone()
        } else {
            format!("{base} ({suffix})")
        };
        let candidate = root.join(format!("{filename}.m3u8"));
        let folded = format!("{filename}.m3u8").to_lowercase();
        let existing = fs::read_dir(root)
            .map_err(|e| format!("Cannot inspect playlist export directory: {e}"))?
            .filter_map(std::result::Result::ok)
            .find(|entry| entry.file_name().to_string_lossy().to_lowercase() == folded);
        if existing.is_some() {
            suffix += 1;
            continue;
        }
        atomic_write(&candidate, body)?;
        index.insert(
            owner_id.to_owned(),
            NamedExportIndexEntry {
                filename: candidate
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
                sha256: digest(body),
            },
        );
        write_export_index(&index_path, &index)?;
        return Ok(candidate);
    }
}

fn write_export_index(path: &Path, index: &HashMap<String, NamedExportIndexEntry>) -> Result<()> {
    let bytes = serde_json::to_vec(index).map_err(|error| error.to_string())?;
    atomic_write(path, &bytes)
}

fn safe_playlist_filename(title: &str) -> String {
    let mut safe = String::new();
    let mut pending_space = false;
    for ch in title.trim().chars() {
        if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            pending_space = !safe.is_empty();
            continue;
        }
        if ch.is_whitespace() {
            pending_space = !safe.is_empty();
            continue;
        }
        if pending_space && !safe.ends_with(' ') {
            safe.push(' ');
        }
        pending_space = false;
        safe.push(ch);
        if safe.len() >= 120 {
            break;
        }
    }
    let safe = safe.trim().trim_matches('.').trim().to_owned();
    let safe = if safe.is_empty() {
        "Playlist".to_owned()
    } else {
        safe
    };
    let stem = safe.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit()
            && stem.as_bytes()[3] != b'0');
    if reserved {
        format!("_{safe}")
    } else {
        safe
    }
}

fn require_finished_playlist(store: &Store, collection_id: &str) -> Result<()> {
    if store.sync_pending_playlists()?.contains(collection_id) {
        return Err("This playlist is still syncing. Try again shortly.".into());
    }
    Ok(())
}

fn current_collection_tracks(store: &Store, collection_id: &str) -> Result<Vec<Track>> {
    require_finished_playlist(store, collection_id)?;
    let snapshots = store.browser_snapshots_for_collection(collection_id)?;
    current_collection_tracks_from_snapshots(store, collection_id, &snapshots)
}

fn current_collection_tracks_from_snapshots(
    store: &Store,
    collection_id: &str,
    snapshots: &[crate::models::Chart],
) -> Result<Vec<Track>> {
    if let Some(snapshot) = snapshots.first() {
        let ids = snapshot
            .tracks
            .iter()
            .map(|track| track.id.clone())
            .collect::<Vec<_>>();
        let saved_tracks = store.get_tracks(&ids)?;
        let tracks = merge_snapshot_track_state(snapshot.tracks.clone(), saved_tracks);
        Ok(burrata_core::browser_import::expand_playlist_occurrences(
            tracks,
        ))
    } else {
        store.list_tracks("collection", Some(collection_id))
    }
}

fn merge_snapshot_track_state(snapshot_tracks: Vec<Track>, saved_tracks: Vec<Track>) -> Vec<Track> {
    let saved_by_id = saved_tracks
        .into_iter()
        .map(|track| (track.id.clone(), track))
        .collect::<HashMap<_, _>>();
    snapshot_tracks
        .into_iter()
        .map(|mut current| {
            if let Some(saved) = saved_by_id.get(&current.id) {
                // Match the prior per-track overlay, including None overwrites, while retaining
                // snapshot metadata and occurrence information.
                current.local_path = saved.local_path.clone();
                current.local_availability = saved.local_availability.clone();
                current.asset_id = saved.asset_id.clone();
                if let Some(candidate) = saved.provenance.get("audioCandidate") {
                    current.provenance["audioCandidate"] = candidate.clone();
                }
                if let Some(url) = saved.provenance.get("candidateUrl") {
                    current.provenance["candidateUrl"] = url.clone();
                }
            }
            current
        })
        .collect()
}

pub fn list_source_snapshots(store: &Store, canonical_path: &str) -> Result<Vec<SourceSnapshot>> {
    let key = fs::canonicalize(canonical_path)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| canonical_path.to_owned());
    Ok(read_state(store)?
        .sources
        .get(&key)
        .map(|s| s.snapshots.clone())
        .unwrap_or_default())
}

/// Load the exact archived playlist contents selected by revision hash.
pub fn load_source_snapshot(
    store: &Store,
    canonical_path: &str,
    revision: &str,
) -> Result<SourceSnapshot> {
    list_source_snapshots(store, canonical_path)?
        .into_iter()
        .find(|snapshot| snapshot.revision == revision)
        .ok_or_else(|| "Playlist snapshot not found".into())
}

pub fn list_mirror_snapshots(store: &Store, collection_id: &str) -> Result<Vec<SourceSnapshot>> {
    Ok(read_state(store)?
        .mirror_snapshots
        .get(collection_id)
        .cloned()
        .unwrap_or_default())
}

pub fn load_mirror_snapshot(
    store: &Store,
    collection_id: &str,
    revision: &str,
) -> Result<SourceSnapshot> {
    list_mirror_snapshots(store, collection_id)?
        .into_iter()
        .find(|snapshot| snapshot.revision == revision)
        .ok_or_else(|| "Playlist mirror snapshot not found".into())
}

/// The personal copy that edits to `collection_id` already go through, when it
/// exists. Never creates one: `None` means the playlist is edited directly or
/// its copy has not been made yet.
pub fn existing_editable_collection(store: &Store, collection_id: &str) -> Result<Option<String>> {
    let state = read_state(store)?;
    let existing_copy = state
        .sources
        .iter()
        .find(|(_, source)| source.collection_id.as_deref() == Some(collection_id))
        .and_then(|(_, source)| source.personal_collection_id.clone())
        .or_else(|| state.protected_copies.get(collection_id).cloned());
    let Some(personal_id) = existing_copy else {
        return Ok(None);
    };
    Ok(store
        .list_collections()?
        .iter()
        .any(|collection| collection.id == personal_id)
        .then_some(personal_id))
}

/// Source imports are protected originals. Before a collection mutation, callers use this
/// helper to get a personal collection to edit. Repeated edits keep returning the same copy.
pub fn ensure_editable_collection(store: &Store, collection_id: &str) -> Result<String> {
    Ok(editable_collection(store, collection_id)?.0)
}

/// The translation exists only for the operation which creates the copy.
pub fn editable_collection_entries(
    store: &Store,
    collection_id: &str,
) -> Result<(String, HashMap<String, String>)> {
    let (id, _, ids) = editable_collection(store, collection_id)?;
    Ok((id, ids))
}

fn editable_collection(
    store: &Store,
    collection_id: &str,
) -> Result<(String, Option<String>, HashMap<String, String>)> {
    let guest_removal =
        burrata_store::storage::guest_search_scope().is_some_and(|g| g.removal_access.is_some());
    if let Some(existing) = existing_editable_collection(store, collection_id)? {
        if guest_removal {
            return Err("Choose the editable playlist.".into());
        }
        return Ok((existing, None, HashMap::new()));
    }
    let mut state = read_state(store)?;
    let binding_path = state
        .sources
        .iter()
        .find(|(_, source)| source.collection_id.as_deref() == Some(collection_id))
        .map(|(path, _)| path.clone());
    let is_browser = store.is_browser_source_collection(collection_id)?;
    if binding_path.is_none() && !is_browser {
        return Ok((collection_id.to_owned(), None, HashMap::new()));
    }
    if guest_removal {
        return Err("Choose the editable playlist.".into());
    }
    let existing_copy = binding_path
        .as_ref()
        .and_then(|path| {
            state
                .sources
                .get(path)
                .and_then(|source| source.personal_collection_id.clone())
        })
        .or_else(|| state.protected_copies.get(collection_id).cloned());
    if let Some(personal_id) = existing_copy {
        if store
            .list_collections()?
            .iter()
            .any(|collection| collection.id == personal_id)
        {
            return Ok((personal_id, None, HashMap::new()));
        }
    }
    let original = store
        .list_collections()?
        .into_iter()
        .find(|collection| collection.id == collection_id)
        .ok_or("Collection not found")?;
    let tracks = current_collection_tracks(store, collection_id)?;
    let copy = store.create_collection(&playlist_name(&original.name, " (Personal copy)"))?;
    store.copy_guest_playlist_entries(collection_id, &copy.id)?;
    let ids = store.populate_personal_copy(collection_id, &copy.id, &tracks)?;
    crate::playlist_hierarchy::copy_layout(store, collection_id, &copy.id)?;
    let revision = store.playlist_revision(&copy.id)?;
    state
        .personal_baselines
        .insert(copy.id.clone(), revision.clone());
    if let Some(path) = binding_path {
        if let Some(binding) = state.sources.get_mut(&path) {
            binding.personal_collection_id = Some(copy.id.clone());
        }
    } else {
        state
            .protected_copies
            .insert(collection_id.to_owned(), copy.id.clone());
    }
    persist_state(store, &state)?;
    Ok((copy.id, Some(revision), ids))
}

fn read_playlist(path: &Path) -> Result<String> {
    let metadata = fs::metadata(path).map_err(|e| format!("Cannot read playlist: {e}"))?;
    if !metadata.is_file() {
        return Err("Playlist path is not a file".into());
    }
    if metadata.len() > MAX_BYTES {
        return Err("Playlist exceeds 2 MB".into());
    }
    let bytes = fs::read(path).map_err(|e| format!("Cannot read playlist: {e}"))?;
    String::from_utf8(bytes).map_err(|_| "Playlist is not valid UTF-8".into())
}
fn count_entries(text: &str) -> usize {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .count()
}
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn read_state(store: &Store) -> Result<SyncState> {
    let Some(value) = store.playlist_sync_state()? else {
        return Ok(SyncState::default());
    };
    decode_sync_state(value)
}

/// Ordinary reconciliation only needs reference headers, never archived bodies.
fn read_runtime_state(store: &Store) -> Result<SyncState> {
    let Some(mut value) = store.get_json_preference("playlistSync.v1")? else {
        return Ok(SyncState::default());
    };
    if let Some(refs) = value
        .get_mut("mirrorSnapshotRefs")
        .and_then(serde_json::Value::as_object_mut)
    {
        for records in refs.values_mut() {
            for reference in records
                .as_array_mut()
                .ok_or("Invalid playlist snapshot references")?
            {
                if let Some(key) = reference.as_str() {
                    if !key.starts_with("playlistSnapshot.v1.") || key.len() != 84 {
                        return Err("Invalid playlist snapshot reference".into());
                    }
                    let revision = store.playlist_snapshot_revision(key)?;
                    *reference = serde_json::json!({"key":key,"revision":revision});
                }
            }
        }
    }
    decode_sync_state(value)
}

fn decode_sync_state(value: serde_json::Value) -> Result<SyncState> {
    // Older state has no restore gate. A backup projection, however, must carry
    // the explicit paused bit; fail closed if that invariant is malformed.
    let projection = value
        .get("backupProjection")
        .cloned()
        .map(normalize_section_mirror_projection);
    if let Some(projection) = projection.as_ref() {
        if !valid_backup_projection(projection) {
            return Err(
                "Restored playlist mirror projection is invalid; writes remain paused".into(),
            );
        }
    }
    let writes_paused = value
        .get("writesPaused")
        .and_then(serde_json::Value::as_bool);
    let mut state: SyncState = serde_json::from_value(value).map_err(|error| {
        if projection.is_some() {
            format!("Restored playlist mirror state is invalid ({error}); writes remain paused")
        } else {
            error.to_string()
        }
    })?;
    if let Some(projection) = projection {
        state.backup_projection = Some(projection);
        // The first read of an imported archive has writesPaused=true. Once an
        // explicit resume is persisted, preserve the inert projection without
        // re-arming the gate on every subsequent read.
        state.writes_paused = writes_paused.unwrap_or(true);
    }
    if writes_paused == Some(true) {
        state.writes_paused = true;
    }
    Ok(state)
}

fn restored_pause_message() -> String {
    "Playlist synchronization is paused after restore; review and explicitly resume it on this device".into()
}

fn persist_state(store: &Store, state: &SyncState) -> Result<()> {
    let mut value = serde_json::to_value(state).map_err(|e| e.to_string())?;
    if let Some(projection) = &state.backup_projection {
        value["backupProjection"] = projection.clone();
    }
    if state.writes_paused {
        value["writesPaused"] = serde_json::Value::Bool(true);
    }
    // Immutable snapshots are written once; mutable state contains only references.
    // Readers expand these references so backups retain the existing portable format.
    let mut refs = state.mirror_snapshot_refs.clone();
    for (owner, snapshots) in &state.mirror_snapshots {
        let references = refs.entry(owner.clone()).or_default();
        for snapshot in snapshots {
            if references
                .iter()
                .any(|reference| reference.revision == snapshot.revision)
            {
                continue;
            }
            let key = format!(
                "playlistSnapshot.v1.{}",
                digest(
                    format!(
                        "{}\0{}\0{}",
                        snapshot.revision, snapshot.captured_at, snapshot.contents
                    )
                    .as_bytes()
                )
            );
            if !store.json_preference_exists(&key)? {
                store.set_json_preference(
                    &key,
                    &burrata_store::storage::maintenance::encode_playlist_snapshot(
                        &serde_json::to_value(snapshot).map_err(|e| e.to_string())?,
                    )?,
                )?;
            }
            references.push(SnapshotReference {
                key,
                revision: snapshot.revision.clone(),
            });
        }
    }
    let retention = store.playlist_snapshot_retention();
    let over_retention = refs.values().any(|records| records.len() > retention);
    value["mirrorSnapshotRefs"] = serde_json::to_value(refs).map_err(|e| e.to_string())?;
    store.save_playlist_sync_state(&value)?;
    if over_retention {
        // Retention is housekeeping: a failure must not fail the sync.
        if let Err(error) = store.maintain_playlist_snapshots(
            retention,
            burrata_store::storage::maintenance::SnapshotRun::default(),
        ) {
            eprintln!("[playlist-sync] snapshot retention skipped: {error}");
        }
    }
    Ok(())
}

fn valid_backup_projection(value: &serde_json::Value) -> bool {
    let base_is_valid = value
        .get("schemaVersion")
        .and_then(serde_json::Value::as_u64)
        == Some(1)
        && value
            .get("writesPaused")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
        && ["sources", "mirrors", "protectedCopies"].iter().all(|key| {
            value
                .get(*key)
                .and_then(serde_json::Value::as_array)
                .is_some()
        });
    if !base_is_valid {
        return false;
    }
    let Some(section_mirrors) = value.get("sectionMirrors") else {
        // Older schema-version-one projections did not include section files.
        return true;
    };
    let Some(section_mirrors) = section_mirrors.as_array() else {
        return false;
    };
    let mut identities = HashSet::new();
    section_mirrors.iter().all(|entry| {
        let Some(collection_id) = entry
            .get("collectionId")
            .and_then(serde_json::Value::as_str)
        else {
            return false;
        };
        let Some(section_id) = entry.get("sectionId").and_then(serde_json::Value::as_str) else {
            return false;
        };
        let Some(hash) = entry.get("hash").and_then(serde_json::Value::as_str) else {
            return false;
        };
        if !valid_section_mirror_identity(collection_id, section_id)
            || !valid_sha256(hash)
            || !identities.insert((collection_id, section_id))
        {
            return false;
        }
        if entry.get("relinkHint").is_some_and(|hint| {
            hint.get("basename")
                .and_then(serde_json::Value::as_str)
                .is_none_or(|name| {
                    name.is_empty()
                        || name.len() > 4096
                        || name.contains(['/', '\\', ':'])
                        || !name.to_ascii_lowercase().ends_with(".m3u8")
                })
        }) {
            return false;
        }
        entry
            .get("snapshots")
            .and_then(serde_json::Value::as_array)
            .is_none_or(|snapshots| {
                snapshots.iter().all(|snapshot| {
                    let Some(revision) = snapshot
                        .get("sourceOriginalSha256")
                        .and_then(serde_json::Value::as_str)
                    else {
                        return false;
                    };
                    let Some(captured_at) = snapshot
                        .get("capturedAt")
                        .and_then(serde_json::Value::as_str)
                    else {
                        return false;
                    };
                    let Some(contents) =
                        snapshot.get("contents").and_then(serde_json::Value::as_str)
                    else {
                        return false;
                    };
                    valid_sha256(revision)
                        && captured_at.len() <= 64
                        && contents.len() as u64 <= MAX_BYTES
                        && snapshot
                            .get("contentsSha256")
                            .and_then(serde_json::Value::as_str)
                            .is_some_and(|hash| {
                                valid_sha256(hash) && digest(contents.as_bytes()) == hash
                            })
                        && crate::portable_playlist::parse(contents).is_ok()
                })
            })
    })
}

fn normalize_section_mirror_projection(mut projection: serde_json::Value) -> serde_json::Value {
    let Some(object) = projection.as_object_mut() else {
        return projection;
    };
    let mut mirrors = Vec::new();
    let mut section_entries = HashMap::<(String, String), Vec<serde_json::Value>>::new();
    for entry in object
        .get("mirrors")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(collection_key) = entry
            .get("collectionId")
            .and_then(serde_json::Value::as_str)
        else {
            continue;
        };
        if collection_key.starts_with("section:") {
            if let Some((collection_id, section_id)) = parse_section_mirror_key(collection_key) {
                if let Some(hash) = entry
                    .get("hash")
                    .and_then(serde_json::Value::as_str)
                    .filter(|hash| valid_sha256(hash))
                {
                    let mut section = serde_json::json!({
                        "collectionId": collection_id,
                        "sectionId": section_id,
                        "hash": hash.to_ascii_lowercase(),
                    });
                    if let Some(snapshots) =
                        entry.get("snapshots").and_then(serde_json::Value::as_array)
                    {
                        section["snapshots"] = serde_json::Value::Array(snapshots.clone());
                    }
                    if let Some(name) = entry
                        .get("relinkHint")
                        .and_then(|value| value.get("basename"))
                        .and_then(serde_json::Value::as_str)
                        .filter(|name| safe_section_relink_basename(name))
                    {
                        section["relinkHint"] = serde_json::json!({"basename":name});
                    }
                    section_entries
                        .entry((collection_id.to_owned(), section_id.to_owned()))
                        .or_default()
                        .push(section);
                }
            }
            continue;
        }
        mirrors.push(entry.clone());
    }
    if let Some(items) = object
        .get("sectionMirrors")
        .and_then(serde_json::Value::as_array)
    {
        for entry in items {
            let Some(collection_id) = entry
                .get("collectionId")
                .and_then(serde_json::Value::as_str)
            else {
                continue;
            };
            let Some(section_id) = entry.get("sectionId").and_then(serde_json::Value::as_str)
            else {
                continue;
            };
            let Some(hash) = entry
                .get("hash")
                .and_then(serde_json::Value::as_str)
                .filter(|hash| valid_sha256(hash))
            else {
                continue;
            };
            if !valid_section_mirror_identity(collection_id, section_id) {
                continue;
            }
            let mut section = serde_json::json!({
                "collectionId": collection_id,
                "sectionId": section_id,
                "hash": hash.to_ascii_lowercase(),
            });
            if let Some(snapshots) = entry.get("snapshots").and_then(serde_json::Value::as_array) {
                section["snapshots"] = serde_json::Value::Array(snapshots.clone());
            }
            if let Some(name) = entry
                .get("relinkHint")
                .and_then(|value| value.get("basename"))
                .and_then(serde_json::Value::as_str)
                .filter(|name| safe_section_relink_basename(name))
            {
                section["relinkHint"] = serde_json::json!({"basename":name});
            }
            section_entries
                .entry((collection_id.to_owned(), section_id.to_owned()))
                .or_default()
                .push(section);
        }
    }
    let mut section_mirrors = section_entries
        .into_values()
        .filter_map(|mut entries| (entries.len() == 1).then(|| entries.remove(0)))
        .collect::<Vec<_>>();
    section_mirrors.sort_by(|left, right| {
        left["collectionId"]
            .as_str()
            .cmp(&right["collectionId"].as_str())
            .then_with(|| left["sectionId"].as_str().cmp(&right["sectionId"].as_str()))
    });
    object.insert("mirrors".into(), serde_json::Value::Array(mirrors));
    object.insert(
        "sectionMirrors".into(),
        serde_json::Value::Array(section_mirrors),
    );
    projection
}

fn parse_section_mirror_key(key: &str) -> Option<(&str, &str)> {
    let rest = key.strip_prefix("section:")?;
    let (collection_id, section_id) = rest.split_once(':')?;
    if section_id.contains(':') || !valid_section_mirror_identity(collection_id, section_id) {
        return None;
    }
    Some((collection_id, section_id))
}

fn safe_section_relink_basename(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 4096
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', ':'])
        && name.to_ascii_lowercase().ends_with(".m3u8")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoredSyncResumePreview {
    pub review_token: String,
    pub current_mirror_directory: Option<String>,
    pub source_count: usize,
    pub mirror_count: usize,
    pub protected_copy_count: usize,
    #[serde(default)]
    pub section_mirror_relinks: Vec<SectionMirrorRelink>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SectionMirrorRelink {
    pub playlist_name: String,
    pub section_name: String,
    pub relative_path: String,
}

#[derive(Debug, Clone)]
struct VerifiedSectionMirrorRelink {
    collection_id: String,
    section_id: String,
    hash: String,
    path: PathBuf,
    relative_path: String,
    playlist_name: String,
    section_name: String,
    snapshots: Vec<SourceSnapshot>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SectionMirrorReviewIdentity<'a> {
    collection_id: &'a str,
    section_id: &'a str,
    hash: &'a str,
    relative_path: &'a str,
    playlist_name: &'a str,
    section_name: &'a str,
}

/// Build a review token for the exact inert projection and local destination
/// the user is about to activate. Restored absolute paths are never consulted.
pub fn preview_restored_playlist_sync(
    store: &Store,
    settings: &Settings,
) -> Result<RestoredSyncResumePreview> {
    let state = read_state(store)?;
    let projection = state
        .backup_projection
        .as_ref()
        .ok_or_else(|| "There is no restored playlist projection to review".to_string())?;
    if !state.writes_paused {
        return Err("Restored playlist synchronization is already active".into());
    }
    let (directory, root_identity, hierarchy, candidates) =
        restored_section_mirror_review(store, settings, &state, projection)?;
    let review_token = restored_sync_review_token(
        projection,
        directory.as_deref(),
        &root_identity,
        &hierarchy,
        &candidates,
    )?;
    Ok(RestoredSyncResumePreview {
        review_token,
        current_mirror_directory: directory,
        source_count: projection["sources"].as_array().map_or(0, Vec::len),
        mirror_count: projection["mirrors"]
            .as_array()
            .map_or(0, Vec::len)
            .saturating_add(projection["sectionMirrors"].as_array().map_or(0, Vec::len)),
        protected_copy_count: projection["protectedCopies"].as_array().map_or(0, Vec::len),
        section_mirror_relinks: candidates
            .iter()
            .map(|candidate| SectionMirrorRelink {
                playlist_name: candidate.playlist_name.clone(),
                section_name: candidate.section_name.clone(),
                relative_path: candidate.relative_path.clone(),
            })
            .collect(),
    })
}

/// Bind a restored history mirror only after the user has reviewed this
/// device's destination. The archive stores a path-free hash and basename;
/// requiring both the canonical filename and exact bytes keeps unrelated
/// destination files unbound and fail-closed.
fn bind_verified_restored_history_mirror(
    store: &Store,
    settings: &Settings,
    state: &mut SyncState,
) -> Result<()> {
    let Some(directory) = mirrors_dir(settings) else {
        return Ok(());
    };
    if get_history_mirror_options(store)?.recent_days.is_some() {
        // A scoped history mirror uses a different output filename and cannot
        // be matched safely from this basename-only projection.
        return Ok(());
    }
    let Some(mirrors) = state
        .backup_projection
        .as_ref()
        .and_then(|projection| projection.get("mirrors"))
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(());
    };
    let mut history = mirrors.iter().filter(|mirror| {
        mirror
            .get("collectionId")
            .and_then(serde_json::Value::as_str)
            == Some("history")
    });
    let Some(mirror) = history.next() else {
        return Ok(());
    };
    if history.next().is_some()
        || mirror
            .get("relinkHint")
            .and_then(|hint| hint.get("basename"))
            .and_then(serde_json::Value::as_str)
            != Some("Listening History.m3u8")
    {
        return Ok(());
    }
    let Some(expected_hash) = mirror
        .get("hash")
        .and_then(serde_json::Value::as_str)
        .filter(|hash| hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .map(str::to_ascii_lowercase)
    else {
        return Ok(());
    };
    let path = directory.join("Listening History.m3u8");
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => metadata,
        _ => return Ok(()),
    };
    if metadata.len() > MAX_HISTORY_MIRROR_BYTES {
        return Ok(());
    }
    let contents = match fs::read_to_string(&path) {
        Ok(contents) => contents,
        Err(_) => return Ok(()),
    };
    if digest(contents.as_bytes()) != expected_hash {
        return Ok(());
    }
    state.mirror_hashes.insert("history".into(), expected_hash);
    state
        .mirror_paths
        .insert("history".into(), path.to_string_lossy().into_owned());
    Ok(())
}

/// Resume only when the user's reviewed projection and destination still match.
pub fn resume_reviewed_restored_playlist_sync(
    store: &Store,
    settings: &Settings,
    expected_review_token: &str,
) -> Result<()> {
    if !automatic_mirrors_enabled(store, settings)? {
        return Err("Turn on M3U8 copies or select a playlist for DJ XML first".into());
    }
    let _library_write = store.try_library_write()?;
    let _guard = PLAYLIST_SYNC_LOCK
        .lock()
        .map_err(|_| "Playlist sync lock is unavailable")?;
    let mut state = read_state(store)?;
    let projection = state
        .backup_projection
        .as_ref()
        .ok_or_else(|| "There is no restored playlist projection to review".to_string())?;
    if !state.writes_paused {
        return Err("Restored playlist synchronization is already active".into());
    }
    let (directory, root_identity, hierarchy, candidates) =
        restored_section_mirror_review(store, settings, &state, projection)?;
    let current_review_token = restored_sync_review_token(
        projection,
        directory.as_deref(),
        &root_identity,
        &hierarchy,
        &candidates,
    )?;
    if current_review_token != expected_review_token {
        return Err(
            "Restored playlist state or music folder changed; review it again before resuming"
                .into(),
        );
    }
    for candidate in candidates {
        let key = section_mirror_key(&candidate.collection_id, &candidate.section_id);
        state.mirror_hashes.insert(key.clone(), candidate.hash);
        state
            .mirror_paths
            .insert(key, candidate.path.to_string_lossy().into_owned());
        if !candidate.snapshots.is_empty() {
            state.mirror_snapshots.insert(
                section_mirror_snapshot_key(&candidate.collection_id, &candidate.section_id),
                candidate.snapshots,
            );
        }
    }
    bind_verified_restored_history_mirror(store, settings, &mut state)?;
    state.writes_paused = false;
    persist_state(store, &state)
}

fn restored_section_mirror_review(
    store: &Store,
    settings: &Settings,
    state: &SyncState,
    projection: &serde_json::Value,
) -> Result<(
    Option<String>,
    serde_json::Value,
    serde_json::Value,
    Vec<VerifiedSectionMirrorRelink>,
)> {
    let root = mirrors_dir(settings);
    let directory = root
        .as_ref()
        .map(|path| path.to_string_lossy().into_owned());
    let root_identity = section_mirror_root_identity(root.as_deref());
    let hierarchy = crate::playlist_hierarchy::load(store)?;
    let hierarchy_value = serde_json::to_value(&hierarchy).map_err(|error| error.to_string())?;
    let Some(root) = root else {
        return Ok((directory, root_identity, hierarchy_value, Vec::new()));
    };
    if !root.is_absolute() {
        return Ok((directory, root_identity, hierarchy_value, Vec::new()));
    }
    let Some(items) = projection
        .get("sectionMirrors")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok((directory, root_identity, hierarchy_value, Vec::new()));
    };
    let mut identity_counts = HashMap::<(String, String), usize>::new();
    for item in items {
        if let (Some(collection_id), Some(section_id)) = (
            item.get("collectionId").and_then(serde_json::Value::as_str),
            item.get("sectionId").and_then(serde_json::Value::as_str),
        ) {
            *identity_counts
                .entry((collection_id.to_owned(), section_id.to_owned()))
                .or_default() += 1;
        }
    }
    let collections = store.list_collections()?;
    let mut candidates = Vec::new();
    for item in items {
        let Some(collection_id) = item.get("collectionId").and_then(serde_json::Value::as_str)
        else {
            continue;
        };
        let Some(section_id) = item.get("sectionId").and_then(serde_json::Value::as_str) else {
            continue;
        };
        if !valid_section_mirror_identity(collection_id, section_id)
            || identity_counts.get(&(collection_id.to_owned(), section_id.to_owned())) != Some(&1)
        {
            continue;
        }
        let Some(hash) = item
            .get("hash")
            .and_then(serde_json::Value::as_str)
            .filter(|hash| valid_sha256(hash))
            .map(str::to_ascii_lowercase)
        else {
            continue;
        };
        let Some(collection) = collections
            .iter()
            .find(|collection| collection.id == collection_id)
        else {
            continue;
        };
        let placement = hierarchy
            .playlists
            .iter()
            .find(|playlist| playlist.collection_id == collection_id);
        let Some(section) = placement.and_then(|playlist| {
            playlist
                .sections
                .iter()
                .find(|section| section.id == section_id)
        }) else {
            continue;
        };
        let tracks = store.list_tracks("collection", Some(collection_id))?;
        let relative_directory = mirror_relative_directory(store, state, collection_id, &tracks)?;
        let path = root
            .join(relative_directory)
            .join(collection_id)
            .join("Sections")
            .join(format!("{section_id}.m3u8"));
        let relative_path = match path.strip_prefix(&root) {
            // This value is a portable relative path shown during cross-device
            // relinking, so serialize separators independently of the host OS.
            Ok(relative) => relative
                .components()
                .map(|component| component.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/"),
            Err(_) => continue,
        };
        let basename = format!("{section_id}.m3u8");
        let hint = item
            .get("relinkHint")
            .and_then(|value| value.get("basename"))
            .and_then(serde_json::Value::as_str);
        if hint != Some(basename.as_str()) {
            continue;
        }
        let Some(contents) = read_regular_section_file_under_root(&root, &path) else {
            continue;
        };
        if digest(&contents) != hash
            || !is_matching_restored_section_mirror(&contents, &collection.name, &section.name)
        {
            continue;
        }
        candidates.push(VerifiedSectionMirrorRelink {
            collection_id: collection_id.to_owned(),
            section_id: section_id.to_owned(),
            hash,
            path,
            relative_path,
            playlist_name: collection.name.clone(),
            section_name: section.name.clone(),
            snapshots: projected_section_snapshots(item),
        });
    }
    candidates.sort_by(|left, right| {
        left.collection_id
            .cmp(&right.collection_id)
            .then_with(|| left.section_id.cmp(&right.section_id))
    });
    Ok((directory, root_identity, hierarchy_value, candidates))
}

fn section_mirror_root_identity(root: Option<&Path>) -> serde_json::Value {
    let Some(root) = root else {
        return serde_json::Value::Null;
    };
    let metadata = fs::symlink_metadata(root).ok();
    let canonical = fs::canonicalize(root)
        .ok()
        .map(|path| path.to_string_lossy().into_owned());
    #[cfg(unix)]
    let filesystem_identity = metadata.as_ref().map(|metadata| {
        use std::os::unix::fs::MetadataExt;
        serde_json::json!({
            "kind": "device-inode",
            "device": metadata.dev(),
            "inode": metadata.ino(),
        })
    });
    #[cfg(not(unix))]
    let filesystem_identity = metadata.as_ref().map(|metadata| {
        let time_identity = |time: std::io::Result<std::time::SystemTime>| {
            time.ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| format!("{}.{:09}", duration.as_secs(), duration.subsec_nanos()))
        };
        serde_json::json!({
            "kind": "bounded-metadata-signature",
            "created": time_identity(metadata.created()),
            "modified": time_identity(metadata.modified()),
            "length": metadata.len(),
        })
    });
    serde_json::json!({
        "configuredPath": root.to_string_lossy(),
        "canonicalPath": canonical,
        "isDirectory": metadata.as_ref().is_some_and(|metadata| metadata.is_dir()),
        "isSymlink": metadata.as_ref().is_some_and(|metadata| metadata.file_type().is_symlink()),
        "filesystemIdentity": filesystem_identity,
    })
}

fn read_regular_section_file_under_root(root: &Path, path: &Path) -> Option<Vec<u8>> {
    let root_metadata = fs::symlink_metadata(root).ok()?;
    if !root.is_absolute() || !root_metadata.is_dir() || root_metadata.file_type().is_symlink() {
        return None;
    }
    let canonical_root = fs::canonicalize(root).ok()?;
    let relative = path.strip_prefix(root).ok()?;
    let mut cursor = root.to_path_buf();
    let components = relative.components().collect::<Vec<_>>();
    if components.is_empty() {
        return None;
    }
    for (index, component) in components.iter().enumerate() {
        let std::path::Component::Normal(name) = component else {
            return None;
        };
        cursor.push(name);
        let metadata = fs::symlink_metadata(&cursor).ok()?;
        if metadata.file_type().is_symlink() {
            return None;
        }
        if index + 1 == components.len() {
            if !metadata.is_file() || metadata.len() > MAX_BYTES {
                return None;
            }
        } else if !metadata.is_dir() {
            return None;
        }
    }
    let canonical_path = fs::canonicalize(path).ok()?;
    if !canonical_path.starts_with(&canonical_root) {
        return None;
    }
    fs::read(path).ok()
}

fn is_matching_restored_section_mirror(
    contents: &[u8],
    playlist_name: &str,
    section_name: &str,
) -> bool {
    let Ok(contents) = std::str::from_utf8(contents) else {
        return false;
    };
    if !contents.lines().any(|line| line.trim() == "#EXTM3U")
        || !contents
            .lines()
            .any(|line| line.trim() == "#BURRATA-MIRROR")
    {
        return false;
    }
    let Ok(parsed) = crate::portable_playlist::parse(contents) else {
        return false;
    };
    let expected_name = format!("{playlist_name} — {section_name}")
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    parsed.sections.len() == 1
        && parsed.sections[0].name == section_name
        && parsed.name == expected_name
        && contents
            .lines()
            .any(|line| line.trim() == format!("#PLAYLIST:{}", parsed.name))
        && parsed
            .entries
            .iter()
            .all(|entry| entry.section_id.as_deref() == Some("s1"))
}

fn projected_section_snapshots(entry: &serde_json::Value) -> Vec<SourceSnapshot> {
    entry
        .get("snapshots")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|snapshot| {
            let source_original_hash = snapshot
                .get("sourceOriginalSha256")
                .and_then(serde_json::Value::as_str)?;
            let contents_hash = snapshot
                .get("contentsSha256")
                .and_then(serde_json::Value::as_str)?;
            let captured_at = snapshot
                .get("capturedAt")
                .and_then(serde_json::Value::as_str)?;
            let contents = snapshot
                .get("contents")
                .and_then(serde_json::Value::as_str)?;
            if !valid_sha256(source_original_hash)
                || !valid_sha256(contents_hash)
                || captured_at.len() > 64
                || contents.len() as u64 > MAX_BYTES
                || digest(contents.as_bytes()) != contents_hash
            {
                return None;
            }
            Some(SourceSnapshot {
                // The active snapshot baseline must describe these sanitized
                // bytes. Keep the archive's original hash only in the inert
                // backup projection as provenance.
                revision: contents_hash.to_ascii_lowercase(),
                captured_at: captured_at.to_owned(),
                contents: contents.to_owned(),
            })
        })
        .collect()
}

fn restored_sync_review_token(
    projection: &serde_json::Value,
    directory: Option<&str>,
    root_identity: &serde_json::Value,
    hierarchy: &serde_json::Value,
    candidates: &[VerifiedSectionMirrorRelink],
) -> Result<String> {
    let candidate_identities = candidates
        .iter()
        .map(|candidate| SectionMirrorReviewIdentity {
            collection_id: &candidate.collection_id,
            section_id: &candidate.section_id,
            hash: &candidate.hash,
            relative_path: &candidate.relative_path,
            playlist_name: &candidate.playlist_name,
            section_name: &candidate.section_name,
        })
        .collect::<Vec<_>>();
    let token_input = serde_json::json!({
        "projection": projection,
        "currentMirrorDirectory": directory,
        "mirrorRootIdentity": root_identity,
        "playlistHierarchy": hierarchy,
        "sectionMirrorRelinks": candidate_identities,
    });
    let token_bytes = serde_json::to_vec(&token_input).map_err(|error| error.to_string())?;
    Ok(digest(&token_bytes))
}

fn section_mirror_key(collection_id: &str, section_id: &str) -> String {
    format!("section:{collection_id}:{section_id}")
}

fn section_mirror_snapshot_key(collection_id: &str, section_id: &str) -> String {
    format!("section__{collection_id}__{section_id}")
}

fn valid_section_mirror_identity(collection_id: &str, section_id: &str) -> bool {
    [collection_id, section_id].into_iter().all(|id| {
        !id.is_empty()
            && id.len() <= 256
            && id != "."
            && id != ".."
            && !id.chars().any(char::is_control)
            && !id.contains([':', '/', '\\'])
            && !id.contains("://")
    })
}

fn valid_sha256(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Explicit user action to begin publishing local mirrors after a restore.
/// The imported backup projection remains inert and available for future relink
/// UI; this only lifts the global write gate for the current device.
pub fn resume_restored_playlist_sync(store: &Store) -> Result<()> {
    let settings = store.settings()?;
    require_playlist_mirroring_enabled(&settings)?;
    let _library_write = store.try_library_write()?;
    let _guard = PLAYLIST_SYNC_LOCK
        .lock()
        .map_err(|_| "Playlist sync lock is unavailable")?;
    let mut state = read_state(store)?;
    if state.backup_projection.is_none() {
        return Err("There is no restored playlist projection to resume".into());
    }
    state.writes_paused = false;
    persist_state(store, &state)
}
fn require_playlist_mirroring_enabled(settings: &Settings) -> Result<()> {
    if settings.playlist_mirroring_enabled {
        Ok(())
    } else {
        Err("Playlist mirroring is turned off in Settings".into())
    }
}

fn mirrors_dir(settings: &Settings) -> Option<PathBuf> {
    if settings.music_directory.trim().is_empty() {
        return None;
    }
    Some(Path::new(&settings.music_directory).join("Playlists"))
}

/// Detect the known legacy renderer without scanning or changing user files. Only a
/// path already bound in sync state (or the bound Favorites path) under this
/// device's managed mirror root is eligible. Reads are capped at the playlist
/// format's 2 MB limit and the current bytes must match the stored baseline hash.
pub fn legacy_mirror_has_search_fallback(
    store: &Store,
    collection_id: &str,
) -> std::result::Result<bool, String> {
    let settings = store.settings()?;
    let state = read_state(store)?;
    legacy_mirror_search_fallback_in_state(&settings, &state, collection_id)
}

fn legacy_mirror_search_fallback_in_state(
    settings: &Settings,
    state: &SyncState,
    collection_id: &str,
) -> std::result::Result<bool, String> {
    let Some(mirror_root) = mirrors_dir(&settings) else {
        return Ok(false);
    };
    let Ok(canonical_root) = fs::canonicalize(&mirror_root) else {
        return Ok(false);
    };
    let (key, path) = if let Some(path) = state.mirror_paths.get(collection_id) {
        (collection_id.to_owned(), PathBuf::from(path))
    } else if collection_id == "favorites" && state.mirror_hashes.contains_key("favorites") {
        ("favorites".to_owned(), mirror_root.join("Liked Songs.m3u8"))
    } else if collection_id == "history" {
        let Some((key, path)) = state
            .mirror_paths
            .iter()
            .find(|(key, _)| *key == "history" || key.starts_with("history:"))
        else {
            return Ok(false);
        };
        (key.clone(), PathBuf::from(path))
    } else {
        return Ok(false);
    };
    if !state.mirror_hashes.contains_key(&key) {
        return Ok(false);
    }
    let Ok(canonical_path) = fs::canonicalize(path) else {
        return Ok(false);
    };
    if !canonical_path.starts_with(&canonical_root) || !canonical_path.is_file() {
        return Ok(false);
    }
    let Some(baseline) = state.mirror_hashes.get(&key) else {
        return Ok(false);
    };
    let file = fs::File::open(canonical_path).map_err(|error| error.to_string())?;
    let mut contents = Vec::with_capacity(4096);
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut contents)
        .map_err(|error| error.to_string())?;
    if contents.len() as u64 > MAX_BYTES || digest(&contents) != *baseline {
        return Ok(false);
    }
    let contents = String::from_utf8_lossy(&contents);
    Ok(contents
        .lines()
        .any(|line| line.trim() == "#BURRATA-MIRROR")
        && !crate::portable_playlist::is_portable_playlist(&contents))
}

fn effective_render_options(
    settings: &Settings,
    state: &SyncState,
    collection_id: &str,
    options: &crate::playlist_mirror_options::PlaylistMirrorOptions,
) -> Result<crate::playlist_mirror_options::PlaylistMirrorOptions> {
    let default_media_links = collection_id != "history";
    let default_ytdlp_search = collection_id != "history"
        && legacy_mirror_search_fallback_in_state(settings, state, collection_id)?;
    Ok(crate::playlist_mirror_options::PlaylistMirrorOptions {
        included: options.included,
        include_dj_xml: options.include_dj_xml,
        include_media_links: Some(options.include_media_links.unwrap_or(default_media_links)),
        include_ytdlp_search: Some(options.include_ytdlp_search.unwrap_or(default_ytdlp_search)),
    })
}

/// The saved options for the file of a playlist, `favorites` or `history`.
fn saved_mirror_options(
    store: &Store,
    id: &str,
) -> Result<crate::playlist_mirror_options::PlaylistMirrorOptions> {
    Ok(
        crate::playlist_mirror_options::get_playlist_mirror_policy(store)?
            .playlists
            .remove(id)
            .unwrap_or_default(),
    )
}

/// What a restored file is written with: the same as in a normal sync, which leaves excluded playlists alone. Ask
/// before the binding of the old file is dropped, because that file can decide too.
fn restore_render_options(
    store: &Store,
    settings: &Settings,
    state: &SyncState,
    id: &str,
) -> Result<crate::playlist_mirror_options::PlaylistMirrorOptions> {
    let options = saved_mirror_options(store, id)?;
    let copy_included = match mapped_personal_collection_id(state, id) {
        Some(copy) => saved_mirror_options(store, copy)?.included,
        None => true,
    };
    if !options.included || !copy_included {
        return Err("Playlist files are turned off for this playlist".into());
    }
    effective_render_options(settings, state, id, &options)
}

fn mirror_stamp(store: &Store, state: &SyncState, id: &str, settings: &Settings) -> Result<String> {
    let (global, external, revision) = store.playlist_mirror_revision(id)?;
    let mut hash = Sha256::new();
    hash.update(format!(
        "{global}:{external}:{revision}:{}:{id}",
        settings.music_directory
    ));
    let mut paths = state
        .mirror_paths
        .iter()
        .filter(|(key, _)| {
            key.as_str() == id
                || id == "history" && key.starts_with("history:")
                || parse_section_mirror_key(key).is_some_and(|(owner, _)| owner == id)
        })
        .collect::<Vec<_>>();
    paths.sort_by_key(|(key, _)| *key);
    for (key, path) in paths {
        hash.update(key.as_bytes());
        crate::playlist_incremental::stamp_path(&mut hash, Path::new(path));
    }
    for path in store.playlist_asset_paths(id)? {
        crate::playlist_incremental::stamp_path(&mut hash, Path::new(&path));
    }
    Ok(format!("{:x}", hash.finalize()))
}
fn mirror_is_clean(store: &Store, id: &str, stamp: &str) -> Result<bool> {
    let mut cache = store
        .playlist_incremental
        .lock()
        .map_err(|e| e.to_string())?;
    let clean = cache.mirrors.get(id).is_some_and(|old| old == stamp);
    if !clean {
        cache.mirror_work += 1;
    }
    Ok(clean)
}
fn remember_mirror(store: &Store, id: &str, stamp: String) -> Result<()> {
    let mut cache = store
        .playlist_incremental
        .lock()
        .map_err(|e| e.to_string())?;
    if cache.mirrors.len() >= 10_000 {
        cache.mirrors.clear();
    }
    cache.mirrors.insert(id.to_owned(), stamp);
    Ok(())
}

fn mirror_browser_snapshots(
    store: &Store,
    collection_id: &str,
    root: &Path,
) -> Result<Vec<crate::models::Chart>> {
    let headers = store.browser_snapshot_headers(collection_id)?;
    let mut snapshots = Vec::new();
    for (index, (id, fetched_at)) in headers.into_iter().enumerate() {
        let stamp = fetched_at
            .chars()
            .filter(|c| c.is_ascii_digit())
            .take(14)
            .collect::<String>();
        let filename = format!("{stamp}-{id}.m3u8");
        let archived = ["Personal", "Spotify", "Beatport", "Traxsource", "Local"]
            .iter()
            .any(|group| {
                root.join("Archives")
                    .join(group)
                    .join(collection_id)
                    .join(&filename)
                    .is_file()
            });
        if index == 0 || !archived {
            let snapshot = store.raw_chart_snapshot(&id)?;
            if !archived {
                archive_chart_snapshot(
                    root,
                    &collection_group(&snapshot.tracks),
                    collection_id,
                    &snapshot,
                )?;
            }
            if index == 0 {
                snapshots.push(snapshot);
            }
        }
    }
    Ok(snapshots)
}

/// Whether the playlist file would be larger than the format allows. One such playlist must not keep the
/// files of all others from being written. A file in the older format has no limit.
fn mirror_too_large(
    store: &Store,
    id: &str,
    name: &str,
    tracks: &[Track],
    file: &Path,
    options: &crate::playlist_mirror_options::PlaylistMirrorOptions,
) -> Result<bool> {
    // Entries stay well below 2 KB, so shorter playlists need no trial run.
    if tracks.len() < 1_000
        || fs::read_to_string(file)
            .is_ok_and(|text| !crate::portable_playlist::is_portable_playlist(&text))
    {
        return Ok(false);
    }
    let directory = file.parent().unwrap_or(file);
    match render_managed_playlist_m3u_with_options(store, id, name, tracks, directory, options) {
        Ok(_) => Ok(false),
        Err(error) if error == crate::portable_playlist::TOO_LARGE => Ok(true),
        Err(error) => Err(error),
    }
}

/// What is at the place of a playlist file. A file that cannot be read or decoded is still someone's file, so
/// it must never pass for a missing one.
enum FileAtPath {
    Missing,
    Text(String),
    Unreadable(String),
}

fn file_at(path: &Path) -> FileAtPath {
    match fs::read(path) {
        Ok(bytes) => String::from_utf8(bytes).map_or_else(
            |_| FileAtPath::Unreadable("it is not UTF-8 text".into()),
            FileAtPath::Text,
        ),
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound
                && fs::symlink_metadata(path).is_err() =>
        {
            FileAtPath::Missing
        }
        Err(error) => FileAtPath::Unreadable(error.to_string()),
    }
}

/// Why the file at `path` may be neither replaced nor removed. `None` when nothing is there, when it already
/// holds `body`, or when its digest is one of `known`: written by Burrata, or an edit it has just taken over.
fn foreign_file(path: &Path, known: &[String], body: &str) -> Option<String> {
    match file_at(path) {
        FileAtPath::Missing => None,
        FileAtPath::Text(text) => (text != body && !known.contains(&digest(text.as_bytes())))
            .then(|| "Burrata did not write this file, or it was changed since".to_owned()),
        FileAtPath::Unreadable(error) => Some(format!("this file could not be read ({error})")),
    }
}

/// Leave a mirror alone for this pass and say why.
fn keep_file(
    state: &mut SyncState,
    warnings: &mut Vec<String>,
    key: &str,
    path: &Path,
    reason: &str,
) {
    state.paused_mirrors.insert(key.to_owned());
    state.preserve_mirrors.insert(key.to_owned());
    // Moving away a file Burrata wrote looks like deleting it, which waits for an explicit restore.
    let next = if state
        .mirror_paths
        .get(key)
        .is_some_and(|bound| Path::new(bound) == path)
    {
        "then choose Restore M3U"
    } else {
        "then sync again"
    };
    warnings.push(format!(
        "{}: {reason}; the file and playlist were kept for review. To have it written again, move or rename the file, {next}",
        path.display()
    ));
}

fn mirror_too_large_warning(name: &str) -> String {
    format!("{name}: this playlist is too large for a playlist file (2 MB); no file was written")
}

fn write_mirrors(
    store: &Store,
    settings: &Settings,
    state: &mut SyncState,
    warnings: &mut Vec<String>,
    history: Option<&crate::playback_history::PlaybackHistory>,
) -> Result<Option<String>> {
    if !settings.playlist_mirroring_enabled {
        return Ok(None);
    }
    let Some(dir) = mirrors_dir(settings) else {
        return Ok(None);
    };
    let mirror_policy = crate::playlist_mirror_options::get_playlist_mirror_policy(store)?;
    let collections = store.list_collections()?;
    let pending = store.sync_pending_playlists()?;
    let has_included_collection = collections.iter().any(|collection| {
        mirror_policy
            .playlists
            .get(&collection.id)
            .is_none_or(|options| options.included)
    });
    let history_included = mirror_policy
        .playlists
        .get("history")
        .is_none_or(|options| options.included);
    let favorites_included = mirror_policy
        .playlists
        .get("favorites")
        .is_none_or(|options| options.included);
    let history_options = mirror_policy
        .playlists
        .get("history")
        .cloned()
        .unwrap_or_default();
    let history_render_options =
        effective_render_options(settings, state, "history", &history_options)?;
    if !has_included_collection && !favorites_included && !(history_included && history.is_some()) {
        return Ok(None);
    }
    fs::create_dir_all(&dir)
        .map_err(|e| format!("Cannot create playlist mirror directory: {e}"))?;
    fs::create_dir_all(&dir).map_err(|e| format!("Cannot create collection mirrors: {e}"))?;
    let mirror_started = std::time::Instant::now();
    if std::env::var_os("BURRATA_PERF_TRACE").is_some() {
        eprintln!(
            "[perf] playlist_sync.mirror_collections count={}",
            collections.len()
        );
    }
    let mut collection_names = collections
        .iter()
        .map(|collection| (collection.id.clone(), collection.name.clone()))
        .collect::<HashMap<_, _>>();
    let mut publication_index = Publications::new(&dir, store.playlist_snapshot_retention());
    for collection in collections {
        std::thread::yield_now();
        // Skip recovery and file edits too. Neither side has a baseline yet.
        if pending.contains(&collection.id)
            || mapped_personal_collection_id(state, &collection.id)
                .is_some_and(|id| pending.contains(id))
        {
            continue;
        }
        let mirror_options = mirror_policy
            .playlists
            .get(&collection.id)
            .cloned()
            .unwrap_or_default();
        if !mirror_options.included {
            continue;
        }
        if mapped_personal_collection_id(state, &collection.id).is_some_and(|personal_id| {
            mirror_policy
                .playlists
                .get(personal_id)
                .is_some_and(|personal_options| !personal_options.included)
        }) {
            // The origin's mirror is the route used to refresh this personal copy.
            // Honor the destination's exclusion before reading or applying the origin file.
            continue;
        }
        let prior_path = state.mirror_paths.get(&collection.id).map(PathBuf::from);
        let Ok(publications) = publication_index.as_mut() else {
            keep_file(
                state,
                warnings,
                &collection.id,
                prior_path.as_deref().unwrap_or(&dir),
                CHANGED_WHILE_WRITING,
            );
            continue;
        };
        if let Some(path) = prior_path.as_deref() {
            if publications.recover(state, &collection.id, path).is_err() {
                keep_file(state, warnings, &collection.id, path, CHANGED_WHILE_WRITING);
                continue;
            }
        }
        let stamp = mirror_stamp(store, state, &collection.id, settings)?;
        if mirror_is_clean(store, &collection.id, &stamp)? {
            continue;
        }
        let mirror_render_options =
            effective_render_options(settings, state, &collection.id, &mirror_options)?;
        // Before the songs are read: an edit of the file may only replace what was read.
        let read = store.playlist_revision(&collection.id)?;
        let browser_snapshots = mirror_browser_snapshots(store, &collection.id, &dir)?;
        let tracks =
            current_collection_tracks_from_snapshots(store, &collection.id, &browser_snapshots)?;
        let original_group = mirror_group(state, &collection.id, &tracks);
        let relative_dir = mirror_relative_directory(store, state, &collection.id, &tracks)?;
        let group_dir = dir.join(&relative_dir);
        fs::create_dir_all(&group_dir)
            .map_err(|e| format!("Cannot create playlist mirrors: {e}"))?;
        let expected_path = group_dir.join(format!("{}.m3u8", collection.id));
        let original_path = prior_path.as_deref().unwrap_or(&expected_path);
        if prior_path.is_none()
            && publications
                .recover(state, &collection.id, original_path)
                .is_err()
        {
            keep_file(
                state,
                warnings,
                &collection.id,
                original_path,
                CHANGED_WHILE_WRITING,
            );
            continue;
        }
        if prior_path.as_deref().is_some_and(|prior| !prior.exists()) {
            state.paused_mirrors.insert(collection.id.clone());
            state.preserve_mirrors.insert(collection.id.clone());
            warnings.push(format!(
                "{}: mirror was deleted; synchronization is paused until explicitly resumed",
                original_path.display()
            ));
            continue;
        }
        if mirror_too_large(
            store,
            &collection.id,
            &collection.name,
            &tracks,
            original_path,
            &mirror_render_options,
        )? {
            warnings.push(mirror_too_large_warning(&collection.name));
            // Tried again once the playlist changes, not on every pass.
            remember_mirror(store, &collection.id, stamp)?;
            continue;
        }
        let edit = apply_mirror_edit_with_options(
            publications,
            store,
            state,
            &collection.id,
            original_path,
            &dir,
            &tracks,
            &read,
            warnings,
            &mirror_render_options,
        )?;
        if edit.playlist_changed_meanwhile {
            // The next pass sees both changes and keeps both.
            continue;
        }
        if state.preserve_mirrors.contains(&collection.id) {
            if has_bound_section_mirror(state, &collection.id) {
                write_section_mirrors(
                    store,
                    state,
                    &collection.id,
                    &collection.name,
                    &tracks,
                    &group_dir,
                    &dir,
                    warnings,
                    &mirror_render_options,
                    None,
                )?;
            }
            continue;
        }
        let target_id = edit
            .personal_collection_id
            .clone()
            .unwrap_or_else(|| collection.id.clone());
        let target_mirror_options = if target_id == collection.id {
            mirror_options.clone()
        } else {
            mirror_policy
                .playlists
                .get(&target_id)
                .cloned()
                .unwrap_or_default()
        };
        if !target_mirror_options.included {
            // This is a second guard for targets resolved during edit application;
            // known mappings are filtered before apply_mirror_edit above.
            continue;
        }
        let target_render_options =
            effective_render_options(settings, state, &target_id, &target_mirror_options)?;
        // Before the songs are read, like `read`.
        let target_revision = if target_id == collection.id && !edit.original_collection_changed {
            read
        } else {
            store.playlist_revision(&target_id)?
        };
        let target_tracks = if target_id == collection.id {
            if edit.original_collection_changed {
                current_collection_tracks(store, &collection.id)?
            } else {
                tracks
            }
        } else {
            store.list_tracks("collection", Some(&target_id))?
        };
        let cached_name = collection_names
            .get(&target_id)
            .filter(|_| !edit.original_collection_changed && edit.personal_collection_id.is_none());
        let target_name = if let Some(name) = cached_name {
            name.clone()
        } else {
            // An edit may have created a new personal collection during this pass.
            store
                .list_collections()?
                .into_iter()
                .find(|item| item.id == target_id)
                .map(|item| item.name)
                .unwrap_or_else(|| collection.name.clone())
        };
        collection_names.insert(target_id.clone(), target_name.clone());
        let target_group = mirror_group(state, &target_id, &target_tracks);
        let target_relative_dir =
            mirror_relative_directory(store, state, &target_id, &target_tracks)?;
        let target_dir = dir.join(&target_relative_dir);
        fs::create_dir_all(&target_dir)
            .map_err(|e| format!("Cannot create playlist mirrors: {e}"))?;
        let target_path = target_dir.join(format!("{}.m3u8", target_id));
        if target_id != collection.id
            && state
                .mirror_paths
                .get(&target_id)
                .is_some_and(|path| Path::new(path) != target_path)
        {
            // The personal copy's own file has yet to follow it to its new place.
            continue;
        }
        let previous_target = fs::read_to_string(&target_path).ok();
        let previous_source_is_portable = fs::read_to_string(original_path)
            .ok()
            .as_deref()
            .is_some_and(crate::portable_playlist::is_portable_playlist);
        // Keep legacy mirrors lazy. New mirrors use the portable format, and once
        // a mirror is v1 it stays v1 through normal syncs.
        let target_body = if previous_target
            .as_deref()
            .is_some_and(crate::portable_playlist::is_portable_playlist)
            || previous_source_is_portable
            || target_mirror_options.include_media_links.is_some()
            || target_mirror_options.include_ytdlp_search.is_some()
            || (previous_target.is_none() && !state.mirror_hashes.contains_key(&target_id))
        {
            render_managed_playlist_m3u_with_options(
                store,
                &target_id,
                &target_name,
                &target_tracks,
                &target_dir,
                &target_render_options,
            )?
        } else {
            render_named_m3u(&target_name, &target_tracks, &settings.music_directory)
        };
        let mut known = state
            .mirror_hashes
            .get(&target_id)
            .cloned()
            .into_iter()
            .collect::<Vec<_>>();
        if target_id == collection.id {
            known.extend(edit.accepted.clone());
        }
        // Writing the file, or accepting what it holds, is an exchange with it. A file left as it was is none: what
        // changed only in Burrata since then stays protected.
        let rewritten = previous_target.as_deref() != Some(&target_body);
        let exchanged = rewritten || (target_id == collection.id && edit.accepted.is_some());
        // Before the last look at the file, so that as little as possible lies between it and the write.
        if rewritten
            && state
                .mirror_revisions
                .get(&target_id)
                .is_some_and(|stored| *stored != target_revision)
        {
            state.mirror_revisions.remove(&target_id);
            persist_state(store, state)?;
        }
        let kept = [target_path.as_path(), original_path]
            .into_iter()
            .take(if target_id == collection.id { 2 } else { 1 })
            .find_map(|path| {
                foreign_file(path, &known, &target_body).map(|reason| (path.to_owned(), reason))
            });
        if let Some((path, reason)) = kept {
            keep_file(state, warnings, &target_id, &path, &reason);
            continue;
        }
        if let Some(previous) = previous_target.as_deref() {
            if previous != target_body {
                archive_mirror(state, &dir, &target_group, &target_id, previous)?;
            }
        }
        if rewritten
            && publications
                .publish(
                    &target_id,
                    &target_path,
                    Some(target_body.as_bytes()),
                    &known,
                )
                .is_err()
        {
            keep_file(
                state,
                warnings,
                &target_id,
                &target_path,
                CHANGED_WHILE_WRITING,
            );
            continue;
        }
        if exchanged || !state.mirror_revisions.contains_key(&target_id) {
            state
                .mirror_revisions
                .insert(target_id.clone(), target_revision);
        }
        if target_id == collection.id && original_path != target_path && original_path.exists() {
            archive_mirror(
                state,
                &dir,
                &original_group,
                &collection.id,
                &fs::read_to_string(original_path).unwrap_or_default(),
            )?;
            if publications
                .publish(&target_id, original_path, None, &known)
                .is_err()
            {
                keep_file(
                    state,
                    warnings,
                    &target_id,
                    original_path,
                    CHANGED_WHILE_WRITING,
                );
                continue;
            }
        }
        state
            .mirror_hashes
            .insert(target_id.clone(), digest(target_body.as_bytes()));
        state.mirror_paths.insert(
            target_id.clone(),
            target_path.to_string_lossy().into_owned(),
        );
        write_section_mirrors(
            store,
            state,
            &target_id,
            &target_name,
            &target_tracks,
            &target_dir,
            &dir,
            warnings,
            &target_render_options,
            None,
        )?;
        let after = mirror_stamp(store, state, &collection.id, settings)?;
        // A changed output path causes one verification pass; concurrent edits stay dirty.
        if stamp == after {
            remember_mirror(store, &collection.id, stamp)?;
        }
    }
    let favorites_stamp = mirror_stamp(store, state, "favorites", settings)?;
    let favorites_due =
        favorites_included && !mirror_is_clean(store, "favorites", &favorites_stamp)?;
    let favorite_options = mirror_policy
        .playlists
        .get("favorites")
        .cloned()
        .unwrap_or_default();
    let favorite_render_options =
        effective_render_options(settings, state, "favorites", &favorite_options)?;
    let favorite_tracks = if favorites_due {
        store.list_tracks("favorites", None)?
    } else {
        Vec::new()
    };
    let favorites_file = state
        .mirror_paths
        .get("favorites")
        .map_or_else(|| dir.join("Liked Songs.m3u8"), PathBuf::from);
    let favorites_too_large = mirror_too_large(
        store,
        "favorites",
        "Liked Songs",
        &favorite_tracks,
        &favorites_file,
        &favorite_render_options,
    )?;
    if favorites_too_large {
        warnings.push(mirror_too_large_warning("Liked Songs"));
        remember_mirror(store, "favorites", favorites_stamp.clone())?;
    }
    if favorites_due && !favorites_too_large {
        let favorite_relative_dir =
            mirror_relative_directory(store, state, "favorites", &favorite_tracks)?;
        let likes_path = dir.join(favorite_relative_dir).join("Liked Songs.m3u8");
        let prior_favorites_path = state.mirror_paths.get("favorites").map(PathBuf::from);
        let original_favorites_path = prior_favorites_path.as_deref().unwrap_or(&likes_path);
        if prior_favorites_path
            .as_deref()
            .is_some_and(|path| !path.exists())
        {
            state.paused_mirrors.insert("favorites".into());
            state.preserve_mirrors.insert("favorites".into());
            warnings.push(
            "Liked Songs mirror was deleted; synchronization is paused until explicitly resumed"
                .into(),
        );
        }
        let original_favorites_dir = original_favorites_path.parent().unwrap_or(&dir);
        let original_favorites_body = if fs::read_to_string(original_favorites_path)
            .ok()
            .as_deref()
            .is_some_and(crate::portable_playlist::is_portable_playlist)
            || !state.mirror_hashes.contains_key("favorites")
        {
            render_managed_playlist_m3u_with_options(
                store,
                "favorites",
                "Liked Songs",
                &favorite_tracks,
                original_favorites_dir,
                &favorite_render_options,
            )?
        } else {
            render_named_m3u("Liked Songs", &favorite_tracks, &settings.music_directory)
        };
        let original_favorites_is_portable = fs::read_to_string(original_favorites_path)
            .ok()
            .as_deref()
            .is_some_and(crate::portable_playlist::is_portable_playlist);
        let favorites_baseline = state.mirror_hashes.get("favorites").cloned();
        let mut accepted_favorites = None;
        let favorites_edit = match file_at(original_favorites_path) {
            FileAtPath::Missing => None,
            FileAtPath::Unreadable(error) => {
                keep_file(
                    state,
                    warnings,
                    "favorites",
                    original_favorites_path,
                    &format!("this file could not be read ({error})"),
                );
                None
            }
            FileAtPath::Text(text) => {
                let current = digest(text.as_bytes());
                if favorites_baseline.as_ref() == Some(&current) {
                    None
                } else if text == original_favorites_body {
                    accepted_favorites = Some(current);
                    None
                } else if favorites_baseline.is_none() {
                    // Only a file Burrata wrote can carry an edit of the favorites.
                    keep_file(
                        state,
                        warnings,
                        "favorites",
                        original_favorites_path,
                        "Burrata did not write this file",
                    );
                    None
                } else {
                    Some(text)
                }
            }
        };
        if let Some(contents) = favorites_edit {
            let bodies = [
                original_favorites_body.clone(),
                render_named_m3u("Liked Songs", &favorite_tracks, &settings.music_directory),
                render_managed_playlist_m3u_with_options(
                    store,
                    "favorites",
                    "Liked Songs",
                    &favorite_tracks,
                    original_favorites_dir,
                    &favorite_render_options,
                )?,
            ];
            // What Burrata last wrote there, unless the favorites changed since.
            let written = bodies
                .iter()
                .find(|body| favorites_baseline.as_ref() == Some(&digest(body.as_bytes())));
            match resolve_mirror_edit(
                store,
                &contents,
                original_favorites_dir,
                &favorite_tracks,
                written.map(String::as_str),
            ) {
                Ok((_, _, Some(sections))) if !sections.sections.is_empty() => {
                    warnings.push(format!(
                    "{}: this Liked Songs file contains playlist sections that Liked Songs cannot store; import it as a playlist to preserve them. The file and Liked Songs were kept for review",
                    original_favorites_path.display()
                ));
                    state.paused_mirrors.insert("favorites".into());
                    state.preserve_mirrors.insert("favorites".into());
                }
                Ok((tracks, 0, _)) if tracks.is_empty() && !favorite_tracks.is_empty() => {
                    // Indistinguishable from a file another program is still writing or has truncated.
                    keep_file(
                        state,
                        warnings,
                        "favorites",
                        original_favorites_path,
                        "this file no longer lists any songs",
                    );
                }
                Ok((tracks, 0, _)) => {
                    // With changes on both sides the file cannot tell a removed song from one liked since.
                    let app_changed = written.is_none();
                    archive_mirror(state, &dir, "Favorites", "favorites", &contents)?;
                    let known: &[Track] = if app_changed { &[] } else { &favorite_tracks };
                    store.replace_favorites(&tracks, known)?;
                    if app_changed {
                        warnings.push(format!(
                            "{}: app and file both changed; the songs of both were kept in Liked Songs",
                            original_favorites_path.display()
                        ));
                    }
                    accepted_favorites = Some(digest(contents.as_bytes()));
                }
                Ok((_, unresolved, _)) => {
                    warnings.push(format!(
                    "{}: Liked Songs mirror has {unresolved} unresolved entries; the file and Liked Songs were kept for review",
                    original_favorites_path.display()
                ));
                    state.paused_mirrors.insert("favorites".into());
                    state.preserve_mirrors.insert("favorites".into());
                }
                Err(error) => {
                    warnings.push(format!(
                    "{}: Liked Songs edit could not be applied ({error}); the file and Liked Songs were kept for review",
                    original_favorites_path.display()
                ));
                    state.paused_mirrors.insert("favorites".into());
                    state.preserve_mirrors.insert("favorites".into());
                }
            }
        }
        if state.preserve_mirrors.contains("favorites") {
            if history_included {
                if let Some(history) = history {
                    write_history_mirror(
                        store,
                        history,
                        &dir,
                        state,
                        warnings,
                        &history_render_options,
                    )?;
                }
            }
            return Ok(Some(dir.to_string_lossy().into_owned()));
        }
        let favorites = store.list_tracks("favorites", None)?;
        let previous_favorites = fs::read_to_string(&likes_path).ok();
        let target_is_known = previous_favorites
            .as_ref()
            .zip(state.mirror_hashes.get("favorites"))
            .is_some_and(|(contents, hash)| digest(contents.as_bytes()) == *hash);
        if original_favorites_path != likes_path && likes_path.exists() && !target_is_known {
            state.paused_mirrors.insert("favorites".into());
            state.preserve_mirrors.insert("favorites".into());
            warnings.push(
            "Liked Songs hierarchy destination already contains an unbound file; it was preserved"
                .into(),
        );
        }
        if state.preserve_mirrors.contains("favorites") {
            if history_included {
                if let Some(history) = history {
                    write_history_mirror(
                        store,
                        history,
                        &dir,
                        state,
                        warnings,
                        &history_render_options,
                    )?;
                }
            }
            return Ok(Some(dir.to_string_lossy().into_owned()));
        }
        let body = if previous_favorites
            .as_deref()
            .is_some_and(crate::portable_playlist::is_portable_playlist)
            || original_favorites_is_portable
            || favorite_options.include_media_links.is_some()
            || favorite_options.include_ytdlp_search.is_some()
            || (previous_favorites.is_none() && !state.mirror_hashes.contains_key("favorites"))
        {
            render_managed_playlist_m3u_with_options(
                store,
                "favorites",
                "Liked Songs",
                &favorites,
                likes_path.parent().unwrap_or(&dir),
                &favorite_render_options,
            )?
        } else {
            render_named_m3u("Liked Songs", &favorites, &settings.music_directory)
        };
        let known = favorites_baseline
            .into_iter()
            .chain(accepted_favorites)
            .collect::<Vec<_>>();
        let kept = [likes_path.as_path(), original_favorites_path]
            .into_iter()
            .find_map(|path| {
                foreign_file(path, &known, &body).map(|reason| (path.to_owned(), reason))
            });
        if let Some((path, reason)) = &kept {
            keep_file(state, warnings, "favorites", path, reason);
        } else {
            if fs::read_to_string(&likes_path).ok().as_deref() != Some(&body) {
                if let Ok(previous) = fs::read_to_string(&likes_path) {
                    archive_mirror(state, &dir, "Favorites", "favorites", &previous)?;
                }
                atomic_write(&likes_path, body.as_bytes())?;
            }
            if original_favorites_path != likes_path && original_favorites_path.exists() {
                archive_mirror(
                    state,
                    &dir,
                    "Favorites",
                    "favorites",
                    &fs::read_to_string(original_favorites_path).unwrap_or_default(),
                )?;
                fs::remove_file(original_favorites_path)
                    .map_err(|error| format!("Cannot retire prior Liked Songs mirror: {error}"))?;
            }
            state
                .mirror_hashes
                .insert("favorites".into(), digest(body.as_bytes()));
            state.mirror_paths.insert(
                "favorites".into(),
                likes_path.to_string_lossy().into_owned(),
            );
            write_section_mirrors(
                store,
                state,
                "favorites",
                "Liked Songs",
                &favorites,
                likes_path.parent().unwrap_or(&dir),
                &dir,
                warnings,
                &favorite_render_options,
                None,
            )?;
            if favorites_stamp == mirror_stamp(store, state, "favorites", settings)? {
                remember_mirror(store, "favorites", favorites_stamp)?;
            }
        }
    }
    if history_included {
        if let Some(history) = history {
            let stamp = format!(
                "{}:{:?}:{}",
                mirror_stamp(store, state, "history", settings)?,
                history.mirror_revision()?,
                chrono::Utc::now().date_naive()
            );
            if mirror_is_clean(store, "history", &stamp)? {
                return Ok(Some(dir.to_string_lossy().into_owned()));
            }
            write_history_mirror(
                store,
                history,
                &dir,
                state,
                warnings,
                &history_render_options,
            )?;
            let after = format!(
                "{}:{:?}:{}",
                mirror_stamp(store, state, "history", settings)?,
                history.mirror_revision()?,
                chrono::Utc::now().date_naive()
            );
            if stamp == after {
                remember_mirror(store, "history", stamp)?;
            }
        }
    }
    if std::env::var_os("BURRATA_PERF_TRACE").is_some() {
        eprintln!(
            "[perf] playlist_sync.mirror_collections_elapsed elapsed_ms={}",
            mirror_started.elapsed().as_millis()
        );
    }
    Ok(Some(dir.to_string_lossy().into_owned()))
}

fn collection_group(tracks: &[Track]) -> String {
    let providers: HashSet<&str> = tracks.iter().map(|track| track.provider.as_str()).collect();
    if providers.is_empty() {
        return "Personal".into();
    }
    if providers.len() != 1 {
        return "Personal".into();
    }
    let provider = providers
        .iter()
        .next()
        .copied()
        .unwrap_or_default()
        .to_ascii_lowercase();
    match provider.as_str() {
        "spotify" => "Spotify".into(),
        "beatport" => "Beatport".into(),
        "traxsource" => "Traxsource".into(),
        "local" => "Local".into(),
        _ => "Personal".into(),
    }
}

fn mirror_group(state: &SyncState, collection_id: &str, tracks: &[Track]) -> String {
    let projected_personal = state.backup_projection.as_ref().is_some_and(|projection| {
        projection
            .get("protectedCopies")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .any(|entry| {
                entry
                    .get("personalCollectionId")
                    .and_then(serde_json::Value::as_str)
                    == Some(collection_id)
            })
            || projection
                .get("sources")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .any(|source| {
                    source
                        .get("personalCollectionId")
                        .and_then(serde_json::Value::as_str)
                        == Some(collection_id)
                })
    });
    if projected_personal
        || state
            .protected_copies
            .values()
            .any(|id| id == collection_id)
        || state
            .sources
            .values()
            .any(|source| source.personal_collection_id.as_deref() == Some(collection_id))
    {
        "Personal".into()
    } else {
        collection_group(tracks)
    }
}

fn has_bound_section_mirror(state: &SyncState, collection_id: &str) -> bool {
    let prefix = format!("section:{collection_id}:");
    state
        .mirror_paths
        .keys()
        .any(|key| key.starts_with(&prefix) && state.mirror_hashes.contains_key(key))
}

/// Use explicit persisted folder ancestry for mirrors. Provider group folders
/// remain the fallback for playlists without user/source hierarchy metadata.
fn mirror_relative_directory(
    store: &Store,
    state: &SyncState,
    collection_id: &str,
    tracks: &[Track],
) -> Result<PathBuf> {
    let ancestry = crate::playlist_hierarchy::folder_ancestry(store, collection_id)?;
    if ancestry.is_empty() {
        if collection_id == "favorites" || collection_id == "history" {
            return Ok(PathBuf::new());
        }
        return Ok(PathBuf::from(mirror_group(state, collection_id, tracks)));
    }
    let hierarchy = crate::playlist_hierarchy::load(store)?;
    let mut relative = PathBuf::new();
    for folder in ancestry {
        let parent = hierarchy
            .folders
            .iter()
            .find(|candidate| candidate.id == folder.id)
            .and_then(|candidate| candidate.parent_id.as_deref());
        let component = mirror_component(&folder.name);
        let collides = hierarchy
            .folders
            .iter()
            .filter(|candidate| {
                candidate.parent_id.as_deref() == parent
                    && mirror_component(&candidate.name).eq_ignore_ascii_case(&component)
            })
            .count()
            > 1;
        let component = if collides {
            let suffix = folder
                .id
                .chars()
                .filter(|character| character.is_ascii_alphanumeric())
                .rev()
                .take(8)
                .collect::<String>()
                .chars()
                .rev()
                .collect::<String>();
            format!("{component}~{suffix}")
        } else {
            component
        };
        relative.push(component);
    }
    Ok(relative)
}

fn mirror_component(value: &str) -> String {
    let mut result = value
        .chars()
        .map(|character| {
            if character.is_control()
                || matches!(
                    character,
                    '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
                )
            {
                '_'
            } else {
                character
            }
        })
        .collect::<String>();
    result = result.trim().trim_matches('.').to_owned();
    if result.is_empty() {
        result = "Untitled".into();
    }
    if [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ]
    .iter()
    .any(|reserved| result.eq_ignore_ascii_case(reserved))
    {
        result.insert(0, '_');
    }
    result.chars().take(100).collect()
}

fn snapshot_mirror(state: &mut SyncState, id: &str, contents: &str) -> Option<(String, String)> {
    let revision = digest(contents.as_bytes());
    if state
        .mirror_snapshot_refs
        .get(id)
        .is_some_and(|refs| refs.iter().any(|reference| reference.revision == revision))
    {
        return None;
    }
    let snapshots = state.mirror_snapshots.entry(id.to_owned()).or_default();
    if snapshots
        .iter()
        .any(|snapshot| snapshot.revision == revision)
    {
        return None;
    }
    let captured_at = chrono::Utc::now().to_rfc3339();
    snapshots.push(SourceSnapshot {
        revision: revision.clone(),
        captured_at: captured_at.clone(),
        contents: contents.to_owned(),
    });
    Some((revision, captured_at))
}

fn archive_mirror(
    state: &mut SyncState,
    root: &Path,
    group: &str,
    id: &str,
    contents: &str,
) -> Result<()> {
    let Some((revision, captured_at)) = snapshot_mirror(state, id, contents) else {
        return Ok(());
    };
    let dir = root.join("Archives").join(group).join(id);
    fs::create_dir_all(&dir).map_err(|e| format!("Cannot create playlist archive: {e}"))?;
    let stamp = captured_at
        .chars()
        .filter(|c| c.is_ascii_digit())
        .take(14)
        .collect::<String>();
    let path = dir.join(format!("{stamp}-{revision}.m3u8"));
    if !path.exists() {
        atomic_write(&path, &mark_burrata_mirror(contents))?;
    }
    Ok(())
}

fn mark_burrata_mirror(contents: &str) -> Vec<u8> {
    if contents
        .lines()
        .any(|line| line.trim() == "#BURRATA-MIRROR")
    {
        return contents.as_bytes().to_vec();
    }
    if let Some(body) = contents.strip_prefix("#EXTM3U\n") {
        format!("#EXTM3U\n#BURRATA-MIRROR\n{body}").into_bytes()
    } else {
        format!("#BURRATA-MIRROR\n{contents}").into_bytes()
    }
}

fn archive_chart_snapshot(
    root: &Path,
    group: &str,
    id: &str,
    snapshot: &crate::models::Chart,
) -> Result<()> {
    let dir = root.join("Archives").join(group).join(id);
    fs::create_dir_all(&dir).map_err(|e| format!("Cannot create chart playlist archive: {e}"))?;
    let stamp = snapshot
        .fetched_at
        .chars()
        .filter(|c| c.is_ascii_digit())
        .take(14)
        .collect::<String>();
    let path = dir.join(format!("{}-{}.m3u8", stamp, snapshot.id));
    if !path.exists() {
        atomic_write(
            &path,
            render_named_m3u(
                &snapshot.title,
                &burrata_core::browser_import::expand_playlist_occurrences(snapshot.tracks.clone()),
                "",
            )
            .as_bytes(),
        )?;
    }
    Ok(())
}

#[derive(Default)]
struct MirrorEditOutcome {
    personal_collection_id: Option<String>,
    original_collection_changed: bool,
    /// Nothing was applied: the playlist changed after its songs were read.
    playlist_changed_meanwhile: bool,
    /// Digest of the text whose contents are now in the library, so the file may be written again.
    accepted: Option<String>,
}

/// The longest playlist name the library takes.
const MAX_PLAYLIST_NAME: usize = 120;

/// `base`, cut so that it and `suffix` together are a name a playlist may have.
fn playlist_name(base: &str, suffix: &str) -> String {
    let room = MAX_PLAYLIST_NAME.saturating_sub(suffix.chars().count());
    let base = base.trim().chars().take(room).collect::<String>();
    format!("{}{suffix}", base.trim_end())
}

/// The edited file's version as a playlist of its own, for when it may not replace what Burrata holds.
#[allow(clippy::too_many_arguments)]
fn keep_mirror_edit_as_conflict(
    store: &Store,
    state: &mut SyncState,
    collection: &crate::models::Collection,
    path: &Path,
    contents: &str,
    tracks: &[Track],
    sections: Option<&ResolvedMirrorSections>,
    warnings: &mut Vec<String>,
) -> Result<MirrorEditOutcome> {
    let title = playlist_title(contents).unwrap_or_else(|| collection.name.clone());
    let conflict_name = playlist_name(
        &title,
        &format!(" (conflict {})", chrono::Utc::now().format("%Y%m%d-%H%M%S")),
    );
    let consumed = digest(contents.as_bytes());
    if let Some(conflict) =
        store.conflict_playlist(&collection.id, &consumed, &conflict_name, tracks)?
    {
        if !store.fill_mirror_conflict(
            &collection.id,
            &consumed,
            &conflict,
            tracks,
            sections.map(|sections| {
                (
                    sections.sections.as_slice(),
                    sections.entry_sections.as_slice(),
                )
            }),
        )? {
            return Ok(MirrorEditOutcome {
                playlist_changed_meanwhile: true,
                ..Default::default()
            });
        }
    }
    state.mirror_hashes.insert(collection.id.clone(), consumed);
    state.preserve_mirrors.insert(collection.id.clone());
    warnings.push(format!(
        "{}: app and mirror both changed; preserved the mirror edit in {}",
        path.display(),
        conflict_name
    ));
    Ok(MirrorEditOutcome::default())
}

fn apply_mirror_edit_with_options(
    publications: &mut Publications,
    store: &Store,
    state: &mut SyncState,
    collection_id: &str,
    path: &Path,
    mirror_root: &Path,
    current_tracks: &[Track],
    // The playlist's revision from before its songs were read.
    read: &str,
    warnings: &mut Vec<String>,
    mirror_options: &crate::playlist_mirror_options::PlaylistMirrorOptions,
) -> Result<MirrorEditOutcome> {
    // Most sync passes see untouched mirrors. Check the persisted baseline before doing
    // any additional work; the caller's hydrated tracks are reused for rendering.
    let contents = match file_at(path) {
        FileAtPath::Missing => return Ok(MirrorEditOutcome::default()),
        FileAtPath::Text(text) => text,
        FileAtPath::Unreadable(error) => {
            keep_file(
                state,
                warnings,
                collection_id,
                path,
                &format!("this file could not be read ({error})"),
            );
            return Ok(MirrorEditOutcome::default());
        }
    };
    let accepted = Some(digest(contents.as_bytes()));
    if state.mirror_hashes.get(collection_id) == accepted.as_ref() {
        return Ok(MirrorEditOutcome::default());
    }
    let collection = store
        .list_collections()?
        .into_iter()
        .find(|item| item.id == collection_id)
        .ok_or("Collection not found")?;
    let managed = render_managed_playlist_m3u_with_options(
        store,
        collection_id,
        &collection.name,
        current_tracks,
        path.parent().unwrap_or(mirror_root),
        mirror_options,
    )?;
    let legacy = render_named_m3u(&collection.name, current_tracks, "");
    let baseline = state.mirror_hashes.get(collection_id);
    // Pick the format that matches the known app-written baseline. That keeps
    // edits recognizable when a user removes the portable headers in an editor.
    let written = [&managed, &legacy]
        .into_iter()
        .find(|text| baseline.is_some_and(|hash| *hash == digest(text.as_bytes())))
        .cloned();
    let generated = if baseline.is_some_and(|hash| *hash == digest(managed.as_bytes()))
        || crate::portable_playlist::is_portable_playlist(&contents)
    {
        managed
    } else if baseline.is_some_and(|hash| *hash == digest(legacy.as_bytes())) || baseline.is_some()
    {
        legacy
    } else {
        managed
    };
    if contents == generated {
        return Ok(MirrorEditOutcome {
            accepted,
            ..Default::default()
        });
    }
    if baseline.is_none() {
        // Only a file Burrata wrote can carry an edit of this playlist.
        keep_file(
            state,
            warnings,
            collection_id,
            path,
            "Burrata did not write this file",
        );
        return Ok(MirrorEditOutcome::default());
    }
    let group = collection_group(current_tracks);
    archive_mirror(state, mirror_root, &group, collection_id, &generated)?;
    archive_mirror(state, mirror_root, &group, collection_id, &contents)?;
    let (tracks, unresolved, portable_sections) = match resolve_mirror_edit(
        store,
        &contents,
        path.parent().unwrap_or(mirror_root),
        current_tracks,
        written.as_deref(),
    ) {
        Ok(result) => result,
        Err(error) => {
            warnings.push(format!(
                "{}: mirror edit could not be applied ({error}); the file and playlist were kept for review",
                path.display()
            ));
            state.paused_mirrors.insert(collection_id.to_owned());
            state.preserve_mirrors.insert(collection_id.to_owned());
            return Ok(MirrorEditOutcome::default());
        }
    };
    if unresolved > 0 {
        warnings.push(format!(
            "{}: mirror edit has {unresolved} unresolved entries; the file and playlist were kept for review",
            path.display()
        ));
        state.paused_mirrors.insert(collection_id.to_owned());
        state.preserve_mirrors.insert(collection_id.to_owned());
        return Ok(MirrorEditOutcome::default());
    }
    if tracks.is_empty() && !current_tracks.is_empty() {
        // Indistinguishable from a file another program is still writing or has truncated.
        keep_file(
            state,
            warnings,
            collection_id,
            path,
            "this file no longer lists any songs",
        );
        return Ok(MirrorEditOutcome::default());
    }
    let source_changed = state.sources.iter().any(|(source_path, source)| {
        source.collection_id.as_deref() == Some(collection_id)
            && state.changed_sources.contains(source_path)
    });
    if source_changed {
        warnings.push(format!(
            "{}: simultaneous source and mirror edits were preserved as a personal conflict copy",
            path.display()
        ));
    }
    let baseline = state.mirror_hashes.get(collection_id);
    let app_changed = baseline.is_some_and(|hash| digest(generated.as_bytes()) != *hash);
    let mirror_changed = baseline.is_some_and(|hash| digest(contents.as_bytes()) != *hash);
    if app_changed && mirror_changed && !source_changed {
        return keep_mirror_edit_as_conflict(
            store,
            state,
            &collection,
            path,
            &contents,
            &tracks,
            portable_sections.as_ref(),
            warnings,
        );
    }
    // The file's title, when the edit changed it.
    let title = playlist_title(&contents)
        .filter(|name| *name != collection.name)
        .map(|name| playlist_name(&name, ""));
    let (target_id, created, _) = editable_collection(store, collection_id)?;
    // The playlist's own file, or the file of the protected original whose edits go to its personal copy.
    let own_file = target_id == collection_id;
    let current = if own_file {
        read.to_owned()
    } else {
        remember_personal_copy(store, state, collection_id, &target_id)?;
        store.playlist_revision(&target_id)?
    };
    // What proves that the playlist is as it was at the last exchange with this file.
    let stored = match created {
        Some(revision) => Some(revision),
        None if own_file => state.mirror_revisions.get(collection_id).cloned(),
        None => state.personal_baselines.get(&target_id).cloned(),
    };
    if stored.as_ref() != Some(&current) {
        // A file equal to what would be written returned above; whatever else it holds is kept beside the playlist.
        return keep_mirror_edit_as_conflict(
            store,
            state,
            &collection,
            path,
            &contents,
            &tracks,
            portable_sections.as_ref(),
            warnings,
        );
    }
    // Dropped before the change: an interrupted pass leaves no revision rather than an outdated one.
    if own_file {
        state.mirror_revisions.remove(&target_id);
    } else {
        state.personal_baselines.remove(&target_id);
    }
    persist_state(store, state)?;
    let replaced = store.replace_playlist_if_revision(
        &target_id,
        &tracks,
        portable_sections.as_ref().map(|sections| {
            (
                sections.sections.as_slice(),
                sections.entry_sections.as_slice(),
            )
        }),
        title.as_deref(),
        &current,
    )?;
    let revisions = if own_file {
        &mut state.mirror_revisions
    } else {
        &mut state.personal_baselines
    };
    match replaced {
        Replacement::Committed(committed) => {
            revisions.insert(target_id.clone(), committed);
        }
        Replacement::Changed => {
            return Ok(MirrorEditOutcome {
                playlist_changed_meanwhile: true,
                ..Default::default()
            });
        }
        Replacement::WouldLoseAnnotations => {
            // Nothing was changed, so the revision still holds.
            revisions.insert(target_id.clone(), current);
            return keep_mirror_edit_as_conflict(
                store,
                state,
                &collection,
                path,
                &contents,
                &tracks,
                portable_sections.as_ref(),
                warnings,
            );
        }
    }
    if app_changed && mirror_changed {
        state
            .mirror_hashes
            .insert(collection_id.to_owned(), digest(contents.as_bytes()));
        warnings.push(format!(
            "{}: source and mirror both changed; preserved the mirror edit in a personal copy",
            path.display()
        ));
        return Ok(MirrorEditOutcome {
            personal_collection_id: Some(target_id),
            original_collection_changed: false,
            accepted,
            ..Default::default()
        });
    }
    if target_id != collection_id {
        let known = accepted.iter().cloned().collect::<Vec<_>>();
        if let Some(reason) = foreign_file(path, &known, &generated) {
            keep_file(state, warnings, collection_id, path, &reason);
            return Ok(MirrorEditOutcome::default());
        }
        if publications
            .publish(collection_id, path, Some(generated.as_bytes()), &known)
            .is_err()
        {
            keep_file(state, warnings, collection_id, path, CHANGED_WHILE_WRITING);
            return Ok(MirrorEditOutcome::default());
        }
        state
            .mirror_hashes
            .insert(collection_id.to_owned(), digest(generated.as_bytes()));
        Ok(MirrorEditOutcome {
            personal_collection_id: Some(target_id),
            original_collection_changed: false,
            accepted: None,
            ..Default::default()
        })
    } else {
        Ok(MirrorEditOutcome {
            personal_collection_id: None,
            original_collection_changed: true,
            accepted,
            ..Default::default()
        })
    }
}

fn remember_personal_copy(
    store: &Store,
    state: &mut SyncState,
    collection_id: &str,
    personal_id: &str,
) -> Result<()> {
    if let Some(source) = state
        .sources
        .values_mut()
        .find(|source| source.collection_id.as_deref() == Some(collection_id))
    {
        source.personal_collection_id = Some(personal_id.to_owned());
    } else if store.is_browser_source_collection(collection_id)? {
        state
            .protected_copies
            .insert(collection_id.to_owned(), personal_id.to_owned());
    }
    Ok(())
}

fn validate_mirror_section_tokens(input: &crate::portable_playlist::PlaylistInput) -> Result<()> {
    if input.sections.len() > 256 {
        return Err("Portable playlist section metadata exceeds the supported limit".into());
    }
    let mut tokens = HashSet::new();
    for section in &input.sections {
        let Some(number) = section
            .id
            .strip_prefix('s')
            .and_then(|value| value.parse::<usize>().ok())
        else {
            return Err("Portable playlist section metadata contains a foreign token".into());
        };
        if number == 0
            || number > 256
            || section.id != format!("s{number}")
            || !tokens.insert(section.id.as_str())
        {
            return Err("Portable playlist section metadata is duplicated or out of bounds".into());
        }
    }
    Ok(())
}

struct ResolvedMirrorSections {
    sections: Vec<crate::portable_playlist::NamedItem>,
    entry_sections: Vec<Option<String>>,
}

#[cfg(test)]
fn replace_mirror_entries_if_unchanged(
    store: &Store,
    collection_id: &str,
    tracks: &[Track],
    sections: Option<&ResolvedMirrorSections>,
    entries_read: &[String],
) -> Result<bool> {
    if let Some(sections) = sections {
        store.replace_playlist_sections_if_unchanged(
            collection_id,
            tracks,
            &sections.sections,
            &sections.entry_sections,
            Some(entries_read),
        )
    } else {
        store.replace_playlist_entries_if_unchanged(collection_id, tracks, entries_read)
    }
}

#[cfg(test)]
fn replace_mirror_entries(
    store: &Store,
    collection_id: &str,
    tracks: &[Track],
    sections: Option<&ResolvedMirrorSections>,
) -> Result<()> {
    if let Some(sections) = sections {
        store.replace_playlist_entries_with_portable_sections(
            collection_id,
            tracks,
            &sections.sections,
            &sections.entry_sections,
        )
    } else {
        store.replace_playlist_entries(collection_id, tracks)
    }
}

/// Read the songs of an edited file. `current` are the songs of the playlist as it is; the file carries no library
/// ids, so each entry is matched by what it says about itself, strongest first:
///
/// 1. a file of the library is that file's song;
/// 2. recording identifiers and links name the song that has them;
/// 3. the names only decide for a song that no identifier or link of the entry contradicts. An entry that says more
///    than Burrata knows of the song takes its place, but is a new song beside it.
///
/// Evidence for two different songs, or for more than one of them, is an error: the edit is left for review.
///
/// `written` is the text Burrata last wrote there for exactly these songs, if that is still known. A file that lost
/// Burrata's own records is read with it: its placeholders mean something in that text only.
/// Someone who removes a song by its `#EXTINF` line and path leaves Burrata's two lines about it behind. Followed by the
/// next song they are leftovers; at the end of the file they can also mean that it is not written completely yet, so
/// they stay there and the file is refused.
fn without_removed_songs(text: &str) -> String {
    let mut kept: Vec<&str> = Vec::new();
    // Where the lines about a song start that has no `#EXTINF` line or path yet.
    let mut open = None;
    for line in text.lines() {
        let content = line.trim();
        if content.starts_with("#BURRATA-TRACK:") {
            if let Some(start) = open {
                let entry = |line: &&str| line.trim().starts_with("#BURRATA-ENTRY:");
                if kept[start..].iter().any(entry) {
                    kept.truncate(start);
                }
            }
            open = Some(kept.len());
        } else if !content.is_empty() && !content.starts_with("#BURRATA-ENTRY:") {
            open = None;
        }
        kept.push(line);
    }
    kept.join("\n")
}

fn resolve_mirror_edit(
    store: &Store,
    text: &str,
    mirror_root: &Path,
    current: &[Track],
    written: Option<&str>,
) -> Result<(Vec<Track>, usize, Option<ResolvedMirrorSections>)> {
    let mut songs = CurrentSongs::new(current);
    let mut files = LibraryFiles::new(store);
    let root = fs::canonicalize(mirror_root).unwrap_or_else(|_| mirror_root.to_path_buf());
    if crate::portable_playlist::is_portable_playlist(text) {
        let parsed = crate::portable_playlist::parse(&without_removed_songs(text))
            .map_err(|error| format!("Invalid portable playlist: {error}"))?;
        validate_mirror_section_tokens(&parsed)?;
        let sections = ResolvedMirrorSections {
            sections: parsed.sections.clone(),
            entry_sections: parsed
                .entries
                .iter()
                .map(|entry| entry.section_id.clone())
                .collect(),
        };
        let mut picks = Vec::with_capacity(parsed.entries.len());
        for entry in parsed.entries {
            let link = entry
                .resource
                .as_deref()
                .and_then(|resource| EntryLink::new(resource, &root));
            picks.push(songs.find(&entry.track, link.as_ref(), &mut files)?);
        }
        return Ok((songs.settle(store, picks)?, 0, Some(sections)));
    }
    let library = store.list_tracks("library", None)?;
    // Addresses only: a placeholder or a search line of another file does not name a song here.
    let mut pages = HashMap::new();
    for (index, track) in library.iter().enumerate() {
        for link in [Some(track.source_url.as_str()), candidate_url(track)] {
            if let Some(link) = link.filter(|link| {
                link.contains("://")
                    && !is_placeholder_link(link)
                    && !link.starts_with("ytdl://ytsearch")
            }) {
                pages.entry(link).or_insert(index);
            }
        }
    }
    let lines = written.map_or_else(HashMap::new, |text| songs.written_lines(text, current));
    let mut picks = Vec::new();
    let mut unresolved = 0;
    let mut extinf: Option<String> = None;
    for raw in text.lines().map(str::trim) {
        if raw.starts_with("#EXTINF:") {
            extinf = Some(raw.to_owned());
            continue;
        }
        if raw.is_empty() || raw.starts_with('#') {
            continue;
        }
        let label = extinf.take();
        let own = label
            .as_deref()
            .and_then(|label| lines.get(&(raw.to_owned(), label_name(label).to_owned())));
        if let Some(own) = own {
            picks.push(songs.pick(own.clone()));
            continue;
        }
        if is_placeholder_link(raw) {
            return Err(format!(
                "\"{}\" is not told apart from other songs without Burrata's own lines",
                label.as_deref().map_or(raw, label_name)
            ));
        }
        let link = EntryLink::new(raw, &root);
        let mut found = link.as_ref().map_or_else(Vec::new, |link| {
            songs.find_line(&link.text, label.as_deref())
        });
        if found.is_empty() {
            found = songs.find_line(raw, label.as_deref());
        }
        if !found.is_empty() {
            picks.push(songs.pick(found));
            continue;
        }
        let file = match link.as_ref().filter(|link| link.is_file) {
            Some(link) => files.track(&link.text)?,
            None => None,
        };
        let known = file.or_else(|| pages.get(raw).map(|index| library[*index].clone()));
        if let Some(track) = known {
            picks.push(songs.known(track));
            continue;
        }
        let metadata = label.and_then(|line| {
            crate::imports::parse(&format!("#EXTM3U\n{line}\n{raw}\n"), "m3u")
                .ok()?
                .into_iter()
                .next()
        });
        if let Some(mut track) = metadata {
            if raw.contains("://") {
                track.source_url = raw.to_owned();
                playlist_files::attach_playlist_audio_candidate(&mut track, raw);
            } else {
                track.provenance["unverifiedPlaylistPath"] = serde_json::json!(raw);
            }
            track.provenance["playlistEntry"] = serde_json::json!(raw);
            picks.push(Pick::New(Box::new(NewSong {
                keys: Vec::new(),
                link: link.map(|link| NewLink::new(link.text, link.exists)),
                track,
            })));
        } else {
            unresolved += 1;
        }
    }
    Ok((songs.settle(store, picks)?, unresolved, None))
}

/// The names in an `#EXTINF` line; players write their own durations.
fn label_name(label: &str) -> &str {
    label.split_once(',').map_or("", |(_, name)| name.trim())
}

fn candidate_url(track: &Track) -> Option<&str> {
    track
        .provenance
        .get("candidateUrl")
        .and_then(serde_json::Value::as_str)
}

/// The audio an entry points at. Placeholders and search lines are none.
struct EntryLink {
    /// The URL, or the full path.
    text: String,
    is_file: bool,
    exists: bool,
}

/// How the link of an entry is remembered in a song that was made from it. The link itself is not kept: nobody
/// checked it, and a path may be private.
fn link_mark(link: &str) -> String {
    format!("entry:{}", digest(link.as_bytes()))
}

impl EntryLink {
    fn new(raw: &str, root: &Path) -> Option<Self> {
        if raw.starts_with("https://") || raw.starts_with("http://") {
            return Some(Self {
                text: raw.to_owned(),
                is_file: false,
                exists: true,
            });
        }
        let path = if raw.starts_with("file://") {
            url::Url::parse(raw).ok()?.to_file_path().ok()?
        } else if raw.is_empty() || raw.contains("://") {
            return None;
        } else {
            root.join(raw)
        };
        let found = fs::canonicalize(&path).ok();
        Some(Self {
            is_file: true,
            exists: found.is_some(),
            text: found
                .unwrap_or_else(|| plain_path(&path))
                .to_string_lossy()
                .into_owned(),
        })
    }
}

/// A path without `.` and `..`, for a file that cannot be looked up now.
fn plain_path(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                plain.pop();
            }
            part => plain.push(part),
        }
    }
    plain
}

/// The registered files of the library by path; the whole list is read only for a path that is not registered as
/// it is written.
struct LibraryFiles<'a> {
    store: &'a Store,
    all: Option<HashMap<String, Track>>,
}

impl<'a> LibraryFiles<'a> {
    fn new(store: &'a Store) -> Self {
        Self { store, all: None }
    }

    fn track(&mut self, path: &str) -> Result<Option<Track>> {
        if let Some(asset) = self.store.get_asset_by_path(path)? {
            return Ok(Some(asset.track));
        }
        if self.all.is_none() {
            let mut all = HashMap::new();
            for asset in self.store.list_assets()? {
                if let Ok(path) = fs::canonicalize(&asset.path) {
                    all.entry(path.to_string_lossy().into_owned())
                        .or_insert(asset.track);
                }
            }
            self.all = Some(all);
        }
        Ok(self.all.as_ref().and_then(|all| all.get(path)).cloned())
    }
}

/// Identifiers that name one recording everywhere, as (kind, value). References to albums or playlists do not, and
/// neither does the last part of a Bandcamp address, which is only unique for one artist.
fn recording_keys(track: &crate::portable_playlist::PortableTrack) -> Vec<(&'static str, String)> {
    track
        .catalog_references
        .iter()
        .filter_map(|reference| {
            let id = reference.id.trim();
            match reference.namespace.as_str() {
                "spotify.track" => Some(("spotify.track", id.to_owned())),
                "apple_music.song" => Some(("apple_music.song", id.to_owned())),
                "musicbrainz.recording" => Some(("musicbrainz.recording", id.to_ascii_lowercase())),
                "bandcamp.track" => {
                    let url = url::Url::parse(reference.url.as_deref()?).ok()?;
                    let host = url.host_str()?.to_ascii_lowercase();
                    Some((
                        "bandcamp.track",
                        format!("{host}/{}", id.to_ascii_lowercase()),
                    ))
                }
                _ => None,
            }
        })
        .chain(track.isrc.iter().map(|isrc| ("isrc", isrc.clone())))
        .collect()
}

/// What is known of a song besides its names.
#[derive(Default)]
struct SongEvidence {
    keys: Vec<(&'static str, String)>,
    /// Every address and file of the song.
    links: Vec<String>,
    /// Whether Burrata writes a link for it, so that another one in its place means another song.
    has_link: bool,
    /// The host of its page: another page there is another song as well.
    host: Option<String>,
    duration: Option<f64>,
}

fn known_duration(track: &Track) -> Option<f64> {
    track
        .duration_seconds
        .filter(|value| value.is_finite() && *value > 0.0)
}

/// Whether two durations can be of one recording; the same latitude as for matching a playlist to local files.
fn close_durations(left: f64, right: f64) -> bool {
    (left - right).abs() <= 5.0_f64.max(left.max(right) * 0.02)
}

fn host(link: &str) -> Option<String> {
    url::Url::parse(link)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https"))?
        .host_str()
        .map(str::to_owned)
}

impl SongEvidence {
    fn of(track: &Track) -> Self {
        let mut links = vec![track.source_url.clone()];
        links.extend(candidate_url(track).map(str::to_owned));
        let mut has_link = links[1..].iter().any(|link| host(link).is_some());
        if let Some(path) = track.local_path.as_deref() {
            let file = fs::canonicalize(path).ok();
            has_link |= file.is_some();
            links.push(plain_path(Path::new(path)).to_string_lossy().into_owned());
            links.extend(file.map(|file| file.to_string_lossy().into_owned()));
        }
        if let Some(mark) = track.provenance["playlistEntryLink"].as_str() {
            has_link = true;
            links.push(mark.to_owned());
        }
        links.retain(|link| !link.is_empty() && !is_placeholder_link(link));
        links.sort();
        links.dedup();
        Self {
            keys: recording_keys(&crate::portable_playlist::PortableTrack::from_track(track)),
            has_link,
            host: host(&track.source_url),
            links,
            duration: known_duration(track),
        }
    }

    fn has_link_to(&self, link: &NewLink) -> bool {
        self.links
            .iter()
            .any(|own| *own == link.text || *own == link.mark)
    }

    /// Whether this is known to be the song of the entry, by an identifier or, without any, by its link.
    fn is_song_of(&self, new: &NewSong) -> bool {
        if new.keys.is_empty() {
            new.link.as_ref().is_some_and(|link| self.has_link_to(link))
        } else {
            new.keys.iter().any(|key| self.keys.contains(key))
                && !self.other_recording(&new.keys)
                && !self.only_shares_a_code(new)
        }
    }

    /// Nothing but the recording code is the same, and the lengths are not: one code is sometimes
    /// used for two recordings. A catalog id or a link stands for one song, whatever its length.
    fn only_shares_a_code(&self, new: &NewSong) -> bool {
        let shares = |code: bool| {
            new.keys
                .iter()
                .any(|key| (key.0 == "isrc") == code && self.keys.contains(key))
        };
        shares(true)
            && !shares(false)
            && !new.link.as_ref().is_some_and(|link| self.has_link_to(link))
            && self
                .duration
                .zip(known_duration(&new.track))
                .is_some_and(|(own, other)| !close_durations(own, other))
    }

    /// Both have an identifier of one kind, and not the same.
    fn other_recording(&self, keys: &[(&'static str, String)]) -> bool {
        keys.iter().any(|(kind, _)| {
            self.keys.iter().any(|(own, _)| own == kind)
                && !keys
                    .iter()
                    .any(|key| key.0 == *kind && self.keys.contains(key))
        })
    }

    /// The new song says something about itself that cannot be true of this one.
    fn contradicts(&self, new: &NewSong) -> bool {
        // The length last: a large file of one name asks this very often.
        self.other_recording(&new.keys)
            || new.link.as_ref().is_some_and(|link| {
                link.exists
                    && (self.has_link || self.host.is_some() && self.host == link.host)
                    && !self.has_link_to(link)
            })
            || self.duration.is_some_and(|own| {
                known_duration(&new.track).is_some_and(|other| !close_durations(own, other))
            })
    }
}

/// An entry that is none of the songs so far.
struct NewSong {
    track: Track,
    keys: Vec<(&'static str, String)>,
    link: Option<NewLink>,
}

struct NewLink {
    text: String,
    /// See [`link_mark`].
    mark: String,
    host: Option<String>,
    /// A path to nothing contradicts no song.
    exists: bool,
}

impl NewLink {
    fn new(text: String, exists: bool) -> Self {
        Self {
            mark: link_mark(&text),
            host: host(&text),
            text,
            exists,
        }
    }
}

/// What an entry of an edited file stands for.
enum Pick {
    /// One of a set of current songs (index into [`CurrentSongs::sets`]).
    Current(usize),
    /// The place of one of these songs if no other entry has it, or else a new song.
    Place(usize, Box<NewSong>),
    New(Box<NewSong>),
    /// A song of the library.
    Known(Box<Track>),
}

struct CurrentSong {
    track: Track,
    evidence: SongEvidence,
    /// Album, album artist and duration.
    details: SongDetails,
    /// The first line of the plain format.
    label: String,
}

type SongDetails = (Option<String>, Option<String>, Option<u64>);

fn song_details(track: &crate::portable_playlist::PortableTrack) -> SongDetails {
    (
        track.album.clone(),
        track.album_artist.clone(),
        track.duration_seconds.map(f64::to_bits),
    )
}

/// The distinct songs a playlist has now, found by what its file says about them.
struct CurrentSongs {
    songs: Vec<CurrentSong>,
    /// The places of each song in the playlist.
    places: Vec<Vec<usize>>,
    ids: HashMap<String, usize>,
    links: HashMap<String, Vec<usize>>,
    keys: HashMap<(&'static str, String), Vec<usize>>,
    names: HashMap<String, Vec<usize>>,
    /// Those of `names` with no link of their own, by the host of their page.
    unlinked: HashMap<String, HashMap<Option<String>, Vec<usize>>>,
    sets: Vec<Vec<usize>>,
    set_ids: HashMap<Vec<usize>, usize>,
    /// The sets already found for names and details alone.
    by_names: HashMap<(String, SongDetails), usize>,
}

impl CurrentSongs {
    fn new(tracks: &[Track]) -> Self {
        let mut this = Self {
            songs: Vec::new(),
            places: Vec::new(),
            ids: HashMap::new(),
            links: HashMap::new(),
            keys: HashMap::new(),
            names: HashMap::new(),
            unlinked: HashMap::new(),
            sets: Vec::new(),
            set_ids: HashMap::new(),
            by_names: HashMap::new(),
        };
        for (place, track) in tracks.iter().enumerate() {
            if let Some(index) = this.ids.get(&track.id) {
                this.places[*index].push(place);
                continue;
            }
            let index = this.songs.len();
            this.ids.insert(track.id.clone(), index);
            this.places.push(vec![place]);
            let portable = crate::portable_playlist::PortableTrack::from_track(track);
            let rendered = render_m3u(std::slice::from_ref(track), "");
            let mut lines = rendered.lines().skip(1).map(str::trim);
            let label = lines.next().unwrap_or_default().to_owned();
            let line = lines.next().unwrap_or_default().to_owned();
            let evidence = SongEvidence::of(track);
            for link in &evidence.links {
                this.links.entry(link.clone()).or_default().push(index);
            }
            if !line.is_empty() && !is_placeholder_link(&line) && !evidence.links.contains(&line) {
                this.links.entry(line).or_default().push(index);
            }
            for key in &evidence.keys {
                let songs = this.keys.entry(key.clone()).or_default();
                if songs.last() != Some(&index) {
                    songs.push(index);
                }
            }
            let names = portable.to_track().id;
            if !evidence.has_link {
                this.unlinked
                    .entry(names.clone())
                    .or_default()
                    .entry(evidence.host.clone())
                    .or_default()
                    .push(index);
            }
            this.names.entry(names).or_default().push(index);
            this.songs.push(CurrentSong {
                track: track.clone(),
                evidence,
                details: song_details(&portable),
                label,
            });
        }
        this
    }

    fn set(&mut self, songs: Vec<usize>) -> usize {
        if let Some(set) = self.set_ids.get(&songs) {
            return *set;
        }
        let set = self.sets.len();
        self.set_ids.insert(songs.clone(), set);
        self.sets.push(songs);
        set
    }

    fn pick(&mut self, songs: Vec<usize>) -> Pick {
        Pick::Current(self.set(songs))
    }

    /// A song of the library, which can be one of the playlist.
    fn known(&mut self, track: Track) -> Pick {
        match self.ids.get(&track.id).copied() {
            Some(index) => self.pick(vec![index]),
            None => Pick::Known(Box::new(track)),
        }
    }

    /// The songs behind each pair of link and names in the text Burrata wrote for `tracks`.
    fn written_lines(&self, text: &str, tracks: &[Track]) -> HashMap<(String, String), Vec<usize>> {
        let mut entries = Vec::new();
        let mut label = "";
        for line in text.lines().map(str::trim) {
            if line.starts_with("#EXTINF:") {
                label = label_name(line);
            } else if !line.is_empty() && !line.starts_with('#') {
                entries.push((line.to_owned(), label.to_owned()));
            }
        }
        let mut lines = HashMap::<_, Vec<usize>>::new();
        if entries.len() == tracks.len() {
            for (entry, track) in entries.into_iter().zip(tracks) {
                lines.entry(entry).or_default().push(self.ids[&track.id]);
            }
        }
        for songs in lines.values_mut() {
            songs.sort_unstable();
            songs.dedup();
        }
        lines
    }

    /// Keep the songs `also` allows, unless it allows none of them.
    fn narrow(&self, found: &mut Vec<usize>, also: impl Fn(&CurrentSong) -> bool) {
        if found.len() > 1 && found.iter().any(|index| also(&self.songs[*index])) {
            found.retain(|index| also(&self.songs[*index]));
        }
    }

    fn find(
        &mut self,
        entry: &crate::portable_playlist::PortableTrack,
        link: Option<&EntryLink>,
        files: &mut LibraryFiles,
    ) -> Result<Pick> {
        let track = entry.to_track();
        let details = song_details(entry);
        let keys = recording_keys(entry);
        let conflict = || {
            format!(
                "\"{} - {}\" names one song by its file, link or code and another one by the rest",
                track.artist, track.title
            )
        };
        let mut evidence = keys
            .iter()
            .filter_map(|key| self.keys.get(key))
            .chain(link.and_then(|link| {
                self.links
                    .get(&link.text)
                    .or_else(|| self.links.get(&link_mark(&link.text)))
            }))
            .collect::<Vec<_>>();
        // The songs all of them agree on, starting with the fewest. All lists are in ascending order.
        evidence.sort_by_key(|songs| songs.len());
        let mut evidence = evidence.into_iter();
        let mut found = evidence.next().cloned().unwrap_or_default();
        for songs in evidence {
            found.retain(|index| songs.binary_search(index).is_ok());
            if found.is_empty() {
                return Err(conflict());
            }
        }
        if let Some(file) = link.filter(|link| link.is_file) {
            if let Some(songs) = self.links.get(&file.text) {
                if songs
                    .iter()
                    .all(|index| self.songs[*index].evidence.other_recording(&keys))
                {
                    return Err(conflict());
                }
            } else if let Some(known) = files.track(&file.text)? {
                let own = SongEvidence::of(&known);
                if own.other_recording(&keys)
                    || !found.is_empty()
                        && !self
                            .ids
                            .get(&known.id)
                            .is_some_and(|index| found.contains(index))
                        && !keys.iter().any(|key| own.keys.contains(key))
                {
                    return Err(conflict());
                }
                return Ok(self.known(known));
            }
        }
        let new = NewSong {
            track,
            keys,
            link: link.map(|link| NewLink::new(link.text.clone(), link.exists)),
        };
        if !found.is_empty() {
            found.retain(|index| {
                let evidence = &self.songs[*index].evidence;
                !evidence.other_recording(&new.keys) && !evidence.only_shares_a_code(&new)
            });
            if found.is_empty() {
                return Ok(Pick::New(Box::new(new)));
            }
            if found.len() > 1 {
                if let Some(names) = self.names.get(&new.track.id) {
                    if found.iter().any(|index| names.binary_search(index).is_ok()) {
                        found.retain(|index| names.binary_search(index).is_ok());
                    }
                }
            }
            self.narrow(&mut found, |song| song.details == details);
            return Ok(self.pick(found));
        }
        let says_nothing = new.keys.is_empty() && new.link.is_none();
        let by_names = (new.track.id.clone(), details);
        if says_nothing {
            if let Some(set) = self.by_names.get(&by_names) {
                return Ok(Pick::Current(*set));
            }
        }
        // No song here has the link of the entry, so one with another link or page on that host is another song. That
        // leaves few of a long list of one name to compare.
        let mut found = match new.link.as_ref().filter(|link| link.exists) {
            Some(link) => self
                .unlinked
                .get(&new.track.id)
                .into_iter()
                .flatten()
                .filter(|(host, _)| host.is_none() || **host != link.host)
                .flat_map(|(_, songs)| songs)
                .copied()
                .collect::<Vec<_>>(),
            None => self.names.get(&new.track.id).cloned().unwrap_or_default(),
        };
        found.retain(|index| !self.songs[*index].evidence.contradicts(&new));
        found.sort_unstable();
        if found.is_empty() {
            return Ok(Pick::New(Box::new(new)));
        }
        self.narrow(&mut found, |song| song.details == by_names.1);
        // A duration where the song has none is more than Burrata knows, too.
        let only_names = says_nothing
            && (known_duration(&new.track).is_none()
                || found
                    .iter()
                    .any(|index| self.songs[*index].evidence.duration.is_some()));
        let set = self.set(found);
        if !only_names {
            return Ok(Pick::Place(set, Box::new(new)));
        }
        self.by_names.insert(by_names, set);
        Ok(Pick::Current(set))
    }

    /// The songs a line of the plain format can be.
    fn find_line(&self, line: &str, label: Option<&str>) -> Vec<usize> {
        let mut found = self.links.get(line).cloned().unwrap_or_default();
        self.narrow(&mut found, |song| Some(song.label.as_str()) == label);
        found
    }

    /// Hand out the songs. Songs the file cannot tell apart are fine as long as it still lists all of them.
    fn settle(&self, store: &Store, picks: Vec<Pick>) -> Result<Vec<Track>> {
        let mut used = vec![0usize; self.songs.len()];
        let mut alike = std::collections::BTreeMap::<usize, usize>::new();
        let mut placed = std::collections::BTreeMap::<usize, usize>::new();
        for pick in &picks {
            match pick {
                Pick::Current(set) => match self.sets[*set][..] {
                    [song] => used[song] += 1,
                    _ => *alike.entry(*set).or_default() += 1,
                },
                Pick::Place(set, _) => *placed.entry(*set).or_default() += 1,
                Pick::New(_) | Pick::Known(_) => {}
            }
        }
        let unclear = |song: usize| {
            let track = &self.songs[song].track;
            format!(
                "\"{} - {}\" could be more than one song of this playlist",
                track.artist, track.title
            )
        };
        // The songs handed to the entries of each set, in the order of the playlist.
        let mut handed = HashMap::new();
        for (kind, sets) in [alike, placed].into_iter().enumerate() {
            for (set, entries) in sets {
                let mut left = Vec::new();
                for song in &self.sets[set] {
                    for place in self.places[*song].iter().skip(used[*song]) {
                        left.push((*place, *song));
                    }
                }
                let may_be_new = kind == 1;
                if may_be_new && left.is_empty() {
                    continue;
                }
                let one_song = left.iter().all(|(_, song)| *song == left[0].1);
                if left.len() != entries && !(may_be_new && one_song && entries < left.len()) {
                    return Err(unclear(self.sets[set][0]));
                }
                left.sort_unstable();
                left.truncate(entries);
                for (_, song) in &left {
                    used[*song] += 1;
                }
                handed.insert((kind, set), left.into_iter().map(|(_, song)| song));
            }
        }
        let mut songs = Vec::with_capacity(picks.len());
        for pick in picks {
            let song = match &pick {
                Pick::Current(set) if self.sets[*set].len() == 1 => Some(self.sets[*set][0]),
                Pick::Current(set) => handed.get_mut(&(0, *set)).and_then(Iterator::next),
                Pick::Place(set, _) => handed.get_mut(&(1, *set)).and_then(Iterator::next),
                Pick::New(_) | Pick::Known(_) => None,
            };
            songs.push(match (song, pick) {
                (Some(song), _) => Named::Known(self.songs[song].track.clone()),
                (None, Pick::Known(track)) => Named::Known(*track),
                (None, Pick::New(new) | Pick::Place(_, new)) => Named::New(*new),
                (None, Pick::Current(set)) => return Err(unclear(self.sets[set][0])),
            });
        }
        NewNames::name_all(store, &self.ids, songs)
    }
}

/// A song read from a playlist file that is imported.
pub(crate) enum ReadSong {
    /// A registered file.
    Known(Track),
    New(Track),
}

/// Give the new songs of an imported file their ids.
pub(crate) fn name_read_songs(store: &Store, songs: Vec<ReadSong>) -> Result<Vec<Track>> {
    let songs = songs
        .into_iter()
        .map(|song| match song {
            ReadSong::Known(track) => Named::Known(track),
            // The id of a web address is that address.
            ReadSong::New(track) if track.provider != "import" => Named::Known(track),
            ReadSong::New(track) => Named::New(NewSong {
                keys: SongEvidence::of(&track).keys,
                link: host(&track.source_url).map(|_| NewLink::new(track.source_url.clone(), true)),
                track,
            }),
        })
        .collect();
    NewNames::name_all(store, &HashMap::new(), songs)
}

enum Named {
    Known(Track),
    New(NewSong),
}

/// The ids of new songs. They come from the names alone, so a song that says more of itself only gets the id of a
/// song in the library that is known to be the same one, and else an id of its own. Within one file only entries
/// that say the same share an id, because none of them is in the library yet to compare with.
#[derive(Default)]
struct NewNames {
    /// Every id used in this file, with what the first entry of it says about itself.
    taken: HashMap<String, (String, SongEvidence)>,
}

impl NewNames {
    /// All songs of a file at once: those that say most come first, so that the order of the file does not matter.
    fn name_all(
        store: &Store,
        current: &HashMap<String, usize>,
        songs: Vec<Named>,
    ) -> Result<Vec<Track>> {
        let mut names = Self::default();
        let mut tracks = Vec::new();
        tracks.resize_with(songs.len(), || None);
        let mut new = Vec::new();
        for (place, song) in songs.into_iter().enumerate() {
            match song {
                Named::Known(track) => {
                    if !names.taken.contains_key(&track.id) {
                        let evidence = SongEvidence::of(&track);
                        let says = evidence.links.join("\n");
                        names.taken.insert(track.id.clone(), (says, evidence));
                    }
                    tracks[place] = Some(track);
                }
                Named::New(song) => new.push((place, song)),
            }
        }
        new.sort_by_key(|(_, song)| {
            (
                song.keys.is_empty(),
                song.link
                    .as_ref()
                    .map_or(2, |link| usize::from(!link.exists)),
                known_duration(&song.track).is_none(),
            )
        });
        for (place, song) in new {
            tracks[place] = Some(names.name(store, current, song)?);
        }
        Ok(tracks.into_iter().flatten().collect())
    }

    fn name(
        &mut self,
        store: &Store,
        current: &HashMap<String, usize>,
        mut new: NewSong,
    ) -> Result<Track> {
        let keys = new
            .keys
            .iter()
            .map(|(kind, value)| format!("{kind}:{value}"))
            .collect::<Vec<_>>();
        let links = new
            .link
            .iter()
            .map(|link| link.text.clone())
            .collect::<Vec<_>>();
        let says = [&keys[..], &links[..]].concat().join("\n");
        let duration = known_duration(&new.track);
        // Names, a duration or a path to nothing do not tell one recording from all others.
        let told = !keys.is_empty() || new.link.as_ref().is_some_and(|link| link.exists);
        let plain = new.track.id.clone();
        let own = |says: &str| {
            format!(
                "{}:{}",
                new.track.provider,
                digest(format!("{plain}\n{says}").as_bytes())
            )
        };
        let all = if told {
            says.clone()
        } else {
            let seconds = duration.map_or(String::new(), |value| format!("{value:.0}"));
            format!("{says}\nduration:{seconds}")
        };
        // One id for each identifier, so that the same recording is found again by any of them.
        let mut ids = vec![plain.clone()];
        ids.extend(keys.iter().map(|key| own(key)));
        ids.push(own(&all));
        let mut stored = HashMap::new();
        let mut free = None;
        let mut same = None;
        let mut from = 0;
        while same.is_none() && free.is_none() {
            if from == ids.len() {
                ids.push(own(&format!("{all}\n{from}")));
            }
            for track in store.get_tracks(&ids[from..])? {
                stored.insert(track.id.clone(), SongEvidence::of(&track));
            }
            let mut fitting = Vec::new();
            for id in &ids[from..] {
                let kept_apart = *id == plain && current.contains_key(id);
                let fits = if let Some((first, evidence)) = self.taken.get(id) {
                    if told {
                        evidence.is_song_of(&new)
                    } else {
                        evidence.keys.is_empty()
                            && *first == says
                            && match (evidence.duration, duration) {
                                (Some(own), Some(other)) => close_durations(own, other),
                                (own, other) => own.is_none() && other.is_none(),
                            }
                    }
                } else if let Some(evidence) = stored.get(id) {
                    if told {
                        evidence.is_song_of(&new)
                    } else {
                        !kept_apart
                            && duration.is_none_or(|other| {
                                evidence
                                    .duration
                                    .is_some_and(|own| close_durations(own, other))
                            })
                    }
                } else {
                    if free.is_none() && !kept_apart {
                        free = Some(id.clone());
                    }
                    false
                };
                if fits {
                    fitting.push(id.clone());
                }
            }
            // An id made for just such an entry goes before the one all songs of these names begin with.
            same = if told {
                fitting.into_iter().next()
            } else {
                fitting.pop()
            };
            from = ids.len();
        }
        let id = same.or(free).ok_or("A new song got no id")?;
        self.taken.entry(id.clone()).or_insert_with(|| {
            (
                says,
                SongEvidence {
                    keys: new.keys.clone(),
                    links,
                    duration,
                    ..SongEvidence::default()
                },
            )
        });
        if id != plain {
            new.track.provider_id = id[new.track.provider.len() + 1..].to_owned();
            new.track.id = id;
        }
        if let Some(link) = new.link.filter(|link| link.exists) {
            if new.track.source_url != link.text
                && candidate_url(&new.track) != Some(link.text.as_str())
            {
                new.track.provenance["playlistEntryLink"] = serde_json::json!(link.mark);
            }
        }
        Ok(new.track)
    }
}

#[cfg(test)]
fn render_managed_playlist_m3u(
    store: &Store,
    collection_id: &str,
    name: &str,
    tracks: &[Track],
    mirror_directory: &Path,
) -> Result<String> {
    render_managed_playlist_m3u_with_options(
        store,
        collection_id,
        name,
        tracks,
        mirror_directory,
        &crate::playlist_mirror_options::PlaylistMirrorOptions::default(),
    )
}

fn render_managed_playlist_m3u_with_options(
    store: &Store,
    collection_id: &str,
    name: &str,
    tracks: &[Track],
    mirror_directory: &Path,
    mirror_options: &crate::playlist_mirror_options::PlaylistMirrorOptions,
) -> Result<String> {
    let mut input = if collection_id == "favorites" {
        crate::portable_playlist::PlaylistInput {
            id: "favorites".into(),
            name: name.to_owned(),
            folder_ancestry: crate::playlist_hierarchy::folder_ancestry(store, "favorites")?,
            sections: crate::playlist_hierarchy::sections(store, "favorites")?,
            entries: tracks
                .iter()
                .enumerate()
                .map(|(index, track)| crate::portable_playlist::PortableEntry {
                    id: format!("f{}", index + 1),
                    track: crate::portable_playlist::PortableTrack::from_track(track),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    } else {
        portable_playlist_input_for_tracks(store, collection_id, name.to_owned(), tracks)?
    };
    attach_local_resources_at(store, &mut input, tracks, Some(mirror_directory))?;
    render_portable_m3u(
        &input,
        &crate::portable_playlist::PlaylistExportOptions {
            purpose: crate::portable_playlist::PlaylistPurpose::LocalMirror,
            include_media_links: Some(
                mirror_options
                    .include_media_links
                    .unwrap_or(collection_id != "history"),
            ),
            include_ytdlp_search: mirror_options.include_ytdlp_search.unwrap_or(false),
            ..Default::default()
        },
    )
}

/// Write the files of the sections of a playlist, or only the one with the key `only`.
fn write_section_mirrors(
    store: &Store,
    state: &mut SyncState,
    collection_id: &str,
    playlist_name: &str,
    tracks: &[Track],
    playlist_directory: &Path,
    mirror_root: &Path,
    warnings: &mut Vec<String>,
    mirror_options: &crate::playlist_mirror_options::PlaylistMirrorOptions,
    only: Option<&str>,
) -> Result<()> {
    let input = if collection_id == "favorites" {
        crate::portable_playlist::PlaylistInput {
            id: "favorites".into(),
            name: playlist_name.to_owned(),
            folder_ancestry: crate::playlist_hierarchy::folder_ancestry(store, "favorites")?,
            sections: crate::playlist_hierarchy::sections(store, "favorites")?,
            entries: tracks
                .iter()
                .enumerate()
                .map(|(index, track)| crate::portable_playlist::PortableEntry {
                    id: format!("f{}", index + 1),
                    track: crate::portable_playlist::PortableTrack::from_track(track),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    } else {
        portable_playlist_input_for_tracks(store, collection_id, playlist_name.to_owned(), tracks)?
    };
    let sections = input.sections.clone();
    let asset_paths = tracks
        .iter()
        .filter_map(|track| track.local_path.clone())
        .collect::<Vec<_>>();
    let assets = store.registered_asset_paths(&asset_paths)?;
    let active_keys = sections
        .iter()
        .map(|section| format!("section:{collection_id}:{}", section.id))
        .collect::<HashSet<_>>();
    for section in sections {
        let key = format!("section:{collection_id}:{}", section.id);
        if only.is_some_and(|only| only != key) {
            continue;
        }
        let expected_path = playlist_directory
            .join(collection_id)
            .join("Sections")
            .join(format!("{}.m3u8", section.id));
        let prior_path = state.mirror_paths.get(&key).map(PathBuf::from);
        let source_path = prior_path.as_deref().unwrap_or(&expected_path);
        if prior_path.as_deref().is_some_and(|path| !path.exists()) {
            state.paused_mirrors.insert(key.clone());
            state.preserve_mirrors.insert(key.clone());
            warnings.push(format!(
                "Section mirror {} was deleted; it was preserved",
                source_path.display()
            ));
            continue;
        }
        let mut section_input = input.clone();
        section_input.name = format!("{playlist_name} — {}", section.name);
        section_input.sections.retain(|item| item.id == section.id);
        let mut section_tracks = Vec::new();
        let mut section_entries = Vec::new();
        for (entry, track) in input.entries.iter().zip(tracks) {
            if entry.section_id.as_deref() == Some(section.id.as_str()) {
                section_entries.push(entry.clone());
                section_tracks.push(track.clone());
            }
        }
        section_input.entries = section_entries;
        let section_dir = expected_path
            .parent()
            .ok_or("Section mirror path has no directory")?;
        for (entry, track) in section_input.entries.iter_mut().zip(&section_tracks) {
            let local = track
                .local_path
                .as_deref()
                .filter(|path| assets.contains(*path))
                .and_then(|path| fs::canonicalize(path).ok())
                .filter(|path| path.is_file())
                .and_then(|path| relative_path_resource(section_dir, &path).ok());
            entry.resolved_resource = local.or_else(|| {
                track
                    .provenance
                    .get("candidateUrl")
                    .and_then(serde_json::Value::as_str)
                    .filter(|url| url.starts_with("https://") && !url.chars().any(char::is_control))
                    .map(str::to_owned)
            });
        }
        let body = render_portable_m3u(
            &section_input,
            &crate::portable_playlist::PlaylistExportOptions {
                purpose: crate::portable_playlist::PlaylistPurpose::LocalMirror,
                include_media_links: Some(
                    mirror_options
                        .include_media_links
                        .unwrap_or(collection_id != "history"),
                ),
                include_ytdlp_search: mirror_options.include_ytdlp_search.unwrap_or(false),
                ..Default::default()
            },
        )?;
        match fs::read_to_string(source_path) {
            Ok(previous) => {
                let current_hash = digest(previous.as_bytes());
                let Some(baseline) = state.mirror_hashes.get(&key) else {
                    state.paused_mirrors.insert(key.clone());
                    state.preserve_mirrors.insert(key.clone());
                    warnings.push(format!(
                        "Unbound section file {} was preserved",
                        source_path.display()
                    ));
                    continue;
                };
                if current_hash != *baseline {
                    state.paused_mirrors.insert(key.clone());
                    state.preserve_mirrors.insert(key.clone());
                    warnings.push(format!(
                        "Section file {} has external edits and was preserved",
                        source_path.display()
                    ));
                    continue;
                }
                if previous != body {
                    archive_mirror(
                        state,
                        mirror_root,
                        "Sections",
                        &section_mirror_snapshot_key(collection_id, &section.id),
                        &previous,
                    )?;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if state.mirror_hashes.contains_key(&key) {
                    state.paused_mirrors.insert(key.clone());
                    state.preserve_mirrors.insert(key.clone());
                    warnings.push(format!(
                        "Section file {} was deleted and not recreated",
                        source_path.display()
                    ));
                    continue;
                }
            }
            Err(error) => {
                let reason = format!("this section file could not be read ({error})");
                keep_file(state, warnings, &key, source_path, &reason);
                continue;
            }
        }
        if source_path != expected_path {
            // The binding of the earlier place says nothing about a file already at the new one.
            let known = state
                .mirror_hashes
                .get(&key)
                .cloned()
                .into_iter()
                .collect::<Vec<_>>();
            if let Some(reason) = foreign_file(&expected_path, &known, &body) {
                keep_file(state, warnings, &key, &expected_path, &reason);
                continue;
            }
        }
        if let Some(parent) = expected_path.parent() {
            fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        if fs::read_to_string(&expected_path).ok().as_deref() != Some(&body) {
            atomic_write(&expected_path, body.as_bytes())?;
        }
        if source_path != expected_path && source_path.exists() {
            let previous = fs::read_to_string(source_path).unwrap_or_default();
            archive_mirror(
                state,
                mirror_root,
                "Sections",
                &section_mirror_snapshot_key(collection_id, &section.id),
                &previous,
            )?;
            fs::remove_file(source_path).map_err(|error| error.to_string())?;
        }
        state
            .mirror_hashes
            .insert(key.clone(), digest(body.as_bytes()));
        state
            .mirror_paths
            .insert(key, expected_path.to_string_lossy().into_owned());
    }
    if only.is_some() {
        return Ok(());
    }
    let stale_keys = state
        .mirror_paths
        .keys()
        .filter(|key| key.starts_with(&format!("section:{collection_id}:")))
        .filter(|key| !active_keys.contains(*key))
        .cloned()
        .collect::<Vec<_>>();
    for key in stale_keys {
        let Some(path) = state.mirror_paths.get(&key).map(PathBuf::from) else {
            continue;
        };
        if let Ok(contents) = fs::read_to_string(&path) {
            let hash = digest(contents.as_bytes());
            if state
                .mirror_hashes
                .get(&key)
                .is_some_and(|baseline| baseline == &hash)
            {
                archive_mirror(
                    state,
                    mirror_root,
                    "Sections",
                    &key.replace(':', "__"),
                    &contents,
                )?;
                fs::remove_file(&path).map_err(|error| error.to_string())?;
                state.mirror_paths.remove(&key);
                state.mirror_hashes.remove(&key);
            } else {
                warnings.push(format!(
                    "Removed section mirror {} has external edits and was preserved",
                    path.display()
                ));
            }
        } else {
            state.mirror_paths.remove(&key);
            state.mirror_hashes.remove(&key);
        }
    }
    Ok(())
}

fn write_history_mirror(
    store: &Store,
    history: &crate::playback_history::PlaybackHistory,
    dir: &Path,
    state: &mut SyncState,
    warnings: &mut Vec<String>,
    mirror_options: &crate::playlist_mirror_options::PlaylistMirrorOptions,
) -> Result<()> {
    let key = "history";
    let relative_dir = mirror_relative_directory(store, state, "history", &[])?;
    let options = get_history_mirror_options(store)?;
    let input = history_playlist_input(history, options.recent_days)?;
    let documents =
        history_mirror_documents_with_options(&input, options.recent_days, mirror_options)?;
    if documents.len() > 1 {
        let active = documents
            .iter()
            .map(|document| document.key.clone())
            .collect::<HashSet<_>>();
        for document in &documents {
            if !write_history_document(state, dir, &relative_dir, document, warnings)? {
                state.paused_mirrors.insert(key.to_owned());
            }
        }
        let stale = state
            .mirror_paths
            .keys()
            .filter(|candidate| *candidate == key || candidate.starts_with("history:"))
            .filter(|candidate| !active.contains(*candidate))
            .cloned()
            .collect::<Vec<_>>();
        for stale_key in stale {
            let Some(stale_path) = state.mirror_paths.get(&stale_key).map(PathBuf::from) else {
                continue;
            };
            if let Ok(contents) = fs::read_to_string(&stale_path) {
                let hash = digest(contents.as_bytes());
                if state
                    .mirror_hashes
                    .get(&stale_key)
                    .is_some_and(|baseline| baseline == &hash)
                {
                    archive_mirror(
                        state,
                        dir,
                        "History",
                        &stale_key.replace(':', "__"),
                        &contents,
                    )?;
                    fs::remove_file(&stale_path).map_err(|error| error.to_string())?;
                    state.mirror_paths.remove(&stale_key);
                    state.mirror_hashes.remove(&stale_key);
                } else {
                    warnings.push(format!(
                        "Stale history file {} has external edits and was preserved",
                        stale_path.display()
                    ));
                    state.paused_mirrors.insert(key.to_owned());
                }
            }
        }
        return Ok(());
    }
    let document = documents.first().ok_or("History mirror has no entries")?;
    let key = document.key.as_str();
    let path = dir.join(relative_dir).join(&document.relative_path);
    let prior_path = state.mirror_paths.get(key).map(PathBuf::from);
    let source_path = prior_path.as_deref().unwrap_or(&path);
    if prior_path.as_deref().is_some_and(|prior| !prior.exists()) {
        state.paused_mirrors.insert(key.to_owned());
        state.preserve_mirrors.insert(key.to_owned());
        warnings.push("Listening History mirror was deleted; synchronization is paused until explicitly resumed".into());
        return Ok(());
    }
    let body = document.body.as_str();
    match fs::read_to_string(source_path) {
        Ok(previous) => {
            let current_hash = digest(previous.as_bytes());
            let baseline = state.mirror_hashes.get(key);
            if baseline.map_or(true, |baseline| baseline != &current_hash)
                && current_hash != digest(body.as_bytes())
            {
                state.paused_mirrors.insert(key.to_owned());
                state.preserve_mirrors.insert(key.to_owned());
                warnings.push("Listening History mirror has external edits; it was preserved and writes are paused".into());
                return Ok(());
            }
            if source_path != path && path.exists() {
                let target = fs::read_to_string(&path).unwrap_or_default();
                if state
                    .mirror_hashes
                    .get(key)
                    .map_or(true, |hash| digest(target.as_bytes()) != *hash)
                {
                    state.paused_mirrors.insert(key.to_owned());
                    state.preserve_mirrors.insert(key.to_owned());
                    warnings.push("Listening History hierarchy destination already contains an unbound file; it was preserved".into());
                    return Ok(());
                }
            }
            if previous != body {
                archive_mirror(state, dir, "History", key, &previous)?;
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if state.mirror_hashes.contains_key(key) {
                state.paused_mirrors.insert(key.to_owned());
                state.preserve_mirrors.insert(key.to_owned());
                warnings.push("Listening History mirror was deleted; synchronization is paused until explicitly resumed".into());
                return Ok(());
            }
        }
        Err(error) => {
            let reason = format!("this file could not be read ({error})");
            keep_file(state, warnings, key, source_path, &reason);
            return Ok(());
        }
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    if fs::read_to_string(&path).ok().as_deref() != Some(&body) {
        atomic_write(&path, body.as_bytes())?;
    }
    if source_path != path && source_path.exists() {
        archive_mirror(
            state,
            dir,
            "History",
            key,
            &fs::read_to_string(source_path).unwrap_or_default(),
        )?;
        fs::remove_file(source_path)
            .map_err(|error| format!("Cannot retire prior history mirror: {error}"))?;
    }
    state
        .mirror_hashes
        .insert(key.to_owned(), digest(body.as_bytes()));
    state
        .mirror_paths
        .insert(key.to_owned(), path.to_string_lossy().into_owned());
    Ok(())
}

fn write_history_document(
    state: &mut SyncState,
    dir: &Path,
    relative_dir: &Path,
    document: &HistoryMirrorDocument,
    warnings: &mut Vec<String>,
) -> Result<bool> {
    let path = dir.join(relative_dir).join(&document.relative_path);
    let prior_path = state.mirror_paths.get(&document.key).map(PathBuf::from);
    let source_path = prior_path.as_deref().unwrap_or(&path);
    if prior_path.as_deref().is_some_and(|prior| !prior.exists()) {
        warnings.push(format!(
            "{} was deleted; its history mirror was preserved",
            source_path.display()
        ));
        return Ok(false);
    }
    match fs::read_to_string(source_path) {
        Ok(previous) => {
            let hash = digest(previous.as_bytes());
            if !state
                .mirror_hashes
                .get(&document.key)
                .is_some_and(|baseline| baseline == &hash)
            {
                warnings.push(format!(
                    "History file {} has external edits and was preserved",
                    source_path.display()
                ));
                return Ok(false);
            }
            if source_path != path
                && path.exists()
                && fs::read_to_string(&path).ok().as_deref() != Some(&document.body)
            {
                warnings.push(format!(
                    "History destination {} already contains an unbound file and was preserved",
                    path.display()
                ));
                return Ok(false);
            }
            if previous != document.body {
                archive_mirror(
                    state,
                    dir,
                    "History",
                    &document.key.replace(':', "__"),
                    &previous,
                )?;
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if state.mirror_hashes.contains_key(&document.key) {
                warnings.push(format!(
                    "{} was deleted; synchronization is paused until explicitly resumed",
                    path.display()
                ));
                return Ok(false);
            }
        }
        Err(error) => {
            warnings.push(format!(
                "History file {} could not be read and was preserved: {error}",
                source_path.display()
            ));
            return Ok(false);
        }
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    if fs::read_to_string(&path).ok().as_deref() != Some(&document.body) {
        atomic_write(&path, document.body.as_bytes())?;
    }
    if source_path != path && source_path.exists() {
        let previous = fs::read_to_string(source_path).unwrap_or_default();
        archive_mirror(
            state,
            dir,
            "History",
            &document.key.replace(':', "__"),
            &previous,
        )?;
        fs::remove_file(source_path).map_err(|error| error.to_string())?;
    }
    state
        .mirror_hashes
        .insert(document.key.clone(), digest(document.body.as_bytes()));
    state
        .mirror_paths
        .insert(document.key.clone(), path.to_string_lossy().into_owned());
    Ok(true)
}

fn render_m3u(tracks: &[Track], _music_root: &str) -> String {
    let mut out = String::from("#EXTM3U\n");
    for track in tracks {
        out.push_str(&format!(
            "#EXTINF:{},{} - {}{}\n",
            track
                .duration_seconds
                .map(|n| n.round() as i64)
                .unwrap_or(-1),
            track.artist,
            track.title,
            track
                .version
                .as_deref()
                .map(|v| format!(" ({v})"))
                .unwrap_or_default()
        ));
        let local = track.local_path.as_deref().or_else(|| {
            track
                .provenance
                .get("localPath")
                .and_then(serde_json::Value::as_str)
        });
        let entry = local.map(str::to_owned).unwrap_or_else(|| {
            let saved_entry = track
                .provenance
                .get("playlistEntry")
                .and_then(serde_json::Value::as_str);
            if let Some(raw) = saved_entry.filter(|entry| !entry.contains("://")) {
                return raw.to_owned();
            }
            let candidate_url = track
                .provenance
                .get("candidateUrl")
                .and_then(serde_json::Value::as_str)
                .or(saved_entry)
                .unwrap_or(&track.source_url);
            let known_stream = url::Url::parse(candidate_url).ok().is_some_and(|url| {
                matches!(
                    url.host_str(),
                    Some(
                        "youtube.com"
                            | "www.youtube.com"
                            | "youtu.be"
                            | "soundcloud.com"
                            | "www.soundcloud.com"
                    )
                )
            });
            if known_stream {
                candidate_url.to_owned()
            } else if let Some(raw) = saved_entry.filter(|entry| entry.contains("://")) {
                raw.to_owned()
            } else {
                let version = track
                    .version
                    .as_deref()
                    .map(|value| format!(" {value}"))
                    .unwrap_or_default();
                format!(
                    "ytdl://ytsearch1:{} {}{} mix",
                    track.artist, track.title, version
                )
            }
        });
        out.push_str(&entry);
        out.push('\n');
    }
    out
}

fn render_named_m3u(name: &str, tracks: &[Track], music_root: &str) -> String {
    render_m3u(tracks, music_root).replacen(
        "#EXTM3U\n",
        &format!("#EXTM3U\n#BURRATA-MIRROR\n#PLAYLIST:{name}\n"),
        1,
    )
}

fn playlist_title(text: &str) -> Option<String> {
    text.lines().map(str::trim).find_map(|line| {
        line.strip_prefix("#PLAYLIST:")
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
    })
}
const CHANGED_WHILE_WRITING: &str = "it was changed while Burrata was writing it";
/// Follows a mirror's file name while the file waits beside its successor. Not a playlist by its name.
const DISPLACED: &str = ".displaced-";

#[cfg(test)]
thread_local! {
    // A writer runs after verification, just before the exclusive open on a volume without links.
    static BEFORE_COPY: std::cell::RefCell<Option<Box<dyn FnOnce(&Path)>>> = Default::default();
}

fn place(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    let hook = BEFORE_COPY.with(|slot| slot.borrow_mut().take());
    #[cfg(test)]
    let link = if hook.is_some() {
        Err(std::io::ErrorKind::Unsupported.into())
    } else {
        fs::hard_link(from, to)
    };
    #[cfg(not(test))]
    let link = fs::hard_link(from, to);
    match link {
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Err(e),
        Err(_) => {}
    }
    let mut input = fs::File::open(from)?;
    #[cfg(test)]
    if let Some(hook) = hook {
        hook(to);
    }
    // Even on a short write, never unlink the destination: another writer may already own it.
    let mut output = fs::File::create_new(to)?;
    std::io::copy(&mut input, &mut output)?;
    output.sync_all()
}

const HOLD_DAY: i64 = 86_400_000;

#[derive(Serialize, Deserialize)]
struct Receipt {
    revision: String,
    published_ms: i64,
    external: bool,
}

fn record_hold(slot: &Path, revision: String, external: bool) -> std::io::Result<()> {
    let receipt = Receipt {
        revision,
        published_ms: chrono::Utc::now().timestamp_millis(),
        external,
    };
    let mut file = fs::File::create_new(slot.join("receipt"))?;
    file.write_all(&serde_json::to_vec(&receipt).map_err(std::io::Error::other)?)?;
    file.sync_all()
}

/// One index per pass. Only directories reserved by this publisher contain our temporary files.
/// Neither the original inode nor its temporary successor has a playlist extension.
struct Publications {
    dir: PathBuf,
    slots: HashMap<String, Vec<PathBuf>>,
    legacy: HashMap<PathBuf, HashMap<String, Vec<PathBuf>>>,
    evictable: HashMap<String, (PathBuf, String)>,
    limit: usize,
}

impl Publications {
    fn new(root: &Path, limit: usize) -> std::io::Result<Self> {
        let dir = root.join(".burrata-holds");
        if dir.is_symlink() {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        let mut slots = HashMap::<String, Vec<PathBuf>>::new();
        match fs::read_dir(&dir) {
            Ok(entries) => {
                for entry in entries {
                    let entry = entry?;
                    let name = entry.file_name();
                    if let Some((id, token)) = name.to_string_lossy().rsplit_once('.') {
                        if uuid::Uuid::parse_str(token).is_ok() && entry.file_type()?.is_dir() {
                            slots.entry(id.to_owned()).or_default().push(entry.path());
                        }
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        Ok(Self {
            dir,
            slots,
            legacy: HashMap::new(),
            evictable: HashMap::new(),
            limit,
        })
    }

    fn reserve(&mut self, id: &str) -> std::io::Result<PathBuf> {
        let slots = self.slots.entry(id.to_owned()).or_default();
        // Never evict a young original to make room for another rewrite.
        if slots.len() >= self.limit {
            if let Some((slot, revision)) = self.evictable.remove(id) {
                Self::retire(&slot, &revision)?;
                slots.retain(|other| other != &slot);
            }
            if slots.len() >= self.limit {
                return Err(std::io::ErrorKind::WouldBlock.into());
            }
        }
        self.new_slot(id)
    }

    fn new_slot(&mut self, id: &str) -> std::io::Result<PathBuf> {
        fs::create_dir_all(&self.dir)?;
        let slot = self.dir.join(format!("{id}.{}", uuid::Uuid::new_v4()));
        if slot.parent() != Some(self.dir.as_path()) {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        fs::create_dir(&slot)?;
        self.slots
            .entry(id.to_owned())
            .or_default()
            .push(slot.clone());
        Ok(slot)
    }

    /// The only rename is into a fresh private directory. A missing successor retires a moved mirror.
    fn publish(
        &mut self,
        id: &str,
        path: &Path,
        body: Option<&[u8]>,
        known: &[String],
    ) -> std::io::Result<()> {
        let slot = self.reserve(id)?;
        let held = slot.join("original");
        let temp = slot.join("writing");
        if let Some(bytes) = body {
            let mut file = fs::File::create_new(&temp)?;
            file.write_all(bytes)?;
            file.sync_all()?;
        }
        let revision = match fs::rename(path, &held) {
            Ok(()) => {
                let bytes = fs::read(&held)?;
                let revision = digest(&bytes);
                if Some(bytes.as_slice()) != body && !known.contains(&revision) {
                    place(&held, path)?;
                    return Err(std::io::ErrorKind::AlreadyExists.into());
                }
                Some(revision)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        if body.is_some() {
            place(&temp, path)?;
            let _ = fs::remove_file(temp);
        }
        if let Some(revision) = revision {
            record_hold(&slot, revision, false)?;
        } else {
            fs::remove_dir(slot)?;
            self.slots.get_mut(id).unwrap().pop();
        }
        Ok(())
    }

    fn recover(&mut self, state: &mut SyncState, id: &str, path: &Path) -> std::io::Result<()> {
        // Earlier versions left displaced files beside the mirror. Never guess ownership of unrelated .tmp files.
        if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
            let index = self.legacy.entry(parent.to_owned()).or_insert_with(|| {
                let mut index = HashMap::<String, Vec<PathBuf>>::new();
                if let Ok(entries) = fs::read_dir(parent) {
                    for entry in entries.flatten() {
                        if let Some((name, token)) =
                            entry.file_name().to_string_lossy().split_once(DISPLACED)
                        {
                            if uuid::Uuid::parse_str(token).is_ok()
                                && entry.file_type().is_ok_and(|t| t.is_file())
                            {
                                index.entry(name.to_owned()).or_default().push(entry.path());
                            }
                        }
                    }
                }
                index
            });
            for old in index
                .remove(name.to_string_lossy().as_ref())
                .unwrap_or_default()
            {
                // Moving an existing original adds no new version. Recover even at capacity.
                let slot = self.new_slot(id)?;
                fs::rename(old, slot.join("original"))?;
            }
        }
        let Some(slots) = self.slots.get_mut(id) else {
            return Ok(());
        };
        slots.sort_by_cached_key(|slot| {
            std::cmp::Reverse(
                fs::metadata(slot.join("original"))
                    .and_then(|m| m.modified())
                    .ok(),
            )
        });
        let now = chrono::Utc::now().timestamp_millis();
        let mut expired = Vec::new();
        for slot in slots.iter() {
            let temp = slot.join("writing");
            let held = slot.join("original");
            let record = slot.join("receipt");
            if !held.try_exists()? {
                let _ = fs::remove_file(temp);
                let _ = fs::remove_file(record);
                fs::remove_dir(slot)?;
                continue;
            }
            let receipt = fs::read(&record)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Receipt>(&bytes).ok());
            if receipt.is_none() && !path.try_exists()? {
                place(&held, path)?;
            }
            let _ = fs::remove_file(temp);
            let bytes = fs::read(&held)?;
            let revision = digest(&bytes);
            if let Some(receipt) = receipt.filter(|r| r.revision == revision) {
                if now.saturating_sub(receipt.published_ms) > HOLD_DAY {
                    if receipt.external {
                        expired.push((receipt.published_ms, slot.clone(), revision));
                    } else {
                        Self::retire(slot, &revision)?;
                    }
                }
                continue;
            }
            // Keep the raw external version, even for malformed text. Also expose readable versions in history.
            if let Ok(text) = std::str::from_utf8(&bytes) {
                snapshot_mirror(state, id, text);
            }
            if record.try_exists()? {
                fs::remove_file(record)?;
            }
            record_hold(slot, revision, true)?;
        }
        slots.retain(|slot| slot.exists());
        expired.sort();
        for (_, slot, revision) in expired {
            if slots.len() <= self.limit {
                // Keep the oldest external version until a publication actually needs its space.
                self.evictable.insert(id.to_owned(), (slot, revision));
                break;
            }
            Self::retire(&slot, &revision)?;
            slots.retain(|other| other != &slot);
        }
        Ok(())
    }

    fn retire(slot: &Path, revision: &str) -> std::io::Result<()> {
        let held = slot.join("original");
        if digest(&fs::read(&held)?) != revision {
            return Err(std::io::ErrorKind::WouldBlock.into());
        }
        fs::remove_file(held)?;
        fs::remove_file(slot.join("receipt"))?;
        fs::remove_dir(slot)
    }
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let temp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result.map_err(|e| format!("Cannot write playlist {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{Candidate, LocalAsset, Track};

    #[test]
    fn immutable_mirror_snapshots_are_stored_once_and_expand_for_readers() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("library.sqlite")).unwrap();
        let mut state = SyncState::default();
        state.mirror_snapshots.insert(
            "playlist-a".into(),
            vec![SourceSnapshot {
                revision: "revision-a".into(),
                captured_at: "2026-10-28T00:00:00Z".into(),
                contents: "#EXTM3U\n".repeat(1000),
            }],
        );
        persist_state(&store, &state).unwrap();
        let raw = store
            .get_json_preference("playlistSync.v1")
            .unwrap()
            .unwrap();
        assert!(raw.get("mirrorSnapshots").is_none());
        assert!(raw["mirrorSnapshotRefs"]["playlist-a"][0]["key"].is_string());
        let portable = store.playlist_sync_state().unwrap().unwrap();
        assert_eq!(
            portable["mirrorSnapshots"]["playlist-a"][0]["contents"],
            state.mirror_snapshots["playlist-a"][0].contents
        );
        assert!(portable.get("mirrorSnapshotRefs").is_none());
        persist_state(&store, &state).unwrap();
        assert_eq!(
            read_state(&store).unwrap().mirror_snapshots["playlist-a"].len(),
            1
        );
    }

    fn incremental_fixture() -> (tempfile::TempDir, Store, Settings, String, String) {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("Music");
        fs::create_dir_all(&music).unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("library.sqlite")).unwrap();
        let a = store.create_collection("First").unwrap().id;
        let b = store.create_collection("Second").unwrap().id;
        for id in [&a, &b] {
            let track = Track {
                id: format!("local:track-{id}"),
                provider_id: format!("track-{id}"),
                title: "Track".into(),
                artist: "Artist".into(),
                provider: "local".into(),
                ..Default::default()
            };
            store.save_track(&track).unwrap();
            store.add_to_collection(id, &[track]).unwrap();
        }
        let settings = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            playlist_mirroring_enabled: true,
            ..Default::default()
        };
        for _ in 0..4 {
            sync_playlists(&store, &settings).unwrap();
        }
        (dir, store, settings, a, b)
    }

    #[test]
    fn mirrors_wait_for_the_first_device_sync_rebuild() {
        let (dir, receiver, settings, _, _) = incremental_fixture();
        let sender = crate::storage_open::open_store(&dir.path().join("sender.sqlite")).unwrap();
        let id = sender.create_collection("Incoming").unwrap().id;
        let song = Track {
            id: "fixture:one".into(),
            provider: "fixture".into(),
            provider_id: "one".into(),
            artist: "Artist".into(),
            title: "One".into(),
            ..Default::default()
        };
        sender
            .replace_playlist_entries(&id, &[song.clone(), song])
            .unwrap();
        sender.sync_collect().unwrap();
        let categories = vec!["library".to_owned()];
        let peer = sender.sync_device_id().unwrap();
        let (ops, _) = sender
            .sync_ops_for(&receiver.sync_vv().unwrap(), &categories, 500)
            .unwrap();
        let (entries, header): (Vec<_>, Vec<_>) =
            ops.into_iter().partition(|op| op.kind == "playlist_entry");
        assert_eq!(entries.len(), 2);
        receiver
            .sync_apply_page(&peer, true, &header, &categories, true, true)
            .unwrap();
        let update = PortablePlaylistImportOptions {
            mode: PortablePlaylistImportMode::Update,
            target_collection_id: Some(id.clone()),
            ..Default::default()
        };
        for page in [&[][..], entries.as_slice()] {
            receiver
                .sync_apply_page(&peer, true, page, &categories, false, true)
                .unwrap();
            force_sync(&receiver, &settings);
            assert!(!read_state(&receiver)
                .unwrap()
                .mirror_paths
                .contains_key(&id));
            assert!(export_playlist_path(&receiver, &settings, &id).is_err());
            assert!(portable_import_target(&receiver, &update).is_err());
            assert!(receiver.list_playlist_occurrences(&id).unwrap().is_empty());
        }
        assert!(receiver.sync_finish_pages(Some(&peer)).unwrap());
        force_sync(&receiver, &settings);
        assert!(!read_state(&receiver)
            .unwrap()
            .mirror_paths
            .contains_key(&id));
        receiver.sync_retry_unmaterialized().unwrap();
        sync_playlists(&receiver, &settings).unwrap();
        assert_eq!(
            portable_import_target(&receiver, &update)
                .unwrap()
                .unwrap()
                .1,
            2
        );
        let body = fs::read_to_string(&read_state(&receiver).unwrap().mirror_paths[&id]).unwrap();
        assert_eq!(
            crate::portable_playlist::parse(&body)
                .unwrap()
                .entries
                .len(),
            2
        );
    }

    #[test]
    fn incremental_journal_ignores_bookmarks_and_unrelated_catalog_cache() {
        let (_dir, store, _settings, a, b) = incremental_fixture();
        let generation = store.playlist_sync_generation().unwrap();
        store
            .set_json_preference(
                "nativePlaybackSession.v1",
                &serde_json::json!({"position":42}),
            )
            .unwrap();
        store
            .cache_track(&Track {
                id: "fixture:unrelated".into(),
                provider_id: "unrelated".into(),
                provider: "fixture".into(),
                title: "Unrelated".into(),
                artist: "Artist".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(store.playlist_sync_generation().unwrap(), generation);
        let a_before = store.playlist_mirror_revision(&a).unwrap();
        let b_before = store.playlist_mirror_revision(&b).unwrap();
        store.rename_collection(&a, "Changed").unwrap();
        assert_ne!(store.playlist_mirror_revision(&a).unwrap(), a_before);
        assert_eq!(store.playlist_mirror_revision(&b).unwrap(), b_before);
    }

    #[test]
    fn runtime_sync_does_not_expand_archived_snapshot_bodies() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("library.sqlite")).unwrap();
        let mut state = SyncState::default();
        state.mirror_snapshots.insert(
            "playlist".into(),
            vec![SourceSnapshot {
                revision: "first".into(),
                captured_at: "2026-10-28T00:00:00Z".into(),
                contents: "#EXTM3U\n".repeat(1000),
            }],
        );
        persist_state(&store, &state).unwrap();
        let mut light = read_runtime_state(&store).unwrap();
        assert!(light.mirror_snapshots.is_empty());
        assert_eq!(light.mirror_snapshot_refs["playlist"].len(), 1);
        // Saving a runtime mutation retains the original immutable body.
        light
            .mirror_hashes
            .insert("playlist".into(), "changed".into());
        persist_state(&store, &light).unwrap();
        assert_eq!(
            read_state(&store).unwrap().mirror_snapshots["playlist"][0].contents,
            "#EXTM3U\n".repeat(1000)
        );
        // References written by the earlier build migrate without loading bodies.
        let mut raw = store
            .get_json_preference("playlistSync.v1")
            .unwrap()
            .unwrap();
        let key = raw["mirrorSnapshotRefs"]["playlist"][0]["key"].clone();
        raw["mirrorSnapshotRefs"]["playlist"][0] = key;
        store.set_json_preference("playlistSync.v1", &raw).unwrap();
        let migrated = read_runtime_state(&store).unwrap();
        assert_eq!(
            migrated.mirror_snapshot_refs["playlist"][0].revision,
            "first"
        );
        assert!(migrated.mirror_snapshots.is_empty());
    }

    #[test]
    fn incremental_failed_pass_discards_partial_cache_before_retry() {
        let (_dir, store, settings, _, _) = incremental_fixture();
        assert!(!store
            .playlist_incremental
            .lock()
            .unwrap()
            .mirrors
            .is_empty());
        let root = Path::new(&settings.music_directory).join("Playlists");
        fs::rename(&root, root.with_extension("saved")).unwrap();
        fs::write(&root, b"not a directory").unwrap();
        assert!(sync_playlists(&store, &settings).is_err());
        let cache = store.playlist_incremental.lock().unwrap();
        assert!(cache.pass.is_none());
        assert!(cache.mirrors.is_empty());
    }

    #[test]
    fn a_long_history_is_exported_as_several_importable_files() {
        let options = crate::portable_playlist::PlaylistExportOptions {
            purpose: crate::portable_playlist::PlaylistPurpose::History,
            ..Default::default()
        };
        let plays = |count: usize| crate::portable_playlist::PlaylistInput {
            id: "history".into(),
            name: "Listening History".into(),
            // Newest first, as the history lists them.
            entries: (0..count)
                .rev()
                .map(|play| crate::portable_playlist::PortableEntry {
                    id: format!("h-{play}"),
                    track: crate::portable_playlist::PortableTrack {
                        title: format!("Song {play} {}", "x".repeat(300)),
                        ..Default::default()
                    },
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let titles = |count: usize| {
            let files = history_export_files(plays(count), &options).unwrap();
            files
                .iter()
                .map(|(_, text)| {
                    assert!(text.len() as u64 <= MAX_BYTES);
                    let parsed = crate::portable_playlist::parse(text).unwrap();
                    let numbers = parsed.entries.iter().map(|entry| {
                        entry
                            .track
                            .title
                            .split(' ')
                            .nth(1)
                            .unwrap()
                            .parse::<usize>()
                            .unwrap()
                    });
                    (parsed.name.clone(), numbers.collect::<Vec<_>>())
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(titles(3), [("Listening History".to_owned(), vec![2, 1, 0])]);
        let files = titles(6_000);
        assert!(files.len() > 1);
        assert_eq!(
            files[0].0,
            format!("Listening History 1 of {}", files.len())
        );
        let all = files
            .iter()
            .flat_map(|(_, plays)| plays.clone())
            .collect::<Vec<_>>();
        assert_eq!(all, (0..6_000).rev().collect::<Vec<_>>());
        // Plays during the export are left out: the files still belong together.
        let snapshot = history_snapshot(&plays(6_000).entries);
        let part = |file: usize| HistoryExportPart {
            file: Some(file),
            snapshot: Some(snapshot.clone()),
        };
        let same = history_export_files(plays(6_000), &options).unwrap();
        for newer in [1, 2_500, 9_000] {
            for (index, file) in same.iter().enumerate() {
                let input = plays(6_000 + newer);
                assert_eq!(
                    render_history_part(input, &options, part(index + 1)).unwrap(),
                    file.1
                );
            }
        }
        // An older play from another device, a deleted play and a missing mark are no such case.
        let mut synced = plays(6_000);
        let mut older = synced.entries[10].clone();
        older.id = "h-other".into();
        synced.entries.insert(4_000, older);
        assert!(render_history_part(synced, &options, part(1)).is_err());
        let mut deleted = plays(6_001);
        deleted.entries.remove(3_000);
        assert!(render_history_part(deleted, &options, part(1)).is_err());
        assert!(render_history_part(plays(5_999), &options, part(1)).is_err());
        assert!(render_history_part(plays(6_000), &options, Default::default()).is_err());
        // A play during the export only touches the newest file.
        let later = titles(6_001);
        assert_eq!(later.len(), files.len());
        assert!(later[1..].iter().zip(&files[1..]).all(|(a, b)| a.1 == b.1));
        // More plays than one file may list.
        let (preview, count) = preview_history_files(plays(10_001), &options).unwrap();
        assert_eq!(preview.entry_count, 10_001);
        assert!(count > 1);
    }

    #[test]
    fn history_export_ids_do_not_shift_when_newer_sessions_arrive() {
        let directory = tempfile::tempdir().unwrap();
        let history = crate::playback_history::PlaybackHistory::open(
            &directory.path().join("history.sqlite"),
        )
        .unwrap();
        let track = Track {
            id: "local:history".into(),
            provider: "local".into(),
            provider_id: "history".into(),
            title: "History".into(),
            artist: "Artist".into(),
            ..Default::default()
        };
        history.record("first", "local", &track, None).unwrap();
        let before = history_playlist_input(&history, None).unwrap();
        let occurrence = before.entries[0]
            .history
            .as_ref()
            .unwrap()
            .occurrence_id
            .clone();
        history.record("second", "local", &track, None).unwrap();
        let after = history_playlist_input(&history, None).unwrap();
        let retained = after
            .entries
            .iter()
            .find(|entry| entry.history.as_ref().unwrap().occurrence_id == occurrence)
            .unwrap();
        assert_eq!(retained.id, before.entries[0].id);
    }

    #[test]
    fn partitioned_history_file_edits_invalidate_the_incremental_stamp() {
        let directory = tempfile::tempdir().unwrap();
        let store =
            crate::storage_open::open_store(&directory.path().join("library.sqlite")).unwrap();
        let path = directory.path().join("2026-09.m3u8");
        fs::write(&path, b"#EXTM3U\n").unwrap();
        let mut state = SyncState::default();
        state.mirror_paths.insert(
            "history:2026-09".into(),
            path.to_string_lossy().into_owned(),
        );
        let before = mirror_stamp(&store, &state, "history", &Settings::default()).unwrap();
        fs::write(&path, b"#EXTM3U\n# User edit\n").unwrap();
        assert_ne!(
            mirror_stamp(&store, &state, "history", &Settings::default()).unwrap(),
            before
        );
        fs::remove_file(&path).unwrap();
        assert_ne!(
            mirror_stamp(&store, &state, "history", &Settings::default()).unwrap(),
            before
        );
    }

    #[test]
    fn incremental_idle_sync_has_no_writes_or_mirror_work() {
        let (_dir, store, settings, _, _) = incremental_fixture();
        let before = store
            .with_backup_connection(|conn| Ok(conn.total_changes()))
            .unwrap();
        let work = store.playlist_incremental.lock().unwrap().mirror_work;
        for _ in 0..3 {
            sync_playlists(&store, &settings).unwrap();
        }
        assert_eq!(
            store
                .with_backup_connection(|conn| Ok(conn.total_changes()))
                .unwrap(),
            before
        );
        let cache = store.playlist_incremental.lock().unwrap();
        assert_eq!(cache.mirror_work, work);
        assert!(cache.noops >= 3);
    }

    #[test]
    fn incremental_rename_only_renders_affected_playlist_and_detects_external_edits() {
        let (_dir, store, settings, a, b) = incremental_fixture();
        let before = store.playlist_incremental.lock().unwrap().mirror_work;
        let b_path = read_state(&store).unwrap().mirror_paths[&b].clone();
        let b_before = fs::metadata(&b_path).unwrap().modified().unwrap();
        store.rename_collection(&a, "Renamed").unwrap();
        sync_playlists(&store, &settings).unwrap();
        assert_eq!(
            store.playlist_incremental.lock().unwrap().mirror_work - before,
            1
        );
        assert_eq!(fs::metadata(&b_path).unwrap().modified().unwrap(), b_before);
        let body = fs::read_to_string(&b_path).unwrap();
        fs::write(&b_path, body.replace("Second", "External edit")).unwrap();
        sync_playlists(&store, &settings).unwrap();
        assert_eq!(
            store
                .list_collections()
                .unwrap()
                .into_iter()
                .find(|c| c.id == b)
                .unwrap()
                .name,
            "External edit"
        );
    }

    fn restored_sync_state() -> serde_json::Value {
        serde_json::json!({
            "sources": {},
            "mirrorHashes": {},
            "mirrorPaths": {},
            "mirrorSnapshots": {},
            "protectedCopies": {},
            "writesPaused": true,
            "backupProjection": {
                "schemaVersion": 1,
                "writesPaused": true,
                "sources": [{"bindingId":"b-123456789012345678901234","relinkHint":{"basename":"mix.m3u8"},"snapshots":[]}],
                "mirrors": [],
                "sectionMirrors": [],
                "protectedCopies": []
            }
        })
    }

    fn restored_history_mirror_state(hash: &str, basename: &str) -> serde_json::Value {
        let mut state = restored_sync_state();
        state["backupProjection"]["mirrors"] = serde_json::json!([{
            "collectionId": "history",
            "hash": hash,
            "relinkHint": {"basename": basename},
            "snapshots": []
        }]);
        state
    }

    #[test]
    fn excluded_mirrors_freeze_collection_favorites_and_history_files_and_state() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let history =
            crate::playback_history::PlaybackHistory::open(&dir.path().join("history.sqlite"))
                .unwrap();
        let music = dir.path().join("Music");
        let settings = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            ..Settings::default()
        };
        let collection = store.create_collection("Policy fixture").unwrap();
        let track = Track {
            id: "fixture:policy-fixture-track".into(),
            provider: "fixture".into(),
            provider_id: "policy-fixture-track".into(),
            title: "Policy fixture track".into(),
            artist: "Qualification artist".into(),
            ..Track::default()
        };
        store
            .replace_playlist_entries(&collection.id, &[track.clone()])
            .unwrap();
        history
            .record("policy-fixture-session", "fixture", &track, None)
            .unwrap();

        let mut state = SyncState::default();
        let mut warnings = Vec::new();
        write_mirrors(&store, &settings, &mut state, &mut warnings, Some(&history)).unwrap();
        let collection_path = PathBuf::from(&state.mirror_paths[&collection.id]);
        let favorites_path = PathBuf::from(&state.mirror_paths["favorites"]);
        let history_path = PathBuf::from(&state.mirror_paths["history"]);
        let files = [collection_path, favorites_path, history_path];
        let edited = files
            .iter()
            .map(|path| {
                let contents =
                    format!("{}\n#BURRATA-TRACK:{{\n", fs::read_to_string(path).unwrap());
                fs::write(path, &contents).unwrap();
                contents
            })
            .collect::<Vec<_>>();
        let before_state = serde_json::to_value(&state).unwrap();
        for id in [collection.id.as_str(), "favorites", "history"] {
            crate::playlist_mirror_options::set_playlist_mirror_options(
                &store,
                id,
                crate::playlist_mirror_options::PlaylistMirrorOptions {
                    included: false,
                    ..Default::default()
                },
            )
            .unwrap();
        }

        write_mirrors(&store, &settings, &mut state, &mut warnings, Some(&history)).unwrap();
        assert_eq!(serde_json::to_value(&state).unwrap(), before_state);
        for (path, contents) in files.iter().zip(&edited) {
            assert_eq!(fs::read_to_string(path).unwrap(), *contents);
        }

        crate::playlist_mirror_options::set_playlist_mirror_options(
            &store,
            &collection.id,
            crate::playlist_mirror_options::PlaylistMirrorOptions::default(),
        )
        .unwrap();
        write_mirrors(&store, &settings, &mut state, &mut warnings, Some(&history)).unwrap();
        assert_eq!(fs::read_to_string(&files[0]).unwrap(), edited[0]);
        assert!(warnings
            .iter()
            .any(|warning| warning.contains("kept for review")));
    }

    #[test]
    fn excluded_personal_target_blocks_origin_mirror_before_file_or_state_access() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let music = dir.path().join("Music");
        let settings = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            ..Settings::default()
        };
        let original = store.create_collection("Protected source").unwrap();
        let original_track = Track {
            id: "fixture:protected-source-track".into(),
            provider: "fixture".into(),
            provider_id: "protected-source-track".into(),
            title: "Protected source track".into(),
            artist: "Qualification artist".into(),
            ..Track::default()
        };
        store
            .replace_playlist_entries(&original.id, &[original_track])
            .unwrap();
        let personal = store
            .create_collection("Protected source personal copy")
            .unwrap();
        let personal_track = Track {
            id: "fixture:protected-personal-track".into(),
            provider: "fixture".into(),
            provider_id: "protected-personal-track".into(),
            title: "Personal copy track".into(),
            artist: "Qualification artist".into(),
            ..Track::default()
        };
        store
            .replace_playlist_entries(&personal.id, &[personal_track])
            .unwrap();

        let mut state = SyncState::default();
        let mut warnings = Vec::new();
        write_mirrors(&store, &settings, &mut state, &mut warnings, None).unwrap();
        let origin_path = PathBuf::from(&state.mirror_paths[&original.id]);
        let personal_path = PathBuf::from(&state.mirror_paths[&personal.id]);
        let personal_body = fs::read_to_string(&personal_path).unwrap();
        let external_edit = format!(
            "{}\n# external edit that must not be read while its mapped destination is excluded\n",
            fs::read_to_string(&origin_path).unwrap()
        );
        fs::write(&origin_path, &external_edit).unwrap();
        state
            .protected_copies
            .insert(original.id.clone(), personal.id.clone());
        crate::playlist_mirror_options::set_playlist_mirror_options(
            &store,
            "favorites",
            crate::playlist_mirror_options::PlaylistMirrorOptions {
                included: false,
                ..Default::default()
            },
        )
        .unwrap();
        crate::playlist_mirror_options::set_playlist_mirror_options(
            &store,
            &personal.id,
            crate::playlist_mirror_options::PlaylistMirrorOptions {
                included: false,
                ..Default::default()
            },
        )
        .unwrap();
        let before_state = serde_json::to_value(&state).unwrap();

        write_mirrors(&store, &settings, &mut state, &mut warnings, None).unwrap();

        assert_eq!(fs::read_to_string(&origin_path).unwrap(), external_edit);
        assert_eq!(serde_json::to_value(&state).unwrap(), before_state);
        assert_eq!(
            fs::read_to_string(&personal_path).unwrap(),
            personal_body,
            "exclusion must leave the existing derived mirror in place"
        );
        assert!(!music.join("Playlists/Archives").exists());
    }

    /// A library with three liked streaming songs, as a server has them, and no playlist files yet.
    fn liked_fixture() -> (tempfile::TempDir, Store, Settings, PathBuf, Vec<Track>) {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let playlists = dir.path().join("Music/Playlists");
        fs::create_dir_all(&playlists).unwrap();
        let settings = Settings {
            music_directory: dir.path().join("Music").to_string_lossy().into_owned(),
            ..Settings::default()
        };
        store.save_settings(&settings).unwrap();
        let songs = (1..=3).map(streamed).collect::<Vec<_>>();
        for song in &songs {
            store.set_favorite(song, true).unwrap();
        }
        (dir, store, settings, playlists, songs)
    }

    fn streamed(number: usize) -> Track {
        Track {
            id: format!("spotify:song-{number}"),
            provider: "spotify".into(),
            provider_id: format!("song-{number}"),
            source_url: format!("https://open.spotify.com/track/song-{number}"),
            title: format!("Song {number}"),
            artist: "Artist".into(),
            ..Track::default()
        }
    }

    fn song_ids(store: &Store, view: &str, id: Option<&str>) -> Vec<String> {
        let mut ids = store
            .list_tracks(view, id)
            .unwrap()
            .into_iter()
            .map(|track| track.id)
            .collect::<Vec<_>>();
        ids.sort();
        ids
    }

    fn force_sync(store: &Store, settings: &Settings) -> PlaylistSyncStatus {
        sync_incremental(store, settings, None, true).unwrap()
    }

    #[test]
    fn a_file_edit_never_overwrites_a_playlist_changed_since_it_was_read() {
        let temp = tempfile::tempdir().unwrap();
        let store = crate::storage_open::open_store(&temp.path().join("db.sqlite")).unwrap();
        let song = |name: &str| {
            let audio = temp.path().join(format!("{name}.mp3"));
            save_local(&store, &audio, name, "Artist", name)
        };
        let (a, b, c) = (song("one"), song("two"), song("three"));
        let playlist = store.create_collection("Race").unwrap();
        store
            .replace_playlist_entries(&playlist.id, &[a.clone(), b.clone()])
            .unwrap();
        let read = store.playlist_contents(&playlist.id).unwrap();
        store
            .replace_playlist_entries(&playlist.id, &[a.clone(), b.clone(), c.clone()])
            .unwrap();
        let now = store.playlist_contents(&playlist.id).unwrap();
        let sections = ResolvedMirrorSections {
            sections: vec![],
            entry_sections: vec![None],
        };
        for sections in [None, Some(&sections)] {
            let edit = std::slice::from_ref(&a);
            assert!(!replace_mirror_entries_if_unchanged(
                &store,
                &playlist.id,
                edit,
                sections,
                &read
            )
            .unwrap());
            assert_eq!(store.playlist_contents(&playlist.id).unwrap(), now);
        }
        assert!(replace_mirror_entries_if_unchanged(
            &store,
            &playlist.id,
            &[b.clone()],
            None,
            &now
        )
        .unwrap());
        assert_eq!(
            store.playlist_contents(&playlist.id).unwrap(),
            [b.id.clone()]
        );
        // A playlist that never got an order, filled one song at a time.
        let loose = store.create_collection("Loose").unwrap();
        let empty = store.playlist_contents(&loose.id).unwrap();
        store.add_to_collection(&loose.id, &[c.clone()]).unwrap();
        assert!(
            !replace_mirror_entries_if_unchanged(&store, &loose.id, &[], None, &empty).unwrap()
        );
        assert_eq!(store.playlist_contents(&loose.id).unwrap(), [c.id.clone()]);
        // A new section counts as a change, too.
        let now = store.playlist_contents(&playlist.id).unwrap();
        add_section(&store, &playlist.id);
        assert!(!replace_mirror_entries_if_unchanged(
            &store,
            &playlist.id,
            &[a.clone()],
            None,
            &now
        )
        .unwrap());
        // Liked Songs: a song liked after reading stays liked.
        store
            .replace_favorites(&[a.clone(), b.clone(), c.clone()], &[])
            .unwrap();
        store
            .replace_favorites(&[a.clone()], &[a.clone(), b.clone()])
            .unwrap();
        let liked = store.list_tracks("favorites", None).unwrap();
        let mut liked = liked.into_iter().map(|t| t.title).collect::<Vec<_>>();
        liked.sort();
        assert_eq!(liked, ["one", "three"]);
    }

    /// Give a playlist one section that holds all of its songs.
    fn add_section(store: &Store, id: &str) -> String {
        let section = uuid::Uuid::new_v4().to_string();
        let hierarchy = crate::playlist_hierarchy::PlaylistHierarchy {
            schema_version: 1,
            folders: Vec::new(),
            playlists: vec![crate::playlist_hierarchy::PlaylistPlacement {
                collection_id: id.to_owned(),
                sections: vec![crate::playlist_hierarchy::PlaylistSection {
                    id: section.clone(),
                    name: "Warm up".into(),
                    position: 0,
                }],
                occurrences: store
                    .list_playlist_occurrences(id)
                    .unwrap()
                    .iter()
                    .map(|entry| crate::playlist_hierarchy::OccurrenceMetadata {
                        id: entry.occurrence_id.clone(),
                        section_id: Some(section.clone()),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            }],
        };
        store
            .set_json_preference(
                "playlistHierarchy.v1",
                &serde_json::to_value(hierarchy).unwrap(),
            )
            .unwrap();
        section
    }

    /// Put `id` into a new folder of the playlist hierarchy, keeping its sections.
    fn move_to_folder(store: &Store, id: &str, name: &str) {
        let mut hierarchy = crate::playlist_hierarchy::load(store).unwrap();
        let folder = uuid::Uuid::new_v4().to_string();
        hierarchy.schema_version = 1;
        hierarchy
            .folders
            .push(crate::playlist_hierarchy::PlaylistFolder {
                id: folder.clone(),
                name: name.into(),
                parent_id: None,
                position: 0,
            });
        match hierarchy
            .playlists
            .iter_mut()
            .find(|placement| placement.collection_id == id)
        {
            Some(placement) => placement.folder_id = Some(folder),
            None => hierarchy
                .playlists
                .push(crate::playlist_hierarchy::PlaylistPlacement {
                    collection_id: id.into(),
                    folder_id: Some(folder),
                    ..Default::default()
                }),
        }
        store
            .set_json_preference(
                "playlistHierarchy.v1",
                &serde_json::to_value(hierarchy).unwrap(),
            )
            .unwrap();
    }

    #[test]
    fn a_liked_songs_file_burrata_did_not_write_changes_nothing_and_is_kept() {
        for bytes in [
            &b""[..],
            b"#EXTM3U\n",
            b"#EXTM3U\n#EXTINF:1,Someone - Else\nhttps://example.invalid/x\n",
            b"#EXTM3U\n#EXTINF:1,Caf\xe9 - Latin\nsong.mp3\n",
        ] {
            let (_dir, store, settings, playlists, _) = liked_fixture();
            let before = song_ids(&store, "favorites", None);
            let file = playlists.join("Liked Songs.m3u8");
            fs::write(&file, bytes).unwrap();
            for _ in 0..2 {
                let status = force_sync(&store, &settings);
                assert_eq!(song_ids(&store, "favorites", None), before);
                assert_eq!(fs::read(&file).unwrap(), bytes);
                assert!(status.paused_mirrors.contains(&"favorites".to_owned()));
                assert!(
                    status
                        .warnings
                        .iter()
                        .any(|warning| warning.contains("Liked Songs.m3u8")
                            && warning.contains("kept for review")),
                    "{:?}",
                    status.warnings
                );
            }
            // Moved away, the file is written from the favorites.
            fs::remove_file(&file).unwrap();
            force_sync(&store, &settings);
            assert!(fs::read_to_string(&file).unwrap().contains("Song 3"));
        }
    }

    #[test]
    fn an_emptied_or_unreadable_file_never_clears_favorites_or_a_playlist() {
        for bytes in [
            &b""[..],
            b"#EXTM3U\n",
            b"#EXTM3U\n#EXTINF:1,Caf\xe9\nx.mp3\n",
        ] {
            let (_dir, store, settings, playlists, songs) = liked_fixture();
            let playlist = store.create_collection("Set").unwrap();
            store
                .replace_playlist_entries(&playlist.id, &songs)
                .unwrap();
            force_sync(&store, &settings);
            let liked = playlists.join("Liked Songs.m3u8");
            let set = PathBuf::from(&read_state(&store).unwrap().mirror_paths[&playlist.id]);
            fs::write(&liked, bytes).unwrap();
            fs::write(&set, bytes).unwrap();
            let status = force_sync(&store, &settings);
            assert_eq!(song_ids(&store, "favorites", None).len(), 3);
            assert_eq!(song_ids(&store, "collection", Some(&playlist.id)).len(), 3);
            assert_eq!(fs::read(&liked).unwrap(), bytes);
            assert_eq!(fs::read(&set).unwrap(), bytes);
            assert_eq!(status.paused_mirrors.len(), 2, "{:?}", status.warnings);
            // An export is made from the playlist, not from the file that was kept.
            let export = export_playlist_path(&store, &settings, &playlist.id).unwrap();
            assert!(fs::read_to_string(export).unwrap().contains("Song 2"));
        }
    }

    #[test]
    fn an_edit_of_burratas_own_files_is_taken_over_and_keeps_the_very_songs() {
        let (_dir, store, settings, playlists, songs) = liked_fixture();
        let playlist = store.create_collection("Set").unwrap();
        store
            .replace_playlist_entries(&playlist.id, &songs)
            .unwrap();
        assert!(force_sync(&store, &settings).warnings.is_empty());
        assert!(force_sync(&store, &settings).warnings.is_empty());
        let liked = playlists.join("Liked Songs.m3u8");
        let set = PathBuf::from(&read_state(&store).unwrap().mirror_paths[&playlist.id]);
        for file in [&liked, &set] {
            let mut edited =
                crate::portable_playlist::parse(&fs::read_to_string(file).unwrap()).unwrap();
            edited.entries.retain(|entry| entry.track.title != "Song 2");
            let text = crate::portable_playlist::serialize(
                &edited,
                &crate::portable_playlist::PlaylistExportOptions {
                    purpose: crate::portable_playlist::PlaylistPurpose::LocalMirror,
                    ..Default::default()
                },
            )
            .unwrap();
            fs::write(file, text).unwrap();
        }
        let status = force_sync(&store, &settings);
        assert!(status.warnings.is_empty(), "{:?}", status.warnings);
        let left = ["spotify:song-1", "spotify:song-3"];
        assert_eq!(song_ids(&store, "favorites", None), left);
        assert_eq!(song_ids(&store, "collection", Some(&playlist.id)), left);
        assert!(force_sync(&store, &settings).warnings.is_empty());

        // Liked here while the file was edited elsewhere: neither side loses a song.
        store.set_favorite(&streamed(4), true).unwrap();
        fs::write(
            &liked,
            "#EXTM3U\n#PLAYLIST:Liked Songs\n#EXTINF:-1,Artist - Song 5\nhttps://example.invalid/5\n",
        )
        .unwrap();
        let status = force_sync(&store, &settings);
        assert!(status.warnings.iter().any(|w| w.contains("both changed")));
        let favorites = song_ids(&store, "favorites", None);
        assert_eq!(favorites.len(), 4, "{favorites:?}");
        assert!(favorites.contains(&"spotify:song-4".to_owned()));
        assert!(force_sync(&store, &settings).warnings.is_empty());
    }

    #[test]
    fn a_song_taken_out_by_its_two_standard_lines_leaves_the_playlist() {
        let (_dir, store, settings, playlists, songs) = liked_fixture();
        let playlist = store.create_collection("Set").unwrap();
        store
            .replace_playlist_entries(&playlist.id, &songs)
            .unwrap();
        force_sync(&store, &settings);
        let liked = playlists.join("Liked Songs.m3u8");
        let set = PathBuf::from(&read_state(&store).unwrap().mirror_paths[&playlist.id]);
        for file in [&liked, &set] {
            let text = fs::read_to_string(file).unwrap();
            let mut lines = text.lines().collect::<Vec<_>>();
            let info = lines
                .iter()
                .position(|line| line.starts_with("#EXTINF:") && line.contains("Song 2"))
                .unwrap();
            assert!(!lines[info + 1].starts_with('#'));
            lines.drain(info..info + 2);
            fs::write(file, lines.join("\n") + "\n").unwrap();
        }
        let status = force_sync(&store, &settings);
        assert!(status.warnings.is_empty(), "{:?}", status.warnings);
        assert_eq!(
            song_ids(&store, "collection", Some(&playlist.id)),
            ["spotify:song-1", "spotify:song-3"]
        );
        assert_eq!(song_ids(&store, "favorites", None).len(), 2);
        assert!(force_sync(&store, &settings).warnings.is_empty());
    }

    /// Take the entries for which `drop` holds out of a playlist file, as a person does in an editor.
    fn edit_file(
        file: &Path,
        drop: impl Fn(usize, &crate::portable_playlist::PortableEntry) -> bool,
    ) {
        let mut edited =
            crate::portable_playlist::parse(&fs::read_to_string(file).unwrap()).unwrap();
        let mut index = 0;
        edited.entries.retain(|entry| {
            index += 1;
            !drop(index - 1, entry)
        });
        for entry in &mut edited.entries {
            // The serializer writes only approved links; an editor leaves the lines as they are.
            entry.resolved_resource = entry
                .resource
                .clone()
                .filter(|link| link.starts_with("https://"));
        }
        let text = crate::portable_playlist::serialize(
            &edited,
            &crate::portable_playlist::PlaylistExportOptions {
                purpose: crate::portable_playlist::PlaylistPurpose::LocalMirror,
                ..Default::default()
            },
        )
        .unwrap();
        fs::write(file, text).unwrap();
    }

    #[test]
    fn removing_one_of_two_songs_with_the_same_name_removes_that_one() {
        type Mark = fn(&mut Track, usize);
        let isrc: Mark = |track, n| track.isrc = Some(format!("USABC240000{n}"));
        let reference: Mark = |track, n| {
            track.provider_id = format!("4uLU6hMCjMI75M1A2tKUQ{n}");
            track.id = format!("spotify:{}", track.provider_id);
            track.source_url = format!("https://open.spotify.com/track/{}", track.provider_id);
        };
        let link: Mark = |track, n| {
            track.provenance =
                serde_json::json!({"candidateUrl":format!("https://example.invalid/{n}")});
        };
        let nothing: Mark = |_, _| {};
        for (mark, known) in [
            (isrc, true),
            (reference, true),
            (link, true),
            (nothing, false),
        ] {
            for dropped in [0, 1] {
                let (_dir, store, settings, playlists, _) = liked_fixture();
                let twins = [1, 2].map(|number| {
                    let mut track = streamed(number + 10);
                    track.title = "Same name".into();
                    mark(&mut track, number);
                    track
                });
                let playlist = store.create_collection("Set").unwrap();
                store
                    .replace_playlist_entries(&playlist.id, &twins)
                    .unwrap();
                for twin in &twins {
                    store.set_favorite(twin, true).unwrap();
                }
                force_sync(&store, &settings);
                let set = PathBuf::from(&read_state(&store).unwrap().mirror_paths[&playlist.id]);
                let liked = playlists.join("Liked Songs.m3u8");
                let order = |view, id| {
                    store
                        .list_tracks(view, id)
                        .unwrap()
                        .into_iter()
                        .filter(|track| track.title == "Same name")
                        .map(|track| track.id)
                        .collect::<Vec<_>>()
                };
                let before = [
                    order("collection", Some(playlist.id.as_str())),
                    order("favorites", None),
                ];
                assert!(before.iter().all(|ids| ids.len() == 2));

                // Another edit beside them changes neither.
                edit_file(&liked, |_, entry| entry.track.title == "Song 1");
                let status = force_sync(&store, &settings);
                assert!(status.warnings.is_empty(), "{:?}", status.warnings);
                assert_eq!(order("favorites", None), before[1]);
                assert_eq!(song_ids(&store, "favorites", None).len(), 4);

                edit_file(&set, |index, _| index == dropped);
                let seen = std::cell::Cell::new(0);
                edit_file(&liked, |_, entry| {
                    entry.track.title == "Same name" && seen.replace(seen.get() + 1) == dropped
                });
                let edited = [fs::read(&set).unwrap(), fs::read(&liked).unwrap()];
                let status = force_sync(&store, &settings);
                let after = [
                    order("collection", Some(playlist.id.as_str())),
                    order("favorites", None),
                ];
                if known {
                    assert!(
                        status.warnings.is_empty(),
                        "{:?} {:?}",
                        twins[0].id,
                        status.warnings
                    );
                    for (before, after) in before.iter().zip(&after) {
                        assert_eq!(after, &[before[1 - dropped].clone()]);
                    }
                } else {
                    // Nothing in the file tells them apart: the edit waits for review.
                    assert_eq!(after, before);
                    assert_eq!(edited, [fs::read(&set).unwrap(), fs::read(&liked).unwrap()]);
                    assert_eq!(status.paused_mirrors.len(), 2, "{:?}", status.warnings);
                    assert!(status
                        .warnings
                        .iter()
                        .all(|warning| warning.contains("could be more than one song")));
                }
            }
        }
    }

    fn write_playlist(file: &Path, entries: Vec<crate::portable_playlist::PortableEntry>) {
        let mut playlist = fs::read_to_string(file)
            .ok()
            .and_then(|text| crate::portable_playlist::parse(&text).ok())
            .unwrap_or_else(|| crate::portable_playlist::PlaylistInput {
                name: "Set".into(),
                ..Default::default()
            });
        playlist.entries = entries;
        let text = crate::portable_playlist::serialize(
            &playlist,
            &crate::portable_playlist::PlaylistExportOptions {
                purpose: crate::portable_playlist::PlaylistPurpose::LocalMirror,
                ..Default::default()
            },
        )
        .unwrap();
        fs::write(file, text).unwrap();
    }

    fn file_entry(track: &Track, link: Option<&str>) -> crate::portable_playlist::PortableEntry {
        crate::portable_playlist::PortableEntry {
            track: crate::portable_playlist::PortableTrack::from_track(track),
            resolved_resource: link.map(str::to_owned),
            ..Default::default()
        }
    }

    /// Every kind of entry an edited file can hold, alone in the file (it replaces what was there) and added after
    /// the songs that were there.
    #[test]
    fn what_each_kind_of_entry_stands_for() {
        const SPOTIFY: &str = "https://open.spotify.com/track/4uLU6hMCjMI75M1A2tKUQ";
        let dir = tempfile::tempdir().unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let local = |id: &str, title: &str, isrc: Option<&str>| {
            let path = dir.path().join(format!("{id}.flac"));
            let mut track = save_local(&store, &path, id, "Artist", title);
            track.isrc = isrc.map(str::to_owned);
            store.save_track(&track).unwrap();
            let mut asset = store
                .get_asset_by_path(&path.to_string_lossy())
                .unwrap()
                .unwrap();
            asset.track = track.clone();
            store.save_asset(&asset).unwrap();
            track
        };
        let remote = |id: &str, isrc: Option<&str>, page: &str, link: Option<&str>| Track {
            id: format!("web:{id}"),
            provider: "web".into(),
            provider_id: id.into(),
            source_url: page.into(),
            artist: "Artist".into(),
            title: "Same".into(),
            isrc: isrc.map(str::to_owned),
            provenance: link.map_or(
                serde_json::json!({}),
                |link| serde_json::json!({"candidateUrl":link}),
            ),
            ..Track::default()
        };
        let (x, y, z) = (
            Some("USABC2400001"),
            Some("USABC2400002"),
            Some("USABC2400003"),
        );
        let file_a = local("a", "Same", None);
        let file_b = local("b", "Same", None);
        let file_x = local("x", "Same", x);
        let file_y = local("y", "Same", y);
        fs::write(dir.path().join("loose.flac"), b"audio").unwrap();
        let bare = remote("bare", None, "", None);
        let coded = remote("coded", x, "", None);
        let coded_y = remote("coded-y", y, "", None);
        let link_a = Some("https://example.invalid/a");
        let link_b = Some("https://example.invalid/b");
        let linked = remote("linked", None, "", link_a);
        let linked_b = remote("linked-b", None, "", link_b);
        let both = remote("both", x, "", link_a);
        let spotify = remote("spotify", x, &format!("{SPOTIFY}1"), None);
        let spotify_2 = remote("spotify-2", None, &format!("{SPOTIFY}2"), None);
        let camp = remote(
            "camp",
            None,
            "https://artist-a.bandcamp.com/track/intro",
            None,
        );
        // An entry with the names of `song`, or others, and the given identifiers.
        let named = |other: bool, isrc: Option<&str>, page: &str| {
            let mut track = remote("entry", isrc, page, None);
            if other {
                track.title = "Different".into();
            }
            track
        };
        let same = named(false, None, "");
        let other = named(true, None, "");
        let camp_b = "https://artist-b.bandcamp.com/track/intro";
        let mut slug_only = file_entry(&named(true, None, &camp.source_url), None);
        slug_only.track.catalog_references[0].url = None;
        let cases = [
            // A file of the library decides, whatever the names say.
            (
                "own file",
                vec![&file_a],
                file_entry(&same, Some("a.flac")),
                "local:a",
                "local:a local:a",
            ),
            (
                "own file, other names",
                vec![&file_a],
                file_entry(&other, Some("a.flac")),
                "local:a",
                "local:a local:a",
            ),
            (
                "other file, same names",
                vec![&file_a],
                file_entry(&same, Some("b.flac")),
                "local:b",
                "local:a local:b",
            ),
            (
                "other file, other names",
                vec![&file_a],
                file_entry(&other, Some("b.flac")),
                "local:b",
                "local:a local:b",
            ),
            (
                "other file, both there",
                vec![&file_a, &file_b],
                file_entry(&same, Some("b.flac")),
                "local:b",
                "local:a local:b local:b",
            ),
            (
                "other file of a song by its code",
                vec![&file_x],
                file_entry(&named(false, y, ""), Some("y.flac")),
                "local:y",
                "local:x local:y",
            ),
            (
                "other file with the first one's code",
                vec![&file_x],
                file_entry(&named(false, x, ""), Some("y.flac")),
                "review",
                "review",
            ),
            (
                "codeless file with the first one's code",
                vec![&file_x],
                file_entry(&named(false, x, ""), Some("b.flac")),
                "review",
                "review",
            ),
            (
                "own file with an unknown code",
                vec![&file_x],
                file_entry(&named(false, z, ""), Some("x.flac")),
                "review",
                "review",
            ),
            // A file that is not in the library.
            (
                "loose file beside the song's own",
                vec![&file_a],
                file_entry(&same, Some("loose.flac")),
                "new",
                "local:a new",
            ),
            (
                "loose file, other names",
                vec![&file_a],
                file_entry(&other, Some("loose.flac")),
                "new",
                "local:a new",
            ),
            (
                "path to nothing",
                vec![&file_a],
                file_entry(&same, Some("gone.flac")),
                "local:a",
                "local:a new",
            ),
            // Links.
            (
                "own link, other names",
                vec![&linked],
                file_entry(&other, link_a),
                "web:linked",
                "web:linked web:linked",
            ),
            (
                "other link, same names",
                vec![&linked],
                file_entry(&same, link_b),
                "new",
                "web:linked new",
            ),
            (
                "other link, song has a file",
                vec![&file_a],
                file_entry(&same, link_b),
                "new",
                "local:a new",
            ),
            (
                "a link where there was none",
                vec![&bare],
                file_entry(&same, link_b),
                "web:bare",
                "web:bare new",
            ),
            (
                "link of one of two",
                vec![&linked, &linked_b],
                file_entry(&same, link_b),
                "web:linked-b",
                "web:linked web:linked-b web:linked-b",
            ),
            (
                "link of neither",
                vec![&linked, &linked_b],
                file_entry(&same, Some("https://example.invalid/c")),
                "new",
                "web:linked web:linked-b new",
            ),
            // Identifiers.
            (
                "own code, other names",
                vec![&coded],
                file_entry(&named(true, x, ""), None),
                "web:coded",
                "web:coded web:coded",
            ),
            (
                "own code, new link",
                vec![&coded],
                file_entry(&named(false, x, ""), link_b),
                "web:coded",
                "web:coded web:coded",
            ),
            (
                "other code, same names",
                vec![&coded],
                file_entry(&named(false, z, ""), None),
                "new",
                "web:coded new",
            ),
            (
                "other code, own link",
                vec![&both],
                file_entry(&named(false, z, ""), link_a),
                "new",
                "web:both new",
            ),
            (
                "a code where there was none",
                vec![&bare],
                file_entry(&named(false, z, ""), None),
                "web:bare",
                "web:bare new",
            ),
            (
                "code of one of two",
                vec![&coded, &coded_y],
                file_entry(&named(false, y, ""), None),
                "web:coded-y",
                "web:coded web:coded-y web:coded-y",
            ),
            (
                "own code, other page",
                vec![&spotify],
                file_entry(&named(false, x, &format!("{SPOTIFY}3")), None),
                "new",
                "web:spotify new",
            ),
            (
                "codes of two songs",
                vec![&coded, &spotify_2],
                file_entry(&named(false, x, &spotify_2.source_url), None),
                "review",
                "review",
            ),
            (
                "code of one, link of another",
                vec![&coded, &linked],
                file_entry(&named(false, x, ""), link_a),
                "review",
                "review",
            ),
            (
                "same page",
                vec![&camp],
                file_entry(&named(true, None, &camp.source_url), None),
                "web:camp",
                "web:camp web:camp",
            ),
            (
                "same slug of another artist",
                vec![&camp],
                file_entry(&named(true, None, camp_b), None),
                "new",
                "web:camp new",
            ),
            (
                "same slug and names elsewhere",
                vec![&camp],
                file_entry(&named(false, None, camp_b), None),
                "new",
                "web:camp new",
            ),
            (
                "a slug alone",
                vec![&camp],
                slug_only,
                "new",
                "web:camp new",
            ),
            // Names only.
            (
                "names",
                vec![&bare],
                file_entry(&same, None),
                "web:bare",
                "web:bare web:bare",
            ),
            (
                "names, song has a code",
                vec![&coded],
                file_entry(&same, None),
                "web:coded",
                "web:coded web:coded",
            ),
            (
                "other names",
                vec![&bare],
                file_entry(&other, None),
                "new",
                "web:bare new",
            ),
            (
                "names of two",
                vec![&coded, &coded_y],
                file_entry(&same, None),
                "review",
                "review",
            ),
        ];
        let mut wrong = Vec::new();
        for (kind, current, entry, replaced, added) in cases {
            let current = current.into_iter().cloned().collect::<Vec<_>>();
            let own = current
                .iter()
                .map(|track| {
                    let link = match track.local_path.as_deref() {
                        Some(path) => Path::new(path)
                            .file_name()
                            .map(|name| name.to_string_lossy()),
                        None => track.provenance["candidateUrl"].as_str().map(Into::into),
                    };
                    file_entry(track, link.as_deref())
                })
                .collect::<Vec<_>>();
            for (entries, expected) in [
                (vec![entry.clone()], replaced),
                (own.iter().cloned().chain([entry.clone()]).collect(), added),
            ] {
                let file = dir.path().join("case.m3u8");
                write_playlist(&file, entries);
                let text = fs::read_to_string(&file).unwrap();
                let got = match resolve_mirror_edit(&store, &text, dir.path(), &current, None) {
                    Err(_) => "review".to_owned(),
                    Ok((tracks, _, _)) => tracks
                        .iter()
                        .map(|track| {
                            if track.id.starts_with("import:") {
                                "new"
                            } else {
                                track.id.as_str()
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(" "),
                };
                if got != expected {
                    wrong.push(format!("{kind}: {got}, not {expected}"));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));

        // Two new songs with the same names stay two, also beside an imported one of that name.
        let mut imported = file_entry(&same, None).track.to_track();
        imported.provenance["candidateUrl"] = serde_json::json!("https://example.invalid/a");
        let file = dir.path().join("new.m3u8");
        write_playlist(
            &file,
            vec![
                file_entry(&imported, link_a),
                file_entry(&same, link_b),
                file_entry(&same, Some("https://example.invalid/c")),
                file_entry(&same, link_b),
            ],
        );
        let text = fs::read_to_string(&file).unwrap();
        let ids = resolve_mirror_edit(&store, &text, dir.path(), &[imported.clone()], None)
            .unwrap()
            .0
            .into_iter()
            .map(|track| track.id)
            .collect::<Vec<_>>();
        assert_eq!(ids[0], imported.id);
        assert_eq!(ids[1], ids[3]);
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), 3, "{ids:?}");
    }

    #[test]
    fn a_song_removed_without_burratas_own_lines_is_removed() {
        let one = "#BURRATA-TRACK:{1}\n#BURRATA-ENTRY:{1}\n#EXTINF:1,One\none.flac\n";
        let two = "#BURRATA-TRACK:{2}\n#BURRATA-ENTRY:{2}\n";
        let three = "#BURRATA-TRACK:{3}\n#BURRATA-ENTRY:{3}\n#EXTINF:3,Three\nthree.flac";
        let head = "#EXTM3U\n";
        assert_eq!(
            without_removed_songs(&format!("{head}{one}{two}\n{two}{three}")),
            format!("{head}{one}{three}")
        );
        // A song that lost only one of its lines, one of Burrata's lines alone, and an unfinished end are not touched.
        for text in [
            format!("{head}{one}{two}#EXTINF:2,Two\n{three}"),
            format!("{head}{one}#BURRATA-TRACK:{{2}}\n{three}"),
            format!("{head}{one}{}", two.trim_end()),
        ] {
            assert_eq!(without_removed_songs(&text), text);
        }
    }

    /// Replace a song by another one of the same name in the files, or add that one; playlist and favorites.
    #[test]
    fn another_recording_of_the_same_name_is_not_the_one_that_was_there() {
        for bandcamp in [false, true] {
            for (links, adds) in [(true, true), (true, false), (false, true), (false, false)] {
                if !bandcamp && !links {
                    // Without links nothing in the file tells two such files apart.
                    continue;
                }
                let (dir, store, settings, playlists, songs) = liked_fixture();
                let (first, second) = if bandcamp {
                    let track = |artist: &str| Track {
                        id: format!("bandcamp:{artist}"),
                        provider: "bandcamp".into(),
                        provider_id: artist.into(),
                        source_url: format!("https://{artist}.bandcamp.com/track/intro"),
                        artist: artist.into(),
                        title: "Intro".into(),
                        provenance: serde_json::json!({
                            "candidateUrl":format!("https://example.invalid/{artist}")}),
                        ..Track::default()
                    };
                    (track("artist-a"), track("artist-b"))
                } else {
                    let music = dir.path().join("Music");
                    (
                        save_local(&store, &music.join("a.flac"), "a", "Artist", "Intro"),
                        save_local(&store, &music.join("b.flac"), "b", "Artist", "Intro"),
                    )
                };
                let playlist = store.create_collection("Set").unwrap();
                store
                    .replace_playlist_entries(
                        &playlist.id,
                        &[songs[0].clone(), first.clone(), songs[1].clone()],
                    )
                    .unwrap();
                store.set_favorite(&first, true).unwrap();
                let mut policy =
                    crate::playlist_mirror_options::get_playlist_mirror_policy(&store).unwrap();
                for id in [playlist.id.as_str(), "favorites"] {
                    policy.playlists.insert(
                        id.into(),
                        crate::playlist_mirror_options::PlaylistMirrorOptions {
                            include_media_links: Some(links),
                            ..Default::default()
                        },
                    );
                }
                crate::playlist_mirror_options::save_playlist_mirror_policy(&store, &policy)
                    .unwrap();
                assert!(force_sync(&store, &settings).warnings.is_empty());
                let set = PathBuf::from(&read_state(&store).unwrap().mirror_paths[&playlist.id]);
                for file in [&set, &playlists.join("Liked Songs.m3u8")] {
                    let parsed =
                        crate::portable_playlist::parse(&fs::read_to_string(file).unwrap())
                            .unwrap();
                    let mut entries = Vec::new();
                    for mut entry in parsed.entries {
                        entry.resolved_resource = entry
                            .resource
                            .clone()
                            .filter(|link| !link.starts_with("burrata://"));
                        if entry.track.title != "Intro" {
                            entries.push(entry);
                            continue;
                        }
                        let link = entry
                            .resolved_resource
                            .clone()
                            .filter(|_| links)
                            .map(|link| {
                                link.replace("a.flac", "b.flac")
                                    .replace("artist-a", "artist-b")
                            });
                        if adds {
                            entries.push(entry);
                        }
                        entries.push(file_entry(&second, link.as_deref()));
                    }
                    write_playlist(file, entries);
                }
                let known = |store: &Store, view, id| {
                    store
                        .list_tracks(view, id)
                        .unwrap()
                        .into_iter()
                        .map(|track| {
                            if track.id.starts_with("import:") {
                                assert_eq!(
                                    (track.artist, track.title),
                                    (second.artist.clone(), "Intro".into())
                                );
                                second.id.clone()
                            } else {
                                track.id
                            }
                        })
                        .collect::<Vec<_>>()
                };
                let added = [&first.id, &second.id];
                let expected = &added[usize::from(!adds)..];
                let check = |store: &Store, when: &str| {
                    let set = known(store, "collection", Some(playlist.id.as_str()));
                    let mut order = vec![&songs[0].id];
                    order.extend(expected);
                    order.push(&songs[1].id);
                    assert_eq!(
                        set.iter().collect::<Vec<_>>(),
                        order,
                        "{when} {bandcamp} {links}"
                    );
                    let mut liked = known(store, "favorites", None);
                    liked.sort();
                    let mut all = songs.iter().map(|song| &song.id).collect::<Vec<_>>();
                    all.extend(expected);
                    all.sort();
                    assert_eq!(
                        liked.iter().collect::<Vec<_>>(),
                        all,
                        "{when} {bandcamp} {links}"
                    );
                };
                let status = force_sync(&store, &settings);
                assert!(status.warnings.is_empty(), "{:?}", status.warnings);
                check(&store, "after the sync");
                drop(store);
                let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
                let status = force_sync(&store, &settings);
                assert!(status.warnings.is_empty(), "{:?}", status.warnings);
                check(&store, "after the restart");
            }
        }
    }

    #[test]
    fn large_edited_files_are_read_in_reasonable_time() {
        const SONGS: usize = 10_000;
        const PORTABLE: usize = 4_000;
        let dir = tempfile::tempdir().unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let path = dir.path().join("large.m3u8");
        let named = |same: bool| {
            (0..SONGS)
                .map(|number| {
                    let mut track = streamed(number);
                    track.source_url = format!("https://soundcloud.com/a/{number}");
                    if same {
                        track.title = "Same".into();
                    }
                    track
                })
                .collect::<Vec<_>>()
        };
        let songs = named(false);
        let reversed = songs.iter().rev().cloned().collect::<Vec<_>>();
        let repeated = (0..SONGS).map(|n| songs[n % 7].clone()).collect::<Vec<_>>();
        let alike = named(true);
        let mut turned = alike.clone();
        turned.reverse();
        let mut coded = named(true);
        for track in &mut coded {
            track.isrc = Some("USABC2400001".into());
        }
        let unknown = (0..SONGS)
            .map(|number| {
                let mut track = alike[0].clone();
                track.source_url = format!("https://soundcloud.com/b/{number}");
                track
            })
            .collect::<Vec<_>>();
        for (kind, current, file) in [
            ("unchanged", &songs, &songs),
            ("reversed", &songs, &reversed),
            ("seven songs over and over", &repeated, &repeated),
            ("one name, told apart by link", &alike, &turned),
            ("one name, all other links", &alike, &unknown),
            ("one name and code, told apart by link", &coded, &coded),
        ] {
            let text = render_named_m3u("Set", file, "");
            let started = std::time::Instant::now();
            let (tracks, unresolved, _) =
                resolve_mirror_edit(&store, &text, dir.path(), current, None).unwrap();
            let plain = started.elapsed();
            assert_eq!((tracks.len(), unresolved), (SONGS, 0));
            // The size limit of a portable file leaves room for about this many different songs.
            let file = &file[..PORTABLE];
            write_playlist(
                &path,
                file.iter()
                    .map(|track| file_entry(track, Some(&track.source_url)))
                    .collect(),
            );
            let text = fs::read_to_string(&path).unwrap();
            let started = std::time::Instant::now();
            let (tracks, _, _) =
                resolve_mirror_edit(&store, &text, dir.path(), current, None).unwrap();
            let portable = started.elapsed();
            assert_eq!(tracks.len(), PORTABLE);
            if kind != "one name, all other links" {
                assert!(tracks
                    .iter()
                    .zip(file)
                    .all(|(left, right)| left.id == right.id));
            }
            eprintln!("{kind}: plain {plain:?}, portable {portable:?}");
            assert!(plain.as_secs() < 20 && portable.as_secs() < 20, "{kind}");
        }
        // The most work: every entry could be every song.
        let mut bare = alike[..PORTABLE].to_vec();
        for track in &mut bare {
            track.source_url.clear();
        }
        write_playlist(
            &path,
            unknown[..PORTABLE]
                .iter()
                .map(|track| {
                    let mut entry = file_entry(track, Some(&track.source_url));
                    entry.track.title = "Same".into();
                    entry
                })
                .collect(),
        );
        let text = fs::read_to_string(&path).unwrap();
        let started = std::time::Instant::now();
        let (tracks, _, _) = resolve_mirror_edit(&store, &text, dir.path(), &bare, None).unwrap();
        eprintln!("every entry could be every song: {:?}", started.elapsed());
        assert!(tracks
            .iter()
            .zip(&bare)
            .all(|(left, right)| left.id == right.id));
        assert!(started.elapsed().as_secs() < 20);
    }

    /// A playlist of a local song and one with a remembered link in two sections, mirrored without any links.
    fn private_mirror_fixture() -> (
        tempfile::TempDir,
        Store,
        Settings,
        PathBuf,
        String,
        Vec<String>,
    ) {
        let (dir, store, settings, playlists, _) = liked_fixture();
        let local = save_local(
            &store,
            &dir.path().join("Music/private-file.flac"),
            "private",
            "Artist",
            "Local",
        );
        let mut linked = streamed(9);
        linked.provenance =
            serde_json::json!({"candidateUrl":"https://example.invalid/private-link"});
        let playlist = store.create_collection("Set").unwrap();
        store
            .replace_playlist_entries(&playlist.id, &[local.clone(), linked.clone()])
            .unwrap();
        for track in [&local, &linked] {
            store.set_favorite(track, true).unwrap();
        }
        let first = add_section(&store, &playlist.id);
        let mut hierarchy = crate::playlist_hierarchy::load(&store).unwrap();
        let second = uuid::Uuid::new_v4().to_string();
        let placement = &mut hierarchy.playlists[0];
        placement
            .sections
            .push(crate::playlist_hierarchy::PlaylistSection {
                id: second.clone(),
                name: "Peak".into(),
                position: 1,
            });
        placement.occurrences[1].section_id = Some(second.clone());
        store
            .set_json_preference(
                "playlistHierarchy.v1",
                &serde_json::to_value(hierarchy).unwrap(),
            )
            .unwrap();
        let keys = [first, second]
            .map(|section| format!("section:{}:{section}", playlist.id))
            .to_vec();
        for id in [playlist.id.as_str(), "favorites", "history"] {
            set_mirror_options(&store, id, true);
        }
        (dir, store, settings, playlists, playlist.id, keys)
    }

    fn set_mirror_options(store: &Store, id: &str, included: bool) {
        let mut policy = crate::playlist_mirror_options::get_playlist_mirror_policy(store).unwrap();
        policy.playlists.insert(
            id.into(),
            crate::playlist_mirror_options::PlaylistMirrorOptions {
                included,
                include_media_links: Some(false),
                include_ytdlp_search: Some(false),
                ..Default::default()
            },
        );
        crate::playlist_mirror_options::save_playlist_mirror_policy(store, &policy).unwrap();
    }

    /// The text of every file below `dir`, archives included.
    fn all_files(dir: &Path) -> std::collections::BTreeMap<PathBuf, String> {
        let mut files = std::collections::BTreeMap::new();
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files.extend(all_files(&path));
            } else {
                files.insert(path.clone(), fs::read_to_string(&path).unwrap());
            }
        }
        files
    }

    #[test]
    fn a_restored_file_carries_no_links_the_mirror_options_exclude() {
        for case in ["section", "playlist", "favorites"] {
            let (dir, store, settings, playlists, id, keys) = private_mirror_fixture();
            assert!(force_sync(&store, &settings).warnings.is_empty());
            let before = all_files(&playlists);
            let target = match case {
                "section" => keys[0].clone(),
                "playlist" => id.clone(),
                other => other.to_owned(),
            };
            let paths = read_state(&store).unwrap().mirror_paths;
            fs::remove_file(&paths[&target]).unwrap();
            if case == "section" {
                fs::remove_file(&paths[&keys[1]]).unwrap();
            }
            assert!(!force_sync(&store, &settings).warnings.is_empty());
            let clean = |when: &str| {
                for (path, text) in all_files(&playlists) {
                    assert!(
                        !text.contains("private-") && !text.contains("ytsearch"),
                        "{case} {when}: {}\n{text}",
                        path.display()
                    );
                }
            };
            let restored = resume_playlist_mirror(&store, &settings, &target).unwrap();
            clean("restored");
            assert_eq!(restored, paths[&target]);
            assert_eq!(
                fs::read_to_string(&restored).unwrap(),
                before[Path::new(&restored)]
            );
            if case == "section" {
                assert!(!Path::new(&paths[&keys[1]]).exists());
                let paused = force_sync(&store, &settings).paused_mirrors;
                assert!(paused.contains(&keys[1]) && !paused.contains(&keys[0]));
                resume_playlist_mirror(&store, &settings, &keys[1]).unwrap();
            }
            let status = force_sync(&store, &settings);
            assert!(status.warnings.is_empty(), "{case}: {:?}", status.warnings);
            clean("synced");
            drop(store);
            let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
            assert!(force_sync(&store, &settings).warnings.is_empty());
            clean("restarted");
            let after = all_files(&playlists);
            assert!(
                before
                    .iter()
                    .all(|(path, text)| after.get(path) == Some(text)),
                "{case}"
            );
        }
    }

    #[test]
    fn a_mirror_that_is_left_out_is_not_restored() {
        let (_dir, store, settings, _, id, keys) = private_mirror_fixture();
        assert!(force_sync(&store, &settings).warnings.is_empty());
        let paths = read_state(&store).unwrap().mirror_paths;
        for (key, owner) in [
            (keys[0].as_str(), id.as_str()),
            (id.as_str(), id.as_str()),
            ("favorites", "favorites"),
        ] {
            fs::remove_file(&paths[key]).unwrap();
            set_mirror_options(&store, owner, false);
            assert!(
                resume_playlist_mirror(&store, &settings, key).is_err(),
                "{key}"
            );
            assert!(!Path::new(&paths[key]).exists(), "{key}");
            set_mirror_options(&store, owner, true);
        }
    }

    #[test]
    fn a_restored_history_follows_its_mirror_options() {
        let temp = tempfile::tempdir().unwrap();
        let (store, history, settings, path, _) = history_mirror_fixture(temp.path());
        store.save_settings(&settings).unwrap();
        let mut policy =
            crate::playlist_mirror_options::get_playlist_mirror_policy(&store).unwrap();
        policy.playlists.insert(
            "history".into(),
            crate::playlist_mirror_options::PlaylistMirrorOptions {
                include_ytdlp_search: Some(true),
                ..Default::default()
            },
        );
        crate::playlist_mirror_options::save_playlist_mirror_policy(&store, &policy).unwrap();
        let sync = || force_sync_playlists_with_history(&store, &settings, &history).unwrap();
        sync();
        let written = fs::read_to_string(&path).unwrap();
        assert!(written.contains("ytsearch"));
        fs::remove_file(&path).unwrap();
        sync();
        resume_history_mirror(&store, &history, &settings).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), written);
        fs::remove_file(&path).unwrap();
        set_mirror_options(&store, "history", false);
        assert!(resume_history_mirror(&store, &history, &settings).is_err());
        assert!(!path.exists());
    }

    /// Save a file the way a player does that knows none of Burrata's own lines.
    fn strip_file(file: &Path, keep: impl Fn(&str) -> bool) -> String {
        let text = fs::read_to_string(file).unwrap();
        let mut plain = String::new();
        let mut label = "";
        for line in text.lines().filter(|line| !line.starts_with("#BURRATA")) {
            if line.starts_with("#EXTINF:") {
                label = line;
            } else if line.starts_with('#') {
                plain.push_str(&format!("{line}\n"));
            } else if keep(label) {
                // Players write the durations they measured.
                let (_, names) = label.split_once(',').unwrap();
                plain.push_str(&format!("#EXTINF:201,{names}\n{line}\n"));
            }
        }
        fs::write(file, &plain).unwrap();
        plain
    }

    fn reopen(dir: &tempfile::TempDir, store: Store) -> Store {
        drop(store);
        crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap()
    }

    fn ordered_ids(store: &Store, id: &str) -> Vec<String> {
        store
            .list_tracks("collection", Some(id))
            .unwrap()
            .into_iter()
            .map(|track| track.id)
            .collect()
    }

    fn library_listings(store: &Store) -> Vec<Track> {
        store.list_tracks("library", None).unwrap()
    }

    #[test]
    fn placeholders_of_one_file_mean_nothing_in_another() {
        let (dir, store, settings, playlists, songs) = liked_fixture();
        let others = [4, 5].map(streamed);
        let playlist = store.create_collection("Set").unwrap();
        store
            .replace_playlist_entries(&playlist.id, &others)
            .unwrap();
        // Saved by an earlier version, which took a placeholder for an address.
        let mut stale = streamed(9);
        stale.id = "import:stale".into();
        stale.provider = "import".into();
        stale.provider_id = "stale".into();
        stale.source_url = "burrata://track/t1".into();
        stale.provenance = serde_json::json!({"playlistEntry":"burrata://track/t1"});
        let shelf = store.create_collection("Shelf").unwrap();
        store
            .replace_playlist_entries(&shelf.id, std::slice::from_ref(&stale))
            .unwrap();
        for id in [playlist.id.as_str(), "favorites"] {
            set_mirror_options(&store, id, true);
        }
        assert!(force_sync(&store, &settings).warnings.is_empty());
        let set = PathBuf::from(&read_state(&store).unwrap().mirror_paths[&playlist.id]);
        let liked = playlists.join("Liked Songs.m3u8");
        let known = library_listings(&store).len();
        let all = songs.iter().map(|song| song.id.clone()).collect::<Vec<_>>();
        let set_ids = others
            .iter()
            .map(|song| song.id.clone())
            .collect::<Vec<_>>();
        let unchanged = |store: &Store, when: &str| {
            assert_eq!(ordered_ids(store, &playlist.id), set_ids, "{when}");
            assert_eq!(song_ids(store, "favorites", None), all, "{when}");
            let library = library_listings(store);
            assert_eq!(library.len(), known, "{when}");
            assert!(library
                .iter()
                .all(|track| track.id == stale.id || !track.source_url.starts_with("burrata:")));
            assert_eq!(ordered_ids(store, &shelf.id), ["import:stale"], "{when}");
        };
        let stripped = strip_file(&set, |_| true);
        assert!(stripped.contains("burrata://track/t1"));
        let status = force_sync(&store, &settings);
        assert!(status.warnings.is_empty(), "{:?}", status.warnings);
        unchanged(&store, "playlist");
        strip_file(&liked, |_| true);
        let status = force_sync(&store, &settings);
        assert!(status.warnings.is_empty(), "{:?}", status.warnings);
        unchanged(&store, "favorites");
        let store = reopen(&dir, store);
        assert!(force_sync(&store, &settings).warnings.is_empty());
        unchanged(&store, "restart");

        // The songs of another file, saved over this one, are not this file's songs.
        fs::write(&liked, &stripped).unwrap();
        let status = force_sync(&store, &settings);
        assert!(status.paused_mirrors.contains(&"favorites".to_owned()));
        assert_eq!(fs::read_to_string(&liked).unwrap(), stripped);
        unchanged(&store, "another file");

        // A song liked since the file was written leaves its numbers without meaning.
        fs::remove_file(&liked).unwrap();
        resume_playlist_mirror(&store, &settings, "favorites").unwrap();
        strip_file(&liked, |label| !label.contains("Song 2"));
        let kept = streamed(1);
        store.set_favorite(&kept, false).unwrap();
        let status = force_sync(&store, &settings);
        assert!(status.paused_mirrors.contains(&"favorites".to_owned()));
        assert_eq!(song_ids(&store, "favorites", None), all[1..]);
        store.set_favorite(&kept, true).unwrap();

        // An edit in such a player still counts.
        let status = force_sync(&store, &settings);
        assert!(status.warnings.is_empty(), "{:?}", status.warnings);
        assert_eq!(
            song_ids(&store, "favorites", None),
            [all[0].clone(), all[2].clone()]
        );
    }

    #[test]
    fn songs_of_one_name_keep_their_own_id_across_files_and_restarts() {
        const PAGE: &str = "https://open.spotify.com/track/4uLU6hMCjMI75M1A2tKUQ";
        let song = |mark: &str, number: usize| {
            let mut track = streamed(number);
            track.title = "Same".into();
            track.source_url = String::new();
            match mark {
                "page" => track.source_url = format!("{PAGE}{number}"),
                "code" => track.isrc = Some(format!("USABC240000{number}")),
                _ => {}
            }
            let link = (mark == "link").then(|| format!("https://example.invalid/{number}"));
            file_entry(&track, link.as_deref())
        };
        for mark in ["page", "code", "link"] {
            for numbers in [[1, 2], [2, 1]] {
                for favorites in [false, true] {
                    let (dir, mut store, settings, playlists, songs) = liked_fixture();
                    // The names alone are in the library already.
                    let bare = file_entry(&song("", 0).track.to_track(), None)
                        .track
                        .to_track();
                    let shelf = store.create_collection("Shelf").unwrap();
                    store.replace_playlist_entries(&shelf.id, &[bare]).unwrap();
                    let sets = [1, 2].map(|number| {
                        let set = store.create_collection(&format!("Set {number}")).unwrap();
                        store
                            .replace_playlist_entries(&set.id, &songs[..1])
                            .unwrap();
                        set.id
                    });
                    assert!(force_sync(&store, &settings).warnings.is_empty());
                    // A playlist's file can move as its songs change.
                    let file = |store: &Store, index: usize| {
                        if index == 1 && favorites {
                            return playlists.join("Liked Songs.m3u8");
                        }
                        PathBuf::from(&read_state(store).unwrap().mirror_paths[&sets[index]])
                    };
                    let ids = |store: &Store| {
                        let mut found = Vec::new();
                        for (index, set) in sets.iter().enumerate() {
                            let tracks = if index == 1 && favorites {
                                store.list_tracks("favorites", None).unwrap()
                            } else {
                                store.list_tracks("collection", Some(set)).unwrap()
                            };
                            found.push(
                                tracks
                                    .into_iter()
                                    .filter(|track| track.title == "Same")
                                    .map(|track| track.id)
                                    .collect::<Vec<_>>(),
                            );
                        }
                        found
                    };
                    let add = |file: &Path, number: usize| {
                        let mut entries =
                            crate::portable_playlist::parse(&fs::read_to_string(file).unwrap())
                                .unwrap()
                                .entries;
                        entries.push(song(mark, number));
                        write_playlist(file, entries);
                    };
                    let what = format!("{mark} {numbers:?} {favorites}");
                    for (index, number) in numbers.into_iter().enumerate() {
                        add(&file(&store, index), number);
                        let status = force_sync(&store, &settings);
                        assert!(status.warnings.is_empty(), "{:?}", status.warnings);
                        store = reopen(&dir, store);
                    }
                    let first = ids(&store);
                    assert!(first.iter().all(|ids| ids.len() == 1), "{what} {first:?}");
                    assert_ne!(first[0], first[1], "{what}");
                    assert_ne!(first[0], ordered_ids(&store, &shelf.id), "{what}");
                    assert!(force_sync(&store, &settings).warnings.is_empty());
                    assert_eq!(ids(&store), first, "{what}");
                    if mark == "page" {
                        for (index, number) in numbers.into_iter().enumerate() {
                            let text = fs::read_to_string(file(&store, index)).unwrap();
                            assert!(text.contains(&format!("{PAGE}{number}")), "{what}");
                        }
                    }
                    // Taken out and put in again it is the same song, not another copy of it.
                    let library = library_listings(&store).len();
                    edit_file(&file(&store, 1), |_, entry| entry.track.title == "Same");
                    assert!(force_sync(&store, &settings).warnings.is_empty());
                    assert!(ids(&store)[1].is_empty(), "{what}");
                    store = reopen(&dir, store);
                    add(&file(&store, 1), numbers[1]);
                    assert!(force_sync(&store, &settings).warnings.is_empty());
                    assert_eq!(ids(&store), first, "{what}");
                    assert_eq!(library_listings(&store).len(), library, "{what}");
                }
            }
        }
    }

    /// Songs of one name that are new in the same file: told by a code, a page or a link, by their length only, and
    /// by nothing. None is in the library, so only the file itself can keep them apart.
    #[test]
    fn new_songs_of_one_name_in_one_file_keep_apart_and_repeats_stay_one_song() {
        let kinds = |mark: &str| {
            let song = |album: &str, seconds: Option<f64>| Track {
                artist: "Artist".into(),
                title: "Same".into(),
                album: Some(album.into()),
                duration_seconds: seconds,
                ..Track::default()
            };
            let mut told = song("Told", Some(420.0));
            match mark {
                "page" => {
                    told.source_url =
                        "https://open.spotify.com/track/4uLU6hMCjMI75M1A2tKUQ1".into();
                }
                "code" => told.isrc = Some("USABC2400001".into()),
                _ => {}
            }
            let link = (mark == "link").then_some("https://example.invalid/told");
            vec![
                file_entry(&song("Short", Some(180.0)), None),
                file_entry(&told, link),
                file_entry(&song("Long", Some(600.0)), None),
                file_entry(&song("Bare", None), None),
            ]
        };
        for mark in ["page", "code", "link"] {
            for way in ["import", "review", "playlist", "favorites"] {
                if mark == "link" && (way == "import" || way == "review") {
                    // Those do not take over links of files with Burrata's own lines.
                    continue;
                }
                let mut orders = Vec::new();
                for order in [[0, 1, 2, 3], [3, 2, 1, 0]] {
                    let what = format!("{mark} {way} {order:?}");
                    let (dir, store, settings, playlists, songs) = liked_fixture();
                    let entries = order
                        .iter()
                        .chain(&order)
                        .map(|index| kinds(mark)[*index].clone())
                        .collect::<Vec<_>>();
                    let file = playlists.join("New.m3u8");
                    let read = |store: &Store, view: &str, id: Option<&str>| {
                        let mut found = Vec::new();
                        for track in store.list_tracks(view, id).unwrap() {
                            if track.title == "Same" {
                                found.push((track.album.clone().unwrap(), track.id));
                            }
                        }
                        found
                    };
                    let mut view = "collection";
                    let set = store.create_collection("Set").unwrap().id;
                    store.replace_playlist_entries(&set, &songs[..1]).unwrap();
                    let mut id = Some(set.clone());
                    if way == "import" || way == "review" {
                        let mut playlist = crate::portable_playlist::PlaylistInput {
                            id: "p1".into(),
                            name: "New".into(),
                            ..Default::default()
                        };
                        playlist.entries = entries;
                        let text =
                            crate::portable_playlist::serialize(&playlist, &Default::default())
                                .unwrap();
                        if way == "import" {
                            fs::write(&file, text).unwrap();
                            for _ in 0..2 {
                                // The second time every song is known.
                                let imported = playlist_files::import_local_playlist(
                                    &settings,
                                    &store,
                                    &file.to_string_lossy(),
                                )
                                .unwrap()
                                .collection
                                .id;
                                let before = id.replace(imported);
                                if before.as_deref() != Some(set.as_str()) {
                                    assert_eq!(
                                        read(&store, view, before.as_deref()),
                                        read(&store, view, id.as_deref()),
                                        "{what}"
                                    );
                                }
                            }
                            fs::remove_file(&file).unwrap();
                        } else {
                            let input = crate::portable_playlist::parse(&text).unwrap();
                            let tracks = resolve_portable_import_tracks(&store, &input).unwrap().0;
                            store.replace_playlist_entries(&set, &tracks).unwrap();
                            let again = resolve_portable_import_tracks(&store, &input).unwrap().0;
                            let ids = |tracks: &[Track]| {
                                tracks
                                    .iter()
                                    .map(|track| track.id.clone())
                                    .collect::<Vec<_>>()
                            };
                            assert_eq!(ids(&tracks), ids(&again), "{what}");
                        }
                    } else {
                        assert!(force_sync(&store, &settings).warnings.is_empty());
                        let file = if way == "favorites" {
                            view = "favorites";
                            id = None;
                            playlists.join("Liked Songs.m3u8")
                        } else {
                            PathBuf::from(&read_state(&store).unwrap().mirror_paths[&set])
                        };
                        let mut all =
                            crate::portable_playlist::parse(&fs::read_to_string(&file).unwrap())
                                .unwrap()
                                .entries;
                        all.extend(entries);
                        write_playlist(&file, all);
                    }
                    let status = force_sync(&store, &settings);
                    assert!(status.warnings.is_empty(), "{what} {:?}", status.warnings);
                    let first = read(&store, view, id.as_deref());
                    let songs = first
                        .iter()
                        .cloned()
                        .collect::<std::collections::BTreeSet<_>>();
                    // Four songs, each with its own data, in two places each outside of the favorites.
                    let albums = songs
                        .iter()
                        .map(|(album, _)| album.as_str())
                        .collect::<Vec<_>>();
                    assert_eq!(albums, ["Bare", "Long", "Short", "Told"], "{what}");
                    let ids = songs.iter().map(|(_, id)| id).collect::<HashSet<_>>();
                    assert_eq!(ids.len(), 4, "{what}");
                    if way != "favorites" {
                        assert_eq!(first.len(), 8, "{what}");
                        assert_eq!(first[..4], first[4..], "{what}");
                    }
                    let store = reopen(&dir, store);
                    for _ in 0..2 {
                        assert!(force_sync(&store, &settings).warnings.is_empty(), "{what}");
                        assert_eq!(read(&store, view, id.as_deref()), first, "{what}");
                    }
                    orders.push(songs);
                }
                assert!(
                    orders.iter().all(|songs| *songs == orders[0]),
                    "{mark} {way}"
                );
            }
        }
    }

    #[test]
    fn a_song_read_as_a_web_address_keeps_the_id_of_that_address() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let mut song = streamed(1);
        store.save_track(&song).unwrap();
        song.source_url = "https://example.invalid/the-same-page-written-otherwise".into();
        let named = name_read_songs(
            &store,
            vec![ReadSong::New(song.clone()), ReadSong::New(song.clone())],
        )
        .unwrap();
        assert!(named.iter().all(|track| track.id == song.id));
    }

    #[test]
    fn songs_told_apart_by_an_older_version_keep_their_ids() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        let song = |isrc: &str, seconds: f64| {
            let track = Track {
                title: "Ｓｏｎｇ".into(),
                artist: "ＡＢＣ".into(),
                isrc: Some(isrc.into()),
                duration_seconds: Some(seconds),
                ..Track::default()
            };
            crate::portable_playlist::PortableTrack::from_track(&track).to_track()
        };
        let read = || [song("USABC2400001", 180.0), song("USABC2400002", 245.0)];
        // The ids as every version so far has written them.
        let plain = format!("import:{}", digest("ａｂｃ\nｓｏｎｇ\n".as_bytes()));
        let own = digest(format!("{plain}\nisrc:USABC2400002").as_bytes());
        let ids = [plain, format!("import:{own}")];
        let named = |store: &Store, songs: Vec<Track>| {
            let songs = songs.into_iter().map(ReadSong::New).collect();
            let named = name_read_songs(store, songs).unwrap();
            named.into_iter().map(|track| track.id).collect::<Vec<_>>()
        };
        {
            let store = crate::storage_open::open_store(&path).unwrap();
            assert_eq!(named(&store, read().to_vec()), ids);
            for (mut track, id) in read().into_iter().zip(&ids) {
                track.id = id.clone();
                track.provider_id = id["import:".len()..].to_owned();
                store.save_track(&track).unwrap();
            }
        }
        let store = crate::storage_open::open_store(&path).unwrap();
        let [first, second] = read();
        assert_eq!(named(&store, vec![first.clone(), second.clone()]), ids);
        assert_eq!(
            named(&store, vec![second.clone(), first.clone()]),
            [ids[1].clone(), ids[0].clone()]
        );
        assert_eq!(named(&store, vec![second]), [ids[1].clone()]);
        assert_eq!(named(&store, vec![first]), [ids[0].clone()]);
    }

    #[test]
    fn an_edited_file_with_another_length_for_one_code_means_another_song() {
        let song = |seconds: f64| {
            let text = format!("artist,title,isrc,duration\nExample,Song,USABC2400001,{seconds}\n");
            crate::imports::parse(&text, "csv").unwrap().remove(0)
        };
        for (own, other) in [(180.0, 245.0), (245.0, 180.0)] {
            let dir = tempfile::tempdir().unwrap();
            let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
            let file = dir.path().join("case.m3u8");
            let resolve = |entries: &[&Track], current: &[Track]| {
                let entries = entries.iter().map(|track| file_entry(track, None));
                write_playlist(&file, entries.collect());
                let text = fs::read_to_string(&file).unwrap();
                resolve_mirror_edit(&store, &text, dir.path(), current, None)
                    .unwrap()
                    .0
            };
            let here = store.save_track(&song(own)).unwrap();
            let edited = resolve(&[&song(other)], std::slice::from_ref(&here));
            assert_eq!(edited.len(), 1);
            assert_ne!(edited[0].id, here.id, "{own} {other}");
            assert_eq!(edited[0].duration_seconds, Some(other));
            // With both there, each entry is its own song in either order.
            let there = store.save_track(&edited[0]).unwrap();
            let both = [here.clone(), there.clone()];
            for order in [[&here, &there], [&there, &here]] {
                let read = resolve(&order, &both);
                assert_eq!(read.len(), 2);
                for (read, expected) in read.iter().zip(order) {
                    assert_eq!(read.id, expected.id, "{own} {other}");
                }
            }
        }
    }

    #[test]
    fn an_equal_catalog_id_is_one_song_whatever_its_length() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let read = |seconds: f64| {
            let track = Track {
                id: "spotify:4uLU6hMCjMI75M1A2tKUQC".into(),
                provider: "spotify".into(),
                provider_id: "4uLU6hMCjMI75M1A2tKUQC".into(),
                source_url: "https://open.spotify.com/track/4uLU6hMCjMI75M1A2tKUQC".into(),
                isrc: Some("USABC2400001".into()),
                duration_seconds: Some(seconds),
                ..streamed(1)
            };
            crate::portable_playlist::PortableTrack::from_track(&track).to_track()
        };
        let first = read(180.0);
        assert!(SongEvidence::of(&first)
            .keys
            .iter()
            .any(|key| key.0 == "spotify.track"));
        store.save_track(&first).unwrap();
        for seconds in [186.0, 245.0] {
            let named = name_read_songs(&store, vec![ReadSong::New(read(seconds))]).unwrap();
            assert_eq!(named[0].id, first.id, "{seconds}");
        }
    }

    #[test]
    fn two_recordings_of_one_name_reach_another_device_as_two() {
        for code in ["USABC2400002", "USABC2400001"] {
            two_recordings_reach_another_device(code);
        }
    }

    fn two_recordings_reach_another_device(second_code: &str) {
        let text = format!(
            "artist,title,isrc,duration\nExample,Song,,\n\
            Example,Song,USABC2400001,180\nExample,Song,{second_code},245\n"
        );
        let bare = crate::imports::parse("Example - Song", "tracklist").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let open = |name: &str| {
            let store = crate::storage_open::open_store(&dir.path().join(name)).unwrap();
            store.save_track(&bare[0]).unwrap();
            store
        };
        let (here, there) = (open("here.sqlite"), open("there.sqlite"));
        let songs = crate::imports::parse(&text, "csv").unwrap();
        let songs = here.name_imported_songs(songs).unwrap();
        let list = here.create_collection("Set").unwrap().id;
        here.append_playlist_entries(&list, &songs).unwrap();
        let members = here.list_tracks("collection", Some(&list)).unwrap();
        let input = crate::portable_playlist::PlaylistInput::from_tracks("Set", &members);
        let file = crate::portable_playlist::serialize(&input, &Default::default()).unwrap();
        let input = crate::portable_playlist::parse(&file).unwrap();
        let list = there.create_collection("Set").unwrap().id;
        for _ in 0..2 {
            let received = resolve_portable_import_tracks(&there, &input).unwrap().0;
            there.replace_playlist_entries(&list, &received).unwrap();
            let received = there.list_tracks("collection", Some(&list)).unwrap();
            let told = |tracks: &[Track]| {
                let tell =
                    |track: &Track| (track.id.clone(), track.isrc.clone(), track.duration_seconds);
                tracks.iter().map(tell).collect::<Vec<_>>()
            };
            if second_code != "USABC2400001" {
                assert_eq!(told(&received), told(&members));
            }
            let lengths = received.iter().map(|track| track.duration_seconds);
            assert_eq!(lengths.collect::<Vec<_>>(), [Some(180.0), Some(245.0)]);
            assert_ne!(received[0].id, received[1].id);
        }
    }

    #[test]
    fn a_translated_song_is_the_one_in_the_library_only_by_its_recording_code() {
        let code = Some("KRB819900149");
        let local = |title: &str, artist: &str, isrc: Option<&str>, seconds: f64| Track {
            title: title.into(),
            artist: artist.into(),
            isrc: isrc.map(str::to_owned),
            duration_seconds: Some(seconds),
            ..Track::default()
        };
        let request = local("Red Dragonfly", "Cho Yong Pil", code, 327.0);
        let portable = crate::portable_playlist::PortableTrack::from_track(&request);
        let same = |song: Track| portable_identity_matches(&portable, &song);
        assert!(same(local("고추잠자리", "Cho Yong Pil", code, 327.0)));
        assert!(same(local("Red Dragonfly", "조용필", code, 328.0)));
        // With no name in common the code alone does not do.
        assert!(!same(local("고추잠자리", "조용필", code, 327.0)));
        let with = |mut song: Track, album: &str, recording: &str| {
            song.album = Some(album.into());
            song.source_url = format!("https://musicbrainz.org/recording/{recording}");
            song
        };
        let (one, two) = (
            "0000004d-0183-49b0-beff-4f1c8b6b0b4a",
            "0000004e-0183-49b0-beff-4f1c8b6b0b4a",
        );
        let request = with(request.clone(), "30th Anniversary", one);
        let portable = crate::portable_playlist::PortableTrack::from_track(&request);
        assert_eq!(recording_keys(&portable).len(), 2);
        let same_as = |song: Track| portable_identity_matches(&portable, &song);
        let both = || local("고추잠자리", "조용필", code, 327.0);
        assert!(same_as(with(both(), "Another Album", one)));
        assert!(!same_as(with(both(), "30th Anniversary", two)));
        assert!(!same_as(with(
            local("고추잠자리", "Cho Yong Pil", code, 327.0),
            "30th Anniversary",
            two
        )));
        // The name of the album says nothing, but a performer both name does.
        let mut no_page = with(both(), "30th Anniversary", one);
        no_page.source_url.clear();
        assert!(!same_as(no_page.clone()));
        no_page.provenance = serde_json::json!({"artistCredits":[{"name":"조용필"},
            {"name":"Cho Yong Pil"}]});
        assert!(same_as(no_page));
        for other in [
            local("고추잠자리", "Cho Yong Pil", None, 327.0),
            local("고추잠자리", "Cho Yong Pil", Some("KRB819900150"), 327.0),
            local("고추잠자리", "Cho Yong Pil", code, 331.0),
            local("Blue Dragonfly", "Cho Yong Pil", code, 327.0),
            local("Red Dragonfly", "Someone Else", code, 327.0),
            Track {
                version: Some("Live".into()),
                ..local("고추잠자리", "Cho Yong Pil", code, 327.0)
            },
            Track {
                duration_seconds: None,
                ..local("고추잠자리", "Cho Yong Pil", code, 327.0)
            },
        ] {
            let told = format!("{} {} {:?}", other.title, other.artist, other.isrc);
            assert!(!same(other), "{told}");
        }
    }

    /// A song that is there is not another one of its name with a clearly different length.
    #[test]
    fn a_song_of_another_length_is_not_the_one_that_was_there() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let song = |seconds: Option<f64>| Track {
            duration_seconds: seconds,
            ..streamed(1)
        };
        for (own, other, same) in [
            (Some(180.0), Some(600.0), false),
            (Some(180.0), Some(182.0), true),
            (Some(180.0), None, true),
            (None, Some(180.0), false),
        ] {
            let current = [song(own)];
            store.save_track(&current[0]).unwrap();
            let mut bare = song(other);
            bare.source_url.clear();
            let file = dir.path().join("case.m3u8");
            write_playlist(
                &file,
                vec![file_entry(&current[0], None), file_entry(&bare, None)],
            );
            let text = fs::read_to_string(&file).unwrap();
            let tracks = resolve_mirror_edit(&store, &text, dir.path(), &current, None)
                .unwrap()
                .0;
            assert_eq!(tracks[0].id, current[0].id);
            assert_eq!(tracks[1].id == current[0].id, same, "{own:?} {other:?}");
        }
    }

    #[test]
    fn plain_files_tell_songs_apart_by_link_or_wait_for_review() {
        let (dir, store, _, _, _) = liked_fixture();
        let twin = |number: usize, link: Option<&str>| {
            let mut track = streamed(number);
            track.title = "Same name".into();
            if let Some(link) = link {
                track.provenance = serde_json::json!({"candidateUrl":link});
            }
            track
        };
        let resolve = |current: &[Track], kept: &[Track]| {
            resolve_mirror_edit(
                &store,
                &render_named_m3u("Set", kept, ""),
                dir.path(),
                current,
                None,
            )
            .map(|(tracks, _, _)| tracks.into_iter().map(|track| track.id).collect::<Vec<_>>())
        };
        let linked = [
            twin(11, Some("https://youtu.be/aaaaaaaaaaa")),
            twin(12, Some("https://youtu.be/bbbbbbbbbbb")),
        ];
        assert_eq!(resolve(&linked, &linked[1..]).unwrap(), ["spotify:song-12"]);
        assert_eq!(resolve(&linked, &linked[..1]).unwrap(), ["spotify:song-11"]);
        let alike = [twin(11, None), twin(12, None)];
        assert!(resolve(&alike, &alike[1..]).is_err());
        assert_eq!(resolve(&alike, &alike).unwrap().len(), 2);
    }

    #[test]
    fn a_conflicted_file_moved_away_is_written_again_the_way_the_warning_says() {
        // Not Burrata's: moving it is enough.
        let (_dir, store, settings, playlists, _) = liked_fixture();
        let liked = playlists.join("Liked Songs.m3u8");
        fs::write(&liked, "mine").unwrap();
        let warnings = force_sync(&store, &settings).warnings;
        assert!(
            warnings
                .iter()
                .any(|warning| warning.ends_with("then sync again")),
            "{warnings:?}"
        );
        fs::rename(&liked, playlists.join("mine.txt")).unwrap();
        assert!(force_sync(&store, &settings).warnings.is_empty());
        assert!(liked.is_file());

        // Burrata's own, changed: it is restored by hand, a section by its own key.
        let playlist = store.create_collection("Set").unwrap();
        store
            .append_playlist_entries(&playlist.id, &[streamed(1), streamed(2)])
            .unwrap();
        let section = add_section(&store, &playlist.id);
        force_sync(&store, &settings);
        let key = section_mirror_key(&playlist.id, &section);
        let paths = read_state(&store).unwrap().mirror_paths;
        for id in ["favorites", playlist.id.as_str(), key.as_str()] {
            let file = Path::new(&paths[id]);
            fs::write(file, b"caf\xe9").unwrap();
            let status = force_sync(&store, &settings);
            assert!(status.paused_mirrors.iter().any(|paused| paused == id));
            assert!(status
                .warnings
                .iter()
                .any(|warning| warning.ends_with("then choose Restore M3U")));
            // Restoring the playlist does not remove an edited section file either.
            for restore in [id, playlist.id.as_str()] {
                if restore != id && id != key {
                    continue;
                }
                assert!(resume_playlist_mirror(&store, &settings, restore).is_err());
                assert_eq!(fs::read(file).unwrap(), b"caf\xe9");
            }
            fs::rename(file, file.with_extension("bak")).unwrap();
            assert!(!force_sync(&store, &settings).warnings.is_empty());
            assert!(!file.exists());
            resume_playlist_mirror(&store, &settings, id).unwrap();
            assert!(fs::read_to_string(file).unwrap().contains("Song 2"));
            assert!(force_sync(&store, &settings).warnings.is_empty());
        }
    }

    #[test]
    fn restoring_the_history_refuses_an_edited_file_and_writes_a_moved_one() {
        let temp = tempfile::tempdir().unwrap();
        let (store, history, settings, path, body) = history_mirror_fixture(temp.path());
        store.save_settings(&settings).unwrap();
        force_sync_playlists_with_history(&store, &settings, &history).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), body);
        for edited in [&b"#EXTM3U\n# my note\n"[..], b"caf\xe9"] {
            fs::write(&path, edited).unwrap();
            let status = force_sync_playlists_with_history(&store, &settings, &history).unwrap();
            assert!(status.paused_mirrors.contains(&"history".to_owned()));
            assert!(resume_history_mirror(&store, &history, &settings)
                .unwrap_err()
                .contains("external edits"));
            assert_eq!(fs::read(&path).unwrap(), edited);
        }
        fs::rename(&path, path.with_extension("bak")).unwrap();
        resume_history_mirror(&store, &history, &settings).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), body);
    }

    #[test]
    fn a_playlist_file_burrata_did_not_write_is_not_taken_over() {
        let (_dir, store, settings, playlists, songs) = liked_fixture();
        let playlist = store.create_collection("Set").unwrap();
        store
            .replace_playlist_entries(&playlist.id, &songs)
            .unwrap();
        let file = playlists
            .join("Spotify")
            .join(format!("{}.m3u8", playlist.id));
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let text = "#EXTM3U\n#EXTINF:1,Someone - Else\nhttps://example.invalid/x\n";
        fs::write(&file, text).unwrap();
        let status = force_sync(&store, &settings);
        assert!(status.paused_mirrors.contains(&playlist.id));
        assert_eq!(fs::read_to_string(&file).unwrap(), text);
        assert_eq!(song_ids(&store, "collection", Some(&playlist.id)).len(), 3);
    }

    #[test]
    fn moving_a_playlist_never_replaces_a_file_already_at_the_new_place() {
        let (_dir, store, settings, playlists, songs) = liked_fixture();
        let playlist = store.create_collection("Set").unwrap();
        store
            .replace_playlist_entries(&playlist.id, &songs)
            .unwrap();
        force_sync(&store, &settings);
        let old = PathBuf::from(&read_state(&store).unwrap().mirror_paths[&playlist.id]);
        let written = fs::read(&old).unwrap();
        let new = playlists
            .join("Elsewhere")
            .join(format!("{}.m3u8", playlist.id));
        fs::create_dir_all(new.parent().unwrap()).unwrap();
        for bytes in [&b"#EXTM3U\n# my own list\n"[..], b"caf\xe9"] {
            fs::write(&new, bytes).unwrap();
            if bytes[0] == b'#' {
                move_to_folder(&store, &playlist.id, "Elsewhere");
            }
            let status = force_sync(&store, &settings);
            assert!(status.paused_mirrors.contains(&playlist.id));
            assert_eq!(fs::read(&new).unwrap(), bytes);
            assert_eq!(fs::read(&old).unwrap(), written);
        }
        fs::remove_file(&new).unwrap();
        assert!(force_sync(&store, &settings).warnings.is_empty());
        assert!(new.is_file() && !old.exists());
    }

    #[test]
    fn moving_a_sectioned_playlist_keeps_a_different_section_file_at_the_new_place() {
        let (_dir, store, settings, playlists, songs) = liked_fixture();
        let playlist = store.create_collection("Set").unwrap();
        store.append_playlist_entries(&playlist.id, &songs).unwrap();
        let section = add_section(&store, &playlist.id);
        force_sync(&store, &settings);
        let key = section_mirror_key(&playlist.id, &section);
        let old = PathBuf::from(&read_state(&store).unwrap().mirror_paths[&key]);
        let written = fs::read(&old).unwrap();
        let new = playlists
            .join("Elsewhere")
            .join(&playlist.id)
            .join("Sections")
            .join(old.file_name().unwrap());
        fs::create_dir_all(new.parent().unwrap()).unwrap();
        let mut edited = written.clone();
        edited.extend_from_slice(b"# my own note\n");
        fs::write(&new, &edited).unwrap();
        move_to_folder(&store, &playlist.id, "Elsewhere");
        for _ in 0..2 {
            let status = force_sync(&store, &settings);
            assert_eq!(fs::read(&new).unwrap(), edited);
            assert_eq!(fs::read(&old).unwrap(), written);
            assert!(status.paused_mirrors.contains(&key));
        }
        // An untouched copy of Burrata's own file is no obstacle.
        fs::write(&new, &written).unwrap();
        assert!(force_sync(&store, &settings).warnings.is_empty());
        assert!(new.is_file() && !old.exists());

        // A section file that cannot be decoded is kept and stops nothing else.
        fs::write(&new, b"caf\xe9").unwrap();
        let status = force_sync(&store, &settings);
        assert!(status.paused_mirrors.contains(&key));
        assert_eq!(fs::read(&new).unwrap(), b"caf\xe9");
    }

    #[test]
    fn a_playlist_too_large_for_a_file_does_not_stop_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let settings = Settings {
            music_directory: dir.path().join("Music").to_string_lossy().into_owned(),
            ..Settings::default()
        };
        store.save_settings(&settings).unwrap();
        let track = |index: usize, title: String| Track {
            id: format!("fixture:large-{index}"),
            provider: "fixture".into(),
            provider_id: format!("large-{index}"),
            title,
            artist: "Fixture artist".into(),
            ..Track::default()
        };
        let large = store.create_collection("A large list").unwrap();
        let songs: Vec<Track> = (0..1_500)
            .map(|index| track(index, format!("{index} {}", "long title ".repeat(140))))
            .collect();
        store.replace_playlist_entries(&large.id, &songs).unwrap();
        let small = store.create_collection("Z small list").unwrap();
        store
            .replace_playlist_entries(&small.id, &[track(9_999, "Short".into())])
            .unwrap();
        let mut state = SyncState::default();
        let mut warnings = Vec::new();
        write_mirrors(&store, &settings, &mut state, &mut warnings, None).unwrap();
        assert!(!state.mirror_paths.contains_key(&large.id));
        assert!(Path::new(&state.mirror_paths[&small.id]).is_file());
        assert!(state.mirror_paths.contains_key("favorites"));
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].starts_with("A large list: "), "{warnings:?}");

        // Not tried again until it changes; then it is written.
        warnings.clear();
        write_mirrors(&store, &settings, &mut state, &mut warnings, None).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        store
            .replace_playlist_entries(&large.id, &songs[..5])
            .unwrap();
        write_mirrors(&store, &settings, &mut state, &mut warnings, None).unwrap();
        assert!(Path::new(&state.mirror_paths[&large.id]).is_file());

        // The same for Liked Songs.
        for song in &songs {
            store.set_favorite(song, true).unwrap();
        }
        warnings.clear();
        write_mirrors(&store, &settings, &mut state, &mut warnings, None).unwrap();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].starts_with("Liked Songs: "), "{warnings:?}");
    }

    #[test]
    fn mirror_options_view_detects_legacy_search_fallback_only_on_bound_managed_m3u() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let music = dir.path().join("Music");
        let settings = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            ..Settings::default()
        };
        store.save_settings(&settings).unwrap();
        let collection = store.create_collection("Legacy format fixture").unwrap();
        let track = Track {
            id: "fixture:legacy-format-fixture-track".into(),
            provider: "fixture".into(),
            provider_id: "legacy-format-fixture-track".into(),
            title: "Legacy fallback fixture".into(),
            artist: "Qualification artist".into(),
            ..Track::default()
        };
        store
            .replace_playlist_entries(&collection.id, &[track.clone()])
            .unwrap();
        let mut state = SyncState::default();
        let mut warnings = Vec::new();
        write_mirrors(&store, &settings, &mut state, &mut warnings, None).unwrap();
        let path = PathBuf::from(&state.mirror_paths[&collection.id]);

        let legacy = render_named_m3u(
            &collection.name,
            &[track.clone()],
            &settings.music_directory,
        );
        fs::write(&path, &legacy).unwrap();
        state
            .mirror_hashes
            .insert(collection.id.clone(), digest(legacy.as_bytes()));
        persist_state(&store, &state).unwrap();
        let view =
            crate::playlist_mirror_options::get_playlist_mirror_options(&store, &collection.id)
                .unwrap();
        assert!(view.defaults.include_ytdlp_search);
        assert!(view.effective.include_ytdlp_search);

        let portable = render_managed_playlist_m3u(
            &store,
            &collection.id,
            &collection.name,
            &[track],
            path.parent().unwrap(),
        )
        .unwrap();
        fs::write(&path, &portable).unwrap();
        state
            .mirror_hashes
            .insert(collection.id.clone(), digest(portable.as_bytes()));
        persist_state(&store, &state).unwrap();
        let view =
            crate::playlist_mirror_options::get_playlist_mirror_options(&store, &collection.id)
                .unwrap();
        assert!(!view.defaults.include_ytdlp_search);
        assert!(!view.effective.include_ytdlp_search);
    }

    fn history_mirror_fixture(
        root: &Path,
    ) -> (
        Store,
        crate::playback_history::PlaybackHistory,
        Settings,
        PathBuf,
        String,
    ) {
        let store = crate::storage_open::open_store(&root.join("db.sqlite")).unwrap();
        let history =
            crate::playback_history::PlaybackHistory::open(&root.join("history.sqlite")).unwrap();
        let track = Track {
            id: "fixture-history-track".into(),
            provider: "fixture".into(),
            title: "Synthetic History Entry".into(),
            artist: "Qualification Artist".into(),
            duration_seconds: Some(20.0),
            ..Track::default()
        };
        history
            .record("fixture-history-session", "fixture", &track, None)
            .unwrap();
        let input = history_playlist_input(&history, None).unwrap();
        let document = history_mirror_documents(&input, None).unwrap();
        assert_eq!(document.len(), 1);
        let music = root.join("CurrentMusic");
        let settings = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            ..Settings::default()
        };
        let directory = mirrors_dir(&settings).unwrap();
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("Listening History.m3u8");
        let body = document[0].body.clone();
        (store, history, settings, path, body)
    }

    fn section_mirror_relink_fixture(
        root: &Path,
    ) -> (Store, Settings, String, String, PathBuf, String) {
        let store = crate::storage_open::open_store(&root.join("db.sqlite")).unwrap();
        let track = Track {
            id: "fixture:section-relink-track".into(),
            provider: "fixture".into(),
            provider_id: "section-relink-track".into(),
            title: "Synthetic Section Track".into(),
            artist: "Qualification Artist".into(),
            duration_seconds: Some(30.0),
            ..Track::default()
        };
        store.save_track(&track).unwrap();
        let collection = store.create_collection("Section Relink Playlist").unwrap();
        store
            .replace_playlist_entries(&collection.id, std::slice::from_ref(&track))
            .unwrap();
        crate::playlist_hierarchy::set_folder_ancestry(
            &store,
            &collection.id,
            &["Relink Sets".into(), "Nested".into()],
        )
        .unwrap();
        crate::playlist_hierarchy::set_sections(
            &store,
            &collection.id,
            &[crate::portable_playlist::NamedItem {
                name: "Side A".into(),
                ..Default::default()
            }],
        )
        .unwrap();
        let mut hierarchy = crate::playlist_hierarchy::load(&store).unwrap();
        let placement = hierarchy
            .playlists
            .iter_mut()
            .find(|placement| placement.collection_id == collection.id)
            .unwrap();
        let section_id = placement.sections[0].id.clone();
        let occurrence_id = store.list_playlist_occurrences(&collection.id).unwrap()[0]
            .occurrence_id
            .clone();
        if let Some(metadata) = placement
            .occurrences
            .iter_mut()
            .find(|metadata| metadata.id == occurrence_id)
        {
            metadata.section_id = Some(section_id.clone());
        } else {
            placement
                .occurrences
                .push(crate::playlist_hierarchy::OccurrenceMetadata {
                    id: occurrence_id,
                    section_id: Some(section_id.clone()),
                    ..Default::default()
                });
        }
        crate::playlist_hierarchy::save(&store, &hierarchy).unwrap();

        let music = root.join("CurrentMusic");
        fs::create_dir_all(&music).unwrap();
        let settings = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            playlist_mirroring_enabled: true,
            ..Settings::default()
        };
        let mut state = SyncState::default();
        let mut warnings = Vec::new();
        write_mirrors(&store, &settings, &mut state, &mut warnings, None).unwrap();
        assert!(warnings.is_empty());
        let key = section_mirror_key(&collection.id, &section_id);
        let path = PathBuf::from(&state.mirror_paths[&key]);
        let body = fs::read_to_string(&path).unwrap();
        let hash = digest(body.as_bytes());
        let projected_contents = body.clone();
        // A backup's original file may contain private data that was removed
        // from the share-safe projected snapshot. Preserve its hash as
        // provenance, but never use it as the active snapshot revision.
        let original_contents = format!("{body}\n# private source-only metadata\n");
        let original_hash = digest(original_contents.as_bytes());
        assert_ne!(original_hash, digest(projected_contents.as_bytes()));
        let projection = serde_json::json!({
            "schemaVersion": 1,
            "writesPaused": true,
            "sources": [],
            "mirrors": [],
            "sectionMirrors": [{
                "collectionId": collection.id,
                "sectionId": section_id,
                "hash": hash,
                "relinkHint": {"basename": path.file_name().unwrap().to_string_lossy()},
                "snapshots": [{
                    "sourceOriginalSha256": original_hash,
                    "contentsSha256": digest(projected_contents.as_bytes()),
                    "capturedAt": "2026-10-27T00:00:00Z",
                    "contents": projected_contents,
                }]
            }],
            "protectedCopies": []
        });
        store
            .save_playlist_sync_state(&serde_json::json!({
                "sources": {},
                "mirrorHashes": {},
                "mirrorPaths": {},
                "mirrorSnapshots": {},
                "protectedCopies": {},
                "writesPaused": true,
                "backupProjection": projection,
            }))
            .unwrap();
        (store, settings, collection.id, section_id, path, body)
    }

    #[test]
    fn reviewed_restore_relinks_exact_section_mirror_and_repeat_sync_is_stable() {
        let temp = tempfile::tempdir().unwrap();
        let (store, settings, collection_id, section_id, path, body) =
            section_mirror_relink_fixture(temp.path());
        let preview = preview_restored_playlist_sync(&store, &settings).unwrap();
        assert_eq!(preview.section_mirror_relinks.len(), 1);
        assert_eq!(
            preview.section_mirror_relinks[0].playlist_name,
            "Section Relink Playlist"
        );
        assert_eq!(preview.section_mirror_relinks[0].section_name, "Side A");
        assert_eq!(
            preview.section_mirror_relinks[0].relative_path,
            format!("Relink Sets/Nested/{collection_id}/Sections/{section_id}.m3u8")
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), body);

        resume_reviewed_restored_playlist_sync(&store, &settings, &preview.review_token).unwrap();
        let key = section_mirror_key(&collection_id, &section_id);
        let state = read_state(&store).unwrap();
        assert_eq!(state.mirror_paths[&key], path.to_string_lossy().as_ref());
        assert_eq!(state.mirror_hashes[&key], digest(body.as_bytes()));
        let snapshots =
            &state.mirror_snapshots[&section_mirror_snapshot_key(&collection_id, &section_id)];
        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0].revision, digest(body.as_bytes()));
        let source_original_hash = state.backup_projection.as_ref().unwrap()["sectionMirrors"][0]
            ["snapshots"][0]["sourceOriginalSha256"]
            .as_str()
            .unwrap();
        assert_ne!(snapshots[0].revision, source_original_hash);
        assert_eq!(
            source_original_hash,
            digest(format!("{body}\n# private source-only metadata\n").as_bytes())
        );
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            body,
            "review and resume must not write files"
        );

        let repeated = sync_playlists_with_scan(&store, &settings, empty_scan()).unwrap();
        assert!(!repeated
            .warnings
            .iter()
            .any(|warning| warning.contains("Unbound section file")));
        assert_eq!(fs::read_to_string(&path).unwrap(), body);
        let repeated_state = read_state(&store).unwrap();
        assert_eq!(repeated_state.mirror_hashes[&key], digest(body.as_bytes()));
    }

    #[test]
    fn reviewed_restore_migrates_legacy_section_mirror_projection_to_safe_candidate() {
        let temp = tempfile::tempdir().unwrap();
        let (store, settings, collection_id, section_id, path, body) =
            section_mirror_relink_fixture(temp.path());
        let mut restored_state = store.playlist_sync_state().unwrap().unwrap();
        let projection = restored_state
            .get_mut("backupProjection")
            .and_then(serde_json::Value::as_object_mut)
            .unwrap();
        projection.insert(
            "mirrors".into(),
            serde_json::json!([{
                "collectionId": section_mirror_key(&collection_id, &section_id),
                "hash": digest(body.as_bytes()),
                "relinkHint": {"basename": path.file_name().unwrap().to_string_lossy()},
                "snapshots": []
            }]),
        );
        projection.remove("sectionMirrors");
        store.save_playlist_sync_state(&restored_state).unwrap();

        let preview = preview_restored_playlist_sync(&store, &settings).unwrap();
        assert_eq!(preview.section_mirror_relinks.len(), 1);
        assert_eq!(preview.section_mirror_relinks[0].section_name, "Side A");
        resume_reviewed_restored_playlist_sync(&store, &settings, &preview.review_token).unwrap();
        let key = section_mirror_key(&collection_id, &section_id);
        let state = read_state(&store).unwrap();
        assert_eq!(state.mirror_hashes[&key], digest(body.as_bytes()));
        assert_eq!(state.mirror_paths[&key], path.to_string_lossy().as_ref());
        let migrated = state.backup_projection.unwrap();
        assert!(migrated["mirrors"].as_array().unwrap().is_empty());
        assert_eq!(migrated["sectionMirrors"][0]["collectionId"], collection_id);
        assert_eq!(migrated["sectionMirrors"][0]["sectionId"], section_id);
        assert_eq!(
            migrated["sectionMirrors"][0]["hash"],
            digest(body.as_bytes())
        );
        assert_eq!(
            migrated["sectionMirrors"][0]["relinkHint"]["basename"],
            path.file_name().unwrap().to_string_lossy().as_ref()
        );
    }

    #[test]
    fn reviewed_section_relink_rejects_stale_file_root_and_hierarchy() {
        let temp = tempfile::tempdir().unwrap();
        let (store, settings, _, _, path, _) = section_mirror_relink_fixture(temp.path());
        let review = preview_restored_playlist_sync(&store, &settings).unwrap();
        fs::write(&path, "#EXTM3U\n# external edit\n").unwrap();
        assert!(
            resume_reviewed_restored_playlist_sync(&store, &settings, &review.review_token)
                .unwrap_err()
                .contains("review it again")
        );
        assert!(read_state(&store).unwrap().writes_paused);

        let temp = tempfile::tempdir().unwrap();
        let (store, settings, _, _, _, _) = section_mirror_relink_fixture(temp.path());
        let review = preview_restored_playlist_sync(&store, &settings).unwrap();
        let changed_settings = Settings {
            music_directory: temp
                .path()
                .join("OtherMusic")
                .to_string_lossy()
                .into_owned(),
            ..settings.clone()
        };
        assert!(resume_reviewed_restored_playlist_sync(
            &store,
            &changed_settings,
            &review.review_token
        )
        .unwrap_err()
        .contains("review it again"));
        assert!(read_state(&store).unwrap().writes_paused);

        let temp = tempfile::tempdir().unwrap();
        let (store, settings, _, _, path, body) = section_mirror_relink_fixture(temp.path());
        let review = preview_restored_playlist_sync(&store, &settings).unwrap();
        let root = mirrors_dir(&settings).unwrap();
        let detached_root = temp.path().join("DetachedPlaylists");
        let relative_path = path.strip_prefix(&root).unwrap().to_path_buf();
        fs::rename(&root, &detached_root).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::copy(detached_root.join(&relative_path), &path).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), body);
        assert!(
            resume_reviewed_restored_playlist_sync(&store, &settings, &review.review_token)
                .unwrap_err()
                .contains("review it again")
        );
        assert!(read_state(&store).unwrap().writes_paused);

        let temp = tempfile::tempdir().unwrap();
        let (store, settings, collection_id, _, _, _) = section_mirror_relink_fixture(temp.path());
        let review = preview_restored_playlist_sync(&store, &settings).unwrap();
        crate::playlist_hierarchy::set_sections(
            &store,
            &collection_id,
            &[crate::portable_playlist::NamedItem {
                name: "Renamed Side".into(),
                ..Default::default()
            }],
        )
        .unwrap();
        assert!(
            resume_reviewed_restored_playlist_sync(&store, &settings, &review.review_token)
                .unwrap_err()
                .contains("review it again")
        );
        assert!(read_state(&store).unwrap().writes_paused);
    }

    #[cfg(unix)]
    #[test]
    fn restored_section_relink_leaves_missing_edited_and_symlink_files_unbound() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();
        let (store, settings, collection_id, section_id, path, _) =
            section_mirror_relink_fixture(temp.path());
        let edited = "#EXTM3U\n# unrelated section file\n";
        fs::write(&path, edited).unwrap();
        let preview = preview_restored_playlist_sync(&store, &settings).unwrap();
        assert!(preview.section_mirror_relinks.is_empty());
        resume_reviewed_restored_playlist_sync(&store, &settings, &preview.review_token).unwrap();
        let edited_state = read_state(&store).unwrap();
        let key = section_mirror_key(&collection_id, &section_id);
        assert!(!edited_state.mirror_paths.contains_key(&key));
        assert_eq!(fs::read_to_string(&path).unwrap(), edited);

        let temp = tempfile::tempdir().unwrap();
        let (store, settings, collection_id, section_id, path, body) =
            section_mirror_relink_fixture(temp.path());
        fs::remove_file(&path).unwrap();
        let preview = preview_restored_playlist_sync(&store, &settings).unwrap();
        assert!(preview.section_mirror_relinks.is_empty());
        resume_reviewed_restored_playlist_sync(&store, &settings, &preview.review_token).unwrap();
        let missing_state = read_state(&store).unwrap();
        let key = section_mirror_key(&collection_id, &section_id);
        assert!(!missing_state.mirror_paths.contains_key(&key));
        assert!(!path.exists());

        let temp = tempfile::tempdir().unwrap();
        let (store, settings, collection_id, section_id, path, body) =
            section_mirror_relink_fixture(temp.path());
        let outside = temp.path().join("outside-section.m3u8");
        fs::write(&outside, &body).unwrap();
        fs::remove_file(&path).unwrap();
        symlink(&outside, &path).unwrap();
        let preview = preview_restored_playlist_sync(&store, &settings).unwrap();
        assert!(preview.section_mirror_relinks.is_empty());
        resume_reviewed_restored_playlist_sync(&store, &settings, &preview.review_token).unwrap();
        let symlink_state = read_state(&store).unwrap();
        let key = section_mirror_key(&collection_id, &section_id);
        assert!(!symlink_state.mirror_paths.contains_key(&key));
        assert!(fs::symlink_metadata(&path)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read_to_string(outside).unwrap(), body);
    }

    #[test]
    fn restored_projection_survives_runtime_state_rewrites_and_mirror_sync_stays_paused() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let original = restored_sync_state();
        store.save_playlist_sync_state(&original).unwrap();
        let projection = original["backupProjection"].clone();

        // Ordinary source-state persistence must keep the archive-only projection.
        let state = read_state(&store).unwrap();
        persist_state(&store, &state).unwrap();
        let persisted = store.playlist_sync_state().unwrap().unwrap();
        assert_eq!(persisted["backupProjection"], projection);
        assert_eq!(persisted["writesPaused"], true);

        // The normal synchronization entry point must not create/write mirrors
        // or import newly discovered sources merely because the restored profile
        // starts its playlist watcher.
        let music = dir.path().join("Music");
        let incoming = music.join("Incoming");
        fs::create_dir_all(&incoming).unwrap();
        fs::write(
            incoming.join("new.m3u8"),
            "#EXTM3U\n#EXTINF:180,Artist - New\nfile.flac\n",
        )
        .unwrap();
        let settings = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            playlist_directories: vec![incoming.to_string_lossy().into_owned()],
            ..Settings::default()
        };
        let status = sync_playlists(&store, &settings).unwrap();
        assert!(status.mirrors_directory.is_none());
        assert!(status
            .warnings
            .iter()
            .any(|warning| warning.contains("paused after restore")));
        assert!(!music.join("Playlists").exists());
        assert!(store.list_collections().unwrap().is_empty());
        assert!(resume_playlist_mirror(&store, &settings, "favorites").is_err());
        assert!(!music.join("Playlists").exists());
        let persisted = store.playlist_sync_state().unwrap().unwrap();
        assert_eq!(persisted["backupProjection"], projection);
        assert_eq!(persisted["writesPaused"], true);
    }

    #[test]
    fn restore_exclusive_permit_rejects_playlist_sync_and_mirror_resume_before_effects() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let mut settings = store.settings().unwrap();
        settings.music_directory = dir.path().join("Music").to_string_lossy().into_owned();
        let scan = playlist_files::LocalPlaylistScan {
            files: Vec::new(),
            roots: Vec::new(),
            warnings: Vec::new(),
        };
        let restore = store.try_restore_permit().unwrap();

        assert!(sync_playlists_with_scan(&store, &settings, scan).is_err());
        assert!(resume_playlist_mirror(&store, &settings, "favorites").is_err());
        assert!(store.playlist_sync_state().unwrap().is_none());
        assert!(!Path::new(&settings.music_directory)
            .join("Playlists")
            .exists());

        drop(restore);
    }

    #[test]
    fn restored_projection_requires_explicit_resume_and_remains_inert_afterward() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let original = restored_sync_state();
        store.save_playlist_sync_state(&original).unwrap();
        let projection = original["backupProjection"].clone();

        resume_restored_playlist_sync(&store).unwrap();

        let persisted = store.playlist_sync_state().unwrap().unwrap();
        assert_eq!(persisted["writesPaused"], false);
        assert_eq!(persisted["backupProjection"], projection);
        let state = read_state(&store).unwrap();
        assert!(!state.writes_paused);
        assert!(state.backup_projection.is_some());
    }

    #[test]
    fn reviewed_resume_is_bound_to_current_music_folder_and_keeps_projection_inert() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let original = restored_sync_state();
        store.save_playlist_sync_state(&original).unwrap();
        let projection = original["backupProjection"].clone();
        let settings = Settings {
            music_directory: dir
                .path()
                .join("CurrentMusic")
                .to_string_lossy()
                .into_owned(),
            ..Settings::default()
        };

        let review = preview_restored_playlist_sync(&store, &settings).unwrap();
        let expected_directory = dir
            .path()
            .join("CurrentMusic")
            .join("Playlists")
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            review.current_mirror_directory.as_deref(),
            Some(expected_directory.as_str())
        );
        assert_eq!(review.source_count, 1);
        assert_eq!(review.mirror_count, 0);
        assert_eq!(review.protected_copy_count, 0);

        let changed_settings = Settings {
            music_directory: dir
                .path()
                .join("ChangedMusic")
                .to_string_lossy()
                .into_owned(),
            ..Settings::default()
        };
        assert!(resume_reviewed_restored_playlist_sync(
            &store,
            &changed_settings,
            &review.review_token
        )
        .unwrap_err()
        .contains("review it again"));
        assert_eq!(
            store.playlist_sync_state().unwrap().unwrap()["writesPaused"],
            true
        );

        resume_reviewed_restored_playlist_sync(&store, &settings, &review.review_token).unwrap();
        let persisted = store.playlist_sync_state().unwrap().unwrap();
        assert_eq!(persisted["writesPaused"], false);
        assert_eq!(persisted["backupProjection"], projection);
    }

    #[test]
    fn reviewed_resume_binds_exact_history_mirror_but_startup_sync_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let (store, history, settings, path, body) = history_mirror_fixture(dir.path());
        fs::write(&path, &body).unwrap();
        let expected_hash = digest(body.as_bytes());
        store
            .save_playlist_sync_state(&restored_history_mirror_state(
                &expected_hash,
                "Listening History.m3u8",
            ))
            .unwrap();

        let startup = sync_playlists_with_history(&store, &settings, &history).unwrap();
        assert!(startup
            .warnings
            .iter()
            .any(|warning| warning.contains("paused after restore")));
        let paused = store.playlist_sync_state().unwrap().unwrap();
        assert!(paused["mirrorHashes"].get("history").is_none());
        assert_eq!(fs::read_to_string(&path).unwrap(), body);

        let review = preview_restored_playlist_sync(&store, &settings).unwrap();
        resume_reviewed_restored_playlist_sync(&store, &settings, &review.review_token).unwrap();
        let bound = store.playlist_sync_state().unwrap().unwrap();
        assert_eq!(bound["mirrorHashes"]["history"], expected_hash);
        assert_eq!(
            bound["mirrorPaths"]["history"],
            path.to_string_lossy().as_ref()
        );
        assert_eq!(
            bound["backupProjection"]["mirrors"][0]["hash"],
            expected_hash
        );

        let resumed = sync_playlists_with_history(&store, &settings, &history).unwrap();
        assert!(!resumed
            .warnings
            .iter()
            .any(|warning| { warning.contains("Listening History mirror has external edits") }));
        assert_eq!(fs::read_to_string(&path).unwrap(), body);
    }

    #[test]
    fn reviewed_resume_leaves_modified_projected_history_file_unbound_and_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let (store, history, settings, path, body) = history_mirror_fixture(dir.path());
        let changed = format!("{body}# external fixture edit\n");
        fs::write(&path, &changed).unwrap();
        let expected_hash = digest(body.as_bytes());
        store
            .save_playlist_sync_state(&restored_history_mirror_state(
                &expected_hash,
                "Listening History.m3u8",
            ))
            .unwrap();
        let review = preview_restored_playlist_sync(&store, &settings).unwrap();
        resume_reviewed_restored_playlist_sync(&store, &settings, &review.review_token).unwrap();
        let unbound = store.playlist_sync_state().unwrap().unwrap();
        assert!(unbound["mirrorHashes"].get("history").is_none());
        assert!(unbound["mirrorPaths"].get("history").is_none());

        let status = sync_playlists_with_history(&store, &settings, &history).unwrap();
        assert!(status
            .warnings
            .iter()
            .any(|warning| { warning.contains("Listening History mirror has external edits") }));
        assert_eq!(fs::read_to_string(&path).unwrap(), changed);
    }

    #[test]
    fn reviewed_resume_leaves_history_mirror_with_wrong_relink_hint_unbound() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _history, settings, path, body) = history_mirror_fixture(dir.path());
        fs::write(&path, &body).unwrap();
        let expected_hash = digest(body.as_bytes());
        store
            .save_playlist_sync_state(&restored_history_mirror_state(
                &expected_hash,
                "Listening History — Recent 30 days.m3u8",
            ))
            .unwrap();
        let review = preview_restored_playlist_sync(&store, &settings).unwrap();
        resume_reviewed_restored_playlist_sync(&store, &settings, &review.review_token).unwrap();
        let unbound = store.playlist_sync_state().unwrap().unwrap();
        assert!(unbound["mirrorHashes"].get("history").is_none());
        assert!(unbound["mirrorPaths"].get("history").is_none());
        assert_eq!(fs::read_to_string(&path).unwrap(), body);
    }

    #[cfg(unix)]
    #[test]
    fn reviewed_resume_does_not_bind_symlink_history_destination() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let (store, _history, settings, path, body) = history_mirror_fixture(dir.path());
        let target = dir.path().join("outside-history-fixture.m3u8");
        fs::write(&target, &body).unwrap();
        symlink(&target, &path).unwrap();
        let expected_hash = digest(body.as_bytes());
        store
            .save_playlist_sync_state(&restored_history_mirror_state(
                &expected_hash,
                "Listening History.m3u8",
            ))
            .unwrap();
        let review = preview_restored_playlist_sync(&store, &settings).unwrap();
        resume_reviewed_restored_playlist_sync(&store, &settings, &review.review_token).unwrap();
        let unbound = store.playlist_sync_state().unwrap().unwrap();
        assert!(unbound["mirrorHashes"].get("history").is_none());
        assert!(unbound["mirrorPaths"].get("history").is_none());
        assert!(fs::symlink_metadata(&path)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read_to_string(&target).unwrap(), body);
    }

    #[test]
    fn reviewed_resume_accepts_history_file_at_serialized_limit_plus_header() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _history, settings, path, _) = history_mirror_fixture(dir.path());
        let size = MAX_HISTORY_MIRROR_BYTES as usize;
        let body = format!("#EXTM3U\n#{}", "x".repeat(size - "#EXTM3U\n#".len()));
        assert_eq!(body.len() as u64, MAX_HISTORY_MIRROR_BYTES);
        fs::write(&path, &body).unwrap();
        let expected_hash = digest(body.as_bytes());
        store
            .save_playlist_sync_state(&restored_history_mirror_state(
                &expected_hash,
                "Listening History.m3u8",
            ))
            .unwrap();

        let review = preview_restored_playlist_sync(&store, &settings).unwrap();
        resume_reviewed_restored_playlist_sync(&store, &settings, &review.review_token).unwrap();
        let bound = store.playlist_sync_state().unwrap().unwrap();
        assert_eq!(bound["mirrorHashes"]["history"], expected_hash);
        assert_eq!(fs::metadata(path).unwrap().len(), MAX_HISTORY_MIRROR_BYTES);
    }

    #[test]
    fn reviewed_resume_rejects_history_file_one_byte_above_supported_output_limit() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _history, settings, path, _) = history_mirror_fixture(dir.path());
        let size = MAX_HISTORY_MIRROR_BYTES as usize + 1;
        let body = format!("#EXTM3U\n#{}", "x".repeat(size - "#EXTM3U\n#".len()));
        assert_eq!(body.len() as u64, MAX_HISTORY_MIRROR_BYTES + 1);
        fs::write(&path, &body).unwrap();
        let expected_hash = digest(body.as_bytes());
        store
            .save_playlist_sync_state(&restored_history_mirror_state(
                &expected_hash,
                "Listening History.m3u8",
            ))
            .unwrap();

        let review = preview_restored_playlist_sync(&store, &settings).unwrap();
        resume_reviewed_restored_playlist_sync(&store, &settings, &review.review_token).unwrap();
        let unbound = store.playlist_sync_state().unwrap().unwrap();
        assert!(unbound["mirrorHashes"].get("history").is_none());
        assert!(unbound["mirrorPaths"].get("history").is_none());
        assert_eq!(fs::read_to_string(&path).unwrap(), body);
    }

    #[test]
    fn malformed_restored_projection_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        store
            .save_playlist_sync_state(&serde_json::json!({
                "writesPaused": true,
                "backupProjection": {"schemaVersion": 9}
            }))
            .unwrap();
        assert!(read_state(&store)
            .unwrap_err()
            .contains("writes remain paused"));
    }

    #[test]
    fn virtual_favorites_can_be_shared_as_a_privacy_safe_portable_playlist() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let track = Track {
            id: "spotify:private-provider-id".into(),
            provider: "spotify".into(),
            provider_id: "private-provider-id".into(),
            source_url: "https://open.spotify.com/track/private-provider-id".into(),
            artist: "Artist".into(),
            title: "Title".into(),
            local_path: Some("/private/library/song.flac".into()),
            favorite: true,
            ..Track::default()
        };
        store.save_track(&track).unwrap();
        store.set_favorite(&track, true).unwrap();

        let input = portable_playlist_input(&store, "favorites").unwrap();
        assert_eq!(input.name, "Liked Songs");
        assert_eq!(input.entries.len(), 1);
        let options = crate::portable_playlist::PlaylistExportOptions::default();
        let preview = crate::portable_playlist::preview_export(&input, &options).unwrap();
        let rendered = render_portable_m3u(&input, &options).unwrap();
        assert_eq!(preview.identity_placeholders, 1);
        assert_eq!(preview.search_links, 0);
        assert!(rendered.contains("burrata://track/"));
        assert!(!rendered.contains("private-listing-id"));
        assert!(!rendered.contains("private-provider-id"));
        assert!(!rendered.contains("/private/library"));
    }

    #[test]
    fn disabled_mirroring_leaves_managed_files_state_and_source_files_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("Music");
        let source_dir = dir.path().join("SourcePlaylists");
        fs::create_dir_all(&music).unwrap();
        fs::create_dir_all(&source_dir).unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let history =
            crate::playback_history::PlaybackHistory::open(&dir.path().join("history.sqlite"))
                .unwrap();
        let track = save_local(
            &store,
            &music.join("kept.mp3"),
            "mirror-off-kept",
            "Artist",
            "Kept",
        );
        store.set_favorite(&track, true).unwrap();
        history
            .record("mirror-off-session", "fixture", &track, None)
            .unwrap();
        let collection = store.create_collection("Preserved playlist").unwrap();
        store
            .replace_playlist_entries(&collection.id, &[track])
            .unwrap();
        let enabled = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            playlist_directories: vec![source_dir.to_string_lossy().into_owned()],
            ..Settings::default()
        };
        sync_playlists_with_history(&store, &enabled, &history).unwrap();
        let state_before = store.playlist_sync_state().unwrap();
        let mirror_paths = read_state(&store).unwrap().mirror_paths;
        let mirror_bytes = mirror_paths
            .iter()
            .map(|(key, path)| (key.clone(), fs::read(path).unwrap()))
            .collect::<HashMap<_, _>>();
        assert!(mirror_bytes.contains_key("favorites"));
        assert!(mirror_bytes.contains_key("history"));
        assert!(mirror_bytes.contains_key(&collection.id));

        let imported_source = source_dir.join("must-not-auto-import.m3u8");
        let source_bytes = b"#EXTM3U\n#PLAYLIST:New source\n#EXTINF:180,Artist - Kept\nhttps://example.invalid/new-source\n".to_vec();
        fs::write(&imported_source, &source_bytes).unwrap();
        let collection_count = store.list_collections().unwrap().len();
        let disabled = Settings {
            playlist_mirroring_enabled: false,
            ..enabled.clone()
        };
        let status = sync_playlists(&store, &disabled).unwrap();
        assert_eq!(status.scanned, 0);
        assert_eq!(status.synchronized, 0);
        assert!(status.warnings.is_empty());
        let with_history = sync_playlists_with_history(&store, &disabled, &history).unwrap();
        assert_eq!(with_history.scanned, 0);
        assert_eq!(with_history.mirrors_directory, None);
        assert_eq!(store.list_collections().unwrap().len(), collection_count);
        assert_eq!(store.playlist_sync_state().unwrap(), state_before);
        assert_eq!(fs::read(&imported_source).unwrap(), source_bytes);
        for (key, path) in &mirror_paths {
            assert_eq!(fs::read(path).unwrap(), mirror_bytes[key]);
        }
        store.save_settings(&disabled).unwrap();
        assert!(resume_playlist_mirror(&store, &disabled, &collection.id)
            .unwrap_err()
            .contains("turned off"));
        assert!(resume_history_mirror(&store, &history, &disabled)
            .unwrap_err()
            .contains("turned off"));
        assert!(migrate_playlist_mirror_v1(
            &store,
            &collection.id,
            read_state(&store).unwrap().mirror_hashes[&collection.id].as_str(),
        )
        .unwrap_err()
        .contains("turned off"));

        let export =
            PathBuf::from(export_playlist_path(&store, &disabled, &collection.id).unwrap());
        assert!(
            export.is_file(),
            "manual playlist export remains available when mirrors are off"
        );
        assert!(crate::portable_playlist::is_portable_playlist(
            &fs::read_to_string(export).unwrap()
        ));
        assert_eq!(store.playlist_sync_state().unwrap(), state_before);
        for (key, path) in &mirror_paths {
            assert_eq!(fs::read(path).unwrap(), mirror_bytes[key]);
        }
    }

    #[test]
    fn reenabled_mirroring_uses_saved_edit_and_deletion_protections() {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("Music");
        fs::create_dir_all(&music).unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let track = save_local(
            &store,
            &music.join("song.mp3"),
            "mirror-reenable",
            "Artist",
            "Song",
        );
        let edited_collection = store.create_collection("Editable set").unwrap();
        let deleted_collection = store.create_collection("Deleted set").unwrap();
        store
            .replace_playlist_entries(&edited_collection.id, &[track.clone()])
            .unwrap();
        store
            .replace_playlist_entries(&deleted_collection.id, &[track])
            .unwrap();
        let enabled = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            ..Settings::default()
        };
        sync_playlists(&store, &enabled).unwrap();
        let paths = read_state(&store).unwrap().mirror_paths;
        let edited_path = PathBuf::from(&paths[&edited_collection.id]);
        let deleted_path = PathBuf::from(&paths[&deleted_collection.id]);
        let baseline = fs::read_to_string(&edited_path).unwrap();
        let external_edit = baseline.replace(
            "#PLAYLIST:Editable set",
            "#PLAYLIST:Edited while mirroring was off",
        );
        assert_ne!(external_edit, baseline);
        let disabled = Settings {
            playlist_mirroring_enabled: false,
            ..enabled.clone()
        };
        fs::write(&edited_path, &external_edit).unwrap();
        fs::remove_file(&deleted_path).unwrap();
        let state_before_disabled_sync = store.playlist_sync_state().unwrap();
        assert_eq!(sync_playlists(&store, &disabled).unwrap().scanned, 0);
        assert_eq!(fs::read_to_string(&edited_path).unwrap(), external_edit);
        assert!(!deleted_path.exists());
        assert_eq!(
            store.playlist_sync_state().unwrap(),
            state_before_disabled_sync
        );

        let status = sync_playlists(&store, &enabled).unwrap();
        assert_eq!(
            store
                .list_collections()
                .unwrap()
                .into_iter()
                .find(|item| item.id == edited_collection.id)
                .unwrap()
                .name,
            "Edited while mirroring was off"
        );
        assert!(fs::read_to_string(&edited_path)
            .unwrap()
            .contains("#PLAYLIST:Edited while mirroring was off"));
        assert!(
            list_mirror_snapshots(&store, &edited_collection.id)
                .unwrap()
                .len()
                >= 2
        );
        assert!(
            !deleted_path.exists(),
            "reenabling must retain the existing deletion pause"
        );
        assert!(status.paused_mirrors.contains(&deleted_collection.id));
    }

    #[test]
    fn mirrors_follow_typed_folder_hierarchy_and_keep_relocation_archive_and_deletion_pause() {
        let temp = tempfile::tempdir().unwrap();
        let music = temp.path().join("Music");
        fs::create_dir_all(&music).unwrap();
        let store = crate::storage_open::open_store(&temp.path().join("db.sqlite")).unwrap();
        let track = Track {
            id: "import:folder-track".into(),
            provider: "import".into(),
            provider_id: "folder-track".into(),
            artist: "Artist".into(),
            title: "Title".into(),
            ..Track::default()
        };
        store.save_track(&track).unwrap();
        let collection = store.create_collection("Folder playlist").unwrap();
        store
            .replace_playlist_entries(&collection.id, std::slice::from_ref(&track))
            .unwrap();
        let settings = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            ..Settings::default()
        };
        sync_playlists_with_scan(&store, &settings, empty_scan()).unwrap();
        let old = music
            .join("Playlists/Personal")
            .join(format!("{}.m3u8", collection.id));
        assert!(old.exists());

        let folder_id = uuid::Uuid::new_v4().to_string();
        let hierarchy = crate::playlist_hierarchy::PlaylistHierarchy {
            schema_version: 1,
            folders: vec![crate::playlist_hierarchy::PlaylistFolder {
                id: folder_id.clone(),
                name: "Reviewed Sets".into(),
                parent_id: None,
                position: 0,
            }],
            playlists: vec![crate::playlist_hierarchy::PlaylistPlacement {
                collection_id: collection.id.clone(),
                folder_id: Some(folder_id),
                position: 0,
                ..Default::default()
            }],
        };
        store
            .set_json_preference(
                "playlistHierarchy.v1",
                &serde_json::to_value(hierarchy).unwrap(),
            )
            .unwrap();
        sync_playlists_with_scan(&store, &settings, empty_scan()).unwrap();
        let moved = music
            .join("Playlists/Reviewed Sets")
            .join(format!("{}.m3u8", collection.id));
        assert!(moved.exists());
        assert!(crate::portable_playlist::is_portable_playlist(
            &fs::read_to_string(&moved).unwrap()
        ));
        assert!(!old.exists());
        assert!(music
            .join("Playlists/Archives/Personal")
            .join(&collection.id)
            .exists());

        fs::remove_file(&moved).unwrap();
        let status = sync_playlists_with_scan(&store, &settings, empty_scan()).unwrap();
        assert!(
            !moved.exists(),
            "a missing moved mirror remains protected from automatic recreation"
        );
        assert!(status
            .paused_mirrors
            .iter()
            .any(|name| name.contains("Folder playlist") || name.contains(&collection.id)));
    }

    #[test]
    fn section_mirrors_live_below_their_playlist_and_preserve_external_edits() {
        let temp = tempfile::tempdir().unwrap();
        let music = temp.path().join("Music");
        fs::create_dir_all(&music).unwrap();
        let store = crate::storage_open::open_store(&temp.path().join("db.sqlite")).unwrap();
        let track = Track {
            id: "import:section-track".into(),
            provider: "import".into(),
            provider_id: "section-track".into(),
            artist: "Artist".into(),
            title: "Section song".into(),
            ..Track::default()
        };
        store.save_track(&track).unwrap();
        let collection = store.create_collection("Road set").unwrap();
        store
            .append_playlist_entries(&collection.id, &[track.clone(), track])
            .unwrap();
        let occurrences = store.list_playlist_occurrences(&collection.id).unwrap();
        let section_id = uuid::Uuid::new_v4().to_string();
        let hierarchy = crate::playlist_hierarchy::PlaylistHierarchy {
            schema_version: 1,
            folders: Vec::new(),
            playlists: vec![crate::playlist_hierarchy::PlaylistPlacement {
                collection_id: collection.id.clone(),
                sections: vec![crate::playlist_hierarchy::PlaylistSection {
                    id: section_id.clone(),
                    name: "Warm up".into(),
                    position: 0,
                }],
                occurrences: occurrences
                    .iter()
                    .map(|entry| crate::playlist_hierarchy::OccurrenceMetadata {
                        id: entry.occurrence_id.clone(),
                        section_id: Some(section_id.clone()),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            }],
        };
        store
            .set_json_preference(
                "playlistHierarchy.v1",
                &serde_json::to_value(hierarchy).unwrap(),
            )
            .unwrap();
        let settings = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            ..Settings::default()
        };
        sync_playlists(&store, &settings).unwrap();
        let path = music
            .join("Playlists/Personal")
            .join(&collection.id)
            .join("Sections")
            .join(format!("{section_id}.m3u8"));
        let contents = fs::read_to_string(&path).unwrap();
        assert_eq!(contents.matches("#BURRATA-ENTRY:").count(), 2);
        assert!(contents.contains("Road set — Warm up"));

        let edited = format!("{contents}# user section note\n");
        fs::write(&path, &edited).unwrap();
        let status = sync_playlists(&store, &settings).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), edited);
        assert!(status
            .warnings
            .iter()
            .any(|warning| warning.contains("Section file") && warning.contains("external edits")));
    }

    #[test]
    fn portable_mirror_section_edit_roundtrips_without_losing_occurrence_annotations() {
        let temp = tempfile::tempdir().unwrap();
        let store = crate::storage_open::open_store(&temp.path().join("db.sqlite")).unwrap();
        let audio = temp.path().join("mirror-section-roundtrip.mp3");
        let track = save_local(
            &store,
            &audio,
            "mirror-section-roundtrip",
            "Artist",
            "Repeated track",
        );
        let collection = store.create_collection("Section edit").unwrap();
        store
            .append_playlist_entries(&collection.id, &[track.clone(), track.clone()])
            .unwrap();
        let occurrences = store.list_playlist_occurrences(&collection.id).unwrap();
        let old_section_id = uuid::Uuid::new_v4().to_string();
        let hierarchy = crate::playlist_hierarchy::PlaylistHierarchy {
            schema_version: 1,
            playlists: vec![crate::playlist_hierarchy::PlaylistPlacement {
                collection_id: collection.id.clone(),
                sections: vec![crate::playlist_hierarchy::PlaylistSection {
                    id: old_section_id.clone(),
                    name: "Warm up".into(),
                    position: 0,
                }],
                occurrences: occurrences
                    .iter()
                    .enumerate()
                    .map(
                        |(index, row)| crate::playlist_hierarchy::OccurrenceMetadata {
                            id: row.occurrence_id.clone(),
                            section_id: Some(old_section_id.clone()),
                            note: Some(format!("private note {index}")),
                            cue_points: vec![index as f64 + 0.5],
                            playback_range: Some(crate::portable_playlist::PlaybackRange {
                                start_seconds: index as f64 + 1.0,
                                end_seconds: index as f64 + 4.0,
                                ..Default::default()
                            }),
                            ..Default::default()
                        },
                    )
                    .collect(),
                ..Default::default()
            }],
            ..Default::default()
        };
        store
            .set_json_preference(
                "playlistHierarchy.v1",
                &serde_json::to_value(hierarchy).unwrap(),
            )
            .unwrap();

        let tracks = store
            .list_tracks("collection", Some(&collection.id))
            .unwrap();
        let baseline = render_managed_playlist_m3u(
            &store,
            &collection.id,
            &collection.name,
            &tracks,
            temp.path(),
        )
        .unwrap();
        let mut edited = crate::portable_playlist::parse(&baseline).unwrap();
        // Simulate an editor changing section metadata while keeping the local file links.
        // Parsing retains raw resources separately from the caller-approved serializer field.
        for entry in &mut edited.entries {
            entry.resolved_resource = entry.resource.clone();
        }
        assert_eq!(edited.sections[0].id, "s1");
        assert!(edited
            .entries
            .iter()
            .all(|entry| entry.section_id.as_deref() == Some("s1")));
        edited.sections[0].name = "Renamed warm up".into();
        edited.sections.push(crate::portable_playlist::NamedItem {
            id: "s2".into(),
            name: "Break".into(),
            ..Default::default()
        });
        edited.entries[0].section_id = Some("s2".into());
        edited.entries[1].section_id = None;
        let mirror_text = crate::portable_playlist::serialize(
            &edited,
            &crate::portable_playlist::PlaylistExportOptions {
                purpose: crate::portable_playlist::PlaylistPurpose::LocalMirror,
                ..Default::default()
            },
        )
        .unwrap();
        let parsed_edit = crate::portable_playlist::parse(&mirror_text).unwrap();
        assert_eq!(parsed_edit.entries[0].section_id.as_deref(), Some("s2"));
        assert_eq!(parsed_edit.entries[1].section_id, None);
        let (resolved_tracks, unresolved, sections) =
            resolve_mirror_edit(&store, &mirror_text, temp.path(), &[], None).unwrap();
        assert_eq!(unresolved, 0);
        assert_eq!(
            resolved_tracks
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            vec![track.id.as_str(), track.id.as_str()]
        );
        replace_mirror_entries(&store, &collection.id, &resolved_tracks, sections.as_ref())
            .unwrap();

        let after = crate::playlist_hierarchy::load(&store).unwrap();
        let placement = after
            .playlists
            .iter()
            .find(|item| item.collection_id == collection.id)
            .unwrap();
        assert_eq!(
            placement
                .sections
                .iter()
                .map(|section| section.name.as_str())
                .collect::<Vec<_>>(),
            vec!["Renamed warm up", "Break"]
        );
        assert_eq!(placement.sections[0].id, old_section_id);
        assert_ne!(placement.sections[1].id, "s2");
        assert_eq!(
            placement
                .occurrences
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            occurrences
                .iter()
                .map(|entry| entry.occurrence_id.as_str())
                .collect::<Vec<_>>()
        );
        assert_eq!(
            placement.occurrences[0].section_id.as_deref(),
            Some(placement.sections[1].id.as_str())
        );
        assert_eq!(placement.occurrences[1].section_id, None);
        assert_eq!(
            placement.occurrences[0].note.as_deref(),
            Some("private note 0")
        );
        assert_eq!(
            placement.occurrences[1].note.as_deref(),
            Some("private note 1")
        );
        assert_eq!(placement.occurrences[0].cue_points, vec![0.5]);
        assert_eq!(placement.occurrences[1].cue_points, vec![1.5]);
        assert_eq!(
            placement.occurrences[0]
                .playback_range
                .as_ref()
                .map(|range| (range.start_seconds, range.end_seconds)),
            Some((1.0, 4.0))
        );
        assert_eq!(
            placement.occurrences[1]
                .playback_range
                .as_ref()
                .map(|range| (range.start_seconds, range.end_seconds)),
            Some((2.0, 5.0))
        );

        let before_invalid = serde_json::to_value(&after).unwrap();
        let mut foreign_ids = parsed_edit.clone();
        foreign_ids.sections[0].id = old_section_id.clone();
        assert!(validate_mirror_section_tokens(&foreign_ids).is_err());
        assert!(store
            .replace_playlist_entries_with_portable_sections(
                &collection.id,
                &tracks,
                &parsed_edit.sections,
                &[Some("foreign-uuid".into()), None],
            )
            .unwrap_err()
            .contains("unknown section"));
        let invalid_sections = vec![crate::portable_playlist::NamedItem {
            id: "s257".into(),
            name: "Out of bounds".into(),
            ..Default::default()
        }];
        assert!(store
            .replace_playlist_entries_with_portable_sections(
                &collection.id,
                &[],
                &invalid_sections,
                &[]
            )
            .unwrap_err()
            .contains("section metadata is invalid"));
        assert_eq!(
            serde_json::to_value(crate::playlist_hierarchy::load(&store).unwrap()).unwrap(),
            before_invalid
        );
    }

    #[test]
    fn oversized_history_is_partitioned_by_month_without_losing_occurrences() {
        let track = Track {
            id: "import:history-partition-song".into(),
            provider: "import".into(),
            provider_id: "history-partition-song".into(),
            artist: "A".into(),
            title: "B".into(),
            ..Track::default()
        };
        let portable = crate::portable_playlist::PortableTrack::from_track(&track);
        let entries = (0..10_001)
            .map(|index| {
                let month = ["2026-01", "2026-02", "2026-03", "2026-04"][index % 4];
                crate::portable_playlist::PortableEntry {
                    id: format!("h{}", index + 1),
                    history: Some(crate::portable_playlist::HistoryOccurrence {
                        occurrence_id: Some(format!("h{}", index + 1)),
                        played_at: Some(format!("{month}-15T12:00:00Z")),
                        ..Default::default()
                    }),
                    track: portable.clone(),
                    ..Default::default()
                }
            })
            .collect::<Vec<_>>();
        let input = crate::portable_playlist::PlaylistInput {
            id: "history".into(),
            name: "Listening History".into(),
            entries,
            ..Default::default()
        };
        let documents = history_mirror_documents(&input, None).unwrap();
        assert_eq!(documents.len(), 4);
        assert_eq!(
            documents
                .iter()
                .map(|document| crate::portable_playlist::parse(&document.body)
                    .unwrap()
                    .entries
                    .len())
                .sum::<usize>(),
            10_001
        );
        assert!(documents
            .iter()
            .all(|document| document.relative_path.starts_with("Listening History")));
    }

    #[test]
    fn recent_history_scope_is_validated_and_disclosed() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-10-25T12:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        assert!(history_entry_in_scope(
            "2026-10-20T12:00:00Z",
            Some(14),
            now
        ));
        assert!(!history_entry_in_scope(
            "2026-09-01T12:00:00Z",
            Some(14),
            now
        ));
        assert!(history_entry_in_scope("not-a-date", Some(14), now));
        assert!(history_entry_in_scope("2020-01-01T00:00:00Z", None, now));
        let input = crate::portable_playlist::PlaylistInput {
            name: "Listening History (Recent 14 days)".into(),
            description: Some("Configured recent-history scope: last 14 days.".into()),
            ..Default::default()
        };
        let documents = history_mirror_documents(&input, Some(14)).unwrap();
        assert!(documents[0]
            .relative_path
            .to_string_lossy()
            .contains("Recent 14 days"));
        let rendered = crate::portable_playlist::parse(&documents[0].body).unwrap();
        assert!(rendered
            .description
            .as_deref()
            .unwrap()
            .contains("last 14 days"));
        assert!(validate_history_mirror_options(&HistoryMirrorOptions {
            schema_version: 1,
            recent_days: Some(0)
        })
        .is_err());
    }

    #[test]
    fn history_mirror_scope_persists_with_all_history_as_the_default() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        assert_eq!(
            get_history_mirror_options(&store).unwrap().recent_days,
            None
        );
        let saved = set_history_mirror_options(
            &store,
            HistoryMirrorOptions {
                schema_version: 1,
                recent_days: Some(45),
            },
        )
        .unwrap();
        assert_eq!(saved.recent_days, Some(45));
        assert_eq!(get_history_mirror_options(&store).unwrap(), saved);
    }
    #[test]
    fn m3u_mirror_keeps_order_and_emits_local_then_known_url_then_search() {
        let tracks = vec![
            Track {
                id: "1".into(),
                artist: "A".into(),
                title: "One".into(),
                local_path: Some("/music/A/One.flac".into()),
                ..Track::default()
            },
            Track {
                id: "2".into(),
                artist: "B".into(),
                title: "Two".into(),
                source_url: "https://youtube.com/watch?v=two".into(),
                ..Track::default()
            },
            Track {
                id: "3".into(),
                artist: "C".into(),
                title: "Three".into(),
                ..Track::default()
            },
        ];
        let text = render_m3u(&tracks, "/music");
        assert!(
            text.find("A/One.flac").unwrap()
                < text.find("https://youtube.com/watch?v=two").unwrap()
        );
        assert!(text.contains("ytdl://ytsearch1:C Three mix"));
        let managed_text = render_named_m3u("Managed", &tracks, "/music");
        assert!(managed_text.starts_with("#EXTM3U\n#BURRATA-MIRROR\n#PLAYLIST:Managed\n"));
        assert_eq!(
            count_entries("#EXTM3U\n#EXTINF:1,A - B\nhttps://x\n../c.mp3\n"),
            2
        );
    }

    #[test]
    fn batched_snapshot_hydration_preserves_duplicate_occurrences_and_none_overwrites() {
        let snapshot = Track {
            id: "spotify:duplicate".into(),
            provider: "spotify".into(),
            duration_seconds: Some(245.48),
            local_path: Some("snapshot-path.flac".into()),
            local_availability: "available".into(),
            asset_id: Some("snapshot-asset".into()),
            provenance: serde_json::json!({"sourceKind":"playlist","playlistPosition":1,"occurrencePositions":[1,3],"captureMarker":"retained"}),
            ..Track::default()
        };
        let saved = Track {
            id: snapshot.id.clone(),
            local_path: None,
            local_availability: "none".into(),
            asset_id: None,
            provenance: serde_json::json!({"audioCandidate":{"provider":"youtube","providerId":"abc"},"candidateUrl":"https://example.invalid/stable"}),
            ..Track::default()
        };
        let merged = merge_snapshot_track_state(vec![snapshot], vec![saved]);
        let occurrences = burrata_core::browser_import::expand_playlist_occurrences(merged);
        assert_eq!(occurrences.len(), 2);
        assert_eq!(
            occurrences
                .iter()
                .map(|track| track.duration_seconds)
                .collect::<Vec<_>>(),
            vec![Some(245.48); 2]
        );
        assert_eq!(
            occurrences
                .iter()
                .map(|track| track.provenance["position"].as_u64().unwrap())
                .collect::<Vec<_>>(),
            vec![1, 3]
        );
        for track in occurrences {
            assert_eq!(track.local_path, None);
            assert_eq!(track.local_availability, "none");
            assert_eq!(track.asset_id, None);
            assert_eq!(track.provenance["captureMarker"], "retained");
            assert_eq!(
                track.provenance["candidateUrl"],
                "https://example.invalid/stable"
            );
            assert_eq!(track.provenance["audioCandidate"]["provider"], "youtube");
        }
    }

    fn save_local(store: &Store, path: &Path, id: &str, artist: &str, title: &str) -> Track {
        fs::write(path, b"audio").unwrap();
        let track = Track {
            id: format!("local:{id}"),
            provider: "local".into(),
            provider_id: id.into(),
            source_url: format!("local:{id}"),
            artist: artist.into(),
            title: title.into(),
            local_path: Some(path.to_string_lossy().into_owned()),
            ..Track::default()
        };
        store.save_track(&track).unwrap();
        store
            .save_asset(&LocalAsset {
                sample_rate: None,
                channels: None,
                bit_depth: None,
                duration_seconds: None,
                size_bytes: None,
                bitrate_origin: None,
                id: format!("asset:{id}"),
                recording_id: track.id.clone(),
                path: path.to_string_lossy().into_owned(),
                hash: id.into(),
                source_codec: "mp3".into(),
                final_codec: "mp3".into(),
                source_bitrate: None,
                final_bitrate: None,
                processing: "external-readonly".into(),
                track: track.clone(),
            })
            .unwrap();
        track
    }

    #[test]
    fn dj_xml_syncs_without_m3u_and_clears_deselected_playlists() {
        use crate::playlist_mirror_options::{set_playlist_mirror_options, PlaylistMirrorOptions};

        let directory = tempfile::tempdir().unwrap();
        let music = directory.path().join("Music");
        fs::create_dir(&music).unwrap();
        let store = crate::storage_open::open_store(&directory.path().join("db.sqlite")).unwrap();
        let settings = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            playlist_mirroring_enabled: false,
            ..Settings::default()
        };
        let collection = store.create_collection("Selected & Local").unwrap();
        let other = store.create_collection("Omitted").unwrap();
        let first = save_local(&store, &music.join("one.mp3"), "first", "Artist", "First");
        let second = save_local(&store, &music.join("two.mp3"), "second", "Artist", "Second");
        store
            .replace_playlist_entries(&collection.id, &[second.clone(), first, second])
            .unwrap();
        store.replace_playlist_entries(&other.id, &[]).unwrap();

        let target = dj_xml_path(&settings).unwrap();
        assert!(!automatic_mirrors_enabled(&store, &settings).unwrap());
        sync_playlists(&store, &settings).unwrap();
        assert!(!target.exists());
        set_playlist_mirror_options(
            &store,
            &collection.id,
            PlaylistMirrorOptions {
                included: false,
                include_dj_xml: true,
                include_media_links: Some(false),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(automatic_mirrors_enabled(&store, &settings).unwrap());
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, b"unmanaged").unwrap();
        let alternate = target.with_file_name("Burrata iTunes Library (2).xml");
        assert!(sync_playlists(&store, &settings).unwrap().warnings[0].contains("Library (2).xml"));
        assert!(alternate.exists());
        fs::remove_file(&alternate).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"unmanaged");
        fs::remove_file(&target).unwrap();

        assert!(sync_playlists(&store, &settings)
            .unwrap()
            .warnings
            .is_empty());
        let original = fs::read_to_string(&target).unwrap();
        assert!(original.contains("Selected &amp; Local"));
        assert!(!original.contains("Omitted"));
        assert_eq!(fs::read_dir(target.parent().unwrap()).unwrap().count(), 1);
        let edited = format!("{original}<!-- another app -->");
        fs::write(&target, &edited).unwrap();
        sync_with_prompt(&store, &settings, None, true, Some(&|_| DjChoice::Cancel)).unwrap();
        assert!(!alternate.exists());
        assert_eq!(fs::read_to_string(&target).unwrap(), edited);
        sync_playlists(&store, &settings).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), edited);
        assert_eq!(fs::read_to_string(&alternate).unwrap(), original);
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            fs::remove_file(&alternate).unwrap();
            DJ_EXCHANGE_UNAVAILABLE.with(|flag| flag.set(true));
            let fallback =
                sync_with_prompt(&store, &settings, None, true, Some(&|_| DjChoice::Replace))
                    .unwrap();
            assert!(fallback.warnings[0].contains("Library (2).xml"));
            assert_eq!(fs::read_to_string(&target).unwrap(), edited);
            assert_eq!(fs::read_to_string(&alternate).unwrap(), original);
        }
        sync_with_prompt(&store, &settings, None, true, Some(&|_| DjChoice::Replace)).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), original);
        fs::write(&target, &edited).unwrap();
        sync_with_prompt(
            &store,
            &settings,
            None,
            true,
            Some(&|_| {
                fs::write(&target, b"changed while deciding").unwrap();
                DjChoice::Replace
            }),
        )
        .unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"changed while deciding");
        assert_eq!(fs::read_to_string(&alternate).unwrap(), original);
        sync_with_prompt(&store, &settings, None, true, Some(&|_| DjChoice::Replace)).unwrap();
        let items = original
            .split_once("<key>Playlist Items</key><array>")
            .unwrap()
            .1;
        let ids = items
            .split("<key>Track ID</key><integer>")
            .skip(1)
            .map(|row| row.split_once("</integer>").unwrap().0)
            .collect::<Vec<_>>();
        assert_eq!(ids.len(), 3);
        assert_eq!(ids[0], ids[2]);
        assert_ne!(ids[0], ids[1]);

        set_playlist_mirror_options(&store, &collection.id, PlaylistMirrorOptions::default())
            .unwrap();
        store
            .save_playlist_sync_state(&restored_sync_state())
            .unwrap();
        assert!(
            sync_playlists(&store, &settings).unwrap().warnings[0].contains("paused after restore")
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), original);
        let review = preview_restored_playlist_sync(&store, &settings).unwrap();
        resume_reviewed_restored_playlist_sync(&store, &settings, &review.review_token).unwrap();
        sync_playlists(&store, &settings).unwrap();
        assert!(fs::read_to_string(&target)
            .unwrap()
            .contains("<key>Playlists</key><array>\n</array>"));

        set_playlist_mirror_options(
            &store,
            &collection.id,
            PlaylistMirrorOptions {
                include_dj_xml: true,
                ..Default::default()
            },
        )
        .unwrap();
        fs::write(&target, b"unmanaged").unwrap();
        fs::remove_file(&alternate).unwrap();
        sync_playlists(&store, &settings).unwrap();
        assert_eq!(fs::read_to_string(&alternate).unwrap(), original);
        fs::remove_file(&target).unwrap();
        set_playlist_mirror_options(&store, &collection.id, PlaylistMirrorOptions::default())
            .unwrap();
        assert!(automatic_mirrors_enabled(&store, &settings).unwrap());
        // Report fixture I/O failures after sync has released the shared playlist lock.
        fn external_save(path: &Path) -> std::io::Result<()> {
            let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
            let mut replacement = tempfile::NamedTempFile::new_in(parent)?;
            replacement.write_all(b"external save")?;
            replacement
                .into_temp_path()
                .persist(path)
                .map_err(|e| e.error)
        }
        #[cfg(windows)]
        DJ_EXTERNAL_SAVE.with(|hook| hook.set(Some(external_save)));
        // The first open reads the receipt candidate. On Unix swap the
        // pathname while the final digest still reads the original inode.
        #[cfg(not(windows))]
        DJ_EXTERNAL_SAVE.with(|hook| {
            hook.set(Some(|_| {
                DJ_EXTERNAL_SAVE.with(|hook| hook.set(Some(external_save)));
                Ok(())
            }))
        });
        let raced = sync_playlists(&store, &settings).unwrap();
        let recovery = raced
            .warnings
            .iter()
            .find_map(|warning| {
                warning
                    .strip_prefix("Previous DJ XML kept as ")?
                    .strip_suffix('.')
            })
            .unwrap_or_else(|| panic!("Missing DJ XML recovery warning ({:?})", raced.warnings));
        assert_eq!(
            fs::read(target.with_file_name(recovery)).unwrap(),
            b"external save"
        );
        let cleared = fs::read_to_string(&alternate).unwrap();
        assert!(cleared.contains("<key>Playlists</key><array>\n</array>"));
        let receipt = store
            .get_json_preference(&dj_receipt_key(&target))
            .unwrap()
            .unwrap();
        assert_eq!(receipt["index"], 2);
        assert_eq!(receipt["hash"], digest(cleared.as_bytes()));
        assert!(!target.exists());
    }

    #[test]
    fn simultaneous_source_and_mirror_changes_preserve_source_and_personal_conflict_order() {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("Music");
        let playlists = dir.path().join("source-playlists");
        fs::create_dir_all(&music).unwrap();
        fs::create_dir_all(&playlists).unwrap();
        let audio = music.join("song.mp3");
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let track = save_local(&store, &audio, "song", "Artist", "Song");
        let source = playlists.join("Set.m3u8");
        fs::write(
            &source,
            format!("#EXTM3U\n#EXTINF:180,Artist - Song\n{}\n", audio.display()),
        )
        .unwrap();
        let settings = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            playlist_directories: vec![playlists.to_string_lossy().into_owned()],
            ..Settings::default()
        };
        let imported =
            import_discovered_playlist(&store, &settings, &source.to_string_lossy()).unwrap();
        sync_playlists(&store, &settings).unwrap();
        let mirror = PathBuf::from(
            read_state(&store)
                .unwrap()
                .mirror_paths
                .get(&imported.collection.id)
                .expect("sync records its generated mirror path"),
        );
        fs::write(
            &source,
            format!(
                "#EXTM3U\n# changed source\n#EXTINF:180,Artist - Song\n{}\n",
                audio.display()
            ),
        )
        .unwrap();
        fs::write(
            &mirror,
            format!(
                "#EXTM3U\n#EXTINF:180,Artist - Song\n{}\n#EXTINF:180,Artist - Song\n{}\n",
                audio.display(),
                audio.display()
            ),
        )
        .unwrap();
        let status = sync_playlists(&store, &settings).unwrap();
        assert!(status
            .warnings
            .iter()
            .any(|warning| warning.contains("simultaneous source and mirror edits")));
        assert!(source.exists());
        assert_eq!(
            store
                .list_tracks("collection", Some(&imported.collection.id))
                .unwrap()
                .len(),
            1
        );
        let collections = store.list_collections().unwrap();
        let personal = collections
            .into_iter()
            .find(|c| c.name.ends_with("Personal copy)"))
            .unwrap_or_else(|| {
                panic!(
                    "personal copy missing; names={:?}",
                    store
                        .list_collections()
                        .unwrap()
                        .iter()
                        .map(|c| &c.name)
                        .collect::<Vec<_>>()
                )
            });
        let tracks = store.list_tracks("collection", Some(&personal.id)).unwrap();
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].id, track.id);
        assert_eq!(tracks[1].id, track.id);
        assert!(
            list_mirror_snapshots(&store, &imported.collection.id)
                .unwrap()
                .len()
                >= 2
        );
    }

    type Kept = (
        Vec<String>,
        Vec<String>,
        Vec<(
            usize,
            Vec<f64>,
            Option<crate::portable_playlist::PlaybackRange>,
        )>,
    );

    /// A protected original (songs A, B) with its personal copy, as after the first edit in Burrata.
    struct Guarded {
        dir: tempfile::TempDir,
        store: Store,
        settings: Settings,
        source: PathBuf,
        mirror: PathBuf,
        original: String,
        copy: String,
        tracks: HashMap<&'static str, Track>,
    }

    impl Guarded {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let music = dir.path().join("Music");
            let playlists = dir.path().join("source-playlists");
            fs::create_dir_all(&music).unwrap();
            fs::create_dir_all(&playlists).unwrap();
            let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
            let tracks = ["A", "B", "C", "D", "E", "F"]
                .into_iter()
                .map(|name| {
                    let audio = music.join(format!("{name}.mp3"));
                    (name, save_local(&store, &audio, name, "Artist", name))
                })
                .collect::<HashMap<_, _>>();
            let source = playlists.join("Set.m3u8");
            let settings = Settings {
                music_directory: music.to_string_lossy().into_owned(),
                playlist_directories: vec![playlists.to_string_lossy().into_owned()],
                ..Settings::default()
            };
            fs::write(&source, Self::file(&tracks, &["A", "B"])).unwrap();
            let original = import_discovered_playlist(&store, &settings, &source.to_string_lossy())
                .unwrap()
                .collection
                .id;
            sync_playlists(&store, &settings).unwrap();
            let mirror = PathBuf::from(&read_state(&store).unwrap().mirror_paths[&original]);
            let copy = ensure_editable_collection(&store, &original).unwrap();
            assert_ne!(copy, original);
            Guarded {
                dir,
                store,
                settings,
                source,
                mirror,
                original,
                copy,
                tracks,
            }
        }

        fn file(tracks: &HashMap<&'static str, Track>, names: &[&str]) -> String {
            names.iter().fold("#EXTM3U\n".to_owned(), |text, name| {
                let path = tracks[name].local_path.as_ref().unwrap();
                format!("{text}#EXTINF:180,Artist - {name}\n{path}\n")
            })
        }

        fn set(&self, collection: &str, names: &[&str]) {
            let tracks = names
                .iter()
                .map(|name| self.tracks[name].clone())
                .collect::<Vec<_>>();
            self.store
                .replace_playlist_entries(collection, &tracks)
                .unwrap();
        }

        fn songs(&self, collection: &str) -> String {
            self.store
                .list_tracks("collection", Some(collection))
                .unwrap()
                .iter()
                .map(|track| track.title.as_str())
                .collect()
        }

        fn name(&self, collection: &str) -> String {
            let collections = self.store.list_collections().unwrap();
            collections
                .into_iter()
                .find(|item| item.id == collection)
                .unwrap()
                .name
        }

        /// Everything a replacement could take from a playlist.
        fn kept(&self, collection: &str) -> Kept {
            let notes = self.store.list_playlist_entry_notes(collection).unwrap();
            let annotations = crate::playlist_hierarchy::load(&self.store)
                .unwrap()
                .playlists
                .into_iter()
                .filter(|playlist| playlist.collection_id == collection)
                .flat_map(|playlist| playlist.occurrences)
                .enumerate()
                .filter(|(_, entry)| !entry.cue_points.is_empty() || entry.playback_range.is_some())
                .map(|(index, entry)| (index, entry.cue_points, entry.playback_range))
                .collect();
            (
                self.store.playlist_contents(collection).unwrap(),
                notes.into_iter().map(|note| note.body).collect(),
                annotations,
            )
        }

        /// The fixture with a playlist imported from a browser as the original instead.
        fn browser() -> Self {
            let mut fixture = Guarded::new();
            let chart = crate::models::Chart {
                id: "snapshot-one".into(),
                provider: "spotify".into(),
                title: "Set".into(),
                source_url: "https://open.spotify.com/playlist/fixture".into(),
                fetched_at: "2026-10-24T12:00:00Z".into(),
                tracks: vec![fixture.tracks["A"].clone(), fixture.tracks["B"].clone()],
                stale: false,
                warning: None,
            };
            let snapshot = serde_json::from_value(serde_json::json!({
                "schemaVersion": 1, "provider": "spotify", "kind": "playlist", "title": "Set",
                "sourceUrl": chart.source_url, "capturedAt": chart.fetched_at, "complete": true,
                "expectedTotal": 0, "warnings": [], "entries": [],
            }))
            .unwrap();
            fixture.original = fixture
                .store
                .import_browser_chart(&chart, &snapshot)
                .unwrap()
                .collection_id;
            fixture.sync();
            fixture.mirror = fixture.mirror_of(&fixture.original);
            fixture.copy = ensure_editable_collection(&fixture.store, &fixture.original).unwrap();
            assert_ne!(fixture.copy, fixture.original);
            fixture
        }

        fn mirror_of(&self, collection: &str) -> PathBuf {
            PathBuf::from(&read_state(&self.store).unwrap().mirror_paths[collection])
        }

        /// As after an upgrade: nothing was stored yet about any exchange with a file.
        fn forget_revisions(&self) {
            let mut state = self.store.playlist_sync_state().unwrap().unwrap();
            let fields = state.as_object_mut().unwrap();
            fields.remove("personalBaselines");
            fields.remove("mirrorRevisions");
            self.store.save_playlist_sync_state(&state).unwrap();
        }

        /// Write something on one entry that only Burrata holds.
        fn annotate(&self, collection: &str, index: usize, what: &str) {
            let rows = self.store.list_playlist_occurrences(collection).unwrap();
            if what == "entry note" {
                let key = format!("{collection}/{}", rows[index].occurrence_id);
                self.store
                    .set_note("playlist_entry", &key, "", "keep me", None)
                    .unwrap();
                return;
            }
            let mut hierarchy = crate::playlist_hierarchy::load(&self.store).unwrap();
            let position = hierarchy
                .playlists
                .iter()
                .position(|playlist| playlist.collection_id == collection);
            let position = position.unwrap_or_else(|| {
                hierarchy
                    .playlists
                    .push(crate::playlist_hierarchy::PlaylistPlacement {
                        collection_id: collection.to_owned(),
                        ..Default::default()
                    });
                hierarchy.playlists.len() - 1
            });
            let placement = &mut hierarchy.playlists[position];
            let section_id = placement.sections.first().map(|s| s.id.clone());
            placement.occurrences = rows
                .iter()
                .enumerate()
                .map(|(row_index, row)| {
                    let mut entry = crate::playlist_hierarchy::OccurrenceMetadata {
                        id: row.occurrence_id.clone(),
                        section_id: section_id.clone(),
                        ..Default::default()
                    };
                    if row_index == index {
                        if what == "hierarchy note" {
                            entry.note = Some("keep me".into());
                        } else if what == "cue points" {
                            entry.cue_points = vec![12.0];
                        } else {
                            entry.playback_range = Some(crate::portable_playlist::PlaybackRange {
                                start_seconds: 1.0,
                                end_seconds: 9.0,
                                ..Default::default()
                            });
                        }
                    }
                    entry
                })
                .collect();
            crate::playlist_hierarchy::save(&self.store, &hierarchy).unwrap();
        }

        fn edit_mirror(&self, names: &[&str]) {
            fs::write(&self.mirror, Self::file(&self.tracks, names)).unwrap();
        }

        fn restart(&mut self) {
            self.store =
                crate::storage_open::open_store(&self.dir.path().join("db.sqlite")).unwrap();
        }

        fn sync(&self) {
            sync_playlists(&self.store, &self.settings).unwrap();
        }

        fn conflicts(&self) -> Vec<String> {
            self.store
                .list_collections()
                .unwrap()
                .into_iter()
                .filter(|collection| collection.name.contains("(conflict "))
                .map(|collection| collection.id)
                .collect()
        }
    }

    #[test]
    fn edited_original_mirror_does_not_overwrite_an_edited_personal_copy() {
        for change in ["songs", "duplicate", "entry note", "section"] {
            let mut fixture = Guarded::new();
            let copy = fixture.copy.clone();
            match change {
                "songs" => fixture.set(&copy, &["A", "B", "C", "D"]),
                "duplicate" => fixture.set(&copy, &["A", "B", "A"]),
                "entry note" => {
                    let entry = &fixture.store.list_playlist_occurrences(&copy).unwrap()[1];
                    let key = format!("{copy}/{}", entry.occurrence_id);
                    fixture
                        .store
                        .set_note("playlist_entry", &key, "", "keep me", None)
                        .unwrap();
                }
                _ => fixture
                    .store
                    .replace_playlist_entries_with_portable_sections(
                        &copy,
                        &[fixture.tracks["A"].clone(), fixture.tracks["B"].clone()],
                        &[crate::portable_playlist::NamedItem {
                            id: "s1".into(),
                            name: "Late".into(),
                            ..Default::default()
                        }],
                        &[None, Some("s1".into())],
                    )
                    .unwrap(),
            }
            let before = fixture.kept(&copy);
            fixture.restart();
            fixture.edit_mirror(&["A", "E"]);
            fixture.sync();
            assert_eq!(fixture.kept(&copy), before, "{change}");
            let conflicts = fixture.conflicts();
            assert_eq!(conflicts.len(), 1, "{change}");
            assert_eq!(fixture.songs(&conflicts[0]), "AE", "{change}");
            assert_eq!(fixture.songs(&fixture.original), "AB", "{change}");
            fixture.restart();
            fixture.sync();
            fixture.sync();
            assert_eq!(fixture.kept(&copy), before, "{change}");
            assert_eq!(fixture.conflicts(), conflicts, "{change}");
        }
    }

    #[test]
    fn edited_original_mirror_keeps_updating_an_untouched_personal_copy() {
        let mut fixture = Guarded::new();
        for names in [&["A", "E"][..], &["A", "B", "F", "F"][..]] {
            fixture.restart();
            fixture.edit_mirror(names);
            fixture.sync();
            fixture.sync();
            assert_eq!(fixture.songs(&fixture.copy), names.concat());
            assert_eq!(fixture.songs(&fixture.original), "AB");
        }
        assert!(fixture.conflicts().is_empty());
    }

    #[test]
    fn source_and_mirror_edits_together_only_replace_an_untouched_personal_copy() {
        for edited in [false, true] {
            let mut fixture = Guarded::new();
            // An earlier file edit is what the copy was last given.
            fixture.edit_mirror(&["A", "E"]);
            fixture.sync();
            fixture.sync();
            if edited {
                fixture.set(&fixture.copy, &["A", "E", "C", "D"]);
            }
            // The source file changes, the original changes in the library and its mirror is edited.
            let source = Guarded::file(&fixture.tracks, &["A", "B"]);
            fs::write(&fixture.source, format!("{source}# changed\n")).unwrap();
            fixture.set(&fixture.original, &["A", "B", "F"]);
            fixture.restart();
            fixture.edit_mirror(&["A", "C"]);
            let status = sync_playlists(&fixture.store, &fixture.settings).unwrap();
            let conflicts = fixture.conflicts();
            assert_eq!(fixture.songs(&fixture.original), "ABF");
            if edited {
                assert_eq!(fixture.songs(&fixture.copy), "AECD");
                assert_eq!(conflicts.len(), 1);
                assert_eq!(fixture.songs(&conflicts[0]), "AC");
            } else {
                assert!(status.warnings.iter().any(|warning| {
                    warning.contains("preserved the mirror edit in a personal copy")
                }));
                assert_eq!(fixture.songs(&fixture.copy), "AC");
                assert!(conflicts.is_empty());
            }
            fixture.restart();
            fixture.sync();
            fixture.sync();
            assert_eq!(fixture.conflicts(), conflicts);
            assert_eq!(
                fixture.songs(&fixture.copy),
                if edited { "AECD" } else { "AC" }
            );
        }
    }

    #[test]
    fn a_copy_changed_back_to_look_like_the_original_is_not_replaced() {
        for (case, given) in [
            ("removed addition", &["A", "B", "C"][..]),
            ("removed duplicate", &["A", "B", "B"][..]),
            ("restored order", &["B", "A"][..]),
            ("restored name", &["A", "E"][..]),
        ] {
            for source_changes in [false, true] {
                let case = format!("{case}, source changes: {source_changes}");
                let mut fixture = Guarded::new();
                let copy = fixture.copy.clone();
                fixture.edit_mirror(given);
                fixture.sync();
                fixture.sync();
                assert_eq!(fixture.songs(&copy), given.concat(), "{case}");

                // The user changes the copy to what the original holds.
                let mut original = &["A", "B"][..];
                if source_changes {
                    original = &["A", "B", "F"];
                    fixture.set(&fixture.original, original);
                    let source = Guarded::file(&fixture.tracks, &["A", "B"]);
                    fs::write(&fixture.source, format!("{source}# changed\n")).unwrap();
                }
                fixture.set(&copy, original);
                if case.starts_with("restored name") {
                    let name = fixture.name(&fixture.original);
                    fixture.store.rename_collection(&copy, &name).unwrap();
                }
                let before = (fixture.name(&copy), fixture.kept(&copy));
                fixture.restart();
                fixture.edit_mirror(&["A", "E"]);
                fixture.sync();
                assert_eq!((fixture.name(&copy), fixture.kept(&copy)), before, "{case}");
                let conflicts = fixture.conflicts();
                assert_eq!(conflicts.len(), 1, "{case}");
                assert_eq!(fixture.songs(&conflicts[0]), "AE", "{case}");
                fixture.sync();
                fixture.restart();
                fixture.sync();
                assert_eq!((fixture.name(&copy), fixture.kept(&copy)), before, "{case}");
                assert_eq!(fixture.conflicts(), conflicts, "{case}");
            }
        }
    }

    #[test]
    fn a_malformed_personal_baseline_counts_as_a_changed_copy() {
        let fixture = Guarded::new();
        let mut state = read_state(&fixture.store).unwrap();
        state
            .personal_baselines
            .insert(fixture.copy.clone(), "not a fingerprint".into());
        state
            .personal_baselines
            .insert("no such playlist".into(), "stale".into());
        persist_state(&fixture.store, &state).unwrap();
        fixture.edit_mirror(&["A", "E"]);
        fixture.sync();
        assert_eq!(fixture.songs(&fixture.copy), "AB");
        assert_eq!(fixture.conflicts().len(), 1);
        // Only baselines of playlists that are gone for good are dropped.
        let baselines = read_state(&fixture.store).unwrap().personal_baselines;
        assert!(baselines.contains_key(&fixture.copy));
        assert!(!baselines.contains_key("no such playlist"));
        fixture.store.delete_collection(&fixture.copy).unwrap();
        fixture.sync();
        let baselines = read_state(&fixture.store).unwrap().personal_baselines;
        assert!(baselines.contains_key(&fixture.copy));
    }

    #[test]
    fn a_conflict_playlist_takes_the_new_title_of_the_file() {
        let fixture = Guarded::new();
        fixture.set(&fixture.copy, &["A", "B", "C"]);
        let text = Guarded::file(&fixture.tracks, &["A", "E"]);
        let text = text.replacen("#EXTM3U\n", "#EXTM3U\n#PLAYLIST:Evening\n", 1);
        fs::write(&fixture.mirror, text).unwrap();
        fixture.sync();
        let conflicts = fixture.conflicts();
        assert_eq!(conflicts.len(), 1);
        assert!(fixture
            .name(&conflicts[0])
            .starts_with("Evening (conflict "));
    }

    #[test]
    fn long_playlist_names_are_cut_for_copies_and_conflicts() {
        let fixture = Guarded::new();
        let long = "é".repeat(118);
        fixture
            .store
            .rename_collection(&fixture.original, &long)
            .unwrap();
        fixture.set(&fixture.copy, &["A", "B", "C"]);
        fixture.edit_mirror(&["A", "E"]);
        fixture.sync();
        let conflicts = fixture.conflicts();
        assert_eq!(conflicts.len(), 1);
        assert!(fixture.name(&conflicts[0]).chars().count() <= 120);

        // Making the copy again cuts the name too.
        fixture.store.delete_collection(&fixture.copy).unwrap();
        let copy = ensure_editable_collection(&fixture.store, &fixture.original).unwrap();
        let name = fixture.name(&copy);
        assert!(name.ends_with(" (Personal copy)") && name.chars().count() == 120);
    }

    #[test]
    fn an_edit_of_a_playlists_own_file_keeps_what_was_only_written_in_burrata() {
        for of_copy in [false, true] {
            // The last value: a pass runs between the change in Burrata and the file edit.
            for (what, seen) in [
                ("entry note", false),
                ("entry note", true),
                ("note on a duplicate", true),
                ("cue points", false),
                ("playback range", false),
            ] {
                let case = format!("{what}, copy: {of_copy}, seen: {seen}");
                let mut fixture = Guarded::new();
                let id = if of_copy {
                    fixture.copy.clone()
                } else {
                    fixture.store.create_collection("Mine").unwrap().id
                };
                let duplicate = what == "note on a duplicate";
                let (songs, edited): (&[&str], &[&str]) = if duplicate {
                    (&["A", "B", "C", "B"], &["A", "B", "C"])
                } else {
                    (&["A", "B", "C"], &["A", "C"])
                };
                fixture.set(&id, songs);
                fixture.sync();
                fixture.sync();
                let kind = if duplicate { "entry note" } else { what };
                fixture.annotate(&id, if duplicate { 3 } else { 1 }, kind);
                if seen {
                    fixture.restart();
                    fixture.sync();
                }
                let before = fixture.kept(&id);
                fs::write(
                    fixture.mirror_of(&id),
                    Guarded::file(&fixture.tracks, edited),
                )
                .unwrap();
                fixture.restart();
                fixture.sync();
                assert_eq!(fixture.kept(&id), before, "{case}");
                let conflicts = fixture.conflicts();
                assert_eq!(conflicts.len(), 1, "{case}");
                assert_eq!(fixture.songs(&conflicts[0]), edited.concat(), "{case}");
                fixture.sync();
                fixture.restart();
                fixture.sync();
                assert_eq!(fixture.kept(&id), before, "{case}");
                assert_eq!(fixture.conflicts(), conflicts, "{case}");
            }
        }
    }

    #[test]
    fn a_copy_without_a_proven_exchange_is_never_replaced() {
        for case in ["changed back", "nothing stored", "browser original"] {
            let mut fixture = if case == "browser original" {
                Guarded::browser()
            } else {
                Guarded::new()
            };
            let copy = fixture.copy.clone();
            if case == "nothing stored" {
                fixture.forget_revisions();
            } else {
                fixture.set(&copy, &["A", "B", "C"]);
                fixture.set(&copy, &["A", "B"]);
                let name = fixture.name(&fixture.original);
                fixture.store.rename_collection(&copy, &name).unwrap();
            }
            let before = (fixture.name(&copy), fixture.kept(&copy));
            fixture.restart();
            let text = Guarded::file(&fixture.tracks, &["A", "E"]);
            let text = text.replacen("#EXTM3U\n", "#EXTM3U\n#PLAYLIST:Evening\n", 1);
            fs::write(&fixture.mirror, text).unwrap();
            fixture.sync();
            assert_eq!((fixture.name(&copy), fixture.kept(&copy)), before, "{case}");
            let conflicts = fixture.conflicts();
            assert_eq!(conflicts.len(), 1, "{case}");
            assert_eq!(fixture.songs(&conflicts[0]), "AE", "{case}");
            fixture.sync();
            fixture.restart();
            fixture.sync();
            assert_eq!((fixture.name(&copy), fixture.kept(&copy)), before, "{case}");
            assert_eq!(fixture.conflicts(), conflicts, "{case}");
        }
    }

    #[test]
    fn without_a_stored_revision_any_difference_in_the_file_is_a_conflict() {
        for of_copy in [false, true] {
            let mut fixture = Guarded::new();
            let (id, file) = if of_copy {
                let copy = fixture.copy.clone();
                fixture.store.rename_collection(&copy, "My set").unwrap();
                fixture.annotate(&copy, 0, "entry note");
                (copy, fixture.mirror.clone())
            } else {
                let id = fixture.store.create_collection("Mine").unwrap().id;
                fixture.set(&id, &["A", "B"]);
                fixture.sync();
                let file = fixture.mirror_of(&id);
                (id, file)
            };
            fixture.sync();
            fixture.forget_revisions();

            // Only the title differs: it is kept beside the playlist, not dropped or taken over.
            let text = fs::read_to_string(&file).unwrap();
            let title = text
                .lines()
                .find(|line| line.starts_with("#PLAYLIST:"))
                .unwrap()
                .to_owned();
            fs::write(&file, text.replacen(&title, "#PLAYLIST:Evening", 1)).unwrap();
            let before = (fixture.name(&id), fixture.kept(&id));
            fixture.restart();
            fixture.sync();
            assert_eq!((fixture.name(&id), fixture.kept(&id)), before);
            let conflicts = fixture.conflicts();
            assert_eq!(conflicts.len(), 1, "copy: {of_copy}");
            assert!(fixture
                .name(&conflicts[0])
                .starts_with("Evening (conflict "));

            fixture.sync();
            fixture.restart();
            fs::write(&file, Guarded::file(&fixture.tracks, &["A", "E"])).unwrap();
            fixture.sync();
            if of_copy {
                // The original's file never gets authority over a copy it has no revision of.
                assert_eq!((fixture.name(&id), fixture.kept(&id)), before);
                assert_eq!(fixture.conflicts().len(), 2);
            } else {
                assert_eq!(fixture.songs(&id), "AE");
                // An untouched file is enough to store what a later edit is compared with.
                fixture.sync();
                fixture.forget_revisions();
                fixture.restart();
                fixture.sync();
                fs::write(&file, Guarded::file(&fixture.tracks, &["A", "F"])).unwrap();
                fixture.sync();
                assert_eq!(fixture.songs(&id), "AF");
                assert_eq!(fixture.conflicts(), conflicts);
            }
        }
    }

    #[test]
    fn a_file_edit_never_deletes_what_the_file_did_not_show() {
        for of_copy in [false, true] {
            for (what, change) in [
                ("entry note", "rename"),
                ("entry note", "add"),
                ("entry note", "first publication"),
                ("note on a duplicate", "add"),
                ("cue points", "add"),
                ("playback range", "rename"),
            ] {
                let case = format!("{what}, {change}, copy: {of_copy}");
                let mut fixture = Guarded::new();
                let id = if of_copy {
                    fixture.copy.clone()
                } else {
                    fixture.store.create_collection("Mine").unwrap().id
                };
                let duplicate = what == "note on a duplicate";
                let mut songs = if duplicate {
                    vec!["A", "B", "C", "B"]
                } else {
                    vec!["A", "B", "C"]
                };
                fixture.set(&id, &songs);
                if change != "first publication" {
                    fixture.sync();
                }
                let kind = if duplicate { "entry note" } else { what };
                fixture.annotate(&id, if duplicate { 3 } else { 1 }, kind);
                if change == "add" {
                    songs.push("D");
                    fixture.set(&id, &songs);
                } else if change == "rename" {
                    fixture.store.rename_collection(&id, "Renamed").unwrap();
                }
                fixture.sync();
                fixture.sync();
                let before = fixture.kept(&id);
                // The other program removes one B.
                let mut edited = songs.clone();
                let removed = if duplicate { 3 } else { 1 };
                edited.remove(removed);
                fs::write(
                    fixture.mirror_of(&id),
                    Guarded::file(&fixture.tracks, &edited),
                )
                .unwrap();
                fixture.restart();
                fixture.sync();
                assert_eq!(fixture.kept(&id), before, "{case}");
                let conflicts = fixture.conflicts();
                assert_eq!(conflicts.len(), 1, "{case}");
                assert_eq!(fixture.songs(&conflicts[0]), edited.concat(), "{case}");
                fixture.sync();
                fixture.restart();
                fixture.sync();
                assert_eq!(fixture.kept(&id), before, "{case}");
                assert_eq!(fixture.conflicts(), conflicts, "{case}");
            }
        }
    }

    #[test]
    fn a_file_edit_may_remove_a_song_without_annotations() {
        let fixture = Guarded::new();
        let id = fixture.store.create_collection("Mine").unwrap().id;
        fixture.set(&id, &["A", "B", "C"]);
        fixture.annotate(&id, 0, "entry note");
        fixture.sync();
        fixture.sync();
        let file = fixture.mirror_of(&id);
        fs::write(&file, Guarded::file(&fixture.tracks, &["A", "C"])).unwrap();
        fixture.sync();
        assert_eq!(fixture.songs(&id), "AC");
        assert_eq!(fixture.kept(&id).1, ["keep me"]);
        assert!(fixture.conflicts().is_empty());
    }

    #[test]
    fn reducing_either_annotated_duplicate_preserves_both_occurrences() {
        for annotated in [1, 3] {
            for removed in [1, 3] {
                for kind in [
                    "entry note",
                    "hierarchy note",
                    "playback range",
                    "cue points",
                ] {
                    let mut fixture = Guarded::new();
                    let id = fixture.store.create_collection("Mine").unwrap().id;
                    fixture.set(&id, &["A", "B", "C", "B"]);
                    add_section(&fixture.store, &id);
                    fixture.sync();
                    fixture.annotate(&id, annotated, kind);
                    fixture.store.rename_collection(&id, "Renamed").unwrap();
                    fixture.sync();
                    let before = fixture.kept(&id);
                    let entries = |f: &Guarded| {
                        let tracks = f.store.list_tracks("collection", Some(&id)).unwrap();
                        crate::playlist_hierarchy::portable_entries(&f.store, &id, &tracks).unwrap()
                    };
                    let original = entries(&fixture);
                    assert!(original[annotated].section_id.is_some());
                    if kind == "playback range" {
                        assert!(original[annotated].playback_range.is_some());
                        assert!(original[4 - annotated].playback_range.is_none());
                    }
                    let path = fixture.mirror_of(&id);
                    let text = fs::read_to_string(&path).unwrap();
                    let mut lines = text.lines().collect::<Vec<_>>();
                    let start = lines
                        .iter()
                        .enumerate()
                        .filter(|(_, line)| line.starts_with("#BURRATA-TRACK:"))
                        .nth(removed)
                        .unwrap()
                        .0;
                    lines.drain(start..start + 4);
                    fs::write(path, format!("{}\n", lines.join("\n"))).unwrap();
                    fixture.sync();
                    fixture.restart();
                    fixture.sync();
                    assert_eq!(fixture.kept(&id), before);
                    assert_eq!(entries(&fixture), original);
                    let conflicts = fixture.conflicts();
                    assert_eq!(conflicts.len(), 1);
                    assert_eq!(
                        fixture.songs(&conflicts[0]),
                        if removed == 1 { "ACB" } else { "ABC" }
                    );
                }
            }
        }
    }

    fn before_copy(action: impl FnOnce(&Path) + 'static) {
        BEFORE_COPY.with(|hook| *hook.borrow_mut() = Some(Box::new(action)));
    }

    #[test]
    fn exclusive_copy_loses_to_an_external_save_in_all_three_paths() {
        for mode in ["publish", "restore", "restart", "copy"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("list.m3u8");
            fs::write(&path, b"old").unwrap();
            let mut files = Publications::new(dir.path(), 2).unwrap();
            before_copy(move |to| {
                if mode != "copy" {
                    fs::write(to, b"third").unwrap();
                }
            });
            let result = if mode == "restart" {
                let slot = files.reserve("list").unwrap();
                fs::rename(&path, slot.join("original")).unwrap();
                files = Publications::new(dir.path(), 2).unwrap();
                files.recover(&mut SyncState::default(), "list", &path)
            } else {
                let known = if mode == "restore" {
                    vec![]
                } else {
                    vec![digest(b"old")]
                };
                files.publish("list", &path, Some(b"new"), &known)
            };
            assert_eq!(result.is_ok(), mode == "copy");
            assert_eq!(
                fs::read(&path).unwrap(),
                if mode == "copy" {
                    &b"new"[..]
                } else {
                    &b"third"[..]
                }
            );
            assert_eq!(
                fs::read(files.slots["list"][0].join("original")).unwrap(),
                b"old"
            );
        }
    }

    #[test]
    fn a_competing_save_pauses_only_its_mirror() {
        let fixture = Guarded::new();
        let id = fixture.store.create_collection("Mine").unwrap().id;
        fixture.set(&id, &["A"]);
        fixture.sync();
        let path = fixture.mirror_of(&id);
        fixture.set(&id, &["A", "C"]);
        let expected = path.clone();
        before_copy(move |to| {
            assert_eq!(to, expected.as_path());
            fs::write(to, b"third").unwrap();
        });
        let status = sync_playlists(&fixture.store, &fixture.settings).unwrap();
        assert!(status
            .warnings
            .iter()
            .any(|w| w.contains(CHANGED_WHILE_WRITING)));
        assert_eq!(fs::read(&path).unwrap(), b"third");
        assert_eq!(status.paused_mirrors, [id]);
    }

    fn age_hold(slot: &Path) {
        let record = slot.join("receipt");
        let mut receipt: Receipt = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
        receipt.published_ms -= HOLD_DAY + 1;
        fs::write(record, serde_json::to_vec(&receipt).unwrap()).unwrap();
    }

    #[test]
    fn writes_through_the_old_descriptor_survive_restart_and_retirement() {
        for delayed in [false, true] {
            let mut fixture = Guarded::new();
            let id = fixture.store.create_collection("Mine").unwrap().id;
            fixture.set(&id, &["A"]);
            fixture.sync();
            let path = fixture.mirror_of(&id);
            let root = mirrors_dir(&fixture.settings).unwrap();
            let mut writer = fs::OpenOptions::new().write(true).open(&path).unwrap();
            let external = b"#EXTM3U\n# saved externally\n";
            let save = move || {
                writer.set_len(0).unwrap();
                writer.write_all(external).unwrap();
                writer.sync_all().unwrap();
                drop(writer);
            };
            let mut save = Some(save);
            if !delayed {
                let during = save.take().unwrap();
                before_copy(move |_| during());
            }
            fixture.set(&id, &["A", "B"]);
            fixture.sync();
            if let Some(after) = save {
                after();
            }
            let files = Publications::new(&root, 20).unwrap();
            let slot = &files.slots[&id][0];
            let held = slot.join("original");
            assert_eq!(fs::read(&held).unwrap(), external);
            age_hold(slot);
            fixture.restart();
            fixture.sync();
            assert_eq!(fs::read(&held).unwrap(), external);
            assert!(list_mirror_snapshots(&fixture.store, &id)
                .unwrap()
                .iter()
                .any(|s| s.contents.as_bytes() == external));
            let mut settings = fixture.settings.clone();
            settings.playlist_directories = vec![files.dir.to_string_lossy().into_owned()];
            assert!(!playlist_files::list_local_playlists(&settings)
                .unwrap()
                .iter()
                .any(|f| Path::new(&f.path).starts_with(&files.dir)));
        }
    }

    #[test]
    fn recovery_bounds_holds_and_cleans_only_owned_temporary_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("list.m3u8");
        fs::write(&path, b"old").unwrap();
        let mut files = Publications::new(root, 1).unwrap();
        files
            .publish("list", &path, Some(b"new"), &[digest(b"old")])
            .unwrap();
        let slot = files.slots["list"][0].clone();
        let interrupted = files.reserve("other").unwrap();
        fs::write(interrupted.join("writing"), b"unfinished").unwrap();
        let unrelated = root.join("other.tmp");
        fs::write(&unrelated, b"mine").unwrap();
        fs::write(displaced(&root.join("raw.m3u8")), [0xff]).unwrap();
        fs::write(root.join("raw.m3u8"), b"latest").unwrap();
        let mut files = Publications::new(root, 1).unwrap();
        let mut state = SyncState::default();
        let late = displaced(&root.join("late.m3u8"));
        files.recover(&mut state, "list", &path).unwrap();
        fs::write(&late, b"after directory scan").unwrap();
        for id in ["other", "raw", "late"] {
            files
                .recover(&mut state, id, &root.join(format!("{id}.m3u8")))
                .unwrap();
        }
        assert!(
            late.exists(),
            "a second scan would have moved the late arrival"
        );
        assert!(!interrupted.exists());
        assert!(unrelated.exists());
        assert_eq!(
            fs::read(files.slots["raw"][0].join("original")).unwrap(),
            [0xff]
        );
        assert!(files
            .publish("list", &path, Some(b"next"), &[digest(b"new")])
            .is_err());
        assert_eq!(fs::read(&path).unwrap(), b"new");
        age_hold(&slot);
        files.recover(&mut state, "list", &path).unwrap();
        assert!(!slot.exists());
        files
            .publish("list", &path, Some(b"next"), &[digest(b"new")])
            .unwrap();
    }

    #[test]
    fn retry_keeps_an_emptied_conflict_and_records_one_replacement_for_an_edited_one() {
        for stop in ["empty", "created", "copied", "filled"] {
            let mut fixture = Guarded::new();
            fixture.set(&fixture.copy, &["A", "B", "C"]);
            let state = fixture.store.playlist_sync_state().unwrap().unwrap();
            fixture.edit_mirror(&["A", "E"]);
            let edited = fs::read(&fixture.mirror).unwrap();
            fixture.sync();
            let first = fixture.conflicts()[0].clone();
            if stop == "empty" {
                fixture.set(&first, &[]);
            } else {
                fixture.set(&first, &["D"]);
                if stop != "filled" {
                    let tracks = [fixture.tracks["A"].clone(), fixture.tracks["E"].clone()];
                    let next = fixture
                        .store
                        .conflict_playlist(
                            &fixture.original,
                            &digest(&edited),
                            "Set (conflict retry)",
                            &tracks,
                        )
                        .unwrap()
                        .unwrap();
                    assert_ne!(first, next);
                    if stop == "copied" {
                        fixture
                            .store
                            .copy_guest_playlist_entries(&fixture.original, &next)
                            .unwrap();
                    }
                }
            }
            for _ in 0..2 {
                fixture.store.save_playlist_sync_state(&state).unwrap();
                fs::write(&fixture.mirror, &edited).unwrap();
                fixture.restart();
                fixture.sync();
                let ids = fixture.conflicts();
                if stop == "empty" {
                    assert_eq!(ids, [first.clone()]);
                    assert_eq!(fixture.songs(&first), "");
                } else {
                    assert_eq!(ids.len(), 2);
                    assert_eq!(fixture.songs(&first), "D");
                    let next = ids.iter().find(|id| **id != first).unwrap();
                    assert_eq!(fixture.songs(next), "AE");
                }
            }
        }
    }

    /// Where a mirror file waits while its successor is put in place.
    fn displaced(path: &Path) -> PathBuf {
        let name = path.file_name().unwrap().to_string_lossy();
        path.with_file_name(format!(
            "{name}.displaced-00000000-0000-4000-8000-000000000001"
        ))
    }

    #[test]
    fn a_file_saved_by_another_program_is_not_replaced_by_publication() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("list.m3u8");
        fs::write(&path, "saved by another program").unwrap();
        let known = [digest(b"what Burrata wrote")];
        let mut publications = Publications::new(dir.path(), 20).unwrap();
        assert!(publications
            .publish("list", &path, Some(b"new"), &known)
            .is_err());
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "saved by another program"
        );
        let known = [digest(b"saved by another program")];
        publications
            .publish("list", &path, Some(b"new"), &known)
            .unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(
            fs::read(publications.slots["list"][1].join("original")).unwrap(),
            b"saved by another program"
        );
        fs::remove_file(&path).unwrap();
        publications
            .publish("list", &path, Some(b"again"), &[])
            .unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "again");
    }

    #[test]
    fn a_publication_that_was_interrupted_is_taken_up_again() {
        let mut fixture = Guarded::new();
        let id = fixture.store.create_collection("Mine").unwrap().id;
        fixture.set(&id, &["A", "B"]);
        fixture.sync();
        let file = fixture.mirror_of(&id);
        let written = fs::read_to_string(&file).unwrap();

        // Stopped after the old file was moved aside.
        fs::rename(&file, displaced(&file)).unwrap();
        fixture.restart();
        fixture.sync();
        assert_eq!(fs::read_to_string(&file).unwrap(), written);
        assert!(!displaced(&file).exists());

        // A version left beside the file is archived, not lost.
        fs::write(displaced(&file), "#EXTM3U\n# left behind\n").unwrap();
        fixture.set(&id, &["A", "B", "C"]);
        fixture.restart();
        fixture.sync();
        assert!(!displaced(&file).exists());
        assert!(list_mirror_snapshots(&fixture.store, &id)
            .unwrap()
            .iter()
            .any(|snapshot| snapshot.contents.contains("# left behind")));
    }

    #[test]
    fn an_interrupted_pass_does_not_make_the_conflict_playlist_twice() {
        let mut fixture = Guarded::new();
        fixture.set(&fixture.copy, &["A", "B", "C"]);
        let state = fixture.store.playlist_sync_state().unwrap().unwrap();
        fixture.edit_mirror(&["A", "E"]);
        let edited = fs::read_to_string(&fixture.mirror).unwrap();
        fixture.sync();
        let conflicts = fixture.conflicts();
        assert_eq!(conflicts.len(), 1);
        // As if the pass had stopped right after making it.
        fixture.store.save_playlist_sync_state(&state).unwrap();
        fs::write(&fixture.mirror, edited).unwrap();
        fixture.restart();
        fixture.sync();
        assert_eq!(fixture.conflicts(), conflicts);
        assert_eq!(fixture.songs(&conflicts[0]), "AE");
    }

    #[test]
    fn mirror_addition_with_extinf_keeps_unregistered_streaming_entry() {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("Music");
        fs::create_dir_all(&music).unwrap();
        let audio = music.join("known.mp3");
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let mut known = save_local(&store, &audio, "known", "Known", "Track");
        known.duration_seconds = Some(200.0);
        known.rank = Some(7);
        known.provenance = serde_json::json!({"testMarker":"catalog-hydrated"});
        let known = store.save_track(&known).unwrap();
        let collection = store.create_collection("Personal set").unwrap();
        store
            .replace_playlist_entries(&collection.id, &[known.clone()])
            .unwrap();
        let settings = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            ..Settings::default()
        };
        sync_playlists(&store, &settings).unwrap();
        let mirror = music
            .join("Playlists/Local")
            .join(format!("{}.m3u8", collection.id));
        fs::write(&mirror, format!("#EXTM3U\n#PLAYLIST:Renamed in editor\n#EXTINF:200,Known - Track\n{}\n#EXTINF:200,Known - Track\n{}\n#EXTINF:190,New Artist - New Song (Club Mix)\nytdl://ytsearch1:New Artist New Song Club Mix mix\n#EXTINF:180,Stream Artist - Stream Song\nhttps://www.youtube.com/watch?v=ABCDEF12345\n", audio.display(), audio.display())).unwrap();
        sync_playlists(&store, &settings).unwrap();
        let tracks = store
            .list_tracks("collection", Some(&collection.id))
            .unwrap();
        assert_eq!(tracks.len(), 4);
        assert_eq!(
            tracks[0].id, tracks[1].id,
            "duplicate playlist entry must remain duplicated"
        );
        for known_occurrence in &tracks[..2] {
            assert_eq!(known_occurrence.duration_seconds, Some(200.0));
            assert_eq!(known_occurrence.rank, Some(7));
            assert_eq!(
                known_occurrence.provenance["testMarker"],
                "catalog-hydrated"
            );
        }
        assert_eq!(tracks[2].artist, "New Artist");
        assert_eq!(tracks[2].provider, "import", "track={:?}", tracks[2]);
        assert_eq!(
            tracks[3].source_url,
            "https://www.youtube.com/watch?v=ABCDEF12345"
        );
        assert_eq!(tracks[3].provenance["sourceKind"], "audioSearch");
        assert_eq!(
            tracks[3].provenance["audioCandidate"]["provider"],
            "youtube"
        );
        assert_eq!(
            tracks[3].provenance["candidateUrl"],
            "https://www.youtube.com/watch?v=ABCDEF12345"
        );
        assert_eq!(
            store
                .list_collections()
                .unwrap()
                .iter()
                .find(|c| c.id == collection.id)
                .unwrap()
                .name,
            "Renamed in editor"
        );
        let saved_mirror = music
            .join("Playlists/Personal")
            .join(format!("{}.m3u8", collection.id));
        assert!(
            saved_mirror.exists(),
            "expected mirror, found {:?}",
            fs::read_dir(music.join("Playlists"))
                .unwrap()
                .filter_map(|entry| entry.ok().map(|entry| entry.file_name()))
                .collect::<Vec<_>>()
        );
        let expected_body =
            render_named_m3u("Renamed in editor", &tracks, &settings.music_directory);
        assert_eq!(fs::read_to_string(&saved_mirror).unwrap(), expected_body);
        sync_playlists(&store, &settings).unwrap();
        let reloaded = store
            .list_tracks("collection", Some(&collection.id))
            .unwrap();
        assert_eq!(reloaded.len(), 4);
        assert_eq!(reloaded[0].id, reloaded[1].id);
        assert_eq!(
            fs::read_to_string(&saved_mirror).unwrap(),
            render_named_m3u("Renamed in editor", &reloaded, &settings.music_directory),
            "next sync must not revert the persisted mirror edit"
        );
        store
            .rename_collection(&collection.id, "Renamed in app")
            .unwrap();
        sync_playlists(&store, &settings).unwrap();
        let saved_mirror = music
            .join("Playlists/Personal")
            .join(format!("{}.m3u8", collection.id));
        assert!(fs::read_to_string(saved_mirror)
            .unwrap()
            .contains("#PLAYLIST:Renamed in app"));
    }

    fn malformed_portable_edit(path: &Path) -> Vec<u8> {
        let mut bytes = fs::read(path).unwrap();
        if !bytes.ends_with(b"\n") {
            bytes.push(b'\n');
        }
        bytes.extend_from_slice(
            b"#EXTINF:180,Unreviewed - Entry\nburrata://track/unreviewed-entry\n",
        );
        fs::write(path, &bytes).unwrap();
        bytes
    }

    #[test]
    fn duplicate_portable_section_ids_are_rejected_before_conflict_copy_creation() {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("Music");
        fs::create_dir_all(&music).unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let first = save_local(
            &store,
            &music.join("first.mp3"),
            "duplicate-section-first",
            "First",
            "Song",
        );
        let second = save_local(
            &store,
            &music.join("second.mp3"),
            "duplicate-section-second",
            "Second",
            "Song",
        );
        let collection = store.create_collection("Duplicate section mirror").unwrap();
        store
            .replace_playlist_entries(&collection.id, &[first.clone()])
            .unwrap();
        let occurrences = store.list_playlist_occurrences(&collection.id).unwrap();
        let section_id = uuid::Uuid::new_v4().to_string();
        let hierarchy = crate::playlist_hierarchy::PlaylistHierarchy {
            schema_version: 1,
            playlists: vec![crate::playlist_hierarchy::PlaylistPlacement {
                collection_id: collection.id.clone(),
                sections: vec![crate::playlist_hierarchy::PlaylistSection {
                    id: section_id.clone(),
                    name: "Warm up".into(),
                    position: 0,
                }],
                occurrences: occurrences
                    .iter()
                    .map(|row| crate::playlist_hierarchy::OccurrenceMetadata {
                        id: row.occurrence_id.clone(),
                        section_id: Some(section_id.clone()),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            }],
            ..Default::default()
        };
        store
            .set_json_preference(
                "playlistHierarchy.v1",
                &serde_json::to_value(hierarchy).unwrap(),
            )
            .unwrap();
        let settings = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            ..Settings::default()
        };
        sync_playlists(&store, &settings).unwrap();
        let mirror = music
            .join("Playlists/Local")
            .join(format!("{}.m3u8", collection.id));
        let baseline = fs::read_to_string(&mirror).unwrap();
        let edited = baseline.replace(
            "\"sections\":[{\"id\":\"s1\",\"name\":\"Warm up\"}]",
            "\"sections\":[{\"id\":\"s1\",\"name\":\"Warm up\"},{\"id\":\"s1\",\"name\":\"Duplicate\"}]",
        );
        assert_ne!(
            edited, baseline,
            "fixture must add a duplicate canonical section token"
        );
        fs::write(&mirror, &edited).unwrap();
        store
            .append_playlist_entries(&collection.id, &[second])
            .unwrap();
        let collection_count = store.list_collections().unwrap().len();

        let status = sync_playlists(&store, &settings).unwrap();
        assert!(status.paused_mirrors.contains(&collection.id));
        assert!(status
            .warnings
            .iter()
            .any(|warning| warning.contains("duplicated or out of bounds")));
        assert_eq!(fs::read_to_string(&mirror).unwrap(), edited);
        assert_eq!(store.list_collections().unwrap().len(), collection_count);
        assert_eq!(
            store
                .list_tracks("collection", Some(&collection.id))
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn malformed_portable_collection_edit_is_paused_preserved_and_does_not_block_other_mirrors() {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("Music");
        fs::create_dir_all(&music).unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let first = save_local(
            &store,
            &music.join("first.mp3"),
            "malformed-first",
            "First",
            "Song",
        );
        let second = save_local(
            &store,
            &music.join("second.mp3"),
            "malformed-second",
            "Second",
            "Song",
        );
        let malformed = store.create_collection("Malformed mirror").unwrap();
        let unrelated = store.create_collection("Unrelated mirror").unwrap();
        store
            .replace_playlist_entries(&malformed.id, &[first.clone()])
            .unwrap();
        store
            .replace_playlist_entries(&unrelated.id, &[first.clone()])
            .unwrap();
        let settings = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            ..Settings::default()
        };
        sync_playlists_with_scan(&store, &settings, empty_scan()).unwrap();
        let mirror_dir = music.join("Playlists").join("Local");
        let malformed_path = mirror_dir.join(format!("{}.m3u8", malformed.id));
        let unrelated_path = mirror_dir.join(format!("{}.m3u8", unrelated.id));
        let malformed_bytes = malformed_portable_edit(&malformed_path);
        let baseline_hash = read_state(&store).unwrap().mirror_hashes[&malformed.id].clone();
        fs::write(
            &unrelated_path,
            format!(
                "#EXTM3U\n#PLAYLIST:Unrelated mirror\n#EXTINF:180,Second - Song\n{}\n",
                second.local_path.as_deref().unwrap()
            ),
        )
        .unwrap();

        let status = sync_playlists_with_scan(&store, &settings, empty_scan()).unwrap();
        assert!(status.paused_mirrors.contains(&malformed.id));
        assert!(status.warnings.iter().any(|warning| warning
            .contains(&malformed_path.to_string_lossy().to_string())
            && warning.contains("kept for review")));
        assert_eq!(fs::read(&malformed_path).unwrap(), malformed_bytes);
        assert_eq!(
            read_state(&store).unwrap().mirror_hashes[&malformed.id],
            baseline_hash
        );
        let malformed_tracks = store
            .list_tracks("collection", Some(&malformed.id))
            .unwrap();
        assert_eq!(malformed_tracks.len(), 1);
        assert_eq!(malformed_tracks[0].id, first.id);
        let unrelated_tracks = store
            .list_tracks("collection", Some(&unrelated.id))
            .unwrap();
        assert_eq!(unrelated_tracks.len(), 1);
        assert_eq!(unrelated_tracks[0].id, second.id);

        let repeat = sync_playlists_with_scan(&store, &settings, empty_scan()).unwrap();
        assert!(repeat.paused_mirrors.contains(&malformed.id));
        assert_eq!(fs::read(&malformed_path).unwrap(), malformed_bytes);
        assert_eq!(
            store
                .list_tracks("collection", Some(&malformed.id))
                .unwrap()[0]
                .id,
            first.id
        );
        assert_eq!(
            store
                .list_tracks("collection", Some(&unrelated.id))
                .unwrap()[0]
                .id,
            second.id
        );
        let resume_error = resume_playlist_mirror(&store, &settings, &malformed.id).unwrap_err();
        assert!(resume_error.contains("contains external edits"));
        assert_eq!(fs::read(&malformed_path).unwrap(), malformed_bytes);
        assert_eq!(
            read_state(&store).unwrap().mirror_hashes[&malformed.id],
            baseline_hash
        );
        assert_eq!(
            store
                .list_tracks("collection", Some(&malformed.id))
                .unwrap()[0]
                .id,
            first.id
        );
    }

    #[test]
    fn sectioned_favorites_mirror_is_preserved_before_favorites_change() {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("Music");
        fs::create_dir_all(&music).unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let first = save_local(
            &store,
            &music.join("favorite.mp3"),
            "sectioned-favorite",
            "Favorite",
            "Song",
        );
        let second = save_local(
            &store,
            &music.join("other.mp3"),
            "sectioned-other",
            "Other",
            "Song",
        );
        store.set_favorite(&first, true).unwrap();
        let settings = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            ..Settings::default()
        };
        sync_playlists(&store, &settings).unwrap();
        let favorites_path = music.join("Playlists/Liked Songs.m3u8");
        let baseline_hash = read_state(&store).unwrap().mirror_hashes["favorites"].clone();
        let mut edited =
            crate::portable_playlist::parse(&fs::read_to_string(&favorites_path).unwrap()).unwrap();
        edited.sections.push(crate::portable_playlist::NamedItem {
            id: "s1".into(),
            name: "Verse".into(),
            ..Default::default()
        });
        edited.entries[0].section_id = Some("s1".into());
        let sectioned = crate::portable_playlist::serialize(
            &edited,
            &crate::portable_playlist::PlaylistExportOptions {
                purpose: crate::portable_playlist::PlaylistPurpose::LocalMirror,
                ..Default::default()
            },
        )
        .unwrap();
        fs::write(&favorites_path, &sectioned).unwrap();

        let status = sync_playlists(&store, &settings).unwrap();
        assert!(status.paused_mirrors.iter().any(|id| id == "favorites"));
        assert!(status
            .warnings
            .iter()
            .any(|warning| warning.contains("import it as a playlist")
                && warning.contains("Liked Songs were kept")));
        assert_eq!(fs::read_to_string(&favorites_path).unwrap(), sectioned);
        assert_eq!(
            read_state(&store).unwrap().mirror_hashes["favorites"],
            baseline_hash
        );
        assert!(store.get_track(&first.id).unwrap().unwrap().favorite);
        assert!(!store.get_track(&second.id).unwrap().unwrap().favorite);
    }

    #[test]
    fn malformed_portable_favorites_edit_is_paused_preserved_and_does_not_block_other_mirrors() {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("Music");
        fs::create_dir_all(&music).unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let first = save_local(
            &store,
            &music.join("favorite.mp3"),
            "malformed-favorite",
            "Favorite",
            "Song",
        );
        let second = save_local(
            &store,
            &music.join("other.mp3"),
            "malformed-other",
            "Other",
            "Song",
        );
        store.set_favorite(&first, true).unwrap();
        let unrelated = store.create_collection("Unrelated mirror").unwrap();
        store
            .replace_playlist_entries(&unrelated.id, &[first.clone()])
            .unwrap();
        let settings = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            ..Settings::default()
        };
        sync_playlists_with_scan(&store, &settings, empty_scan()).unwrap();
        let favorites_path = music.join("Playlists/Liked Songs.m3u8");
        let unrelated_path = music
            .join("Playlists/Local")
            .join(format!("{}.m3u8", unrelated.id));
        let favorites_bytes = malformed_portable_edit(&favorites_path);
        let baseline_hash = read_state(&store).unwrap().mirror_hashes["favorites"].clone();
        fs::write(
            &unrelated_path,
            format!(
                "#EXTM3U\n#PLAYLIST:Unrelated mirror\n#EXTINF:180,Other - Song\n{}\n",
                second.local_path.as_deref().unwrap()
            ),
        )
        .unwrap();

        let status = sync_playlists_with_scan(&store, &settings, empty_scan()).unwrap();
        assert!(status.paused_mirrors.iter().any(|id| id == "favorites"));
        assert!(status.warnings.iter().any(|warning| warning
            .contains("Liked Songs edit could not be applied")
            && warning.contains("kept for review")));
        assert_eq!(fs::read(&favorites_path).unwrap(), favorites_bytes);
        assert_eq!(
            read_state(&store).unwrap().mirror_hashes["favorites"],
            baseline_hash
        );
        assert!(store.get_track(&first.id).unwrap().unwrap().favorite);
        assert!(!store.get_track(&second.id).unwrap().unwrap().favorite);
        assert_eq!(
            store
                .list_tracks("collection", Some(&unrelated.id))
                .unwrap()[0]
                .id,
            second.id
        );
        let resume_error = resume_playlist_mirror(&store, &settings, "favorites").unwrap_err();
        assert!(resume_error.contains("contains external edits"));
        assert_eq!(fs::read(&favorites_path).unwrap(), favorites_bytes);
        assert_eq!(
            read_state(&store).unwrap().mirror_hashes["favorites"],
            baseline_hash
        );
        assert!(store.get_track(&first.id).unwrap().unwrap().favorite);
        assert!(!store.get_track(&second.id).unwrap().unwrap().favorite);

        let repeat = sync_playlists_with_scan(&store, &settings, empty_scan()).unwrap();
        assert!(repeat.paused_mirrors.iter().any(|id| id == "favorites"));
        assert_eq!(fs::read(&favorites_path).unwrap(), favorites_bytes);
        assert!(store.get_track(&first.id).unwrap().unwrap().favorite);
        assert!(!store.get_track(&second.id).unwrap().unwrap().favorite);
        assert_eq!(
            store
                .list_tracks("collection", Some(&unrelated.id))
                .unwrap()[0]
                .id,
            second.id
        );
    }

    #[test]
    fn simultaneous_app_and_mirror_edits_fork_conflict_and_keep_app_membership() {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("Music");
        fs::create_dir_all(&music).unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let app_track = save_local(&store, &music.join("app.mp3"), "app", "App", "Track");
        let mirror_track = save_local(
            &store,
            &music.join("mirror.mp3"),
            "mirror",
            "Mirror",
            "Track",
        );
        let collection = store.create_collection("Personal set").unwrap();
        store
            .replace_playlist_entries(&collection.id, &[app_track.clone()])
            .unwrap();
        let settings = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            ..Settings::default()
        };
        sync_playlists(&store, &settings).unwrap();
        // App changes after the baseline, then the mirror independently changes from that baseline.
        store
            .replace_playlist_entries(&collection.id, &[app_track.clone(), app_track.clone()])
            .unwrap();
        let mirror = music
            .join("Playlists/Local")
            .join(format!("{}.m3u8", collection.id));
        fs::write(
            &mirror,
            format!(
                "#EXTM3U\n#EXTINF:180,Mirror - Track\n{}\n",
                mirror_track.local_path.as_deref().unwrap()
            ),
        )
        .unwrap();
        sync_playlists(&store, &settings).unwrap();
        let original = store
            .list_tracks("collection", Some(&collection.id))
            .unwrap();
        assert_eq!(original.len(), 2);
        assert!(original.iter().all(|track| track.id == app_track.id));
        let conflict = store
            .list_collections()
            .unwrap()
            .into_iter()
            .find(|c| c.name.contains("(conflict "))
            .expect("conflict copy");
        let conflict_tracks = store.list_tracks("collection", Some(&conflict.id)).unwrap();
        assert_eq!(conflict_tracks.len(), 1);
        assert_eq!(conflict_tracks[0].id, mirror_track.id);
    }

    #[test]
    fn deleted_mirror_pauses_until_explicit_resume() {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("Music");
        fs::create_dir_all(&music).unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let track = save_local(&store, &music.join("track.mp3"), "track", "Artist", "Track");
        let collection = store.create_collection("Personal set").unwrap();
        store
            .replace_playlist_entries(&collection.id, &[track])
            .unwrap();
        let settings = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            ..Settings::default()
        };
        sync_playlists(&store, &settings).unwrap();
        let mirror = music
            .join("Playlists/Local")
            .join(format!("{}.m3u8", collection.id));
        fs::remove_file(&mirror).unwrap();
        let status = sync_playlists(&store, &settings).unwrap();
        assert!(status.paused_mirrors.contains(&collection.id));
        assert!(
            !mirror.exists(),
            "routine sync must not recreate a deleted mirror"
        );
        resume_playlist_mirror(&store, &settings, &collection.id).unwrap();
        assert!(mirror.exists());
        assert!(!sync_playlists(&store, &settings)
            .unwrap()
            .paused_mirrors
            .contains(&collection.id));
    }

    #[test]
    fn mirror_uses_remembered_audio_candidate_url_without_changing_track_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("Music");
        fs::create_dir_all(&music).unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let track = Track {
            id: "spotify:catalog-id".into(),
            provider: "spotify".into(),
            provider_id: "catalog-id".into(),
            source_url: "https://open.spotify.com/track/catalog-id".into(),
            artist: "Catalog Artist".into(),
            title: "Catalog Title".into(),
            isrc: Some("CATALOG12345".into()),
            ..Track::default()
        };
        store.save_track(&track).unwrap();
        let candidate = Candidate {
            id: "youtube:Known12345".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=Known12345".into(),
            title: "Unverified source title".into(),
            permission: "unknown".into(),
            confidence: "low".into(),
            ..Candidate::default()
        };
        let saved = store.save_audio_match(&track, &candidate).unwrap();
        assert_eq!(saved.artist, "Catalog Artist");
        assert_eq!(saved.title, "Catalog Title");
        assert_eq!(saved.isrc.as_deref(), Some("CATALOG12345"));
        let collection = store.create_collection("Candidate URL").unwrap();
        store
            .replace_playlist_entries(&collection.id, &[saved])
            .unwrap();
        let settings = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            ..Settings::default()
        };
        sync_playlists(&store, &settings).unwrap();
        let mirror = music
            .join("Playlists/Spotify")
            .join(format!("{}.m3u8", collection.id));
        let contents = fs::read_to_string(mirror).unwrap();
        assert!(contents.contains("https://www.youtube.com/watch?v=Known12345"));
        assert!(contents.contains("#EXTINF:-1,Catalog Artist - Catalog Title"));
    }

    #[test]
    fn startup_sync_imports_discovered_playlist_once_with_order_and_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("Music");
        let sources = dir.path().join("source-playlists");
        fs::create_dir_all(&music).unwrap();
        fs::create_dir_all(&sources).unwrap();
        let source = sources.join("favorites.m3u");
        let repeated = "https://www.youtube.com/watch?v=Repeat123";
        fs::write(
            &source,
            format!("#EXTM3U\n#EXTINF:180,Artist - Song\n{repeated}\n#EXTINF:180,Artist - Song\n{repeated}\n"),
        )
        .unwrap();
        let settings = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            playlist_directories: vec![sources.to_string_lossy().into_owned()],
            ..Settings::default()
        };
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let source_path = source.to_string_lossy().into_owned();
        let source_root = sources.to_string_lossy().into_owned();
        let scan = || playlist_files::LocalPlaylistScan {
            files: vec![playlist_files::LocalPlaylistFile {
                path: source_path.clone(),
                name: "favorites".into(),
                modified: None,
                track_count: 2,
                warning: None,
            }],
            roots: vec![playlist_files::PlaylistRootStatus {
                path: source_root.clone(),
                available: true,
                readable: true,
            }],
            warnings: Vec::new(),
        };

        let first = sync_playlists_with_scan(&store, &settings, scan()).unwrap();
        assert_eq!(first.scanned, 1);
        assert!(!first
            .warnings
            .iter()
            .any(|warning| warning.contains("has not been imported")));
        let collection_id = first.sources[0]
            .collection_id
            .clone()
            .expect("auto-imported collection");
        let entries = store
            .list_tracks("collection", Some(&collection_id))
            .unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].id, entries[1].id);
        assert_eq!(
            entries
                .iter()
                .map(|track| track.provenance["playlistPosition"].as_u64().unwrap())
                .collect::<Vec<_>>(),
            vec![1, 2]
        );

        let second = sync_playlists_with_scan(&store, &settings, scan()).unwrap();
        assert_eq!(
            second.sources[0].collection_id.as_deref(),
            Some(collection_id.as_str())
        );
        assert!(!second
            .warnings
            .iter()
            .any(|warning| warning.contains("has not been imported")));
        assert_eq!(
            store.list_collections().unwrap().len(),
            1,
            "repeated startup scans must not make a second collection"
        );
        assert_eq!(
            store
                .list_tracks("collection", Some(&collection_id))
                .unwrap()
                .len(),
            2
        );
        let original_contents = fs::read_to_string(&source).unwrap();
        store.delete_collection(&collection_id).unwrap();
        let deleted_status = sync_playlists_with_scan(&store, &settings, scan()).unwrap();
        assert_eq!(deleted_status.sources[0].state, "deleted");
        assert_eq!(
            deleted_status.sources[0].collection_id.as_deref(),
            Some(collection_id.as_str())
        );
        assert!(store.list_collections().unwrap().is_empty());
        assert!(store
            .list_tracks("collection", Some(&collection_id))
            .is_err());
        assert_eq!(
            fs::read_to_string(&source).unwrap(),
            original_contents,
            "deleting a collection must not alter its external source playlist"
        );

        let restored = store.restore_collection(&collection_id).unwrap();
        assert_eq!(restored.id, collection_id);
        let restored_status = sync_playlists_with_scan(&store, &settings, scan()).unwrap();
        assert_eq!(
            restored_status.sources[0].collection_id.as_deref(),
            Some(collection_id.as_str())
        );
        assert_eq!(store.list_collections().unwrap().len(), 1);
        assert_eq!(
            store
                .list_tracks("collection", Some(&collection_id))
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn same_revision_sync_repairs_legacy_url_placeholder_from_source_comment() {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("Music");
        let sources = dir.path().join("source-playlists");
        fs::create_dir_all(&music).unwrap();
        fs::create_dir_all(&sources).unwrap();
        let source = sources.join("Omará.m3u");
        let url = "https://www.youtube.com/watch?v=ABCDEF12345";
        let contents = format!("#EXTM3U\n# Bebo Valdés - Lágrimas Negras\n{url}\n");
        fs::write(&source, &contents).unwrap();
        let canonical = fs::canonicalize(&source).unwrap();
        let key = canonical.to_string_lossy().into_owned();
        let settings = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            playlist_directories: vec![sources.to_string_lossy().into_owned()],
            ..Settings::default()
        };
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let hash = format!("{:x}", Sha256::digest(contents.as_bytes()));
        let placeholder = playlist_files::unverified_url_track(url).unwrap();
        store.save_track(&placeholder).unwrap();
        let collection = store.create_collection("Omará").unwrap();
        store
            .replace_playlist_entries(&collection.id, &[placeholder.clone()])
            .unwrap();
        let mut state = SyncState::default();
        state.sources.insert(
            key.clone(),
            SourceState {
                collection_id: Some(collection.id.clone()),
                original_name: Some("Omará".into()),
                last_source_hash: Some(hash.clone()),
                snapshots: vec![SourceSnapshot {
                    revision: hash,
                    captured_at: "2026-10-14T00:00:00Z".into(),
                    contents: contents.clone(),
                }],
                ..SourceState::default()
            },
        );
        persist_state(&store, &state).unwrap();
        let scan = playlist_files::LocalPlaylistScan {
            files: vec![playlist_files::LocalPlaylistFile {
                path: key.clone(),
                name: "Omará".into(),
                modified: None,
                track_count: 1,
                warning: None,
            }],
            roots: Vec::new(),
            warnings: Vec::new(),
        };

        let status = sync_playlists_with_scan(&store, &settings, scan).unwrap();
        let entries = store
            .list_tracks("collection", Some(&collection.id))
            .unwrap();

        assert_eq!(status.sources[0].state, "bound");
        assert_eq!(status.repaired_track_metadata, 1);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, placeholder.id);
        assert_eq!(entries[0].source_url, url);
        assert_eq!(entries[0].artist, "Bebo Valdés");
        assert_eq!(entries[0].title, "Lágrimas Negras");
        assert_eq!(
            entries[0].provenance["playlistComment"]["catalogVerified"],
            false
        );
    }

    #[test]
    fn excluded_source_bound_collection_skips_automatic_placeholder_repair() {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("Music");
        let sources = dir.path().join("source-playlists");
        fs::create_dir_all(&music).unwrap();
        fs::create_dir_all(&sources).unwrap();
        let source = sources.join("Excluded source.m3u");
        let url = "https://www.youtube.com/watch?v=EXCLUDED12345";
        let contents = format!("#EXTM3U\n# Artist - Track\n{url}\n");
        fs::write(&source, &contents).unwrap();
        let canonical = fs::canonicalize(&source).unwrap();
        let key = canonical.to_string_lossy().into_owned();
        let settings = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            playlist_directories: vec![sources.to_string_lossy().into_owned()],
            ..Settings::default()
        };
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let placeholder = playlist_files::unverified_url_track(url).unwrap();
        store.save_track(&placeholder).unwrap();
        let collection = store.create_collection("Excluded source").unwrap();
        store
            .replace_playlist_entries(&collection.id, &[placeholder.clone()])
            .unwrap();
        let hash = digest(contents.as_bytes());
        let mut state = SyncState::default();
        state.sources.insert(
            key.clone(),
            SourceState {
                collection_id: Some(collection.id.clone()),
                original_name: Some("Excluded source".into()),
                last_source_hash: Some(hash.clone()),
                snapshots: vec![SourceSnapshot {
                    revision: hash,
                    captured_at: "2026-10-27T00:00:00Z".into(),
                    contents: contents.clone(),
                }],
                ..SourceState::default()
            },
        );
        persist_state(&store, &state).unwrap();
        crate::playlist_mirror_options::set_playlist_mirror_options(
            &store,
            &collection.id,
            crate::playlist_mirror_options::PlaylistMirrorOptions {
                included: false,
                ..Default::default()
            },
        )
        .unwrap();
        let scan = || playlist_files::LocalPlaylistScan {
            files: vec![playlist_files::LocalPlaylistFile {
                path: key.clone(),
                name: "Excluded source".into(),
                modified: None,
                track_count: 1,
                warning: None,
            }],
            roots: Vec::new(),
            warnings: Vec::new(),
        };

        let status = sync_playlists_with_scan(&store, &settings, scan()).unwrap();
        let entries = store
            .list_tracks("collection", Some(&collection.id))
            .unwrap();
        assert_eq!(status.sources[0].state, "bound");
        assert_eq!(status.repaired_track_metadata, 0);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, placeholder.id);
        assert_eq!(entries[0].artist, "Unknown artist");
        assert_eq!(entries[0].title, url);

        let changed_url = "https://www.youtube.com/watch?v=CHANGED12345";
        fs::write(
            &source,
            format!("#EXTM3U\n# New artist - New track\n{changed_url}\n"),
        )
        .unwrap();
        let changed_status = sync_playlists_with_scan(&store, &settings, scan()).unwrap();
        let entries = store
            .list_tracks("collection", Some(&collection.id))
            .unwrap();
        assert_eq!(changed_status.sources[0].state, "needsReview");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, placeholder.id);
        assert_eq!(entries[0].source_url, url);
    }

    #[test]
    fn startup_sync_ignores_legacy_unmarked_persisted_mirror() {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("Music");
        let mirror_dir = music.join("Playlists/Personal");
        fs::create_dir_all(&mirror_dir).unwrap();
        let mirror = mirror_dir.join("legacy-collection.m3u8");
        fs::write(
            &mirror,
            "#EXTM3U\n#PLAYLIST:Old generated mirror\nhttps://example.com/track\n",
        )
        .unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        store
            .save_playlist_sync_state(&serde_json::json!({
                "sources": {},
                "mirrorPaths": {"legacy-collection": mirror.to_string_lossy()},
                "mirrorHashes": {"legacy-collection": "previous-hash"}
            }))
            .unwrap();
        let settings = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            playlist_directories: vec![music.join("Playlists").to_string_lossy().into_owned()],
            ..Settings::default()
        };
        let scan = playlist_files::LocalPlaylistScan {
            files: vec![playlist_files::LocalPlaylistFile {
                path: mirror.to_string_lossy().into_owned(),
                name: "legacy-collection".into(),
                modified: None,
                track_count: 1,
                warning: None,
            }],
            roots: Vec::new(),
            warnings: Vec::new(),
        };

        let status = sync_playlists_with_scan(&store, &settings, scan).unwrap();

        assert_eq!(status.scanned, 0);
        assert!(status.sources.is_empty());
        assert!(store.list_collections().unwrap().is_empty());
    }

    #[test]
    fn empty_user_playlist_does_not_create_sync_warning() {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("Music");
        let playlist = dir.path().join("Empty.m3u");
        fs::create_dir_all(&music).unwrap();
        fs::write(&playlist, "#EXTM3U\n").unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let settings = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            ..Settings::default()
        };
        let scan = playlist_files::LocalPlaylistScan {
            files: vec![playlist_files::LocalPlaylistFile {
                path: playlist.to_string_lossy().into_owned(),
                name: "Empty".into(),
                modified: None,
                track_count: 0,
                warning: None,
            }],
            roots: Vec::new(),
            warnings: Vec::new(),
        };

        let status = sync_playlists_with_scan(&store, &settings, scan).unwrap();

        assert!(status.warnings.is_empty());
        assert_eq!(status.sources.len(), 1);
        assert_eq!(status.sources[0].state, "empty");
        assert!(status.sources[0].warning.is_none());
        assert!(store.list_collections().unwrap().is_empty());
    }

    fn generated_archive_fixture(
        dir: &Path,
    ) -> (
        Store,
        Settings,
        PathBuf,
        PathBuf,
        playlist_files::LocalPlaylistScan,
    ) {
        let music = dir.join("Music");
        fs::create_dir_all(&music).unwrap();
        let audio = music.join("song.mp3");
        fs::write(&audio, b"audio fixture").unwrap();
        let collection_dir = music
            .join("Playlists/Archives/Personal")
            .join(uuid::Uuid::new_v4().to_string());
        fs::create_dir_all(&collection_dir).unwrap();
        let path = collection_dir.join(format!("20261013010101-{}.m3u8", "b".repeat(64)));
        fs::write(
            &path,
            format!("#EXTM3U\n#EXTINF:180,Artist - Song\n{}\n", audio.display()),
        )
        .unwrap();
        let store = crate::storage_open::open_store(&dir.join("db.sqlite")).unwrap();
        let track = Track {
            id: "local:generated-archive-audio".into(),
            provider: "local".into(),
            provider_id: "generated-archive-audio".into(),
            artist: "Artist".into(),
            title: "Song".into(),
            source_url: "local:generated-archive-audio".into(),
            ..Track::default()
        };
        store.save_track(&track).unwrap();
        store
            .save_asset(&crate::models::LocalAsset {
                sample_rate: None,
                channels: None,
                bit_depth: None,
                duration_seconds: None,
                size_bytes: None,
                bitrate_origin: None,
                id: "asset-generated-archive-audio".into(),
                recording_id: track.id.clone(),
                path: audio.to_string_lossy().into_owned(),
                hash: "archive-audio-hash".into(),
                source_codec: "mp3".into(),
                final_codec: "mp3".into(),
                source_bitrate: None,
                final_bitrate: None,
                processing: "imported".into(),
                track,
            })
            .unwrap();
        let settings = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            playlist_directories: vec![music.join("Playlists").to_string_lossy().into_owned()],
            ..Settings::default()
        };
        let scan = playlist_files::LocalPlaylistScan {
            files: vec![playlist_files::LocalPlaylistFile {
                path: path.to_string_lossy().into_owned(),
                name: path.file_stem().unwrap().to_string_lossy().into_owned(),
                modified: None,
                track_count: 1,
                warning: None,
            }],
            roots: Vec::new(),
            warnings: Vec::new(),
        };
        (store, settings, path, audio, scan)
    }

    fn empty_scan() -> playlist_files::LocalPlaylistScan {
        playlist_files::LocalPlaylistScan {
            files: Vec::new(),
            roots: Vec::new(),
            warnings: Vec::new(),
        }
    }

    #[test]
    fn startup_migration_soft_deletes_unchanged_archive_self_import_and_preserves_membership() {
        let dir = tempfile::tempdir().unwrap();
        let (store, settings, archive, audio, scan) = generated_archive_fixture(dir.path());
        let imported = sync_playlists_with_scan(&store, &settings, scan).unwrap();
        let collection_id = imported.sources[0]
            .collection_id
            .clone()
            .expect("archive was imported before migration");
        assert_eq!(store.list_collections().unwrap().len(), 1);
        assert_eq!(
            store
                .list_tracks("collection", Some(&collection_id))
                .unwrap()
                .len(),
            1
        );
        let source_bytes = fs::read(&archive).unwrap();

        let migrated = sync_playlists_with_scan(&store, &settings, empty_scan()).unwrap();

        assert_eq!(migrated.migrated_generated_imports, 1);
        assert!(store.list_collections().unwrap().is_empty());
        let deleted = store.list_deleted_collections().unwrap();
        assert_eq!(deleted.len(), 1);
        assert_eq!(deleted[0].id, collection_id);
        assert_eq!(deleted[0].track_count, 1);
        assert_eq!(fs::read(&archive).unwrap(), source_bytes);
        assert!(audio.is_file());
        assert_eq!(store.list_assets().unwrap().len(), 1);
        let source_key = fs::canonicalize(archive)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(read_state(&store).unwrap().sources[&source_key]
            .collection_id
            .is_none());
    }

    #[test]
    fn startup_migration_keeps_user_edited_archive_collection() {
        let dir = tempfile::tempdir().unwrap();
        let (store, settings, _archive, _audio, scan) = generated_archive_fixture(dir.path());
        let imported = sync_playlists_with_scan(&store, &settings, scan).unwrap();
        let collection_id = imported.sources[0]
            .collection_id
            .clone()
            .expect("archive was imported before migration");
        let added_track = store
            .save_track(&Track {
                id: "fixture:user-added-track".into(),
                provider: "fixture".into(),
                provider_id: "user-added-track".into(),
                artist: "User".into(),
                title: "Added track".into(),
                ..Track::default()
            })
            .unwrap();
        store
            .replace_playlist_entries(&collection_id, &[added_track])
            .unwrap();

        let migrated = sync_playlists_with_scan(&store, &settings, empty_scan()).unwrap();

        assert_eq!(migrated.migrated_generated_imports, 1);
        let active = store.list_collections().unwrap();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].id, collection_id);
        assert_eq!(active[0].track_count, 1);
        assert!(store.list_deleted_collections().unwrap().is_empty());
        assert_eq!(
            store
                .list_tracks("collection", Some(&collection_id))
                .unwrap()[0]
                .id,
            "fixture:user-added-track"
        );
    }

    #[test]
    fn mixxx_export_keeps_local_duplicates_and_reports_skipped_remote_entries() {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("Music");
        fs::create_dir_all(&music).unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let local = save_local(&store, &music.join("known.mp3"), "known", "Known", "Track");
        let remote = Track {
            id: "spotify:remote-id".into(),
            provider: "spotify".into(),
            provider_id: "remote-id".into(),
            source_url: "https://open.spotify.com/track/remote-id".into(),
            artist: "Remote".into(),
            title: "Unavailable".into(),
            ..Track::default()
        };
        store.save_track(&remote).unwrap();
        let collection = store.create_collection("Mixxx set").unwrap();
        store
            .replace_playlist_entries(
                &collection.id,
                &[local.clone(), remote.clone(), local.clone()],
            )
            .unwrap();
        let settings = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            ..Settings::default()
        };
        let result = export_mixxx_playlist(&store, &settings, &collection.id).unwrap();
        assert_eq!(
            PathBuf::from(&result.path),
            music.join("Playlists").join("Mixxx").join("Mixxx set.m3u8")
        );
        assert_eq!((result.exported, result.total), (2, 3));
        assert_eq!(result.missing.len(), 1);
        assert_eq!(result.missing[0].id, remote.id);
        let contents = fs::read_to_string(&result.path).unwrap();
        assert!(contents.starts_with("#EXTM3U\n#BURRATA-MIRROR\n#PLAYLIST:Mixxx set\n"));
        assert!(!Path::new(&result.path)
            .to_string_lossy()
            .contains(&collection.id));
        assert_eq!(
            contents
                .matches(
                    &fs::canonicalize(local.local_path.as_deref().unwrap())
                        .unwrap()
                        .to_string_lossy()
                        .to_string()
                )
                .count(),
            2
        );
        assert!(!contents.contains("https://open.spotify.com/track/remote-id"));
        assert_eq!(
            contents
                .lines()
                .filter(|line| line.starts_with("#EXTINF:"))
                .count(),
            2
        );
    }

    #[test]
    fn named_exports_are_portable_readable_and_do_not_overwrite_case_collisions() {
        assert_eq!(safe_playlist_filename("  Café / CON.  "), "Café CON");
        assert_eq!(safe_playlist_filename("../NUL"), "_NUL");
        assert_eq!(safe_playlist_filename("..."), "Playlist");

        let dir = tempfile::tempdir().unwrap();
        let first = write_named_export(dir.path(), "one", "Summer / Set", b"first").unwrap();
        let second = write_named_export(dir.path(), "two", "summer : set", b"second").unwrap();
        assert_eq!(first.file_name().unwrap(), "Summer Set.m3u8");
        assert_eq!(second.file_name().unwrap(), "summer set (2).m3u8");
        assert_eq!(fs::read(&first).unwrap(), b"first");
        assert_eq!(fs::read(&second).unwrap(), b"second");
        write_named_export(dir.path(), "one", "Summer / Set", b"updated").unwrap();
        assert_eq!(fs::read(&first).unwrap(), b"updated");

        let same_title_one =
            write_named_export(dir.path(), "same-one", "Identical", b"same").unwrap();
        let same_title_two =
            write_named_export(dir.path(), "same-two", "Identical", b"same").unwrap();
        assert_ne!(same_title_one, same_title_two);

        fs::write(&first, b"edited outside Burrata").unwrap();
        let preserved_replacement =
            write_named_export(dir.path(), "one", "Summer / Set", b"new export").unwrap();
        assert_ne!(preserved_replacement, first);
        assert_eq!(fs::read(&first).unwrap(), b"edited outside Burrata");
    }

    #[test]
    fn named_export_index_rejects_paths_outside_export_directory() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("outside.m3u8"), b"must stay untouched").unwrap();
        fs::write(
            dir.path().join(".burrata-exports.json"),
            r#"{"owner":{"filename":"../outside.m3u8","sha256":"bad"}}"#,
        )
        .unwrap();
        let result = write_named_export(dir.path(), "owner", "Safe", b"export").unwrap();
        assert_eq!(result.file_name().unwrap(), "Safe.m3u8");
        assert_eq!(
            fs::read(dir.path().join("outside.m3u8")).unwrap(),
            b"must stay untouched"
        );
    }

    #[test]
    fn playlist_export_uses_title_in_a_separate_user_facing_file() {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("Music");
        fs::create_dir_all(&music).unwrap();
        let store = crate::storage_open::open_store(&dir.path().join("db.sqlite")).unwrap();
        let collection = store.create_collection("Crème / Brûlée").unwrap();
        let settings = Settings {
            music_directory: music.to_string_lossy().into_owned(),
            ..Settings::default()
        };

        let exported =
            PathBuf::from(export_playlist_path(&store, &settings, &collection.id).unwrap());

        assert_eq!(exported.file_name().unwrap(), "Crème Brûlée.m3u8");
        assert!(exported.starts_with(music.join("Playlists").join("Exports")));
        assert!(!exported.to_string_lossy().contains(&collection.id));
        assert!(fs::read_to_string(exported)
            .unwrap()
            .contains("#PLAYLIST:Crème / Brûlée"));
    }

    fn portable_review_text() -> String {
        let track = crate::portable_playlist::PortableTrack {
            title: "New Song".into(),
            artists: vec![crate::portable_playlist::ArtistCredit {
                name: "New Artist".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let input = crate::portable_playlist::PlaylistInput {
            name: "Imported Mix".into(),
            folder_ancestry: vec![crate::portable_playlist::NamedItem {
                id: "source-folder".into(),
                name: "Source Folder".into(),
                ..Default::default()
            }],
            sections: vec![crate::portable_playlist::NamedItem {
                id: "source-section".into(),
                name: "Imported Section".into(),
                ..Default::default()
            }],
            entries: (0..2)
                .map(|index| crate::portable_playlist::PortableEntry {
                    id: format!("e{index}"),
                    section_id: Some("source-section".into()),
                    note: Some(format!("incoming note {index}")),
                    track: track.clone(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        crate::portable_playlist::serialize(
            &input,
            &crate::portable_playlist::PlaylistExportOptions {
                purpose: crate::portable_playlist::PlaylistPurpose::Share,
                include_notes: true,
                ..Default::default()
            },
        )
        .unwrap()
    }

    #[test]
    fn share_preview_and_render_ignore_unavailable_local_mirror_roots() {
        for music_root_available in [true, false] {
            let directory = tempfile::tempdir().unwrap();
            let music_root = directory.path().join("Music");
            if music_root_available {
                fs::create_dir_all(&music_root).unwrap();
            }
            let audio_dir = directory.path().join("LibraryAudio");
            fs::create_dir_all(&audio_dir).unwrap();
            let audio_path = audio_dir.join("private-song.mp3");
            let store =
                crate::storage_open::open_store(&directory.path().join("source.sqlite")).unwrap();
            let mut track = save_local(&store, &audio_path, "share-local", "Artist", "Song");
            track.provenance =
                serde_json::json!({"candidateUrl":"https://private.example/audio?token=secret"});
            store.save_track(&track).unwrap();
            let collection = store.create_collection("Shared Local Mix").unwrap();
            store
                .replace_playlist_entries(&collection.id, &[track.clone()])
                .unwrap();
            store
                .save_settings(&Settings {
                    music_directory: music_root.to_string_lossy().into_owned(),
                    ..Settings::default()
                })
                .unwrap();

            let options = crate::portable_playlist::PlaylistExportOptions {
                purpose: crate::portable_playlist::PlaylistPurpose::Share,
                ..Default::default()
            };
            let preview =
                preview_portable_playlist_export(&store, &collection.id, &options).unwrap();
            let rendered =
                render_portable_playlist_export(&store, &collection.id, &options).unwrap();
            assert_eq!(preview.entry_count, 1);
            assert!(preview.identity_placeholders > 0);
            assert!(!rendered.contains(&audio_path.to_string_lossy().to_string()));
            assert!(!rendered.contains("private.example"));
            assert!(!rendered.contains("token=secret"));
            assert!(!music_root.join("Playlists").exists());
        }
    }

    #[test]
    fn share_export_uses_downloads_fallback_when_music_directory_is_empty() {
        let directory = tempfile::tempdir().unwrap();
        let downloads = directory.path().join("Downloads");
        fs::create_dir_all(&downloads).unwrap();
        let audio_path = directory.path().join("LibraryAudio/private-song.mp3");
        fs::create_dir_all(audio_path.parent().unwrap()).unwrap();
        let store =
            crate::storage_open::open_store(&directory.path().join("source.sqlite")).unwrap();
        let mut track = save_local(&store, &audio_path, "fallback-share", "Artist", "Song");
        track.provenance =
            serde_json::json!({"candidateUrl":"https://private.example/audio?token=secret"});
        store.save_track(&track).unwrap();
        let collection = store.create_collection("Shared Local Mix").unwrap();
        store
            .replace_playlist_entries(&collection.id, &[track])
            .unwrap();
        store
            .save_settings(&Settings {
                music_directory: String::new(),
                ..Settings::default()
            })
            .unwrap();

        let share_options = crate::portable_playlist::PlaylistExportOptions {
            purpose: crate::portable_playlist::PlaylistPurpose::Share,
            ..Default::default()
        };
        let exported = export_portable_playlist_path_with_fallback(
            &store,
            &collection.id,
            &share_options,
            Some(&downloads),
        )
        .unwrap();
        let output_path = PathBuf::from(exported);
        assert!(output_path.starts_with(&downloads));
        let body = fs::read_to_string(output_path).unwrap();
        assert!(!body.contains(&audio_path.to_string_lossy().to_string()));
        assert!(!body.contains("private.example"));
        assert!(!body.contains("token=secret"));
        assert!(!directory.path().join("Music").exists());

        let local_mirror_options = crate::portable_playlist::PlaylistExportOptions {
            purpose: crate::portable_playlist::PlaylistPurpose::LocalMirror,
            ..Default::default()
        };
        assert_eq!(
            export_portable_playlist_path_with_fallback(
                &store,
                &collection.id,
                &local_mirror_options,
                Some(&downloads),
            )
            .unwrap_err(),
            "Choose a music directory first"
        );
    }

    #[test]
    fn portable_share_file_and_copy_import_as_equivalent_private_playlists() {
        let directory = tempfile::tempdir().unwrap();
        let music = directory.path().join("Music");
        fs::create_dir_all(&music).unwrap();
        let source =
            crate::storage_open::open_store(&directory.path().join("source.sqlite")).unwrap();
        source
            .save_settings(&Settings {
                music_directory: music.to_string_lossy().into_owned(),
                ..Settings::default()
            })
            .unwrap();
        let collection = source.create_collection("Shared Mix").unwrap();
        let track = Track {
            id: "fixture:private-provider-id".into(),
            provider: "fixture".into(),
            provider_id: "private-provider-id".into(),
            source_url: "https://cdn.example/private.flac?signature=private-token".into(),
            artist: "Fixture Artist".into(),
            title: "Fixture Song".into(),
            local_path: Some("/private/library/fixture.flac".into()),
            provenance: serde_json::json!({"rating":5,"tags":["private-tag"]}),
            ..Default::default()
        };
        source.save_track(&track).unwrap();
        source
            .replace_playlist_entries(&collection.id, &[track.clone(), track])
            .unwrap();
        let occurrences = source.list_playlist_occurrences(&collection.id).unwrap();
        let hierarchy = crate::playlist_hierarchy::PlaylistHierarchy {
            schema_version: 1,
            playlists: vec![crate::playlist_hierarchy::PlaylistPlacement {
                collection_id: collection.id.clone(),
                sections: vec![crate::playlist_hierarchy::PlaylistSection {
                    id: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".into(),
                    name: "First set".into(),
                    position: 0,
                }],
                occurrences: occurrences
                    .iter()
                    .map(|occurrence| crate::playlist_hierarchy::OccurrenceMetadata {
                        id: occurrence.occurrence_id.clone(),
                        section_id: Some("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".into()),
                        note: Some("private note".into()),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::playlist_hierarchy::save(&source, &hierarchy).unwrap();

        let options = crate::portable_playlist::PlaylistExportOptions {
            purpose: crate::portable_playlist::PlaylistPurpose::Share,
            ..Default::default()
        };
        let copied_text =
            render_portable_playlist_export(&source, &collection.id, &options).unwrap();
        let exported_path =
            export_portable_playlist_path(&source, &collection.id, &options).unwrap();
        let file_text = fs::read_to_string(exported_path).unwrap();
        let normalized_file_text = file_text.replacen("#EXTM3U\n#BURRATA-EXPORT\n", "#EXTM3U\n", 1);
        assert_eq!(normalized_file_text, copied_text);
        for private_value in [
            "/private/library",
            "private-provider-id",
            "signature=private-token",
            "private note",
            "private-tag",
            "\"rating\":5",
        ] {
            assert!(
                !copied_text.contains(private_value),
                "share output leaked {private_value}"
            );
        }

        let mut imported = Vec::new();
        for (payload, matching_level) in [
            crate::recording_match::MatchLevel::Exact,
            crate::recording_match::MatchLevel::Balanced,
            crate::recording_match::MatchLevel::Flexible,
        ]
        .into_iter()
        .flat_map(|level| [(&copied_text, level), (&file_text, level)])
        {
            let recipient = crate::storage_open::open_store(
                &directory
                    .path()
                    .join(format!("recipient-{}.sqlite", imported.len())),
            )
            .unwrap();
            let import_options = PortablePlaylistImportOptions {
                matching_level,
                ..PortablePlaylistImportOptions::default()
            };
            let preview_id = install_portable_review(&recipient, payload, &import_options);
            let result = apply_portable_playlist_import(
                &recipient,
                payload,
                &preview_id,
                &digest(payload.as_bytes()),
                None,
                None,
            )
            .unwrap();
            let tracks = recipient
                .list_tracks("collection", Some(&result.collection.id))
                .unwrap();
            assert!(tracks.iter().all(|track| track.provider == "import"));
            let hierarchy = crate::playlist_hierarchy::load(&recipient).unwrap();
            let placement = hierarchy
                .playlists
                .iter()
                .find(|placement| placement.collection_id == result.collection.id)
                .unwrap();
            imported.push((
                result.collection.name,
                tracks
                    .iter()
                    .map(|track| track.title.clone())
                    .collect::<Vec<_>>(),
                placement
                    .sections
                    .iter()
                    .map(|section| section.name.clone())
                    .collect::<Vec<_>>(),
                placement
                    .occurrences
                    .iter()
                    .map(|occurrence| {
                        occurrence.section_id.as_deref().and_then(|id| {
                            placement
                                .sections
                                .iter()
                                .find(|section| section.id == id)
                                .map(|section| section.name.clone())
                        })
                    })
                    .collect::<Vec<_>>(),
            ));
        }
        assert!(imported.iter().all(|result| result == &imported[0]));
        assert_eq!(imported[0].0, "Shared Mix");
        assert_eq!(imported[0].1, ["Fixture Song", "Fixture Song"]);
        assert_eq!(imported[0].2, ["First set"]);
        assert_eq!(
            imported[0].3,
            [Some("First set".into()), Some("First set".into())]
        );
    }

    fn install_portable_review(
        store: &Store,
        text: &str,
        options: &PortablePlaylistImportOptions,
    ) -> String {
        let target = portable_import_target(store, options).unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        store
            .set_provider_cache(
                "portable-playlist-import-preview.v1",
                &id,
                &serde_json::json!({
                    "sourceHash":digest(text.as_bytes()),
                    "matchingLevel":options.matching_level,
                    "mode":options.mode,
                    "targetCollectionId":target.as_ref().map(|target| &target.0.id),
                    "targetFingerprint":target.as_ref().map(|target| &target.2),
                    "duplicatePolicy":options.duplicate_policy,
                    "destinationName":options.destination_name,
                    "destinationFolderPath":options.destination_folder_path,
                }),
                1800,
            )
            .unwrap();
        id
    }

    #[test]
    fn portable_import_persists_only_reviewed_bindings_for_create_update_and_merge() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::storage_open::open_store(&directory.path().join("db.sqlite")).unwrap();
        let mut input = crate::portable_playlist::parse(&portable_review_text()).unwrap();
        input.entries.insert(
            1,
            crate::portable_playlist::PortableEntry {
                id: "middle".into(),
                track: crate::portable_playlist::PortableTrack {
                    title: "A Minor Song".into(),
                    artists: vec![crate::portable_playlist::ArtistCredit {
                        name: "A Minor Artist".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        let text = crate::portable_playlist::serialize(
            &input,
            &crate::portable_playlist::PlaylistExportOptions {
                purpose: crate::portable_playlist::PlaylistPurpose::Share,
                ..Default::default()
            },
        )
        .unwrap();
        let make_binding = |source_id: &str| {
            serde_json::json!({
                "provider":"youtube",
                "sourceId":source_id,
                "matchingLevel":crate::recording_match::MatchLevel::Balanced,
                "sourceHash":digest(text.as_bytes()),
            })
        };
        let mut selected = HashMap::new();
        selected.insert(0, make_binding("reviewed-c-major"));
        selected.insert(2, make_binding("reviewed-c-major"));
        let mut unresolved = input.entries[0].track.to_track();
        unresolved.provenance["userOwnedNote"] = serde_json::json!("preserve me");
        store.save_track(&unresolved).unwrap();

        let create_options = PortablePlaylistImportOptions::default();
        let preview_id = install_portable_review(&store, &text, &create_options);
        let created = apply_portable_playlist_import_core(
            &store,
            &text,
            &preview_id,
            &digest(text.as_bytes()),
            None,
            None,
            &selected,
        )
        .unwrap();
        let tracks = store
            .list_tracks("collection", Some(&created.collection.id))
            .unwrap();
        assert_eq!(tracks.len(), 3);
        assert_eq!(tracks[0].id, tracks[2].id);
        assert_eq!(
            tracks[0].provenance["portablePlaybackSource"]["sourceId"],
            "reviewed-c-major"
        );
        assert_eq!(
            tracks[2].provenance["portablePlaybackSource"]["sourceId"],
            "reviewed-c-major"
        );
        assert!(tracks[1].provenance.get("portablePlaybackSource").is_none());
        assert_eq!(tracks[0].provenance["userOwnedNote"], "preserve me");

        let mut invalid_selection = HashMap::new();
        invalid_selection.insert(99, make_binding("out-of-range"));
        let before_invalid = store
            .list_tracks("collection", Some(&created.collection.id))
            .unwrap();
        assert!(apply_portable_playlist_import_core(
            &store,
            &text,
            &preview_id,
            &digest(text.as_bytes()),
            None,
            None,
            &invalid_selection,
        )
        .is_err());
        assert_eq!(
            store
                .list_tracks("collection", Some(&created.collection.id))
                .unwrap(),
            before_invalid
        );

        let mut manual_edit = store.get_track(&tracks[0].id).unwrap().unwrap();
        manual_edit.title = "Manual title preserved".into();
        store.update_track(&manual_edit).unwrap();
        let alternate = make_binding("reviewed-alternate-c-major");
        selected.insert(0, alternate.clone());
        selected.insert(2, alternate);

        let update_options = PortablePlaylistImportOptions {
            mode: PortablePlaylistImportMode::Update,
            target_collection_id: Some(created.collection.id.clone()),
            ..Default::default()
        };
        let preview_id = install_portable_review(&store, &text, &update_options);
        apply_portable_playlist_import_core(
            &store,
            &text,
            &preview_id,
            &digest(text.as_bytes()),
            None,
            None,
            &selected,
        )
        .unwrap();
        let updated = store.get_track(&tracks[0].id).unwrap().unwrap();
        assert_eq!(updated.title, "Manual title preserved");
        assert_eq!(updated.provenance["userOwnedNote"], "preserve me");
        assert_eq!(
            updated.provenance["portablePlaybackSource"]["sourceId"],
            "reviewed-alternate-c-major"
        );
        assert!(store
            .get_track(&tracks[1].id)
            .unwrap()
            .unwrap()
            .provenance
            .get("portablePlaybackSource")
            .is_none());
        let repeated_preview = install_portable_review(&store, &text, &update_options);
        apply_portable_playlist_import_core(
            &store,
            &text,
            &repeated_preview,
            &digest(text.as_bytes()),
            None,
            None,
            &selected,
        )
        .unwrap();
        let repeated = store.get_track(&tracks[0].id).unwrap().unwrap();
        assert_eq!(repeated.provenance["userOwnedNote"], "preserve me");
        assert_eq!(
            repeated.provenance["portablePlaybackSource"]["sourceId"],
            "reviewed-alternate-c-major"
        );

        let skip_options = PortablePlaylistImportOptions {
            mode: PortablePlaylistImportMode::Merge,
            target_collection_id: Some(created.collection.id.clone()),
            duplicate_policy: PortablePlaylistDuplicatePolicy::Skip,
            destination_name: Some("Would have been renamed".into()),
            ..Default::default()
        };
        let skip_preview = install_portable_review(&store, &text, &skip_options);
        let before_skipped_review = store
            .list_tracks("collection", Some(&created.collection.id))
            .unwrap();
        assert!(apply_portable_playlist_import_core(
            &store,
            &text,
            &skip_preview,
            &digest(text.as_bytes()),
            skip_options.destination_name.as_deref(),
            None,
            &selected,
        )
        .unwrap_err()
        .contains("choose Append or Update"));
        assert_eq!(
            store
                .list_tracks("collection", Some(&created.collection.id))
                .unwrap(),
            before_skipped_review
        );
        assert_eq!(
            store
                .list_collections()
                .unwrap()
                .into_iter()
                .find(|item| item.id == created.collection.id)
                .unwrap()
                .name,
            "Imported Mix"
        );

        let merge_options = PortablePlaylistImportOptions {
            mode: PortablePlaylistImportMode::Merge,
            target_collection_id: Some(created.collection.id.clone()),
            duplicate_policy: PortablePlaylistDuplicatePolicy::Keep,
            ..Default::default()
        };
        let preview_id = install_portable_review(&store, &text, &merge_options);
        apply_portable_playlist_import_core(
            &store,
            &text,
            &preview_id,
            &digest(text.as_bytes()),
            None,
            None,
            &selected,
        )
        .unwrap();
        let merged = store
            .list_tracks("collection", Some(&created.collection.id))
            .unwrap();
        assert_eq!(merged.len(), 6);
        assert_eq!(
            merged[3].provenance["portablePlaybackSource"]["sourceId"],
            "reviewed-alternate-c-major"
        );
        assert_eq!(
            merged[5].provenance["portablePlaybackSource"]["sourceId"],
            "reviewed-alternate-c-major"
        );
        assert!(merged[4].provenance.get("portablePlaybackSource").is_none());
    }

    #[test]
    fn malformed_import_provenance_is_rejected_before_create_or_update_and_rolls_back_storage() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::storage_open::open_store(&directory.path().join("db.sqlite")).unwrap();
        let text = portable_review_text();
        let input = crate::portable_playlist::parse(&text).unwrap();
        let mut malformed = input.entries[0].track.to_track();
        malformed.provenance = serde_json::json!("opaque legacy value");
        store.save_track(&malformed).unwrap();
        let stored_metadata = || -> String {
            let conn = rusqlite::Connection::open(directory.path().join("db.sqlite")).unwrap();
            conn.query_row(
                "SELECT metadata FROM catalog_listings WHERE id=?1",
                [&malformed.id],
                |row| row.get(0),
            )
            .unwrap()
        };
        let original_metadata = stored_metadata();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&original_metadata).unwrap()["provenance"],
            serde_json::json!("opaque legacy value")
        );
        let binding = serde_json::json!({
            "provider":"youtube",
            "sourceId":"reviewed-source",
            "matchingLevel":crate::recording_match::MatchLevel::Balanced,
            "sourceHash":digest(text.as_bytes()),
        });
        let mut reviewed = HashMap::new();
        reviewed.insert(0, binding.clone());
        reviewed.insert(1, binding);

        let create_options = PortablePlaylistImportOptions::default();
        let preview_id = install_portable_review(&store, &text, &create_options);
        let before_create = store.list_collections().unwrap();
        assert!(apply_portable_playlist_import_core(
            &store,
            &text,
            &preview_id,
            &digest(text.as_bytes()),
            None,
            None,
            &reviewed,
        )
        .unwrap_err()
        .contains("malformed or non-import metadata"));
        assert_eq!(store.list_collections().unwrap().len(), before_create.len());
        assert_eq!(stored_metadata(), original_metadata);

        let collection = store.create_collection("Keep this name").unwrap();
        let old_track = Track {
            id: "fixture:keep-entry".into(),
            provider: "fixture".into(),
            provider_id: "keep-entry".into(),
            title: "Keep entry".into(),
            ..Default::default()
        };
        store.save_track(&old_track).unwrap();
        store
            .replace_playlist_entries(&collection.id, std::slice::from_ref(&old_track))
            .unwrap();
        let before_malformed = store.get_track(&malformed.id).unwrap().unwrap();
        let update_options = PortablePlaylistImportOptions {
            mode: PortablePlaylistImportMode::Update,
            target_collection_id: Some(collection.id.clone()),
            destination_name: Some("Must not rename".into()),
            ..Default::default()
        };
        let preview_id = install_portable_review(&store, &text, &update_options);
        let before_entries = store
            .list_tracks("collection", Some(&collection.id))
            .unwrap();
        assert!(apply_portable_playlist_import_core(
            &store,
            &text,
            &preview_id,
            &digest(text.as_bytes()),
            update_options.destination_name.as_deref(),
            None,
            &reviewed,
        )
        .unwrap_err()
        .contains("malformed or non-import metadata"));
        assert_eq!(
            store
                .list_collections()
                .unwrap()
                .into_iter()
                .find(|item| item.id == collection.id)
                .unwrap()
                .name,
            "Keep this name"
        );
        assert_eq!(
            store
                .list_tracks("collection", Some(&collection.id))
                .unwrap(),
            before_entries
        );

        let mut single_review = HashMap::new();
        single_review.insert(0, reviewed[&0].clone());
        assert!(store
            .replace_playlist_entries_with_portable_sources(
                &collection.id,
                &[malformed.clone()],
                &single_review,
            )
            .unwrap_err()
            .contains("valid import placeholder"));
        assert_eq!(
            store
                .list_tracks("collection", Some(&collection.id))
                .unwrap(),
            before_entries
        );
        assert_eq!(stored_metadata(), original_metadata);
        assert_eq!(
            store.get_track(&malformed.id).unwrap().unwrap(),
            before_malformed
        );
    }

    #[test]
    fn portable_import_update_and_merge_preserve_reviewed_order_hierarchy_and_duplicates() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::storage_open::open_store(&directory.path().join("db.sqlite")).unwrap();
        let existing = Track {
            id: "fixture:existing".into(),
            provider: "fixture".into(),
            provider_id: "existing".into(),
            artist: "Old Artist".into(),
            title: "Old Song".into(),
            ..Default::default()
        };
        store.save_track(&existing).unwrap();
        let collection = store.create_collection("Target Playlist").unwrap();
        store
            .replace_playlist_entries(&collection.id, std::slice::from_ref(&existing))
            .unwrap();
        crate::playlist_hierarchy::set_folder_ancestry(
            &store,
            &collection.id,
            &["Keep".into(), "Folder".into()],
        )
        .unwrap();
        crate::playlist_hierarchy::set_sections(
            &store,
            &collection.id,
            &[crate::portable_playlist::NamedItem {
                id: "old-section".into(),
                name: "Existing Section".into(),
                ..Default::default()
            }],
        )
        .unwrap();
        let mut hierarchy = crate::playlist_hierarchy::load(&store).unwrap();
        let placement = hierarchy
            .playlists
            .iter_mut()
            .find(|placement| placement.collection_id == collection.id)
            .unwrap();
        let old_occurrence = store.list_playlist_occurrences(&collection.id).unwrap()[0]
            .occurrence_id
            .clone();
        if let Some(occurrence) = placement
            .occurrences
            .iter_mut()
            .find(|occurrence| occurrence.id == old_occurrence)
        {
            occurrence.note = Some("keep this annotation".into());
        } else {
            placement
                .occurrences
                .push(crate::playlist_hierarchy::OccurrenceMetadata {
                    id: old_occurrence.clone(),
                    note: Some("keep this annotation".into()),
                    ..Default::default()
                });
        }
        crate::playlist_hierarchy::save(&store, &hierarchy).unwrap();

        let text = portable_review_text();
        let merge_options = PortablePlaylistImportOptions {
            mode: PortablePlaylistImportMode::Merge,
            target_collection_id: Some(collection.id.clone()),
            duplicate_policy: PortablePlaylistDuplicatePolicy::Skip,
            ..Default::default()
        };
        let preview_id = install_portable_review(&store, &text, &merge_options);
        let result = apply_portable_playlist_import(
            &store,
            &text,
            &preview_id,
            &digest(text.as_bytes()),
            None,
            None,
        )
        .unwrap();
        assert_eq!(result.collection.id, collection.id);
        assert_eq!(result.imported_count, 2); // Skip applies only to destination duplicates; source repeats remain occurrences.
        let merged = store
            .list_tracks("collection", Some(&collection.id))
            .unwrap();
        assert_eq!(merged.len(), 3);
        let after_merge = crate::playlist_hierarchy::load(&store).unwrap();
        let placement = after_merge
            .playlists
            .iter()
            .find(|placement| placement.collection_id == collection.id)
            .unwrap();
        let folder_names = after_merge
            .folders
            .iter()
            .filter(|folder| placement.folder_id.as_deref() == Some(folder.id.as_str()))
            .map(|folder| folder.name.as_str())
            .collect::<Vec<_>>();
        assert!(folder_names.contains(&"Folder"));
        assert!(placement
            .sections
            .iter()
            .any(|section| section.name == "Existing Section"));
        assert!(placement
            .sections
            .iter()
            .any(|section| section.name == "Imported Section"));
        assert!(placement
            .occurrences
            .iter()
            .any(|occurrence| occurrence.id == old_occurrence
                && occurrence.note.as_deref() == Some("keep this annotation")));
        assert!(placement
            .occurrences
            .iter()
            .any(|occurrence| occurrence.note.as_deref() == Some("incoming note 0")));
        assert!(placement
            .occurrences
            .iter()
            .any(|occurrence| occurrence.note.as_deref() == Some("incoming note 1")));

        let update_options = PortablePlaylistImportOptions {
            mode: PortablePlaylistImportMode::Update,
            target_collection_id: Some(collection.id.clone()),
            ..Default::default()
        };
        let preview_id = install_portable_review(&store, &text, &update_options);
        let updated = apply_portable_playlist_import(
            &store,
            &text,
            &preview_id,
            &digest(text.as_bytes()),
            None,
            None,
        )
        .unwrap();
        assert_eq!(updated.collection.name, "Target Playlist");
        let replaced = store
            .list_tracks("collection", Some(&collection.id))
            .unwrap();
        assert_eq!(replaced.len(), 2);
        assert_eq!(replaced[0].id, replaced[1].id); // Update retains source duplicate occurrences.
        let after_update = crate::playlist_hierarchy::load(&store).unwrap();
        let placement = after_update
            .playlists
            .iter()
            .find(|placement| placement.collection_id == collection.id)
            .unwrap();
        assert_eq!(placement.sections.len(), 1);
        assert_eq!(placement.sections[0].name, "Imported Section");
        assert!(after_update
            .folders
            .iter()
            .any(
                |folder| placement.folder_id.as_deref() == Some(folder.id.as_str())
                    && folder.name == "Folder"
            ));

        let repeat_merge = PortablePlaylistImportOptions {
            mode: PortablePlaylistImportMode::Merge,
            target_collection_id: Some(collection.id.clone()),
            duplicate_policy: PortablePlaylistDuplicatePolicy::Skip,
            ..Default::default()
        };
        let preview_id = install_portable_review(&store, &text, &repeat_merge);
        let skipped = apply_portable_playlist_import(
            &store,
            &text,
            &preview_id,
            &digest(text.as_bytes()),
            None,
            None,
        )
        .unwrap();
        assert_eq!(skipped.imported_count, 0);
        assert_eq!(
            store
                .list_tracks("collection", Some(&collection.id))
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn portable_import_review_rejects_stale_target_and_provider_policy_is_shared() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::storage_open::open_store(&directory.path().join("db.sqlite")).unwrap();
        let collection = store.create_collection("Target").unwrap();
        let text = portable_review_text();
        let options = PortablePlaylistImportOptions {
            mode: PortablePlaylistImportMode::Update,
            target_collection_id: Some(collection.id.clone()),
            matching_level: crate::recording_match::MatchLevel::Flexible,
            ..Default::default()
        };
        let preview_id = install_portable_review(&store, &text, &options);
        store
            .rename_collection(&collection.id, "Changed after review")
            .unwrap();
        assert!(apply_portable_playlist_import(
            &store,
            &text,
            &preview_id,
            &digest(text.as_bytes()),
            None,
            None,
        )
        .unwrap_err()
        .contains("changed after preview"));

        let requested = Track {
            id: "import:policy-fixture".into(),
            provider: "import".into(),
            provider_id: "policy-fixture".into(),
            artist: "Policy Artist".into(),
            title: "Policy Song".into(),
            duration_seconds: Some(180.0),
            ..Default::default()
        };
        let candidate = Candidate {
            id: "youtube:policy-video".into(),
            provider: "youtube".into(),
            title: "Policy Song".into(),
            uploader: Some("Policy Artist".into()),
            duration_seconds: Some(180.0),
            source_metadata: Some(
                serde_json::json!({"provider":"youtube","trackId":"policy-video","catalogArtist":"Policy Artist","catalogTitle":"Policy Song","duration":180.0,"sourceMetadataOrigin":"ytDlpCandidateMetadata"}),
            ),
            ..Default::default()
        };
        let balanced = assess_portable_provider_candidates(
            &store,
            &requested,
            vec![candidate.clone()],
            crate::recording_match::MatchLevel::Balanced,
        );
        let exact = assess_portable_provider_candidates(
            &store,
            &requested,
            vec![candidate],
            crate::recording_match::MatchLevel::Exact,
        );
        assert_eq!(
            balanced[0].1.action,
            crate::recording_match::MatchAction::Inspect
        );
        assert_ne!(
            exact[0].1.action,
            crate::recording_match::MatchAction::Accept
        );

        // A provider candidate with moderately different runtime can be shown
        // as a probable review suggestion under Flexible. Exact and Balanced
        // do not auto-accept it, and search-stage Flexible still requires review.
        let relaxed_request = Track {
            id: "import:relaxed-policy-fixture".into(),
            provider: "import".into(),
            provider_id: "relaxed-policy-fixture".into(),
            artist: "Main Artist".into(),
            title: "Song".into(),
            duration_seconds: Some(200.0),
            ..Default::default()
        };
        let relaxed_candidate = Candidate {
            id: "youtube:relaxed-policy-fixture".into(),
            provider: "youtube".into(),
            title: "Song".into(),
            duration_seconds: Some(220.0),
            source_metadata: Some(serde_json::json!({
                "catalogTitle":"Song",
                "artists":["Main Artist"],
                "artistCount":1,
                "duration":220.0,
                "isrc":null
            })),
            ..Default::default()
        };
        let balanced = assess_portable_provider_candidates(
            &store,
            &relaxed_request,
            vec![relaxed_candidate.clone()],
            crate::recording_match::MatchLevel::Balanced,
        );
        let exact = assess_portable_provider_candidates(
            &store,
            &relaxed_request,
            vec![relaxed_candidate.clone()],
            crate::recording_match::MatchLevel::Exact,
        );
        let flexible = assess_portable_provider_candidates(
            &store,
            &relaxed_request,
            vec![relaxed_candidate.clone()],
            crate::recording_match::MatchLevel::Flexible,
        );
        assert_ne!(
            balanced[0].1.action,
            crate::recording_match::MatchAction::Accept
        );
        assert_ne!(
            exact[0].1.action,
            crate::recording_match::MatchAction::Accept
        );
        assert_eq!(
            flexible[0].1.relationship,
            crate::recording_match::MatchRelationship::Probable
        );
        assert_eq!(
            flexible[0].1.action,
            crate::recording_match::MatchAction::Inspect
        );
        assert_eq!(
            portable_import_providers(&Settings {
                preferred_streaming_source: "soundcloud".into(),
                streaming_fallback_enabled: true,
                streaming_fallback_sources: vec![
                    "youtube".into(),
                    "soundcloud".into(),
                    "slskd".into()
                ],
                ..Settings::default()
            }),
            vec!["soundcloud", "youtube"]
        );
    }

    #[test]
    fn portable_provider_identity_is_opaque_and_rejects_url_material() {
        let candidate = Candidate {
            id: "youtube:abc_123".into(),
            provider: "youtube".into(),
            url: "https://cdn.example/video?signature=secret".into(),
            title: "A title".into(),
            ..Default::default()
        };
        let source_id = portable_provider_source_id(&candidate).unwrap();
        assert_eq!(source_id, "abc_123");
        assert_eq!(
            portable_provider_selection_id("youtube", &source_id).as_deref(),
            Some("youtube:abc_123")
        );
        assert!(portable_candidate_matches_selection(
            &candidate, "youtube", "abc_123"
        ));
        assert!(!portable_candidate_matches_selection(
            &candidate,
            "youtube",
            "abc_123?signature=secret"
        ));
        assert!(portable_provider_source_id(&Candidate {
            id: "youtube:https://example.invalid/video?id=secret".into(),
            ..candidate
        })
        .is_none());
    }
}

#[cfg(test)]
#[path = "playlist_cross_local_tests.rs"]
mod cross_local_tests;

#[cfg(test)]
#[path = "playlist_idle_cost_tests.rs"]
mod idle_cost_tests;
