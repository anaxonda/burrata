//! "Share on Soulseek": the files a user chose to share are exposed to slskd as a
//! folder of hard links (`<music>/.burrata-share`), never as the library itself.
//! That keeps downloads in progress, staging and hidden files out of the share,
//! costs no extra disk space, and means turning sharing off only unlinks names.
//!
//! The library file stays the single copy. A retag replaces the library file by
//! atomic rename, which leaves the old hard link pointing at the old bytes, so
//! `sync_share_farm` re-links any entry whose inode no longer matches.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf},
};

/// Where the links live, inside the music folder so both are on one filesystem.
pub const SHARE_FOLDER: &str = ".burrata-share";

pub fn farm_path(music_directory: &Path) -> PathBuf {
    music_directory.join(SHARE_FOLDER)
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ShareSync {
    pub linked: usize,
    pub relinked: usize,
    pub unchanged: usize,
    pub removed: usize,
    pub skipped: Vec<String>,
}

fn safe_relative(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

#[cfg(unix)]
fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}
#[cfg(not(unix))]
fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    a.len() == b.len() && a.modified().ok() == b.modified().ok()
}

fn link_error(error: std::io::Error) -> String {
    // EXDEV: the share folder and the library are on different filesystems.
    if error.raw_os_error() == Some(18) {
        "Cannot share from this library: hard links need the library and its share folder on the same filesystem".into()
    } else {
        format!("Cannot link a shared file: {error}")
    }
}

fn collect_files(dir: &Path, root: &Path, out: &mut BTreeSet<PathBuf>) -> Result<(), String> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("Cannot read the share folder: {error}")),
    };
    for entry in entries {
        let entry = entry.map_err(|e| format!("Cannot read the share folder: {e}"))?;
        let meta = fs::symlink_metadata(entry.path()).map_err(|e| e.to_string())?;
        if meta.is_dir() {
            collect_files(&entry.path(), root, out)?;
        } else if let Ok(relative) = entry.path().strip_prefix(root) {
            out.insert(relative.to_path_buf());
        }
    }
    Ok(())
}

fn prune_empty_dirs(dir: &Path, root: &Path) {
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            if fs::symlink_metadata(entry.path()).is_ok_and(|m| m.is_dir()) {
                prune_empty_dirs(&entry.path(), root);
            }
        }
    }
    if dir != root {
        let _ = fs::remove_dir(dir);
    }
}

fn ensure_farm(farm: &Path) -> Result<(), String> {
    match fs::symlink_metadata(farm) {
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err("The share folder is not a plain folder".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(farm).map_err(|e| format!("Cannot create the share folder: {e}"))
        }
        Err(error) => Err(format!("Cannot inspect the share folder: {error}")),
    }
}

/// Make `farm` hold exactly one hard link per wanted `(source file, relative name)`.
/// Library files are only read; the only thing ever deleted is a name inside `farm`.
pub fn sync_share_farm(farm: &Path, wanted: &[(PathBuf, PathBuf)]) -> Result<ShareSync, String> {
    ensure_farm(farm)?;
    let mut report = ShareSync::default();
    let mut keep = BTreeMap::new();
    for (source, relative) in wanted {
        if !safe_relative(relative) {
            report
                .skipped
                .push(format!("{}: unsafe name", relative.display()));
            continue;
        }
        keep.insert(relative.clone(), source.clone());
    }
    for (relative, source) in &keep {
        let Ok(source_meta) = fs::symlink_metadata(source) else {
            report
                .skipped
                .push(format!("{}: file is missing", relative.display()));
            continue;
        };
        if !source_meta.is_file() {
            report
                .skipped
                .push(format!("{}: not a regular file", relative.display()));
            continue;
        }
        let link = farm.join(relative);
        match fs::symlink_metadata(&link) {
            Ok(existing) if existing.is_file() && same_file(&existing, &source_meta) => {
                report.unchanged += 1;
                continue;
            }
            Ok(existing) if existing.is_file() => {
                fs::remove_file(&link).map_err(|e| format!("Cannot replace a shared file: {e}"))?;
                report.relinked += 1;
            }
            Ok(_) => {
                report
                    .skipped
                    .push(format!("{}: name is taken by a folder", relative.display()));
                continue;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => report.linked += 1,
            Err(error) => return Err(format!("Cannot inspect the share folder: {error}")),
        }
        if let Some(parent) = link.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("Cannot create a share folder: {e}"))?;
        }
        fs::hard_link(source, &link).map_err(link_error)?;
    }
    let mut present = BTreeSet::new();
    collect_files(farm, farm, &mut present)?;
    for relative in present {
        if !keep.contains_key(&relative) {
            fs::remove_file(farm.join(&relative))
                .map_err(|e| format!("Cannot unlink a shared file: {e}"))?;
            report.removed += 1;
        }
    }
    prune_empty_dirs(farm, farm);
    Ok(report)
}

/// Stop sharing: delete the farm. Only hard-link names are removed, so every library file stays.
pub fn remove_share_farm(farm: &Path) -> Result<usize, String> {
    match fs::symlink_metadata(farm) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(format!("Cannot inspect the share folder: {error}")),
        Ok(meta) if !meta.is_dir() => return Err("The share folder is not a plain folder".into()),
        Ok(_) => {}
    }
    let mut present = BTreeSet::new();
    collect_files(farm, farm, &mut present)?;
    for relative in &present {
        fs::remove_file(farm.join(relative))
            .map_err(|e| format!("Cannot unlink a shared file: {e}"))?;
    }
    prune_empty_dirs(farm, farm);
    let _ = fs::remove_dir(farm);
    Ok(present.len())
}

/// The name a library file gets inside the farm: its path under the music folder,
/// or (for a file kept elsewhere) its file name behind the asset id.
pub fn share_name(music_directory: &Path, asset_id: &str, path: &Path) -> Option<PathBuf> {
    if let Ok(relative) = path.strip_prefix(music_directory) {
        let hidden = relative.components().any(|part| {
            part.as_os_str()
                .to_str()
                .is_some_and(|name| name.starts_with('.'))
        });
        return (!hidden && safe_relative(relative)).then(|| relative.to_path_buf());
    }
    let name = path.file_name()?;
    Some(PathBuf::from(format!("external-{asset_id}")).join(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn inode(path: &Path) -> u64 {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(path).unwrap().ino()
    }

    fn library() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("music");
        fs::create_dir_all(music.join("Artist/Album")).unwrap();
        fs::write(music.join("Artist/Album/01.flac"), b"one").unwrap();
        fs::write(music.join("Artist/Album/02.flac"), b"two").unwrap();
        let farm = farm_path(&music);
        (dir, music, farm)
    }

    #[cfg(unix)]
    #[test]
    fn links_share_the_library_file_and_cost_no_second_copy() {
        let (_dir, music, farm) = library();
        let source = music.join("Artist/Album/01.flac");
        let report =
            sync_share_farm(&farm, &[(source.clone(), "Artist/Album/01.flac".into())]).unwrap();
        assert_eq!((report.linked, report.removed), (1, 0));
        assert_eq!(inode(&source), inode(&farm.join("Artist/Album/01.flac")));
        // Syncing again changes nothing.
        let again = sync_share_farm(&farm, &[(source, "Artist/Album/01.flac".into())]).unwrap();
        assert_eq!((again.linked, again.relinked, again.unchanged), (0, 0, 1));
    }

    #[cfg(unix)]
    #[test]
    fn a_retag_that_replaces_the_library_file_is_relinked() {
        let (_dir, music, farm) = library();
        let source = music.join("Artist/Album/01.flac");
        let wanted = vec![(source.clone(), PathBuf::from("Artist/Album/01.flac"))];
        sync_share_farm(&farm, &wanted).unwrap();
        // The retag path writes a staged copy and renames it over the library file.
        let staged = music.join(".burrata-retag-x.flac");
        fs::write(&staged, b"retagged").unwrap();
        fs::rename(&staged, &source).unwrap();
        assert_ne!(
            inode(&source),
            inode(&farm.join("Artist/Album/01.flac")),
            "stale link"
        );
        let report = sync_share_farm(&farm, &wanted).unwrap();
        assert_eq!(report.relinked, 1);
        assert_eq!(inode(&source), inode(&farm.join("Artist/Album/01.flac")));
        assert_eq!(
            fs::read(farm.join("Artist/Album/01.flac")).unwrap(),
            b"retagged"
        );
    }

    #[test]
    fn unchosen_items_are_unlinked_and_the_library_keeps_its_files() {
        let (_dir, music, farm) = library();
        let one = music.join("Artist/Album/01.flac");
        let two = music.join("Artist/Album/02.flac");
        sync_share_farm(
            &farm,
            &[
                (one.clone(), "Artist/Album/01.flac".into()),
                (two.clone(), "Artist/Album/02.flac".into()),
            ],
        )
        .unwrap();
        let report =
            sync_share_farm(&farm, &[(one.clone(), "Artist/Album/01.flac".into())]).unwrap();
        assert_eq!(report.removed, 1);
        assert!(!farm.join("Artist/Album/02.flac").exists());
        assert_eq!(fs::read(&two).unwrap(), b"two");
        assert_eq!(remove_share_farm(&farm).unwrap(), 1);
        assert!(!farm.exists());
        assert_eq!(fs::read(&one).unwrap(), b"one");
        assert_eq!(remove_share_farm(&farm).unwrap(), 0);
    }

    #[test]
    fn unsafe_names_missing_files_and_a_symlinked_farm_are_refused() {
        let (_dir, music, farm) = library();
        let one = music.join("Artist/Album/01.flac");
        let report = sync_share_farm(
            &farm,
            &[
                (one.clone(), "../escape.flac".into()),
                (one.clone(), "/abs.flac".into()),
                (music.join("gone.flac"), "gone.flac".into()),
            ],
        )
        .unwrap();
        assert_eq!(report.skipped.len(), 3, "{report:?}");
        assert!(!music.join("escape.flac").exists());
        remove_share_farm(&farm).unwrap();
        #[cfg(unix)]
        {
            let elsewhere = music.join("elsewhere");
            fs::create_dir_all(&elsewhere).unwrap();
            std::os::unix::fs::symlink(&elsewhere, &farm).unwrap();
            assert!(sync_share_farm(&farm, &[]).is_err());
            assert!(remove_share_farm(&farm).is_err());
        }
    }

    #[test]
    fn share_names_keep_the_library_layout_and_hide_staging() {
        let music = Path::new("/music");
        assert_eq!(
            share_name(music, "a1", Path::new("/music/Artist/Album/01.flac")),
            Some(PathBuf::from("Artist/Album/01.flac"))
        );
        assert_eq!(
            share_name(music, "a1", Path::new("/music/.burrata-staging/job/x.flac")),
            None
        );
        assert_eq!(
            share_name(music, "a1", Path::new("/other/x.flac")),
            Some(PathBuf::from("external-a1/x.flac"))
        );
    }
}
