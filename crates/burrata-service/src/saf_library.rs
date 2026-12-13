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
    /// Delete a document of a granted folder (the host refuses anything outside the granted folders).
    fn delete(&self, locator: &str) -> Result<(), String>;
    /// Open a document for reading. The returned file owns a descriptor from the content resolver.
    fn open(&self, locator: &str) -> Result<std::fs::File, String>;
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

/// Prefix of the `local_assets.path` of a file that lives in a granted folder (it has no filesystem path).
pub const PATH_SCHEME: &str = "saf://";

/// Opens the files of imported SAF documents for playback: library path -> asset -> `saf` locator -> host.
pub struct SafOpener {
    pub store: Arc<burrata_store::storage::Store>,
    pub host: Arc<dyn SafLibraryHost>,
}

impl burrata_core::local_source::LocalSourceOpener for SafOpener {
    fn open(&self, path: &str) -> std::io::Result<std::fs::File> {
        let not_found = |m: &str| std::io::Error::new(std::io::ErrorKind::NotFound, m.to_owned());
        let asset = self
            .store
            .get_asset_by_path(path)
            .map_err(|e| not_found(&e))?
            .ok_or_else(|| not_found("not in the library"))?;
        let locator = self
            .store
            .get_asset_locator(&asset.id)
            .map_err(|e| not_found(&e))?
            .filter(|l| l.kind == "saf")
            .ok_or_else(|| not_found("no folder access recorded for this file"))?;
        self.host.open(&locator.locator).map_err(|e| not_found(&e))
    }
}

/// Check every imported granted-folder file through the host, with no database lock held, and record which
/// ones cannot be opened so lock-holding availability code (the library's missing-file notice) reports them.
/// Returns how many are missing.
pub fn refresh_availability(store: &burrata_store::storage::Store) -> usize {
    let paths = store
        .asset_paths_with_locator_kind("saf")
        .unwrap_or_default();
    let mut missing = 0;
    for path in paths {
        let gone = burrata_core::local_source::open(std::path::Path::new(&path)).is_err();
        burrata_core::local_source::set_saf_missing(&path, gone);
        missing += usize::from(gone);
    }
    missing
}

/// Result of one import batch.
#[derive(Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct ImportSummary {
    pub imported: usize,
    pub already_imported: usize,
    pub failed: usize,
    /// Audio files of the folder not looked at yet (run again to continue).
    pub remaining: usize,
}

/// Import up to `limit` audio documents of a granted folder that are not in the library yet: tags and duration
/// are read through the open document (never a path), the file is hashed, and an asset with a `saf` locator is saved.
pub async fn import_folder(
    store: &burrata_store::storage::Store,
    host: Arc<dyn SafLibraryHost>,
    folder: &SafFolder,
    limit: usize,
) -> Result<ImportSummary, String> {
    use burrata_core::models::LocalAsset;
    use burrata_store::storage::locators::AssetLocator;
    let scan_host = host.clone();
    let id = folder.id.clone();
    let audio = tokio::task::spawn_blocking(move || scan_host.scan(&id))
        .await
        .map_err(|e| e.to_string())??;
    let mut summary = ImportSummary::default();
    let settings = store.settings()?;
    let mut tried = 0usize;
    for doc in &audio {
        if store
            .find_asset_id_by_locator("saf", &doc.locator)?
            .is_some()
        {
            summary.already_imported += 1;
            continue;
        }
        if tried >= limit {
            summary.remaining += 1;
            continue;
        }
        tried += 1;
        let file = match host.open(&doc.locator) {
            Ok(file) => file,
            Err(_) => {
                summary.failed += 1;
                continue;
            }
        };
        // The open document is read through its descriptor for the whole import of this file.
        #[cfg(unix)]
        let read_path = {
            use std::os::fd::AsRawFd;
            let fd = file.as_raw_fd();
            // The inspection runs ffprobe as a child: let it inherit this descriptor so the same
            // `/proc/self/fd/N` names the document there too.
            unsafe { libc::fcntl(fd, libc::F_SETFD, 0) };
            std::path::PathBuf::from(format!("/proc/self/fd/{fd}"))
        };
        #[cfg(not(unix))]
        let read_path = std::path::PathBuf::new();
        let hash = match burrata_core::file_identity::hash_file(&read_path) {
            Ok(hash) => hash,
            Err(_) => {
                summary.failed += 1;
                continue;
            }
        };
        if store.find_asset_by_hash(&hash)?.is_some() {
            summary.already_imported += 1;
            continue;
        }
        let mut track =
            match burrata_providers::media::inspect_local_file(&read_path, &settings).await {
                Ok(track) => track,
                Err(_) => {
                    summary.failed += 1;
                    continue;
                }
            };
        drop(file);
        let pseudo_path = format!("{PATH_SCHEME}{}/{}", folder.id, doc.relative_path);
        let descriptor_name = read_path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned());
        if track.title.trim().is_empty() || descriptor_name.as_deref() == Some(track.title.trim()) {
            // The tags are read from a descriptor (named by its number), so an untagged file would be titled with that number.
            track.title = std::path::Path::new(&doc.relative_path)
                .file_stem()
                .map(|stem| stem.to_string_lossy().trim().to_owned())
                .unwrap_or_default();
        }
        track.provider = "local".into();
        track.provider_id = hash.clone();
        track.id = format!("local:{hash}");
        track.local_path = Some(pseudo_path.clone());
        track.source_url = format!("local:{hash}");
        let codec = track.provenance["codec"]
            .as_str()
            .unwrap_or("unknown")
            .to_owned();
        let asset = LocalAsset {
            sample_rate: None,
            channels: None,
            bit_depth: None,
            duration_seconds: None,
            size_bytes: Some(doc.size),
            bitrate_origin: None,
            id: uuid::Uuid::new_v4().to_string(),
            recording_id: track.id.clone(),
            path: pseudo_path,
            hash,
            source_codec: codec.clone(),
            final_codec: codec,
            source_bitrate: track.provenance["bitrateKbps"].as_f64(),
            final_bitrate: track.provenance["bitrateKbps"].as_f64(),
            processing: "existing-local-file".into(),
            track,
        };
        store.save_asset(&asset)?;
        store.set_asset_locator(&AssetLocator {
            asset_id: asset.id.clone(),
            kind: "saf".into(),
            locator: doc.locator.clone(),
            label: format!("{}/{}", folder.label, doc.relative_path),
        })?;
        summary.imported += 1;
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One second of 8 kHz mono silence as a WAV.
    fn wav_bytes() -> Vec<u8> {
        let data = vec![0u8; 16000];
        let mut out = Vec::new();
        out.extend(b"RIFF");
        out.extend((36 + data.len() as u32).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(16u32.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(8000u32.to_le_bytes());
        out.extend(16000u32.to_le_bytes());
        out.extend(2u16.to_le_bytes());
        out.extend(16u16.to_le_bytes());
        out.extend(b"data");
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);
        out
    }

    struct FakeHost {
        dir: std::path::PathBuf,
    }
    impl SafLibraryHost for FakeHost {
        fn folders(&self) -> Result<Vec<SafFolder>, String> {
            Ok(vec![SafFolder {
                id: "f1".into(),
                label: "Music".into(),
            }])
        }
        fn scan(&self, _: &str) -> Result<Vec<SafAudio>, String> {
            Ok(vec![
                SafAudio {
                    locator: "doc:good".into(),
                    relative_path: "Artist/Album/good.wav".into(),
                    size: 16044,
                    modified_ms: 1,
                    mime: "audio/wav".into(),
                },
                SafAudio {
                    locator: "doc:gone".into(),
                    relative_path: "gone.wav".into(),
                    size: 1,
                    modified_ms: 1,
                    mime: "audio/wav".into(),
                },
            ])
        }
        fn remove(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn delete(&self, locator: &str) -> Result<(), String> {
            match locator {
                "doc:good" => {
                    std::fs::remove_file(self.dir.join("good.wav")).map_err(|e| e.to_string())
                }
                _ => Err("document is gone".into()),
            }
        }
        fn open(&self, locator: &str) -> Result<std::fs::File, String> {
            match locator {
                "doc:good" => {
                    std::fs::File::open(self.dir.join("good.wav")).map_err(|e| e.to_string())
                }
                _ => Err("document is gone".into()),
            }
        }
    }

    #[tokio::test]
    async fn import_reads_the_document_and_records_a_saf_locator_without_a_path() {
        if std::process::Command::new("ffprobe")
            .arg("-version")
            .output()
            .is_err()
        {
            eprintln!("ffprobe not installed: skipping");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("good.wav"), wav_bytes()).unwrap();
        let store = burrata_store::storage::Store::open(
            &dir.path().join("library.db"),
            Arc::new(burrata_store::hooks::NoopStoreHooks),
        )
        .unwrap();
        let host: Arc<dyn SafLibraryHost> = Arc::new(FakeHost {
            dir: dir.path().to_path_buf(),
        });
        let folder = SafFolder {
            id: "f1".into(),
            label: "Music".into(),
        };
        let first = import_folder(&store, host.clone(), &folder, 10)
            .await
            .unwrap();
        assert_eq!(
            (first.imported, first.failed, first.already_imported),
            (1, 1, 0)
        );
        let asset_id = store
            .find_asset_id_by_locator("saf", "doc:good")
            .unwrap()
            .expect("locator recorded");
        let locator = store.get_asset_locator(&asset_id).unwrap().unwrap();
        assert_eq!(locator.label, "Music/Artist/Album/good.wav");
        // An untagged file is titled by its file name, never by the descriptor number it was read through.
        assert_eq!(
            store
                .get_asset_by_id(&asset_id)
                .unwrap()
                .unwrap()
                .track
                .title,
            "good"
        );
        // Playback opens the imported file through its library path, and the result can seek.
        burrata_core::local_source::set_opener(Arc::new(SafOpener {
            store: Arc::new(
                burrata_store::storage::Store::open(
                    &dir.path().join("library.db"),
                    Arc::new(burrata_store::hooks::NoopStoreHooks),
                )
                .unwrap(),
            ),
            host: host.clone(),
        }));
        {
            use std::io::{Read, Seek, SeekFrom};
            let path = std::path::Path::new("saf://f1/Artist/Album/good.wav");
            assert!(burrata_core::local_source::is_file(path));
            let mut file = burrata_core::local_source::open(path).unwrap();
            file.seek(SeekFrom::Start(44)).unwrap();
            let mut four = [1u8; 4];
            file.read_exact(&mut four).unwrap();
            assert_eq!(four, [0, 0, 0, 0]);
        }
        // A document that disappears is reported missing by the host check made outside the database lock.
        let path = std::path::Path::new("saf://f1/Artist/Album/good.wav");
        assert_eq!(refresh_availability(&store), 0);
        assert!(burrata_core::local_source::is_file_without_host(path));
        std::fs::remove_file(dir.path().join("good.wav")).unwrap();
        assert_eq!(refresh_availability(&store), 1);
        assert!(!burrata_core::local_source::is_file_without_host(path));
        std::fs::write(dir.path().join("good.wav"), wav_bytes()).unwrap();
        assert_eq!(refresh_availability(&store), 0);
        let host_again = host.clone();
        let again = import_folder(&store, host, &folder, 10).await.unwrap();
        assert_eq!(
            (again.imported, again.already_imported, again.failed),
            (0, 1, 1)
        );

        // Forgetting a missing record must not leave a locator that blocks importing the document again.
        std::fs::remove_file(dir.path().join("good.wav")).unwrap();
        refresh_availability(&store);
        let track_id = store.get_asset_by_id(&asset_id).unwrap().unwrap().track.id;
        store
            .remove_missing_track_file_record(&track_id, &asset_id)
            .unwrap();
        std::fs::write(dir.path().join("good.wav"), wav_bytes()).unwrap();
        let back = import_folder(&store, host_again, &folder, 10)
            .await
            .unwrap();
        assert_eq!(back.imported, 1);
    }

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
