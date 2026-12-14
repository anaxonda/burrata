//! The local Soulseek (slskd) service: shared folders and the managed
//! download policy. Folder and policy changes edit the managed deployment and
//! restart it, so they are manage-scoped and previewable.
use crate::{
    args::{optional_str_arg, require_no_arguments, str_arg},
    support::{dry_run_requested, planned_change},
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_providers::{
    managed_slskd_settings::{self, ManagedDownloadSettings},
    slskd, soulseek_share,
};
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &[
    "get_soulseek_share",
    "set_soulseek_share",
    "get_slskd_shares",
    "rescan_slskd_shares",
    "add_managed_slskd_share",
    "remove_managed_slskd_share",
    "get_managed_slskd_download_settings",
    "save_managed_slskd_download_settings",
];

fn connection(
    ctx: &ServiceCtx,
) -> Result<burrata_providers::connections::SlskdConnection, CommandError> {
    ctx.connections
        .slskd()
        .map_err(CommandError::failed)?
        .ok_or_else(|| CommandError::failed("Enable and configure Soulseek in Settings first"))
}

fn require_managed(
    config: &burrata_providers::connections::SlskdConnection,
) -> Result<(), CommandError> {
    if slskd::is_managed_slskd_connection(&config.base_url, &config.downloads_path) {
        Ok(())
    } else {
        Err(CommandError::failed(
            "Folder controls are available only for Burrata's managed local Soulseek service",
        ))
    }
}

/// Shares as a tool returns them: the share's alias, counts and id, not the
/// host paths behind it.
async fn shares(ctx: &ServiceCtx) -> Result<Value, CommandError> {
    let config = connection(ctx)?;
    let managed = slskd::is_managed_slskd_connection(&config.base_url, &config.downloads_path);
    let client =
        slskd::SlskdClient::new(&config.base_url, &config.api_key).map_err(CommandError::failed)?;
    let remote = client.shared_folders().await;
    let mut shares = remote.as_ref().cloned().unwrap_or_default();
    if managed {
        let folders = slskd::list_managed_share_folders().map_err(CommandError::failed)?;
        slskd::associate_managed_share_ids(&mut shares, &folders);
        for item in folders {
            let remote_path = format!("/burrata-shares/{}", item.id);
            if let Some(share) = shares.iter_mut().find(|share| {
                share.id == item.id
                    || share.local_path == remote_path
                    || share.remote_path == remote_path
            }) {
                share.id = item.id;
            } else {
                shares.push(slskd::SharedFolder {
                    id: item.id,
                    alias: item.alias,
                    local_path: String::new(),
                    remote_path,
                    files: 0,
                    directories: 0,
                    excluded: false,
                });
            }
        }
    }
    let guidance = if managed {
        "Folder changes restart the local Soulseek service and may interrupt transfers. Folders are mounted read-only."
    } else {
        "This service is managed outside Burrata. Add or remove shared folders in its slskd configuration, then restart it and rescan."
    };
    Ok(json!({
        "managed": managed,
        "canEdit": managed && slskd::managed_share_controls_available(),
        "shares": shares.iter().map(|share| json!({
            "id": share.id, "alias": share.alias, "files": share.files,
            "directories": share.directories, "excluded": share.excluded,
        })).collect::<Vec<_>>(),
        "guidance": guidance,
        "warning": remote.err(),
    }))
}

fn share_config(ctx: &ServiceCtx) -> Result<(String, Vec<String>), CommandError> {
    crate::share_sync::config(&ctx.store).map_err(CommandError::failed)
}

fn music_directory(ctx: &ServiceCtx) -> Result<std::path::PathBuf, CommandError> {
    crate::share_sync::music_directory(&ctx.store).map_err(CommandError::failed)
}

fn wanted_links(
    ctx: &ServiceCtx,
    music: &std::path::Path,
    mode: &str,
    ids: &[String],
) -> Result<Vec<(std::path::PathBuf, std::path::PathBuf)>, CommandError> {
    crate::share_sync::wanted_links(&ctx.store, music, mode, ids).map_err(CommandError::failed)
}

fn managed_farm_share(farm: &std::path::Path) -> Option<slskd::ManagedShareFolder> {
    let farm = std::fs::canonicalize(farm).ok()?;
    slskd::list_managed_share_folders()
        .ok()?
        .into_iter()
        .find(|share| std::path::Path::new(&share.directory_path) == farm)
}

/// A share recorded for the farm path even after the folder itself is gone.
fn managed_share_by_path(farm: &std::path::Path) -> Option<String> {
    slskd::list_managed_share_folders()
        .ok()?
        .into_iter()
        .find(|share| {
            let recorded = std::path::Path::new(&share.directory_path);
            recorded == farm
                || recorded.ends_with(soulseek_share::SHARE_FOLDER)
                    && recorded.parent() == farm.parent()
        })
        .map(|share| share.id)
}

async fn share_status(ctx: &ServiceCtx) -> Result<Value, CommandError> {
    let (mode, ids) = share_config(ctx)?;
    let farm = soulseek_share::farm_path(&music_directory(ctx)?);
    let managed = ctx
        .connections
        .slskd()
        .ok()
        .flatten()
        .is_some_and(|c| slskd::is_managed_slskd_connection(&c.base_url, &c.downloads_path));
    let (linked, registered) = tokio::task::spawn_blocking(move || {
        let mut files = std::collections::BTreeSet::new();
        fn walk(dir: &std::path::Path, out: &mut std::collections::BTreeSet<std::path::PathBuf>) {
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    match entry.file_type() {
                        Ok(kind) if kind.is_dir() => walk(&entry.path(), out),
                        Ok(kind) if kind.is_file() => {
                            out.insert(entry.path());
                        }
                        _ => {}
                    }
                }
            }
        }
        walk(&farm, &mut files);
        (files.len(), managed_farm_share(&farm).is_some())
    })
    .await
    .map_err(|e| CommandError::failed(e.to_string()))?;
    Ok(json!({
        "mode": mode,
        "chosenTracks": ids.len(),
        "chosen": ids,
        "linkedFiles": linked,
        "managed": managed,
        "enabled": ctx.connections.slskd().ok().flatten().is_some(),
        "sharedWithSoulseek": registered,
        "guidance": if managed {
            "Only the files you chose are shared, as hard links to your library (no extra disk space). Turning sharing on the first time restarts the local Soulseek service."
        } else {
            "This Soulseek service is managed outside Burrata. Add the .burrata-share folder inside your music folder to its slskd shares, then rescan."
        },
    }))
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        match name {
            "get_soulseek_share" => {
                require_no_arguments(&a, name)?;
                share_status(ctx).await
            }
            "set_soulseek_share" => {
                let (current_mode, current_ids) = share_config(ctx)?;
                let adding = if a.get("addTrackIds").is_some() {
                    crate::args::string_array(&a, "addTrackIds", 5000)?
                } else {
                    vec![]
                };
                let removing = if a.get("removeTrackIds").is_some() {
                    crate::args::string_array(&a, "removeTrackIds", 5000)?
                } else {
                    vec![]
                };
                let editing = !adding.is_empty() || !removing.is_empty();
                let mode = match optional_str_arg(&a, "mode", 16)? {
                    Some(mode) => mode,
                    None if editing => current_mode.clone(),
                    None => {
                        return Err(CommandError::invalid_argument(
                            "Give a mode, or addTrackIds/removeTrackIds",
                        ))
                    }
                };
                if !matches!(mode.as_str(), "off" | "library" | "chosen") {
                    return Err(CommandError::invalid_argument(
                        "mode must be off, library or chosen",
                    ));
                }
                if editing && mode != "chosen" {
                    return Err(CommandError::invalid_argument(
                        "Adding or removing single tracks needs mode chosen; pass mode chosen to switch",
                    ));
                }
                let mut ids = if a.get("trackIds").is_some() {
                    crate::args::string_array(&a, "trackIds", 5000)?
                } else {
                    current_ids
                };
                ids.retain(|id| !removing.contains(id));
                for id in adding {
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                }
                let music = music_directory(ctx)?;
                let farm = soulseek_share::farm_path(&music);
                let wanted = wanted_links(ctx, &music, &mode, &ids)?;
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        name,
                        json!({"mode": mode, "files": wanted.len(), "hardLinks": true,
                               "restartsSlskd": mode != "off"}),
                    ));
                }
                let managed =
                    ctx.connections.slskd().ok().flatten().filter(|c| {
                        slskd::is_managed_slskd_connection(&c.base_url, &c.downloads_path)
                    });
                let work_farm = farm.clone();
                let work_mode = mode.clone();
                let report = tokio::task::spawn_blocking(move || -> Result<Value, String> {
                    if work_mode == "off" {
                        let removed = soulseek_share::remove_share_farm(&work_farm)?;
                        // Unregister while the folder still resolves, or by its recorded path.
                        return Ok(json!({"removed": removed}));
                    }
                    let sync = soulseek_share::sync_share_farm(&work_farm, &wanted)?;
                    Ok(json!({"linked": sync.linked, "relinked": sync.relinked,
                              "unchanged": sync.unchanged, "removed": sync.removed,
                              "skipped": sync.skipped.len()}))
                })
                .await
                .map_err(|e| CommandError::failed(e.to_string()))?
                .map_err(CommandError::failed)?;
                crate::share_sync::save(&ctx.store, &mode, &ids).map_err(CommandError::failed)?;
                if managed.is_some() {
                    let register = mode != "off";
                    let register_farm = farm.clone();
                    tokio::task::spawn_blocking(move || -> Result<(), String> {
                        if register {
                            slskd::add_managed_share_folder(&register_farm.to_string_lossy())
                                .map(|_| ())
                        } else if let Some(share) = managed_share_by_path(&register_farm) {
                            slskd::remove_managed_share_folder(&share).map(|_| ())
                        } else {
                            Ok(())
                        }
                    })
                    .await
                    .map_err(|e| CommandError::failed(e.to_string()))?
                    .map_err(CommandError::failed)?;
                }
                let mut status = share_status(ctx).await?;
                status["result"] = report;
                Ok(status)
            }
            "get_slskd_shares" => {
                require_no_arguments(&a, name)?;
                shares(ctx).await
            }
            "rescan_slskd_shares" => {
                require_no_arguments(&a, name)?;
                let config = connection(ctx)?;
                slskd::SlskdClient::new(&config.base_url, &config.api_key)
                    .map_err(CommandError::failed)?
                    .rescan_shared_folders()
                    .await
                    .map_err(CommandError::failed)?;
                shares(ctx).await
            }
            "add_managed_slskd_share" | "remove_managed_slskd_share" => {
                let adding = name == "add_managed_slskd_share";
                let config = connection(ctx)?;
                require_managed(&config)?;
                let argument = str_arg(&a, if adding { "directoryPath" } else { "shareId" }, 4096)?;
                if dry_run_requested(&a)? {
                    if adding && !std::path::Path::new(&argument).is_dir() {
                        return Err(CommandError::invalid_argument(
                            "directoryPath must be an existing folder on the server",
                        ));
                    }
                    return Ok(planned_change(
                        name,
                        json!({"managed": true, "restartsSlskd": true, "mountedReadOnly": adding}),
                    ));
                }
                tokio::task::spawn_blocking(move || {
                    if adding {
                        slskd::add_managed_share_folder(&argument).map(|_| ())
                    } else {
                        slskd::remove_managed_share_folder(&argument).map(|_| ())
                    }
                })
                .await
                .map_err(|e| CommandError::failed(e.to_string()))?
                .map_err(CommandError::failed)?;
                shares(ctx).await
            }
            "get_managed_slskd_download_settings" => {
                require_no_arguments(&a, name)?;
                let settings = ctx
                    .connections
                    .settings()
                    .map_err(CommandError::failed)?
                    .slskd;
                let state = tokio::task::spawn_blocking(move || {
                    managed_slskd_settings::state(&settings.base_url, &settings.downloads_path)
                })
                .await
                .map_err(|e| CommandError::failed(e.to_string()))?;
                serde_json::to_value(state).map_err(|e| CommandError::failed(e.to_string()))
            }
            "save_managed_slskd_download_settings" => {
                let requested: ManagedDownloadSettings = serde_json::from_value(
                    a.get("settings")
                        .cloned()
                        .ok_or_else(|| CommandError::invalid_argument("settings is required"))?,
                )
                .map_err(|e| CommandError::invalid_argument(format!("Invalid settings: {e}")))?;
                let connection = ctx
                    .connections
                    .settings()
                    .map_err(CommandError::failed)?
                    .slskd;
                if dry_run_requested(&a)? {
                    managed_slskd_settings::validate(&requested)
                        .map_err(CommandError::invalid_argument)?;
                    let current = managed_slskd_settings::state(
                        &connection.base_url,
                        &connection.downloads_path,
                    );
                    if !current.can_edit {
                        return Err(CommandError::failed(current.guidance));
                    }
                    return Ok(planned_change(
                        name,
                        json!({"from": current.settings, "to": requested, "restartsSlskd": true}),
                    ));
                }
                let state = tokio::task::spawn_blocking(move || {
                    managed_slskd_settings::update(
                        &connection.base_url,
                        &connection.downloads_path,
                        requested,
                    )
                })
                .await
                .map_err(|e| CommandError::failed(e.to_string()))?
                .map_err(CommandError::failed)?;
                serde_json::to_value(state).map_err(|e| CommandError::failed(e.to_string()))
            }
            _ => Err(CommandError::new(
                ErrorCode::UnknownTool,
                format!("Unknown tool: {name}"),
            )),
        }
    })
}
