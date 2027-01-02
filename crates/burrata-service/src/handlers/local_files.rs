//! Window-only tools, group A: files on this computer, the downloads list, background library work and diagnostics.
//! Names listed here are offered to the desktop window alone ([`super::window_only`]).
use crate::{
    args::{optional_str_arg, str_arg},
    local_files, local_import, lyrics_file,
    support::{dry_run_requested, planned_change},
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_core::portable_playlist;
use burrata_engine::playlist_sync;
use burrata_providers::{lyrics, lyrics_autoplay_metadata};
use serde::Serialize;
use serde_json::{json, Value};
use std::path::PathBuf;

/// What the host does for this group.
pub trait LocalFilesHost: Send + Sync {
    /// Problems found while this host started.
    fn diagnostics(&self) -> Vec<String>;
    /// Whether the playlist folders are being watched.
    fn playlist_watcher_running(&self) -> bool;
    /// Where a playlist meant for someone else goes when no playlist folder serves.
    fn download_dir(&self) -> Option<PathBuf>;
    /// Bring in a Strawberry database; `None` looks for one in the usual places.
    fn seed_subsonic(&self, path: Option<PathBuf>) -> BoxFuture<'_, Result<Value, String>>;
    /// Stop the folder watcher and the background jobs, and wait for them.
    fn shutdown(&self) -> BoxFuture<'_, ()>;
}

pub(super) const NAMES: &[&str] = &[
    "list_jobs",
    "get_diagnostics",
    "list_assets_for_paths",
    "list_asset_presence_for_paths",
    "get_analysis_status_for_assets",
    "cancel_playback_resolution",
    "remove_playback_history_entry",
    "export_playback_diagnostics",
    "export_portable_playlist",
    "playlist_watcher_running",
    "cancel_remote_read",
    "preview_local_audio_import",
    "apply_local_audio_import",
    "import_local_file",
    "seed_subsonic",
    "save_current_track_lyrics_to_file",
];

/// Most paths or asset ids in one call.
const MAX_LISTED: usize = 200;

fn encode<T: Serialize>(value: &T) -> Result<Value, CommandError> {
    serde_json::to_value(value).map_err(|_| CommandError::failed("Result could not be encoded"))
}

fn decode<T: serde::de::DeserializeOwned>(a: &Value, key: &str) -> Result<T, CommandError> {
    serde_json::from_value(a.get(key).cloned().unwrap_or(Value::Null))
        .map_err(|error| CommandError::invalid_argument(format!("Invalid {key}: {error}")))
}

fn strings(a: &Value, key: &str, max: usize) -> Result<Vec<String>, CommandError> {
    let items: Vec<String> = decode(a, key)?;
    if items.len() > max {
        return Err(CommandError::invalid_argument(format!(
            "{key} may hold at most {max} entries"
        )));
    }
    Ok(items)
}

fn host(ctx: &ServiceCtx) -> Result<&dyn LocalFilesHost, CommandError> {
    ctx.local_files.as_deref().ok_or_else(|| {
        CommandError::new(ErrorCode::Unsupported, "This is unavailable on this host")
    })
}

/// What native playback is playing, with the saved track's names filled in.
fn playing(ctx: &ServiceCtx) -> Value {
    let Some(playback) = &ctx.playback else {
        return json!({});
    };
    let snapshot = playback.snapshot_page(0, 1);
    let saved = lyrics_autoplay_metadata::lookup_id(&snapshot)
        .and_then(|id| ctx.store.get_track(id).ok().flatten());
    lyrics_autoplay_metadata::with_saved_metadata(snapshot, saved.as_ref())
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        match name {
            "list_jobs" => encode(&ctx.store.list_jobs().map_err(CommandError::failed)?),
            "get_diagnostics" => Ok(json!(ctx
                .local_files
                .as_ref()
                .map(|host| host.diagnostics())
                .unwrap_or_default())),
            "list_assets_for_paths" => encode(
                &ctx.store
                    .list_assets_for_paths(&strings(&a, "paths", MAX_LISTED)?)
                    .map_err(CommandError::failed)?,
            ),
            "list_asset_presence_for_paths" => encode(
                &local_files::asset_presence_for_paths(
                    &ctx.store,
                    &strings(&a, "paths", MAX_LISTED)?,
                )
                .map_err(CommandError::failed)?,
            ),
            "get_analysis_status_for_assets" => encode(
                &ctx.analysis
                    .status_for_assets(&strings(&a, "assetIds", MAX_LISTED)?)
                    .map_err(|error| CommandError::failed(error.to_string()))?,
            ),
            "cancel_playback_resolution" => {
                let generation: u64 = decode(&a, "requestGeneration")?;
                if let Some(playback) = &ctx.playback {
                    playback.cancel_pending_native_sources_older_than(generation);
                }
                Ok(Value::Null)
            }
            "remove_playback_history_entry" => {
                let id = str_arg(&a, "sessionId", 200)?;
                if id.is_empty() {
                    return Err(CommandError::invalid_argument("Invalid history entry"));
                }
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        name,
                        json!({"sessionId":id,"confirmationToken":super::destructive::issue_for(name, &id)}),
                    ));
                }
                super::destructive::consume_for(name, &id, &a)?;
                Ok(json!(ctx
                    .history
                    .remove_entry(&id)
                    .map_err(CommandError::failed)?))
            }
            "cancel_remote_read" => {
                let id = str_arg(&a, "requestId", 300)?;
                Ok(json!(ctx
                    .provider_reads
                    .as_ref()
                    .is_some_and(|reads| reads.cancel(&id))))
            }
            "playlist_watcher_running" => Ok(json!(ctx
                .local_files
                .as_ref()
                .is_some_and(|host| host.playlist_watcher_running()))),
            "export_portable_playlist" => {
                let id = str_arg(&a, "collectionId", 300)?;
                let options: portable_playlist::PlaylistExportOptions = decode(&a, "options")?;
                let fallback = (options.purpose == portable_playlist::PlaylistPurpose::Share)
                    .then(|| host(ctx).ok().and_then(|host| host.download_dir()))
                    .flatten();
                encode(
                    &playlist_sync::export_portable_playlist_path_with_fallback(
                        &ctx.store,
                        &id,
                        &options,
                        fallback.as_deref(),
                    )
                    .map_err(CommandError::failed)?,
                )
            }
            "preview_local_audio_import" => {
                let paths = strings(&a, "paths", local_import::MAX_IMPORT_FILES)?;
                encode(
                    &local_import::preview(&ctx.store, paths)
                        .await
                        .map_err(CommandError::failed)?,
                )
            }
            "apply_local_audio_import" => {
                let seals: Vec<local_import::LocalAudioFileSeal> = decode(&a, "seals")?;
                let _guard = ctx.mutations.lock().await;
                let tracks = local_import::apply(&ctx.store, &seals, |_| Ok(()))
                    .await
                    .map_err(CommandError::failed);
                // A failure part way through leaves the earlier files imported.
                ctx.notify_library();
                encode(&tracks?)
            }
            "import_local_file" => {
                let path = str_arg(&a, "path", 4096)?;
                let _guard = ctx.mutations.lock().await;
                let track = local_import::import_file(&ctx.store, &path, None)
                    .await
                    .map_err(CommandError::failed)?;
                ctx.notify_library();
                encode(&track)
            }
            "export_playback_diagnostics" => {
                let settings = ctx.store.settings().map_err(CommandError::failed)?;
                let snapshot = ctx
                    .playback
                    .as_ref()
                    .map_or(Value::Null, |playback| playback.snapshot_page(0, 1));
                let (report, event_count) = crate::playback_report::playback_report(
                    &settings,
                    &snapshot,
                    a.get("testerObservations"),
                )
                .await;
                Ok(json!({"report":report,"eventCount":event_count}))
            }
            "seed_subsonic" => {
                let discovered: bool = decode(&a, "discovered")?;
                let path = optional_str_arg(&a, "path", 4096)?.map(PathBuf::from);
                if discovered == path.is_some() {
                    return Err(CommandError::invalid_argument(
                        "Give the path of a Strawberry database, or set discovered",
                    ));
                }
                let host = host(ctx)?;
                let _library_write = ctx
                    .store
                    .try_library_write()
                    .map_err(CommandError::failed)?;
                let status = host
                    .seed_subsonic(path)
                    .await
                    .map_err(CommandError::failed)?;
                ctx.notify_library();
                Ok(status)
            }
            "save_current_track_lyrics_to_file" => {
                let visible: Option<lyrics::LyricsRequestInput> = decode(&a, "visibleTrack")?;
                let source_hash = str_arg(&a, "sourceHash", 128)?;
                let _guard = ctx.mutations.lock().await;
                let saved = lyrics_file::save_shown_lyrics(
                    &ctx.store,
                    &ctx.artists,
                    &|| playing(ctx),
                    visible,
                    &source_hash,
                )
                .await
                .map_err(CommandError::failed)?;
                ctx.notify_library();
                Ok(saved)
            }
            _ => Err(CommandError::new(
                ErrorCode::UnknownTool,
                format!("Unknown tool: {name}"),
            )),
        }
    })
}
