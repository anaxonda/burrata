//! Window-only tools, group B: settings, backups, restore, reset and upgrades.
//! Names listed here are offered to the desktop window alone ([`super::window_only`]).
//! Restore, factory reset, settings reset and clearing history are the existing two-step tools.
use crate::{BoxFuture, CommandError, ErrorCode, ServiceCtx};
use burrata_core::models::Settings;
use burrata_engine::{
    backup_frontend_preferences, backup_state, playlist_sync, restore_work_policy as policy,
};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::LazyLock,
};

/// What only the host knows.
pub trait RestoredHost: Send + Sync {
    fn profile_dir(&self) -> &Path;
    /// Queue the imported AutoTag jobs the user enabled again.
    fn resume_autotag(&self) -> Result<(), String>;
}

/// A restore handoff is cleared only by a later start of the player than the one that reads it.
static SESSION: LazyLock<String> = LazyLock::new(|| uuid::Uuid::new_v4().to_string());

pub(super) const NAMES: &[&str] = &[
    "migrate_native_playback",
    "preview_restored_playlist_sync",
    "resume_reviewed_restored_playlist_sync",
    "export_backup_settings",
    "inspect_backup_settings",
    "apply_backup_settings",
    "submit_backup_checkpoint",
    "get_restore_work_policy",
    "review_restored_automatic_work",
    "get_backup_frontend_preferences",
    "ack_backup_frontend_preferences",
    "get_backup_playback_restore",
    "ack_backup_playback_restore",
    "get_factory_reset_status",
    "ack_factory_reset",
    "save_settings",
];

fn argument<T: DeserializeOwned>(arguments: &Value, key: &str) -> Result<T, CommandError> {
    serde_json::from_value(arguments.get(key).cloned().unwrap_or(Value::Null))
        .map_err(|error| CommandError::invalid_argument(format!("{key}: {error}")))
}

fn answer(value: impl serde::Serialize) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

/// The app's settings save. The window grants its own file access to a new music folder.
fn save_settings(ctx: &ServiceCtx, settings: Settings) -> Result<(), String> {
    crate::shared::validate_settings_for_save(&settings)?;
    let previous = ctx.store.settings()?;
    if previous.music_directory != settings.music_directory
        && ctx.store.list_jobs()?.iter().any(|job| {
            matches!(
                job.state.as_str(),
                "queued"
                    | "waiting_for_peer"
                    | "downloading"
                    | "validating"
                    | "tagging"
                    | "publishing"
                    | "finalizing"
            )
        })
    {
        return Err("Wait for active downloads to finish or cancel them before changing the music directory".into());
    }
    if !settings.music_directory.is_empty() {
        let path = Path::new(&settings.music_directory);
        if !path.is_absolute() {
            return Err("Music directory must be an absolute path".into());
        }
        std::fs::create_dir_all(path)
            .map_err(|error| format!("Cannot create music directory: {error}"))?;
    }
    if !settings.background_source_preparation {
        burrata_providers::source_preparation::yield_to_playback();
    }
    ctx.store.save_settings(&settings)?;
    if previous.crossfade_enabled != settings.crossfade_enabled
        || previous.soft_next_enabled != settings.soft_next_enabled
        || previous.soft_track_selection_enabled != settings.soft_track_selection_enabled
        || previous.crossfade_seconds != settings.crossfade_seconds
        || previous.matching_level != settings.matching_level
        || previous.flexible_matching != settings.flexible_matching
    {
        if let Some(playback) = ctx.playback.as_deref() {
            playback.crossfade_settings_changed();
        }
    }
    burrata_providers::playback_diagnostics::set_enabled(settings.playback_diagnostics_enabled);
    let _ = ctx.emit_event("settings-changed", json!({}));
    Ok(())
}

/// Folders and tools of this computer for the setup page. The window adds what only it knows
/// (`mcpCommand`, `browser`).
pub(super) fn add_host_setup(
    store: &burrata_store::storage::Store,
    snapshot: &mut Value,
) -> Result<(), String> {
    use burrata_providers::tools;
    let settings = store.settings()?;
    let paths = [
        ("yt-dlp", settings.yt_dlp_path.as_str()),
        ("ffmpeg", settings.ffmpeg_path.as_str()),
        ("ffprobe", settings.ffprobe_path.as_str()),
        ("node", settings.js_runtime_path.as_str()),
    ]
    .map(|(name, configured)| {
        let path = tools::executable(configured, name);
        let origin = if configured.starts_with("system:") {
            "system"
        } else if Path::new(configured).is_absolute() {
            "custom"
        } else if tools::bundled_executable(name).as_ref() == Some(&path) {
            "bundled"
        } else {
            "system"
        };
        json!({"name":name,"path":path,"origin":origin})
    });
    snapshot["musicDirectory"] = json!(settings.music_directory);
    snapshot["toolPaths"] = json!(paths);
    snapshot["usesManagedYtDlp"] = json!(burrata_providers::acquisition::uses_managed_ytdlp(
        &settings.yt_dlp_path
    ));
    Ok(())
}

fn run(
    ctx: &ServiceCtx,
    host: &dyn RestoredHost,
    name: &str,
    a: &Value,
) -> Result<Value, CommandError> {
    let backups = || {
        ctx.backups
            .as_ref()
            .map(|service| service.manager.clone())
            .ok_or_else(|| {
                CommandError::new(ErrorCode::Unsupported, "Backups are not available here")
            })
    };
    let store = &ctx.store;
    let progress = &crate::playlist_enrichment::progress;
    let result = match name {
        "preview_restored_playlist_sync" => store
            .settings()
            .map_err(|error| error.to_string())
            .and_then(|settings| playlist_sync::preview_restored_playlist_sync(store, &settings))
            .and_then(answer),
        "resume_reviewed_restored_playlist_sync" => {
            let token: String = argument(a, "reviewToken")?;
            store
                .settings()
                .map_err(|error| error.to_string())
                .and_then(|settings| {
                    playlist_sync::resume_reviewed_restored_playlist_sync(store, &settings, &token)
                })
                .and_then(answer)
        }
        "export_backup_settings" => {
            let path: PathBuf = argument(a, "path")?;
            backups()?
                .export_settings(ctx.events.as_ref(), &path)
                .and_then(|()| answer(true))
        }
        "inspect_backup_settings" => {
            let path: PathBuf = argument(a, "path")?;
            backups()?.inspect_settings_path(&path).and_then(answer)
        }
        "apply_backup_settings" => {
            let preview: String = argument(a, "previewId")?;
            let selection = argument(a, "selection")?;
            backups()?
                .apply_settings_import(&preview, selection)
                .and_then(answer)
        }
        "submit_backup_checkpoint" => {
            let response = argument(a, "response")?;
            backups()?
                .submit_frontend_checkpoint(response)
                .and_then(answer)
        }
        "get_restore_work_policy" => if a.get("panel") == Some(&Value::Bool(true)) {
            policy::panel(store, progress)
        } else {
            Ok(policy::flags(store))
        }
        .and_then(answer),
        "review_restored_automatic_work" => {
            let resume: policy::ResumeAutomaticWork = argument(a, "resume")?;
            policy::review(store, resume.clone(), progress).and_then(|reviewed| {
                if let Some(playback) = ctx.playback.as_deref() {
                    playback.loudness_settings_changed();
                }
                if resume.metadata_retag_analysis {
                    ctx.analysis.queue(None, false)?;
                }
                if resume.asset_autotag {
                    host.resume_autotag()?;
                }
                if resume.background_source_preparation {
                    burrata_providers::source_preparation::schedule_saved(ctx.acquisition.clone());
                }
                if resume.playlist_enrichment {
                    crate::playlist_enrichment::wake();
                }
                answer(reviewed)
            })
        }
        "get_backup_frontend_preferences" => {
            backup_frontend_preferences::read_or_migrate(store, &SESSION).and_then(answer)
        }
        "ack_backup_frontend_preferences" => {
            let nonce: String = argument(a, "nonce")?;
            let receipt: String = argument(a, "receiptSessionId")?;
            backup_frontend_preferences::acknowledge(store, &SESSION, &nonce, &receipt)
                .and_then(answer)
        }
        "get_backup_playback_restore" => {
            backup_state::read_playback_handoff(store, SESSION.clone()).and_then(answer)
        }
        "ack_backup_playback_restore" => {
            let nonce: String = argument(a, "nonce")?;
            let receipt: String = argument(a, "receiptSessionId")?;
            backup_frontend_preferences::acknowledge_key(
                store,
                &SESSION,
                backup_state::BACKUP_PLAYBACK_HANDOFF_KEY,
                &nonce,
                &receipt,
            )
            .and_then(answer)
        }
        "get_factory_reset_status" => {
            burrata_engine::factory_reset::status(host.profile_dir()).and_then(answer)
        }
        "ack_factory_reset" => {
            let id = argument(a, "resetId")?;
            burrata_engine::factory_reset::acknowledge(host.profile_dir(), id).and_then(answer)
        }
        "save_settings" => save_settings(ctx, argument(a, "settings")?).and_then(answer),
        _ => {
            return Err(CommandError::new(
                ErrorCode::UnknownTool,
                format!("Unknown tool: {name}"),
            ))
        }
    };
    result.map_err(CommandError::failed)
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    arguments: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        if name == "migrate_native_playback" {
            let playback = ctx.playback.clone().ok_or_else(|| {
                CommandError::new(ErrorCode::Unsupported, "This player plays nothing")
            })?;
            let legacy = arguments.get("legacy").cloned().unwrap_or(Value::Null);
            return playback
                .migrate_native_playback(legacy)
                .await
                .map_err(CommandError::failed);
        }
        let host = ctx.restored.clone().ok_or_else(|| {
            CommandError::new(ErrorCode::Unsupported, "This player has no window to serve")
        })?;
        run(ctx, host.as_ref(), name, &arguments)
    })
}
