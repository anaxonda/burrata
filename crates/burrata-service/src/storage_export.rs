//! Moves finished downloads out of the app's private staging folder into shared storage (Android
//! `Download/Burrata`) through a host-provided exporter, and points the library at the exported copy.
//!
//! The private file stays the library file until the export is verified; any failure leaves it in place.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use burrata_store::storage::locators::AssetLocator;
use burrata_store::storage::Store;

use crate::connectors::{PostDownloadEvent, PostDownloadHook, PostDownloadOutcome};

/// A verified copy in shared storage.
#[derive(Debug, Clone)]
pub struct Exported {
    /// The storage kind of this copy (`mediastore`: the library moves to it; `saf`: a copy in a folder the
    /// user chose, the library file stays where it is).
    pub kind: String,
    /// The path readers use (the library path after the move).
    pub path: String,
    /// Opaque locator of the storage kind (a content URI for MediaStore).
    pub locator: String,
    /// Readable place, e.g. `Download/Burrata/Artist/Album`.
    pub label: String,
}

pub trait StorageExporter: Send + Sync {
    /// Whether this host can delete files of that storage kind.
    fn handles(&self, kind: &str) -> bool;
    /// Copy `source` into `relative_dir`/`name` in shared storage and verify it.
    fn export(
        &self,
        source: &Path,
        relative_dir: &str,
        name: &str,
        mime: &str,
    ) -> Result<Exported, String>;
    /// Delete an exported file (and its storage entry). A file that is already gone is not an error.
    fn delete(&self, kind: &str, path: &str, locator: &str) -> Result<(), String>;
}

static HOST: std::sync::OnceLock<Arc<dyn StorageExporter>> = std::sync::OnceLock::new();

/// The host's exporter, when the platform has one (Android).
pub fn host_exporter() -> Option<Arc<dyn StorageExporter>> {
    HOST.get().cloned()
}

pub fn set_host_exporter(exporter: Arc<dyn StorageExporter>) {
    let _ = HOST.set(exporter);
}

pub struct ExportHook {
    store: Arc<Store>,
    exporter: Arc<dyn StorageExporter>,
    staging_root: PathBuf,
}

impl ExportHook {
    pub fn new(
        store: Arc<Store>,
        exporter: Arc<dyn StorageExporter>,
        staging_root: PathBuf,
    ) -> Self {
        Self {
            store,
            exporter,
            staging_root,
        }
    }

    /// Export one staged file. Returns the new library path, or an error that leaves everything as it was.
    pub fn export_one(&self, path: &Path) -> Result<Option<String>, String> {
        // The app's files directory is reachable under more than one name (/data/user/0 and /data/data on
        // Android), so compare real paths when the names differ.
        let relative_owned;
        let relative = match path.strip_prefix(&self.staging_root) {
            Ok(relative) => relative,
            Err(_) => {
                let (Ok(real_root), Ok(real_path)) = (
                    std::fs::canonicalize(&self.staging_root),
                    std::fs::canonicalize(path),
                ) else {
                    return Ok(None);
                };
                let Ok(relative) = real_path.strip_prefix(&real_root) else {
                    return Ok(None);
                };
                relative_owned = relative.to_path_buf();
                &relative_owned
            }
        };
        let old = path.to_string_lossy().into_owned();
        let Some(asset) = self.store.get_asset_by_path(&old)? else {
            return Ok(None);
        };
        let name = relative
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("no file name")?
            .to_string();
        let dir = relative
            .parent()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        let exported = self.exporter.export(path, &dir, &name, mime_for(&name))?;
        if exported.path == old {
            // A copy elsewhere (the user's chosen folder): the library file stays; remember where the copy is.
            self.store.set_asset_locator(&AssetLocator {
                asset_id: asset.id.clone(),
                kind: exported.kind.clone(),
                locator: exported.locator.clone(),
                label: exported.label.clone(),
            })?;
            return Ok(None);
        }
        let mut last = String::new();
        for attempt in 0..4 {
            match self
                .store
                .commit_download_move(&asset.id, &asset.hash, &old, &exported.path)
            {
                Ok(()) => {
                    self.store.set_asset_locator(&AssetLocator {
                        asset_id: asset.id.clone(),
                        kind: exported.kind.clone(),
                        locator: exported.locator.clone(),
                        label: exported.label.clone(),
                    })?;
                    let _ = std::fs::remove_file(path);
                    return Ok(Some(exported.path));
                }
                Err(e) => {
                    last = match e {
                        burrata_store::storage::DownloadMoveCommitError::Rejected(m)
                        | burrata_store::storage::DownloadMoveCommitError::Uncertain(m) => m,
                    };
                    if attempt < 3 {
                        std::thread::sleep(Duration::from_secs(2));
                    }
                }
            }
        }
        Err(format!(
            "the library could not move to the exported file: {last}"
        ))
    }
}

pub fn mime_for(name: &str) -> &'static str {
    match name
        .rsplit('.')
        .next()
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("mp3") => "audio/mpeg",
        Some("flac") => "audio/flac",
        Some("m4a") | Some("mp4") => "audio/mp4",
        Some("ogg") | Some("oga") => "audio/ogg",
        Some("opus") => "audio/opus",
        Some("wav") => "audio/wav",
        _ => "application/octet-stream",
    }
}

impl PostDownloadHook for ExportHook {
    fn on_download_finished<'a>(
        &'a self,
        event: PostDownloadEvent,
    ) -> futures_util::future::BoxFuture<'a, PostDownloadOutcome> {
        Box::pin(async move {
            let mut moved = Vec::new();
            let mut message = None;
            for path in &event.paths {
                let (hook_store, exporter, root) = (
                    self.store.clone(),
                    self.exporter.clone(),
                    self.staging_root.clone(),
                );
                let path = path.clone();
                let result = tokio::task::spawn_blocking(move || {
                    ExportHook::new(hook_store, exporter, root).export_one(&path)
                })
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r);
                match result {
                    Ok(Some(new)) => moved.push(PathBuf::from(new)),
                    Ok(None) => {}
                    Err(e) => message = Some(format!("Kept in the app's folder: {e}")),
                }
            }
            PostDownloadOutcome {
                job_id: event.job_id,
                status: crate::connectors::ImportStatus::Skipped,
                message,
                library_paths: moved,
                jellyfin: "disabled",
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Refuse;
    impl StorageExporter for Refuse {
        fn handles(&self, _: &str) -> bool {
            true
        }
        fn export(&self, _: &Path, _: &str, _: &str, _: &str) -> Result<Exported, String> {
            Err("refused".into())
        }
        fn delete(&self, _: &str, _: &str, _: &str) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn mime_types_follow_the_extension() {
        assert_eq!(mime_for("a.FLAC"), "audio/flac");
        assert_eq!(mime_for("a.mp3"), "audio/mpeg");
        assert_eq!(mime_for("a.xyz"), "application/octet-stream");
    }

    #[test]
    fn files_outside_the_staging_folder_are_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(
            Store::open(
                &dir.path().join("db.sqlite"),
                Arc::new(burrata_store::hooks::NoopStoreHooks),
            )
            .unwrap(),
        );
        let hook = ExportHook::new(store, Arc::new(Refuse), dir.path().join("Music"));
        assert_eq!(
            hook.export_one(Path::new("/elsewhere/a.mp3")).unwrap(),
            None
        );
    }

    #[test]
    fn locators_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(
            &dir.path().join("db.sqlite"),
            Arc::new(burrata_store::hooks::NoopStoreHooks),
        )
        .unwrap();
        let l = AssetLocator {
            asset_id: "a1".into(),
            kind: "mediastore".into(),
            locator: "/x".into(),
            label: "Download/Burrata".into(),
        };
        store.set_asset_locator(&l).unwrap();
        assert_eq!(store.get_asset_locator("a1").unwrap(), Some(l));
        store.delete_asset_locator("a1").unwrap();
        assert_eq!(store.get_asset_locator("a1").unwrap(), None);
    }
}
