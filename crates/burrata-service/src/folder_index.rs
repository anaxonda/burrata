//! Music folders index themselves into the library, on every host.
//!
//! A folder added to Burrata (a registered root, or an Android granted folder) is scanned in the
//! background: the tags of each audio file are read and a library track is added that points at the file
//! where it lies (never copied or moved). The index stays current without a button:
//! - a registered root is watched (debounced) and also diffed once at start;
//! - a granted Android folder has no watcher, so a host calls [`index_folder`] on start, on resume and when
//!   the folder opens; only files that are new are read.
//! A file that vanishes keeps its track (the library already shows a track whose file is gone as
//! unavailable); records are never deleted here. A file whose size or modification time changed is read
//! again and its track's tags are updated.
use crate::saf_library::{SafFolder, SafLibraryHost};
use burrata_store::storage::Store;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

const MAX_DEPTH: usize = 16;
/// Quiet time after the last file event before a watched root is diffed.
const DEBOUNCE: Duration = Duration::from_millis(1500);
/// Longest a burst of events may keep postponing the pass (continuous changes still get diffed).
const MAX_DEBOUNCE: Duration = Duration::from_secs(30);
const SAVE_EVERY: usize = 200;

#[derive(Debug, Clone, Serialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FolderIndexStatus {
    pub root_id: String,
    /// `idle` (nothing indexed yet), `indexing`, `done` or `failed`.
    pub state: String,
    /// Files this pass has to read (new or changed), and how many it has finished.
    pub total: usize,
    pub done: usize,
    pub added: usize,
    pub updated: usize,
    /// Files the folder had before and no longer has; their tracks are kept and show as unavailable.
    pub missing: usize,
    pub failed: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at_ms: Option<i64>,
}

fn statuses() -> &'static Mutex<BTreeMap<String, FolderIndexStatus>> {
    static STATUS: OnceLock<Mutex<BTreeMap<String, FolderIndexStatus>>> = OnceLock::new();
    STATUS.get_or_init(Default::default)
}

fn update(root_id: &str, change: impl FnOnce(&mut FolderIndexStatus)) {
    if let Ok(mut all) = statuses().lock() {
        let status = all
            .entry(root_id.to_owned())
            .or_insert_with(|| FolderIndexStatus {
                root_id: root_id.to_owned(),
                state: "idle".into(),
                ..Default::default()
            });
        change(status);
    }
}

/// Status of one folder, or of every folder that has been indexed this run.
pub fn status(root_id: Option<&str>) -> Vec<FolderIndexStatus> {
    let all = statuses().lock().map(|a| a.clone()).unwrap_or_default();
    match root_id {
        Some(id) => vec![all.get(id).cloned().unwrap_or(FolderIndexStatus {
            root_id: id.to_owned(),
            state: "idle".into(),
            ..Default::default()
        })],
        None => all.into_values().collect(),
    }
}

/// Folders being indexed now, and folders that asked for another pass while one ran.
fn running() -> &'static Mutex<(HashSet<String>, HashSet<String>)> {
    static RUNNING: OnceLock<Mutex<(HashSet<String>, HashSet<String>)>> = OnceLock::new();
    RUNNING.get_or_init(Default::default)
}

/// Whether a folder is being indexed.
pub fn indexing() -> bool {
    !running()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .0
        .is_empty()
}

/// Claim the folder; false when a pass is already running (it will run once more when it ends).
fn claim(root_id: &str) -> bool {
    let mut guard = running().lock().unwrap_or_else(|e| e.into_inner());
    if guard.0.contains(root_id) {
        guard.1.insert(root_id.to_owned());
        false
    } else {
        guard.0.insert(root_id.to_owned());
        true
    }
}

/// Release the folder; true when another pass was asked for meanwhile.
fn release(root_id: &str) -> bool {
    let mut guard = running().lock().unwrap_or_else(|e| e.into_inner());
    guard.0.remove(root_id);
    guard.1.remove(root_id)
}

// ---- registered roots (a path on this device) ----

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Entry {
    size: u64,
    mtime_ns: u64,
    /// The library track made from the file; older indexes saved an empty ID after failure.
    track_id: String,
}

type Fingerprints = BTreeMap<String, Entry>;

fn state_key(root_id: &str) -> String {
    format!("folderIndex.v1.{root_id}")
}

fn load(store: &Store, root_id: &str) -> Fingerprints {
    store
        .get_json_preference(&state_key(root_id))
        .ok()
        .flatten()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

fn save(store: &Store, root_id: &str, files: &Fingerprints) {
    if let Ok(value) = serde_json::to_value(files) {
        let _ = store.set_json_preference(&state_key(root_id), &value);
    }
}

struct Found {
    relative: String,
    path: PathBuf,
    entry: Entry,
}

fn mtime_ns(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

/// Every supported audio file below `root` (symlinks and unreadable folders skipped).
fn walk(root: &Path, dir: &Path, depth: usize, out: &mut Vec<Found>) {
    if depth > MAX_DEPTH || (depth == 0 && crate::local_import::is_staging_path(root)) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_symlink() || crate::local_import::is_staging_entry(&entry) {
            continue;
        }
        let path = entry.path();
        if kind.is_dir() {
            walk(root, &path, depth + 1, out);
        } else if kind.is_file() && burrata_core::file_identity::is_supported_import_audio(&path) {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let relative = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push(Found {
                relative,
                path,
                entry: Entry {
                    size: meta.len(),
                    mtime_ns: mtime_ns(&meta),
                    track_id: String::new(),
                },
            });
        }
    }
}

/// One diff pass over a registered root: read new and changed files, note vanished ones.
pub async fn index_root_path(
    store: Arc<Store>,
    mutations: Arc<tokio::sync::Mutex<()>>,
    root_id: &str,
    root: &Path,
    on_change: impl Fn(),
) {
    update(root_id, |s| {
        *s = FolderIndexStatus {
            root_id: root_id.to_owned(),
            state: "indexing".into(),
            ..Default::default()
        };
    });
    let walk_root = root.to_path_buf();
    let found = tokio::task::spawn_blocking(move || {
        let mut out = Vec::new();
        walk(&walk_root, &walk_root, 0, &mut out);
        out
    })
    .await
    .unwrap_or_default();
    let mut known = load(&store, root_id);
    let present: HashSet<&str> = found.iter().map(|f| f.relative.as_str()).collect();
    let missing = known
        .keys()
        .filter(|k| !present.contains(k.as_str()))
        .cloned()
        .collect::<Vec<_>>();
    let todo: Vec<&Found> = found
        .iter()
        .filter(|f| {
            known
                .get(&f.relative)
                .map(|k| {
                    k.track_id.is_empty()
                        || k.size != f.entry.size
                        || k.mtime_ns != f.entry.mtime_ns
                })
                .unwrap_or(true)
        })
        .collect();
    update(root_id, |s| {
        s.total = todo.len();
        s.missing = missing.len();
    });
    for (done, file) in todo.iter().enumerate() {
        let outcome = {
            let _guard = mutations.lock().await;
            crate::local_import::import_path(&store, &file.path, None).await
        };
        match outcome {
            Ok((track, was_update)) => {
                known.insert(
                    file.relative.clone(),
                    Entry {
                        track_id: track.id,
                        ..file.entry.clone()
                    },
                );
                update(root_id, |s| {
                    if was_update {
                        s.updated += 1
                    } else {
                        s.added += 1
                    }
                });
            }
            Err(error) => {
                // Keep the last successful fingerprint so the next scan retries.
                update(root_id, |s| {
                    s.failed += 1;
                    s.first_error
                        .get_or_insert(error.chars().take(300).collect());
                });
            }
        }
        update(root_id, |s| s.done = done + 1);
        if (done + 1) % SAVE_EVERY == 0 {
            save(&store, root_id, &known);
            on_change();
        }
    }
    for gone in &missing {
        known.remove(gone);
    }
    save(&store, root_id, &known);
    update(root_id, |s| {
        s.state = "done".into();
        s.finished_at_ms = Some(chrono::Utc::now().timestamp_millis());
    });
    on_change();
}

// ---- watching ----

fn watchers() -> &'static Mutex<HashMap<String, notify::RecommendedWatcher>> {
    static WATCHERS: OnceLock<Mutex<HashMap<String, notify::RecommendedWatcher>>> = OnceLock::new();
    WATCHERS.get_or_init(Default::default)
}

/// Stop watching a root that was removed.
pub fn unwatch(root_id: &str) {
    if let Ok(mut all) = watchers().lock() {
        all.remove(root_id);
    }
    if let Ok(mut all) = statuses().lock() {
        all.remove(root_id);
    }
}

/// Index a registered root now and keep it current: a diff pass, then one more after every burst of file changes.
/// Must be called inside the host's tokio runtime.
pub fn start_root(ctx: &crate::ServiceCtx, root_id: &str, root: &Path) {
    use notify::{RecursiveMode, Watcher};
    let (store, mutations) = (ctx.store.clone(), ctx.mutations.clone());
    let notifier = ctx.clone();
    let (id, path) = (root_id.to_owned(), root.to_path_buf());
    // One pending "something changed" is all a pass needs: further events while one is pending add nothing.
    let (tx, mut rx) = tokio::sync::mpsc::channel::<()>(1);
    let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if event.is_ok_and(|e| !e.kind.is_access()) {
            let _ = tx.try_send(());
        }
    });
    if let Ok(mut watcher) = watcher {
        if watcher.watch(root, RecursiveMode::Recursive).is_ok() {
            if let Ok(mut all) = watchers().lock() {
                all.insert(root_id.to_owned(), watcher);
            }
        }
    }
    tokio::spawn(async move {
        loop {
            if claim(&id) {
                loop {
                    index_root_path(store.clone(), mutations.clone(), &id, &path, || {
                        notifier.notify_library()
                    })
                    .await;
                    if !release(&id) {
                        break;
                    }
                    claim(&id);
                }
            }
            // Sleep until something changes, then until the folder has been quiet for a moment.
            if rx.recv().await.is_none() {
                return;
            }
            let burst_started = std::time::Instant::now();
            while burst_started.elapsed() < MAX_DEBOUNCE
                && tokio::time::timeout(DEBOUNCE, rx.recv())
                    .await
                    .is_ok_and(|m| m.is_some())
            {}
            let still_watched = watchers()
                .lock()
                .map(|w| w.contains_key(&id))
                .unwrap_or(false);
            if !still_watched {
                return;
            }
        }
    });
}

// ---- granted Android folders (no watcher; no path) ----

/// One diff pass over a granted folder: documents that are new are read (tags, duration) in batches, documents
/// that are gone are noted through the host's availability check. Nothing already imported is read again.
pub async fn index_saf(
    store: Arc<Store>,
    mutations: Arc<tokio::sync::Mutex<()>>,
    host: Arc<dyn SafLibraryHost>,
    folder: SafFolder,
    on_change: impl Fn(),
) {
    let root_id = format!("{}{}", crate::saf_library::ROOT_PREFIX, folder.id);
    update(&root_id, |s| {
        *s = FolderIndexStatus {
            root_id: root_id.clone(),
            state: "indexing".into(),
            ..Default::default()
        };
    });
    let mut total_new = None;
    let mut visited = crate::saf_library::ImportVisited::default();
    loop {
        let batch = {
            let _guard = mutations.lock().await;
            crate::saf_library::import_folder_resuming(
                &store,
                host.clone(),
                &folder,
                50,
                &mut visited,
            )
            .await
        };
        match batch {
            Ok(batch) => {
                let total =
                    *total_new.get_or_insert(batch.imported + batch.failed + batch.remaining);
                update(&root_id, |s| {
                    s.added += batch.imported;
                    s.failed = batch.failed;
                    s.total = total;
                    s.done = s.added + s.failed;
                    if let Some(error) = &batch.first_error {
                        s.first_error.get_or_insert(error.clone());
                    }
                });
                if batch.imported > 0 {
                    on_change();
                }
                if batch.remaining == 0 {
                    break;
                }
            }
            Err(error) => {
                update(&root_id, |s| {
                    s.state = "failed".into();
                    s.first_error = Some(error);
                });
                return;
            }
        }
    }
    let checked = store.clone();
    let missing =
        tokio::task::spawn_blocking(move || crate::saf_library::refresh_availability(&checked))
            .await
            .unwrap_or(0);
    update(&root_id, |s| {
        s.missing = missing;
        s.state = "done".into();
        s.finished_at_ms = Some(chrono::Utc::now().timestamp_millis());
    });
    on_change();
}

/// Index one folder in the background by its root id (`saf:<id>` for a granted folder, else a registered root).
/// Starts nothing and returns false when a pass for it is already running (that pass runs once more when done).
pub fn index_folder(ctx: &crate::ServiceCtx, root_id: &str) -> Result<bool, String> {
    if let Some(folder_id) = crate::saf_library::folder_id_of_root(root_id) {
        let host = crate::saf_library::host().ok_or("This device has no granted folders")?;
        let folder = host
            .folders()?
            .into_iter()
            .find(|f| f.id == folder_id)
            .ok_or("That folder is not granted")?;
        if !claim(root_id) {
            return Ok(false);
        }
        let (store, mutations, notifier, id) = (
            ctx.store.clone(),
            ctx.mutations.clone(),
            ctx.clone(),
            root_id.to_owned(),
        );
        tokio::spawn(async move {
            loop {
                index_saf(
                    store.clone(),
                    mutations.clone(),
                    host.clone(),
                    folder.clone(),
                    || notifier.notify_library(),
                )
                .await;
                if !release(&id) {
                    break;
                }
                claim(&id);
            }
        });
        return Ok(true);
    }
    let browser = ctx
        .directory_browser
        .clone()
        .ok_or("Folder browsing is not available on this host")?;
    let root = browser
        .roots()?
        .into_iter()
        .find(|r| r.id == root_id)
        .ok_or("Directory root not found")?;
    let known = watchers()
        .lock()
        .map(|w| w.contains_key(root_id))
        .unwrap_or(false);
    if known {
        // Watched: the pass runs now through the same loop a file event would use.
        if !claim(root_id) {
            return Ok(false);
        }
        let (store, mutations, notifier, id, path) = (
            ctx.store.clone(),
            ctx.mutations.clone(),
            ctx.clone(),
            root_id.to_owned(),
            PathBuf::from(&root.path),
        );
        tokio::spawn(async move {
            loop {
                index_root_path(store.clone(), mutations.clone(), &id, &path, || {
                    notifier.notify_library()
                })
                .await;
                if !release(&id) {
                    break;
                }
                claim(&id);
            }
        });
        return Ok(true);
    }
    start_root(ctx, root_id, Path::new(&root.path));
    Ok(true)
}

/// Index every folder this host has, once at start: registered roots (and watch them) and granted folders.
/// Must be called inside the host's tokio runtime.
pub fn start_all(ctx: &crate::ServiceCtx) {
    crate::local_import::start_backfill(&ctx.store, &ctx.mutations);
    if let Some(browser) = &ctx.directory_browser {
        for root in browser.roots().unwrap_or_default() {
            let _ = index_folder(ctx, &root.id);
        }
    }
    if let Some(host) = crate::saf_library::host() {
        for folder in host.folders().unwrap_or_default() {
            let _ = index_folder(
                ctx,
                &format!("{}{}", crate::saf_library::ROOT_PREFIX, folder.id),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::saf_library::SafAudio;

    /// One second of 8 kHz mono silence as a WAV with an INFO title (and artist) tag.
    fn wav(title: &str) -> Vec<u8> {
        wav_of(title, 16000)
    }

    fn wav_of(title: &str, data_len: usize) -> Vec<u8> {
        let data = vec![0u8; data_len];
        let info = |id: &[u8; 4], text: &str| {
            let mut bytes = text.as_bytes().to_vec();
            bytes.push(0);
            if bytes.len() % 2 == 1 {
                bytes.push(0);
            }
            let mut chunk = id.to_vec();
            chunk.extend((bytes.len() as u32).to_le_bytes());
            chunk.extend(bytes);
            chunk
        };
        let mut list = b"INFO".to_vec();
        list.extend(info(b"INAM", title));
        list.extend(info(b"IART", "Tester"));
        let mut out = b"RIFF".to_vec();
        out.extend((4 + 24 + 8 + data.len() as u32 + 8 + list.len() as u32).to_le_bytes());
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
        out.extend(b"LIST");
        out.extend((list.len() as u32).to_le_bytes());
        out.extend(list);
        out
    }

    #[test]
    fn index_skips_chapter_cache_without_deleting_it() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join(".burrata-staging/.chapter-source-cache");
        std::fs::create_dir_all(&cache).unwrap();
        let staged = cache.join("hash.opus");
        std::fs::write(&staged, b"cached").unwrap();
        std::fs::write(dir.path().join("song.opus"), b"music").unwrap();
        let mut found = Vec::new();
        walk(dir.path(), dir.path(), 0, &mut found);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].relative, "song.opus");
        found.clear();
        walk(&cache, &cache, 0, &mut found);
        assert!(found.is_empty());
        assert!(staged.exists());
    }

    fn have_ffprobe() -> bool {
        let ok = std::process::Command::new("ffprobe")
            .arg("-version")
            .output()
            .is_ok();
        if !ok {
            eprintln!("ffprobe not installed: skipping");
        }
        ok
    }

    fn open_store(dir: &Path) -> Arc<Store> {
        Arc::new(
            Store::open(
                &dir.join("library.db"),
                Arc::new(burrata_store::hooks::NoopStoreHooks),
            )
            .unwrap(),
        )
    }

    fn titles(store: &Store) -> Vec<String> {
        let mut titles: Vec<String> = store
            .list_assets()
            .unwrap()
            .into_iter()
            .map(|a| store.get_track(&a.recording_id).unwrap().unwrap().title)
            .collect();
        titles.sort();
        titles
    }

    #[tokio::test]
    async fn a_folder_indexes_itself_and_follows_added_retagged_and_vanished_files() {
        if !have_ffprobe() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("music");
        std::fs::create_dir_all(music.join("Artist")).unwrap();
        std::fs::write(music.join("Artist/a.wav"), wav("One")).unwrap();
        std::fs::write(music.join("b.wav"), wav("Two")).unwrap();
        std::fs::write(music.join("notes.txt"), b"not audio").unwrap();
        let store = open_store(dir.path());
        let mutations = Arc::new(tokio::sync::Mutex::new(()));
        let pass = || async {
            index_root_path(store.clone(), mutations.clone(), "r1", &music, || {}).await;
            status(Some("r1")).remove(0)
        };

        // Adding the folder: its files become tracks, read in place (the library points at the file, nothing is copied).
        let first = pass().await;
        assert_eq!(
            (first.state.as_str(), first.total, first.added, first.failed),
            ("done", 2, 2, 0),
            "{:?}",
            first.first_error
        );
        assert_eq!(titles(&store), ["One", "Two"]);
        let canonical = std::fs::canonicalize(&music).unwrap();
        for asset in store.list_assets().unwrap() {
            assert!(
                Path::new(&asset.path).starts_with(&canonical),
                "{}",
                asset.path
            );
        }

        // Nothing changed: a pass reads nothing.
        let again = pass().await;
        assert_eq!((again.total, again.added, again.updated), (0, 0, 0));

        // A new file appears.
        std::fs::write(music.join("Artist/c.wav"), wav("Three")).unwrap();
        let added = pass().await;
        assert_eq!((added.total, added.added), (1, 1));
        assert_eq!(titles(&store), ["One", "Three", "Two"]);

        // A file is retagged: its track gets the new tags, no second track appears.
        std::fs::write(music.join("Artist/a.wav"), wav("Uno (remastered)")).unwrap();
        let retagged = pass().await;
        assert_eq!(
            (retagged.total, retagged.updated, retagged.added),
            (1, 1, 0)
        );
        assert_eq!(titles(&store), ["Three", "Two", "Uno (remastered)"]);

        // A file vanishes: it is reported, and its track is kept (shown unavailable), never deleted.
        std::fs::remove_file(music.join("b.wav")).unwrap();
        let gone = pass().await;
        assert_eq!((gone.total, gone.missing), (0, 1));
        assert_eq!(titles(&store).len(), 3);
        // It was dropped from the index, so the next pass does not count it again.
        assert_eq!(pass().await.missing, 0);
    }

    #[tokio::test]
    async fn replaced_audio_is_a_new_track_and_a_retag_keeps_manual_edits() {
        if !have_ffprobe() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("music");
        std::fs::create_dir_all(&music).unwrap();
        std::fs::write(music.join("song.wav"), wav("Original")).unwrap();
        let store = open_store(dir.path());
        let mutations = Arc::new(tokio::sync::Mutex::new(()));
        let pass = || async {
            index_root_path(store.clone(), mutations.clone(), "r2", &music, || {}).await;
            status(Some("r2")).remove(0)
        };
        assert_eq!(pass().await.added, 1);
        let original = store.list_assets().unwrap().remove(0);

        // The user's own edit of the title.
        let mut edited = store.get_track(&original.track.id).unwrap().unwrap();
        edited.title = "My title".into();
        store.update_track(&edited).unwrap();

        // A tag-only change updates the file digest and the album, and never overwrites the user's title.
        let mut retagged = wav("Tagged by someone else");
        retagged.extend_from_slice(b"");
        std::fs::write(music.join("song.wav"), &retagged).unwrap();
        let second = pass().await;
        assert_eq!(
            (second.updated, second.added),
            (1, 0),
            "{:?}",
            second.first_error
        );
        let assets = store.list_assets().unwrap();
        assert_eq!(assets.len(), 1);
        assert_ne!(assets[0].hash, original.hash);
        assert_eq!(assets[0].id, original.id);
        assert_eq!(
            store.get_track(&original.track.id).unwrap().unwrap().title,
            "My title"
        );

        // Identical codec and duration, different samples.
        let mut different = wav("Other song");
        different[100] = 42;
        std::fs::write(music.join("song.wav"), different).unwrap();
        let third = pass().await;
        assert_eq!(
            (third.added, third.updated),
            (1, 0),
            "{:?}",
            third.first_error
        );
        let assets = store.list_assets().unwrap();
        assert_eq!(assets.len(), 2);
        let old = assets.iter().find(|a| a.id == original.id).unwrap();
        let new = assets.iter().find(|a| a.id != original.id).unwrap();
        assert_ne!(old.track.id, new.track.id);
        assert!(
            !Path::new(&old.path).exists(),
            "old record must stop claiming the new file"
        );
        assert!(Path::new(&new.path).exists());
        assert_eq!(
            store.get_track(&original.track.id).unwrap().unwrap().title,
            "My title"
        );
        assert_eq!(
            store.get_track(&new.track.id).unwrap().unwrap().title,
            "Other song"
        );
    }

    #[tokio::test]
    async fn legacy_replacement_can_be_dismissed_without_inheriting_identity() {
        if !have_ffprobe() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        // Imports store the canonical path.
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let store = open_store(dir.path());
        let path = root.join("master.wav");
        let mut bytes = wav("Same title");
        std::fs::write(&path, &bytes).unwrap();
        let hash = burrata_core::file_identity::hash_file(&path).unwrap();
        let first = crate::local_import::inspect(&path, &store).await.unwrap();
        let legacy = crate::local_import::imported_asset(&path, hash, first);
        store.save_asset(&legacy).unwrap();
        bytes[100] = 42;
        std::fs::write(&path, bytes).unwrap();
        let (new, updated) = crate::local_import::import_path(&store, &path, None)
            .await
            .unwrap();
        assert!(!updated);
        assert_ne!(new.id, legacy.track.id);
        let page = crate::handlers::catalog_enrichment::list(
            &store,
            &serde_json::json!({"status":"suggested"}),
        )
        .unwrap();
        assert_eq!(page["items"][0]["match"]["targetId"], legacy.track.id);
        use burrata_providers::youtube_enrichment_apply as apply;
        assert_eq!(apply::dismiss(&store, &new.id).unwrap().state, "dismissed");
        assert!(apply::accept(&store, &new.id).is_err());
        assert_ne!(
            store.recording_id(&new.id).unwrap(),
            store.recording_id(&legacy.track.id).unwrap()
        );
    }

    #[tokio::test]
    async fn legacy_retag_requires_explicit_reversible_merge() {
        if !have_ffprobe() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        // Imports store the canonical path.
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let store = open_store(dir.path());
        let path = root.join("legacy.wav");
        std::fs::write(&path, wav("First Song")).unwrap();
        let hash = burrata_core::file_identity::hash_file(&path).unwrap();
        let first = crate::local_import::inspect(&path, &store).await.unwrap();
        let legacy = crate::local_import::imported_asset(&path, hash, first);
        store.save_asset(&legacy).unwrap();
        let mut manual = store.get_track(&legacy.track.id).unwrap().unwrap();
        store.set_favorite(&manual, true).unwrap();
        let playlist = store.create_collection("Retags").unwrap();
        store
            .append_playlist_entries(&playlist.id, std::slice::from_ref(&manual))
            .unwrap();
        manual.title = "Personal title".into();
        store.update_track(&manual).unwrap();
        let import = || crate::local_import::import_path(&store, &path, None);
        let mut bytes = wav("FIRST - song");
        std::fs::write(&path, &bytes).unwrap();
        let (track, updated) = import().await.unwrap();
        assert!(!updated);
        assert_ne!(track.id, legacy.track.id);
        assert_eq!(store.list_assets().unwrap().len(), 2);
        let old = store.recording_id(&legacy.track.id).unwrap();
        let new = store.recording_id(&track.id).unwrap();
        assert_ne!(old, new);
        let suggestions = store.list_enrichments("suggested", 50, 0).unwrap();
        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].track_id, track.id);
        assert_eq!(suggestions[0].matched["targetId"], legacy.track.id);
        use burrata_providers::youtube_enrichment_apply as apply;
        assert!(!store
            .playlist_asset_paths("favorites")
            .unwrap()
            .contains(&legacy.path));
        assert!(apply::accept(&store, &track.id).is_err());
        assert!(apply::accept_revision(&store, &track.id, Some("stale")).is_err());
        assert_eq!(
            apply::accept_revision(&store, &track.id, Some(&suggestions[0].updated_at))
                .unwrap()
                .state,
            "applied"
        );
        assert_eq!(store.recording_id(&track.id).unwrap(), old);
        assert_eq!(
            store.get_track(&legacy.track.id).unwrap().unwrap().title,
            manual.title
        );
        for id in ["favorites", playlist.id.as_str()] {
            assert!(store
                .playlist_asset_paths(id)
                .unwrap()
                .contains(&legacy.path));
        }
        store.set_disposition(&manual, Some("shortlist")).unwrap();
        assert_eq!(apply::undo(&store, &track.id).unwrap().state, "undone");
        assert_eq!(
            store
                .get_track(&manual.id)
                .unwrap()
                .unwrap()
                .disposition
                .as_deref(),
            Some("shortlist")
        );
        assert_eq!(store.recording_id(&track.id).unwrap(), new);
        for id in ["favorites", playlist.id.as_str()] {
            assert!(!store
                .playlist_asset_paths(id)
                .unwrap()
                .contains(&legacy.path));
        }
        bytes[100] = 42;
        std::fs::write(&path, bytes).unwrap();
        let (next, updated) = import().await.unwrap();
        assert!(!updated);
        assert_ne!(next.id, track.id);
        assert!(store.get_enrichment(&next.id).unwrap().is_none());
    }

    #[tokio::test]
    async fn startup_backfill_yields_to_foreground_mutations() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path());
        let path = dir.path().join("startup.wav");
        std::fs::write(&path, wav("Startup")).unwrap();
        let hash = burrata_core::file_identity::hash_file(&path).unwrap();
        let legacy = crate::local_import::imported_asset(&path, hash.clone(), Default::default());
        store.save_asset(&legacy).unwrap();
        let mutations = Arc::new(tokio::sync::Mutex::new(()));
        let _scan = mutations.lock().await;
        crate::local_import::start_backfill(&store, &mutations);
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        assert!(store.local_audio_hash(&hash).unwrap().is_none());
        drop(_scan);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while store.local_audio_hash(&hash).unwrap().is_none() {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("resume after scan");
    }

    #[test]
    fn rr6_backfill_retries_missing_but_remembers_unsupported_digests() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path());
        for name in ["invalid", "missing"] {
            let path = dir.path().join(format!("{name}.wav"));
            std::fs::write(
                &path,
                if name == "missing" {
                    wav("Recovered")
                } else {
                    name.as_bytes().to_vec()
                },
            )
            .unwrap();
            let digest = burrata_core::file_identity::hash_file(&path).unwrap();
            let asset = crate::local_import::imported_asset(&path, digest, Default::default());
            store.save_asset(&asset).unwrap();
            if name == "missing" {
                std::fs::rename(&path, path.with_extension("moved")).unwrap();
            }
        }
        assert_eq!(
            store
                .audio_backfill_page("")
                .unwrap()
                .iter()
                .filter(|r| r.1.is_some())
                .count(),
            2
        );
        crate::local_import::backfill_batch(&store, 2).unwrap();
        drop(store);
        assert!(open_store(dir.path())
            .audio_backfill_page("")
            .unwrap()
            .iter()
            .all(|r| r.1.is_none()));
        let store = open_store(dir.path());
        let path = dir.path().join("missing.wav");
        std::fs::rename(path.with_extension("moved"), &path).unwrap();
        let digest = burrata_core::file_identity::hash_file(&path).unwrap();
        // Advance the persistent deadline without waiting a minute in the test.
        assert!(matches!(
            store.audio_backfill_retry_delay().unwrap(),
            Some(2..=60)
        ));
        let conn = store.lock_connection().unwrap();
        assert_eq!(
            conn.execute(
                "UPDATE local_audio_retries SET retry_at=0 WHERE retry_at>unixepoch()",
                []
            )
            .unwrap(),
            1
        );
        drop(conn);
        assert_eq!(
            store
                .audio_backfill_page("")
                .unwrap()
                .iter()
                .filter(|r| r.1.is_some())
                .count(),
            1
        );
        crate::local_import::backfill_batch(&store, 2).unwrap();
        crate::local_import::backfill_batch(&store, 2).unwrap();
        assert!(store.local_audio_hash(&digest).unwrap().is_some());
        assert_eq!(store.audio_backfill_retry_delay().unwrap(), None);
    }

    #[tokio::test]
    async fn legacy_backfill_resumes_and_rejects_changed_bytes() {
        if !have_ffprobe() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path());
        let mut hashes = Vec::new();
        for i in 0..3 {
            let path = dir.path().join(format!("legacy-{i}.wav"));
            std::fs::write(&path, wav(&format!("Song {i}"))).unwrap();
            let hash = burrata_core::file_identity::hash_file(&path).unwrap();
            let first = crate::local_import::inspect(&path, &store).await.unwrap();
            let mut legacy = crate::local_import::imported_asset(&path, hash.clone(), first);
            legacy.id = format!("asset-{i}");
            store.save_asset(&legacy).unwrap();
            hashes.push(hash);
            if i == 1 {
                std::fs::write(&path, wav("Changed")).unwrap();
            }
        }
        let seen = |s: &Store| {
            hashes
                .iter()
                .map(|h| s.local_audio_hash(h).unwrap().is_some())
                .collect::<Vec<_>>()
        };
        crate::local_import::backfill_batch(&store, 2).unwrap();
        assert_eq!(seen(&store), [true, false, false]);
        drop(store);
        let store = open_store(dir.path());
        crate::local_import::backfill_batch(&store, 1).unwrap();
        assert_eq!(seen(&store), [true, false, true]);
        assert!(!crate::local_import::backfill_batch(&store, 1).unwrap());
        // A previously unavailable original can be retried on the next sweep.
        std::fs::write(dir.path().join("legacy-1.wav"), wav("Song 1")).unwrap();
        crate::local_import::backfill_batch(&store, 1).unwrap();
        assert_eq!(seen(&store), [true, true, true]);
    }

    #[tokio::test]
    async fn legacy_audio_evidence_requires_matching_original_bytes() {
        if !have_ffprobe() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        // Imports store the canonical path.
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let store = open_store(dir.path());
        for backfill in [false, true] {
            let path = root.join(format!("legacy-{backfill}.wav"));
            std::fs::write(&path, wav(&format!("Original {backfill}"))).unwrap();
            let import = || crate::local_import::import_path(&store, &path, None);
            let hash = burrata_core::file_identity::hash_file(&path).unwrap();
            let first = crate::local_import::inspect(&path, &store).await.unwrap();
            let legacy = crate::local_import::imported_asset(&path, hash, first);
            store.save_asset(&legacy).unwrap();
            let first = legacy.track;
            if backfill {
                assert_eq!(import().await.unwrap().0.id, first.id);
            }
            std::fs::write(&path, wav(&format!("New tags {backfill}"))).unwrap();
            let (next, updated) = import().await.unwrap();
            assert_eq!((next.id == first.id, updated), (backfill, backfill));
        }
    }

    #[tokio::test]
    async fn failed_replacement_is_atomic_and_retried() {
        if !have_ffprobe() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("music");
        std::fs::create_dir_all(&music).unwrap();
        let path = music.join("song.wav");
        std::fs::write(&path, wav("Original")).unwrap();
        let store = open_store(dir.path());
        let mutations = Arc::new(tokio::sync::Mutex::new(()));
        let pass = || async {
            index_root_path(store.clone(), mutations.clone(), "retry", &music, || {}).await;
            status(Some("retry")).remove(0)
        };
        assert_eq!(pass().await.added, 1);
        let original = store.list_assets().unwrap().remove(0);
        let db = rusqlite::Connection::open(dir.path().join("library.db")).unwrap();
        db.execute_batch(
            "CREATE TRIGGER reject_import BEFORE INSERT ON local_assets
            BEGIN SELECT RAISE(ABORT, 'test failure'); END;",
        )
        .unwrap();
        std::fs::write(&path, wav_of("Other", 48000)).unwrap();
        assert_eq!(pass().await.failed, 1);
        let after = store.list_assets().unwrap().remove(0);
        db.execute_batch("DROP TRIGGER reject_import").unwrap();
        let retry = pass().await;
        assert_eq!((after.path, retry.added), (original.path, 1));
        assert_eq!(store.list_assets().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn moved_file_scanned_before_replaced_original_keeps_its_locator() {
        if !have_ffprobe() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        // Imports store the canonical path.
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let store = open_store(dir.path());
        let a = root.join("a.wav");
        let c = root.join("c.wav");
        std::fs::write(&a, wav("Original")).unwrap();
        let (old, _) = crate::local_import::import_path(&store, &a, None)
            .await
            .unwrap();
        std::fs::rename(&a, &c).unwrap();
        std::fs::write(&a, wav_of("Replacement", 32000)).unwrap();
        let (moved, _) = crate::local_import::import_path(&store, &c, None)
            .await
            .unwrap();
        let (new, _) = crate::local_import::import_path(&store, &a, None)
            .await
            .unwrap();
        assert_ne!(new.id, old.id);
        assert_eq!(moved.id, old.id);
        assert_eq!(
            store
                .get_asset_by_path(&c.to_string_lossy())
                .unwrap()
                .unwrap()
                .track
                .id,
            old.id
        );
        assert_eq!(store.list_assets().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn swapped_files_follow_both_recordings() {
        if !have_ffprobe() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        // Imports store the canonical path.
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let music = root.join("music");
        std::fs::create_dir_all(&music).unwrap();
        let a = music.join("a.wav");
        let b = music.join("b.wav");
        std::fs::write(&a, wav("First")).unwrap();
        std::fs::write(&b, wav_of("Second", 32000)).unwrap();
        let store = open_store(dir.path());
        let mutations = Arc::new(tokio::sync::Mutex::new(()));
        let pass = || index_root_path(store.clone(), mutations.clone(), "swap", &music, || {});
        pass().await;
        let before = store.list_assets().unwrap();
        assert_eq!(before.len(), 2);
        std::fs::write(&a, wav_of("Second", 32000)).unwrap();
        std::fs::write(&b, wav("First")).unwrap();
        pass().await;
        pass().await;
        assert_eq!(status(Some("swap"))[0].total, 0);
        assert_eq!(store.list_assets().unwrap().len(), 2);
        for old in before {
            let path = if old.path.ends_with("a.wav") { &b } else { &a };
            let now = store
                .get_asset_by_path(&path.to_string_lossy())
                .unwrap()
                .unwrap();
            assert_eq!(
                (now.id, now.hash, now.track.id),
                (old.id, old.hash, old.track.id)
            );
        }
    }

    #[tokio::test]
    async fn a_renamed_file_moves_its_registered_asset() {
        if !have_ffprobe() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("music");
        std::fs::create_dir_all(&music).unwrap();
        std::fs::write(music.join("old.wav"), wav("Song")).unwrap();
        let store = open_store(dir.path());
        let mutations = Arc::new(tokio::sync::Mutex::new(()));
        index_root_path(store.clone(), mutations.clone(), "r3", &music, || {}).await;
        let before = store.list_assets().unwrap().remove(0);
        std::fs::rename(music.join("old.wav"), music.join("new.wav")).unwrap();
        index_root_path(store.clone(), mutations.clone(), "r3", &music, || {}).await;
        let assets = store.list_assets().unwrap();
        assert_eq!(assets.len(), 1);
        assert_eq!(assets[0].id, before.id);
        assert!(assets[0].path.ends_with("new.wav"), "{}", assets[0].path);
        assert!(Path::new(&assets[0].path).exists());
    }

    #[cfg(unix)]
    struct FakeDocuments {
        dir: PathBuf,
        names: Mutex<Vec<String>>,
    }
    #[cfg(unix)]
    impl SafLibraryHost for FakeDocuments {
        fn folders(&self) -> Result<Vec<SafFolder>, String> {
            Ok(vec![SafFolder {
                id: "f1".into(),
                label: "Music".into(),
            }])
        }
        fn scan(&self, _: &str) -> Result<Vec<SafAudio>, String> {
            Ok(self
                .names
                .lock()
                .unwrap()
                .iter()
                .map(|name| SafAudio {
                    locator: format!("doc:{name}"),
                    relative_path: format!("Album/{name}"),
                    size: std::fs::metadata(self.dir.join(name))
                        .map(|m| m.len())
                        .unwrap_or(0),
                    modified_ms: 1,
                    mime: "audio/wav".into(),
                })
                .collect())
        }
        fn remove(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn delete(&self, _: &str) -> Result<(), String> {
            Err("not allowed".into())
        }
        fn open(&self, locator: &str) -> Result<std::fs::File, String> {
            let name = locator.strip_prefix("doc:").unwrap_or(locator);
            std::fs::File::open(self.dir.join(name)).map_err(|e| e.to_string())
        }
    }

    // Granted documents are probed through a Unix descriptor inherited by ffprobe.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_granted_folder_reads_only_the_documents_it_has_not_seen() {
        if !have_ffprobe() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("one.wav"), wav("One")).unwrap();
        std::fs::write(dir.path().join("two.wav"), wav("Two")).unwrap();
        let store = open_store(dir.path());
        let host = Arc::new(FakeDocuments {
            dir: dir.path().to_path_buf(),
            names: Mutex::new(vec!["one.wav".into(), "two.wav".into()]),
        });
        let mutations = Arc::new(tokio::sync::Mutex::new(()));
        let folder = SafFolder {
            id: "f1".into(),
            label: "Music".into(),
        };
        let pass = || async {
            index_saf(
                store.clone(),
                mutations.clone(),
                host.clone(),
                folder.clone(),
                || {},
            )
            .await;
            status(Some("saf:f1")).remove(0)
        };
        let first = pass().await;
        assert_eq!(
            (first.state.as_str(), first.added, first.failed),
            ("done", 2, 0),
            "{:?}",
            first.first_error
        );
        assert_eq!(titles(&store), ["One", "Two"]);
        // Resuming the app with nothing new reads nothing.
        let resume = pass().await;
        assert_eq!((resume.added, resume.failed), (0, 0));
        // A document added to the folder while the app was closed is the only one read.
        std::fs::write(dir.path().join("three.wav"), wav("Three")).unwrap();
        host.names.lock().unwrap().push("three.wav".into());
        let later = pass().await;
        assert_eq!((later.added, later.total), (1, 1));
        assert_eq!(titles(&store), ["One", "Three", "Two"]);
    }

    // Fifty duplicates of an already registered song in front of a new one must not hide the new one.
    #[cfg(unix)]
    #[tokio::test]
    async fn duplicates_ahead_of_a_new_document_do_not_stall_a_granted_folder() {
        if !have_ffprobe() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let mut names = Vec::new();
        for i in 0..55 {
            let name = format!("a{i:02}.wav");
            std::fs::write(dir.path().join(&name), wav("Same")).unwrap();
            names.push(name);
        }
        std::fs::write(dir.path().join("z.wav"), wav_of("Fresh", 32000)).unwrap();
        names.push("z.wav".into());
        let store = open_store(dir.path());
        let host = Arc::new(FakeDocuments {
            dir: dir.path().to_path_buf(),
            names: Mutex::new(names),
        });
        index_saf(
            store.clone(),
            Arc::new(tokio::sync::Mutex::new(())),
            host,
            SafFolder {
                id: "f2".into(),
                label: "Music".into(),
            },
            || {},
        )
        .await;
        assert_eq!(titles(&store), ["Fresh", "Same"]);
    }

    #[tokio::test]
    async fn the_status_of_an_unknown_folder_is_idle() {
        let status = status(Some("nowhere"));
        assert_eq!(status[0].state, "idle");
    }
}
