//! Portable playlist export/import, local playlist files, mirror options and
//! sync, playlist hierarchy and remote playlist bindings. All of it works on
//! the headless daemon: exports are rendered as text (never written to a host
//! path), local playlist files are named by id (from `scan_local_playlists`),
//! and remote bindings are store data. Refreshing or syncing a remote playlist
//! still needs a signed-in provider session (the existing remote tools answer
//! for that). Results carry no host paths.
use super::library_files::{safe_message, strip_host_paths};
use crate::{
    args::{optional_str_arg, str_arg},
    support::{dry_run_requested, planned_change},
    tracks::required_track,
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_core::{
    models::Track,
    portable_playlist::{
        self, ArtistCredit, PlaylistExportOptions, PlaylistInput, PlaylistPurpose, PortableEntry,
        PortableTrack,
    },
};
use burrata_engine::{
    playlist_files, playlist_hierarchy, playlist_mirror_options, playlist_sync,
    playlist_sync::{
        HistoryMirrorOptions, PortablePlaylistImportOptions, PortablePlaylistProviderSelection,
    },
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::Arc;

pub(super) const NAMES: &[&str] = &[
    "preview_portable_playlist_export",
    "render_portable_playlist_export",
    "preview_history_playlist_export",
    "render_history_playlist_export",
    "preview_portable_playlist_import",
    "apply_portable_playlist_import",
    "resolve_portable_playback_candidate",
    "scan_local_playlists",
    "import_local_playlist",
    "place_imported_playlist_items",
    "get_playlist_mirror_options",
    "set_playlist_mirror_options",
    "get_history_mirror_options",
    "set_history_mirror_options",
    "sync_playlists",
    "resume_playlist_mirror",
    "save_playlist_hierarchy",
    "list_remote_playlist_bindings",
    "set_remote_playlist_write_sync_enabled",
];

fn failed(message: String) -> CommandError {
    if message.contains("not found") || message.contains("was not found") {
        CommandError::new(ErrorCode::NotFound, safe_message(&message))
    } else {
        CommandError::failed(safe_message(&message))
    }
}

fn encode<T: serde::Serialize>(ctx: &ServiceCtx, value: &T) -> Result<Value, CommandError> {
    let mut value = serde_json::to_value(value)
        .map_err(|_| CommandError::failed("Result could not be encoded"))?;
    if !ctx.caller.shows_host_paths() {
        strip_host_paths(&mut value);
    }
    Ok(value)
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, CommandError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| CommandError::failed("The operation did not finish"))?
        .map_err(failed)
}

fn parse_arg<T: serde::de::DeserializeOwned + Default>(
    a: &Value,
    key: &str,
) -> Result<T, CommandError> {
    match a.get(key) {
        None | Some(Value::Null) => Ok(T::default()),
        Some(value) => serde_json::from_value(value.clone())
            .map_err(|error| CommandError::invalid_argument(format!("Invalid {key}: {error}"))),
    }
}

fn playlist_text(a: &Value) -> Result<String, CommandError> {
    let text = str_arg(a, "text", 2 * 1024 * 1024)?;
    Ok(text)
}

/// Stable id of a local playlist file (never the path itself).
fn playlist_file_id(path: &str) -> String {
    format!("{:x}", Sha256::digest(path.as_bytes()))[..16].to_owned()
}

fn local_playlist_path(ctx: &ServiceCtx, id: &str) -> Result<String, CommandError> {
    let settings = ctx.store.settings().map_err(CommandError::failed)?;
    playlist_files::list_local_playlists(&settings)
        .map_err(failed)?
        .into_iter()
        .find(|file| playlist_file_id(&file.path) == id)
        .map(|file| file.path)
        .ok_or_else(|| CommandError::new(ErrorCode::NotFound, "Playlist file was not found"))
}

/// A service for store-only remote playlist state when the host has none.
struct NoSessionTransport;

#[async_trait::async_trait]
impl burrata_providers::provider_transport::ProviderTransport for NoSessionTransport {
    fn provider_operations_supported(&self) -> bool {
        false
    }
    async fn provider_operation(
        &self,
        _provider: &str,
        _operation: &str,
        _args: Value,
    ) -> Result<Value, String> {
        Err("A signed-in provider session is not available on this host".into())
    }
    async fn provider_operation_cancellable(
        &self,
        _provider: &str,
        _operation: &str,
        _args: Value,
        _cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    ) -> Result<Value, String> {
        Err("A signed-in provider session is not available on this host".into())
    }
}

fn remote_service(
    ctx: &ServiceCtx,
) -> Arc<burrata_providers::remote_playlists::RemotePlaylistService> {
    ctx.remote_playlists.clone().unwrap_or_else(|| {
        Arc::new(
            burrata_providers::remote_playlists::RemotePlaylistService::new(
                ctx.store.clone(),
                Arc::new(NoSessionTransport),
            ),
        )
    })
}

fn shared_export_input(name: String, tracks: Vec<Track>) -> PlaylistInput {
    PlaylistInput {
        name,
        entries: tracks
            .into_iter()
            .map(|track| PortableEntry {
                track: PortableTrack {
                    title: track.title,
                    artists: (!track.artist.trim().is_empty())
                        .then(|| ArtistCredit {
                            name: track.artist,
                            role: "primary".into(),
                            ..Default::default()
                        })
                        .into_iter()
                        .collect(),
                    album: track.album,
                    duration_seconds: track.duration_seconds,
                    ..Default::default()
                },
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        match name {
            "preview_portable_playlist_export" | "render_portable_playlist_export" => {
                let id = str_arg(&a, "collectionId", 300)?;
                let options: PlaylistExportOptions = parse_arg(&a, "options")?;
                let store = ctx.store.clone();
                if super::VISIBLE_SHARED_PLAYLIST_IDS.try_with(|_| ()).is_ok() {
                    super::require_shared_playlist(&id)?;
                    if options.purpose != PlaylistPurpose::Share {
                        return Err(CommandError::invalid_argument(
                            "Guest playlist exports support Share only",
                        ));
                    }
                    // Read the task-local here: the blocking thread has none.
                    let guest_rows = super::guest_rows(&id);
                    let input = blocking(move || {
                        let collection = store
                            .list_collections()?
                            .into_iter()
                            .find(|collection| collection.id == id)
                            .ok_or("Playlist not found")?;
                        let tracks = match guest_rows {
                            Some(rows) => super::all_guest_rows(&store, rows)?,
                            None => store.list_tracks("collection", Some(&id))?,
                        };
                        Ok(shared_export_input(collection.name, tracks))
                    })
                    .await?;
                    let options = PlaylistExportOptions::default();
                    return if name == "preview_portable_playlist_export" {
                        let preview =
                            portable_playlist::preview_export(&input, &options).map_err(failed)?;
                        encode(ctx, &preview)
                    } else {
                        let text =
                            portable_playlist::serialize(&input, &options).map_err(failed)?;
                        Ok(json!({"fileName":"playlist.m3u8","text":text}))
                    };
                }
                if name == "preview_portable_playlist_export" {
                    encode(
                        ctx,
                        &blocking(move || {
                            playlist_sync::preview_portable_playlist_export(&store, &id, &options)
                        })
                        .await?,
                    )
                } else {
                    let text = blocking(move || {
                        playlist_sync::render_portable_playlist_export(&store, &id, &options)
                    })
                    .await?;
                    Ok(json!({"fileName":"playlist.m3u8","text":text}))
                }
            }
            "preview_history_playlist_export" | "render_history_playlist_export" => {
                let options: PlaylistExportOptions = parse_arg(&a, "options")?;
                let history = ctx.history.clone();
                if name == "preview_history_playlist_export" {
                    let (preview, files, snapshot) =
                        blocking(move || playlist_sync::preview_history_export(&history, &options))
                            .await?;
                    let mut preview = encode(ctx, &preview)?;
                    preview["fileCount"] = json!(files);
                    preview["snapshot"] = json!(snapshot);
                    Ok(preview)
                } else {
                    let file = a["file"].as_u64().map(|number| number as usize);
                    let snapshot = a["snapshot"].as_str().map(str::to_owned);
                    let text = blocking(move || {
                        playlist_sync::render_history_export(
                            &history,
                            &options,
                            playlist_sync::HistoryExportPart { file, snapshot },
                        )
                    })
                    .await?;
                    let name = file.map_or("history.m3u8".into(), |n| format!("history-{n}.m3u8"));
                    Ok(json!({"fileName":name,"text":text}))
                }
            }
            "preview_portable_playlist_import" => {
                let text = playlist_text(&a)?;
                let options: PortablePlaylistImportOptions = parse_arg(&a, "options")?;
                let settings = ctx.store.settings().map_err(CommandError::failed)?;
                encode(
                    ctx,
                    &playlist_sync::preview_portable_playlist_import_with_options(
                        &ctx.store,
                        &ctx.acquisition,
                        &settings,
                        &text,
                        options,
                    )
                    .await
                    .map_err(failed)?,
                )
            }
            "apply_portable_playlist_import" => {
                let text = playlist_text(&a)?;
                let preview_id = str_arg(&a, "previewId", 300)?;
                let hash = str_arg(&a, "expectedSourceHash", 128)?;
                let destination_name = optional_str_arg(&a, "destinationName", 512)?;
                let folder = optional_str_arg(&a, "destinationFolderPath", 2048)?;
                let selections: Vec<PortablePlaylistProviderSelection> =
                    parse_arg(&a, "providerSelections")?;
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        name,
                        json!({"previewId":preview_id,"destinationName":destination_name,
                            "destinationFolderPath":folder,"providerSelections":selections.len()}),
                    ));
                }
                let _guard = ctx.mutations.lock().await;
                let settings = ctx.store.settings().map_err(CommandError::failed)?;
                let result = playlist_sync::apply_portable_playlist_import_with_providers(
                    &ctx.store,
                    &ctx.acquisition,
                    &settings,
                    &text,
                    &preview_id,
                    &hash,
                    destination_name.as_deref(),
                    folder.as_deref(),
                    &selections,
                )
                .await
                .map_err(failed)?;
                ctx.notify_library();
                encode(ctx, &result)
            }
            "resolve_portable_playback_candidate" => {
                let track = super::navigation::listing(&ctx.store, &a)?;
                let settings = ctx.store.settings().map_err(CommandError::failed)?;
                let (_cancel, receiver) = tokio::sync::watch::channel(false);
                let candidate = playlist_sync::resolve_portable_playback_candidate(
                    &ctx.store,
                    &ctx.acquisition,
                    &track,
                    &settings,
                    receiver,
                )
                .await
                .map_err(failed)?;
                Ok(json!({"candidate": match candidate {
                    Some(candidate) => encode(ctx, &candidate)?,
                    None => Value::Null,
                }}))
            }
            "scan_local_playlists" => {
                let store = ctx.store.clone();
                let scan = blocking(move || {
                    playlist_files::scan_local_playlists(
                        &store.settings().map_err(|e| e.to_string())?,
                    )
                })
                .await?;
                // The window works with paths, as the desktop app's own command does.
                if ctx.caller.shows_host_paths() {
                    return encode(ctx, &scan);
                }
                Ok(json!({
                    "files": scan.files.iter().map(|file| json!({
                        "id": playlist_file_id(&file.path),
                        "name": file.name,
                        "modified": file.modified,
                        "trackCount": file.track_count,
                        "warning": file.warning.as_deref().map(safe_message),
                    })).collect::<Vec<_>>(),
                    "roots": scan.roots.iter().enumerate().map(|(index, root)| json!({
                        "index": index, "available": root.available, "readable": root.readable,
                    })).collect::<Vec<_>>(),
                    "warningCount": scan.warnings.len(),
                }))
            }
            "import_local_playlist" => {
                let refresh = a.get("refresh").and_then(Value::as_bool).unwrap_or(false);
                // The window names the file by its path, as the desktop command does; others by id.
                let given =
                    optional_str_arg(&a, "path", 4096)?.filter(|_| ctx.caller.shows_host_paths());
                let (id, path) = match given {
                    Some(path) => (playlist_file_id(&path), path),
                    None => {
                        let id = str_arg(&a, "playlistId", 64)?;
                        let path = local_playlist_path(ctx, &id)?;
                        (id, path)
                    }
                };
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        name,
                        json!({"playlistId":id,"refresh":refresh}),
                    ));
                }
                let _guard = ctx.mutations.lock().await;
                let result = playlist_sync::import_local_playlist_with_files(
                    &ctx.store,
                    &path,
                    refresh,
                    |_| Ok(()),
                )
                .await
                .map_err(failed)?;
                ctx.notify_library();
                encode(ctx, &result)
            }
            "place_imported_playlist_items" => {
                let id = str_arg(&a, "collectionId", 300)?;
                let folder = str_arg(&a, "folderPath", 2048)?;
                let section = a
                    .get("sectionName")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let count = a
                    .get("occurrenceCount")
                    .and_then(Value::as_u64)
                    .filter(|n| *n <= 100_000)
                    .ok_or_else(|| {
                        CommandError::invalid_argument("occurrenceCount must be 0-100000")
                    })? as usize;
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        name,
                        json!({"collectionId":id,"folderPath":folder,"sectionName":section,"occurrenceCount":count}),
                    ));
                }
                let store = ctx.store.clone();
                let hierarchy = blocking(move || {
                    let _lease = store.try_library_write().map_err(|e| e.to_string())?;
                    playlist_hierarchy::place_imported_items(&store, &id, &folder, &section, count)
                })
                .await?;
                encode(ctx, &hierarchy)
            }
            "get_playlist_mirror_options" => {
                let id = str_arg(&a, "collectionId", 300)?;
                let store = ctx.store.clone();
                encode(
                    ctx,
                    &blocking(move || {
                        playlist_mirror_options::get_playlist_mirror_options(&store, &id)
                    })
                    .await?,
                )
            }
            "set_playlist_mirror_options" => {
                let id = str_arg(&a, "collectionId", 300)?;
                let options: playlist_mirror_options::PlaylistMirrorOptions =
                    serde_json::from_value(a.get("options").cloned().unwrap_or(Value::Null))
                        .map_err(|e| {
                            CommandError::invalid_argument(format!("Invalid options: {e}"))
                        })?;
                if dry_run_requested(&a)? {
                    let store = ctx.store.clone();
                    let id2 = id.clone();
                    let current = blocking(move || {
                        playlist_mirror_options::get_playlist_mirror_options(&store, &id2)
                    })
                    .await?;
                    return Ok(planned_change(
                        name,
                        json!({"collectionId":id,"from":current.options,"to":options}),
                    ));
                }
                let store = ctx.store.clone();
                encode(
                    ctx,
                    &blocking(move || {
                        playlist_mirror_options::set_playlist_mirror_options(&store, &id, options)
                    })
                    .await?,
                )
            }
            "get_history_mirror_options" => {
                let store = ctx.store.clone();
                encode(
                    ctx,
                    &blocking(move || playlist_sync::get_history_mirror_options(&store)).await?,
                )
            }
            "set_history_mirror_options" => {
                let mut raw = a.get("options").cloned().unwrap_or(Value::Null);
                if let Some(object) = raw.as_object_mut() {
                    object.entry("schemaVersion").or_insert(json!(1));
                }
                let options: HistoryMirrorOptions = serde_json::from_value(raw)
                    .map_err(|e| CommandError::invalid_argument(format!("Invalid options: {e}")))?;
                if dry_run_requested(&a)? {
                    let store = ctx.store.clone();
                    let current =
                        blocking(move || playlist_sync::get_history_mirror_options(&store)).await?;
                    return Ok(planned_change(name, json!({"from":current,"to":options})));
                }
                let store = ctx.store.clone();
                encode(
                    ctx,
                    &blocking(move || playlist_sync::set_history_mirror_options(&store, options))
                        .await?,
                )
            }
            "sync_playlists" => {
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        name,
                        json!({"action":"rescan the playlist folders and rewrite the managed mirrors"}),
                    ));
                }
                let only_changes = a
                    .get("onlyChanges")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                // An automatic check runs beside other changes, as the desktop's folder watcher does: on a phone
                // it takes seconds, and adding a song must not wait for it.
                let mut guard = None;
                if !only_changes {
                    guard = Some(ctx.mutations.lock().await);
                }
                // The window asks the person about a DJ XML file that another app changed, as
                // the desktop command does. Without an answer that file stays as it is.
                let ask = !only_changes && ctx.caller.shows_host_paths();
                let choice = match optional_str_arg(&a, "djChoice", 16)?.as_deref() {
                    None => None,
                    Some("replace") => Some(true),
                    Some("keepBoth") => Some(false),
                    Some(_) => {
                        return Err(CommandError::invalid_argument(
                            "djChoice must be replace or keepBoth",
                        ))
                    }
                };
                let store = ctx.store.clone();
                let history = ctx.history.clone();
                let (status, folder_id, changed, conflict) = blocking(move || {
                    let settings = store.settings().map_err(|e| e.to_string())?;
                    let before = store.playlist_sync_revisions()?.generation;
                    let conflict = std::cell::RefCell::new(None);
                    let status = if ask {
                        playlist_sync::sync_interactive(&store, &settings, &history, &|file| {
                            use playlist_sync::DjChoice;
                            match choice {
                                Some(true) => DjChoice::Replace,
                                Some(false) => DjChoice::KeepBoth,
                                None => {
                                    *conflict.borrow_mut() = Some(file.to_owned());
                                    DjChoice::Cancel
                                }
                            }
                        })?
                    } else if only_changes {
                        playlist_sync::sync_playlists_with_history(&store, &settings, &history)?
                    } else {
                        playlist_sync::force_sync_playlists_with_history(
                            &store, &settings, &history,
                        )?
                    };
                    let changed = store.playlist_sync_revisions()?.generation != before;
                    Ok((
                        status,
                        settings.playlist_folder_id.clone(),
                        changed,
                        conflict.into_inner(),
                    ))
                })
                .await?;
                // Pages answer this event with another sync where no watcher runs: one that changed nothing
                // must stay silent, or it would never end.
                if changed {
                    ctx.notify_library();
                }
                let mirrors = status.mirrors_directory.clone();
                let mut value = encode(ctx, &status)?;
                if let Some(file) = conflict {
                    value["djConflict"] = json!(file);
                }
                // Android: copy the managed playlist files into the chosen granted folder, one way.
                if !folder_id.is_empty() {
                    if let (Some(host), Some(dir)) = (crate::saf_library::host(), mirrors) {
                        if guard.is_none() {
                            guard = Some(ctx.mutations.lock().await);
                        }
                        let store = ctx.store.clone();
                        let copied = blocking(move || {
                            // The folder may have been changed or cleared while the check ran.
                            let settings = store.settings().map_err(|e| e.to_string())?;
                            if settings.playlist_folder_id != folder_id {
                                return Ok(Default::default());
                            }
                            crate::saf_library::copy_playlist_files(
                                &store,
                                host.as_ref(),
                                &folder_id,
                                std::path::Path::new(&dir),
                            )
                        })
                        .await;
                        let warnings = match copied {
                            Ok(copy) => {
                                value["playlistFolderCopied"] = json!(copy.written);
                                copy.warnings
                            }
                            Err(error) => vec![format!(
                                "Could not copy playlist files to the playlist folder: {error}"
                            )],
                        };
                        if !warnings.is_empty() {
                            if let Some(list) = value["warnings"].as_array_mut() {
                                list.extend(warnings.into_iter().map(Value::from));
                            } else {
                                value["warnings"] = json!(warnings);
                            }
                        }
                    }
                }
                drop(guard);
                Ok(value)
            }
            "resume_playlist_mirror" => {
                let id = str_arg(&a, "collectionId", 300)?;
                if dry_run_requested(&a)? {
                    return Ok(planned_change(name, json!({"collectionId":id})));
                }
                let store = ctx.store.clone();
                let history = ctx.history.clone();
                let id2 = id.clone();
                blocking(move || {
                    let settings = store.settings().map_err(|e| e.to_string())?;
                    // Paused files are reported by key: a playlist, a section of one, or the listening history.
                    if id2 == "history" || id2.starts_with("history:") {
                        return playlist_sync::resume_history_mirror(&store, &history, &settings);
                    }
                    playlist_sync::resume_playlist_mirror(&store, &settings, &id2)
                })
                .await?;
                Ok(json!({"collectionId":id,"resumed":true}))
            }
            "save_playlist_hierarchy" => {
                let hierarchy: playlist_hierarchy::PlaylistHierarchy =
                    serde_json::from_value(a.get("hierarchy").cloned().unwrap_or(Value::Null))
                        .map_err(|e| {
                            CommandError::invalid_argument(format!("Invalid hierarchy: {e}"))
                        })?;
                playlist_hierarchy::validate(&hierarchy).map_err(CommandError::invalid_argument)?;
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        name,
                        json!({"folders":hierarchy.folders.len(),"playlists":hierarchy.playlists.len()}),
                    ));
                }
                let store = ctx.store.clone();
                let saved = blocking(move || {
                    let _lease = store.try_library_write().map_err(|e| e.to_string())?;
                    playlist_hierarchy::save(&store, &hierarchy)
                })
                .await?;
                encode(ctx, &saved)
            }
            "list_remote_playlist_bindings" => {
                let provider = optional_str_arg(&a, "provider", 32)?;
                if provider
                    .as_deref()
                    .is_some_and(|p| !matches!(p, "spotify" | "youtube"))
                {
                    return Err(CommandError::invalid_argument(
                        "provider must be spotify or youtube",
                    ));
                }
                let service = remote_service(ctx);
                let bindings = blocking(move || service.list_bindings(provider.as_deref())).await?;
                let mut value = encode(ctx, &bindings)?;
                if let Some(items) = value.as_array_mut() {
                    for item in items {
                        if let Some(object) = item.as_object_mut() {
                            object.remove("accountId");
                        }
                    }
                }
                Ok(json!({"bindings": value}))
            }
            "set_remote_playlist_write_sync_enabled" => {
                let provider = str_arg(&a, "provider", 32)?;
                if !matches!(provider.as_str(), "spotify" | "youtube") {
                    return Err(CommandError::invalid_argument(
                        "provider must be spotify or youtube",
                    ));
                }
                let enabled = a
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| CommandError::invalid_argument("enabled must be a boolean"))?;
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        name,
                        json!({"provider":provider,"enabled":enabled}),
                    ));
                }
                let service = remote_service(ctx);
                let effective =
                    blocking(move || service.set_write_sync_enabled(&provider, enabled)).await?;
                Ok(json!({"enabled": effective}))
            }
            other => Err(CommandError::new(
                ErrorCode::UnknownTool,
                format!("Unknown tool: {other}"),
            )),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_export_preserves_duplicates_without_host_metadata() {
        let track = Track {
            id: "private-listing".into(),
            provider: "jellyfin".into(),
            provider_id: "private-provider-item".into(),
            source_url: "https://private.example/stream".into(),
            local_path: Some("/private/library.wav".into()),
            artwork_url: Some("https://private.example/cover".into()),
            favorite: true,
            provenance: json!({"candidateUrl":"https://private.example/audio","rating":5}),
            title: "Shared song".into(),
            artist: "Shared artist".into(),
            album: Some("Shared album".into()),
            duration_seconds: Some(120.0),
            ..Default::default()
        };
        let input = shared_export_input("Shared playlist".into(), vec![track.clone(), track]);
        let text = portable_playlist::serialize(&input, &PlaylistExportOptions::default()).unwrap();
        assert!(!text.contains("private"));
        assert!(!text.contains("jellyfin"));
        let parsed = portable_playlist::parse(&text).unwrap();
        assert_eq!(parsed.name, "Shared playlist");
        assert_eq!(parsed.entries.len(), 2);
        assert_ne!(parsed.entries[0].id, parsed.entries[1].id);
        assert_eq!(parsed.entries[0].track, parsed.entries[1].track);
        assert_eq!(parsed.entries[0].track.title, "Shared song");
        assert!(parsed.entries[0].track.rating.is_none());
    }
}
