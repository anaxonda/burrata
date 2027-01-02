//! Opening a library file for playback. Most files are plain paths; a file in a folder granted through the
//! Android folder picker has the pseudo-path `saf://<folder>/<relative path>` and is opened through the host
//! (a descriptor from the content resolver), which also makes seeking work because the result is a `File`.

use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::{Arc, PoisonError, RwLock};

/// Prefix of the library path of a file that has no filesystem path.
pub const SAF_SCHEME: &str = "saf://";

/// Prefix of the library path of a file a restore could not find on this device (`burrata-missing://<asset id>`).
pub const MISSING_SCHEME: &str = "burrata-missing://";

pub trait LocalSourceOpener: Send + Sync {
    /// Open the file recorded under this library path.
    fn open(&self, path: &str) -> io::Result<File>;
}

/// Replaced when a host in the same process starts again.
static OPENER: RwLock<Option<Arc<dyn LocalSourceOpener>>> = RwLock::new(None);

pub fn set_opener(opener: Arc<dyn LocalSourceOpener>) {
    *OPENER.write().unwrap_or_else(PoisonError::into_inner) = Some(opener);
}

pub fn is_saf(path: &Path) -> bool {
    path.to_str().is_some_and(|p| p.starts_with(SAF_SCHEME))
}

/// Open a library file for reading.
pub fn open(path: &Path) -> io::Result<File> {
    if is_saf(path) {
        let opener = OPENER
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        return match opener {
            Some(opener) => opener.open(path.to_str().unwrap_or_default()),
            None => Err(io::Error::new(
                io::ErrorKind::NotFound,
                "no host can open this file",
            )),
        };
    }
    File::open(path)
}

/// Open a `saf://` file so a child process (ffmpeg) can read it too: the descriptor is made inheritable and the
/// returned input (`fd:N`, ffmpeg's descriptor protocol) names it in the child. Re-opening `/proc/self/fd/N` is
/// not an option: that is a fresh open of the document's real path, which the system refuses to an app that only
/// holds a folder grant. Keep the `File` alive until the child has exited.
#[cfg(unix)]
pub fn open_for_child(path: &Path) -> io::Result<(File, std::path::PathBuf)> {
    use std::os::fd::AsRawFd;
    let file = open(path)?;
    let fd = file.as_raw_fd();
    // SAFETY: plain fcntl on a descriptor this function owns.
    unsafe { libc::fcntl(fd, libc::F_SETFD, 0) };
    Ok((file, std::path::PathBuf::from(format!("fd:{fd}"))))
}

/// The descriptor number of a child-process input made by `open_for_child` (`fd:N`).
pub fn fd_input(path: &Path) -> Option<u32> {
    path.to_str()?.strip_prefix("fd:")?.parse().ok()
}

/// Whether a child-process input names an inherited descriptor (see `open_for_child`).
pub fn is_fd_input(path: &Path) -> bool {
    fd_input(path).is_some()
}

/// Add a local input to an ffmpeg/ffprobe command line. An inherited descriptor is passed the way ffmpeg's `fd`
/// protocol wants it (`-fd N` before the URL `fd:`); anything else is the path itself. `flag` is `Some("-i")`
/// for ffmpeg and `None` for ffprobe's positional input.
pub fn push_child_input(args: &mut Vec<std::ffi::OsString>, flag: Option<&str>, path: &Path) {
    if let Some(fd) = fd_input(path) {
        args.push("-fd".into());
        args.push(fd.to_string().into());
    }
    if let Some(flag) = flag {
        args.push(flag.into());
    }
    if is_fd_input(path) {
        args.push("fd:".into());
    } else {
        args.push(path.as_os_str().to_owned());
    }
}

/// The `-protocol_whitelist` for a local-file ffprobe/ffmpeg input: plain files, plus ffmpeg's `fd` protocol
/// when the input is an inherited descriptor.
pub fn local_input_protocols(path: &Path) -> &'static str {
    if is_fd_input(path) {
        "file,fd"
    } else {
        "file"
    }
}

/// A temporary copy of a `saf://` file for jobs that insist on a verified filesystem path (loudness and
/// analysis check the path, its seal and its hash). The copy keeps the original extension and is removed on drop.
pub struct Staged {
    path: std::path::PathBuf,
}

static STAGED: std::sync::Mutex<Vec<(std::path::PathBuf, std::path::PathBuf)>> =
    std::sync::Mutex::new(Vec::new());

/// The `saf://` path a staged copy was made from.
pub fn staged_origin(path: &Path) -> Option<std::path::PathBuf> {
    let staged = STAGED.lock().unwrap_or_else(|e| e.into_inner());
    staged
        .iter()
        .find(|(copy, _)| copy == path)
        .map(|(_, origin)| origin.clone())
}

impl Staged {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        STAGED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(copy, _)| copy != &self.path);
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Copy a `saf://` file into the temporary directory. Plain paths need no staging (`None`).
pub fn stage(path: &Path) -> io::Result<Option<Staged>> {
    if !is_saf(path) {
        return Ok(None);
    }
    let mut source = open(path)?;
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| e.len() <= 8 && e.chars().all(|c| c.is_ascii_alphanumeric()));
    let mut name = format!(
        "burrata-saf-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    );
    if let Some(extension) = extension {
        name.push('.');
        name.push_str(extension);
    }
    // Match consumers that require an already canonical plain path, including the Windows path prefix.
    let target = std::fs::canonicalize(std::env::temp_dir())?.join(name);
    let mut out = File::create(&target)?;
    if let Err(error) = io::copy(&mut source, &mut out) {
        drop(out);
        let _ = std::fs::remove_file(&target);
        return Err(error);
    }
    STAGED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((target.clone(), path.to_path_buf()));
    Ok(Some(Staged { path: target }))
}

/// Whether a library file can be read right now (a granted folder's file is opened and closed again).
pub fn is_file(path: &Path) -> bool {
    if is_saf(path) {
        return open(path).is_ok();
    }
    path.is_file()
}

static MISSING: std::sync::Mutex<Option<std::collections::HashSet<String>>> =
    std::sync::Mutex::new(None);

/// Record the outcome of a host check of a granted folder's file (done outside any database lock).
pub fn set_saf_missing(path: &str, missing: bool) {
    let mut guard = MISSING.lock().unwrap_or_else(|e| e.into_inner());
    let set = guard.get_or_insert_with(Default::default);
    if missing {
        set.insert(path.to_owned());
    } else {
        set.remove(path);
    }
}

/// Availability for code that holds a database lock. Opening a granted folder's file resolves the document
/// through the library store (which would wait for that same lock), so this only consults the outcome of the
/// last host check (`set_saf_missing`, refreshed outside the lock) and never calls the host itself.
pub fn is_file_without_host(path: &Path) -> bool {
    if is_saf(path) {
        let guard = MISSING.lock().unwrap_or_else(|e| e.into_inner());
        return !path
            .to_str()
            .is_some_and(|p| guard.as_ref().is_some_and(|set| set.contains(p)));
    }
    path.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_paths_use_the_file_system_and_saf_paths_need_a_host() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.bin");
        std::fs::write(&file, b"x").unwrap();
        assert!(is_file(&file));
        assert!(open(&file).is_ok());
        assert!(!is_file(&dir.path().join("missing")));
        // The saf case lives in the descriptor test below: both tests share the process-wide opener, so only
        // one of them may assume it is absent.
    }

    #[cfg(unix)]
    #[test]
    fn a_child_process_reads_a_saf_file_through_the_inherited_descriptor() {
        struct One(std::path::PathBuf);
        impl LocalSourceOpener for One {
            fn open(&self, _path: &str) -> io::Result<File> {
                File::open(&self.0)
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("doc.bin");
        std::fs::write(&file, b"hello saf").unwrap();
        // Without a host a saf path cannot be opened (this test owns the process-wide opener).
        assert_eq!(
            open(Path::new("saf://f1/a.flac")).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert!(!is_file(Path::new("saf://f1/Artist/a.flac")));
        set_opener(Arc::new(One(file)));
        let (keep, fd_path) = open_for_child(Path::new("saf://f1/doc.bin")).unwrap();
        // The input is ffmpeg's descriptor protocol, and the child reads the inherited descriptor itself.
        let fd = fd_input(&fd_path).expect("an fd: input");
        assert!(is_fd_input(&fd_path));
        assert_eq!(local_input_protocols(&fd_path), "file,fd");
        assert_eq!(local_input_protocols(Path::new("/music/a.flac")), "file");
        let mut args = Vec::new();
        push_child_input(&mut args, Some("-i"), &fd_path);
        let args: Vec<String> = args
            .into_iter()
            .map(|a: std::ffi::OsString| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args, ["-fd", fd.to_string().as_str(), "-i", "fd:"]);
        let output = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("cat <&{fd}"))
            .output()
            .unwrap();
        drop(keep);
        assert_eq!(output.stdout, b"hello saf");
        // A staged copy keeps the extension and disappears with its guard.
        let staged = stage(Path::new("saf://f1/doc.bin")).unwrap().unwrap();
        let copy = staged.path().to_path_buf();
        assert_eq!(std::fs::read(&copy).unwrap(), b"hello saf");
        assert_eq!(
            staged_origin(&copy).as_deref(),
            Some(Path::new("saf://f1/doc.bin"))
        );
        drop(staged);
        assert!(!copy.exists());
    }

    #[test]
    fn lock_holding_callers_can_check_a_saf_path_without_a_host() {
        assert!(is_file_without_host(Path::new("saf://folder/a/b.wav")));
        set_saf_missing("saf://folder/a/b.wav", true);
        assert!(!is_file_without_host(Path::new("saf://folder/a/b.wav")));
        set_saf_missing("saf://folder/a/b.wav", false);
        assert!(is_file_without_host(Path::new("saf://folder/a/b.wav")));
        assert!(!is_file_without_host(Path::new("/definitely/not/here.wav")));
    }
}
