//! The daemon's server, embedded in another host (the desktop app's "Share on
//! network"): the same routers, device-token auth, pairing, guest model, TLS
//! chain and web UI serving as [`crate::start`], but driven by an existing
//! [`ServiceCtx`] (the host's own store, playback engine and event bus), so
//! web clients control the host's own state and there is no second store.
//!
//! Differences from the standalone daemon: no loopback listener or discovery
//! files (the host has its own), the network listener only accepts peers on
//! the LAN or tailnet (private, link-local, unique-local, Tailscale CGNAT),
//! and the daemon data-dir lock is held while sharing, so a `burrata-daemon`
//! can never serve the same directory at the same time.
use crate::guest_access::GuestPermissions;
use crate::visibility::{self, VisibleOn};
use crate::{
    chain, dns, plain_http, remote,
    remote_http::{self, RemoteState},
    secrets,
    service::DaemonService,
    tailscale, tls, tokens,
    web::{self, Role, UiAssets, Web},
    SHUTDOWN_GRACE,
};
use burrata_service::{events::EventBus, CommandError, ErrorCode, ServiceCtx};
use serde_json::{json, Value};
use std::{
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{net::TcpListener, sync::watch, task::JoinHandle};

/// Default port for "Share on network".
pub const DEFAULT_SHARE_PORT: u16 = 8787;

/// The addresses an embedded server listens on for a "Visible on" choice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listening {
    /// The first HTTPS address (the primary listener).
    pub primary: IpAddr,
    /// The other chosen addresses, each with its own HTTPS listener on the same port.
    pub extra: Vec<IpAddr>,
    /// The local network address available for the Party-only listener.
    /// `None` with `plain_scoped` false: nothing is known, the old any-address behaviour.
    pub lan: Option<IpAddr>,
    /// `lan` is authoritative (guest HTTP on `lan` or nowhere).
    pub plain_scoped: bool,
}

/// Resolve a "Visible on" choice against this machine's addresses. Pure.
pub fn listening(
    visible: VisibleOn,
    tailscale_ip: Option<IpAddr>,
    lan_ip: Option<IpAddr>,
) -> Result<Listening, String> {
    let binds = visibility::resolve(visible, None, 0, tailscale_ip, lan_ip);
    let mut ips = binds.https.iter().map(|a| a.ip());
    let Some(primary) = ips.next() else {
        return if visible.local_network && !visible.tailscale {
            Err("No local network address is available".into())
        } else if visible.tailscale {
            Err("Tailscale has no address on this machine (is it running?)".into())
        } else {
            Err("turn on Tailscale or Local network".into())
        };
    };
    Ok(Listening {
        primary,
        extra: ips.collect(),
        lan: visibility::party_lan_ip(lan_ip),
        plain_scoped: true,
    })
}

pub struct EmbeddedConfig {
    /// The host's data directory (the daemon would use it as its own).
    pub data_dir: PathBuf,
    pub port: u16,
    /// Interface to bind; `0.0.0.0` by default (peers are still LAN-filtered).
    pub bind_ip: IpAddr,
    pub tls_sans: Vec<String>,
    /// Config `remoteManage` (daemon.json), the existing opt-in.
    pub remote_manage: bool,
    pub chain: chain::ChainConfig,
    pub ui_assets: Option<Arc<dyn UiAssets>>,
    pub ui_dir: Option<PathBuf>,
    /// Accept only LAN/tailnet peers (default true; tests turn it off). The
    /// plain-HTTP listener is stricter and never takes loopback peers unless
    /// this is off (a local proxy or tunnel would arrive from loopback).
    pub lan_only: bool,
    /// When `port` is busy, try up to this many following ports (0: only
    /// `port`, and a conflict is an error). The bound port is reported by
    /// [`EmbeddedHost::addr`].
    pub port_search: u16,
    /// Where to listen, as "Visible on" (see [`crate::visibility`]): one HTTPS listener per chosen
    /// address (the Tailscale one, the local network one). `None` keeps `bind_ip`.
    pub visible: Option<VisibleOn>,
    /// Desktop sharing waits for a LAN instead of using the headless route fallback.
    pub physical_lan_only: bool,
    /// Run the plain-HTTP party guest listener (see [`crate::plain_http`]).
    pub plain_http: bool,
    /// Port tried first for it (then the following ones; 0: any free port).
    pub plain_port: u16,
}

impl EmbeddedConfig {
    pub fn new(data_dir: PathBuf, port: u16) -> Self {
        Self {
            data_dir,
            port,
            bind_ip: IpAddr::from([0, 0, 0, 0]),
            tls_sans: Vec::new(),
            remote_manage: false,
            chain: chain::ChainConfig::default(),
            ui_assets: None,
            ui_dir: None,
            lan_only: true,
            port_search: 0,
            visible: None,
            physical_lan_only: false,
            plain_http: false,
            plain_port: plain_http::DEFAULT_PLAIN_PORT,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct InviteRequest {
    pub role: Role,
    pub ttl: Option<Duration>,
    pub network_wide: Option<bool>,
}

/// What the host exposes to the registry tools (`get_network_share`,
/// `create_share_invite`).
pub trait ShareControl: Send + Sync {
    fn status(&self) -> Value;
    fn invite(&self, request: InviteRequest) -> Result<Value, String>;
    /// Remove a paired device by id; its streams end at once.
    fn revoke_device(&self, id: &str, dry_run: bool) -> Result<Value, String>;
    /// Allow (or stop allowing) one paired device to sync the library and
    /// connections; also answers a pending request.
    fn set_device_sync(&self, id: &str, allowed: bool, dry_run: bool) -> Result<Value, String>;
    /// The calling paired device asks the owner for sync access.
    fn request_device_sync(&self) -> Result<Value, String>;
    /// The calling paired device renames itself (its own token only).
    fn rename_self(&self, name: &str) -> Result<Value, String>;
    /// Rename one paired device and/or switch whether it may control playback.
    fn update_device(
        &self,
        id: &str,
        name: Option<&str>,
        control: Option<bool>,
        access: Option<&Value>,
        dry_run: bool,
    ) -> Result<Value, String>;
    /// `get_guest_access`, `set_guest_access` and `give_guest_lasting_access`.
    fn guest_access(&self, tool: &str, arguments: &Value) -> Result<Value, String>;
    /// `list_paired_devices`: every device and guest paired with this host.
    fn paired_devices(&self) -> Result<Value, String>;
}

// Advertise scoped guest permissions to the sharing editor on this host.
const GUEST_LIBRARY_ACCESS_VERSION: u8 = 1;

fn guest_resume_preference(arguments: &Value) -> Result<Option<bool>, String> {
    arguments
        .get("resumeAfterRestart")
        .map(|value| {
            value
                .as_bool()
                .ok_or_else(|| "resumeAfterRestart must be true or false".to_owned())
        })
        .transpose()
}

fn parse_guest_permissions(arguments: &Value) -> Result<Option<GuestPermissions>, String> {
    match arguments.get("permissions") {
        Some(Value::Null) => Ok(None),
        Some(value) => {
            let p: GuestPermissions = serde_json::from_value(value.clone())
                .map_err(|error| format!("invalid permissions: {error}"))?;
            if let Some(n) = p.guest_conversions {
                if arguments.get("guestId").is_some()
                    || !(1..=crate::stream::conversion_max()).contains(&n)
                {
                    return Err("Choose a guest conversion limit within the server’s range in guest defaults.".into());
                }
            }
            Ok(Some(p))
        }
        None => Err("permissions is required (null clears the policy)".into()),
    }
}

/// Read or edit future guest defaults for the local owner while sharing is off.
/// Use the same exclusive data-directory lock as the listener before opening
/// its token store, whose writes atomically replace the persisted snapshot.
pub fn offline_guest_defaults(
    data_dir: &std::path::Path,
    tool: &str,
    arguments: &Value,
) -> Result<Value, String> {
    if !matches!(tool, "get_guest_access" | "set_guest_access")
        || ["guestId", "admission"]
            .iter()
            .any(|key| arguments.get(*key).is_some_and(|value| !value.is_null()))
    {
        return Err("Share on network must be on to manage guest sessions or admission".into());
    }
    let _lock = crate::lock_for_host(data_dir)?;
    let devices = tokens::TokenStore::open(data_dir)?;
    if tool == "get_guest_access" {
        return Ok(json!({
            "policy": devices.guest_policy(), "guests": [],
            "link": null, "qrSvg": null, "admission": null,
            "resumeAfterRestart": devices.guest_resume_enabled(),
            "conversionMax":crate::stream::conversion_max(),
            "libraryAccessVersion": GUEST_LIBRARY_ACCESS_VERSION,
        }));
    }
    let permissions = parse_guest_permissions(arguments)?;
    let resume = guest_resume_preference(arguments)?;
    if arguments.get("dryRun").and_then(Value::as_bool) == Some(true) {
        return Ok(json!({
            "dryRun": true,
            "wouldSet": {"guestId": null, "permissions": permissions, "admission": null, "resumeAfterRestart": resume},
        }));
    }
    let entry = devices
        .saved_guest_entry()
        .zip(permissions.as_ref())
        .map(|(mut entry, policy)| {
            entry.set_require_code(policy.require_code);
            entry
        });
    devices.set_guest_sharing(permissions.clone(), resume, entry, false)?;
    Ok(json!({"policy": permissions}))
}

/// The guest-listening tools: the policy new guests start with, one guest's switches, and
/// promoting a guest to a lasting device. Guests never carry delete, settings, sign-ins,
/// history or other guests (see `guest_access`).
fn guest_access_tool(
    devices: &tokens::TokenStore,
    web: &web::Web,
    tool: &str,
    arguments: &Value,
) -> Result<Value, String> {
    let own = |id: &str| {
        crate::party::CALLER
            .try_with(|device| device.id == id)
            .unwrap_or(false)
    };
    let guest_id = arguments.get("guestId").and_then(Value::as_str);
    match tool {
        "get_my_permissions" => {
            let device = crate::party::CALLER.try_with(|d| d.clone()).ok();
            Ok(match device {
                None => json!({"kind": "owner", "permissions": null}),
                Some(d) if d.is_party_guest() => json!({"kind": "party", "permissions": null}),
                Some(d) if d.is_guest() => {
                    let info = devices.list()?.into_iter().find(|i| i.id == d.id);
                    let permissions = devices.guest_permissions(&d.id).map(|mut p| {
                        if p.radio_stations.mode != crate::guest_access::Reach::Selected {
                            p.radio_stations.stations.clear();
                        }
                        p
                    });
                    json!({"kind": "guest", "name": d.name,
                           "expiresAt": info.as_ref().and_then(|i| i.expires_at.map(|expires| expires.timestamp())),
                           "permissions": permissions})
                }
                Some(d) => {
                    let info = devices.list()?.into_iter().find(|i| i.id == d.id);
                    json!({"kind": "device", "name": d.name,
                           "permissions": info.as_ref().map(|i| device_access_json(i))})
                }
            })
        }
        "get_guest_access" => {
            let guests: Vec<Value> = devices
                .list()?
                .into_iter()
                .filter(|info| {
                    tokens::guest_name(&info.name)
                        && !info.name.starts_with(tokens::PARTY_GUEST_PREFIX)
                        && info
                            .expires_at
                            .is_none_or(|expires| expires > chrono::Utc::now())
                })
                .map(|info| {
                    json!({"id": info.id, "name": info.name, "expiresAt": info.expires_at.map(|expires| expires.timestamp()),
                           "lastUsedAt": info.last_used_at.map(|used| used.timestamp()),
                           "localOnly": info.name.starts_with(tokens::LAN_GUEST_PREFIX), "permissions": info.guest_permissions})
                })
                .collect();
            let entry = web.invites.guest_entry(std::time::Instant::now());
            let link = web.primary_url().map(|url| format!("{url}/#guest"));
            let qr = link.as_deref().and_then(|link| qr_svg(link).ok());
            let lan_link = web.ordinary_lan_url().map(|url| format!("{url}/#guest"));
            let lan_qr = lan_link.as_deref().and_then(|link| qr_svg(link).ok());
            Ok(json!({
                "policy": devices.guest_policy(),
                "conversionMax":crate::stream::conversion_max(),
            "libraryAccessVersion": GUEST_LIBRARY_ACCESS_VERSION,
                "guests": guests,
                "link": link,
                "qrSvg": qr,
                "lanGuestLink": lan_link,
                "lanGuestQrSvg": lan_qr,
                "resumeAfterRestart": devices.guest_resume_enabled(),
                "admission": entry.map(|(expires, code)| json!({
                    "expiresAt": expires,
                    "code": code.as_deref().map(web::display_code),
                })),
            }))
        }
        "set_guest_access" => {
            let dry_run = arguments
                .get("dryRun")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let permissions = parse_guest_permissions(arguments)?;
            let admission = arguments.get("admission").and_then(Value::as_str);
            let resume = guest_resume_preference(arguments)?;
            if (admission.is_some() || resume.is_some()) && guest_id.is_some() {
                return Err("Guest admission applies to the host".into());
            }
            if admission == Some("start") && permissions.is_none() {
                return Err("Guest admission needs a policy".into());
            }
            if dry_run {
                return Ok(
                    json!({"dryRun": true, "wouldSet": {"guestId": guest_id, "permissions": permissions, "admission": admission, "resumeAfterRestart": resume}}),
                );
            }
            match (guest_id, permissions) {
                (Some(id), Some(permissions)) => {
                    if own(id) {
                        return Err("a guest cannot change its own permissions".into());
                    }
                    let info = devices.set_guest_permissions(id, permissions)?;
                    Ok(json!({"set": {"id": info.id, "permissions": info.guest_permissions}}))
                }
                (Some(_), None) => {
                    Err("a guest's permissions cannot be cleared; remove the guest instead".into())
                }
                (None, permissions) => {
                    web.invites.set_guest_sharing(
                        devices,
                        permissions.clone(),
                        admission,
                        resume,
                    )?;
                    if admission == Some("stop") {
                        web.invites.close_guest_access();
                        web.invites.revoke_role(web::Role::Guest);
                    }
                    Ok(json!({"policy": permissions}))
                }
            }
        }
        "give_guest_lasting_access" => {
            let id = guest_id.ok_or("guestId is required")?;
            let name = arguments
                .get("name")
                .and_then(Value::as_str)
                .ok_or("name is required")?;
            let control = arguments
                .get("control")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if own(id) {
                return Err("a guest cannot give itself lasting access".into());
            }
            let info = devices.give_lasting_access(id, name, control)?;
            Ok(json!({"set": {"id": info.id, "name": info.name, "tier": info.tier.as_str()}}))
        }
        _ => Err(format!("unknown guest tool {tool}")),
    }
}

/// `set_device_sync_access`: accept, decline or revoke one device's sync access.
/// A device cannot answer for itself. Guests, downloads-only and read-only
/// devices can never hold it.
fn set_device_sync(
    devices: &tokens::TokenStore,
    id: &str,
    allowed: bool,
    dry_run: bool,
) -> Result<Value, String> {
    let target = devices
        .list()?
        .into_iter()
        .find(|info| info.id == id)
        .ok_or_else(|| "No such paired device".to_string())?;
    let own = crate::party::CALLER
        .try_with(|device| device.id == target.id)
        .unwrap_or(false);
    if own {
        return Err("a device cannot change its own sync access".into());
    }
    if allowed && !tokens::can_hold_sync(target.tier, &target.name) {
        return Err("this device cannot be given sync access".into());
    }
    let summary = json!({"id": target.id, "name": target.name, "syncAllowed": allowed});
    if dry_run {
        return Ok(json!({"dryRun": true, "wouldSet": summary}));
    }
    devices.set_sync(&target.id, allowed)?;
    Ok(json!({"set": summary}))
}

/// `update_paired_device`: rename a device and/or allow or stop it controlling
/// playback. A device cannot change its own access (it may be renamed).
fn update_device(
    devices: &tokens::TokenStore,
    id: &str,
    name: Option<&str>,
    control: Option<bool>,
    access: Option<&Value>,
    dry_run: bool,
) -> Result<Value, String> {
    if name.is_none() && control.is_none() && access.is_none() {
        return Err("Give a name, access, or both".into());
    }
    let target = devices
        .list()?
        .into_iter()
        .find(|info| info.id == id)
        .ok_or_else(|| "No such paired device".to_string())?;
    let own = crate::party::CALLER
        .try_with(|device| device.id == target.id)
        .unwrap_or(false);
    if own && (control.is_some() || access.is_some()) {
        return Err("a device cannot change its own access".into());
    }
    let new_access = match access {
        Some(request) => Some(requested_access(&target, request)?),
        None => None,
    };
    if dry_run {
        return Ok(
            json!({"dryRun": true, "wouldSet": {"id": target.id, "name": name.unwrap_or(&target.name), "control": control, "access": new_access}}),
        );
    }
    let mut info = devices.update(&target.id, name, control)?;
    if let Some(perms) = new_access {
        info = devices.set_permissions(&target.id, perms)?;
    }
    Ok(json!({"set": {"id": info.id, "name": info.name, "access": device_access_json(&info)}}))
}

/// The switches a request asks for: `{"preset": "full"}` (everything this kind of device can hold),
/// `{"preset": "none"}`, and/or `{"permissions": {...}}` merged over the device's current switches.
fn requested_access(
    target: &tokens::TokenInfo,
    request: &Value,
) -> Result<crate::device_access::DevicePermissions, String> {
    use crate::device_access::{normalize, DevicePermissions};
    let object = request
        .as_object()
        .ok_or("access must be an object with preset and/or permissions")?;
    if let Some(key) = object
        .keys()
        .find(|k| !matches!(k.as_str(), "preset" | "permissions"))
    {
        return Err(format!("unknown access field {key:?}"));
    }
    let mut current = match object.get("preset").and_then(Value::as_str) {
        Some("full") => DevicePermissions::full(target.device_type),
        Some("none") => DevicePermissions::default(),
        Some(other) => return Err(format!("unknown preset {other:?}; use full or none")),
        None => target.permissions.clone(),
    };
    if let Some(changes) = object.get("permissions") {
        let mut base = serde_json::to_value(&current).map_err(|e| e.to_string())?;
        let (Some(base_map), Some(change_map)) = (base.as_object_mut(), changes.as_object()) else {
            return Err("permissions must be an object".into());
        };
        for (key, value) in change_map {
            base_map.insert(key.clone(), value.clone());
        }
        current = serde_json::from_value(base).map_err(|e| format!("invalid permissions: {e}"))?;
    }
    Ok(normalize(current, target.device_type))
}

/// What the device list shows for one device's access: its kind, switches, summary and which switches exist.
fn device_access_json(info: &tokens::TokenInfo) -> Value {
    json!({
        "deviceType": info.device_type.as_str(),
        "permissions": info.permissions,
        "summary": crate::device_access::summary(&info.permissions, info.device_type),
        "available": crate::device_access::available(info.device_type),
    })
}

/// `rename_this_device`: a paired device renames itself, never another. Guests cannot (their name
/// is how they are told apart), and the new name must be free.
fn rename_self(devices: &tokens::TokenStore, name: &str) -> Result<Value, String> {
    let me = crate::party::CALLER
        .try_with(|device| device.clone())
        .map_err(|_| {
            "Only a paired device can rename itself; the owner renames devices from the list"
                .to_string()
        })?;
    if me.is_guest() || me.is_party_guest() {
        return Err("A guest session cannot be renamed".into());
    }
    let info = devices.update(&me.id, Some(name), None)?;
    Ok(json!({"renamed": {"id": info.id, "name": info.name}}))
}

/// `request_device_sync_access`: the calling device asks; the owner answers.
fn request_device_sync(devices: &tokens::TokenStore) -> Result<Value, String> {
    let id = crate::party::CALLER
        .try_with(|device| device.id.clone())
        .map_err(|_| "only a paired device can ask for sync access".to_string())?;
    let info = devices.request_sync(&id)?;
    Ok(json!({"requested": !info.sync_allowed, "syncAllowed": info.sync_allowed}))
}

/// Revoke (or, with `dry_run`, plan the revocation of) a paired device. A caller may not remove a
/// device that holds more authority than it does; local callers (the app itself) have no device in scope.
fn revoke_paired_device(
    devices: &tokens::TokenStore,
    id: &str,
    dry_run: bool,
) -> Result<Value, String> {
    let target = devices
        .list()?
        .into_iter()
        .find(|info| info.id == id)
        .ok_or_else(|| "No such paired device".to_string())?;
    let blocked = crate::party::CALLER
        .try_with(|device| device.tier < target.tier)
        .unwrap_or(false);
    if blocked {
        return Err("this device cannot revoke a device with more access than it has".into());
    }
    let summary = json!({"id": target.id, "name": target.name, "tier": target.tier.as_str()});
    if dry_run {
        return Ok(json!({"dryRun": true, "wouldRevoke": summary}));
    }
    devices.revoke(&target.id)?;
    Ok(json!({"revoked": summary}))
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Arguments of `create_share_invite`.
pub fn parse_invite_request(arguments: &Value) -> Result<InviteRequest, CommandError> {
    let object = match arguments {
        Value::Null => None,
        Value::Object(object) => Some(object),
        _ => {
            return Err(CommandError::invalid_argument(
                "arguments must be an object",
            ))
        }
    };
    let get = |key: &str| object.and_then(|o| o.get(key));
    if let Some(object) = object {
        if let Some(key) = object
            .keys()
            .find(|k| !matches!(k.as_str(), "role" | "ttlSeconds" | "networkWide"))
        {
            return Err(CommandError::invalid_argument(format!(
                "unknown argument {key:?}"
            )));
        }
    }
    let role = match get("role").and_then(Value::as_str) {
        Some("owner") => Role::Owner,
        Some("guest") | None => Role::Guest,
        Some(_) => {
            return Err(CommandError::invalid_argument(
                "role must be owner or guest",
            ))
        }
    };
    let ttl = match get("ttlSeconds") {
        None | Some(Value::Null) => None,
        Some(value) => Some(Duration::from_secs(
            value
                .as_u64()
                .filter(|s| *s > 0)
                .ok_or_else(|| CommandError::invalid_argument("ttlSeconds must be positive"))?,
        )),
    };
    let network_wide = match get("networkWide") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_bool()
                .ok_or_else(|| CommandError::invalid_argument("networkWide must be a boolean"))?,
        ),
    };
    if network_wide == Some(true) && role != Role::Guest {
        return Err(CommandError::invalid_argument(
            "networkWide applies to guest invitations only",
        ));
    }
    Ok(InviteRequest {
        role,
        ttl,
        network_wide,
    })
}

/// The three share tools as the daemon handler sees them. Without an embedded
/// host (the standalone daemon) they are unsupported; turning sharing on or
/// off is done on the desktop itself.
pub fn share_tool(
    control: Option<&Arc<dyn ShareControl>>,
    name: &str,
    arguments: &Value,
) -> Result<Value, CommandError> {
    let unsupported = |what: &str| {
        CommandError::new(
            ErrorCode::Unsupported,
            format!("{what} is only available in the desktop app"),
        )
    };
    match name {
        "set_network_share" => Err(unsupported("Turning network sharing on or off")),
        "get_network_share" => match control {
            Some(control) => Ok(control.status()),
            None => Err(unsupported("Network sharing")),
        },
        "revoke_paired_device" => {
            let object = arguments.as_object();
            let id = object
                .and_then(|o| o.get("deviceId"))
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty() && id.len() <= 64)
                .ok_or_else(|| CommandError::invalid_argument("deviceId is required"))?;
            let dry_run = object
                .and_then(|o| o.get("dryRun"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            control
                .ok_or_else(|| unsupported("Paired devices"))?
                .revoke_device(id, dry_run)
                .map_err(CommandError::failed)
        }
        "set_device_sync_access" => {
            let object = arguments.as_object();
            let id = object
                .and_then(|o| o.get("deviceId"))
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty() && id.len() <= 64)
                .ok_or_else(|| CommandError::invalid_argument("deviceId is required"))?;
            let allowed = object
                .and_then(|o| o.get("allowed"))
                .and_then(Value::as_bool)
                .ok_or_else(|| {
                    CommandError::invalid_argument("allowed (true or false) is required")
                })?;
            let dry_run = object
                .and_then(|o| o.get("dryRun"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            control
                .ok_or_else(|| unsupported("Paired devices"))?
                .set_device_sync(id, allowed, dry_run)
                .map_err(CommandError::failed)
        }
        "update_paired_device" => {
            let object = arguments.as_object();
            let id = object
                .and_then(|o| o.get("deviceId"))
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty() && id.len() <= 64)
                .ok_or_else(|| CommandError::invalid_argument("deviceId is required"))?;
            let name = object.and_then(|o| o.get("name")).and_then(Value::as_str);
            let control_flag = object
                .and_then(|o| o.get("control"))
                .and_then(Value::as_bool);
            let access = object.and_then(|o| o.get("access"));
            let dry_run = object
                .and_then(|o| o.get("dryRun"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            control
                .ok_or_else(|| unsupported("Paired devices"))?
                .update_device(id, name, control_flag, access, dry_run)
                .map_err(CommandError::failed)
        }
        "get_guest_access"
        | "get_my_permissions"
        | "set_guest_access"
        | "give_guest_lasting_access" => control
            .ok_or_else(|| unsupported("Guest access"))?
            .guest_access(name, arguments)
            .map_err(CommandError::failed),
        "request_device_sync_access" => control
            .ok_or_else(|| unsupported("Paired devices"))?
            .request_device_sync()
            .map_err(CommandError::failed),
        "rename_this_device" => {
            let name = arguments
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| CommandError::invalid_argument("name is required"))?;
            control
                .ok_or_else(|| unsupported("Paired devices"))?
                .rename_self(name)
                .map_err(CommandError::failed)
        }
        "list_paired_devices" => control
            .ok_or_else(|| unsupported("Paired devices"))?
            .paired_devices()
            .map_err(CommandError::failed),
        "create_share_invite" => {
            let request = parse_invite_request(arguments)?;
            control
                .ok_or_else(|| unsupported("Share invitations"))?
                .invite(request)
                .map_err(CommandError::failed)
        }
        other => Err(CommandError::new(
            ErrorCode::UnknownTool,
            format!("Unknown tool: {other}"),
        )),
    }
}

/// A QR code as a standalone SVG (black modules, white quiet zone). Our own
/// markup only; safe to inline.
pub fn qr_svg(text: &str) -> Result<String, String> {
    use qrcode::{Color, QrCode};
    let code = QrCode::new(text.as_bytes()).map_err(|error| error.to_string())?;
    let width = code.width();
    let colors = code.to_colors();
    let quiet = 4;
    let size = width + 2 * quiet;
    let mut path = String::new();
    for y in 0..width {
        let mut x = 0;
        while x < width {
            if colors[y * width + x] == Color::Dark {
                let start = x;
                while x < width && colors[y * width + x] == Color::Dark {
                    x += 1;
                }
                path.push_str(&format!(
                    "M{},{}h{}v1h-{}z",
                    start + quiet,
                    y + quiet,
                    x - start,
                    x - start
                ));
            } else {
                x += 1;
            }
        }
    }
    Ok(format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {size} {size}\" shape-rendering=\"crispEdges\" role=\"img\" aria-label=\"QR code\"><rect width=\"{size}\" height=\"{size}\" fill=\"#fff\"/><path d=\"{path}\" fill=\"#000\"/></svg>"
    ))
}

/// Paired devices as the UI lists them (name, tier, last seen, recently connected).
fn client_list(devices: &[tokens::TokenInfo]) -> Vec<Value> {
    let recent = chrono::Utc::now() - chrono::Duration::minutes(5);
    devices
        .iter()
        .map(|d| {
            let connected = d.last_used_at.is_some_and(|at| at > recent);
            json!({
                "id": d.id,
                "name": d.name,
                "tier": d.tier.as_str(),
                "guest": crate::tokens::guest_name(&d.name),
                "expiresAt": d.expires_at.map(|at| at.timestamp()),
                "lastUsedAt": d.last_used_at.map(|at| at.timestamp()),
                "connected": connected,
                "syncAllowed": d.sync_allowed,
                "syncRequested": d.sync_requested,
                "access": device_access_json(d),
            })
        })
        .collect()
}

/// `list_paired_devices`: id, name, kind, what it may do, and when it was last seen.
fn paired_devices(devices: &tokens::TokenStore) -> Result<Value, String> {
    let list = devices.list()?;
    let items: Vec<Value> = client_list(&list)
        .into_iter()
        .map(|c| {
            let kind = if c["guest"].is_null() || c["guest"] == false {
                "device"
            } else {
                "guest"
            };
            json!({
                "id": c["id"],
                "name": c["name"],
                "kind": kind,
                "tier": c["tier"],
                "permissions": c["access"],
                "lastSeenAt": c["lastUsedAt"],
                "connected": c["connected"],
                "expiresAt": c["expiresAt"],
                "syncAllowed": c["syncAllowed"],
                "syncRequested": c["syncRequested"],
            })
        })
        .collect();
    let total = items.len();
    Ok(json!({"items": items, "total": total}))
}

pub(crate) struct Inner {
    web: Arc<Web>,
    devices: Arc<tokens::TokenStore>,
    port: u16,
    bound: SocketAddr,
    fingerprint: String,
    remote_manage: bool,
    lan_only: bool,
    party: Arc<crate::party::Party>,
    bus: Arc<EventBus>,
    remote: RemoteState,
    bind_ip: IpAddr,
    /// The "Visible on" choice this server was started with, when it was one.
    listening: Option<Listening>,
    identity: Arc<tls::TlsIdentity>,
    plain: tokio::sync::Mutex<Plain>,
    /// What the status shows about the plain listener (readable without the
    /// async lock that serialises changes).
    plain_status: std::sync::Mutex<PlainStatus>,
    sync: Option<Arc<burrata_service::device_sync::DeviceSyncService>>,
}

/// The plain listener as the status reports it.
#[derive(Default, Clone)]
struct PlainStatus {
    /// The port it listens on, while it runs.
    port: Option<u16>,
    /// Why it could not start (bind failure).
    error: Option<String>,
    /// Why it runs without a guest link, or does not run.
    note: Option<String>,
}

/// The running plain-HTTP party listener, when there is one.
#[derive(Default)]
struct Plain {
    addr: Option<SocketAddr>,
    stop: Option<watch::Sender<bool>>,
    task: Option<JoinHandle<()>>,
}

impl Inner {
    /// `get_server_visibility` for this embedded server.
    async fn visibility(&self, saved: Option<VisibleOn>, guest_enabled: bool) -> Value {
        let plain = self.plain.lock().await.addr;
        let running = visibility_running(&self.listening, self.port, plain);
        let guest = saved.map(|_| visibility::GuestHttp {
            enabled: guest_enabled,
            allow_ordinary_guests: false,
            port: plain.map(|a| a.port()),
        });
        // An embedded server applies a change at once (it restarts its own listeners).
        visibility::render(saved, guest, &running, true)
    }

    /// The address guests use for the plain listener: this machine's LAN
    /// address (a bare host name does not resolve on phones). Never loopback
    /// or the unspecified address: no phone can open those, so there is then
    /// no plain link at all.
    fn plain_host(&self) -> Option<IpAddr> {
        // For a configured host, Party HTTP always uses the discovered physical LAN address.
        if let Some(l) = self.listening.as_ref().filter(|l| l.plain_scoped) {
            return l.lan;
        }
        let ip = if self.bind_ip.is_unspecified() {
            chain::primary_lan_ip()?
        } else {
            self.bind_ip
        };
        // `lan_only == false` is the test setting that also serves loopback
        // peers; only then is a loopback link meaningful.
        (!ip.is_unspecified() && (!self.lan_only || !ip.is_loopback())).then_some(ip)
    }

    fn plain_url(ip: IpAddr, addr: SocketAddr) -> String {
        match ip {
            IpAddr::V6(v6) => format!("http://[{v6}]:{}", addr.port()),
            IpAddr::V4(v4) => format!("http://{v4}:{}", addr.port()),
        }
    }

    fn set_plain_status(&self, status: PlainStatus) {
        self.web
            .set_plain_note(status.error.clone().or_else(|| status.note.clone()));
        *self.plain_status.lock().unwrap_or_else(|e| e.into_inner()) = status;
    }

    async fn stop_locked(&self, plain: &mut Plain) {
        self.web.set_plain_url(None);
        self.web.set_ordinary_lan_url(None);
        self.web.set_save_window_port(None);
        plain.addr = None;
        if let Some(stop) = plain.stop.take() {
            let _ = stop.send(true);
        }
        if let Some(task) = plain.task.take() {
            let _ = task.await;
        }
        self.set_plain_status(PlainStatus::default());
    }

    async fn stop_plain(&self) {
        let mut plain = self.plain.lock().await;
        self.stop_locked(&mut plain).await;
    }

    /// Start (or restart) the plain listener, or stop it. Returns its port.
    /// One call at a time: the whole change happens under the lock, so two
    /// concurrent calls can never leave a listener running that nothing owns.
    async fn set_plain_http(&self, enabled: bool, preferred: u16) -> Result<Option<u16>, String> {
        let mut plain = self.plain.lock().await;
        self.stop_locked(&mut plain).await;
        if !enabled {
            return Ok(None);
        }
        let host = self.plain_host();
        let scoped = self.listening.as_ref().is_some_and(|l| l.plain_scoped);
        if host.is_none() && (scoped || self.bind_ip.is_unspecified()) {
            // Nothing a phone could open: do not listen at all.
            self.set_plain_status(PlainStatus {
                note: Some(
                    "no local network address was found, so there is no plain-HTTP guest link; party links use HTTPS"
                        .into(),
                ),
                ..Default::default()
            });
            return Ok(None);
        }
        let listener = match plain_http::bind_searching(
            host.unwrap_or(self.bind_ip),
            preferred,
            50,
            Some(self.port),
        )
        .await
        {
            Ok(listener) => listener,
            Err(error) => {
                let message = format!("cannot open the guest link listener: {error}");
                self.set_plain_status(PlainStatus {
                    error: Some(message.clone()),
                    ..Default::default()
                });
                return Err(message);
            }
        };
        let addr = listener.local_addr().map_err(|error| error.to_string())?;
        let (stop_tx, stop_rx) = watch::channel(false);
        // Its own RemoteState view of the same devices; the session cookie is a different one
        // (see [`plain_http::scope`]). The listener serves the ordinary guest entry and Party
        // links over plain HTTP, exactly like the server's guest listener: still guest-only, and
        // the guest entry itself stays closed until the owner opens admission.
        let remote = self.remote.clone().for_lan_guests();
        let app = remote_http::router_with_shutdown(
            self.bus.clone(),
            remote.clone(),
            Some(stop_rx.clone()),
        )
        .merge(web::lan_guest_router(self.web.clone(), remote.clone()))
        .layer(axum::middleware::from_fn(crate::version::negotiate));
        let window = crate::save_window::open(&remote, addr, Some(self.port)).await;
        self.web
            .set_save_window_port(window.as_ref().map(|(.., port)| *port));
        let app = plain_http::lan_guest_scope(app, remote);
        let app = web::guard_host(app, addr, None);
        let task = tokio::spawn(plain_http::serve_with_window(
            listener,
            app,
            window,
            stop_rx,
            self.lan_only,
        ));
        plain.addr = Some(addr);
        plain.stop = Some(stop_tx);
        plain.task = Some(task);
        let url = host.map(|ip| Self::plain_url(ip, addr));
        self.web.set_ordinary_lan_url(url.clone());
        self.web.set_plain_url(url);
        self.set_plain_status(PlainStatus {
            port: Some(addr.port()),
            error: None,
            note: host.is_none().then(|| {
                "listening on this machine only, so there is no plain-HTTP guest link".to_owned()
            }),
        });
        Ok(Some(addr.port()))
    }
}

/// The paired-device tools of a daemon that has no embedded "Share on network" host (a headless
/// server): the device list is the daemon's own token store, so a linked device can still ask this
/// server for sync access and its owner can answer.
pub struct DeviceTools {
    pub devices: Arc<tokens::TokenStore>,
    /// The server's own web side: its addresses, certificate fingerprint and invitation codes.
    pub web: Arc<Web>,
    /// This server only accepts remote management when it was started that way (the owner tier an invitation may carry).
    pub remote_manage: bool,
}

impl ShareControl for DeviceTools {
    fn status(&self) -> Value {
        let devices = self.devices.list().unwrap_or_default();
        let clients = client_list(&devices);
        let connected = clients.iter().filter(|c| c["connected"] == true).count();
        let setup = self.web.setup();
        json!({
            // A headless server is the listener: it runs while this answers.
            "running": true,
            "headless": true,
            "url": self.web.primary_url(),
            "urls": self.web.urls(),
            "fingerprint": self.web.fingerprint().map(|fp| format!("SHA256:{fp}")),
            "tls": {
                "state": setup["state"],
                "kind": setup["kind"],
                "message": setup["message"],
                "caUrl": setup["caUrl"],
                "warnings": setup["warnings"],
            },
            "guestOpenUntil": self.web.invites.guest_expiry(),
            "guestOpen": self.web.invites.guest_open(std::time::Instant::now()),
            "remoteManage": self.remote_manage,
            "uiServed": self.web.serves_ui(),
            "pairedDevices": devices.len(),
            "connected": connected,
            "clients": clients,
        })
    }
    fn invite(&self, request: InviteRequest) -> Result<Value, String> {
        // A remote device may not mint an owner invitation that confers more authority than it holds.
        if request.role == Role::Owner {
            let ceiling = self.web.owner_tier();
            if crate::party::CALLER
                .try_with(|device| device.tier < ceiling)
                .unwrap_or(false)
            {
                return Err(format!(
                    "this device cannot invite owners with {} access",
                    ceiling.as_str()
                ));
            }
        }
        let default_ttl = match request.role {
            Role::Owner | Role::Embedded => web::DEFAULT_PAIR_TTL,
            Role::Guest | Role::Party => web::DEFAULT_GUEST_TTL,
        };
        let mut invitation = self.web.issue_invitation(
            request.role,
            request.ttl.unwrap_or(default_ttl),
            request.network_wide,
        );
        // The same text the shell's `burrata-daemon pair` prints, for an agent or a terminal.
        let link = invitation["links"]
            .as_array()
            .and_then(|links| {
                links
                    .iter()
                    .filter_map(Value::as_str)
                    .find(|l| !l.contains("127.0.0.1"))
                    .or_else(|| links.first().and_then(Value::as_str))
            })
            .map(str::to_owned);
        if let Some(link) = link {
            invitation["link"] = json!(link);
            invitation["qrText"] = json!(crate::admin::qr_text(&link).ok());
            invitation["qrSvg"] = json!(qr_svg(&link).ok());
        }
        Ok(invitation)
    }
    fn revoke_device(&self, id: &str, dry_run: bool) -> Result<Value, String> {
        revoke_paired_device(&self.devices, id, dry_run)
    }
    fn set_device_sync(&self, id: &str, allowed: bool, dry_run: bool) -> Result<Value, String> {
        set_device_sync(&self.devices, id, allowed, dry_run)
    }
    fn update_device(
        &self,
        id: &str,
        name: Option<&str>,
        control: Option<bool>,
        access: Option<&Value>,
        dry_run: bool,
    ) -> Result<Value, String> {
        update_device(&self.devices, id, name, control, access, dry_run)
    }
    fn guest_access(&self, tool: &str, arguments: &Value) -> Result<Value, String> {
        guest_access_tool(&self.devices, &self.web, tool, arguments)
    }
    fn rename_self(&self, name: &str) -> Result<Value, String> {
        rename_self(&self.devices, name)
    }
    fn request_device_sync(&self) -> Result<Value, String> {
        request_device_sync(&self.devices)
    }
    fn paired_devices(&self) -> Result<Value, String> {
        paired_devices(&self.devices)
    }
}

impl ShareControl for Inner {
    fn status(&self) -> Value {
        let setup = self.web.setup();
        let devices = self.devices.list().unwrap_or_default();
        let clients = client_list(&devices);
        let connected = clients.iter().filter(|c| c["connected"] == true).count();
        struct PlainView {
            url: Option<String>,
            status: PlainStatus,
        }
        let plain = PlainView {
            url: self.web.plain_url(),
            status: self
                .plain_status
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
        };
        json!({
            "running": true,
            // Shown as the sharing warning.
            "error": self.sync.as_ref().and_then(|sync| sync.revocation_problem()),
            "port": self.port,
            "listen": self.bound.to_string(),
            "url": self.web.primary_url(),
            "urls": self.web.urls(),
            "fingerprint": format!("SHA256:{}", self.fingerprint),
            "tls": {
                "state": setup["state"],
                "kind": setup["kind"],
                "message": setup["message"],
                "caUrl": setup["caUrl"],
                "warnings": setup["warnings"],
            },
            "lanOnly": self.lan_only,
            "plainHttp": {
                // `enabled`: guests are given a plain link (it is running and
                // has an address phones can open).
                "enabled": plain.url.is_some(),
                "running": plain.status.port.is_some(),
                "url": plain.url,
                "port": plain.status.port,
                // A bind failure, or why there is no plain link.
                "error": plain.status.error,
                "reason": plain.status.note,
            },
            "guestOpenUntil": self.web.invites.guest_expiry(),
            "guestOpen": self.web.invites.guest_open(std::time::Instant::now()),
            "remoteManage": self.remote_manage,
            "uiServed": self.web.serves_ui(),
            "pairedDevices": devices.len(),
            "connected": connected,
            "clients": clients,
            // Party mode (item 73c): the indicator has its own state for it.
            "party": self.party.is_active(),
            "partyGuests": self.party.guest_count(),
        })
    }

    fn revoke_device(&self, id: &str, dry_run: bool) -> Result<Value, String> {
        revoke_paired_device(&self.devices, id, dry_run)
    }

    fn set_device_sync(&self, id: &str, allowed: bool, dry_run: bool) -> Result<Value, String> {
        set_device_sync(&self.devices, id, allowed, dry_run)
    }

    fn update_device(
        &self,
        id: &str,
        name: Option<&str>,
        control: Option<bool>,
        access: Option<&Value>,
        dry_run: bool,
    ) -> Result<Value, String> {
        update_device(&self.devices, id, name, control, access, dry_run)
    }

    fn guest_access(&self, tool: &str, arguments: &Value) -> Result<Value, String> {
        guest_access_tool(&self.devices, &self.web, tool, arguments)
    }

    fn rename_self(&self, name: &str) -> Result<Value, String> {
        rename_self(&self.devices, name)
    }
    fn request_device_sync(&self) -> Result<Value, String> {
        request_device_sync(&self.devices)
    }

    fn invite(&self, request: InviteRequest) -> Result<Value, String> {
        self.invite_inner(request)
    }

    fn paired_devices(&self) -> Result<Value, String> {
        paired_devices(&self.devices)
    }
}

impl Inner {
    /// The fingerprint of the certificate served to a client that opens `base`.
    fn served_fingerprint(&self, base: Option<&str>) -> String {
        let host = base
            .and_then(|base| url::Url::parse(base).ok())
            .and_then(|url| {
                url.host_str()
                    .map(|host| host.trim_matches(['[', ']']).to_owned())
            });
        // An IP address carries no SNI: the pinned certificate.
        let sni = host.filter(|host| host.parse::<IpAddr>().is_err());
        self.identity.served_fingerprint(sni.as_deref())
    }

    fn invite_inner(&self, request: InviteRequest) -> Result<Value, String> {
        // A remote device may not mint an owner invitation that would confer
        // more authority than it holds (a Control device paired before
        // remote management was enabled must not obtain a Manage owner).
        // Local callers (the desktop itself) have no device in scope.
        if request.role == Role::Owner {
            let ceiling = self.web.owner_tier();
            if crate::party::CALLER
                .try_with(|device| device.tier < ceiling)
                .unwrap_or(false)
            {
                return Err(format!(
                    "this device cannot invite owners with {} access",
                    ceiling.as_str()
                ));
            }
        }
        let default_ttl = match request.role {
            Role::Owner | Role::Embedded => web::DEFAULT_PAIR_TTL,
            Role::Guest | Role::Party => web::DEFAULT_GUEST_TTL,
        };
        let now = std::time::Instant::now();
        let (code, ttl) = self.web.invites.issue_at(
            request.role,
            request.ttl.unwrap_or(default_ttl),
            request.role == Role::Guest,
            now,
        );
        let base = self.web.primary_url();
        // One link for browsers and the Burrata apps: a browser opens the web
        // UI and pairs; an app reads the code and the certificate fingerprint
        // it must pin (`fp`) from the same link.
        // `fp` is the certificate the link's own address serves: the
        // browser-trusted chain's for its names, else the pinned one.
        let served_fp = self.served_fingerprint(base.as_deref());
        let fragment = match request.role {
            Role::Owner | Role::Embedded => format!("pair={code}&fp=SHA256:{served_fp}"),
            Role::Guest | Role::Party => format!("pair={code}"),
        };
        let link = base.as_ref().map(|base| format!("{base}/#{fragment}"));
        let app_link = (request.role == Role::Owner).then(|| self.web.app_link(&code));
        // What the QR encodes: guests and browsers open the link; the Burrata
        // apps use the app link (owner only), offered as a second code.
        let qr = link.as_deref().map(qr_svg).transpose()?;
        let app_qr = app_link.as_deref().map(qr_svg).transpose()?;
        if request.role == Role::Guest {
            self.web
                .invites
                .update_guest_access(request.network_wide, ttl, now);
        }
        Ok(json!({
            "role": request.role.as_str(),
            "code": code,
            "display": web::display_code(&code),
            "expiresInSeconds": ttl.as_secs(),
            "expiresAt": now_unix() + ttl.as_secs(),
            "singleUse": request.role == Role::Owner,
            "networkWide": self.web.invites.guest_open(now),
            "guestOpenUntil": self.web.invites.guest_expiry(),
            "url": base,
            "link": link,
            "links": base.iter().map(|url| format!("{url}/#{fragment}")).collect::<Vec<_>>(),
            "appLink": app_link,
            "fingerprint": format!("SHA256:{served_fp}"),
            "qrSvg": qr,
            "appQrSvg": app_qr,
            "setup": self.web.setup(),
        }))
    }
}

pub struct EmbeddedHost {
    inner: Arc<Inner>,
    pub service: Arc<DaemonService>,
    stop: watch::Sender<bool>,
    server: JoinHandle<()>,
    /// The listeners of the other chosen addresses.
    extra_servers: Vec<JoinHandle<()>>,
    chain_task: JoinHandle<()>,
    /// Answers devices on the network that search for a typed owner code.
    _announce: Option<burrata_remote::discover::Responder>,
    _sync_permissions: Option<Arc<dyn burrata_service::device_sync::TokenMinter>>,
    _lock: std::sync::Arc<burrata_engine::profile_lock::ProfileLock>,
}

impl EmbeddedHost {
    pub fn control(&self) -> Arc<dyn ShareControl> {
        self.inner.clone()
    }

    pub fn status(&self) -> Value {
        self.inner.status()
    }

    pub fn invite(&self, request: InviteRequest) -> Result<Value, String> {
        self.inner.invite(request)
    }

    /// The snapshot used for both Local network HTTPS and guest HTTP.
    pub fn lan_ip(&self) -> Option<IpAddr> {
        self.inner.listening.as_ref().and_then(|l| l.lan)
    }

    pub fn addr(&self) -> SocketAddr {
        self.inner.bound
    }

    /// Turn the plain-HTTP party listener on (trying `preferred`, then the
    /// next free ports) or off. Returns the port it listens on.
    pub async fn set_plain_http(
        &self,
        enabled: bool,
        preferred: u16,
    ) -> Result<Option<u16>, String> {
        self.inner.set_plain_http(enabled, preferred).await
    }

    /// The plain-HTTP listener's address, while it runs.
    pub async fn plain_addr(&self) -> Option<SocketAddr> {
        self.inner.plain.lock().await.addr
    }

    pub fn web(&self) -> &Arc<Web> {
        &self.inner.web
    }

    pub fn devices(&self) -> &Arc<tokens::TokenStore> {
        &self.inner.devices
    }

    pub fn fingerprint(&self) -> &str {
        &self.inner.fingerprint
    }

    /// Stop listening, give open streams [`SHUTDOWN_GRACE`], release the
    /// data-dir lock. Lookups and zip files of this server end first; the host's own
    /// playback and downloads have a service apart.
    pub async fn stop(self) {
        self.inner.remote.service().stream.close();
        let _ = self.stop.send(true);
        self.inner.stop_plain().await;
        let _ = self.server.await;
        for server in self.extra_servers {
            let _ = server.await;
        }
        self.chain_task.abort();
        self.inner.party.retire();
        self.inner.devices.flush();
    }

    /// The same "Visible on" answer a headless server gives.
    pub async fn visibility_status(&self, saved: Option<VisibleOn>, guest_enabled: bool) -> Value {
        self.inner.visibility(saved, guest_enabled).await
    }
}

/// Peers allowed to connect: loopback, LAN, link-local, tailnet.
pub(crate) async fn serve_lan(
    listener: TcpListener,
    app: axum::Router,
    acceptor: tokio_rustls::TlsAcceptor,
    mut stop: watch::Receiver<bool>,
    lan_only: bool,
) {
    let mut connections = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((tcp, peer)) = accepted else {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                };
                if lan_only && !chain::is_lan_peer(peer.ip()) {
                    continue;
                }
                let acceptor = acceptor.clone();
                let Ok(local) = tcp.local_addr() else { continue };
                crate::web::tune_socket(&tcp);
                let app = crate::web::compressed(app.clone())
                    .layer(axum::Extension(crate::web::LocalIp(local.ip())))
                    .layer(axum::Extension(crate::web::PeerAddr(peer.ip())));
                connections.spawn(async move {
                    let Ok(Ok(tls)) = tokio::time::timeout(Duration::from_secs(10), acceptor.accept(tcp)).await else {
                        return;
                    };
                    crate::web::serve_tls_connection(tls, app).await;
                });
                while connections.try_join_next().is_some() {}
            }
            _ = async { let _ = stop.wait_for(|stopped| *stopped).await; } => break,
        }
    }
    let _ = tokio::time::timeout(SHUTDOWN_GRACE, async {
        while connections.join_next().await.is_some() {}
    })
    .await;
    connections.abort_all();
}

/// Bind the second and further chosen addresses on the primary's port.
async fn bind_extra(ips: &[IpAddr], port: u16) -> Result<Vec<TcpListener>, String> {
    let mut listeners = Vec::new();
    for ip in ips {
        listeners.push(
            TcpListener::bind(SocketAddr::new(*ip, port))
                .await
                .map_err(|error| format!("cannot listen on {ip}:{port}: {error}"))?,
        );
    }
    Ok(listeners)
}

/// One HTTPS listener per extra address, all with the same certificate and routes.
fn serve_extra(
    listeners: Vec<TcpListener>,
    app: &axum::Router,
    acceptor: &tokio_rustls::TlsAcceptor,
    stop: &watch::Receiver<bool>,
    lan_only: bool,
) -> Vec<JoinHandle<()>> {
    listeners
        .into_iter()
        .map(|listener| {
            tokio::spawn(serve_lan(
                listener,
                app.clone(),
                acceptor.clone(),
                stop.clone(),
                lan_only,
            ))
        })
        .collect()
}

/// The addresses of this machine that a "Visible on" choice picks from.
async fn machine_addresses() -> (Option<IpAddr>, Option<IpAddr>) {
    (
        tailscale::own_ipv4_to_bind().await,
        visibility::local_network_ip(),
    )
}

/// What an embedded host's "Visible on" status shows: the same answer as a headless server's.
fn visibility_running(
    listening: &Option<Listening>,
    port: u16,
    plain: Option<SocketAddr>,
) -> visibility::Running {
    let tailscale_ip = tailscale::own_ipv4();
    let lan_ip = listening
        .as_ref()
        .map_or_else(visibility::local_network_ip, |l| l.lan);
    let mut https = Vec::new();
    if let Some(l) = listening {
        https.push(SocketAddr::new(l.primary, port));
        https.extend(l.extra.iter().map(|ip| SocketAddr::new(*ip, port)));
    }
    visibility::Running {
        https,
        guest: plain,
        ordinary_lan_guests: false,
        tailscale_ip,
        lan_ip,
        port,
    }
}

/// Resolve names once from the actual binds. A guest-only LAN address
/// must not appear as a reachable owner HTTPS URL or Host alias.
fn share_names(
    listen: SocketAddr,
    extra: &[String],
    chosen: Option<&Listening>,
) -> (Vec<String>, Option<IpAddr>) {
    let preferred = match chosen {
        Some(l) => l
            .lan
            .filter(|ip| *ip == l.primary || l.extra.contains(ip))
            .or(Some(l.primary)),
        None if listen.ip().is_unspecified() => chain::primary_lan_ip(),
        None => Some(listen.ip()),
    };
    let mut sans = chain::lan_sans(listen, extra, preferred);
    if let Some(l) = chosen {
        sans.extend(l.extra.iter().map(ToString::to_string));
        sans.sort();
        sans.dedup();
    }
    (sans, preferred)
}

/// Start serving `ctx` (the host's services) on `config.port`. Fails, with a
/// message for the user, when a `burrata-daemon` owns the directory, the
/// configuration is invalid or the port is taken.
pub async fn start_embedded(
    ctx: ServiceCtx,
    bus: Arc<EventBus>,
    config: EmbeddedConfig,
) -> Result<EmbeddedHost, String> {
    config.chain.validate()?;
    let data_dir = config.data_dir.clone();
    std::fs::create_dir_all(&data_dir)
        .map_err(|error| format!("cannot create {}: {error}", data_dir.display()))?;
    let lock = crate::lock_for_host(&data_dir)?;
    let chosen = match config.visible {
        Some(visible) => {
            let (tailscale_ip, lan_ip) = if config.physical_lan_only {
                let tailscale_ip = if visible.tailscale {
                    tailscale::own_ipv4_to_bind().await
                } else {
                    None
                };
                (tailscale_ip, visibility::desktop_lan_ip())
            } else {
                machine_addresses().await
            };
            if cfg!(windows)
                && config.physical_lan_only
                && visible.local_network
                && lan_ip.is_none()
                && tailscale_ip.is_none()
            {
                return Err(visibility::desktop_lan_unavailable().into());
            }
            Some(listening(visible, tailscale_ip, lan_ip)?)
        }
        None => None,
    };
    let bind_ip = chosen.as_ref().map_or(config.bind_ip, |l| l.primary);
    let listen = SocketAddr::new(bind_ip, config.port);
    let network = plain_http::bind_searching(bind_ip, config.port, config.port_search, None)
        .await
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::AddrInUse {
                format!(
                    "port {} is already in use; choose another port",
                    config.port
                )
            } else {
                format!("cannot listen on {listen}: {error}")
            }
        })?;
    let bound = network.local_addr().map_err(|error| error.to_string())?;
    let listen = SocketAddr::new(bind_ip, bound.port());
    let extra_listeners = bind_extra(
        chosen.as_ref().map_or(&[][..], |l| &l.extra[..]),
        bound.port(),
    )
    .await?;

    let service = DaemonService::new(ctx, bus.clone(), &data_dir);
    // Paired devices read get_server_visibility through this service. Report
    // only bound HTTPS listeners, without querying other interfaces again.
    if let Some(listeners) = &chosen {
        let ips = std::iter::once(listeners.primary).chain(listeners.extra.iter().copied());
        let _ = service.visibility.set(visibility::Running {
            tailscale_ip: ips.clone().find(|ip| tailscale::is_tailnet_ip(*ip)),
            lan_ip: listeners.lan,
            https: ips.map(|ip| SocketAddr::new(ip, bound.port())).collect(),
            port: bound.port(),
            guest: None,
            ordinary_lan_guests: false,
        });
    }
    // In a player this is the store its other listeners and device sync already use.
    let devices = tokens::TokenStore::open(&data_dir)?;
    devices.pause_unresumed_guests()?;
    let ui_dir = config
        .ui_dir
        .clone()
        .filter(|dir| dir.join("index.html").is_file());
    let web = Web::new(
        ui_dir,
        data_dir.clone(),
        devices.clone(),
        config.remote_manage,
    );
    if let Some(assets) = config.ui_assets.clone() {
        web.set_ui_assets(assets);
    }
    service
        .party
        .bind_server(web.clone(), devices.clone(), &service.ctx)
        .await;
    let remote_state = RemoteState::new(
        service.clone(),
        devices.clone(),
        remote::RemotePolicy {
            remote_manage: config.remote_manage,
        },
        web.signer(),
    );
    let (sans, preferred) = share_names(listen, &config.tls_sans, chosen.as_ref());
    let identity = Arc::new(tls::load_or_create(&data_dir, sans.clone())?);
    web.set_fingerprint(identity.fingerprint.clone());
    web.set_identity(identity.clone());
    let mut urls: Vec<String> = sans
        .iter()
        .filter(|san| !matches!(san.as_str(), "localhost" | "127.0.0.1" | "::1"))
        // A bare host name ("loki") does not resolve on phones: not advertised.
        .filter(|san| san.parse::<std::net::IpAddr>().is_ok() || san.contains('.'))
        .map(|san| {
            if san.contains(':') {
                format!("https://[{san}]:{}", bound.port())
            } else {
                format!("https://{san}:{}", bound.port())
            }
        })
        .collect();
    // The detected LAN address first: it is the one other devices can reach.
    if let Some(ip) = preferred {
        let preferred = format!("https://{ip}:{}", bound.port());
        urls.retain(|url| *url != preferred);
        urls.insert(0, preferred);
    }
    if urls.is_empty() {
        urls.push(format!("https://127.0.0.1:{}", bound.port()));
    }
    web.set_urls(urls);
    let (stop_tx, stop_rx) = watch::channel(false);
    let bus_for_plain = bus.clone();
    let remote_for_plain = remote_state.clone();
    let app = remote_http::router_with_shutdown(bus, remote_state.clone(), Some(stop_rx.clone()))
        .merge(web::router(web.clone(), remote_state, None, true))
        .layer(axum::middleware::from_fn(crate::version::negotiate));

    let app = web::guard_host(app, bound, Some((web.clone(), sans.clone())));
    let dns = match (&config.chain.dns_provider, secrets::dns_token(&data_dir)) {
        (Some(name), Some(token)) => Some(dns::provider(
            name,
            token,
            config.chain.dns_zone_id.clone(),
            config.chain.dns_api_url.clone(),
        )?),
        _ => None,
    };
    let env = Arc::new(chain::Env {
        data_dir: data_dir.clone(),
        tailscale: Arc::new(tailscale::TailscaleCli),
        acme: Arc::new(crate::acme::InstantAcme),
        dns,
        sans: sans.clone(),
        propagation: Duration::from_secs(15),
    });
    web.set_setup(chain::pending_status(&config.chain));
    let publisher = web.clone();
    let chain_task = tokio::spawn(chain::run(
        env,
        config.chain.clone(),
        identity.clone(),
        bound.port(),
        None,
        Arc::new(move |status| publisher.set_setup(status)),
    ));

    // Revocations still pending are applied before any request is answered.
    let sync_permissions = service.ctx.device_sync.as_ref().map(|sync| {
        let permissions: Arc<dyn burrata_service::device_sync::TokenMinter> =
            Arc::new(crate::sync_peers::OwnerMinter(devices.clone()));
        sync.set_embedded_permissions(&permissions);
        permissions
    });
    let extra_servers = serve_extra(
        extra_listeners,
        &app,
        &identity.acceptor(),
        &stop_rx,
        config.lan_only,
    );
    let server = tokio::spawn(serve_lan(
        network,
        app,
        identity.acceptor(),
        stop_rx,
        config.lan_only,
    ));
    let announce = web.announce_pairing(bound.port());
    let inner = Arc::new(Inner {
        web,
        devices,
        port: bound.port(),
        bound,
        fingerprint: identity.fingerprint.clone(),
        remote_manage: config.remote_manage,
        lan_only: config.lan_only,
        party: service.party.clone(),
        bus: bus_for_plain,
        remote: remote_for_plain,
        bind_ip: config.bind_ip,
        listening: chosen.clone(),
        identity: identity.clone(),
        plain: Default::default(),
        plain_status: Default::default(),
        sync: service.ctx.device_sync.clone(),
    });
    let _ = service.share.set(inner.clone());
    if config.plain_http {
        // A guest-link listener that cannot start must not stop sharing:
        // party links fall back to HTTPS. The failure is kept in the status
        // (`plainHttp.error`) for the host to see.
        let _ = inner.set_plain_http(true, config.plain_port).await;
    }
    Ok(EmbeddedHost {
        inner,
        service,
        stop: stop_tx,
        server,
        extra_servers,
        chain_task,
        _announce: announce,
        _sync_permissions: sync_permissions,
        _lock: lock,
    })
}

/// Persisted choice of the daemon's own "Share on network" (key in the store).
const SHARE_PREFERENCE: &str = "networkShare.v1";

struct ActiveShare {
    stop: watch::Sender<bool>,
    server: JoinHandle<()>,
    extra_servers: Vec<JoinHandle<()>>,
    chain_task: JoinHandle<()>,
    /// Answers devices on the network that search for a typed owner code.
    _announce: Option<burrata_remote::discover::Responder>,
}

/// "Share on network" for a daemon that serves its own UI on loopback (the Android app):
/// the same `Web`, device tokens and router, plus a LAN-only HTTPS listener that can be
/// switched on and off while the daemon runs. Pairing, invites and QR codes are the
/// desktop's ([`Inner`]); nothing is shared until the owner turns it on.
pub struct ShareManager {
    web: Arc<Web>,
    devices: Arc<tokens::TokenStore>,
    remote_state: RemoteState,
    bus: Arc<EventBus>,
    store: Arc<burrata_store::storage::Store>,
    data_dir: PathBuf,
    remote_manage: bool,
    tls_sans: Vec<String>,
    party: Arc<crate::party::Party>,
    loopback_urls: Vec<String>,
    active: tokio::sync::Mutex<Option<ActiveShare>>,
    current: std::sync::RwLock<Option<Arc<Inner>>>,
}

#[allow(clippy::too_many_arguments)]
impl ShareManager {
    pub(crate) fn new(
        web: Arc<Web>,
        devices: Arc<tokens::TokenStore>,
        remote_state: RemoteState,
        bus: Arc<EventBus>,
        store: Arc<burrata_store::storage::Store>,
        data_dir: PathBuf,
        remote_manage: bool,
        tls_sans: Vec<String>,
        party: Arc<crate::party::Party>,
    ) -> Arc<Self> {
        let loopback_urls = web.urls();
        // Until sharing starts, nothing can dial in to this computer.
        burrata_service::device_sync::set_listening(false);
        Arc::new(Self {
            web,
            devices,
            remote_state,
            bus,
            store,
            data_dir,
            remote_manage,
            tls_sans,
            party,
            loopback_urls,
            active: tokio::sync::Mutex::new(None),
            current: std::sync::RwLock::new(None),
        })
    }

    fn saved(&self) -> Value {
        self.store
            .get_json_preference(SHARE_PREFERENCE)
            .ok()
            .flatten()
            .unwrap_or_else(|| json!({}))
    }

    fn save(&self, enabled: bool, port: u16, acknowledged: bool) {
        // Keep the "Visible on" choice that lives in the same record.
        let mut record = self.saved();
        record["enabled"] = json!(enabled);
        record["port"] = json!(port);
        record["acknowledged"] = json!(acknowledged);
        let _ = self.store.set_json_preference(SHARE_PREFERENCE, &record);
    }

    /// The saved "Visible on" choice: the local network, as Share on network always was.
    fn visible(&self) -> VisibleOn {
        let saved = self.saved();
        match saved.get("visibleOn") {
            Some(v) => serde_json::from_value(v.clone()).unwrap_or(VisibleOn {
                tailscale: false,
                local_network: true,
            }),
            None => VisibleOn {
                tailscale: false,
                local_network: true,
            },
        }
    }

    pub(crate) fn sharing_active(&self) -> bool {
        self.current.read().is_ok_and(|inner| inner.is_some())
    }

    fn guest_enabled(&self) -> bool {
        self.saved()["guestHttp"]["enabled"]
            .as_bool()
            .unwrap_or_else(|| self.visible().local_network)
    }

    /// `get_server_visibility`: the same answer a headless server gives.
    pub async fn visibility(&self) -> Value {
        let visible = self.visible();
        let inner = self.current.read().unwrap().clone();
        match inner {
            Some(inner) => inner.visibility(Some(visible), self.guest_enabled()).await,
            None => {
                let running = visibility_running(&None, 0, None);
                let guest = visibility::GuestHttp {
                    enabled: self.guest_enabled(),
                    allow_ordinary_guests: false,
                    port: None,
                };
                let mut shown = visibility::render(Some(visible), Some(guest), &running, true);
                shown["visibleOn"] = json!({"tailscale": false, "localNetwork": false});
                shown["note"] =
                    json!("Not visible on any network: turn on Tailscale or Local network.");
                shown
            }
        }
    }

    /// `set_server_visibility` for a device with its own Share on network switch: validate, ask
    /// for the one-time acknowledgement, save, and move the listeners now.
    pub async fn set_visibility(&self, arguments: &Value) -> Result<Value, CommandError> {
        let tier = crate::party::CALLER.try_with(|device| device.tier).ok();
        let saved = self.saved();
        let enabled_now = saved["enabled"] == true && self.current.read().unwrap().is_some();
        let mut args = arguments.clone();
        let object = args
            .as_object_mut()
            .ok_or_else(|| CommandError::invalid_argument("arguments must be an object"))?;
        // Without an explicit Party preference, retain the existing visibility-based default.
        if !object.contains_key("guestHttp") && saved["guestHttp"]["enabled"].as_bool().is_none() {
            if let Some(local_network) = object.get("localNetwork").and_then(Value::as_bool) {
                object.insert("guestHttp".into(), json!(local_network));
            }
        }
        let acknowledged = saved["acknowledged"] == true
            || object.remove("acknowledged").and_then(|v| v.as_bool()) == Some(true);
        let current = if enabled_now {
            self.visibility().await
        } else {
            let mut shown = self.visibility().await;
            shown["visibleOn"] = json!(self.visible_when_off(&saved));
            shown
        };
        let (tailscale_ip, lan_ip) = machine_addresses().await;
        let running = visibility::Running {
            https: Vec::new(),
            guest: None,
            ordinary_lan_guests: false,
            tailscale_ip,
            lan_ip,
            port: saved["port"]
                .as_u64()
                .and_then(|p| u16::try_from(p).ok())
                .unwrap_or(DEFAULT_SHARE_PORT),
        };
        let plan = visibility::plan(&current, &running, &args, tier)
            .map_err(CommandError::invalid_argument)?;
        let any = plan.visible.tailscale || plan.visible.local_network;
        if any && !acknowledged {
            return Err(CommandError::invalid_argument(
                "Turning on Visible on needs acknowledged=true once",
            ));
        }
        let port = running.port;
        let mut record = self.saved();
        record["visibleOn"] = json!({"tailscale": plan.visible.tailscale, "localNetwork": plan.visible.local_network});
        record["guestHttp"] = json!({"enabled": plan.guest.enabled});
        let _ = self.store.set_json_preference(SHARE_PREFERENCE, &record);
        self.disable().await;
        if any {
            self.enable(port).await.map_err(CommandError::failed)?;
            self.save(true, port, true);
        } else {
            self.save(false, port, acknowledged);
        }
        let mut result = self.visibility().await;
        result["saved"] = json!(true);
        result["restarting"] = json!(false);
        result["warnings"] = json!(plan.warnings);
        Ok(result)
    }

    /// The choice shown while sharing is off: nothing is visible.
    fn visible_when_off(&self, saved: &Value) -> Value {
        let _ = saved;
        let v = self.visible();
        json!({"tailscale": v.tailscale, "localNetwork": v.local_network})
    }

    /// Turn sharing back on at startup when the owner left it on.
    pub async fn restore(&self) {
        let saved = self.saved();
        if saved["enabled"] == true && saved["acknowledged"] == true {
            let port = saved["port"]
                .as_u64()
                .and_then(|p| u16::try_from(p).ok())
                .unwrap_or(DEFAULT_SHARE_PORT);
            if let Err(error) = self.enable(port).await {
                eprintln!("burrata-daemon: could not restore network sharing: {error}");
            }
        }
    }

    pub async fn enable(&self, port: u16) -> Result<Value, String> {
        let mut active = self.active.lock().await;
        if active.is_some() {
            return Ok(self.status());
        }
        let (tailscale_ip, lan_ip) = machine_addresses().await;
        let chosen = listening(self.visible(), tailscale_ip, lan_ip)?;
        let chosen = Some(chosen);
        let bind_ip = chosen
            .as_ref()
            .map_or(IpAddr::from([0, 0, 0, 0]), |l| l.primary);
        let listen = SocketAddr::new(bind_ip, port);
        let network = TcpListener::bind(listen).await.map_err(|error| {
            if error.kind() == std::io::ErrorKind::AddrInUse {
                format!("port {port} is already in use; choose another port")
            } else {
                format!("cannot listen on {listen}: {error}")
            }
        })?;
        let bound = network.local_addr().map_err(|error| error.to_string())?;
        let extra_listeners = bind_extra(
            chosen.as_ref().map_or(&[][..], |l| &l.extra[..]),
            bound.port(),
        )
        .await?;
        let (sans, preferred) = share_names(listen, &self.tls_sans, chosen.as_ref());
        let identity = Arc::new(tls::load_or_create(&self.data_dir, sans.clone())?);
        self.web.set_fingerprint(identity.fingerprint.clone());
        self.web.set_identity(identity.clone());
        let mut urls: Vec<String> = sans
            .iter()
            .filter(|san| !matches!(san.as_str(), "localhost" | "127.0.0.1" | "::1"))
            .map(|san| {
                if san.contains(':') {
                    format!("https://[{san}]:{}", bound.port())
                } else {
                    format!("https://{san}:{}", bound.port())
                }
            })
            .collect();
        if let Some(ip) = preferred {
            let preferred = format!("https://{ip}:{}", bound.port());
            urls.retain(|url| *url != preferred);
            urls.insert(0, preferred);
        }
        if urls.is_empty() {
            urls.push(format!("https://127.0.0.1:{}", bound.port()));
        }
        self.web.set_urls(urls);
        let (stop_tx, stop_rx) = watch::channel(false);
        let app = remote_http::router_with_shutdown(
            self.bus.clone(),
            self.remote_state.clone(),
            Some(stop_rx.clone()),
        )
        .merge(web::router(
            self.web.clone(),
            self.remote_state.clone(),
            None,
            true,
        ));
        let env = Arc::new(chain::Env {
            data_dir: self.data_dir.clone(),
            tailscale: Arc::new(tailscale::TailscaleCli),
            acme: Arc::new(crate::acme::InstantAcme),
            dns: None,
            sans,
            propagation: Duration::from_secs(15),
        });
        let config = chain::ChainConfig::default();
        self.web.set_setup(chain::pending_status(&config));
        let publisher = self.web.clone();
        let chain_task = tokio::spawn(chain::run(
            env,
            config,
            identity.clone(),
            bound.port(),
            None,
            Arc::new(move |status| publisher.set_setup(status)),
        ));
        let extra_servers =
            serve_extra(extra_listeners, &app, &identity.acceptor(), &stop_rx, true);
        let server = tokio::spawn(serve_lan(network, app, identity.acceptor(), stop_rx, true));
        let inner = Arc::new(Inner {
            web: self.web.clone(),
            devices: self.devices.clone(),
            port: bound.port(),
            bound,
            fingerprint: identity.fingerprint.clone(),
            remote_manage: self.remote_manage,
            lan_only: true,
            party: self.party.clone(),
            bus: self.bus.clone(),
            remote: self.remote_state.clone(),
            bind_ip: listen.ip(),
            listening: chosen.clone(),
            identity: identity.clone(),
            plain: Default::default(),
            plain_status: Default::default(),
            sync: None,
        });
        *self.current.write().unwrap() = Some(inner.clone());
        burrata_service::device_sync::set_listening(true);
        *active = Some(ActiveShare {
            stop: stop_tx,
            server,
            extra_servers,
            chain_task,
            _announce: self.web.announce_pairing(bound.port()),
        });
        drop(active);
        // Party guests join over plain HTTP on the LAN (no certificate warning); it is on whenever sharing is.
        // A port that cannot be bound is reported in the sharing status and does not stop sharing.
        let _ = inner
            .set_plain_http(self.guest_enabled(), plain_http::DEFAULT_PLAIN_PORT)
            .await;
        Ok(self.status())
    }

    /// Stop listening on the network; the loopback listener and paired devices stay.
    pub async fn disable(&self) {
        let taken = self.active.lock().await.take();
        let inner = self.current.read().unwrap().clone();
        if let Some(inner) = inner {
            inner.stop_plain().await;
        }
        if let Some(share) = taken {
            let _ = share.stop.send(true);
            let _ = share.server.await;
            for server in share.extra_servers {
                let _ = server.await;
            }
            share.chain_task.abort();
            self.devices.flush();
        }
        *self.current.write().unwrap() = None;
        burrata_service::device_sync::set_listening(false);
        self.web.set_urls(self.loopback_urls.clone());
    }

    /// `set_network_share`: turning it on needs `acknowledged` once.
    pub async fn set(&self, arguments: &Value) -> Result<Value, CommandError> {
        let object = arguments
            .as_object()
            .ok_or_else(|| CommandError::invalid_argument("arguments must be an object"))?;
        if let Some(key) = object
            .keys()
            .find(|k| !matches!(k.as_str(), "enabled" | "port" | "acknowledged"))
        {
            return Err(CommandError::invalid_argument(format!(
                "unknown argument {key:?}"
            )));
        }
        let enabled = object
            .get("enabled")
            .and_then(Value::as_bool)
            .ok_or_else(|| CommandError::invalid_argument("enabled must be a boolean"))?;
        let saved = self.saved();
        let port = match object.get("port") {
            None | Some(Value::Null) => saved["port"]
                .as_u64()
                .and_then(|p| u16::try_from(p).ok())
                .unwrap_or(DEFAULT_SHARE_PORT),
            Some(value) => value
                .as_u64()
                .and_then(|p| u16::try_from(p).ok())
                .filter(|p| *p >= 1024)
                .ok_or_else(|| CommandError::invalid_argument("port must be 1024-65535"))?,
        };
        let acknowledged = saved["acknowledged"] == true
            || object.get("acknowledged").and_then(Value::as_bool) == Some(true);
        if enabled {
            if !acknowledged {
                return Err(CommandError::invalid_argument(
                    "Turning on Share on network needs acknowledged=true once",
                ));
            }
            let status = self.enable(port).await.map_err(CommandError::failed)?;
            self.save(true, port, true);
            Ok(status)
        } else {
            self.disable().await;
            self.save(false, port, acknowledged);
            Ok(self.status())
        }
    }
}

impl ShareControl for ShareManager {
    fn status(&self) -> Value {
        let saved = self.saved();
        let port = saved["port"].as_u64().unwrap_or(DEFAULT_SHARE_PORT as u64);
        let mut status = match self.current.read().unwrap().as_ref() {
            Some(inner) => inner.status(),
            None => json!({
                "running": false,
                "port": port,
                "urls": [],
                "lanOnly": true,
                "remoteManage": self.remote_manage,
                "pairedDevices": self.devices.list().map(|d| d.len()).unwrap_or(0),
                "connected": 0,
                "clients": client_list(&self.devices.list().unwrap_or_default()),
                "party": self.party.is_active(),
                "partyGuests": self.party.guest_count(),
            }),
        };
        status["acknowledged"] = json!(saved["acknowledged"] == true);
        status["configuredPort"] = json!(port);
        status
    }

    fn revoke_device(&self, id: &str, dry_run: bool) -> Result<Value, String> {
        // Paired devices are listed and revocable whether or not the network listener is up.
        revoke_paired_device(&self.devices, id, dry_run)
    }

    fn set_device_sync(&self, id: &str, allowed: bool, dry_run: bool) -> Result<Value, String> {
        set_device_sync(&self.devices, id, allowed, dry_run)
    }

    fn update_device(
        &self,
        id: &str,
        name: Option<&str>,
        control: Option<bool>,
        access: Option<&Value>,
        dry_run: bool,
    ) -> Result<Value, String> {
        update_device(&self.devices, id, name, control, access, dry_run)
    }

    fn guest_access(&self, tool: &str, arguments: &Value) -> Result<Value, String> {
        guest_access_tool(&self.devices, &self.web, tool, arguments)
    }

    fn rename_self(&self, name: &str) -> Result<Value, String> {
        rename_self(&self.devices, name)
    }
    fn request_device_sync(&self) -> Result<Value, String> {
        request_device_sync(&self.devices)
    }

    fn paired_devices(&self) -> Result<Value, String> {
        paired_devices(&self.devices)
    }

    fn invite(&self, request: InviteRequest) -> Result<Value, String> {
        match self.current.read().unwrap().as_ref() {
            Some(inner) => inner.invite(request),
            None => Err("Share on network is off; turn it on first".into()),
        }
    }
}

#[cfg(test)]
mod revoke_tests {
    use super::*;

    #[test]
    fn the_owner_answers_a_sync_request_and_a_device_cannot_answer_for_itself() {
        let dir = tempfile::tempdir().unwrap();
        let devices = tokens::TokenStore::open(dir.path()).unwrap();
        let (info, token) = devices.create("Test phone", tokens::Tier::Control).unwrap();
        let (dl, _) = devices
            .create("Downloads", tokens::Tier::Downloads)
            .unwrap();
        let caller = devices.authenticate(&token).unwrap();

        // The device asks (it is the caller in scope); nothing is granted yet.
        let asked =
            crate::party::CALLER.sync_scope(caller.clone(), || request_device_sync(&devices));
        assert_eq!(asked.unwrap()["requested"], true);
        assert!(!devices.authenticate(&token).unwrap().sync_allowed);
        // No device in scope: the app itself cannot "ask".
        assert!(request_device_sync(&devices).is_err());

        // It cannot accept its own request; the owner (no device in scope) can.
        let own = crate::party::CALLER
            .sync_scope(caller, || set_device_sync(&devices, &info.id, true, false));
        assert!(own.is_err());
        let plan = set_device_sync(&devices, &info.id, true, true).unwrap();
        assert_eq!(plan["dryRun"], true);
        assert!(!devices.authenticate(&token).unwrap().sync_allowed);
        set_device_sync(&devices, &info.id, true, false).unwrap();
        assert!(devices.authenticate(&token).unwrap().sync_allowed);
        // Revoking removes it; the device and its token stay.
        set_device_sync(&devices, &info.id, false, false).unwrap();
        let after = devices.authenticate(&token).unwrap();
        assert!(!after.sync_allowed && after.tier == tokens::Tier::Control);
        // A downloads-only device can never be given it.
        assert!(set_device_sync(&devices, &dl.id, true, false).is_err());
        // The client list shows the request.
        devices.request_sync(&info.id).unwrap();
        let listed = client_list(&devices.list().unwrap());
        assert!(listed
            .iter()
            .any(|c| c["id"] == info.id.as_str() && c["syncRequested"] == true));
    }

    #[test]
    fn a_paired_device_can_be_planned_and_revoked_and_its_token_stops_working() {
        let dir = tempfile::tempdir().unwrap();
        let devices = tokens::TokenStore::open(dir.path()).unwrap();
        let (info, token) = devices.create("Test phone", tokens::Tier::Control).unwrap();
        assert!(devices.authenticate(&token).is_some());

        let plan = revoke_paired_device(&devices, &info.id, true).unwrap();
        assert_eq!(plan["dryRun"], true);
        assert!(
            devices.authenticate(&token).is_some(),
            "a dry run changes nothing"
        );

        let done = revoke_paired_device(&devices, &info.id, false).unwrap();
        assert_eq!(done["revoked"]["name"], "Test phone");
        assert!(
            devices.authenticate(&token).is_none(),
            "the token must stop working"
        );
        assert!(revoke_paired_device(&devices, &info.id, false).is_err());
    }
}

#[cfg(test)]
mod listening_tests {
    use super::*;

    fn ip(text: &str) -> Option<IpAddr> {
        Some(text.parse().unwrap())
    }
    const BOTH: VisibleOn = VisibleOn {
        tailscale: true,
        local_network: true,
    };

    #[test]
    fn offline_guest_defaults_reuse_the_policy_store_without_admission() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let devices = tokens::TokenStore::open(data).unwrap();
        let (_, token) = devices
            .create("Fixture device", tokens::Tier::Manage)
            .unwrap();
        drop(devices);

        let get = || offline_guest_defaults(data, "get_guest_access", &json!({})).unwrap();
        let set = |args| offline_guest_defaults(data, "set_guest_access", &args);
        let policy = json!({"requireCode": true, "searchOnline": true});
        let initial = get();
        assert_eq!(
            initial,
            json!({"policy": null, "guests": [], "link": null, "qrSvg": null, "admission": null, "libraryAccessVersion": 1, "conversionMax":crate::stream::conversion_max(), "resumeAfterRestart": false})
        );

        let token_file = data.join(tokens::TOKENS_FILE);
        let original = std::fs::read(&token_file).unwrap();
        for n in [0, crate::stream::conversion_max() + 1] {
            assert!(set(json!({"permissions":{"guestConversions":n}})).is_err());
        }
        let dry_run = set(json!({"permissions": policy, "dryRun": true})).unwrap();
        assert_eq!(dry_run["wouldSet"]["permissions"]["requireCode"], true);
        assert!(set(json!({"permissions": policy, "admission": "start"})).is_err());
        assert!(set(json!({"permissions": policy, "admission": "stop"})).is_err());
        assert!(set(json!({"permissions": policy, "guestId": "fixture"})).is_err());
        assert_eq!(std::fs::read(&token_file).unwrap(), original);

        let running_lease = crate::lock_for_host(data).unwrap();
        assert!(set(json!({"permissions": policy})).is_err());
        drop(running_lease);

        set(json!({"permissions":{"guestConversions":1}})).unwrap();
        assert_eq!(get()["policy"]["guestConversions"], 1);
        let saved = set(json!({"permissions": policy})).unwrap();
        assert_eq!(saved["policy"]["requireCode"], true);
        assert_eq!(get()["policy"], saved["policy"]);
        let devices = tokens::TokenStore::open(data).unwrap();
        assert!(devices.authenticate(&token).is_some());
        assert_eq!(
            devices.guest_policy(),
            Some(GuestPermissions {
                require_code: true,
                search_online: true,
                ..GuestPermissions::default()
            })
        );
        drop(devices);

        assert_eq!(
            set(json!({"permissions": null})).unwrap()["policy"],
            Value::Null
        );
        assert_eq!(get(), initial);
        set(json!({"permissions": policy, "resumeAfterRestart": true})).unwrap();
        let opted_in = get();
        assert_eq!(opted_in["resumeAfterRestart"], true);
        assert!(opted_in["admission"].is_null());
        set(json!({"permissions": null, "resumeAfterRestart": false})).unwrap();
        assert_eq!(get(), initial);
    }

    #[test]
    fn an_embedded_server_listens_on_each_chosen_address_and_nowhere_else() {
        let both = listening(BOTH, ip("100.74.67.100"), ip("192.168.1.9")).unwrap();
        assert_eq!(both.primary, ip("100.74.67.100").unwrap());
        assert_eq!(both.extra, vec![ip("192.168.1.9").unwrap()]);
        assert_eq!(both.lan, ip("192.168.1.9"));
        let local = listening(
            VisibleOn {
                tailscale: false,
                local_network: true,
            },
            ip("100.74.67.100"),
            ip("192.168.1.9"),
        )
        .unwrap();
        assert_eq!(
            (local.primary, local.extra.len()),
            (ip("192.168.1.9").unwrap(), 0)
        );
        // Owner HTTPS stays on Tailscale, with a separate LAN address for Party HTTP.
        let tailnet = listening(
            VisibleOn {
                tailscale: true,
                local_network: false,
            },
            ip("100.74.67.100"),
            ip("192.168.1.9"),
        )
        .unwrap();
        assert_eq!(tailnet.primary, ip("100.74.67.100").unwrap());
        assert_eq!(tailnet.lan, ip("192.168.1.9"));
        assert!(tailnet.extra.is_empty() && tailnet.plain_scoped);
    }

    #[test]
    fn lan_names_follow_only_bound_https_addresses() {
        let lan = ip("10.42.3.8").unwrap();
        let tail = ip("100.90.4.2").unwrap();
        for local_network in [false, true] {
            let chosen = listening(
                VisibleOn {
                    local_network,
                    tailscale: true,
                },
                Some(tail),
                Some(lan),
            )
            .unwrap();
            let (names, preferred) = share_names(SocketAddr::new(tail, 443), &[], Some(&chosen));
            assert_eq!(preferred, Some(if local_network { lan } else { tail }));
            assert_eq!(names.contains(&lan.to_string()), local_network);
            assert!(names.contains(&tail.to_string()));
        }
    }

    #[test]
    fn missing_addresses_never_enable_a_wildcard_listener() {
        let tailscale_only = VisibleOn {
            tailscale: true,
            local_network: false,
        };
        assert!(listening(tailscale_only, None, ip("192.168.1.9")).is_err());
        let none = VisibleOn {
            tailscale: false,
            local_network: false,
        };
        assert!(listening(none, ip("100.1.1.1"), ip("192.168.1.9")).is_err());
        let local_only = VisibleOn {
            tailscale: false,
            local_network: true,
        };
        for unavailable in [
            None,
            ip("0.0.0.0"),
            ip("203.0.113.7"),
            ip("100.90.0.7"),
            ip("127.0.0.1"),
        ] {
            assert!(listening(local_only, None, unavailable).is_err());
        }
    }
}
