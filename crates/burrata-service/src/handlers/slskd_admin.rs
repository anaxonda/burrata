//! The local Soulseek (slskd) service: shared folders and the managed
//! download policy. Folder and policy changes edit the managed deployment and
//! restart it, so they are manage-scoped and previewable.
use crate::{
    args::{require_no_arguments, str_arg},
    support::{dry_run_requested, planned_change},
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_providers::{
    managed_slskd_settings::{self, ManagedDownloadSettings},
    slskd,
};
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &[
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

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        match name {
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
