//! Lidarr / Jellyfin connector tools: status, album standing and settings.
//! API keys are write-only: results report presence, never the key.
use crate::{
    args::str_arg,
    connectors::{
        credential_summary, load_settings, save_settings, validate_settings, ConnectorSettings,
        LidarrClient, JELLYFIN_CREDENTIAL, LIDARR_CREDENTIAL,
    },
    support::{dry_run_requested, planned_change},
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_providers::connections::ConnectionManager;
use burrata_store::storage::Store;
use serde_json::{json, Value};
use std::sync::Arc;

pub(super) const NAMES: &[&str] = &[
    "get_lidarr_status",
    "lidarr_album_status",
    "save_library_connectors",
];

fn fail(error: impl std::fmt::Display) -> CommandError {
    CommandError::failed(error.to_string())
}

async fn secret(
    connections: &Arc<ConnectionManager>,
    name: &'static str,
) -> Result<Option<String>, CommandError> {
    let connections = connections.clone();
    tokio::task::spawn_blocking(move || connections.credential(name))
        .await
        .map_err(fail)?
        .map_err(fail)
}

async fn lidarr_client(
    store: &Store,
    connections: &Arc<ConnectionManager>,
) -> Result<LidarrClient, CommandError> {
    let settings = load_settings(store).map_err(fail)?;
    if !settings.lidarr.enabled {
        return Err(CommandError::failed("Lidarr is not enabled"));
    }
    let key = secret(connections, LIDARR_CREDENTIAL)
        .await?
        .ok_or_else(|| CommandError::failed("Enter a Lidarr API key first"))?;
    LidarrClient::new(&settings.lidarr.url, &key).map_err(fail)
}

fn credential_arg(a: &Value, key: &str) -> Result<Option<String>, CommandError> {
    match a.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.len() <= 4096 && !text.chars().any(char::is_control) => {
            Ok(Some(text.clone()))
        }
        Some(_) => Err(CommandError::invalid_argument(format!(
            "{key} must be text without control characters"
        ))),
    }
}

pub(crate) async fn save(
    store: &Store,
    connections: &Arc<ConnectionManager>,
    a: &Value,
) -> Result<Value, CommandError> {
    let before = load_settings(store).map_err(fail)?;
    let before_json = serde_json::to_value(&before).map_err(fail)?;
    let mut after_json = before_json.clone();
    if let Some(patch) = a.get("settings") {
        super::connections::merge_settings(&mut after_json, patch, "settings")?;
    }
    let after: ConnectorSettings = serde_json::from_value(after_json.clone())
        .map_err(|e| CommandError::invalid_argument(e.to_string()))?;
    validate_settings(&after).map_err(CommandError::invalid_argument)?;
    let lidarr_key = credential_arg(a, "lidarrApiKey")?;
    let jellyfin_key = credential_arg(a, "jellyfinApiKey")?;
    let session_only = match a.get("sessionOnly") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(v)) => *v,
        Some(_) => {
            return Err(CommandError::invalid_argument(
                "sessionOnly must be a boolean",
            ))
        }
    };
    let credentials: Vec<Value> = [
        (LIDARR_CREDENTIAL, &lidarr_key),
        (JELLYFIN_CREDENTIAL, &jellyfin_key),
    ]
    .iter()
    .filter_map(|(label, value)| {
        value.as_ref().map(|text| {
            json!({"credential": label, "action": if text.is_empty() { "clear" } else { "set" }})
        })
    })
    .collect();
    let warnings = path_warnings(&after, lidarr_key.as_deref(), connections).await;
    if dry_run_requested(a)? {
        let mut changes = Vec::new();
        collect_changes(&before_json, &after_json, "", &mut changes);
        return Ok(planned_change(
            "save_library_connectors",
            json!({
                "changes": changes,
                "credentials": credentials,
                "sessionOnly": session_only,
                "changed": !changes.is_empty() || !credentials.is_empty(),
                "warnings": warnings,
            }),
        ));
    }
    let manager = connections.clone();
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        for (name, value) in [
            (LIDARR_CREDENTIAL, lidarr_key),
            (JELLYFIN_CREDENTIAL, jellyfin_key),
        ] {
            if let Some(value) = value {
                manager.set_credential(name, &value, session_only)?;
            }
        }
        Ok(())
    })
    .await
    .map_err(fail)?
    .map_err(fail)?;
    save_settings(store, &after).map_err(fail)?;
    let mut summary = credential_summary(store, connections).map_err(fail)?;
    summary["warnings"] = json!(warnings);
    Ok(summary)
}

/// Warnings (never errors) about the Lidarr folders: the settings are saved
/// either way, since Lidarr may be down or mounted later.
async fn path_warnings(
    after: &ConnectorSettings,
    new_key: Option<&str>,
    connections: &Arc<ConnectionManager>,
) -> Vec<String> {
    let lidarr = &after.lidarr;
    if !lidarr.enabled || lidarr.url.trim().is_empty() {
        return Vec::new();
    }
    let mut warnings = Vec::new();
    // Folders the daemon must be able to use, and what Lidarr is told.
    let mut remotes: Vec<(String, String)> = Vec::new();
    for mapping in &lidarr.path_map {
        if !std::path::Path::new(&mapping.local).is_dir() {
            warnings.push(format!(
                "Mapped server folder {} does not exist on this host",
                mapping.local
            ));
        }
        remotes.push((
            format!("Mapped Lidarr folder {}", mapping.remote),
            mapping.remote.clone(),
        ));
    }
    if !lidarr.staging_folder.is_empty() {
        let staging = std::path::Path::new(&lidarr.staging_folder);
        if !staging.is_dir() {
            warnings.push(format!(
                "Staging folder {} does not exist on this host",
                lidarr.staging_folder
            ));
        }
        let seen_by_lidarr = lidarr.to_lidarr_path(staging);
        remotes.push((
            format!("Staging folder as Lidarr sees it ({seen_by_lidarr})"),
            seen_by_lidarr,
        ));
    }
    if remotes.is_empty() {
        return warnings;
    }
    let key = match new_key {
        Some(key) if !key.is_empty() => Some(key.to_owned()),
        Some(_) => None,
        None => secret(connections, LIDARR_CREDENTIAL).await.ok().flatten(),
    };
    let Some(key) = key else {
        warnings.push("Could not check what Lidarr can see: no Lidarr API key is saved".into());
        return warnings;
    };
    let client = match LidarrClient::new(&lidarr.url, &key) {
        Ok(client) => client,
        Err(error) => {
            warnings.push(format!("Could not check what Lidarr can see: {error}"));
            return warnings;
        }
    };
    for (label, remote) in remotes {
        match client.can_see_folder(&remote).await {
            Ok(true) => {}
            Ok(false) => warnings.push(format!(
                "{label} was not found by Lidarr: it cannot read files there (check the container mount or the path mapping)"
            )),
            Err(error) => {
                warnings.push(format!("Could not check what Lidarr can see: {error}"));
                break;
            }
        }
    }
    warnings
}

fn collect_changes(before: &Value, after: &Value, prefix: &str, out: &mut Vec<Value>) {
    match (before, after) {
        (Value::Object(b), Value::Object(a)) => {
            for (key, value) in a {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                collect_changes(b.get(key).unwrap_or(&Value::Null), value, &path, out);
            }
        }
        (b, a) if b != a => out.push(json!({"key": prefix, "from": b, "to": a})),
        _ => {}
    }
}

pub(crate) async fn status_value(
    store: &Store,
    connections: &Arc<ConnectionManager>,
) -> Result<Value, CommandError> {
    let mut result = credential_summary(store, connections).map_err(fail)?;
    let settings = load_settings(store).map_err(fail)?;
    result["lidarr"] = json!({"configured": false});
    result["jellyfin"] = json!({"configured": false});
    if settings.lidarr.enabled {
        result["lidarr"] = match lidarr_client(store, connections).await {
            Ok(client) => match (client.system_status().await, client.root_folders().await) {
                (Ok(status), Ok(folders)) => json!({
                    "configured": true,
                    "reachable": true,
                    "version": status.get("version"),
                    "rootFolders": folders.as_array().map(|items| items.iter().map(|f| json!({
                        "path": f.get("path"),
                        "freeSpace": f.get("freeSpace"),
                        "accessible": f.get("accessible"),
                    })).collect::<Vec<_>>()).unwrap_or_default(),
                }),
                (Err(error), _) | (_, Err(error)) => {
                    json!({"configured": true, "reachable": false, "error": error})
                }
            },
            Err(error) => json!({"configured": true, "reachable": false, "error": error.message}),
        };
    }
    if settings.jellyfin.enabled {
        let present = secret(connections, JELLYFIN_CREDENTIAL).await?.is_some();
        result["jellyfin"] = json!({
            "configured": present && !settings.jellyfin.url.is_empty(),
        });
    }
    Ok(result)
}

pub(crate) async fn album_status_value(
    store: &Store,
    connections: &Arc<ConnectionManager>,
    a: &Value,
) -> Result<Value, CommandError> {
    let client = lidarr_client(store, connections).await?;
    if a.get("releaseGroupId").is_some() {
        let group = str_arg(a, "releaseGroupId", 64)?;
        let standing = client.album_by_release_group(&group).await.map_err(fail)?;
        return Ok(json!({"releaseGroupId": group, "album": standing}));
    }
    let term = str_arg(a, "term", 300)?;
    let items = client.album_lookup(&term).await.map_err(fail)?;
    Ok(json!({"items": items}))
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        match name {
            "get_lidarr_status" => status_value(&ctx.store, &ctx.connections).await,
            "lidarr_album_status" => album_status_value(&ctx.store, &ctx.connections, &a).await,
            "save_library_connectors" => {
                let _guard = ctx.mutations.lock().await;
                let result = save(&ctx.store, &ctx.connections, &a).await?;
                if !dry_run_requested(&a)? {
                    let _ =
                        ctx.emit_event("settings-changed", json!({"keys": ["libraryConnectors"]}));
                }
                Ok(result)
            }
            other => Err(CommandError::new(
                ErrorCode::UnknownTool,
                format!("Unknown tool: {other}"),
            )),
        }
    })
}
