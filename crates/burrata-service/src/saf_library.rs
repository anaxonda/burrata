//! Library folders the user granted through the Android Storage Access Framework (a persisted tree grant, no
//! file paths). The host (the Android shell) lists the audio documents under a granted folder; the shared code
//! only ever sees opaque document locators, a readable name and a relative path, never a filesystem path.

use std::sync::{Arc, OnceLock};

/// A folder the user granted. `id` is stable for the life of the grant; `label` is the readable name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafFolder {
    pub id: String,
    pub label: String,
}

/// One audio document found under a granted folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafAudio {
    /// Opaque document locator (a content URI) used to open the file later.
    pub locator: String,
    /// Path below the granted folder, `/`-separated (`Artist/Album/01 Song.flac`).
    pub relative_path: String,
    pub size: u64,
    pub modified_ms: i64,
    pub mime: String,
}

pub trait SafLibraryHost: Send + Sync {
    fn folders(&self) -> Result<Vec<SafFolder>, String>;
    /// Walk a granted folder and return its audio documents (bounded by the host).
    fn scan(&self, folder_id: &str) -> Result<Vec<SafAudio>, String>;
    /// Release the grant. Library records made from the folder are never deleted by this.
    fn remove(&self, folder_id: &str) -> Result<(), String>;
}

static HOST: OnceLock<Arc<dyn SafLibraryHost>> = OnceLock::new();

pub fn host() -> Option<Arc<dyn SafLibraryHost>> {
    HOST.get().cloned()
}

pub fn set_host(host: Arc<dyn SafLibraryHost>) {
    let _ = HOST.set(host);
}

/// Audio file extensions the host treats as music when a document reports a generic mime type.
pub const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "flac", "ogg", "oga", "opus", "m4a", "aac", "wav", "aiff", "aif", "wma", "alac", "ape",
    "wv",
];

/// Parse the host's tab-separated listing (`locator\tsize\tmodifiedMs\tmime\trelativePath` per line).
pub fn parse_listing(text: &str) -> Vec<SafAudio> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(5, '\t');
            let locator = parts.next()?.to_owned();
            let size = parts.next()?.parse().ok()?;
            let modified_ms = parts.next()?.parse().ok()?;
            let mime = parts.next()?.to_owned();
            let relative_path = parts.next()?.to_owned();
            if locator.is_empty()
                || relative_path.is_empty()
                || relative_path.split('/').any(|p| p == ".." || p == ".")
            {
                return None;
            }
            Some(SafAudio {
                locator,
                relative_path,
                size,
                modified_ms,
                mime,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_lines_become_documents_and_unsafe_paths_are_dropped() {
        let text = "content://x/doc1\t1234\t1700000000000\taudio/flac\tArtist/Album/01 Song.flac\n\
                    content://x/doc2\t9\t1\taudio/mpeg\t../escape.mp3\n\
                    broken line\n\
                    content://x/doc3\t5\t2\taudio/ogg\tSingle.ogg";
        let found = parse_listing(text);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].relative_path, "Artist/Album/01 Song.flac");
        assert_eq!(found[0].size, 1234);
        assert_eq!(found[1].locator, "content://x/doc3");
    }
}
