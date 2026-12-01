use crate::models::Settings;
use crate::storage::Store;
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{LocalAsset, Track};
    use serde_json::json;

    fn sample_track(id: &str, artist: &str, title: &str) -> Track {
        Track {
            id: id.into(),
            provider: "local".into(),
            provider_id: id.into(),
            artist: artist.into(),
            title: title.into(),
            ..Track::default()
        }
    }

    fn save_test_asset(store: &Store, id: &str, path: &Path) {
        let track = sample_track(&format!("local:{id}"), "Artist", id);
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
}
