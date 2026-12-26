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
    /// Write (create or replace) a file at a `/`-separated path below a granted folder from a local file. Only
    /// hosts that can write to the grant implement this.
    fn write(
        &self,
        _folder_id: &str,
        _relative_path: &str,
        _source: &std::path::Path,
    ) -> Result<(), String> {
        Err("This device cannot write to a granted folder".into())
    }
    /// Open a document for reading. The returned file owns a descriptor from the content resolver.
    fn open(&self, locator: &str) -> Result<std::fs::File, String>;
    /// Open the first file with one of these names (compared without case) that sits in the same folder as
    /// `locator`, or `None`. Hosts that cannot look beside a document keep the default.
    fn open_sibling(
        &self,
        _locator: &str,
        _names: &[&str],
    ) -> Result<Option<std::fs::File>, String> {
        Ok(None)
    }
}

/// Folder images looked for beside a document, in order.
pub const FOLDER_ART_NAMES: &[&str] = &[
    "cover.jpg",
    "cover.jpeg",
    "cover.png",
    "folder.jpg",
    "folder.jpeg",
    "folder.png",
    "front.jpg",
    "front.png",
    "albumart.jpg",
    "albumart.png",
];

/// Cover art for a granted-folder document: its embedded picture (read through the open descriptor), then a
/// folder image beside it. The caller falls back to an online lookup like for any other track.
pub fn cover_art(host: &dyn SafLibraryHost, locator: &str) -> Option<Vec<u8>> {
    use std::io::Read;
    if let Ok(file) = host.open(locator) {
        if let Some(bytes) = burrata_providers::media::embedded_artwork_from_reader(file) {
            return Some(bytes);
        }
    }
    let mut file = host
        .open_sibling(locator, FOLDER_ART_NAMES)
        .ok()
        .flatten()?;
    let mut bytes = Vec::new();
    file.by_ref()
        .take(8 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (!bytes.is_empty() && bytes.len() <= 8 * 1024 * 1024).then_some(bytes)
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

/// Directory-root ids of granted folders are `saf:<folderId>`, so one root list and one browse UI serve both
/// filesystem roots and Android grants.
pub const ROOT_PREFIX: &str = "saf:";

pub fn folder_id_of_root(root_id: &str) -> Option<&str> {
    root_id.strip_prefix(ROOT_PREFIX)
}

fn clean_relative(relative: &str) -> Result<String, String> {
    let parts: Vec<&str> = relative.split('/').filter(|p| !p.is_empty()).collect();
    if parts.iter().any(|p| *p == ".." || *p == ".") {
        return Err("Invalid folder path".into());
    }
    Ok(parts.join("/"))
}

fn breadcrumbs(folder_label: &str, relative: &str) -> Vec<serde_json::Value> {
    let mut crumbs = vec![serde_json::json!({"name": folder_label, "relativePath": ""})];
    let mut acc = String::new();
    for part in relative.split('/').filter(|p| !p.is_empty()) {
        if !acc.is_empty() {
            acc.push('/');
        }
        acc.push_str(part);
        crumbs.push(serde_json::json!({"name": part, "relativePath": acc}));
    }
    crumbs
}

/// Immediate sub-folders of `relative` in a granted folder's listing.
pub fn child_directories(
    audio: &[SafAudio],
    relative: &str,
) -> Result<Vec<serde_json::Value>, String> {
    let relative = clean_relative(relative)?;
    let prefix = if relative.is_empty() {
        String::new()
    } else {
        format!("{relative}/")
    };
    let mut names: Vec<String> = audio
        .iter()
        .filter_map(|doc| {
            let rest = doc.relative_path.strip_prefix(&prefix)?;
            let (dir, _) = rest.split_once('/')?;
            Some(dir.to_owned())
        })
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();
    Ok(names
        .into_iter()
        .map(|name| {
            let rel = format!("{prefix}{name}");
            serde_json::json!({"name": name, "relativePath": rel})
        })
        .collect())
}

/// One page of a folder as the shared browse UI expects it (same shape as `browse_directory` for a path root).
/// Files already imported carry their full track; the others have `track: null` until the background index
/// reaches them.
pub fn browse_page(
    store: &burrata_store::storage::Store,
    folder: &SafFolder,
    audio: &[SafAudio],
    relative: &str,
    offset: usize,
    limit: usize,
    query: Option<&str>,
) -> Result<serde_json::Value, String> {
    let relative = clean_relative(relative)?;
    let prefix = if relative.is_empty() {
        String::new()
    } else {
        format!("{relative}/")
    };
    let directories = child_directories(audio, &relative)?;
    let needle = query
        .map(|q| q.trim().to_lowercase())
        .filter(|q| !q.is_empty());
    let mut files: Vec<(&SafAudio, String)> = audio
        .iter()
        .filter_map(|doc| {
            let rest = doc.relative_path.strip_prefix(&prefix)?;
            (!rest.contains('/')).then(|| (doc, rest.to_owned()))
        })
        .collect();
    files.sort_by_key(|(_, name)| name.to_lowercase());
    let mut rows = Vec::new();
    for (doc, name) in files {
        let asset = store
            .find_asset_id_by_locator("saf", &doc.locator)?
            .map(|id| store.get_asset_by_id(&id))
            .transpose()?
            .flatten();
        if let Some(needle) = &needle {
            let hay = match &asset {
                Some(a) => format!(
                    "{name} {} {} {}",
                    a.track.title,
                    a.track.artist,
                    a.track.album.as_deref().unwrap_or("")
                ),
                None => name.clone(),
            }
            .to_lowercase();
            if !needle.split_whitespace().all(|w| hay.contains(w)) {
                continue;
            }
        }
        rows.push((doc, name, asset));
    }
    let total = rows.len();
    let page: Vec<serde_json::Value> = rows
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(|(doc, name, asset)| {
            serde_json::json!({
                "path": "",
                "name": name,
                "relativePath": doc.relative_path,
                "assetId": asset.as_ref().map(|a| a.id.clone()),
                "track": asset.as_ref().map(|a| &a.track),
            })
        })
        .collect();
    Ok(serde_json::json!({
        "rootId": format!("{ROOT_PREFIX}{}", folder.id),
        "path": "",
        "relativePath": relative,
        "breadcrumbs": breadcrumbs(&folder.label, &relative),
        "directories": directories,
        "files": page,
        "total": total,
        "offset": offset,
        "limit": limit,
    }))
}

/// Progress of a granted folder's background index (same fields as a path root's `DirectoryScan`).
#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanStatus {
    pub job_id: String,
    pub root_id: String,
    pub state: &'static str,
    pub completed: usize,
    pub indexed: usize,
    pub reused: usize,
    pub inspected: usize,
    pub failed: usize,
    pub failures: Vec<serde_json::Value>,
    pub total: Option<usize>,
    pub error: Option<String>,
}

static JOBS: std::sync::Mutex<Vec<ScanStatus>> = std::sync::Mutex::new(Vec::new());

pub fn scan_status(job_id: &str) -> Option<ScanStatus> {
    JOBS.lock()
        .ok()?
        .iter()
        .find(|j| j.job_id == job_id)
        .cloned()
}

fn update_job(job_id: &str, change: impl FnOnce(&mut ScanStatus)) {
    if let Ok(mut jobs) = JOBS.lock() {
        if let Some(job) = jobs.iter_mut().find(|j| j.job_id == job_id) {
            change(job);
        }
    }
}

/// Index a granted folder in the background in batches (tags, duration, artwork through the open documents)
/// until nothing more can be imported. Returns the job to poll with `scan_status`.
pub fn start_index(
    store: Arc<burrata_store::storage::Store>,
    host: Arc<dyn SafLibraryHost>,
    folder: SafFolder,
    mutations: Arc<tokio::sync::Mutex<()>>,
) -> ScanStatus {
    let job = ScanStatus {
        job_id: uuid::Uuid::new_v4().to_string(),
        root_id: format!("{ROOT_PREFIX}{}", folder.id),
        state: "running",
        completed: 0,
        indexed: 0,
        reused: 0,
        inspected: 0,
        failed: 0,
        failures: Vec::new(),
        total: None,
        error: None,
    };
    if let Ok(mut jobs) = JOBS.lock() {
        jobs.push(job.clone());
        let extra = jobs.len().saturating_sub(32);
        jobs.drain(..extra);
    }
    let id = job.job_id.clone();
    tokio::spawn(async move {
        let mut visited = ImportVisited::default();
        loop {
            let result = {
                let _guard = mutations.lock().await;
                import_folder_resuming(&store, host.clone(), &folder, 50, &mut visited).await
            };
            match result {
                Ok(batch) => {
                    update_job(&id, |j| {
                        j.indexed += batch.imported;
                        j.reused = batch.already_imported;
                        j.failed = batch.failed;
                        j.inspected = j.indexed + j.failed;
                        j.completed = j.indexed + j.reused;
                        j.total =
                            Some(j.completed + batch.remaining + batch.failed.min(batch.remaining));
                    });
                    if batch.remaining == 0 {
                        break;
                    }
                }
                Err(error) => {
                    update_job(&id, |j| {
                        j.state = "failed";
                        j.error = Some(error);
                    });
                    return;
                }
            }
        }
        let store2 = store.clone();
        let _ = tokio::task::spawn_blocking(move || refresh_availability(&store2)).await;
        update_job(&id, |j| j.state = "completed");
    });
    job
}

/// Copy the managed playlist files (`.m3u`/`.m3u8`, any depth) of `mirrors_dir` into a granted folder, one way.
/// Files unchanged since the last copy (same size and modification time) are skipped. Returns how many were written.
pub fn copy_playlist_files(
    host: &dyn SafLibraryHost,
    folder_id: &str,
    mirrors_dir: &std::path::Path,
) -> Result<usize, String> {
    static COPIED: std::sync::Mutex<
        Option<std::collections::HashMap<String, (u64, std::time::SystemTime)>>,
    > = std::sync::Mutex::new(None);
    let mut written = 0usize;
    let mut stack = vec![(mirrors_dir.to_path_buf(), String::new())];
    let mut first_error: Option<String> = None;
    while let Some((dir, prefix)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name.contains('\t') || name.contains('\n') {
                continue;
            }
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            if kind.is_dir() {
                stack.push((entry.path(), rel));
                continue;
            }
            let lower = name.to_lowercase();
            if !(lower.ends_with(".m3u8") || lower.ends_with(".m3u")) {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            let stamp = (meta.len(), meta.modified().unwrap_or(std::time::UNIX_EPOCH));
            let key = format!("{folder_id}/{rel}");
            let unchanged = COPIED
                .lock()
                .ok()
                .and_then(|g| g.as_ref().and_then(|m| m.get(&key).copied()))
                == Some(stamp);
            if unchanged {
                continue;
            }
            match host.write(folder_id, &rel, &entry.path()) {
                Ok(()) => {
                    written += 1;
                    if let Ok(mut guard) = COPIED.lock() {
                        guard
                            .get_or_insert_with(Default::default)
                            .insert(key, stamp);
                    }
                }
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }
    }
    match first_error {
        Some(error) if written == 0 => Err(error),
        _ => Ok(written),
    }
}

/// Result of one import batch.
#[derive(Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct ImportSummary {
    pub imported: usize,
    pub already_imported: usize,
    pub failed: usize,
    /// Audio files of the folder not looked at yet (run again to continue).
    pub remaining: usize,
    /// Why the first file that failed could not be imported (which step, and the system's reason).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_error: Option<String>,
}

/// Import up to `limit` audio documents of a granted folder that are not in the library yet: tags and duration
/// are read through the open document (never a path), the file is hashed, and an asset with a `saf` locator is saved.
pub async fn import_folder(
    store: &burrata_store::storage::Store,
    host: Arc<dyn SafLibraryHost>,
    folder: &SafFolder,
    limit: usize,
) -> Result<ImportSummary, String> {
    import_folder_resuming(store, host, folder, limit, &mut ImportVisited::default()).await
}

/// Documents a pass has already examined without registering them (hash duplicates of a file registered
/// elsewhere, and unreadable ones). A multi-batch pass keeps one so the next batch moves on to the
/// documents after them instead of examining the same ones again and never reaching the new songs.
#[derive(Debug, Default)]
pub struct ImportVisited {
    duplicates: std::collections::HashSet<String>,
    failed: std::collections::HashSet<String>,
}

/// [`import_folder`] for a pass made of several batches (see [`ImportVisited`]).
pub async fn import_folder_resuming(
    store: &burrata_store::storage::Store,
    host: Arc<dyn SafLibraryHost>,
    folder: &SafFolder,
    limit: usize,
    visited: &mut ImportVisited,
) -> Result<ImportSummary, String> {
    use burrata_core::{local_source::MISSING_SCHEME, models::LocalAsset};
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
        // A restore can leave a registered document's record without its path: read the document again and,
        // if it still holds the same audio, connect the two.
        let registered = store.find_asset_by_locator("saf", &doc.locator)?;
        if registered
            .as_ref()
            .is_some_and(|(_, path)| !path.starts_with(MISSING_SCHEME))
        {
            summary.already_imported += 1;
            continue;
        }
        if visited.duplicates.contains(&doc.locator) {
            summary.already_imported += 1;
            continue;
        }
        if visited.failed.contains(&doc.locator) {
            summary.failed += 1;
            continue;
        }
        if tried >= limit {
            summary.remaining += 1;
            continue;
        }
        tried += 1;
        let file = match host.open(&doc.locator) {
            Ok(file) => file,
            Err(e) => {
                summary.failed += 1;
                visited.failed.insert(doc.locator.clone());
                summary.first_error.get_or_insert(format!("open: {e}"));
                continue;
            }
        };
        // The document is read through its open descriptor only (hashing here, tags from a duplicate, and
        // ffprobe as `fd:N` on the inherited descriptor): re-opening it by path is refused for a folder grant.
        #[cfg(unix)]
        let read_path = {
            use std::os::fd::AsRawFd;
            let fd = file.as_raw_fd();
            // SAFETY: plain fcntl on a descriptor this function owns; the child inherits it.
            unsafe { libc::fcntl(fd, libc::F_SETFD, 0) };
            std::path::PathBuf::from(format!("fd:{fd}"))
        };
        #[cfg(not(unix))]
        let read_path = std::path::PathBuf::new();
        let hash = {
            use std::io::{Seek, SeekFrom};
            let mut reader = match file.try_clone() {
                Ok(reader) => reader,
                Err(e) => {
                    summary.failed += 1;
                    visited.failed.insert(doc.locator.clone());
                    summary.first_error.get_or_insert(format!("read: {e}"));
                    continue;
                }
            };
            match reader
                .seek(SeekFrom::Start(0))
                .map_err(|e| e.to_string())
                .and_then(|_| burrata_core::file_identity::hash_reader(&mut reader))
            {
                Ok(hash) => hash,
                Err(e) => {
                    summary.failed += 1;
                    visited.failed.insert(doc.locator.clone());
                    summary.first_error.get_or_insert(format!("read: {e}"));
                    continue;
                }
            }
        };
        let pseudo_path = format!("{PATH_SCHEME}{}/{}", folder.id, doc.relative_path);
        let label = format!("{}/{}", folder.label, doc.relative_path);
        let existing = match registered {
            Some((id, _)) => Some(id),
            None => store.find_asset_by_hash(&hash)?.map(|asset| asset.id),
        };
        if let Some(asset_id) = existing {
            if store.reconnect_missing_asset(
                &hash,
                &pseudo_path,
                &AssetLocator {
                    asset_id,
                    kind: "saf".into(),
                    locator: doc.locator.clone(),
                    label,
                },
            )? {
                burrata_core::local_source::set_saf_missing(&pseudo_path, false);
                summary.imported += 1;
                continue;
            }
            summary.already_imported += 1;
            visited.duplicates.insert(doc.locator.clone());
            continue;
        }
        let mut track = match burrata_providers::media::inspect_local_document(
            &file,
            &read_path,
            hash.clone(),
            &settings,
        )
        .await
        {
            Ok(track) => track,
            Err(e) => {
                summary.failed += 1;
                visited.failed.insert(doc.locator.clone());
                summary.first_error.get_or_insert(format!(
                    "inspect: {}",
                    e.chars().take(300).collect::<String>()
                ));
                continue;
            }
        };
        drop(file);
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
            label,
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
        fn open_sibling(
            &self,
            locator: &str,
            names: &[&str],
        ) -> Result<Option<std::fs::File>, String> {
            if locator != "doc:good" {
                return Ok(None);
            }
            // Case-insensitive like a document provider's display names.
            for name in names {
                let Ok(entries) = std::fs::read_dir(&self.dir) else {
                    return Ok(None);
                };
                for entry in entries.flatten() {
                    if entry
                        .file_name()
                        .to_string_lossy()
                        .eq_ignore_ascii_case(name)
                    {
                        return std::fs::File::open(entry.path())
                            .map(Some)
                            .map_err(|e| e.to_string());
                    }
                }
            }
            Ok(None)
        }
    }

    #[test]
    fn cover_art_falls_back_to_a_folder_image_beside_the_document() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("good.wav"), wav_bytes()).unwrap();
        let host = FakeHost {
            dir: dir.path().to_path_buf(),
        };
        // No embedded picture and no folder image yet.
        assert_eq!(cover_art(&host, "doc:good"), None);
        std::fs::write(dir.path().join("Folder.JPG"), b"\xff\xd8\xff-image").unwrap();
        assert_eq!(
            cover_art(&host, "doc:good"),
            Some(b"\xff\xd8\xff-image".to_vec())
        );
        // A document that cannot be opened gives nothing.
        assert_eq!(cover_art(&host, "doc:gone"), None);
    }

    // This exercises the inherited Unix descriptor used for Android SAF media probing.
    #[cfg(unix)]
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
            (1, 1, 0),
            "{:?}",
            first.first_error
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

    // Finding 1: a merge restore used to replace the path of granted-folder files, and a restore on a new
    // device knows the audio but not the document.
    #[tokio::test]
    async fn a_scan_reconnects_records_a_restore_left_without_their_document() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("good.wav"), wav_bytes()).unwrap();
        let hash = burrata_core::file_identity::hash_file(&dir.path().join("good.wav")).unwrap();
        let host: Arc<dyn SafLibraryHost> = Arc::new(FakeHost {
            dir: dir.path().to_path_buf(),
        });
        let folder = SafFolder {
            id: "f1".into(),
            label: "Music".into(),
        };
        for (case, hash, with_locator, reconnected) in [
            ("damaged", hash.clone(), true, true),
            ("new-device", hash.clone(), false, true),
            ("other-audio", "0".repeat(64), true, false),
        ] {
            let store = burrata_store::storage::Store::open(
                &dir.path().join(format!("{case}.db")),
                Arc::new(burrata_store::hooks::NoopStoreHooks),
            )
            .unwrap();
            let missing = "burrata-missing://a1".to_owned();
            store
                .save_asset(
                    &serde_json::from_value(serde_json::json!({
                        "id":"a1","recordingId":"local:x","path":missing,"hash":hash,
                        "sourceCodec":"wav","finalCodec":"wav","processing":"existing-local-file",
                        "track":burrata_core::models::Track {
                            id: "local:x".into(),
                            provider: "local".into(),
                            provider_id: "x".into(),
                            title: "Kept title".into(),
                            ..Default::default()
                        },
                    }))
                    .unwrap(),
                )
                .unwrap();
            if with_locator {
                store
                    .set_asset_locator(&burrata_store::storage::locators::AssetLocator {
                        asset_id: "a1".into(),
                        kind: "saf".into(),
                        locator: "doc:good".into(),
                        label: "old".into(),
                    })
                    .unwrap();
            }
            import_folder(&store, host.clone(), &folder, 10)
                .await
                .unwrap();
            let asset = store.get_asset_by_id("a1").unwrap().unwrap();
            if reconnected {
                assert_eq!(asset.path, "saf://f1/Artist/Album/good.wav", "{case}");
                assert_eq!(asset.track.local_path.as_ref(), Some(&asset.path), "{case}");
                assert_eq!(asset.track.title, "Kept title", "{case}");
                let locator = store.get_asset_locator("a1").unwrap().unwrap();
                assert_eq!(locator.locator, "doc:good", "{case}");
                assert_eq!(locator.label, "Music/Artist/Album/good.wav", "{case}");
            } else {
                assert_eq!(asset.path, missing, "{case}");
            }
        }
    }

    #[test]
    fn browse_page_lists_folders_then_files_with_breadcrumbs_and_filters() {
        let dir = tempfile::tempdir().unwrap();
        let store = burrata_store::storage::Store::open(
            &dir.path().join("library.db"),
            Arc::new(burrata_store::hooks::NoopStoreHooks),
        )
        .unwrap();
        let doc = |rel: &str| SafAudio {
            locator: format!("doc:{rel}"),
            relative_path: rel.into(),
            size: 1,
            modified_ms: 1,
            mime: "audio/flac".into(),
        };
        let audio = vec![
            doc("Beta/Album/02 b.flac"),
            doc("alpha/01 a.flac"),
            doc("root.flac"),
            doc("Beta/Album/01 a.flac"),
        ];
        let folder = SafFolder {
            id: "f1".into(),
            label: "Music".into(),
        };
        let top = browse_page(&store, &folder, &audio, "", 0, 50, None).unwrap();
        assert_eq!(top["rootId"], "saf:f1");
        let names: Vec<_> = top["directories"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["alpha", "Beta"]);
        assert_eq!(top["total"], 1);
        assert_eq!(top["files"][0]["name"], "root.flac");
        assert!(top["files"][0]["track"].is_null());
        let inner = browse_page(&store, &folder, &audio, "Beta/Album", 0, 1, None).unwrap();
        assert_eq!(inner["total"], 2);
        assert_eq!(inner["files"].as_array().unwrap().len(), 1);
        assert_eq!(inner["files"][0]["name"], "01 a.flac");
        assert_eq!(inner["breadcrumbs"].as_array().unwrap().len(), 3);
        assert_eq!(inner["breadcrumbs"][2]["relativePath"], "Beta/Album");
        let hit = browse_page(&store, &folder, &audio, "Beta/Album", 0, 50, Some("02")).unwrap();
        assert_eq!(hit["total"], 1);
        assert!(browse_page(&store, &folder, &audio, "../x", 0, 50, None).is_err());
        assert_eq!(folder_id_of_root("saf:f1"), Some("f1"));
        assert_eq!(folder_id_of_root("abc"), None);
    }

    struct RecordingHost {
        writes: std::sync::Mutex<Vec<(String, String, Vec<u8>)>>,
        fail: bool,
    }
    impl SafLibraryHost for RecordingHost {
        fn folders(&self) -> Result<Vec<SafFolder>, String> {
            Ok(Vec::new())
        }
        fn scan(&self, _: &str) -> Result<Vec<SafAudio>, String> {
            Ok(Vec::new())
        }
        fn remove(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn delete(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn open(&self, _: &str) -> Result<std::fs::File, String> {
            Err("unused".into())
        }
        fn write(&self, folder: &str, rel: &str, source: &std::path::Path) -> Result<(), String> {
            if self.fail {
                return Err("read-only grant".into());
            }
            self.writes.lock().unwrap().push((
                folder.into(),
                rel.into(),
                std::fs::read(source).unwrap(),
            ));
            Ok(())
        }
    }

    #[test]
    fn playlist_files_are_copied_one_way_and_unchanged_ones_skipped() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Road Trip.m3u8"), "#EXTM3U\n").unwrap();
        std::fs::create_dir(dir.path().join("Folder")).unwrap();
        std::fs::write(dir.path().join("Folder/Inner.m3u"), "x").unwrap();
        std::fs::write(dir.path().join("notes.txt"), "ignored").unwrap();
        std::fs::write(dir.path().join(".hidden.m3u8"), "ignored").unwrap();
        let host = RecordingHost {
            writes: Default::default(),
            fail: false,
        };
        assert_eq!(
            copy_playlist_files(&host, "copy-test", dir.path()).unwrap(),
            2
        );
        let mut names: Vec<String> = host
            .writes
            .lock()
            .unwrap()
            .iter()
            .map(|w| w.1.clone())
            .collect();
        names.sort();
        assert_eq!(names, ["Folder/Inner.m3u", "Road Trip.m3u8"]);
        // Nothing changed: nothing is rewritten.
        assert_eq!(
            copy_playlist_files(&host, "copy-test", dir.path()).unwrap(),
            0
        );
        // A changed file is written again.
        std::fs::write(dir.path().join("Road Trip.m3u8"), "#EXTM3U\n#EXTINF:1,a\n").unwrap();
        assert_eq!(
            copy_playlist_files(&host, "copy-test", dir.path()).unwrap(),
            1
        );
        // A host that refuses the write reports why when nothing could be copied.
        let failing = RecordingHost {
            writes: Default::default(),
            fail: true,
        };
        assert_eq!(
            copy_playlist_files(&failing, "copy-test-2", dir.path()).unwrap_err(),
            "read-only grant"
        );
        // A host that cannot write at all (the default) is an error too.
        let default_host = FakeHost {
            dir: dir.path().to_path_buf(),
        };
        assert!(copy_playlist_files(&default_host, "copy-test-3", dir.path()).is_err());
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
