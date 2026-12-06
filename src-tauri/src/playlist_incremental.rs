//! Session-local change journal and bounded metadata fingerprints for playlist sync.
//! TEMP objects never enter backups and invalidate automatically on a cold start.
use sha2::{Digest, Sha256};
use std::{fs, path::Path};

pub(crate) use burrata_store::playlist_incremental::{install, revisions, Cache, Revisions};

pub(crate) fn stamp_path(hash: &mut Sha256, path: &Path) {
    hash.update(path.to_string_lossy().as_bytes());
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            hash.update(metadata.len().to_le_bytes());
            hash.update(format!("{:?}:{:?}", metadata.modified(), metadata.created()).as_bytes());
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                hash.update(metadata.ctime().to_le_bytes());
                hash.update(metadata.ctime_nsec().to_le_bytes());
            }
        }
        Err(error) => hash.update(format!("{:?}", error.kind()).as_bytes()),
    }
}

/// Walk metadata only. Never read audio, playlist bodies, or immutable archives.
pub(crate) fn fingerprint(
    roots: &[std::path::PathBuf],
    archive_root: Option<&Path>,
) -> Result<String, String> {
    fn walk(
        hash: &mut Sha256,
        path: &Path,
        archive: Option<&Path>,
        depth: usize,
        count: &mut usize,
    ) -> Result<(), String> {
        if depth > 8 {
            return Ok(());
        }
        *count += 1;
        if *count > 100_000 {
            return Err("Playlist metadata scan exceeded its safety limit".into());
        }
        let Ok(metadata) = fs::symlink_metadata(path) else {
            stamp_path(hash, path);
            return Ok(());
        };
        let in_archive = archive.is_some_and(|archive| path.starts_with(archive));
        if in_archive
            && metadata.is_file()
            && archive
                .and_then(Path::parent)
                .is_some_and(|root| crate::playlist_files::is_legacy_burrata_playlist(path, root))
        {
            return Ok(());
        }
        // Immutable archive writes must not wake current playlist work. Still
        // discover user-authored files placed beside generated archives.
        if in_archive && metadata.is_dir() {
            hash.update(path.to_string_lossy().as_bytes());
        } else {
            stamp_path(hash, path);
        }
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Ok(());
        }
        let Ok(entries) = fs::read_dir(path) else {
            return Ok(());
        };
        let mut entries = entries
            .filter_map(Result::ok)
            .filter(|entry| {
                entry.file_type().is_ok_and(|kind| kind.is_dir())
                    || entry
                        .path()
                        .extension()
                        .and_then(|v| v.to_str())
                        .is_some_and(|v| {
                            v.eq_ignore_ascii_case("m3u") || v.eq_ignore_ascii_case("m3u8")
                        })
            })
            .take(100_001)
            .collect::<Vec<_>>();
        if entries.len() > 100_000 {
            return Err("Playlist metadata scan exceeded its safety limit".into());
        }
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let child = entry.path();
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            if kind.is_dir()
                || child.extension().and_then(|v| v.to_str()).is_some_and(|v| {
                    v.eq_ignore_ascii_case("m3u") || v.eq_ignore_ascii_case("m3u8")
                })
            {
                walk(hash, &child, archive, depth + 1, count)?;
            }
        }
        Ok(())
    }
    let mut hash = Sha256::new();
    let mut count = 0;
    let archive_root =
        archive_root.map(|path| fs::canonicalize(path).unwrap_or_else(|_| path.to_owned()));
    let mut roots = roots
        .iter()
        .map(|path| fs::canonicalize(path).unwrap_or_else(|_| path.clone()))
        .collect::<Vec<_>>();
    roots.sort_by_key(|path| path.components().count());
    let mut scanned = Vec::<std::path::PathBuf>::new();
    for root in roots {
        if scanned.iter().any(|parent| root.starts_with(parent)) {
            continue;
        }
        walk(&mut hash, &root, archive_root.as_deref(), 0, &mut count)?;
        scanned.push(root);
    }
    Ok(format!("{:x}", hash.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn metadata_fingerprint_ignores_generated_archives_but_detects_user_files() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("Playlists");
        let archive = root.join("Archives");
        let owner = archive
            .join("Personal")
            .join("00000000-0000-4000-8000-000000000000");
        fs::create_dir_all(&owner).unwrap();
        let generated = owner.join(format!("20261028000000-{}.m3u8", "a".repeat(64)));
        fs::write(&generated, b"original").unwrap();
        let before = fingerprint(&[root.clone()], Some(&archive)).unwrap();
        fs::write(&generated, b"changed archive body").unwrap();
        assert_eq!(
            fingerprint(&[root.clone()], Some(&archive)).unwrap(),
            before
        );
        let manual = archive.join("user-set.m3u8");
        fs::write(&manual, b"#EXTM3U\n").unwrap();
        let added = fingerprint(&[root.clone()], Some(&archive)).unwrap();
        assert_ne!(added, before);
        fs::write(&manual, b"#EXTM3U\nhttps://example.invalid/track\n").unwrap();
        assert_ne!(fingerprint(&[root], Some(&archive)).unwrap(), added);
    }
}
