//! Library file health, relocation of moved files and music-folder roots:
//! the checks the app runs from Settings and Track Info, as tools. Results
//! never carry host paths: roots are named by id, files by relative path.
use crate::{
    args::{optional_str_arg, str_arg, string_array, usize_arg},
    support::{dry_run_requested, planned_change},
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_providers::{
    directory_browser::{DirectoryBrowseOptions, DirectoryBrowser},
    library_files,
};
use serde_json::{json, Value};
use std::{path::Path, sync::Arc};

pub(super) const NAMES: &[&str] = &[
    "check_library_files",
    "locate_missing_track_file",
    "remove_missing_track_file_record",
    "compact_database",
    "delete_track_file",
    "remove_missing_downloads",
    "preview_relocate_assets",
    "relocate_assets",
    "undo_relocate_assets",
    "get_relocate_assets_undo",
    "list_directory_roots",
    "list_saf_library_folders",
    "scan_saf_library_folder",
    "remove_saf_library_folder",
    "import_saf_library_folder",
    "add_directory_root",
    "remove_directory_root",
    "list_directory_children",
    "browse_directory",
    "start_directory_scan",
    "get_directory_scan",
    "cancel_directory_scan",
    "start_directory_sort_availability",
    "get_directory_sort_availability",
    "cancel_directory_sort_availability",
    "get_folder_index_status",
    "index_folder",
];

/// Drop every key that names a host location (`path`, `*Root`, directories,
/// file names, local URLs); relative paths stay.
pub(crate) fn strip_host_paths(value: &mut Value) {
    match value {
        Value::Object(object) => {
            object.retain(|key, value| {
                let k = key.to_ascii_lowercase();
                let host_key = k == "destination"
                    || (k.contains("path") && !k.ends_with("relativepath"))
                    || k.ends_with("root")
                    || k.contains("directory") && !k.ends_with("directories")
                    || k.ends_with("folder")
                    || k.contains("filename");
                !host_key
                    && !value
                        .as_str()
                        .is_some_and(crate::tracks::is_local_resource_url)
            });
            object.values_mut().for_each(strip_host_paths);
        }
        Value::Array(items) => items.iter_mut().for_each(strip_host_paths),
        _ => {}
    }
}

/// Free text from the library layer that may quote a host path.
pub(crate) fn safe_message(message: &str) -> String {
    if message.contains('/') || message.contains('\\') {
        "The operation failed; see the server log for details".into()
    } else {
        message.to_owned()
    }
}

fn sanitized<T: serde::Serialize>(ctx: &ServiceCtx, value: &T) -> Result<Value, CommandError> {
    let mut value = serde_json::to_value(value)
        .map_err(|_| CommandError::failed("Result could not be encoded"))?;
    if !ctx.caller.shows_host_paths() {
        strip_host_paths(&mut value);
    }
    Ok(value)
}

fn browser(ctx: &ServiceCtx) -> Result<Arc<DirectoryBrowser>, CommandError> {
    ctx.directory_browser.clone().ok_or_else(|| {
        CommandError::new(
            ErrorCode::Unsupported,
            "Folder browsing is not available on this host",
        )
    })
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, CommandError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| CommandError::failed("The operation did not finish"))?
        .map_err(not_found_or_failed)
}

fn relative_to(root: &str, path: &str) -> String {
    Path::new(path)
        .strip_prefix(root)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| {
            Path::new(path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        })
}

fn relocate_relative_path(root: &str, path: &str) -> String {
    relative_to(root, path).replace(std::path::MAIN_SEPARATOR, "/")
}

/// Relocation preview as returned: rows without host paths, with the path of
/// each match relative to the root it was found under.
fn preview_json(preview: &library_files::RelocateAssetsPreview) -> Result<Value, CommandError> {
    let mut value = serde_json::to_value(preview)
        .map_err(|_| CommandError::failed("Result could not be encoded"))?;
    if let Some(rows) = value["relinkable"].as_array_mut() {
        for (row, candidate) in rows.iter_mut().zip(&preview.relinkable) {
            row["oldRelativePath"] = json!(relocate_relative_path(
                &preview.old_root,
                &candidate.old_path
            ));
            row["newRelativePath"] = json!(relocate_relative_path(
                &preview.new_root,
                &candidate.new_path
            ));
        }
    }
    for (key, olds) in [
        (
            "ambiguous",
            preview
                .ambiguous
                .iter()
                .map(|r| r.old_path.clone())
                .collect::<Vec<_>>(),
        ),
        (
            "unverifiable",
            preview
                .unverifiable
                .iter()
                .map(|r| r.old_path.clone())
                .collect(),
        ),
        (
            "notFound",
            preview
                .not_found
                .iter()
                .map(|r| r.old_path.clone())
                .collect(),
        ),
    ] {
        if let Some(rows) = value[key].as_array_mut() {
            for (row, old) in rows.iter_mut().zip(olds) {
                row["oldRelativePath"] = json!(relocate_relative_path(&preview.old_root, &old));
            }
        }
    }
    strip_host_paths(&mut value);
    Ok(value)
}

/// A root as the caller may see it: the desktop app also gets the folder path.
fn root_json(
    ctx: &ServiceCtx,
    root: &burrata_providers::directory_browser::DirectoryRoot,
) -> Value {
    root_view(ctx.caller.shows_host_paths(), root)
}

fn root_view(
    shows_host_paths: bool,
    root: &burrata_providers::directory_browser::DirectoryRoot,
) -> Value {
    if shows_host_paths {
        json!({"id": root.id, "name": root.name, "path": root.path, "displayPath": display_path(&root.path)})
    } else {
        json!({"id": root.id, "name": root.name, "displayPath": display_path(&root.path)})
    }
}

const SAF_SORT_JOB: &str = "saf-sort:";

/// The sort-availability job of a granted folder: complete at once, every field available.
fn saf_sort_availability(root_id: &str, relative: &str) -> Value {
    json!({"jobId": format!("{SAF_SORT_JOB}{root_id}"), "rootId": root_id, "relativePath": relative,
        "state": "completed", "completed": 0, "total": null, "fields": vec![true; 10], "error": null})
}

/// The last two folder names of a root (`Music/Jazz`): enough to tell two roots with the same
/// name apart, without telling a network client where the host keeps them.
fn display_path(path: &str) -> String {
    let names: Vec<String> = std::path::Path::new(path)
        .components()
        .filter_map(|part| match part {
            std::path::Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    // A folder directly under /home/<user> or /Users/<user> would put the account name in the label.
    let under_home =
        names.len() >= 3 && matches!(names[names.len() - 3].as_str(), "home" | "Users");
    let keep = if under_home { 1 } else { 2 };
    names[names.len().saturating_sub(keep)..].join("/")
}

fn saf_host() -> Result<Arc<dyn crate::saf_library::SafLibraryHost>, CommandError> {
    crate::saf_library::host().ok_or_else(|| {
        CommandError::new(ErrorCode::Unsupported, "This device has no granted folders")
    })
}

/// A granted folder and its audio listing, for the shared browse tools.
async fn saf_listing(
    folder_id: &str,
) -> Result<
    (
        crate::saf_library::SafFolder,
        Vec<crate::saf_library::SafAudio>,
    ),
    CommandError,
> {
    let host = saf_host()?;
    let id = folder_id.to_owned();
    blocking(move || {
        let folder = host
            .folders()?
            .into_iter()
            .find(|f| f.id == id)
            .ok_or_else(|| "That folder is not granted".to_owned())?;
        let audio = host.scan(&id)?;
        Ok((folder, audio))
    })
    .await
}

fn require_root(browser: &DirectoryBrowser, id: &str) -> Result<(), CommandError> {
    let roots = browser.roots().map_err(CommandError::failed)?;
    if roots.iter().any(|root| root.id == id) {
        Ok(())
    } else {
        Err(CommandError::new(
            ErrorCode::NotFound,
            "Directory root not found",
        ))
    }
}

/// Look up a file record the track owns, for the tools that remove or repoint
/// files. A file only matched for playback belongs to another recording.
fn file_record(
    ctx: &ServiceCtx,
    track_id: &str,
    asset_id: &str,
) -> Result<burrata_core::models::LocalAsset, CommandError> {
    ctx.store
        .owned_track_file(track_id, asset_id)
        .map_err(CommandError::failed)?
        .ok_or_else(|| {
            CommandError::new(
                ErrorCode::NotFound,
                "This file record no longer belongs to the track",
            )
        })
}

fn original_is_gone(path: &str) -> Result<(), CommandError> {
    if is_document_name(path) {
        return Ok(());
    }
    match std::fs::metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(CommandError::failed(
            "The original path is present again. Refresh Track Info.",
        )),
        Err(_) => Err(CommandError::failed(
            "Could not verify that the original file is gone",
        )),
    }
}

/// Whether a granted-folder file can still be opened. The filesystem never sees one, so the folder's host is asked.
fn document_is_present(
    asset: &burrata_core::models::LocalAsset,
    locator: Option<&burrata_store::storage::locators::AssetLocator>,
) -> bool {
    burrata_core::local_source::is_saf(Path::new(&asset.path))
        && locator
            .filter(|l| l.kind == "saf")
            .zip(crate::saf_library::host())
            .is_some_and(|(l, host)| host.open(&l.locator).is_ok())
}

/// The document or exported copy a delete may remove for this record. A record imported from a granted folder
/// and later relinked to an ordinary file can still carry the old document (older versions kept it): that
/// document is no longer this record's file.
fn deletable_locator(
    asset: &burrata_core::models::LocalAsset,
    locator: Option<burrata_store::storage::locators::AssetLocator>,
) -> Result<Option<burrata_store::storage::locators::AssetLocator>, CommandError> {
    let Some(locator) = locator else {
        return Ok(None);
    };
    if locator.kind != "saf" {
        return Ok(Some(locator));
    }
    if asset
        .path
        .starts_with(burrata_core::local_source::MISSING_SCHEME)
    {
        return Err(CommandError::failed(
            "This file is not connected to its folder. Scan the folder again, then delete it.",
        ));
    }
    let imported = asset.processing == "existing-local-file";
    Ok(
        (!imported || burrata_core::local_source::is_saf(Path::new(&asset.path)))
            .then_some(locator),
    )
}

/// Size, modification time and (where there is one) inode of what a delete
/// would remove.
fn file_identity(metadata: &std::fs::Metadata) -> Value {
    let modified = metadata
        .modified()
        .ok()
        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|since| since.as_nanos().to_string());
    #[cfg(unix)]
    let inode = {
        use std::os::unix::fs::MetadataExt;
        Some((metadata.dev(), metadata.ino()))
    };
    #[cfg(not(unix))]
    let inode: Option<(u64, u64)> = None;
    json!([metadata.len(), modified, inode])
}

fn unchecked(reason: impl std::fmt::Display) -> String {
    format!("Burrata cannot check the file it would delete, so nothing was deleted: {reason}")
}

/// A granted folder's document name is never a file. Asking the file system about it says "not found" on
/// Unix, but "invalid name" on Windows.
fn is_document_name(path: &str) -> bool {
    burrata_core::local_source::is_saf(Path::new(path))
}

/// The identity of a file, `None` when it is not there.
fn probe_file(path: &str) -> Result<Option<Value>, String> {
    if is_document_name(path) {
        return Ok(None);
    }
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(file_identity(&metadata))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(unchecked(error)),
    }
}

/// The identity of a document, `None` when its provider says it is not found.
/// Such a document is then left out of the delete.
fn probe_document(locator: &str) -> Result<Option<Value>, String> {
    let host = crate::saf_library::host().ok_or_else(|| unchecked("no folder access"))?;
    match host.open(locator) {
        Ok(file) => {
            let metadata = file.metadata().map_err(unchecked)?;
            if !metadata.is_file() {
                return Err(unchecked("its provider gives no file"));
            }
            Ok(Some(file_identity(&metadata)))
        }
        // Only this answer of the host is proof; see `SafLibrary.openFd`.
        Err(reason) if reason.starts_with("DocumentMissing") => Ok(None),
        Err(reason) => Err(unchecked(reason)),
    }
}

/// What a delete preview vouches for, and which of its files are already gone.
struct Previewed {
    binding: String,
    file_gone: bool,
    document_gone: bool,
}

/// The record, where it is and which files are there now: the library file and
/// the document (an imported one, or an exported copy of the library file).
async fn delete_preview(
    track_id: &str,
    asset: &burrata_core::models::LocalAsset,
    locator: Option<&burrata_store::storage::locators::AssetLocator>,
) -> Result<Previewed, CommandError> {
    let path = asset.path.clone();
    let document = locator
        .filter(|l| l.kind == "saf")
        .map(|l| l.locator.clone());
    let (file, document) = blocking(move || {
        // A granted folder's `saf://` path is the document itself.
        let file = if document.is_some() && burrata_core::local_source::is_saf(Path::new(&path)) {
            None
        } else {
            Some(probe_file(&path)?)
        };
        Ok((file, document.as_deref().map(probe_document).transpose()?))
    })
    .await?;
    Ok(Previewed {
        file_gone: matches!(file, Some(None)),
        document_gone: matches!(document, Some(None)),
        binding: json!([
            track_id,
            asset.id,
            asset.path,
            asset.hash,
            locator.map(|l| (&l.kind, &l.locator)),
            file,
            document,
        ])
        .to_string(),
    })
}

fn path_arg(a: &Value, key: &str) -> Result<String, CommandError> {
    let value = str_arg(a, key, 4096)?;
    if value.trim().is_empty() {
        return Err(CommandError::invalid_argument(format!(
            "{key} must not be empty"
        )));
    }
    Ok(value)
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        match name {
            "check_library_files" => {
                let store = ctx.store.clone();
                let report = blocking(move || {
                    let settings = store.settings()?;
                    library_files::check_library_files_for_store(&store, &settings)
                })
                .await?;
                sanitized(ctx, &report)
            }
            "locate_missing_track_file" => {
                let track_id = str_arg(&a, "trackId", 300)?;
                let asset_id = str_arg(&a, "assetId", 300)?;
                let path = path_arg(&a, "path")?;
                let dry = dry_run_requested(&a)?;
                let store = ctx.store.clone();
                let (t, s) = (track_id.clone(), asset_id.clone());
                let _guard = if dry {
                    None
                } else {
                    Some(ctx.mutations.lock().await)
                };
                let original = file_record(ctx, &track_id, &asset_id)?;
                let locator = ctx
                    .store
                    .get_asset_locator(&asset_id)
                    .map_err(CommandError::failed)?;
                blocking(move || {
                    if document_is_present(&original, locator.as_ref()) {
                        return Err(
                            "The original path is present again. Refresh Track Info.".to_owned()
                        );
                    }
                    let (path, _size, hash) =
                        library_files::validate_relocated_audio_file(Path::new(&path))?;
                    if dry {
                        let asset = store
                            .owned_track_file(&t, &s)?
                            .ok_or("This file record no longer belongs to the track")?;
                        if std::fs::metadata(&asset.path).is_ok() {
                            return Err("The original path is present again. Refresh Track Info."
                                .to_owned());
                        }
                        if asset.hash != hash {
                            return Err("Choose a copy of the original downloaded file".into());
                        }
                        return Ok(());
                    }
                    store.locate_missing_track_file(&t, &s, &path.to_string_lossy(), &hash)
                })
                .await?;
                if dry {
                    return Ok(planned_change(
                        "locate_missing_track_file",
                        json!({"trackId": track_id, "assetId": asset_id, "matchesOriginal": true}),
                    ));
                }
                ctx.notify_library();
                Ok(json!({"trackId": track_id, "assetId": asset_id, "located": true}))
            }
            "remove_missing_track_file_record" => {
                let track_id = str_arg(&a, "trackId", 300)?;
                let asset_id = str_arg(&a, "assetId", 300)?;
                if dry_run_requested(&a)? {
                    let asset = file_record(ctx, &track_id, &asset_id)?;
                    original_is_gone(&asset.path)?;
                    return Ok(planned_change(
                        "remove_missing_track_file_record",
                        json!({"trackId": track_id, "assetId": asset_id, "fileMissing": true}),
                    ));
                }
                let _guard = ctx.mutations.lock().await;
                // Read under the lock: a folder scan may just have reconnected it.
                let asset = file_record(ctx, &track_id, &asset_id)?;
                let locator = ctx
                    .store
                    .get_asset_locator(&asset_id)
                    .map_err(CommandError::failed)?;
                let store = ctx.store.clone();
                let (t, s) = (track_id.clone(), asset_id.clone());
                blocking(move || {
                    // The store checks the filesystem, which never sees a
                    // granted-folder file: ask the host before forgetting one.
                    let path = std::path::Path::new(&asset.path);
                    if document_is_present(&asset, locator.as_ref())
                        || (burrata_core::local_source::is_saf(path)
                            && burrata_core::local_source::is_file(path))
                    {
                        return Err(
                            "The original path is present again. Refresh Track Info.".to_owned()
                        );
                    }
                    store
                        .remove_checked_missing_track_file_record(&t, &s, &asset.path)
                        .map_err(|e| e.to_string())
                })
                .await?;
                ctx.notify_library();
                Ok(json!({"trackId": track_id, "assetId": asset_id, "removed": true}))
            }
            "compact_database" => {
                let options: burrata_store::storage::maintenance::CompactOptions =
                    serde_json::from_value(a.clone()).map_err(|_| {
                        CommandError::invalid_argument("Invalid compaction options")
                    })?;
                if dry_run_requested(&a)? || options.dry_run {
                    let store = ctx.store.clone();
                    let report = blocking(move || {
                        store.compact_database(
                            burrata_store::storage::maintenance::CompactOptions {
                                dry_run: true,
                                ..options
                            },
                        )
                    })
                    .await?;
                    return Ok(planned_change("compact_database", json!(report)));
                }
                let _guard = ctx.mutations.lock().await;
                let store = ctx.store.clone();
                let report = blocking(move || store.compact_database(options)).await?;
                Ok(json!(report))
            }
            "delete_track_file" => {
                let track_id = str_arg(&a, "trackId", 300)?;
                let asset_id = str_arg(&a, "assetId", 300)?;
                let asset = file_record(ctx, &track_id, &asset_id)?;
                let locator = ctx
                    .store
                    .get_asset_locator(&asset_id)
                    .map_err(CommandError::failed)?;
                let locator = deletable_locator(&asset, locator)?;
                if dry_run_requested(&a)? {
                    let previewed = delete_preview(&track_id, &asset, locator.as_ref()).await?;
                    return Ok(planned_change(
                        "delete_track_file",
                        json!({
                            "trackId": track_id,
                            "assetId": asset_id,
                            "deletesFile": true,
                            "storage": locator.as_ref().map(|l| l.kind.clone()).unwrap_or_else(|| "filesystem".into()),
                            "label": locator.as_ref().map(|l| l.label.clone()),
                            "confirmationToken": super::destructive::issue_for("delete_track_file", &previewed.binding),
                        }),
                    ));
                }
                let _guard = ctx.mutations.lock().await;
                // Read again now that nothing else can move the file.
                let asset = file_record(ctx, &track_id, &asset_id)?;
                let locator = deletable_locator(
                    &asset,
                    ctx.store
                        .get_asset_locator(&asset_id)
                        .map_err(CommandError::failed)?,
                )?;
                let previewed = delete_preview(&track_id, &asset, locator.as_ref()).await?;
                super::destructive::consume_for("delete_track_file", &previewed.binding, &a)?;
                // A file that was not there to be checked is not deleted.
                let (file_gone, document_gone) = (previewed.file_gone, previewed.document_gone);
                let store = ctx.store.clone();
                let (t, s2, path) = (track_id.clone(), asset_id.clone(), asset.path.clone());
                blocking(move || -> Result<(), String> {
                    if let Some(l) = locator.as_ref().filter(|l| {
                        l.kind == "saf" && burrata_core::local_source::is_saf(Path::new(&path))
                    }) {
                        // A document of a granted folder is deleted through the host, which refuses anything outside.
                        let host = crate::saf_library::host()
                            .ok_or("This device has no granted folders")?;
                        if !document_gone {
                            host.delete(&l.locator)?;
                        }
                        burrata_core::local_source::set_saf_missing(&path, true);
                        store.remove_missing_track_file_record(&t, &s2)?;
                        store.delete_asset_locator(&s2)?;
                        return Ok(());
                    }
                    match (&locator, crate::storage_export::host_exporter()) {
                        (Some(l), Some(exporter)) if exporter.handles(&l.kind) => {
                            if !(l.kind == "saf" && document_gone) {
                                exporter.delete(&l.kind, &path, &l.locator)?;
                            }
                            // A copy in the user's folder leaves the library file in place: remove it too.
                            if l.kind != "mediastore" && !file_gone {
                                match std::fs::remove_file(&path) {
                                    Ok(()) => {}
                                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                                    Err(e) => {
                                        return Err(format!("Could not delete the file: {e}"))
                                    }
                                }
                            }
                        }
                        (Some(_), _) => {
                            return Err("This file's storage is not available on this device".into())
                        }
                        (None, _) => match std::fs::remove_file(&path) {
                            Ok(()) => {}
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                            Err(e) => return Err(format!("Could not delete the file: {e}")),
                        },
                    }
                    store.remove_missing_track_file_record(&t, &s2)?;
                    store.delete_asset_locator(&s2)?;
                    Ok(())
                })
                .await?;
                ctx.notify_library();
                Ok(json!({"trackId": track_id, "assetId": asset_id, "deleted": true}))
            }
            "remove_missing_downloads" => {
                let track_id = optional_str_arg(&a, "trackId", 300)?;
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        "remove_missing_downloads",
                        json!({
                            "scope": if track_id.is_some() { "track" } else { "all downloads" },
                            "trackId": track_id,
                            "note": "Entries whose files are all gone are removed from Downloads; files are never deleted",
                        }),
                    ));
                }
                let _guard = ctx.mutations.lock().await;
                let store = ctx.store.clone();
                let removed =
                    blocking(move || store.remove_missing_downloads(track_id.as_deref())).await?;
                ctx.notify_library();
                Ok(json!({"removed": removed}))
            }
            "preview_relocate_assets" => {
                let (old_root, new_root) = (path_arg(&a, "oldRoot")?, path_arg(&a, "newRoot")?);
                let store = ctx.store.clone();
                let preview = blocking(move || {
                    library_files::preview_relocate_assets(&store, &old_root, &new_root)
                })
                .await?;
                preview_json(&preview)
            }
            "relocate_assets" => {
                let (old_root, new_root) = (path_arg(&a, "oldRoot")?, path_arg(&a, "newRoot")?);
                let asset_ids = if a.get("assetIds").is_some() {
                    Some(string_array(&a, "assetIds", 5000)?)
                } else {
                    None
                };
                let store = ctx.store.clone();
                if dry_run_requested(&a)? {
                    let preview = blocking(move || {
                        library_files::preview_relocate_assets(&store, &old_root, &new_root)
                    })
                    .await?;
                    let selected = |id: &str| {
                        asset_ids
                            .as_ref()
                            .is_none_or(|ids| ids.iter().any(|i| i == id))
                    };
                    let would_update = preview
                        .relinkable
                        .iter()
                        .filter(|row| selected(&row.asset_id))
                        .count();
                    return Ok(planned_change(
                        "relocate_assets",
                        json!({
                            "wouldUpdate": would_update,
                            "preview": preview_json(&preview)?,
                        }),
                    ));
                }
                let _guard = ctx.mutations.lock().await;
                let result = blocking(move || {
                    library_files::apply_relocate_assets(
                        &store,
                        &old_root,
                        &new_root,
                        asset_ids.as_deref(),
                    )
                })
                .await?;
                ctx.notify_library();
                sanitized(ctx, &result)
            }
            "undo_relocate_assets" => {
                let store = ctx.store.clone();
                if dry_run_requested(&a)? {
                    let summary =
                        blocking(move || library_files::get_relocate_assets_undo(&store)).await?;
                    let summary = summary
                        .ok_or_else(|| CommandError::new(ErrorCode::NotFound, "Nothing to undo"))?;
                    return Ok(planned_change(
                        "undo_relocate_assets",
                        json!({"batch": sanitized(ctx, &summary)?}),
                    ));
                }
                let _guard = ctx.mutations.lock().await;
                let result = blocking(move || library_files::undo_relocate_assets(&store)).await?;
                ctx.notify_library();
                sanitized(ctx, &result)
            }
            "get_relocate_assets_undo" => {
                let store = ctx.store.clone();
                let summary =
                    blocking(move || library_files::get_relocate_assets_undo(&store)).await?;
                Ok(json!({"undo": summary.map(|s| sanitized(ctx, &s)).transpose()?}))
            }
            "list_saf_library_folders" => {
                let folders = match crate::saf_library::host() {
                    Some(host) => blocking(move || host.folders()).await?,
                    None => Vec::new(),
                };
                Ok(json!({
                    "items": folders.iter().map(|f| json!({"id": f.id, "label": f.label})).collect::<Vec<_>>(),
                    "total": folders.len(),
                }))
            }
            "scan_saf_library_folder" => {
                let folder_id = str_arg(&a, "folderId", 200)?;
                let limit = usize_arg(&a, "limit", 200)?.unwrap_or(20).max(1);
                let host = crate::saf_library::host().ok_or_else(|| {
                    CommandError::new(ErrorCode::Unsupported, "This device has no granted folders")
                })?;
                let files = blocking(move || host.scan(&folder_id)).await?;
                Ok(json!({
                    "files": files.len(),
                    "totalBytes": files.iter().map(|f| f.size).sum::<u64>(),
                    "sample": files.iter().take(limit).map(|f| json!({"path": f.relative_path, "size": f.size, "mime": f.mime})).collect::<Vec<_>>(),
                }))
            }
            "import_saf_library_folder" => {
                let folder_id = str_arg(&a, "folderId", 200)?;
                let limit = usize_arg(&a, "limit", 500)?.unwrap_or(100).max(1);
                let host = crate::saf_library::host().ok_or_else(|| {
                    CommandError::new(ErrorCode::Unsupported, "This device has no granted folders")
                })?;
                let folders = {
                    let h = host.clone();
                    blocking(move || h.folders()).await?
                };
                let folder = folders
                    .into_iter()
                    .find(|f| f.id == folder_id)
                    .ok_or_else(|| {
                        CommandError::new(ErrorCode::NotFound, "That folder is not granted")
                    })?;
                let _guard = ctx.mutations.lock().await;
                let summary = crate::saf_library::import_folder(&ctx.store, host, &folder, limit)
                    .await
                    .map_err(CommandError::failed)?;
                {
                    let store = ctx.store.clone();
                    let _ = blocking(move || Ok(crate::saf_library::refresh_availability(&store)))
                        .await;
                }
                ctx.notify_library();
                Ok(serde_json::to_value(summary)
                    .map_err(|e| CommandError::failed(e.to_string()))?)
            }
            "remove_saf_library_folder" => {
                let folder_id = str_arg(&a, "folderId", 200)?;
                let host = crate::saf_library::host().ok_or_else(|| {
                    CommandError::new(ErrorCode::Unsupported, "This device has no granted folders")
                })?;
                let id = folder_id.clone();
                blocking(move || host.remove(&id)).await?;
                Ok(json!({"folderId": folder_id, "removed": true}))
            }
            "list_directory_roots" => {
                let mut items = match browser(ctx) {
                    Ok(browser) => {
                        let roots = blocking(move || browser.roots()).await?;
                        roots
                            .iter()
                            .map(|root| root_json(ctx, root))
                            .collect::<Vec<_>>()
                    }
                    Err(_) if crate::saf_library::host().is_some() => Vec::new(),
                    Err(error) => return Err(error),
                };
                // Folders granted through Android's picker are roots of the same list.
                if let Some(host) = crate::saf_library::host() {
                    let granted = blocking(move || host.folders()).await?;
                    items.extend(granted.iter().map(|f| {
                        json!({"id": format!("{}{}", crate::saf_library::ROOT_PREFIX, f.id), "name": f.label, "kind": "saf"})
                    }));
                }
                let total = items.len();
                Ok(json!({"items": items, "total": total}))
            }
            "add_directory_root" => {
                let path = path_arg(&a, "path")?;
                let browser = browser(ctx)?;
                if dry_run_requested(&a)? {
                    let meta = std::fs::metadata(&path)
                        .map_err(|_| CommandError::failed("Directory does not exist"))?;
                    if !meta.is_dir() {
                        return Err(CommandError::failed("Choose a directory"));
                    }
                    let name = Path::new(&path)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    return Ok(planned_change("add_directory_root", json!({"name": name})));
                }
                let _guard = ctx.mutations.lock().await;
                let root = blocking({
                    let browser = browser.clone();
                    move || browser.add_root(&path)
                })
                .await?;
                let mut result = json!({"root": root_json(ctx, &root)});
                // A folder that is added is indexed into the library (and watched) at once; there is no import step.
                crate::folder_index::start_root(ctx, &root.id, Path::new(&root.path));
                result["index"] = json!(crate::folder_index::status(Some(&root.id))
                    .into_iter()
                    .next());
                // `scan: true` starts the index scan straight away (the same job start_directory_scan starts).
                if a.get("scan").and_then(Value::as_bool) == Some(true) {
                    let scan = browser.start_scan(&root.id).map_err(not_found_or_failed)?;
                    result["scan"] = scan_json(ctx, &scan)?;
                }
                Ok(result)
            }
            "remove_directory_root" => {
                let root_id = str_arg(&a, "rootId", 300)?;
                if let Some(folder_id) = crate::saf_library::folder_id_of_root(&root_id) {
                    let host = saf_host()?;
                    let id = folder_id.to_owned();
                    if !dry_run_requested(&a)? {
                        blocking(move || host.remove(&id)).await?;
                    }
                    return Ok(json!({"rootId": root_id, "removed": true}));
                }
                let browser = browser(ctx)?;
                if dry_run_requested(&a)? {
                    require_root(&browser, &root_id)?;
                    return Ok(planned_change(
                        "remove_directory_root",
                        json!({"rootId": root_id}),
                    ));
                }
                let _guard = ctx.mutations.lock().await;
                let id = root_id.clone();
                blocking(move || browser.remove_root(&id)).await?;
                crate::folder_index::unwatch(&root_id);
                Ok(json!({"rootId": root_id, "removed": true}))
            }
            "list_directory_children" => {
                let root_id = str_arg(&a, "rootId", 300)?;
                let relative = optional_str_arg(&a, "relativePath", 4096)?.unwrap_or_default();
                if let Some(folder_id) = crate::saf_library::folder_id_of_root(&root_id) {
                    let (_, audio) = saf_listing(folder_id).await?;
                    let directories = crate::saf_library::child_directories(&audio, &relative)
                        .map_err(CommandError::failed)?;
                    return Ok(
                        json!({"rootId": root_id, "relativePath": relative, "directories": directories}),
                    );
                }
                let browser = browser(ctx)?;
                let children = blocking(move || browser.children(&root_id, &relative)).await?;
                sanitized(ctx, &children)
            }
            "browse_directory" => {
                let root_id = str_arg(&a, "rootId", 300)?;
                let relative = optional_str_arg(&a, "relativePath", 4096)?.unwrap_or_default();
                let offset = usize_arg(&a, "offset", 10_000_000)?.unwrap_or(0);
                let limit = usize_arg(&a, "limit", 200)?.unwrap_or(50).max(1);
                let options = DirectoryBrowseOptions {
                    query: optional_str_arg(&a, "query", 512)?,
                    sort_field: optional_str_arg(&a, "sortField", 64)?,
                    sort_direction: optional_str_arg(&a, "sortDirection", 8)?,
                    duration_min: a.get("durationMin").and_then(Value::as_f64),
                    duration_max: a.get("durationMax").and_then(Value::as_f64),
                    release: crate::args::release_window(&a)?,
                };
                if let Some(folder_id) = crate::saf_library::folder_id_of_root(&root_id) {
                    let (folder, audio) = saf_listing(folder_id).await?;
                    let store = ctx.store.clone();
                    let query = options.query.clone();
                    return blocking(move || {
                        crate::saf_library::browse_page(
                            &store,
                            &folder,
                            &audio,
                            &relative,
                            offset,
                            limit,
                            query.as_deref(),
                            options.release,
                        )
                    })
                    .await;
                }
                let browser = browser(ctx)?;
                let page = blocking(move || {
                    browser.browse_with_options(&root_id, &relative, offset, limit, &options)
                })
                .await?;
                let mut value = sanitized(ctx, &page)?;
                // Files are addressed by asset id and relative path only.
                if let Some(files) = value["files"].as_array_mut() {
                    for (file, source) in files.iter_mut().zip(&page.files) {
                        file["relativePath"] = json!(relative_to(&page.path, &source.path));
                    }
                }
                Ok(value)
            }
            "start_directory_scan" => {
                let root_id = str_arg(&a, "rootId", 300)?;
                if let Some(folder_id) = crate::saf_library::folder_id_of_root(&root_id) {
                    let (folder, _) = saf_listing(folder_id).await?;
                    let job = crate::saf_library::start_index(
                        ctx.store.clone(),
                        saf_host()?,
                        folder,
                        ctx.mutations.clone(),
                    );
                    return Ok(serde_json::to_value(job)
                        .map_err(|e| CommandError::failed(e.to_string()))?);
                }
                let browser = browser(ctx)?;
                if dry_run_requested(&a)? {
                    require_root(&browser, &root_id)?;
                    return Ok(planned_change(
                        "start_directory_scan",
                        json!({"rootId": root_id}),
                    ));
                }
                let scan = browser.start_scan(&root_id).map_err(not_found_or_failed)?;
                scan_json(ctx, &scan)
            }
            "get_directory_scan" => {
                let job_id = str_arg(&a, "jobId", 300)?;
                if let Some(job) = crate::saf_library::scan_status(&job_id) {
                    return Ok(serde_json::to_value(job)
                        .map_err(|e| CommandError::failed(e.to_string()))?);
                }
                let browser = browser(ctx)?;
                let scan = browser.scan_status(&job_id).map_err(not_found_or_failed)?;
                scan_json(ctx, &scan)
            }
            "cancel_directory_scan" => {
                let job_id = str_arg(&a, "jobId", 300)?;
                // A granted folder's index runs to completion in batches; report where it is.
                if let Some(job) = crate::saf_library::scan_status(&job_id) {
                    return Ok(serde_json::to_value(job)
                        .map_err(|e| CommandError::failed(e.to_string()))?);
                }
                let browser = browser(ctx)?;
                let scan = browser.cancel_scan(&job_id).map_err(not_found_or_failed)?;
                scan_json(ctx, &scan)
            }
            "start_directory_sort_availability" => {
                let root_id = str_arg(&a, "rootId", 300)?;
                let relative = optional_str_arg(&a, "relativePath", 4096)?.unwrap_or_default();
                let options = DirectoryBrowseOptions {
                    query: optional_str_arg(&a, "query", 512)?,
                    duration_min: a.get("durationMin").and_then(Value::as_f64),
                    duration_max: a.get("durationMax").and_then(Value::as_f64),
                    release: crate::args::release_window(&a)?,
                    ..Default::default()
                };
                // A granted folder is not a registry root: it has no per-file index to probe, so every
                // sort option stays enabled (the UI treats "all fields available" as the plain state).
                if crate::saf_library::folder_id_of_root(&root_id).is_some() {
                    return Ok(saf_sort_availability(&root_id, &relative));
                }
                let browser = browser(ctx)?;
                let job =
                    blocking(move || browser.start_sort_availability(&root_id, &relative, options))
                        .await?;
                sanitized(ctx, &job)
            }
            "get_directory_sort_availability" => {
                let job_id = str_arg(&a, "jobId", 300)?;
                if let Some(root_id) = job_id.strip_prefix(SAF_SORT_JOB) {
                    return Ok(saf_sort_availability(root_id, ""));
                }
                let browser = browser(ctx)?;
                let job = blocking(move || browser.get_sort_availability(&job_id)).await?;
                sanitized(ctx, &job)
            }
            "cancel_directory_sort_availability" => {
                let job_id = str_arg(&a, "jobId", 300)?;
                if let Some(root_id) = job_id.strip_prefix(SAF_SORT_JOB) {
                    return Ok(saf_sort_availability(root_id, ""));
                }
                let browser = browser(ctx)?;
                let job = blocking(move || browser.cancel_sort_availability(&job_id)).await?;
                sanitized(ctx, &job)
            }
            "get_folder_index_status" => {
                let root_id = optional_str_arg(&a, "rootId", 300)?;
                let items = crate::folder_index::status(root_id.as_deref());
                let total = items.len();
                Ok(json!({"items": items, "total": total}))
            }
            "index_folder" => {
                let root_id = str_arg(&a, "rootId", 300)?;
                if dry_run_requested(&a)? {
                    return Ok(planned_change("index_folder", json!({"rootId": root_id})));
                }
                let started = crate::folder_index::index_folder(ctx, &root_id)
                    .map_err(not_found_or_failed)?;
                Ok(json!({
                    "rootId": root_id,
                    "started": started,
                    "status": crate::folder_index::status(Some(&root_id)).into_iter().next(),
                }))
            }
            other => Err(CommandError::new(
                ErrorCode::UnknownTool,
                format!("Unknown tool: {other}"),
            )),
        }
    })
}

fn not_found_or_failed(message: String) -> CommandError {
    if message.to_ascii_lowercase().contains("not found") || message.contains("not registered") {
        CommandError::new(ErrorCode::NotFound, safe_message(&message))
    } else {
        CommandError::failed(safe_message(&message))
    }
}

fn scan_json(
    ctx: &ServiceCtx,
    scan: &burrata_providers::directory_browser::DirectoryScan,
) -> Result<Value, CommandError> {
    let mut value = sanitized(ctx, scan)?;
    if let Some(error) = scan.error.as_deref() {
        value["error"] = json!(safe_message(error));
    }
    Ok(value)
}

#[cfg(test)]
mod root_view_tests {
    use super::*;

    #[test]
    fn only_the_desktop_app_sees_a_root_path() {
        let root = burrata_providers::directory_browser::DirectoryRoot {
            id: "r1".into(),
            name: "Music".into(),
            path: "/home/listener/Music".into(),
        };
        assert_eq!(
            root_view(true, &root),
            json!({"id":"r1","name":"Music","path":"/home/listener/Music","displayPath":"Music"})
        );
        // A network client gets only the last two folder names, never where the host keeps them.
        let remote = root_view(false, &root);
        assert_eq!(
            remote,
            json!({"id":"r1","name":"Music","displayPath":"Music"})
        );
        assert!(!remote.to_string().contains("listener"));
        let nested = burrata_providers::directory_browser::DirectoryRoot {
            id: "r2".into(),
            name: "Jazz".into(),
            path: "/mnt/disk/Music/Jazz".into(),
        };
        assert_eq!(root_view(false, &nested)["displayPath"], "Music/Jazz");
    }
}
