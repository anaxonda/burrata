//! No-clobber publication for transfer receipts, handoffs and loose tracks.
//! A failure can leave a hidden temporary file. Never roll back by deleting
//! a final name, which could already belong to a different writer.
use crate::file_identity::hash_file;
use std::{
    fs::{self, File, Metadata},
    io::{self, Read},
    path::{Component, Path},
};

fn fail(e: io::Error) -> String {
    e.kind().to_string()
}

pub fn sync_dir(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    File::open(path)
        .and_then(|dir| dir.sync_all())
        .map_err(fail)?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Walk from the root and refuse symlinks even in an existing parent.
pub fn directory(path: &Path, create: bool) -> Result<(), String> {
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("Expected an absolute directory without traversal".into());
    }
    let mut current = std::path::PathBuf::new();
    for part in path.components() {
        current.push(part);
        if !matches!(part, Component::Normal(_)) {
            continue;
        }
        if create && !current.try_exists().map_err(fail)? {
            match fs::create_dir(&current) {
                Ok(()) => sync_dir(current.parent().unwrap())?,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(fail(e)),
            }
        }
        if !fs::symlink_metadata(&current).map_err(fail)?.is_dir() {
            return Err("Linked or invalid directory".into());
        }
    }
    Ok(())
}

pub fn regular(path: &Path) -> Result<Option<Metadata>, String> {
    directory(path.parent().ok_or("Missing parent")?, false)?;
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => Ok(Some(m)),
        Ok(_) => Err("Expected a regular file without links".into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(fail(e)),
    }
}

pub fn digest(path: &Path) -> Result<String, String> {
    regular(path)?.ok_or("Missing file")?;
    hash_file(path).map_err(|_| "Cannot verify file content".into())
}

#[cfg(unix)]
pub fn identity(meta: &Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}

/// False means the final name was already occupied. Write only via the
/// exclusively created handle and sync before linking into the namespace.
pub fn publish(mut input: impl Read, target: &Path, expected: &str) -> Result<bool, String> {
    let parent = target.parent().ok_or("Missing publication directory")?;
    directory(parent, true)?;
    let tmp = parent.join(format!(".burrata-{}.part", uuid::Uuid::new_v4()));
    let mut file = File::create_new(&tmp).map_err(fail)?;
    io::copy(&mut input, &mut file).map_err(fail)?;
    file.sync_all().map_err(fail)?;
    let owned = || -> Result<(), String> {
        let _current = regular(&tmp)?.ok_or("Temporary file disappeared")?;
        #[cfg(unix)]
        if identity(&_current) != identity(&file.metadata().map_err(fail)?) {
            return Err("Temporary file was replaced".into());
        }
        if digest(&tmp)? != expected {
            return Err("Copy failed content verification".into());
        }
        Ok(())
    };
    owned()?;
    let published = match fs::hard_link(&tmp, target) {
        Ok(()) => true,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => false,
        Err(e) => return Err(fail(e)),
    };
    sync_dir(parent)?;
    owned()?;
    fs::remove_file(&tmp).map_err(fail)?;
    sync_dir(parent)?;
    if published && digest(target)? != expected {
        return Err("Published file changed".into());
    }
    Ok(published)
}

pub fn copy(source: &Path, target: &Path, expected: &str) -> Result<bool, String> {
    regular(source)?.ok_or("Missing source")?;
    publish(File::open(source).map_err(fail)?, target, expected)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn collision_and_bad_bytes_never_publish_or_truncate() {
        let dir = tempfile::tempdir().unwrap();
        let dst = dir.path().join("final");
        fs::write(&dst, b"safe").unwrap();
        let hash = digest(&dst).unwrap();
        assert!(!publish(&b"safe"[..], &dst, &hash).unwrap());
        let other = dir.path().join("other");
        assert!(publish(&b"edit"[..], &other, &hash).is_err());
        assert!(!other.exists());
        assert_eq!(fs::read(dst).unwrap(), b"safe");
    }
    #[cfg(unix)]
    #[test]
    fn swapped_reservation_is_never_written_or_removed() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let sentinel = dir.path().join("sentinel");
        fs::write(&sentinel, b"safe").unwrap();
        let target = dir.path().join("final");
        let mut swapped = None;
        let reader = std::io::Cursor::new(b"safe").chain(io::empty());
        struct Swap<F>(F);
        impl<F: FnMut() -> io::Result<usize>> Read for Swap<F> {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                (self.0)()
            }
        }
        let input = Swap(|| {
            let tmp = fs::read_dir(dir.path())?
                .flatten()
                .find(|e| e.path().extension().is_some_and(|x| x == "part"))
                .unwrap()
                .path();
            fs::remove_file(&tmp)?;
            symlink(&sentinel, &tmp)?;
            swapped = Some(tmp);
            Ok(0)
        })
        .chain(reader);
        assert!(publish(input, &target, &digest(&sentinel).unwrap()).is_err());
        assert!(!target.exists());
        assert!(swapped.unwrap().is_symlink());
        assert_eq!(fs::read(sentinel).unwrap(), b"safe");
    }
}
