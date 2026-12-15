//! No-clobber publication for transfer receipts, handoffs and loose tracks.
//! Linux copies use anonymous files until verified. Never roll back by deleting
//! a final name, which could already belong to a different writer.
use crate::file_identity::hash_file;
use std::{
    fs::{self, File, Metadata},
    io::{self, Read, Seek},
    path::{Component, Path},
};

fn fail(e: io::Error) -> String {
    e.kind().to_string()
}

#[cfg(test)]
thread_local! {
    static DURING_HASH: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
    static FAIL_SYNC: std::cell::RefCell<Option<std::path::PathBuf>> = const { std::cell::RefCell::new(None) };
}
pub fn sync_dir(path: &Path) -> Result<(), String> {
    #[cfg(test)]
    if FAIL_SYNC.with(|p| p.borrow().as_deref() == Some(path)) {
        return Err("Injected directory sync failure".into());
    }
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
pub fn publish(input: impl Read, target: &Path, expected: &str) -> Result<bool, String> {
    publish_checked(input, target, expected, |_| Ok(()))
}

/// Persist ownership of the verified inode before it has a public name.
/// A failed checkpoint leaves no visible destination.
pub fn publish_checked(
    input: impl Read,
    target: &Path,
    expected: &str,
    checkpoint: impl FnOnce(Option<Seal>) -> Result<(), String>,
) -> Result<bool, String> {
    let parent = target.parent().ok_or("Missing publication directory")?;
    directory(parent, true)?;
    #[cfg(target_os = "linux")]
    {
        use std::os::{
            fd::AsRawFd,
            unix::{ffi::OsStrExt, fs::OpenOptionsExt},
        };
        let initial_parent = dir_id(parent)?;
        // No named partial to swap, sweep or leak on ENOSPC / process death.
        match File::options()
            .read(true)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_TMPFILE)
            .open(parent)
        {
            Ok(mut file) => {
                io::copy(&mut { input }, &mut file).map_err(fail)?;
                file.sync_all().map_err(fail)?;
                if handle_hash(&mut file)? != expected {
                    return Err("Copy failed content verification".into());
                }
                let src =
                    std::ffi::CString::new(format!("/proc/self/fd/{}", file.as_raw_fd())).unwrap();
                let pinned = File::open(parent).map_err(fail)?;
                if identity(&pinned.metadata().map_err(fail)?) != dir_id(parent)?
                    || dir_id(parent)? != initial_parent
                {
                    return Err("Publication directory changed".into());
                }
                let meta = file.metadata().map_err(fail)?;
                checkpoint(Some(Seal {
                    file: identity(&meta),
                    parent: initial_parent,
                    born: meta.created().ok(),
                }))?;
                let dst = std::ffi::CString::new(
                    target.file_name().ok_or("Missing filename")?.as_bytes(),
                )
                .map_err(|_| "Invalid target")?;
                // SAFETY: both C strings and the open file outlive linkat.
                if unsafe {
                    libc::linkat(
                        libc::AT_FDCWD,
                        src.as_ptr(),
                        pinned.as_raw_fd(),
                        dst.as_ptr(),
                        libc::AT_SYMLINK_FOLLOW,
                    )
                } != 0
                {
                    let e = io::Error::last_os_error();
                    return if e.kind() == io::ErrorKind::AlreadyExists {
                        Ok(false)
                    } else {
                        Err(fail(e))
                    };
                }
                pinned.sync_all().map_err(fail)?;
                if dir_id(parent)? != initial_parent
                    || identity(&regular(target)?.ok_or("Publication disappeared")?)
                        != identity(&file.metadata().map_err(fail)?)
                    || digest(target)? != expected
                {
                    return Err("Published file changed".into());
                }
                return Ok(true);
            }
            Err(e)
                if matches!(
                    e.raw_os_error(),
                    Some(libc::EOPNOTSUPP | libc::EINVAL | libc::EISDIR)
                ) => {}
            Err(e) => return Err(fail(e)),
        }
    }
    named_publish(input, target, expected, checkpoint)
}

fn named_publish(
    mut input: impl Read,
    target: &Path,
    expected: &str,
    checkpoint: impl FnOnce(Option<Seal>) -> Result<(), String>,
) -> Result<bool, String> {
    let parent = target.parent().ok_or("Missing publication directory")?;
    directory(parent, true)?;
    // A filesystem without anonymous files can retain a part on power loss.
    // Reserve a single slot per target. Never adopt or sweep a prior occupant.
    let name = target.file_name().ok_or("Missing filename")?;
    let slot = <sha2::Sha256 as sha2::Digest>::digest(name.as_encoded_bytes());
    let private = parent.join(format!(".burrata-copy-{slot:x}"));
    private_dir(&private)?;
    let tmp = private.join("copy.part");
    let mut file = File::create_new(&tmp).map_err(fail)?;
    if let Err(e) = io::copy(&mut input, &mut file)
        .and_then(|_| file.sync_all())
        .map_err(fail)
        .and_then(|_| handle_hash(&mut file))
        .and_then(|h| {
            if h == expected {
                Ok(())
            } else {
                Err("Invalid copy".into())
            }
        })
    {
        #[cfg(unix)]
        if regular(&tmp)?.is_some_and(|meta| {
            file.metadata()
                .is_ok_and(|m| identity(&m) == identity(&meta))
        }) {
            let _ = fs::remove_file(&tmp);
        }
        #[cfg(not(unix))]
        {
            let _ = fs::remove_file(&tmp);
        }
        let _ = fs::remove_dir(&private);
        return Err(e);
    }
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
    let part = seal(&tmp).ok();
    let renamed = std::cell::Cell::new(false);
    let result = (|| {
        checkpoint(part.as_ref().map(|s| s.linked_into(parent)).transpose()?)?;
        owned()?;
        match name_new(&tmp, target) {
            Ok(moved) => {
                renamed.set(moved);
                Ok(true)
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
            Err(e) => Err(fail(e)),
        }
    })();
    if matches!(result, Ok(true)) {
        sync_dir(parent)?;
    }
    // Where the copy was renamed into place (Android) there is no second name left to clean up.
    if !renamed.get() {
        owned()?;
        remove_staging_entry(&tmp, part.as_ref(), expected)?;
    }
    fs::remove_dir(&private).map_err(fail)?;
    sync_dir(parent)?;
    let published = result?;
    if published && digest(target)? != expected {
        return Err("Published file changed".into());
    }
    Ok(published)
}

pub fn copy(source: &Path, target: &Path, expected: &str) -> Result<bool, String> {
    regular(source)?.ok_or("Missing source")?;
    publish(File::open(source).map_err(fail)?, target, expected)
}

/// Give the verified copy its final name without replacing anything. Returns true when the copy itself was
/// renamed (so the staging name is gone). Android's SELinux policy denies hard links in app storage, so
/// there the final name is taken by renaming after a check that nothing occupies it.
fn name_new(tmp: &Path, target: &Path) -> io::Result<bool> {
    #[cfg(target_os = "android")]
    {
        match fs::symlink_metadata(target) {
            Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        fs::rename(tmp, target)?;
        Ok(true)
    }
    #[cfg(not(target_os = "android"))]
    {
        fs::hard_link(tmp, target).map(|()| false)
    }
}

fn private_dir(path: &Path) -> Result<(), String> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path).map_err(fail)
}

fn handle_hash(file: &mut File) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    file.rewind().map_err(fail)?;
    let mut sha = Sha256::new();
    io::copy(file, &mut sha).map_err(fail)?;
    Ok(format!("{:x}", sha.finalize()))
}

pub fn sync_tree(dir: &Path) -> Result<(), String> {
    directory(dir, false)?;
    for (depth, p) in dir.ancestors().enumerate() {
        match sync_dir(p) {
            Ok(()) => {}
            // Above the app's own storage (Android: /data/user/0, /data, /) directories cannot be opened;
            // everything the app owns has been synced by then.
            Err(e) if depth > 0 && e == "permission denied" => break,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Stable across rename. The birth timestamp guards against inode reuse on
/// filesystems which supply it. Bind the parent as well as the final name.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Seal {
    file: (u64, u64),
    parent: (u64, u64),
    born: Option<std::time::SystemTime>,
}

impl Seal {
    /// Expected identity of a hard link before that name is visible.
    pub fn linked_into(&self, directory: &Path) -> Result<Self, String> {
        Ok(Self {
            parent: dir_id(directory)?,
            ..self.clone()
        })
    }
    pub fn same_inode(&self, path: &Path) -> bool {
        seal(path).is_ok_and(|s| self.file == s.file && self.born == s.born)
    }
}

pub fn dir_id(path: &Path) -> Result<(u64, u64), String> {
    directory(path, false)?;
    #[cfg(unix)]
    return Ok(identity(&fs::symlink_metadata(path).map_err(fail)?));
    #[cfg(not(unix))]
    Err("Stable directory identity unavailable".into())
}

pub fn seal(path: &Path) -> Result<Seal, String> {
    let meta = regular(path)?.ok_or("Missing file")?;
    #[cfg(unix)]
    return Ok(Seal {
        file: identity(&meta),
        parent: dir_id(path.parent().unwrap())?,
        born: meta.created().ok(),
    });
    #[cfg(not(unix))]
    {
        let _ = meta;
        Err("Stable file identity unavailable".into())
    }
}

/// Remove a checked, disposable staging entry through its original parent.
/// A parent rename must never redirect acknowledgement to another tree.
pub fn remove_staging_entry(
    path: &Path,
    expected: Option<&Seal>,
    hash: &str,
) -> Result<(), String> {
    let parent = path.parent().ok_or("Missing staging parent")?;
    directory(parent, false)?;
    #[cfg(unix)]
    {
        use std::os::{fd::AsRawFd, unix::ffi::OsStrExt};
        let expected = expected.ok_or("Missing staging identity")?;
        let pinned = File::open(parent).map_err(fail)?;
        if identity(&pinned.metadata().map_err(fail)?) != expected.parent
            || digest(path)? != hash
            || seal(path)? != *expected
        {
            return Err("Staging entry changed before acknowledgement".into());
        }
        let name =
            std::ffi::CString::new(path.file_name().ok_or("Invalid staging entry")?.as_bytes())
                .map_err(|_| "Invalid name")?;
        // SAFETY: name is a single live C string, pinned stays open until sync.
        if unsafe { libc::unlinkat(pinned.as_raw_fd(), name.as_ptr(), 0) } != 0 {
            return Err(fail(io::Error::last_os_error()));
        }
        pinned.sync_all().map_err(fail)
    }
    #[cfg(not(unix))]
    {
        let _ = expected;
        if digest(path)? != hash {
            return Err("Staging entry changed".into());
        }
        fs::remove_file(path).map_err(fail)
    }
}

pub fn durable(path: &Path, hash: &str) -> Result<(), String> {
    let meta = regular(path)?.ok_or("Missing publication")?;
    let mut options = File::options();
    options.read(true);
    // Windows FlushFileBuffers needs a write-capable handle even when
    // the caller has no changes to write.
    #[cfg(windows)]
    options.write(true);
    let file = options.open(path).map_err(fail)?;
    file.sync_all().map_err(fail)?;
    sync_tree(path.parent().unwrap())?;
    let mut reopened = File::open(path).map_err(fail)?;
    #[cfg(test)]
    DURING_HASH.with(|hook| {
        if let Some(call) = hook.take() {
            call();
        }
    });
    if handle_hash(&mut reopened)? != hash {
        return Err("Durable file digest mismatch".into());
    }
    #[cfg(unix)]
    if [
        file.metadata().map_err(fail)?,
        reopened.metadata().map_err(fail)?,
        regular(path)?.ok_or("Missing survivor")?,
    ]
    .iter()
    .any(|m| identity(m) != identity(&meta))
    {
        return Err("Survivor identity changed".into());
    }
    #[cfg(not(unix))]
    let _ = meta;
    Ok(())
}

/// Persist this ticket *before* calling retire. A retry follows only the
/// captured inode, never a new occupant of the old name.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Retirement {
    pub path: std::path::PathBuf,
    pub hash: String,
    pub owner: Seal,
    nonce: uuid::Uuid,
}
impl Retirement {
    pub fn new(path: &Path, hash: &str, owner: Seal) -> Self {
        Self {
            path: path.into(),
            hash: hash.into(),
            owner,
            nonce: uuid::Uuid::new_v4(),
        }
    }
    pub fn quarantine(&self) -> std::path::PathBuf {
        self.path
            .with_file_name(format!(".burrata-retire-{}", self.nonce))
    }
    #[cfg(not(target_os = "linux"))]
    pub fn retire(&self, _: &Path, _: &str, _: &Seal) -> Result<(), String> {
        Err("Exclusive retirement unsupported on this filesystem".into())
    }
    #[cfg(target_os = "linux")]
    pub fn retire(&self, survivor: &Path, hash: &str, proof: &Seal) -> Result<(), String> {
        use std::os::unix::fs::MetadataExt;
        let parent = self.path.parent().ok_or("Missing parent")?;
        if dir_id(parent)? != self.owner.parent || proof.file == self.owner.file {
            return Err("Unsafe retirement root or alias".into());
        }
        let guard = lease(survivor)?;
        let verify = || {
            durable(survivor, hash)?;
            if seal(survivor)? != *proof
                || identity(&guard.metadata().map_err(fail)?) != proof.file
                || !leased(&guard)
            {
                return Err("Survivor changed".to_string());
            }
            Ok(())
        };
        verify()?;
        let private = self.quarantine();
        let captured = private.join("claimed");
        if !private.try_exists().map_err(fail)? {
            if regular(&self.path)?.is_none() {
                return sync_dir(parent);
            }
            private_dir(&private)?;
            sync_dir(parent)?;
        }
        directory(&private, false)?;
        use std::os::fd::AsRawFd;
        let origin = File::open(parent).map_err(fail)?;
        if identity(&origin.metadata().map_err(fail)?) != self.owner.parent {
            return Err("Source parent was replaced".into());
        }
        let pinned = File::open(&private).map_err(fail)?;
        let dir_meta = pinned.metadata().map_err(fail)?;
        if dir_meta.mode() & 0o077 != 0 || dir_meta.dev() != self.owner.parent.0 {
            return Err("Unsafe retirement directory".into());
        }
        if regular(&captured)?.is_none() && regular(&self.path)?.is_some() {
            if seal(&self.path)? != self.owner || digest(&self.path)? != self.hash {
                return Err("Original changed before claim".into());
            }
            rename_in(
                &origin,
                self.path.file_name().ok_or("Missing source name")?,
                &pinned,
                std::ffi::OsStr::new("claimed"),
            )?;
        }
        sync_dir(&private)?;
        sync_dir(parent)?;
        if regular(&captured)?.is_some() {
            let check = (|| {
                let mut original = lease(&captured)?;
                let meta = original.metadata().map_err(fail)?;
                if identity(&meta) != self.owner.file
                    || meta.created().ok() != self.owner.born
                    || meta.nlink() != 1
                    || handle_hash(&mut original)? != self.hash
                {
                    return Err("Captured file changed".to_string());
                }
                verify()?;
                if identity(&regular(&captured)?.ok_or("Missing captured file")?) != self.owner.file
                    || !leased(&original)
                {
                    return Err("Claim changed".into());
                }
                Ok(original)
            })();
            let _exclusive = match check {
                Ok(file) => file,
                Err(error) => {
                    let _ = rename_in(
                        &pinned,
                        std::ffi::OsStr::new("claimed"),
                        &origin,
                        self.path.file_name().ok_or("Missing source name")?,
                    );
                    sync_dir(parent)?;
                    sync_dir(&private)?;
                    return Err(error);
                }
            };
            if dir_id(&private)? != identity(&dir_meta)
                || dir_id(parent)? != self.owner.parent
                || seal(survivor)? != *proof
                || !leased(&guard)
                || !leased(&_exclusive)
            {
                return Err("Retirement directory or survivor changed".into());
            }
            // Resolve the final name against the held private directory,
            // even if a parent is moved between verification and unlink.
            // SAFETY: pinned is open and the literal is NUL terminated.
            if unsafe { libc::unlinkat(pinned.as_raw_fd(), c"claimed".as_ptr(), 0) } != 0 {
                return Err(fail(io::Error::last_os_error()));
            }
            pinned.sync_all().map_err(fail)?;
        }
        fs::remove_dir(&private).map_err(fail)?;
        sync_dir(parent)?;
        if regular(&self.path)?.is_some() {
            return Err("Source name reused".into());
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn lease(path: &Path) -> Result<File, String> {
    use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(fail)?;
    // A read lease refuses existing writers and blocks new writers. Request
    // SIGURG (ignored by default) rather than process-terminating SIGIO.
    // SAFETY: fcntl takes integer arguments for these operations on this fd.
    let fd = file.as_raw_fd();
    const F_SETSIG: libc::c_int = 10;
    if unsafe {
        libc::fcntl(fd, F_SETSIG, libc::SIGURG) < 0
            || libc::fcntl(fd, libc::F_SETLEASE, libc::F_RDLCK as libc::c_int) < 0
    } {
        return Err("Cannot exclude concurrent writers; retained for review".into());
    }
    Ok(file)
}
#[cfg(target_os = "linux")]
fn leased(file: &File) -> bool {
    use std::os::fd::AsRawFd;
    // SAFETY: F_GETLEASE reads only the open descriptor.
    unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETLEASE) == libc::F_RDLCK as libc::c_int }
}

#[cfg(target_os = "linux")]
fn rename_in(
    source: &File,
    from: &std::ffi::OsStr,
    destination: &File,
    to: &std::ffi::OsStr,
) -> Result<(), String> {
    use std::os::{fd::AsRawFd, unix::ffi::OsStrExt};
    let a = std::ffi::CString::new(from.as_bytes()).map_err(|_| "Invalid source")?;
    let b = std::ffi::CString::new(to.as_bytes()).map_err(|_| "Invalid claim")?;
    // SAFETY: both C strings remain live for the duration of the syscall.
    if unsafe {
        libc::renameat2(
            source.as_raw_fd(),
            a.as_ptr(),
            destination.as_raw_fd(),
            b.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    } != 0
    {
        return Err(fail(io::Error::last_os_error()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn durable_syncs_owned_file_without_changing_read_only_survivor() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("survivor");
        fs::write(&path, b"original audio").unwrap();
        let hash = digest(&path).unwrap();
        durable(&path, &hash).unwrap();
        assert_eq!(digest(&path).unwrap(), hash);

        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&path, permissions.clone()).unwrap();
        let result = durable(&path, &hash);
        let still_read_only = fs::metadata(&path).unwrap().permissions().readonly();
        permissions.set_readonly(false);
        fs::set_permissions(&path, permissions).unwrap();

        assert!(result.is_err());
        assert!(still_read_only);
        assert_eq!(digest(&path).unwrap(), hash);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn checkpoint_precedes_visibility_and_identifies_the_published_inode() {
        let dir = tempfile::tempdir().unwrap();
        let dst = dir.path().join("out");
        let hash = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(b"data"));
        assert!(publish_checked(&b"data"[..], &dst, &hash, |_| Err("disk full".into())).is_err());
        assert!(!dst.exists());
        let mut expected = None;
        assert!(publish_checked(&b"data"[..], &dst, &hash, |seal| {
            assert!(!dst.exists());
            expected = seal;
            Ok(())
        })
        .unwrap());
        assert_eq!(expected, Some(seal(&dst).unwrap()));
    }
    #[test]
    fn named_checkpoint_error_or_interruption_never_accumulates_parts() {
        let dir = tempfile::tempdir().unwrap();
        let dst = dir.path().join("out");
        let hash = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(b"data"));
        for _ in 0..3 {
            assert!(named_publish(&b"data"[..], &dst, &hash, |_| Err("disk full".into())).is_err());
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        }
        let interrupted = std::panic::catch_unwind(|| {
            let _ = named_publish(&b"data"[..], &dst, &hash, |_| panic!("interrupted"));
        });
        assert!(interrupted.is_err());
        let part = fs::read_dir(dir.path())
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path()
            .join("copy.part");
        fs::write(&part, b"edited").unwrap();
        for _ in 0..3 {
            assert!(named_publish(&b"data"[..], &dst, &hash, |_| Ok(())).is_err());
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
            assert_eq!(fs::read(&part).unwrap(), b"edited");
        }
    }
    #[test]
    fn failed_copy_never_leaves_a_partial() {
        struct Full(bool);
        impl Read for Full {
            fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
                if self.0 {
                    return Err(io::Error::from_raw_os_error(libc::ENOSPC));
                }
                out[0] = 1;
                self.0 = true;
                Ok(1)
            }
        }
        let dir = tempfile::tempdir().unwrap();
        for _ in 0..3 {
            assert!(publish(Full(false), &dir.path().join("out"), "ignored").is_err());
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        }
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn retirement_recovers_claim_and_refuses_writer_or_reused_name() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("source");
        let dst = dir.path().join("album/song");
        fs::create_dir(dst.parent().unwrap()).unwrap();
        fs::write(&src, b"audio").unwrap();
        fs::write(&dst, b"audio").unwrap();
        let proof = seal(&dst).unwrap();
        let hash = digest(&dst).unwrap();
        let ticket = Retirement::new(&src, &hash, seal(&src).unwrap());
        let writer = File::options().write(true).open(&src).unwrap();
        assert!(ticket.retire(&dst, &hash, &proof).is_err());
        assert_eq!(fs::read(&src).unwrap(), b"audio");
        drop(writer);
        let private = ticket.quarantine();
        let claimed = private.join("claimed");
        if !private.exists() {
            private_dir(&private).unwrap();
        }
        fs::rename(&src, &claimed).unwrap();
        fs::write(&claimed, b"edits").unwrap();
        fs::write(&src, b"reuse").unwrap();
        assert!(ticket.retire(&dst, &hash, &proof).is_err());
        assert_eq!(fs::read(&claimed).unwrap(), b"edits");
        assert_eq!(fs::read(&src).unwrap(), b"reuse");
        fs::rename(&src, dir.path().join("other")).unwrap();
        fs::write(&claimed, b"audio").unwrap();
        let recovered: Retirement =
            serde_json::from_str(&serde_json::to_string(&ticket).unwrap()).unwrap();
        for _ in 0..2 {
            recovered.retire(&dst, &hash, &proof).unwrap();
        }
        assert!(!private.exists());
        assert_eq!(fs::read(dst).unwrap(), b"audio");
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn source_edit_during_target_hash_is_never_retired() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        fs::write(&src, b"audio").unwrap();
        fs::write(&dst, b"audio").unwrap();
        let hash = digest(&dst).unwrap();
        let ticket = Retirement::new(&src, &hash, seal(&src).unwrap());
        let edited = src.clone();
        DURING_HASH
            .with(|h| h.replace(Some(Box::new(move || fs::write(edited, b"edits").unwrap()))));
        assert!(ticket.retire(&dst, &hash, &seal(&dst).unwrap()).is_err());
        assert_eq!(fs::read(src).unwrap(), b"edits");
        assert_eq!(fs::read(dst).unwrap(), b"audio");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn retirement_requires_every_survivor_ancestor_sync() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("original");
        let dst = dir.path().join("artist/album/target");
        fs::create_dir_all(dst.parent().unwrap()).unwrap();
        fs::write(&src, b"audio").unwrap();
        fs::write(&dst, b"audio").unwrap();
        let hash = digest(&src).unwrap();
        let ticket = Retirement::new(&src, &hash, seal(&src).unwrap());
        for ancestor in dst.parent().unwrap().ancestors() {
            FAIL_SYNC.with(|p| p.replace(Some(ancestor.to_owned())));
            assert!(ticket.retire(&dst, &hash, &seal(&dst).unwrap()).is_err());
            FAIL_SYNC.with(|p| p.replace(None));
            assert_eq!(fs::read(&src).unwrap(), b"audio");
            assert!(!ticket.quarantine().exists());
        }
    }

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
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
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
            let private = fs::read_dir(dir.path())?
                .flatten()
                .find(|e| e.path().is_dir())
                .unwrap()
                .path();
            let tmp = fs::read_dir(private)?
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
        assert!(named_publish(input, &target, &digest(&sentinel).unwrap(), |_| Ok(())).is_err());
        assert!(!target.exists());
        assert!(swapped.unwrap().is_symlink());
        assert_eq!(fs::read(sentinel).unwrap(), b"safe");
    }
}
