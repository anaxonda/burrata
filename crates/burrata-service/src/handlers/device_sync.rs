//! `start_device_sync`, `get_device_sync_status`, `stop_device_sync` and the
//! internal `device_sync_peer` channel between linked devices.
use crate::{
    args::{optional_str_arg, str_arg, string_array},
    support::{dry_run_requested, planned_change},
    BoxFuture, CommandError, ServiceCtx,
};
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &[
    "start_device_sync",
    "get_device_sync_status",
    "stop_device_sync",
    "device_sync_peer",
    "get_device_name",
    "set_device_name",
    "list_tailnet_servers",
];

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        if name == "list_tailnet_servers" {
            return Ok(json!({"servers": crate::device_sync::tailnet_servers().await}));
        }
        let service = ctx.device_sync.clone().ok_or_else(|| {
            CommandError::new(
                crate::ErrorCode::Unsupported,
                "Device sync is not available on this host",
            )
        })?;
        match name {
            "device_sync_peer" => service.handle_peer(a).await,
            "get_device_name" => Ok(service.device_name_view()),
            "set_device_name" => {
                service.set_device_name(&str_arg(&a, "name", 64).or_else(|_| {
                    // An empty name is allowed: it restores the default.
                    match a.get("name").and_then(Value::as_str) {
                        Some("") => Ok(String::new()),
                        _ => Err(CommandError::invalid_argument("name must be text")),
                    }
                })?)
            }
            "get_device_sync_status" => {
                let show_codes = service.caller_is_local();
                let status_service = service.clone();
                let mut status =
                    tokio::task::spawn_blocking(move || status_service.status_for(show_codes))
                        .await
                        .map_err(|_| CommandError::failed("Could not read device sync status"))??;
                status["candidates"] = json!(service.candidates().await);
                Ok(status)
            }
            "stop_device_sync" => service.stop(&str_arg(&a, "peer", 128)?).await,
            _ => {
                let action =
                    optional_str_arg(&a, "action", 32)?.unwrap_or_else(|| "request".into());
                // Joining, removing and handing out connections need a person at
                // this device, not a remote manage token.
                if matches!(
                    action.as_str(),
                    "accept"
                        | "confirm"
                        | "pairPeer"
                        | "removeDevice"
                        | "useConnections"
                        | "setConnections"
                        | "setAiKey"
                        | "setNetwork"
                        | "sendConnections"
                        | "restore"
                        | "approveDevice"
                        | "allowHub"
                        | "forgetRemoval"
                ) {
                    service.require_local()?;
                }
                match action.as_str() {
                    "request" => {
                        let peer = str_arg(&a, "peer", 128)?;
                        let categories = match a.get("categories") {
                            Some(v) => super::device_sync_categories(v)?,
                            None => burrata_store::storage::device_sync::ALL_CATEGORIES
                                .iter()
                                .map(|c| (*c).to_owned())
                                .collect(),
                        };
                        service
                            .start(&peer, categories, dry_run_requested(&a)?)
                            .await
                    }
                    "confirm" => {
                        service
                            .confirm_with(
                                &str_arg(&a, "peer", 128)?,
                                &str_arg(&a, "code", 16)?,
                                a["replaceIdentity"].as_bool() == Some(true),
                            )
                            .await
                    }
                    "accept" | "decline" => service.accept_with(
                        optional_str_arg(&a, "peer", 128)?.as_deref(),
                        action == "accept",
                        match a.get("categories") {
                            Some(v) => Some(super::device_sync_categories(v)?),
                            None => None,
                        },
                        a["replaceIdentity"].as_bool() == Some(true),
                    ),
                    "setNetwork" => service.set_sync_network(
                        &str_arg(&a, "peer", 128)?,
                        &str_arg(&a, "network", 32)?,
                        dry_run_requested(&a)?,
                    ),
                    "useConnections" => service.use_connections(string_array(&a, "providers", 16)?),
                    "removeDevice" => service.remove_device(&str_arg(&a, "peer", 128)?).await,
                    "restore" => {
                        service.restore(&str_arg(&a, "kind", 32)?, &str_arg(&a, "key", 512)?)
                    }
                    "pairPeer" => {
                        let mut addresses = Vec::new();
                        if let Some(list) = a.get("addresses").and_then(Value::as_array) {
                            addresses
                                .extend(list.iter().filter_map(Value::as_str).map(str::to_owned));
                        }
                        if let Some(one) = optional_str_arg(&a, "address", 256)? {
                            addresses.push(one);
                        }
                        addresses.truncate(8);
                        service
                            .pair_peer(
                                &addresses,
                                &str_arg(&a, "code", 64)?,
                                optional_str_arg(&a, "fingerprint", 128)?.as_deref(),
                            )
                            .await
                            .map_err(CommandError::failed)
                    }
                    "approveDevice" => service.approve_device(&str_arg(&a, "peer", 128)?).await,
                    "allowHub" => service.allow_hub(
                        &str_arg(&a, "peer", 128)?,
                        string_array(&a, "providers", 16)?,
                    ),
                    "forgetRemoval" => service.forget_removal(&str_arg(&a, "peer", 128)?),
                    "syncNow" => {
                        let peer = optional_str_arg(&a, "peer", 128)?;
                        // A sync is already running: say so at once instead of queueing behind it.
                        let running = service.already_syncing(peer.as_deref());
                        if !running.is_empty() {
                            return Ok(json!({"peers": running}));
                        }
                        service.sync_now(peer.as_deref()).await
                    }
                    "setConnections" | "setAiKey" => {
                        let enabled =
                            a.get("enabled").and_then(Value::as_bool).ok_or_else(|| {
                                CommandError::invalid_argument("enabled must be true or false")
                            })?;
                        if action == "setAiKey" {
                            service.set_ai_key_enabled(enabled)
                        } else {
                            service.set_connections_enabled(enabled)
                        }
                    }
                    "sendConnections" => {
                        let peer = optional_str_arg(&a, "peer", 128)?;
                        let providers = a
                            .get("providers")
                            .map(|_| string_array(&a, "providers", 16))
                            .transpose()?;
                        match (&peer, &providers) {
                            (None, None) => {}
                            (Some(id), Some(providers))
                                if !id.is_empty() && !providers.is_empty() => {}
                            _ => return Err(CommandError::invalid_argument(
                                "Use both a recipient device ID and a nonempty list of providers to resend selected sign-ins",
                            )),
                        }
                        if dry_run_requested(&a)? {
                            return Ok(planned_change(
                                "sendConnections",
                                json!({"peer": peer, "providers": providers}),
                            ));
                        }
                        let sealed = match (peer.as_deref(), providers.as_deref()) {
                            (Some(id), Some(providers)) => {
                                service.resend_connections(id, providers).await?
                            }
                            _ => service.reseal(true).await?,
                        };
                        Ok(json!({"sealedFor": sealed}))
                    }
                    other => Err(CommandError::invalid_argument(format!(
                        "unknown action {other}"
                    ))),
                }
            }
        }
    })
}
