use crate::models::{LocalAsset, Settings};
use crate::storage::Store;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

pub const ROOT_CHECK_SAMPLE_LIMIT: usize = 200;
pub const STAT_TIME_BUDGET: Duration = Duration::from_millis(500);
const GENERAL_ASSET_SCAN_LIMIT: usize = 2000;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryRootCheck {
    pub root: String,
    pub is_configured_root: bool,
    pub root_missing: bool,
    pub sampled_count: usize,
    pub missing_count: usize,
    pub missing_ratio: f64,
    pub triggered: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryFilesCheckReport {
    pub configured_music_root: Option<String>,
    pub configured_root_missing: bool,
    pub budget_exhausted: bool,
    pub roots: Vec<LibraryRootCheck>,
    pub flagged_root: Option<LibraryRootCheck>,
}

/// Inspect a bounded sample (up to `ROOT_CHECK_SAMPLE_LIMIT` per root) of
/// registered local asset paths using `stat` metadata only.
pub fn check_library_files_for_store(
    store: &Store,
    settings: &Settings,
) -> Result<LibraryFilesCheckReport, String> {
    let configured = Some(settings.music_directory.trim()).filter(|root| !root.is_empty());
    let paths = store.list_asset_paths_sample(
        configured,
        ROOT_CHECK_SAMPLE_LIMIT,
        GENERAL_ASSET_SCAN_LIMIT,
    )?;
    let home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let report = check_library_files_in_paths(configured, &paths, home.as_deref());
    record_self_check_diagnostics(&report);
    Ok(report)
}

fn record_self_check_diagnostics(report: &LibraryFilesCheckReport) {
    if !crate::playback_diagnostics::is_enabled() {
        return;
    }
    let sampled_count: usize = report.roots.iter().map(|root| root.sampled_count).sum();
    let missing_count: usize = report.roots.iter().map(|root| root.missing_count).sum();
    let flagged_roots = report.roots.iter().filter(|root| root.triggered).count();
    crate::playback_diagnostics::record_safe_event(serde_json::json!({
        "phase": "library_root_self_check",
        "details": {
            "rootsChecked": report.roots.len(),
            "flaggedRoots": flagged_roots,
            "sampledCount": sampled_count,
            "missingCount": missing_count,
            "configuredRootMissing": report.configured_root_missing,
            "budgetExhausted": report.budget_exhausted,
        }
    }));
}

pub(crate) fn check_library_files_in_paths(
    configured_music_root: Option<&str>,
    paths: &[String],
    home_dir: Option<&Path>,
) -> LibraryFilesCheckReport {
    let started = Instant::now();
    check_library_files_in_paths_with_probe(
        configured_music_root,
        paths,
        home_dir,
        STAT_TIME_BUDGET,
        || started.elapsed(),
        |path, expect_dir| {
            std::fs::metadata(path)
                .map(|metadata| {
                    if expect_dir {
                        metadata.is_dir()
                    } else {
                        metadata.is_file()
                    }
                })
                .unwrap_or(false)
        },
    )
}

pub(crate) fn check_library_files_in_paths_with_probe(
    configured_music_root: Option<&str>,
    paths: &[String],
    home_dir: Option<&Path>,
    budget: Duration,
    mut elapsed: impl FnMut() -> Duration,
    mut probe_exists: impl FnMut(&Path, bool) -> bool,
) -> LibraryFilesCheckReport {
    let configured_root = configured_music_root
        .map(str::trim)
        .filter(|root| !root.is_empty())
        .map(PathBuf::from);
    let mut configured_paths = Vec::new();
    let mut external_paths = Vec::new();
    let mut seen = HashSet::new();

    for raw in paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() || !seen.insert(trimmed.to_owned()) {
            continue;
        }
        let path = Path::new(trimmed);
        if configured_root
            .as_ref()
            .is_some_and(|root| path.starts_with(root))
        {
            if configured_paths.len() < ROOT_CHECK_SAMPLE_LIMIT {
                configured_paths.push(trimmed.to_owned());
            }
        } else {
            external_paths.push(PathBuf::from(trimmed));
        }
    }

    let mut roots = Vec::new();
    let mut configured_root_missing = false;
    let mut budget_exhausted = false;

    if let Some(root) = &configured_root {
        let check = evaluate_root_sample(
            root,
            true,
            &configured_paths,
            budget,
            &mut elapsed,
            &mut probe_exists,
            &mut budget_exhausted,
        );
        configured_root_missing = check.root_missing;
        roots.push(check);
    }

    let grouped_external = group_external_asset_paths(&external_paths, home_dir);
    for (root, sample_paths) in grouped_external {
        if budget_exhausted || elapsed() >= budget {
            budget_exhausted = true;
            break;
        }
        roots.push(evaluate_root_sample(
            &root,
            false,
            &sample_paths,
            budget,
            &mut elapsed,
            &mut probe_exists,
            &mut budget_exhausted,
        ));
    }

    let flagged_root = select_flagged_root(&roots);
    LibraryFilesCheckReport {
        configured_music_root: configured_root.map(|root| root.to_string_lossy().into_owned()),
        configured_root_missing,
        budget_exhausted,
        roots,
        flagged_root,
    }
}

fn evaluate_root_sample(
    root: &Path,
    is_configured_root: bool,
    paths: &[String],
    budget: Duration,
    elapsed: &mut impl FnMut() -> Duration,
    probe_exists: &mut impl FnMut(&Path, bool) -> bool,
    budget_exhausted: &mut bool,
) -> LibraryRootCheck {
    let root_missing = if *budget_exhausted || elapsed() >= budget {
        *budget_exhausted = true;
        false
    } else {
        !probe_exists(root, true)
    };
    let mut sampled_count = 0usize;
    let mut missing_count = 0usize;
    for path in paths.iter().take(ROOT_CHECK_SAMPLE_LIMIT) {
        if *budget_exhausted || elapsed() >= budget {
            *budget_exhausted = true;
            break;
        }
        sampled_count += 1;
        if !probe_exists(Path::new(path), false) {
            missing_count += 1;
        }
    }
    let missing_ratio = if sampled_count > 0 {
        missing_count as f64 / sampled_count as f64
    } else if root_missing {
        1.0
    } else {
        0.0
    };
    let ratio_triggered = sampled_count > 0 && missing_count * 10 >= sampled_count * 3;
    let triggered = (is_configured_root && root_missing) || ratio_triggered;
    LibraryRootCheck {
        root: root.to_string_lossy().into_owned(),
        is_configured_root,
        root_missing,
        sampled_count,
        missing_count,
        missing_ratio,
        triggered,
    }
}

fn select_flagged_root(roots: &[LibraryRootCheck]) -> Option<LibraryRootCheck> {
    if let Some(configured) = roots
        .iter()
        .find(|root| root.is_configured_root && root.triggered)
    {
        return Some(configured.clone());
    }
    roots
        .iter()
        .filter(|root| root.triggered)
        .max_by_key(|root| (root.missing_count, root.sampled_count))
        .cloned()
}

fn group_external_asset_paths(
    paths: &[PathBuf],
    home_dir: Option<&Path>,
) -> Vec<(PathBuf, Vec<String>)> {
    let mut parents = paths
        .iter()
        .filter_map(|path| {
            path.parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .map(|parent| (parent.to_path_buf(), path.to_string_lossy().into_owned()))
        })
        .collect::<Vec<_>>();
    parents.sort_by(|left, right| left.0.cmp(&right.0));

    let mut buckets: Vec<(PathBuf, Vec<String>)> = Vec::new();
    for (parent, file_path) in parents {
        if let Some((bucket_root, entries)) = buckets.last_mut() {
            if let Some(ancestor) = shared_library_root(bucket_root, &parent, home_dir) {
                *bucket_root = ancestor;
                if entries.len() < ROOT_CHECK_SAMPLE_LIMIT {
                    entries.push(file_path);
                }
                continue;
            }
        }
        buckets.push((initial_asset_root(&parent, home_dir), vec![file_path]));
    }

    let mut merged = BTreeMap::<PathBuf, Vec<String>>::new();
    for (root, entries) in buckets {
        let bucket = merged.entry(root).or_default();
        for entry in entries {
            if bucket.len() >= ROOT_CHECK_SAMPLE_LIMIT {
                break;
            }
            bucket.push(entry);
        }
    }
    merged.into_iter().collect()
}

fn initial_asset_root(parent: &Path, home_dir: Option<&Path>) -> PathBuf {
    if let Some(home) = home_dir {
        if let Ok(rel) = parent.strip_prefix(home) {
            let mut comps = rel.components();
            if let (Some(c0), Some(c1)) = (comps.next(), comps.next()) {
                return home.join(c0.as_os_str()).join(c1.as_os_str());
            }
        }
    }
    parent.to_path_buf()
}

fn shared_library_root(left: &Path, right: &Path, home_dir: Option<&Path>) -> Option<PathBuf> {
    let mut common = PathBuf::new();
    for (a, b) in left.components().zip(right.components()) {
        if a != b {
            break;
        }
        common.push(a.as_os_str());
    }
    if !is_meaningful_root(&common, home_dir) {
        return None;
    }
    Some(common)
}

fn is_meaningful_root(path: &Path, home_dir: Option<&Path>) -> bool {
    if home_dir.is_some_and(|home| path == home) {
        return false;
    }
    let normal_count = path
        .components()
        .filter(|component| matches!(component, Component::Normal(_)))
        .count();
    if normal_count < 2 {
        return false;
    }
    !matches!(
        path.to_str(),
        Some("/" | "/tmp" | "/var" | "/home" | "/Users" | "/mnt" | "/media" | "/Volumes")
    )
}

pub(crate) const RELOCATE_MOVE_LOG_KEY: &str = "libraryFiles.lastRelocateBatch";
pub const RELOCATE_SCAN_FILE_LIMIT: usize = 10_000;
const RELOCATE_SCAN_MAX_DEPTH: usize = 12;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelocateCandidate {
    pub asset_id: String,
    pub recording_id: String,
    pub artist: String,
    pub title: String,
    pub old_path: String,
    pub new_path: String,
    pub size_bytes: u64,
    pub matched_by: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelocateAmbiguous {
    pub asset_id: String,
    pub recording_id: String,
    pub artist: String,
    pub title: String,
    pub old_path: String,
    pub size_bytes: u64,
    pub candidate_paths: Vec<String>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelocateUnverifiable {
    pub asset_id: String,
    pub recording_id: String,
    pub artist: String,
    pub title: String,
    pub old_path: String,
    pub size_bytes: Option<u64>,
    pub candidate_paths: Vec<String>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelocateNotFound {
    pub asset_id: String,
    pub recording_id: String,
    pub artist: String,
    pub title: String,
    pub old_path: String,
    pub size_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelocateAssetsPreview {
    pub old_root: String,
    pub new_root: String,
    pub missing_asset_count: usize,
    pub relinkable: Vec<RelocateCandidate>,
    pub ambiguous: Vec<RelocateAmbiguous>,
    pub unverifiable: Vec<RelocateUnverifiable>,
    pub not_found: Vec<RelocateNotFound>,
    pub scan_truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RelocateMoveEntry {
    pub asset_id: String,
    pub recording_id: String,
    pub old_path: String,
    pub new_path: String,
    pub expected_size_bytes: u64,
    pub expected_hash: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RelocateMoveLog {
    pub batch_id: String,
    pub old_root: String,
    pub new_root: String,
    pub created_at: String,
    pub moves: Vec<RelocateMoveEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelocateAssetsResult {
    pub batch_id: String,
    pub old_root: String,
    pub new_root: String,
    pub updated_count: usize,
    pub skipped_ambiguous_count: usize,
    pub skipped_unverifiable_count: usize,
    pub not_found_count: usize,
    pub can_undo: bool,
    pub updated_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UndoRelocateAssetsResult {
    pub batch_id: String,
    pub old_root: String,
    pub new_root: String,
    pub restored_count: usize,
    pub restored_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelocateUndoSummary {
    pub batch_id: String,
    pub old_root: String,
    pub new_root: String,
    pub moved_count: usize,
    pub created_at: String,
}

#[cfg(any(windows, test))]
fn windows_asset_path_key(path: &str) -> String {
    let path = path.replace('/', "\\").to_lowercase();
    if let Some(unc) = path.strip_prefix(r"\\?\unc\") {
        return format!(r"\\{unc}");
    }
    if let Some(disk) = path.strip_prefix(r"\\?\") {
        if disk.as_bytes().get(1..3) == Some(b":\\") {
            return disk.to_owned();
        }
    }
    path
}

pub(crate) fn asset_path_key(path: &str) -> std::borrow::Cow<'_, str> {
    #[cfg(windows)]
    return windows_asset_path_key(path).into();
    #[cfg(not(windows))]
    return path.into();
}

/// Canonicalize `path`, confirm it is a supported audio file, and read its byte size and SHA-256.
pub(crate) fn validate_relocated_audio_file(path: &Path) -> Result<(PathBuf, u64, String), String> {
    let canonical = std::fs::canonicalize(path).map_err(|error| error.to_string())?;
    if !canonical.is_file() || !crate::is_supported_import_audio(&canonical) {
        return Err("Choose an audio file".into());
    }
    let size_bytes = std::fs::metadata(&canonical)
        .map_err(|error| error.to_string())?
        .len();
    let hash = crate::hash_path(&canonical)?;
    Ok((canonical, size_bytes, hash))
}

pub fn preview_relocate_assets(
    store: &Store,
    old_root: &str,
    new_root: &str,
) -> Result<RelocateAssetsPreview, String> {
    preview_relocate_assets_with_limit(store, old_root, new_root, RELOCATE_SCAN_FILE_LIMIT)
}

pub(crate) fn preview_relocate_assets_with_limit(
    store: &Store,
    old_root: &str,
    new_root: &str,
    scan_file_limit: usize,
) -> Result<RelocateAssetsPreview, String> {
    let trimmed_old = old_root.trim();
    if trimmed_old.is_empty() {
        return Err("Missing previous folder path".into());
    }
    let trimmed_new = new_root.trim();
    if trimmed_new.is_empty() {
        return Err("Choose a moved folder".into());
    }
    let new_root_canon = std::fs::canonicalize(trimmed_new)
        .map_err(|error| format!("Moved folder could not be accessed: {error}"))?;
    if !new_root_canon.is_dir() {
        return Err("Moved folder is not a directory".into());
    }
    let old_root_path = Path::new(trimmed_old);

    let assets = store.list_assets_under_root(trimmed_old)?;
    let registered_paths = store.registered_asset_path_map()?;
    let missing_assets: Vec<LocalAsset> = assets
        .into_iter()
        .filter(|asset| {
            matches!(
                std::fs::metadata(&asset.path),
                Err(ref error) if error.kind() == std::io::ErrorKind::NotFound
            )
        })
        .collect();

    struct PendingScan {
        asset: LocalAsset,
        expected_size: Option<u64>,
        verifiable: bool,
    }

    let mut relinkable = Vec::new();
    let mut ambiguous = Vec::new();
    let mut unverifiable = Vec::new();
    let mut not_found = Vec::new();
    let mut pending_scan = Vec::new();
    let missing_asset_count = missing_assets.len();

    let candidate_audio_path = |candidate_path: &Path, asset: &LocalAsset| -> Option<String> {
        let canonical = std::fs::canonicalize(candidate_path).ok()?;
        if !canonical.is_file() || !crate::is_supported_import_audio(&canonical) {
            return None;
        }
        let canonical_str = canonical.to_string_lossy().into_owned();
        if registered_paths
            .other_recording(&canonical_str, &asset.id)
            .is_some()
        {
            return None;
        }
        Some(canonical_str)
    };

    let candidate_matches_asset =
        |candidate_path: &Path, asset: &LocalAsset, expected_size: u64| -> Option<String> {
            let Ok((canonical, size_bytes, hash)) = validate_relocated_audio_file(candidate_path)
            else {
                return None;
            };
            if size_bytes != expected_size || asset.hash.is_empty() || hash != asset.hash {
                return None;
            }
            let canonical_str = canonical.to_string_lossy().into_owned();
            if registered_paths
                .other_recording(&canonical_str, &asset.id)
                .is_some()
            {
                return None;
            }
            Some(canonical_str)
        };

    for asset in missing_assets {
        let verifiable = asset.size_bytes.is_some() && !asset.hash.is_empty();
        if verifiable {
            let expected_size = asset.size_bytes.unwrap();
            if let Ok(rel) = Path::new(&asset.path).strip_prefix(old_root_path) {
                let exact_candidate = new_root_canon.join(rel);
                if let Some(matched) =
                    candidate_matches_asset(&exact_candidate, &asset, expected_size)
                {
                    relinkable.push(RelocateCandidate {
                        asset_id: asset.id,
                        recording_id: asset.recording_id,
                        artist: asset.track.artist,
                        title: asset.track.title,
                        old_path: asset.path,
                        new_path: matched,
                        size_bytes: expected_size,
                        matched_by: "relativePath".into(),
                    });
                    continue;
                }
            }
            pending_scan.push(PendingScan {
                asset,
                expected_size: Some(expected_size),
                verifiable: true,
            });
        } else {
            if let Ok(rel) = Path::new(&asset.path).strip_prefix(old_root_path) {
                let exact_candidate = new_root_canon.join(rel);
                if let Some(found) = candidate_audio_path(&exact_candidate, &asset) {
                    unverifiable.push(RelocateUnverifiable {
                        asset_id: asset.id,
                        recording_id: asset.recording_id,
                        artist: asset.track.artist,
                        title: asset.track.title,
                        old_path: asset.path,
                        size_bytes: asset.size_bytes,
                        candidate_paths: vec![found],
                        reason: "Found in moved folder, but cannot be verified automatically (no recorded checksum or size)".into(),
                    });
                    continue;
                }
            }
            let expected_size = asset.size_bytes;
            pending_scan.push(PendingScan {
                asset,
                expected_size,
                verifiable: false,
            });
        }
    }

    let mut scan_truncated = false;
    if !pending_scan.is_empty() {
        let (index, truncated) = index_new_root_by_name(&new_root_canon, scan_file_limit);
        scan_truncated = truncated;
        for PendingScan {
            asset,
            expected_size,
            verifiable,
        } in pending_scan
        {
            let Some(file_name) = Path::new(&asset.path)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
            else {
                not_found.push(RelocateNotFound {
                    asset_id: asset.id,
                    recording_id: asset.recording_id,
                    artist: asset.track.artist,
                    title: asset.track.title,
                    old_path: asset.path,
                    size_bytes: expected_size,
                });
                continue;
            };
            let Some(entries) = index.get(&file_name) else {
                not_found.push(RelocateNotFound {
                    asset_id: asset.id,
                    recording_id: asset.recording_id,
                    artist: asset.track.artist,
                    title: asset.track.title,
                    old_path: asset.path,
                    size_bytes: expected_size,
                });
                continue;
            };
            if !verifiable {
                let mut found_paths = BTreeSet::new();
                for (candidate, size) in entries {
                    if expected_size.is_some_and(|expected| expected != *size) {
                        continue;
                    }
                    if let Some(found) = candidate_audio_path(candidate, &asset) {
                        found_paths.insert(found);
                    }
                }
                if found_paths.is_empty() {
                    not_found.push(RelocateNotFound {
                        asset_id: asset.id,
                        recording_id: asset.recording_id,
                        artist: asset.track.artist,
                        title: asset.track.title,
                        old_path: asset.path,
                        size_bytes: expected_size,
                    });
                } else {
                    unverifiable.push(RelocateUnverifiable {
                        asset_id: asset.id,
                        recording_id: asset.recording_id,
                        artist: asset.track.artist,
                        title: asset.track.title,
                        old_path: asset.path,
                        size_bytes: expected_size,
                        candidate_paths: found_paths.into_iter().collect(),
                        reason: "Found in moved folder, but cannot be verified automatically (no recorded checksum or size)".into(),
                    });
                }
                continue;
            }
            let expected_size = expected_size.unwrap();
            let mut matched_paths = BTreeSet::new();
            for (candidate, size) in entries {
                if *size != expected_size {
                    continue;
                }
                if let Some(matched) = candidate_matches_asset(candidate, &asset, expected_size) {
                    matched_paths.insert(matched);
                }
            }
            match matched_paths.len() {
                0 => not_found.push(RelocateNotFound {
                    asset_id: asset.id,
                    recording_id: asset.recording_id,
                    artist: asset.track.artist,
                    title: asset.track.title,
                    old_path: asset.path,
                    size_bytes: Some(expected_size),
                }),
                1 => {
                    let matched = matched_paths.into_iter().next().unwrap();
                    relinkable.push(RelocateCandidate {
                        asset_id: asset.id,
                        recording_id: asset.recording_id,
                        artist: asset.track.artist,
                        title: asset.track.title,
                        old_path: asset.path,
                        new_path: matched,
                        size_bytes: expected_size,
                        matched_by: "filenameScan".into(),
                    });
                }
                _ => ambiguous.push(RelocateAmbiguous {
                    asset_id: asset.id,
                    recording_id: asset.recording_id,
                    artist: asset.track.artist,
                    title: asset.track.title,
                    old_path: asset.path,
                    size_bytes: expected_size,
                    candidate_paths: matched_paths.into_iter().collect(),
                    reason: "Multiple identical audio files matched in moved folder".into(),
                }),
            }
        }
    }

    // Two missing asset rows cannot claim the same physical destination path.
    let mut target_counts: HashMap<String, usize> = HashMap::new();
    for item in &relinkable {
        *target_counts.entry(item.new_path.clone()).or_default() += 1;
    }
    if target_counts.values().any(|count| *count > 1) {
        let mut unique_relinkable = Vec::with_capacity(relinkable.len());
        for item in relinkable {
            if target_counts.get(&item.new_path).copied().unwrap_or(0) > 1 {
                ambiguous.push(RelocateAmbiguous {
                    asset_id: item.asset_id,
                    recording_id: item.recording_id,
                    artist: item.artist,
                    title: item.title,
                    old_path: item.old_path,
                    size_bytes: item.size_bytes,
                    candidate_paths: vec![item.new_path],
                    reason: "Multiple missing records matched the same destination file".into(),
                });
            } else {
                unique_relinkable.push(item);
            }
        }
        relinkable = unique_relinkable;
    }

    Ok(RelocateAssetsPreview {
        old_root: trimmed_old.to_owned(),
        new_root: new_root_canon.to_string_lossy().into_owned(),
        missing_asset_count,
        relinkable,
        ambiguous,
        unverifiable,
        not_found,
        scan_truncated,
    })
}

fn index_new_root_by_name(
    root: &Path,
    scan_file_limit: usize,
) -> (HashMap<String, Vec<(PathBuf, u64)>>, bool) {
    let mut index: HashMap<String, Vec<(PathBuf, u64)>> = HashMap::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    let mut visited_files = 0usize;
    let mut truncated = false;

    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_symlink() {
                continue;
            }
            let path = entry.path();
            if kind.is_dir() {
                if depth < RELOCATE_SCAN_MAX_DEPTH {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            if !kind.is_file() || !crate::is_supported_import_audio(&path) {
                continue;
            }
            if visited_files >= scan_file_limit {
                truncated = true;
                return (index, truncated);
            }
            visited_files += 1;
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            let Some(file_name) = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
            else {
                continue;
            };
            index
                .entry(file_name)
                .or_default()
                .push((path, metadata.len()));
        }
    }
    (index, truncated)
}

pub fn apply_relocate_assets(
    store: &Store,
    old_root: &str,
    new_root: &str,
    asset_ids: Option<&[String]>,
) -> Result<RelocateAssetsResult, String> {
    let preview = preview_relocate_assets(store, old_root, new_root)?;
    let filter_ids: Option<HashSet<&str>> =
        asset_ids.map(|ids| ids.iter().map(String::as_str).collect());
    let selected: Vec<RelocateCandidate> = preview
        .relinkable
        .into_iter()
        .filter(|candidate| {
            filter_ids
                .as_ref()
                .is_none_or(|allowed| allowed.contains(candidate.asset_id.as_str()))
        })
        .collect();
    if selected.is_empty() {
        return Err("No matching relinkable files found".into());
    }

    let mut moves = Vec::with_capacity(selected.len());
    let mut updated_paths = Vec::with_capacity(selected.len());
    for candidate in selected {
        let (canonical, size_bytes, hash) =
            validate_relocated_audio_file(Path::new(&candidate.new_path))?;
        let canonical_str = canonical.to_string_lossy().into_owned();
        if size_bytes != candidate.size_bytes {
            return Err(format!("File {} changed size before relink", canonical_str));
        }
        moves.push(RelocateMoveEntry {
            asset_id: candidate.asset_id,
            recording_id: candidate.recording_id,
            old_path: candidate.old_path,
            new_path: canonical_str.clone(),
            expected_size_bytes: size_bytes,
            expected_hash: hash,
        });
        updated_paths.push(canonical_str);
    }

    let batch_id = uuid::Uuid::new_v4().to_string();
    let log = RelocateMoveLog {
        batch_id: batch_id.clone(),
        old_root: preview.old_root.clone(),
        new_root: preview.new_root.clone(),
        created_at: chrono::Utc::now().to_rfc3339(),
        moves,
    };
    let updated_count = store.apply_relocate_assets_tx(&log)?;

    Ok(RelocateAssetsResult {
        batch_id,
        old_root: preview.old_root,
        new_root: preview.new_root,
        updated_count,
        skipped_ambiguous_count: preview.ambiguous.len(),
        skipped_unverifiable_count: preview.unverifiable.len(),
        not_found_count: preview.not_found.len(),
        can_undo: updated_count > 0,
        updated_paths,
    })
}

pub fn undo_relocate_assets(store: &Store) -> Result<UndoRelocateAssetsResult, String> {
    store.undo_relocate_assets_tx()
}

pub fn get_relocate_assets_undo(store: &Store) -> Result<Option<RelocateUndoSummary>, String> {
    Ok(store
        .get_relocate_assets_log()?
        .map(|log| RelocateUndoSummary {
            batch_id: log.batch_id,
            old_root: log.old_root,
            new_root: log.new_root,
            moved_count: log.moves.len(),
            created_at: log.created_at,
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{LocalAsset, Track};
    use serde_json::json;

    fn sample_track(provider_id: &str, artist: &str, title: &str) -> Track {
        Track {
            id: format!("local:{provider_id}"),
            provider: "local".into(),
            provider_id: provider_id.into(),
            artist: artist.into(),
            title: title.into(),
            ..Track::default()
        }
    }

    fn save_test_asset(store: &Store, id: &str, path: &Path) {
        let track = sample_track(id, "Artist", id);
        store.save_track(&track).unwrap();
        let asset = LocalAsset {
            id: id.into(),
            recording_id: track.id.clone(),
            path: path.to_string_lossy().into_owned(),
            hash: format!("hash-{id}"),
            source_codec: "flac".into(),
            final_codec: "flac".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: Some(44_100),
            channels: Some(2),
            bit_depth: Some(16),
            duration_seconds: Some(200.0),
            size_bytes: Some(1234),
            bitrate_origin: None,
            processing: "fixture".into(),
            track,
        };
        store.save_asset(&asset).unwrap();
    }

    #[test]
    fn f1_missing_configured_root_and_thirty_percent_threshold_trigger_banner() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("library.sqlite");
        let store = Store::open(&db).unwrap();

        let missing_root = dir.path().join("missing-music");
        let settings = Settings {
            music_directory: missing_root.to_string_lossy().into_owned(),
            ..Settings::default()
        };
        let missing_report = check_library_files_for_store(&store, &settings).unwrap();
        assert!(missing_report.configured_root_missing);
        assert!(missing_report.flagged_root.is_some());
        assert_eq!(
            missing_report.flagged_root.as_ref().unwrap().root,
            missing_root.to_string_lossy()
        );

        let present_root = dir.path().join("music");
        std::fs::create_dir_all(&present_root).unwrap();
        let mut settings = Settings {
            music_directory: present_root.to_string_lossy().into_owned(),
            ..Settings::default()
        };
        // 8 present + 2 missing = 20% missing -> below 30%, must not trigger.
        for index in 0..8 {
            let file = present_root.join(format!("present-{index}.flac"));
            std::fs::write(&file, b"fLaC").unwrap();
            save_test_asset(&store, &format!("p{index}"), &file);
        }
        for index in 0..2 {
            let file = present_root.join(format!("missing-{index}.flac"));
            save_test_asset(&store, &format!("m{index}"), &file);
        }
        let twenty_pct = check_library_files_for_store(&store, &settings).unwrap();
        assert!(!twenty_pct.configured_root_missing);
        assert!(twenty_pct.flagged_root.is_none());
        assert_eq!(twenty_pct.roots[0].sampled_count, 10);
        assert_eq!(twenty_pct.roots[0].missing_count, 2);

        // One more missing file: 3/11 (~27.3%) -> still below 30%.
        let third_missing = present_root.join("missing-2.flac");
        save_test_asset(&store, "m2", &third_missing);
        let below_thirty = check_library_files_for_store(&store, &settings).unwrap();
        assert!(below_thirty.flagged_root.is_none());

        // Fourth missing file: 4/12 (33.3%) >= 30% -> triggers.
        let fourth_missing = present_root.join("missing-3.flac");
        save_test_asset(&store, "m3", &fourth_missing);
        let over_thirty = check_library_files_for_store(&store, &settings).unwrap();
        assert!(over_thirty.flagged_root.is_some());
        assert_eq!(over_thirty.roots[0].missing_count, 4);
        assert_eq!(over_thirty.roots[0].sampled_count, 12);
        assert!(over_thirty.roots[0].triggered);

        // Clearing configured root still checks external asset groups.
        settings.music_directory.clear();
        let external_report = check_library_files_for_store(&store, &settings).unwrap();
        assert!(!external_report.configured_root_missing);
        assert!(external_report.flagged_root.is_some());
    }

    #[test]
    fn f1_samples_at_most_200_assets_per_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Music").join("dj");
        std::fs::create_dir_all(&root).unwrap();
        let paths = (0..260)
            .map(|index| {
                let p = root.join(format!("track-{index}.flac"));
                if index < 150 {
                    std::fs::write(&p, b"fLaC").unwrap();
                }
                p.to_string_lossy().into_owned()
            })
            .collect::<Vec<_>>();
        let report = check_library_files_in_paths(Some(&root.to_string_lossy()), &paths, None);
        assert_eq!(report.roots.len(), 1);
        assert_eq!(report.roots[0].sampled_count, ROOT_CHECK_SAMPLE_LIMIT);
        assert!(!report.roots[0].root_missing);
        assert!(!report.budget_exhausted);
        // First 150 exist + 50 missing => 50/200 = 25% -> below 30%.
        assert_eq!(report.roots[0].missing_count, 50);
        assert!(report.flagged_root.is_none());
        let _ = json!(report);
    }

    #[test]
    fn f1_stops_sampling_when_stat_time_budget_is_spent() {
        let paths = (0..60)
            .map(|index| format!("/Volumes/External/Music/track-{index}.flac"))
            .collect::<Vec<_>>();
        let elapsed_ms = std::cell::Cell::new(0u64);
        let probed = std::cell::Cell::new(0usize);
        let report = check_library_files_in_paths_with_probe(
            Some("/Volumes/External/Music"),
            &paths,
            None,
            STAT_TIME_BUDGET,
            || Duration::from_millis(elapsed_ms.get()),
            |_, expect_dir| {
                if !expect_dir {
                    probed.set(probed.get() + 1);
                    // Simulate slow stats that exhaust the 500ms budget after 5 files.
                    elapsed_ms.set(elapsed_ms.get() + 100);
                }
                true
            },
        );
        assert!(report.budget_exhausted);
        assert_eq!(probed.get(), 5);
        assert_eq!(report.roots.len(), 1);
        assert_eq!(report.roots[0].sampled_count, 5);
        assert_eq!(report.roots[0].missing_count, 0);
        assert!(report.flagged_root.is_none());
    }

    #[test]
    fn f1_storage_missing_filter_excludes_streaming_only_tracks() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("library.sqlite")).unwrap();

        let present_path = dir.path().join("present.flac");
        std::fs::write(&present_path, b"fLaC").unwrap();
        save_test_asset(&store, "present", &present_path);

        let missing_path = dir.path().join("missing.flac");
        save_test_asset(&store, "missing", &missing_path);

        let streaming = Track {
            id: "spotify:stream-only".into(),
            provider: "spotify".into(),
            provider_id: "stream-only".into(),
            artist: "Stream Artist".into(),
            title: "Never Downloaded".into(),
            ..Track::default()
        };
        store.save_track(&streaming).unwrap();

        let (missing_page, missing_total, _) = store
            .list_tracks_page_with_availability(
                "library",
                None,
                50,
                0,
                None,
                None,
                None,
                None,
                None,
                Some("missing"),
                None,
            )
            .unwrap();
        assert_eq!(missing_total, 1);
        assert_eq!(missing_page.len(), 1);
        assert_eq!(missing_page[0].id, "local:missing");
        assert_eq!(missing_page[0].local_availability, "missing");

        let (not_local_page, not_local_total, _) = store
            .list_tracks_page_with_availability(
                "library",
                None,
                50,
                0,
                None,
                None,
                None,
                None,
                None,
                Some("not-local"),
                None,
            )
            .unwrap();
        assert_eq!(not_local_total, 2);
        assert!(not_local_page.iter().any(|t| t.id == "spotify:stream-only"));
        assert!(not_local_page.iter().any(|t| t.id == "local:missing"));
    }

    fn save_real_file_asset(
        store: &Store,
        id: &str,
        recorded_path: &Path,
        bytes: &[u8],
        hash: &str,
        size_bytes: Option<u64>,
    ) {
        let mut track = sample_track(id, "Artist", id);
        track.local_path = Some(recorded_path.to_string_lossy().into_owned());
        store.save_track(&track).unwrap();
        let asset = LocalAsset {
            id: id.into(),
            recording_id: track.id.clone(),
            path: recorded_path.to_string_lossy().into_owned(),
            hash: hash.into(),
            source_codec: "flac".into(),
            final_codec: "flac".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: Some(44_100),
            channels: Some(2),
            bit_depth: Some(16),
            duration_seconds: Some(200.0),
            size_bytes: size_bytes.or(Some(bytes.len() as u64)),
            bitrate_origin: None,
            processing: "fixture".into(),
            track,
        };
        store.save_asset(&asset).unwrap();
    }

    #[test]
    fn f2_windows_path_keys_treat_verbatim_and_user_paths_as_one_claim() {
        assert_eq!(
            windows_asset_path_key(r"\\?\C:\Music\Claimed.flac"),
            windows_asset_path_key("c:/music/claimed.flac")
        );
        assert_eq!(
            windows_asset_path_key(r"\\?\UNC\Server\Share\Music\Claimed.flac"),
            windows_asset_path_key(r"\\server\share\music\claimed.flac")
        );
        assert_ne!(
            windows_asset_path_key(r"\\?\Volume{one}\Music\Claimed.flac"),
            windows_asset_path_key(r"\\?\Volume{two}\Music\Claimed.flac")
        );
    }

    #[test]
    fn f2_relocate_assets_preview_apply_and_undo_relink_with_size_and_sha256_only() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("library.sqlite")).unwrap();

        let old_root = dir.path().join("OldMusic");
        let new_root = dir.path().join("MovedMusic");
        std::fs::create_dir_all(&new_root).unwrap();

        // 1. Exact relative path match with equal size + SHA-256 -> relinkable (relativePath)
        let exact_bytes = b"fLaC-exact-audio-bytes-0001";
        let old_exact = old_root.join("ArtistA").join("exact.flac");
        let new_exact = new_root.join("ArtistA").join("exact.flac");
        std::fs::create_dir_all(new_exact.parent().unwrap()).unwrap();
        std::fs::write(&new_exact, exact_bytes).unwrap();
        let exact_hash = crate::hash_path(&new_exact).unwrap();
        save_real_file_asset(&store, "exact", &old_exact, exact_bytes, &exact_hash, None);

        // 2. Fallback filename+size scan (relocated into different subfolder) -> relinkable (filenameScan)
        let scan_bytes = b"fLaC-scan-audio-bytes-0002";
        let old_scan = old_root.join("Nested").join("moved.flac");
        let new_scan = new_root.join("Flattened").join("moved.flac");
        std::fs::create_dir_all(new_scan.parent().unwrap()).unwrap();
        std::fs::write(&new_scan, scan_bytes).unwrap();
        let scan_hash = crate::hash_path(&new_scan).unwrap();
        save_real_file_asset(&store, "scan", &old_scan, scan_bytes, &scan_hash, None);

        // 3. Same relative path AND same byte length, DIFFERENT SHA-256 -> must NOT match (notFound)
        let original_bad = b"fLaC-original-aaaa";
        let altered_bad = b"fLaC-modified-bbbb";
        assert_eq!(original_bad.len(), altered_bad.len());
        let tmp_bad = dir.path().join("tmp-orig.flac");
        std::fs::write(&tmp_bad, original_bad).unwrap();
        let orig_bad_hash = crate::hash_path(&tmp_bad).unwrap();
        let old_bad = old_root.join("wrong-hash.flac");
        let new_bad = new_root.join("wrong-hash.flac");
        std::fs::write(&new_bad, altered_bad).unwrap();
        save_real_file_asset(
            &store,
            "wronghash",
            &old_bad,
            original_bad,
            &orig_bad_hash,
            Some(original_bad.len() as u64),
        );

        // 4. Ambiguous filename+size+hash (2 identical copies in different subfolders) -> ambiguous, skipped!
        let dup_bytes = b"fLaC-duplicate-copy-0004";
        let old_dup = old_root.join("OldSub").join("dup.flac");
        let new_dup_1 = new_root.join("Copy1").join("dup.flac");
        let new_dup_2 = new_root.join("Copy2").join("dup.flac");
        std::fs::create_dir_all(new_dup_1.parent().unwrap()).unwrap();
        std::fs::create_dir_all(new_dup_2.parent().unwrap()).unwrap();
        std::fs::write(&new_dup_1, dup_bytes).unwrap();
        std::fs::write(&new_dup_2, dup_bytes).unwrap();
        let dup_hash = crate::hash_path(&new_dup_1).unwrap();
        save_real_file_asset(&store, "dup", &old_dup, dup_bytes, &dup_hash, None);

        // 5. Collision guard: identical audio file at newRoot already claimed by another registered asset
        let claimed_bytes = b"fLaC-already-claimed-0005";
        let claimed_existing = new_root.join("claimed.flac");
        std::fs::write(&claimed_existing, claimed_bytes).unwrap();
        let claimed_hash = crate::hash_path(&claimed_existing).unwrap();
        #[cfg(unix)]
        let registered_claim = {
            let aliased_root = dir.path().join("MovedMusicAlias");
            std::os::unix::fs::symlink(&new_root, &aliased_root).unwrap();
            aliased_root.join("claimed.flac")
        };
        #[cfg(not(unix))]
        let registered_claim = claimed_existing.clone();
        save_real_file_asset(
            &store,
            "owner",
            &registered_claim,
            claimed_bytes,
            &claimed_hash,
            None,
        );
        save_real_file_asset(
            &store,
            "colliding",
            &old_root.join("claimed.flac"),
            claimed_bytes,
            &claimed_hash,
            None,
        );

        let rejected = store.apply_relocate_assets_tx(&RelocateMoveLog {
            batch_id: "already-claimed".into(),
            old_root: old_root.to_string_lossy().into_owned(),
            new_root: new_root.to_string_lossy().into_owned(),
            created_at: String::new(),
            moves: vec![RelocateMoveEntry {
                asset_id: "colliding".into(),
                recording_id: "local:colliding".into(),
                old_path: old_root.join("claimed.flac").to_string_lossy().into_owned(),
                new_path: claimed_existing
                    .canonicalize()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
                expected_size_bytes: claimed_bytes.len() as u64,
                expected_hash: claimed_hash.clone(),
            }],
        });
        assert!(
            matches!(&rejected, Err(reason) if reason.contains("already registered")),
            "Registered claim {:?} and canonical target {:?} must collide: {rejected:?}",
            registered_claim,
            claimed_existing.canonicalize().unwrap()
        );
        assert!(store.get_relocate_assets_log().unwrap().is_none());

        let preview = preview_relocate_assets(
            &store,
            &old_root.to_string_lossy(),
            &new_root.to_string_lossy(),
        )
        .unwrap();
        assert_eq!(preview.missing_asset_count, 5);
        assert_eq!(preview.relinkable.len(), 2);
        let rel_item = preview
            .relinkable
            .iter()
            .find(|item| item.asset_id == "exact")
            .unwrap();
        assert_eq!(rel_item.matched_by, "relativePath");
        assert_eq!(
            PathBuf::from(&rel_item.new_path),
            std::fs::canonicalize(&new_exact).unwrap()
        );
        let scan_item = preview
            .relinkable
            .iter()
            .find(|item| item.asset_id == "scan")
            .unwrap();
        assert_eq!(scan_item.matched_by, "filenameScan");
        assert_eq!(
            PathBuf::from(&scan_item.new_path),
            std::fs::canonicalize(&new_scan).unwrap()
        );

        assert_eq!(preview.ambiguous.len(), 1);
        assert_eq!(preview.ambiguous[0].asset_id, "dup");
        assert_eq!(preview.ambiguous[0].candidate_paths.len(), 2);

        let not_found_ids: HashSet<_> = preview
            .not_found
            .iter()
            .map(|item| item.asset_id.as_str())
            .collect();
        assert!(not_found_ids.contains("wronghash"));
        assert!(not_found_ids.contains("colliding"));

        // Apply only updates relinkable rows in one transaction, without moving files on disk.
        let applied = apply_relocate_assets(
            &store,
            &old_root.to_string_lossy(),
            &new_root.to_string_lossy(),
            None,
        )
        .unwrap();
        assert_eq!(applied.updated_count, 2);
        assert_eq!(applied.skipped_ambiguous_count, 1);
        assert_eq!(applied.not_found_count, 2);
        assert!(applied.can_undo);
        assert!(get_relocate_assets_undo(&store).unwrap().is_some());

        // Old paths still do not exist (no disk copies/moves occurred); new paths stay in place.
        assert!(!old_exact.exists());
        assert!(new_exact.exists());
        let updated_exact = store.list_track_files("local:exact").unwrap();
        assert_eq!(
            PathBuf::from(&updated_exact[0].path),
            std::fs::canonicalize(&new_exact).unwrap()
        );
        let unchanged_dup = store.list_track_files("local:dup").unwrap();
        assert_eq!(PathBuf::from(&unchanged_dup[0].path), old_dup);

        // Undo restores the previous old paths from the SQLite move log and clears the log.
        let undone = undo_relocate_assets(&store).unwrap();
        assert_eq!(undone.restored_count, 2);
        assert!(get_relocate_assets_undo(&store).unwrap().is_none());
        let restored_exact = store.list_track_files("local:exact").unwrap();
        assert_eq!(PathBuf::from(&restored_exact[0].path), old_exact);
        let restored_scan = store.list_track_files("local:scan").unwrap();
        assert_eq!(PathBuf::from(&restored_scan[0].path), old_scan);
    }

    #[test]
    fn f2_filename_scan_is_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("library.sqlite")).unwrap();
        let old_root = dir.path().join("Old");
        let new_root = dir.path().join("New");
        std::fs::create_dir_all(&new_root).unwrap();

        for index in 0..4 {
            let p = new_root.join(format!("extra-{index}.flac"));
            std::fs::write(&p, b"fLaC").unwrap();
        }
        let target_bytes = b"fLaC-beyond-limit";
        let target_file = new_root.join("z-target.flac");
        std::fs::write(&target_file, target_bytes).unwrap();
        let target_hash = crate::hash_path(&target_file).unwrap();
        save_real_file_asset(
            &store,
            "bounded",
            &old_root.join("Moved").join("z-target.flac"),
            target_bytes,
            &target_hash,
            None,
        );

        let preview = preview_relocate_assets_with_limit(
            &store,
            &old_root.to_string_lossy(),
            &new_root.to_string_lossy(),
            2,
        )
        .unwrap();
        assert!(preview.scan_truncated);
    }

    #[test]
    fn f2_empty_hash_at_exact_path_marks_unverifiable_and_skips_relink() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("library.sqlite")).unwrap();
        let old_root = dir.path().join("Old");
        let new_root = dir.path().join("New");
        std::fs::create_dir_all(&new_root).unwrap();

        let bytes = b"fLaC-no-recorded-hash";
        let old_path = old_root.join("Artist").join("song.flac");
        let new_path = new_root.join("Artist").join("song.flac");
        std::fs::create_dir_all(new_path.parent().unwrap()).unwrap();
        std::fs::write(&new_path, bytes).unwrap();
        save_real_file_asset(&store, "nohash", &old_path, bytes, "", None);

        let preview = preview_relocate_assets(
            &store,
            &old_root.to_string_lossy(),
            &new_root.to_string_lossy(),
        )
        .unwrap();
        assert!(preview.relinkable.is_empty());
        assert!(preview.not_found.is_empty());
        assert_eq!(preview.unverifiable.len(), 1);
        assert_eq!(preview.unverifiable[0].asset_id, "nohash");
        assert_eq!(
            preview.unverifiable[0].candidate_paths,
            vec![std::fs::canonicalize(&new_path)
                .unwrap()
                .to_string_lossy()
                .into_owned()]
        );

        let err = apply_relocate_assets(
            &store,
            &old_root.to_string_lossy(),
            &new_root.to_string_lossy(),
            None,
        )
        .unwrap_err();
        assert!(err.contains("No matching relinkable files"));
        let stored = store.list_track_files("local:nohash").unwrap();
        assert_eq!(PathBuf::from(&stored[0].path), old_path);
    }
}
