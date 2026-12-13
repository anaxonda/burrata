//! Leftover `.burrata-retag-*` scratch copies and stale `.burrata-staging/<job>/` folders (see media.rs). A retag stages a
//! copy next to the original and renames it over the original; a crash, or the
//! old no-change path, could leave the copy behind as duplicated audio.
//! `preview` is read-only; `remove` deletes only copies that are provably
//! redundant, old enough, and not referenced by an in-flight retag journal.
use crate::models::{LocalAsset, Settings};
use crate::storage::Store;
use burrata_core::file_identity::hash_file;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub const TEMP_PREFIX: &str = ".burrata-retag-";
/// Copies younger than this may belong to a retag that is still running.
pub const MIN_AGE: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_DEPTH: usize = 12;
const MAX_TEMPS: usize = 20_000;
const REPORT_ITEMS: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TempClass {
    /// Same audio as a library file that exists: a pure duplicate.
    MatchesPresentFile,
    /// Same audio as a library record whose file is gone (deleted or moved by the user).
    MatchesMissingRecord,
    /// Matches no library record; never removed unless `includeUnmatched`.
    Unmatched,
    /// Named by a retag journal or too young: left alone.
    InFlight,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrphanedRetagTemp {
    pub name: String,
    pub temp_path: String,
    pub size_bytes: u64,
    pub age_days: u64,
    pub class: TempClass,
    pub removable: bool,
    pub matched_track_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrphanedRetagTempsPreview {
    pub total_count: usize,
    pub total_bytes: u64,
    pub removable_count: usize,
    pub removable_bytes: u64,
    pub matches_present_file_count: usize,
    pub matches_missing_record_count: usize,
    pub unmatched_count: usize,
    pub unmatched_bytes: u64,
    pub in_flight_count: usize,
    pub scan_truncated: bool,
    pub items: Vec<OrphanedRetagTemp>,
    /// Stale per-job folders under `.burrata-staging`.
    pub staging: StagingPreview,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StagingPreview {
    pub total_count: usize,
    pub total_bytes: u64,
    pub removable_count: usize,
    pub removable_bytes: u64,
    /// Job finished (published); the staged source is a duplicate.
    pub completed_job_count: usize,
    pub completed_job_bytes: u64,
    /// Job failed, was cancelled, or is unknown: possibly the only copy.
    pub unfinished_job_count: usize,
    pub unfinished_job_bytes: u64,
    pub in_flight_count: usize,
    pub items: Vec<StagingItem>,
    /// Old files in `.burrata-staging/.chapter-source-cache` (re-downloaded when needed).
    pub chapter_cache_count: usize,
    pub chapter_cache_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StagingItem {
    pub job_id: String,
    pub dir_path: String,
    pub size_bytes: u64,
    pub age_days: u64,
    pub job_state: Option<String>,
    pub removable: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveOrphanedRetagTempsResult {
    pub removed_count: usize,
    pub freed_bytes: u64,
    pub skipped_count: usize,
    pub staging_removed_count: usize,
    pub staging_freed_bytes: u64,
    pub chapter_cache_removed_count: usize,
}

pub fn is_retag_temp_name(name: &str) -> bool {
    name.starts_with(TEMP_PREFIX)
}

fn scan_roots(settings: &Settings, assets: &[LocalAsset]) -> BTreeSet<PathBuf> {
    let mut roots = BTreeSet::new();
    if !settings.music_directory.trim().is_empty() {
        roots.insert(PathBuf::from(settings.music_directory.trim()));
    }
    for asset in assets {
        if let Some(parent) = Path::new(&asset.path).parent() {
            roots.insert(parent.to_path_buf());
        }
    }
    roots
}

fn find_temps(roots: &BTreeSet<PathBuf>) -> (BTreeSet<PathBuf>, bool) {
    let mut found = BTreeSet::new();
    let mut seen_dirs = BTreeSet::new();
    let mut truncated = false;
    for root in roots {
        let mut stack = vec![(root.clone(), 0usize)];
        while let Some((dir, depth)) = stack.pop() {
            if !seen_dirs.insert(dir.clone()) {
                continue;
            }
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
                let name = entry.file_name().to_string_lossy().into_owned();
                if kind.is_dir() {
                    if depth < MAX_DEPTH && name != ".burrata-staging" {
                        stack.push((entry.path(), depth + 1));
                    }
                } else if kind.is_file() && is_retag_temp_name(&name) {
                    if found.len() >= MAX_TEMPS {
                        truncated = true;
                    } else {
                        found.insert(entry.path());
                    }
                }
            }
        }
    }
    (found, truncated)
}

fn journal_temp_paths(settings: &Settings) -> BTreeSet<PathBuf> {
    #[derive(Deserialize)]
    struct Journal {
        temporary_path: String,
    }
    let mut out = BTreeSet::new();
    if settings.music_directory.trim().is_empty() {
        return out;
    }
    let dir = Path::new(&settings.music_directory)
        .join(".burrata-staging")
        .join("analysis");
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        if entry.path().extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Ok(bytes) = std::fs::read(entry.path()) {
            if let Ok(journal) = serde_json::from_slice::<Journal>(&bytes) {
                out.insert(PathBuf::from(journal.temporary_path));
            }
        }
    }
    out
}

struct Classified {
    class: TempClass,
    track_id: Option<String>,
}

fn classify(
    path: &Path,
    by_hash: &HashMap<String, Vec<&LocalAsset>>,
    journals: &BTreeSet<PathBuf>,
    age: Duration,
) -> Result<Classified, String> {
    if journals.contains(path) || age < MIN_AGE {
        return Ok(Classified {
            class: TempClass::InFlight,
            track_id: None,
        });
    }
    let hash = hash_file(path)?;
    let Some(assets) = by_hash.get(&hash) else {
        return Ok(Classified {
            class: TempClass::Unmatched,
            track_id: None,
        });
    };
    let present = assets
        .iter()
        .find(|asset| std::fs::symlink_metadata(&asset.path).is_ok());
    // Some other copy must really be there: compare the file, not just its record.
    let verified_present = present.filter(|asset| {
        hash_file(Path::new(&asset.path)).is_ok_and(|h| h == hash) && Path::new(&asset.path) != path
    });
    if let Some(asset) = verified_present {
        return Ok(Classified {
            class: TempClass::MatchesPresentFile,
            track_id: Some(asset.recording_id.clone()),
        });
    }
    if present.is_none() {
        let asset = assets[0];
        return Ok(Classified {
            class: TempClass::MatchesMissingRecord,
            track_id: Some(asset.recording_id.clone()),
        });
    }
    // The recorded path exists but holds different bytes: this may be the only
    // copy of the recorded audio, so it is not redundant.
    Ok(Classified {
        class: TempClass::Unmatched,
        track_id: None,
    })
}

fn removable(class: &TempClass, include_unmatched: bool) -> bool {
    match class {
        TempClass::MatchesPresentFile | TempClass::MatchesMissingRecord => true,
        TempClass::Unmatched => include_unmatched,
        TempClass::InFlight => false,
    }
}

fn age_of(path: &Path, now: SystemTime) -> Option<(u64, Duration)> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    Some((meta.len(), now.duration_since(modified).unwrap_or_default()))
}

pub fn preview(
    store: &Store,
    include_unmatched: bool,
) -> Result<OrphanedRetagTempsPreview, String> {
    preview_at(store, include_unmatched, SystemTime::now())
}

pub fn preview_at(
    store: &Store,
    include_unmatched: bool,
    now: SystemTime,
) -> Result<OrphanedRetagTempsPreview, String> {
    let settings = store.settings()?;
    let assets = store.list_assets()?;
    let mut by_hash: HashMap<String, Vec<&LocalAsset>> = HashMap::new();
    for asset in &assets {
        if !asset.hash.is_empty() {
            by_hash.entry(asset.hash.clone()).or_default().push(asset);
        }
    }
    let journals = journal_temp_paths(&settings);
    let (temps, truncated) = find_temps(&scan_roots(&settings, &assets));
    let mut out = OrphanedRetagTempsPreview {
        scan_truncated: truncated,
        staging: staging_preview(store, &settings, include_unmatched, now),
        ..Default::default()
    };
    for path in temps {
        let Some((size, age)) = age_of(&path, now) else {
            continue;
        };
        let Ok(classified) = classify(&path, &by_hash, &journals, age) else {
            continue;
        };
        let can_remove = removable(&classified.class, include_unmatched);
        out.total_count += 1;
        out.total_bytes += size;
        match classified.class {
            TempClass::MatchesPresentFile => out.matches_present_file_count += 1,
            TempClass::MatchesMissingRecord => out.matches_missing_record_count += 1,
            TempClass::Unmatched => {
                out.unmatched_count += 1;
                out.unmatched_bytes += size;
            }
            TempClass::InFlight => out.in_flight_count += 1,
        }
        if can_remove {
            out.removable_count += 1;
            out.removable_bytes += size;
        }
        if out.items.len() < REPORT_ITEMS {
            out.items.push(OrphanedRetagTemp {
                name: path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                temp_path: path.to_string_lossy().into_owned(),
                size_bytes: size,
                age_days: age.as_secs() / 86_400,
                class: classified.class,
                removable: can_remove,
                matched_track_id: classified.track_id,
            });
        }
    }
    Ok(out)
}

/// Delete the copies `preview` marks removable, re-checking each one first.
pub fn remove(
    store: &Store,
    include_unmatched: bool,
) -> Result<RemoveOrphanedRetagTempsResult, String> {
    remove_at(store, include_unmatched, SystemTime::now())
}

pub fn remove_at(
    store: &Store,
    include_unmatched: bool,
    now: SystemTime,
) -> Result<RemoveOrphanedRetagTempsResult, String> {
    let settings = store.settings()?;
    let assets = store.list_assets()?;
    let mut by_hash: HashMap<String, Vec<&LocalAsset>> = HashMap::new();
    for asset in &assets {
        if !asset.hash.is_empty() {
            by_hash.entry(asset.hash.clone()).or_default().push(asset);
        }
    }
    let journals = journal_temp_paths(&settings);
    let (temps, _) = find_temps(&scan_roots(&settings, &assets));
    let mut result = RemoveOrphanedRetagTempsResult::default();
    for path in temps {
        let Some((size, age)) = age_of(&path, now) else {
            continue;
        };
        let ok = classify(&path, &by_hash, &journals, age)
            .map(|c| removable(&c.class, include_unmatched))
            .unwrap_or(false);
        if ok && std::fs::remove_file(&path).is_ok() {
            result.removed_count += 1;
            result.freed_bytes += size;
        } else {
            result.skipped_count += 1;
        }
    }
    staging_remove(store, &settings, include_unmatched, now, &mut result);
    Ok(result)
}

struct StagingDir {
    job_id: String,
    path: PathBuf,
    size: u64,
    age: Duration,
    state: Option<String>,
    in_flight: bool,
}

fn terminal(state: &str) -> bool {
    matches!(state, "completed" | "failed" | "cancelled" | "interrupted")
}

/// Plain job-id folders directly under `.burrata-staging` holding only regular files.
fn staging_dirs(store: &Store, settings: &Settings, now: SystemTime) -> Vec<StagingDir> {
    let mut out = Vec::new();
    if settings.music_directory.trim().is_empty() {
        return out;
    }
    let root = Path::new(&settings.music_directory).join(".burrata-staging");
    let states: HashMap<String, String> = store
        .list_jobs()
        .unwrap_or_default()
        .into_iter()
        .map(|job| (job.id, job.state))
        .collect();
    let Ok(entries) = std::fs::read_dir(&root) else {
        return out;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if !kind.is_dir() || kind.is_symlink() || uuid::Uuid::parse_str(&name).is_err() {
            continue;
        }
        let mut size = 0u64;
        let mut newest = SystemTime::UNIX_EPOCH;
        let mut plain = true;
        let mut unacknowledged = false;
        let Ok(files) = std::fs::read_dir(entry.path()) else {
            continue;
        };
        for file in files.flatten() {
            let Ok(meta) = std::fs::symlink_metadata(file.path()) else {
                plain = false;
                continue;
            };
            if !meta.is_file() {
                plain = false;
                continue;
            }
            let fname = file.file_name().to_string_lossy().into_owned();
            if fname == "publication.json" || fname.ends_with(".json") {
                unacknowledged = true;
            }
            size += meta.len();
            if let Ok(m) = meta.modified() {
                newest = newest.max(m);
            }
        }
        if !plain {
            continue;
        }
        let age = now.duration_since(newest).unwrap_or_default();
        let state = states.get(&name).cloned();
        let in_flight =
            unacknowledged || age < MIN_AGE || state.as_deref().is_some_and(|s| !terminal(s));
        out.push(StagingDir {
            job_id: name,
            path: entry.path(),
            size,
            age,
            state,
            in_flight,
        });
    }
    out.sort_by(|a, b| a.job_id.cmp(&b.job_id));
    out
}

fn staging_removable(dir: &StagingDir, include_unfinished: bool) -> bool {
    // An empty folder (left by a failed or cancelled job) holds nothing to lose.
    !dir.in_flight
        && (dir.size == 0 || dir.state.as_deref() == Some("completed") || include_unfinished)
}

/// Regular files older than `MIN_AGE` in the chapter source cache.
fn chapter_cache_files(settings: &Settings, now: SystemTime) -> Vec<(PathBuf, u64)> {
    if settings.music_directory.trim().is_empty() {
        return Vec::new();
    }
    let dir = Path::new(&settings.music_directory)
        .join(".burrata-staging")
        .join(".chapter-source-cache");
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let meta = std::fs::symlink_metadata(entry.path()).ok()?;
            let age = now
                .duration_since(meta.modified().ok()?)
                .unwrap_or_default();
            (meta.is_file() && age >= MIN_AGE).then(|| (entry.path(), meta.len()))
        })
        .collect()
}

fn staging_preview(
    store: &Store,
    settings: &Settings,
    include_unfinished: bool,
    now: SystemTime,
) -> StagingPreview {
    let mut out = StagingPreview::default();
    for (_, size) in chapter_cache_files(settings, now) {
        out.chapter_cache_count += 1;
        out.chapter_cache_bytes += size;
        out.removable_count += 1;
        out.removable_bytes += size;
    }
    for dir in staging_dirs(store, settings, now) {
        let can = staging_removable(&dir, include_unfinished);
        out.total_count += 1;
        out.total_bytes += dir.size;
        if dir.in_flight {
            out.in_flight_count += 1;
        } else if dir.state.as_deref() == Some("completed") {
            out.completed_job_count += 1;
            out.completed_job_bytes += dir.size;
        } else {
            out.unfinished_job_count += 1;
            out.unfinished_job_bytes += dir.size;
        }
        if can {
            out.removable_count += 1;
            out.removable_bytes += dir.size;
        }
        if out.items.len() < REPORT_ITEMS {
            out.items.push(StagingItem {
                job_id: dir.job_id,
                dir_path: dir.path.to_string_lossy().into_owned(),
                size_bytes: dir.size,
                age_days: dir.age.as_secs() / 86_400,
                job_state: dir.state,
                removable: can,
            });
        }
    }
    out
}

fn staging_remove(
    store: &Store,
    settings: &Settings,
    include_unfinished: bool,
    now: SystemTime,
    result: &mut RemoveOrphanedRetagTempsResult,
) {
    for (path, size) in chapter_cache_files(settings, now) {
        if std::fs::remove_file(path).is_ok() {
            result.chapter_cache_removed_count += 1;
            result.staging_freed_bytes += size;
        }
    }
    for dir in staging_dirs(store, settings, now) {
        if !staging_removable(&dir, include_unfinished) {
            result.skipped_count += 1;
            continue;
        }
        let mut ok = true;
        if let Ok(files) = std::fs::read_dir(&dir.path) {
            for file in files.flatten() {
                ok &= std::fs::remove_file(file.path()).is_ok();
            }
        }
        if ok && std::fs::remove_dir(&dir.path).is_ok() {
            result.staging_removed_count += 1;
            result.staging_freed_bytes += dir.size;
        } else {
            result.skipped_count += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Track;
    use std::fs;

    fn save(store: &Store, id: &str, path: &Path, bytes: &[u8]) {
        let track = Track {
            id: format!("local:{id}"),
            provider: "local".into(),
            provider_id: id.into(),
            artist: "A".into(),
            title: id.into(),
            ..Track::default()
        };
        store.save_track(&track).unwrap();
        store
            .save_asset(&LocalAsset {
                id: id.into(),
                recording_id: track.id.clone(),
                path: path.to_string_lossy().into_owned(),
                hash: hash_file_bytes(bytes),
                source_codec: "flac".into(),
                final_codec: "flac".into(),
                source_bitrate: None,
                final_bitrate: None,
                sample_rate: None,
                channels: None,
                bit_depth: None,
                duration_seconds: None,
                size_bytes: Some(bytes.len() as u64),
                bitrate_origin: None,
                processing: "fixture".into(),
                track,
            })
            .unwrap();
    }

    fn hash_file_bytes(bytes: &[u8]) -> String {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("h");
        fs::write(&p, bytes).unwrap();
        hash_file(&p).unwrap()
    }

    #[test]
    fn classifies_removes_only_redundant_old_copies_and_never_touches_library_files() {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("music");
        fs::create_dir_all(music.join(".burrata-staging/analysis")).unwrap();
        let store = crate::test_support::open_store(&dir.path().join("db.sqlite")).unwrap();
        store
            .save_settings(&Settings {
                music_directory: music.to_string_lossy().into_owned(),
                ..Settings::default()
            })
            .unwrap();
        let present = music.join("present.flac");
        fs::write(&present, b"present audio").unwrap();
        save(&store, "present", &present, b"present audio");
        let gone = music.join("gone.flac");
        save(&store, "gone", &gone, b"deleted audio");
        let dup = music.join(".burrata-retag-1.flac");
        let deleted_copy = music.join(".burrata-retag-2.flac");
        let unknown = music.join(".burrata-retag-3.flac");
        let journaled = music.join(".burrata-retag-4.flac");
        fs::write(&dup, b"present audio").unwrap();
        fs::write(&deleted_copy, b"deleted audio").unwrap();
        fs::write(&unknown, b"something else").unwrap();
        fs::write(&journaled, b"present audio").unwrap();
        fs::write(
            music.join(".burrata-staging/analysis/j.json"),
            format!(r#"{{"temporary_path":"{}"}}"#, journaled.display()),
        )
        .unwrap();
        let stale = music
            .join(".burrata-staging")
            .join(uuid::Uuid::new_v4().to_string());
        fs::create_dir_all(&stale).unwrap();
        fs::write(stale.join("source.flac"), b"staged").unwrap();

        let cache = music.join(".burrata-staging/.chapter-source-cache");
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("abc.opus"), b"cached source").unwrap();
        let later = SystemTime::now() + Duration::from_secs(3 * 86_400);
        // A fresh copy is left alone.
        let fresh = preview_at(&store, false, SystemTime::now()).unwrap();
        assert_eq!(fresh.removable_count, 0);
        assert_eq!(fresh.in_flight_count, 4);

        let preview = preview_at(&store, false, later).unwrap();
        assert_eq!(preview.total_count, 4);
        assert_eq!(preview.matches_present_file_count, 1);
        assert_eq!(preview.matches_missing_record_count, 1);
        assert_eq!(preview.unmatched_count, 1);
        assert_eq!(preview.in_flight_count, 1, "journaled copy");
        assert_eq!(preview.removable_count, 2);
        assert_eq!(preview.staging.total_count, 1);
        assert_eq!(preview.staging.chapter_cache_count, 1);
        assert_eq!(
            preview.staging.removable_count, 1,
            "only the cache; the unknown job needs opt-in"
        );

        let result = remove_at(&store, false, later).unwrap();
        assert_eq!(result.removed_count, 2);
        assert!(!dup.exists() && !deleted_copy.exists());
        assert!(unknown.exists() && journaled.exists() && present.exists());
        assert!(stale.join("source.flac").exists());
        assert!(!cache.join("abc.opus").exists());
        assert_eq!(result.staging_removed_count, 0);

        let result = remove_at(&store, true, later).unwrap();
        assert_eq!(result.removed_count, 1);
        assert_eq!(result.staging_removed_count, 1);
        assert!(!unknown.exists() && !stale.exists());
        assert!(journaled.exists() && present.exists());
    }

    #[test]
    fn a_copy_that_is_the_only_holder_of_the_recorded_audio_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("music");
        fs::create_dir_all(&music).unwrap();
        let store = crate::test_support::open_store(&dir.path().join("db.sqlite")).unwrap();
        store
            .save_settings(&Settings {
                music_directory: music.to_string_lossy().into_owned(),
                ..Settings::default()
            })
            .unwrap();
        // The recorded path exists but holds other bytes (edited outside Burrata).
        let recorded = music.join("a.flac");
        fs::write(&recorded, b"edited").unwrap();
        save(&store, "a", &recorded, b"original");
        let temp = music.join(".burrata-retag-9.flac");
        fs::write(&temp, b"original").unwrap();
        let later = SystemTime::now() + Duration::from_secs(3 * 86_400);
        assert_eq!(remove_at(&store, false, later).unwrap().removed_count, 0);
        assert!(temp.exists());
    }
}
