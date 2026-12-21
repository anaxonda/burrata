//! Ownership-marked verification transfers and conservative startup scavenging.
use crate::models::DownloadJob;
use std::{collections::HashSet, io::Write, path::Path};
const MARKER: &str = ".burrata-verification-owner.json";
const OWNER: &str = "burrata.staged-verification.v2";

pub fn create(parent: &Path, job_id: &str) -> Result<tempfile::TempDir, String> {
    let id = uuid::Uuid::parse_str(job_id).map_err(|_| "Invalid verification job identity")?;
    if id.to_string() != job_id {
        return Err("Invalid verification job identity".into());
    }
    let owned = tempfile::Builder::new()
        .prefix(&format!("verification-{job_id}-"))
        .tempdir_in(parent)
        .map_err(|_| "Cannot create verification staging directory")?;
    mark(owned.path(), job_id)?;
    Ok(owned)
}

pub fn mark(path: &Path, job_id: &str) -> Result<(), String> {
    let id = uuid::Uuid::parse_str(job_id).map_err(|_| "Invalid verification job identity")?;
    if id.to_string() != job_id {
        return Err("Invalid verification job identity".into());
    }
    let folder = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("Invalid verification staging directory")?;
    if !folder.starts_with(&format!("verification-{job_id}-")) {
        return Err("Verification directory does not match job identity".into());
    }
    let marker = serde_json::json!({"owner":OWNER,"jobId":job_id,"directory":folder});
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path.join(MARKER))
        .map_err(|_| "Cannot mark verification staging ownership")?;
    file.write_all(marker.to_string().as_bytes())
        .map_err(|_| "Cannot mark verification staging ownership")?;
    file.sync_all()
        .map_err(|_| "Cannot persist verification staging ownership")?;
    Ok(())
}

/// Old versions moved the only copy here, sometimes without writing the
/// receipt. Neither the marker nor a receipt proves a second copy exists.
pub fn legacy_inventory(music: &Path, id: &str) -> Result<Vec<std::path::PathBuf>, String> {
    let ids = HashSet::from([id]);
    Ok(legacy_inventories(music, &ids)?
        .remove(id)
        .unwrap_or_default())
}

/// [`legacy_inventory`] for many jobs from one pass over the staging folder: the sources held for each
/// job id (a job without any is absent from the map).
pub fn legacy_inventories(
    music: &Path,
    ids: &HashSet<&str>,
) -> Result<std::collections::HashMap<String, Vec<std::path::PathBuf>>, String> {
    let root = music.join(".burrata-staging");
    let mut found = std::collections::HashMap::<String, Vec<std::path::PathBuf>>::new();
    if ids.is_empty()
        || !root
            .try_exists()
            .map_err(|_| "Cannot inspect old staging")?
    {
        return Ok(found);
    }
    burrata_core::safe_copy::directory(&root, false)?;
    for entry in std::fs::read_dir(&root).map_err(|_| "Cannot inventory old downloads")? {
        let entry = entry.map_err(|_| "Cannot inspect old download")?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        // The folder of job `id` is named `id` or `verification-<id>-<suffix>`.
        let mut owners: Vec<&str> = Vec::new();
        if let Some(owner) = ids.get(name.as_ref()) {
            owners.push(*owner);
        }
        if let Some(rest) = name.strip_prefix("verification-") {
            for (dash, _) in rest.match_indices('-') {
                if let Some(owner) = ids.get(&rest[..dash]) {
                    owners.push(*owner);
                }
            }
        }
        if owners.is_empty() {
            continue;
        }
        let path = entry.path();
        burrata_core::safe_copy::directory(&path, false)?;
        let mut sources = Vec::new();
        for item in std::fs::read_dir(&path).map_err(|_| "Cannot inventory old transfer")? {
            let item = item.map_err(|_| "Cannot inspect old transfer")?;
            if item.file_name().to_string_lossy().starts_with("source.") {
                sources.push(item.path());
            }
        }
        for owner in owners {
            found
                .entry(owner.to_owned())
                .or_default()
                .extend(sources.iter().cloned());
        }
    }
    for paths in found.values_mut() {
        paths.sort();
    }
    Ok(found)
}

pub fn inventory_interrupted(
    store: &crate::Store,
    music: &Path,
    jobs: &[DownloadJob],
) -> Result<(), String> {
    if music.as_os_str().is_empty() {
        return Ok(());
    }
    let retryable: Vec<&DownloadJob> = jobs
        .iter()
        .filter(|job| crate::acquisition::can_retry(&job.state))
        .collect();
    if retryable.is_empty() {
        // Nothing can be resumed, so there is nothing to hold: skip the scan.
        return Ok(());
    }
    let ids: HashSet<&str> = retryable.iter().map(|job| job.id.as_str()).collect();
    let mut inventory = legacy_inventories(music, &ids)?;
    for job in retryable {
        let legacy = inventory.remove(&job.id).unwrap_or_default();
        if !legacy.is_empty() {
            let mut held = job.clone();
            held.state = "failed".into();
            held.error = Some(format!(
                "Unverified legacy transfer retained for review ({} entries in this job’s staging folders).",legacy.len()
            ));
            store.save_job(&held)?;
        }
    }

    Ok(())
}

pub fn cleanup_interrupted(music: &Path, jobs: &[DownloadJob]) -> Result<usize, String> {
    let root = music.join(".burrata-staging");
    let metadata = match std::fs::symlink_metadata(&root) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(_) => return Err("Cannot inspect verification staging root".into()),
    };
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Ok(0);
    }
    let music = music
        .canonicalize()
        .map_err(|_| "Cannot inspect music directory")?;
    let canonical_root = root
        .canonicalize()
        .map_err(|_| "Cannot inspect verification staging root")?;
    if canonical_root.parent() != Some(music.as_path()) {
        return Ok(0);
    }
    let eligible: HashSet<&str> = jobs
        .iter()
        .filter(|job| {
            ["interrupted", "failed", "cancelled", "completed"].contains(&job.state.as_str())
        })
        .map(|job| job.id.as_str())
        .collect();
    let mut removed = 0;
    for entry in
        std::fs::read_dir(&canonical_root).map_err(|_| "Cannot list verification staging")?
    {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            continue;
        }
        let Some(folder) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !folder.starts_with("verification-") {
            continue;
        }
        let marker_path = path.join(MARKER);
        let Ok(metadata) = std::fs::symlink_metadata(&marker_path) else {
            continue;
        };
        if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > 4096 {
            continue;
        }
        let Ok(bytes) = std::fs::read(&marker_path) else {
            continue;
        };
        let Ok(marker) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            continue;
        };
        let Some(job_id) = marker["jobId"].as_str() else {
            continue;
        };
        if marker["owner"] != OWNER || marker["directory"] != folder || !eligible.contains(job_id) {
            continue;
        }
        let Ok(id) = uuid::Uuid::parse_str(job_id) else {
            continue;
        };
        if id.to_string() != job_id || !folder.starts_with(&format!("verification-{job_id}-")) {
            continue;
        }
        if path.canonicalize().ok().as_deref().and_then(Path::parent)
            != Some(canonical_root.as_path())
        {
            continue;
        }
        // A marker proves ownership of itself only.
        if std::fs::read_dir(&path)
            .is_ok_and(|mut entries| entries.all(|e| e.is_ok_and(|e| e.path() == marker_path)))
        {
            std::fs::remove_file(marker_path).map_err(|_| "Cannot retire verification marker")?;
            if std::fs::remove_dir(&path).is_ok() {
                removed += 1;
            }
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inventory_without_retryable_jobs_skips_the_scan() {
        let tmp = tempfile::tempdir().unwrap();
        let store = crate::Store::open(
            &tmp.path().join("library.db"),
            std::sync::Arc::new(burrata_store::hooks::NoopStoreHooks),
        )
        .unwrap();
        // A music root that cannot be scanned is not even looked at.
        let missing = tmp.path().join("does").join("not").join("exist");
        assert!(inventory_interrupted(&store, &missing, &[]).is_ok());
    }

    #[test]
    fn one_pass_inventory_matches_the_per_job_inventory() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join(".burrata-staging");
        let (a, b, c) = (
            uuid::Uuid::new_v4().to_string(),
            uuid::Uuid::new_v4().to_string(),
            uuid::Uuid::new_v4().to_string(),
        );
        for name in [
            a.clone(),
            format!("verification-{a}-x"),
            format!("verification-{b}-y"),
        ] {
            let dir = root.join(&name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("source.flac"), b"only copy").unwrap();
            std::fs::write(dir.join("other.txt"), b"ignored").unwrap();
        }
        let ids: HashSet<&str> = [a.as_str(), b.as_str(), c.as_str()].into();
        let all = legacy_inventories(tmp.path(), &ids).unwrap();
        assert_eq!(all.get(&a).map(Vec::len), Some(2));
        assert_eq!(all.get(&b).map(Vec::len), Some(1));
        assert!(!all.contains_key(&c));
        for id in [&a, &b, &c] {
            assert_eq!(
                legacy_inventory(tmp.path(), id).unwrap(),
                all.get(id).cloned().unwrap_or_default()
            );
        }
    }

    #[test]
    fn legacy_only_transfers_survive_two_boots_with_or_without_receipts() {
        // Keep the on-disk fixture independent of the current writer.
        const LEGACY_MARKER: &str = "burrata.staged-verification.v1";
        assert_ne!(LEGACY_MARKER, OWNER);
        for receipt in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().join(".burrata-staging");
            let id = uuid::Uuid::new_v4().to_string();
            for name in [id.clone(), format!("verification-{id}-old")] {
                let dir = root.join(&name);
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(
                    dir.join(MARKER),
                    serde_json::json!({"owner":LEGACY_MARKER,"jobId":id,"directory":name})
                        .to_string(),
                )
                .unwrap();
                std::fs::write(dir.join("source.flac"), b"only copy").unwrap();
                if receipt {
                    std::fs::write(dir.join("source.flac.receipt"), b"weak").unwrap();
                }
            }
            for _ in 0..2 {
                assert_eq!(
                    cleanup_interrupted(tmp.path(), &[job(&id, "interrupted")]).unwrap(),
                    0
                );
                let found = legacy_inventory(tmp.path(), &id).unwrap();
                assert_eq!(found.len(), if receipt { 4 } else { 2 });
                for path in found.iter().filter(|p| p.extension().unwrap() == "flac") {
                    assert_eq!(std::fs::read(path).unwrap(), b"only copy");
                }
            }
        }
    }
    fn job(id: &str, state: &str) -> DownloadJob {
        serde_json::from_value(serde_json::json!({"id":id,"state":state,"track":crate::models::Track::default(),
            "candidate":crate::models::Candidate::default(),"progress":0,"error":null,"outputPath":null,
            "createdAt":"","outputProfile":"source"})).unwrap()
    }
    #[test]
    fn preserves_interrupted_audio_and_foreign_entries() {
        let music = tempfile::tempdir().unwrap();
        let root = music.path().join(".burrata-staging");
        std::fs::create_dir(&root).unwrap();
        let old_id = uuid::Uuid::new_v4().to_string();
        let active_id = uuid::Uuid::new_v4().to_string();
        let old = create(&root, &old_id).unwrap().keep();
        std::fs::write(old.join("transfer.flac"), b"synthetic").unwrap();
        let active = create(&root, &active_id).unwrap().keep();
        let unknown = create(&root, &uuid::Uuid::new_v4().to_string())
            .unwrap()
            .keep();
        let unmarked = root.join("verification-user-folder");
        std::fs::create_dir(&unmarked).unwrap();
        std::fs::write(unmarked.join("user.flac"), b"preserve").unwrap();
        let library = music.path().join("library.flac");
        std::fs::write(&library, b"preserve").unwrap();
        assert_eq!(
            cleanup_interrupted(
                music.path(),
                &[job(&old_id, "interrupted"), job(&active_id, "identifying")]
            )
            .unwrap(),
            0
        );
        assert_eq!(
            std::fs::read(old.join("transfer.flac")).unwrap(),
            b"synthetic"
        );
        assert!(active.exists());
        assert!(unknown.exists());
        assert!(unmarked.join("user.flac").exists());
        assert_eq!(std::fs::read(library).unwrap(), b"preserve");
    }
    #[cfg(unix)]
    #[test]
    fn does_not_follow_staging_or_marker_symlinks() {
        let music = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let root = music.path().join(".burrata-staging");
        std::os::unix::fs::symlink(outside.path(), &root).unwrap();
        assert_eq!(cleanup_interrupted(music.path(), &[]).unwrap(), 0);
        std::fs::remove_file(&root).unwrap();
        std::fs::create_dir(&root).unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        let path = create(&root, &id).unwrap().keep();
        let marker = path.join(MARKER);
        let copy = outside.path().join("marker.json");
        std::fs::copy(&marker, &copy).unwrap();
        std::fs::remove_file(&marker).unwrap();
        std::os::unix::fs::symlink(&copy, &marker).unwrap();
        assert_eq!(
            cleanup_interrupted(music.path(), &[job(&id, "interrupted")]).unwrap(),
            0
        );
        assert!(path.exists());
        assert!(copy.exists());
        // Even links inside a marked directory belong to the user.
        std::fs::remove_file(&marker).unwrap();
        std::fs::copy(&copy, &marker).unwrap();
        let preserved = outside.path().join("library.flac");
        std::fs::write(&preserved, b"preserve outside").unwrap();
        std::os::unix::fs::symlink(outside.path(), path.join("external-link")).unwrap();
        assert_eq!(
            cleanup_interrupted(music.path(), &[job(&id, "interrupted")]).unwrap(),
            0
        );
        assert_eq!(std::fs::read(preserved).unwrap(), b"preserve outside");
        assert!(copy.exists());
    }
}
