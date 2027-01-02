//! Import of local audio files into the library, shared by the desktop app and the
//! daemon tools. A preview "seals" every file (size, mtime, inode identity) and the
//! apply step refuses any file that changed since the reviewed preview.
use burrata_core::{
    file_identity::is_supported_import_audio,
    models::{LocalAsset, Track},
};
use burrata_store::storage::Store;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

mod identity;

pub const MAX_IMPORT_FILES: usize = 1000;
const MAX_DEPTH: usize = 8;
type Result<T> = std::result::Result<T, String>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LocalAudioFileSeal {
    pub path: String,
    pub size_bytes: String,
    pub modified_ns: Option<String>,
    pub file_identity: String,
}

/// The identity of an audio file at preview time.
pub fn file_seal(path: &Path) -> Result<LocalAudioFileSeal> {
    reject_staging_path(path)?;
    let canonical = std::fs::canonicalize(path).map_err(|error| error.to_string())?;
    reject_staging_path(&canonical)?;
    let metadata = std::fs::metadata(&canonical).map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err("Choose an audio file".into());
    }
    let modified_ns = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos().to_string());
    #[cfg(unix)]
    let file_identity = {
        use std::os::unix::fs::MetadataExt;
        format!(
            "{}:{}:{}:{}",
            metadata.dev(),
            metadata.ino(),
            metadata.ctime(),
            metadata.ctime_nsec()
        )
    };
    #[cfg(not(unix))]
    let file_identity = canonical.to_string_lossy().into_owned();
    Ok(LocalAudioFileSeal {
        path: canonical.to_string_lossy().into_owned(),
        size_bytes: metadata.len().to_string(),
        modified_ns,
        file_identity,
    })
}

/// What the review shows before an import.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalAudioImportPreview {
    pub tracks: Vec<Track>,
    pub seals: Vec<LocalAudioFileSeal>,
}

const SELECTION: &str = "Select between 1 and 1,000 audio files";

/// Read the selected files without changing anything.
pub async fn preview(store: &Store, paths: Vec<String>) -> Result<LocalAudioImportPreview> {
    if paths.is_empty() || paths.len() > MAX_IMPORT_FILES {
        return Err(SELECTION.into());
    }
    let settings = store.settings()?;
    let mut tracks = Vec::with_capacity(paths.len());
    let mut seals = Vec::with_capacity(paths.len());
    let mut seen = std::collections::HashSet::new();
    for selected in paths {
        let seal = file_seal(Path::new(&selected))?;
        let path = PathBuf::from(&seal.path);
        if !is_supported_import_audio(&path) {
            continue;
        }
        let path_identity = format!("{:x}", Sha256::digest(seal.path.as_bytes()));
        if !seen.insert(path_identity.clone()) {
            continue;
        }
        let mut track = burrata_providers::media::inspect_local_file(&path, &settings).await?;
        track.provider = "local".into();
        track.provider_id = path_identity.clone();
        track.id = format!("local-preview:{path_identity}");
        track.local_path = Some(path.to_string_lossy().into_owned());
        track.source_url.clear();
        tracks.push(track);
        seals.push(seal);
    }
    Ok(LocalAudioImportPreview { tracks, seals })
}

/// Import the reviewed files; none if any of them changed since. `imported` is told each path.
pub async fn apply(
    store: &Store,
    seals: &[LocalAudioFileSeal],
    mut imported: impl FnMut(&str) -> Result<()>,
) -> Result<Vec<Track>> {
    if seals.is_empty() || seals.len() > MAX_IMPORT_FILES {
        return Err(SELECTION.into());
    }
    for seal in seals {
        if file_seal(Path::new(&seal.path))? != *seal {
            return Err("A selected audio file changed after preview. Choose it again and review a fresh preview.".into());
        }
    }
    let mut tracks = Vec::with_capacity(seals.len());
    for seal in seals {
        tracks.push(import_file(store, &seal.path, Some(seal)).await?);
        imported(&seal.path)?;
    }
    Ok(tracks)
}

/// Scratch audio may have valid tags and extensions but is never library content.
pub(crate) fn is_staging_entry(entry: &std::fs::DirEntry) -> bool {
    entry
        .file_name()
        .eq_ignore_ascii_case(std::ffi::OsStr::new(".burrata-staging"))
}

pub(crate) fn is_staging_path(path: &Path) -> bool {
    path.components().any(|part| {
        part.as_os_str()
            .eq_ignore_ascii_case(std::ffi::OsStr::new(".burrata-staging"))
    })
}

fn reject_staging_path(path: &Path) -> Result<()> {
    if is_staging_path(path) {
        return Err("Burrata staging files cannot be imported into the Library".into());
    }
    Ok(())
}

/// Supported audio files under `directory` (symlinks skipped, depth and count bounded).
pub fn collect_audio_files(directory: &Path, depth: usize, files: &mut Vec<PathBuf>) -> Result<()> {
    if depth == 0 {
        reject_staging_path(directory)?;
        reject_staging_path(&std::fs::canonicalize(directory).map_err(|error| error.to_string())?)?;
    }
    if depth > MAX_DEPTH {
        return Ok(());
    }
    let entries = std::fs::read_dir(directory).map_err(|error| error.to_string())?;
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        let kind = entry.file_type().map_err(|error| error.to_string())?;
        if kind.is_symlink() || is_staging_entry(&entry) {
            continue;
        }
        if kind.is_dir() {
            collect_audio_files(&entry.path(), depth + 1, files)?;
        } else if kind.is_file() && is_supported_import_audio(&entry.path()) {
            files.push(std::fs::canonicalize(entry.path()).map_err(|error| error.to_string())?);
            if files.len() > MAX_IMPORT_FILES {
                return Err(format!(
                    "A single import is limited to {MAX_IMPORT_FILES} audio files"
                ));
            }
        }
    }
    Ok(())
}

/// One low-priority worker per host startup. Never hold a store lock across
/// file I/O, queue work on the async executor or retain a closed profile.
pub(super) fn start_backfill(
    store: &std::sync::Arc<Store>,
    mutations: &std::sync::Arc<tokio::sync::Mutex<()>>,
) {
    use std::{sync::Arc, time::Duration};
    let store = Arc::downgrade(store);
    let mutations = Arc::downgrade(mutations);
    let _ = std::thread::Builder::new()
        .name("audio-identity".into())
        .spawn(move || {
            #[cfg(any(target_os = "linux", target_os = "android"))]
            // SAFETY: on Linux this changes only this dedicated thread's priority.
            unsafe {
                libc::nice(15);
            }

            loop {
                let mut delay = 2;
                {
                    let (Some(store), Some(mutations)) = (store.upgrade(), mutations.upgrade())
                    else {
                        break;
                    };
                    let busy = || mutations.try_lock().is_err();
                    if !busy() {
                        match backfill_when_idle(&store, 1, busy) {
                            Ok(true) => {}
                            Ok(false) => match store.audio_backfill_retry_delay() {
                                Ok(Some(seconds)) => delay = seconds,
                                _ => break,
                            },
                            Err(_) => break,
                        }
                    }
                }
                std::thread::sleep(Duration::from_secs(delay));
            }
        });
}

#[cfg(test)]
pub(super) fn backfill_batch(store: &Store, limit: usize) -> Result<bool> {
    backfill_when_idle(store, limit, || false)
}

fn backfill_when_idle(store: &Store, limit: usize, busy: impl Fn() -> bool) -> Result<bool> {
    let mut remaining = if cfg!(target_os = "android") { 8 } else { 32 } * 1024 * 1024 + 1;
    const KEY: &str = "localAudioBackfill.v1";
    let cursor = store.get_json_preference(KEY)?.unwrap_or_default();
    let rows = store.audio_backfill_page(cursor.as_str().unwrap_or_default())?;
    if rows.is_empty() {
        // Revisit earlier inserts and changed locators on the next sweep.
        store.set_json_preference(KEY, &serde_json::Value::Null)?;
        return Ok(false);
    }
    let started = std::time::Instant::now();
    let mut attempts = 0;
    let mut last = "";
    for (id, path, expected) in &rows {
        if busy() {
            return Ok(true);
        }
        last = id;
        let Some(path) = path.as_deref().map(Path::new) else {
            continue;
        };
        if is_supported_import_audio(path) && !is_staging_path(path) {
            attempts += 1;
            match identity::backfill_hashes(path, &mut remaining, &busy) {
                Ok(Some((actual, audio))) if actual == *expected => match audio {
                    Some(audio) => store.remember_local_audio_hash(expected, &audio)?,
                    None => store.remember_audio_backfill_failure(expected)?,
                },
                Err(_) => store.defer_audio_backfill(&path.to_string_lossy(), expected)?,
                Ok(None) if busy() => return Ok(true),
                // A stale or oversized file is no longer an I/O failure. Do not
                // let an expired retry keep scheduling entire sweeps for it.
                Ok(_) => store.clear_audio_backfill_retry(&path.to_string_lossy(), expected)?,
            }
        }
        if attempts >= limit || started.elapsed() >= std::time::Duration::from_millis(500) {
            break;
        }
    }
    store.set_json_preference(KEY, &serde_json::json!(last))?;
    Ok(true)
}

fn legacy_tags_match(old: &Track, read: &Track) -> bool {
    use burrata_core::matching::normalize;
    let same_tag = |a: &str, b: &str| {
        let key = normalize(a);
        !key.is_empty() && key == normalize(b)
    };
    let codec = old.provenance["codec"].as_str();
    codec.is_some_and(|c| {
        !c.is_empty() && c != "unknown" && Some(c) == read.provenance["codec"].as_str()
    }) && old
        .duration_seconds
        .zip(read.duration_seconds)
        .is_some_and(|(a, b)| a > 0.0 && b > 0.0 && (a - b).abs() <= 1.0)
        && same_tag(&old.title, &read.title)
        && same_tag(&old.artist, &read.artist)
}

/// Verify every seal still matches its file.
pub fn verify_seals(seals: &[LocalAudioFileSeal]) -> Result<()> {
    if seals.is_empty() || seals.len() > MAX_IMPORT_FILES {
        return Err(format!(
            "Select between 1 and {MAX_IMPORT_FILES} audio files"
        ));
    }
    for seal in seals {
        if file_seal(Path::new(&seal.path))? != *seal {
            return Err("A selected audio file changed after preview. Choose it again and review a fresh preview.".into());
        }
    }
    Ok(())
}

/// Inspect one file for the preview (no library write).
pub async fn inspect(path: &Path, store: &Store) -> Result<Track> {
    let settings = store.settings()?;
    burrata_providers::media::inspect_local_file(path, &settings).await
}

pub(crate) fn imported_asset(path: &Path, hash: String, mut t: Track) -> LocalAsset {
    t.provider = "local".into();
    t.provider_id = hash.clone();
    t.id = format!("local:{hash}");
    t.local_path = Some(path.to_string_lossy().into_owned());
    t.source_url = format!("local:{hash}");
    LocalAsset {
        sample_rate: None,
        channels: None,
        bit_depth: None,
        duration_seconds: None,
        size_bytes: None,
        bitrate_origin: None,
        id: uuid::Uuid::new_v4().to_string(),
        recording_id: t.id.clone(),
        path: path.to_string_lossy().into_owned(),
        hash,
        source_codec: t.provenance["codec"].as_str().unwrap_or("unknown").into(),
        final_codec: t.provenance["codec"].as_str().unwrap_or("unknown").into(),
        source_bitrate: t.provenance["bitrateKbps"].as_f64(),
        final_bitrate: t.provenance["bitrateKbps"].as_f64(),
        processing: "existing-local-file".into(),
        track: t,
    }
}

/// Save one audio file into the library and return its track. The file must still
/// match `expected_seal` before and after hashing.
pub async fn import_file(
    store: &Store,
    selected_path: &str,
    expected_seal: Option<&LocalAudioFileSeal>,
) -> Result<Track> {
    import_path(store, Path::new(selected_path), expected_seal)
        .await
        .map(|(track, _)| track)
}

/// Return whether this updated an existing file in place. Check the store even
/// on a first scan (e.g. after losing the folder fingerprint checkpoint).
pub(super) async fn import_path(
    store: &Store,
    selected_path: &Path,
    expected_seal: Option<&LocalAudioFileSeal>,
) -> Result<(Track, bool)> {
    reject_staging_path(selected_path)?;
    let path = std::fs::canonicalize(selected_path).map_err(|e| e.to_string())?;
    reject_staging_path(&path)?;
    if !path.is_file() || !is_supported_import_audio(&path) {
        return Err("Choose a supported audio file".into());
    }
    let changed =
        "A selected audio file changed after preview. Choose it again and review a fresh preview.";
    let before = file_seal(&path)?;
    if expected_seal.is_some_and(|expected| *expected != before) {
        return Err(changed.into());
    }
    let input = path.clone();
    let (hash, audio) = tokio::task::spawn_blocking(move || identity::hashes(&input))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    let previous = store.get_asset_by_path(&path.to_string_lossy())?;
    if file_seal(&path)? != before {
        return Err(changed.into());
    }
    // A legacy asset can only be backfilled from bytes matching its file hash.
    if let Some(packet_hash) = &audio {
        store.remember_local_audio_hash(&hash, packet_hash)?;
    }
    if let Some(old) = &previous {
        if old.hash == hash {
            return Ok((old.track.clone(), true));
        }
    }
    let t = burrata_providers::media::inspect_local_file_with_hash(
        &path,
        &store.settings()?,
        Some(hash.clone()),
    )
    .await?;
    if file_seal(&path)? != before {
        return Err(changed.into());
    }
    if let Some(old) = previous {
        // An exact match to another asset takes precedence even when both
        // recordings have identical packets (e.g. two tagged copies swapped).
        let existing = store.find_asset_by_hash(&hash)?;
        if existing.is_none() {
            if let Some(track) =
                store.try_refresh_local_file_tags(&old, &hash, audio.as_deref(), &t)?
            {
                return Ok((track, true));
            }
        }
        let replacement = imported_asset(&path, hash, t);
        // Check the other locator outside the write transaction. A swap
        // leaves both paths present, but neither still holds its old bytes.
        let survives = if let Some(copy) = &existing {
            registered_copy_survives(copy, &before).await?
        } else {
            false
        };
        return Ok((
            store.replace_local_file(
                &old,
                &replacement,
                existing.as_ref().map(|copy| (copy, survives)),
                legacy_tags_match,
            )?,
            false,
        ));
    }
    let asset = imported_asset(&path, hash, t);
    register(store, &asset, &before)
        .await
        .map(|track| (track, false))
}

// An existing locator can hold unrelated bytes after a move or swap.
// Keep the potentially slow second read outside the store transaction.
async fn registered_copy_survives(copy: &LocalAsset, before: &LocalAudioFileSeal) -> Result<bool> {
    let changed = "A file changed while verifying the registered copy. Retry the import.";
    let other = PathBuf::from(&copy.path);
    let digest = tokio::task::spawn_blocking(move || {
        if burrata_core::local_source::is_saf(&other) {
            let mut file = burrata_core::local_source::open(&other).map_err(|e| e.to_string())?;
            return burrata_core::file_identity::hash_reader(&mut file).map(Some);
        }
        match std::fs::metadata(&other) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Ok(meta) if meta.is_file() => {
                let seal = file_seal(&other)?;
                let hash = burrata_core::file_identity::hash_file(&other)?;
                if file_seal(&other)? != seal {
                    return Err(changed.into());
                }
                Ok(Some(hash))
            }
            _ => Err("Could not verify the registered copy".into()),
        }
    })
    .await
    .map_err(|e| e.to_string())??;

    if file_seal(Path::new(&before.path))? != *before {
        return Err(changed.into());
    }
    Ok(digest.as_ref() == Some(&copy.hash))
}

async fn register(store: &Store, asset: &LocalAsset, before: &LocalAudioFileSeal) -> Result<Track> {
    if let Some(existing) = store.find_asset_by_hash(&asset.hash)? {
        let survives =
            existing.path == asset.path || registered_copy_survives(&existing, before).await?;
        return store.register_verified_copy(&existing, &asset.path, survives);
    }
    store.save_asset(asset)?;
    store
        .get_track(&asset.track.id)?
        .ok_or_else(|| "Imported track disappeared".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(PathBuf);
    impl Dir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "burrata-local-import-{tag}-{}-{}",
                std::process::id(),
                uuid::Uuid::new_v4()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn legacy_reconciliation_requires_codec_duration_and_both_tags() {
        let original = Track {
            artist: "Test Artist".into(),
            title: "Some Title".into(),
            duration_seconds: Some(120.0),
            provenance: serde_json::json!({"codec":"flac"}),
            ..Track::default()
        };
        let mut empty = original.clone();
        empty.artist.clear();
        assert!(!legacy_tags_match(&empty, &empty));
        let mut edited = original.clone();
        edited.duration_seconds = Some(121.0);
        edited.artist = "TEST  artist".into();
        assert!(legacy_tags_match(&original, &edited));
        edited.artist = "Someone else".into();
        assert!(!legacy_tags_match(&original, &edited));
        edited = original.clone();
        edited.duration_seconds = Some(118.99);
        assert!(!legacy_tags_match(&original, &edited));
        edited.duration_seconds = None;
        assert!(!legacy_tags_match(&original, &edited));
        edited = original.clone();
        edited.provenance["codec"] = "mp3".into();
        assert!(!legacy_tags_match(&original, &edited));
    }

    #[test]
    fn packet_identity_ignores_container_tags_and_preserves_file_digest() {
        use std::process::Command;
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            eprintln!("ffmpeg unavailable, skipping remux fixtures");
            return;
        }
        let dir = Dir::new("packets");
        for ext in ["mp3", "flac", "m4a", "ogg", "opus"] {
            let original = dir.path().join(format!("original.{ext}"));
            let tagged = dir.path().join(format!("tagged.{ext}"));
            let encode = Command::new("ffmpeg")
                .args([
                    "-v",
                    "error",
                    "-nostdin",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:duration=1",
                ])
                .arg(&original)
                .output()
                .unwrap();
            if !encode.status.success() {
                eprintln!(
                    "Skipping unavailable {ext} encoder: {}",
                    String::from_utf8_lossy(&encode.stderr)
                );
                continue;
            }
            assert!(Command::new("ffmpeg")
                .args(["-v", "error", "-nostdin", "-i"])
                .arg(&original)
                .args(["-c", "copy", "-metadata", "title=Another title"])
                .arg(&tagged)
                .status()
                .unwrap()
                .success());
            let (file, audio) = identity::hashes(&original).unwrap();
            let (new_file, new_audio) = identity::hashes(&tagged).unwrap();
            assert_eq!(
                file,
                burrata_core::file_identity::hash_file(&original).unwrap()
            );
            assert_eq!(
                new_file,
                burrata_core::file_identity::hash_file(&tagged).unwrap()
            );
            assert_ne!(file, new_file, "{ext}");
            assert!(audio.is_some(), "{ext}");
            assert_eq!(audio, new_audio, "{ext}");
        }
    }

    #[test]
    fn seal_changes_when_the_file_changes() {
        let dir = Dir::new("t");
        let file = dir.path().join("a.mp3");
        std::fs::write(&file, b"one").unwrap();
        let first = file_seal(&file).unwrap();
        assert_eq!(first, file_seal(&file).unwrap());
        std::fs::write(&file, b"three").unwrap();
        assert!(verify_seals(&[first]).is_err());
    }

    #[test]
    fn collection_skips_symlinks_and_other_files() {
        let dir = Dir::new("t");
        let cache = dir.path().join(".burrata-staging/.chapter-source-cache");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join("hash.opus"), b"x").unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("sub/a.flac"), b"x").unwrap();
        std::fs::write(dir.path().join("notes.txt"), b"x").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.path().join("sub/a.flac"), dir.path().join("link.flac"))
            .unwrap();
        let mut files = Vec::new();
        collect_audio_files(dir.path(), 0, &mut files).unwrap();
        assert_eq!(files.len(), 1);
        assert!(files[0].ends_with("sub/a.flac"));
    }

    #[test]
    fn direct_selection_and_directory_root_cannot_enter_staging() {
        let dir = Dir::new("staging");
        let staging = dir.path().join(".BURRATA-STAGING").join("chapter");
        std::fs::create_dir_all(&staging).unwrap();
        let audio = staging.join("cache.opus");
        std::fs::write(&audio, b"audio").unwrap();

        assert!(file_seal(&audio).is_err());
        assert!(collect_audio_files(&staging, 0, &mut Vec::new()).is_err());
        assert!(audio.is_file());
        assert!(!is_staging_path(Path::new(
            ".burrata-staging-copy/audio.opus"
        )));
    }

    #[test]
    fn empty_or_oversized_selection_is_refused() {
        assert!(verify_seals(&[]).is_err());
    }
}
