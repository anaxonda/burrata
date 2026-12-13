//! Opening a library file for playback. Most files are plain paths; a file in a folder granted through the
//! Android folder picker has the pseudo-path `saf://<folder>/<relative path>` and is opened through the host
//! (a descriptor from the content resolver), which also makes seeking work because the result is a `File`.

use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::{Arc, OnceLock};

/// Prefix of the library path of a file that has no filesystem path.
pub const SAF_SCHEME: &str = "saf://";

pub trait LocalSourceOpener: Send + Sync {
    /// Open the file recorded under this library path.
    fn open(&self, path: &str) -> io::Result<File>;
}

static OPENER: OnceLock<Arc<dyn LocalSourceOpener>> = OnceLock::new();

pub fn set_opener(opener: Arc<dyn LocalSourceOpener>) {
    let _ = OPENER.set(opener);
}

fn is_saf(path: &Path) -> bool {
    path.to_str().is_some_and(|p| p.starts_with(SAF_SCHEME))
}

/// Open a library file for reading.
pub fn open(path: &Path) -> io::Result<File> {
    if is_saf(path) {
        return match OPENER.get() {
            Some(opener) => opener.open(path.to_str().unwrap_or_default()),
            None => Err(io::Error::new(
                io::ErrorKind::NotFound,
                "no host can open this file",
            )),
        };
    }
    File::open(path)
}

/// Whether a library file can be read right now (a granted folder's file is opened and closed again).
pub fn is_file(path: &Path) -> bool {
    if is_saf(path) {
        return open(path).is_ok();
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
        // No opener installed in this test binary.
        assert!(!is_file(Path::new("saf://f1/Artist/a.flac")));
        assert_eq!(
            open(Path::new("saf://f1/a.flac")).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }
}
