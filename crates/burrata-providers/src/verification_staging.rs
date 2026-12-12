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
    let root = music.join(".burrata-staging");
    let mut paths = Vec::new();
    if !root
        .try_exists()
        .map_err(|_| "Cannot inspect old staging")?
    {
        return Ok(paths);
    }
    burrata_core::safe_copy::directory(&root, false)?;
    for entry in std::fs::read_dir(&root).map_err(|_| "Cannot inventory old downloads")? {
        let entry = entry.map_err(|_| "Cannot inspect old download")?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name != id && !name.starts_with(&format!("verification-{id}-")) {
            continue;
        }
        let path = entry.path();
        burrata_core::safe_copy::directory(&path, false)?;
        for item in std::fs::read_dir(&path).map_err(|_| "Cannot inventory old transfer")? {
            let item = item.map_err(|_| "Cannot inspect old transfer")?;
            if item.file_name().to_string_lossy().starts_with("source.") {
                paths.push(item.path());
            }
        }
    }
    paths.sort();
    Ok(paths)
}

pub fn inventory_interrupted(
    store: &crate::Store,
    music: &Path,
    jobs: &[DownloadJob],
) -> Result<(), String> {
    if music.as_os_str().is_empty() {
        return Ok(());
    }
    for job in jobs {
        if !crate::acquisition::can_retry(&job.state) {
            continue;
        }
        let legacy = legacy_inventory(music, &job.id)?;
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
