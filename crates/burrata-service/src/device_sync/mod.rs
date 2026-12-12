//! Device sync service (see docs/specs/device-sync.md): link handshake,
//! version-vector exchange over owner-paired connections, hub relay and
//! end-to-end sealed connection secrets.
pub mod connections;
pub mod seal;

use crate::{CommandError, ErrorCode};
use burrata_remote::{Connection, RemoteClient};
use burrata_store::storage::device_sync::{
    SyncPeer, ALL_CATEGORIES, CATEGORY_CONNECTIONS, KIND_DEVICE, KIND_SEALED,
};
use burrata_store::storage::Store;
use connections::{ConnItem, ConnectionsHost};
use ring::hmac;
use seal::{hex, SyncKeys};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub const PROTOCOL: u32 = 1;
const BATCH: usize = 500;
const CODE_TTL: Duration = Duration::from_secs(600);
const MAX_ATTEMPTS: u32 = 5;
const TICK: Duration = Duration::from_secs(30);

/// Who is calling `device_sync_peer`; set by the network listener from the
/// authenticated token. Absent for local callers (UI, CLI, loopback).
#[derive(Debug, Clone)]
pub struct Caller {
    pub device_id: String,
    pub name: String,
    /// Non-guest token of the manage tier or above.
    pub owner: bool,
}

tokio::task_local! {
    pub static CALLER: Caller;
}

/// A paired device this one can dial (it holds that device's owner token).
#[derive(Debug, Clone)]
pub struct DirPeer {
    pub id: String,
    pub name: String,
}

/// Where the paired-device connections live (keyring/Keystore on the apps).
pub trait PeerDirectory: Send + Sync {
    fn list(&self) -> Vec<DirPeer>;
    fn connection(&self, id: &str) -> Option<Connection>;
    /// Remember a device this one is an owner-tier client of; returns its directory id.
    fn add(
        &self,
        name: &str,
        address: &str,
        fingerprint: Option<&str>,
        token: &str,
    ) -> Result<String, String>;
}

/// Mints an owner-tier device token on a hub, so a member vouched for by an
/// existing member can join without a pairing code. Headless servers only.
pub trait TokenMinter: Send + Sync {
    /// `(token id, token)`; the token is returned once and never stored here.
    fn mint_owner(&self, name: &str) -> Result<(String, String), String>;
}

/// Platform secret storage for the device's sync private key.
pub trait SecretStore: Send + Sync {
    fn get(&self, name: &str) -> Option<String>;
    fn set(&self, name: &str, value: &str) -> Result<(), String>;
}

#[derive(Default)]
pub struct MemorySecrets(Mutex<BTreeMap<String, String>>);

impl SecretStore for MemorySecrets {
    fn get(&self, name: &str) -> Option<String> {
        self.0.lock().ok()?.get(name).cloned()
    }
    fn set(&self, name: &str, value: &str) -> Result<(), String> {
        self.0
            .lock()
            .map_err(|_| "poisoned".to_string())?
            .insert(name.into(), value.into());
        Ok(())
    }
}

struct Incoming {
    peer_id: String,
    name: String,
    token_device: String,
    categories: Vec<String>,
    nonce: String,
    group: Option<String>,
    /// Categories the owner of this device kept on when accepting.
    narrowed: Option<Vec<String>>,
    code: String,
    expires: Instant,
    accepted: bool,
    /// Joined through a hub admission (the code step was vouched for by a member).
    admitted: bool,
    attempts: u32,
}

struct Outgoing {
    directory_id: String,
    peer_id: String,
    name: String,
    categories: Vec<String>,
    nonce: String,
    hub: bool,
}

#[derive(Default)]
struct Inner {
    incoming: BTreeMap<String, Incoming>,
    outgoing: BTreeMap<String, Outgoing>,
    /// provider -> outcome, never any secret.
    outcomes: BTreeMap<String, String>,
}

pub struct DeviceSyncService {
    store: Arc<Store>,
    peers: Arc<dyn PeerDirectory>,
    secrets: Arc<dyn SecretStore>,
    connections: Arc<dyn ConnectionsHost>,
    name: String,
    hub: bool,
    minter: std::sync::OnceLock<Arc<dyn TokenMinter>>,
    inner: Mutex<Inner>,
    /// One exchange at a time per process keeps merge and materialise atomic.
    gate: tokio::sync::Mutex<()>,
}

fn fail(message: impl Into<String>) -> CommandError {
    CommandError::failed(message)
}

fn denied(message: impl Into<String>) -> CommandError {
    CommandError::new(ErrorCode::TokenScopeDenied, message)
}

fn remote_error(error: burrata_remote::RemoteError) -> CommandError {
    fail(error.to_string())
}

fn proof(nonce: &str, code: &str) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, nonce.as_bytes());
    hex(hmac::sign(&key, code.as_bytes()).as_ref())
}

fn proof_ok(nonce: &str, code: &str, presented: &str) -> bool {
    let Some(bytes) = seal::unhex(presented) else {
        return false;
    };
    let key = hmac::Key::new(hmac::HMAC_SHA256, nonce.as_bytes());
    hmac::verify(&key, code.as_bytes(), &bytes).is_ok()
}

fn clean_categories(value: &Value) -> Result<Vec<String>, CommandError> {
    let mut out: Vec<String> = Vec::new();
    for item in value.as_array().ok_or_else(|| {
        CommandError::invalid_argument("categories must be a list of library and/or connections")
    })? {
        match item.as_str() {
            Some(c) if ALL_CATEGORIES.contains(&c) => {
                if !out.iter().any(|x| x == c) {
                    out.push(c.to_owned());
                }
            }
            _ => {
                return Err(CommandError::invalid_argument(
                    "categories may only be library, history, settings and connections",
                ))
            }
        }
    }
    if out.is_empty() {
        return Err(CommandError::invalid_argument(
            "choose at least one category",
        ));
    }
    Ok(out)
}

fn intersect(a: &[String], b: &[String]) -> Vec<String> {
    a.iter().filter(|c| b.contains(c)).cloned().collect()
}

impl DeviceSyncService {
    pub fn new(
        store: Arc<Store>,
        peers: Arc<dyn PeerDirectory>,
        secrets: Arc<dyn SecretStore>,
        connections: Arc<dyn ConnectionsHost>,
        name: impl Into<String>,
        hub: bool,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            peers,
            secrets,
            connections,
            name: name.into(),
            hub,
            minter: std::sync::OnceLock::new(),
            inner: Mutex::new(Inner::default()),
            gate: tokio::sync::Mutex::new(()),
        })
    }

    /// Let this device vouch new members into the group (headless servers).
    pub fn set_token_minter(&self, minter: Arc<dyn TokenMinter>) {
        let _ = self.minter.set(minter);
    }

    pub fn device_id(&self) -> Result<String, CommandError> {
        self.store.sync_device_id().map_err(fail)
    }

    fn keys(&self) -> Result<SyncKeys, CommandError> {
        if let Some(keys) = self
            .secrets
            .get("device-sync-key")
            .and_then(|s| SyncKeys::from_hex(&s))
        {
            return Ok(keys);
        }
        let keys = SyncKeys::generate().map_err(fail)?;
        self.secrets
            .set("device-sync-key", &keys.secret_hex())
            .map_err(fail)?;
        Ok(keys)
    }

    fn link(&self, peer_id: &str) -> Result<SyncPeer, CommandError> {
        self.store
            .sync_peer(peer_id)
            .map_err(fail)?
            .filter(|p| p.state == "active")
            .ok_or_else(|| fail("device sync link is not active"))
    }

    /// Providers other devices may seal for this one. A normal device takes
    /// all of them; a hub is relay-only unless the owner opted a connection in.
    fn connection_providers(&self) -> Option<Vec<String>> {
        let stored: Option<Vec<String>> = self
            .store
            .sync_meta("connection_providers")
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str(&s).ok());
        match (stored, self.hub) {
            (Some(list), _) => Some(list),
            (None, true) => Some(Vec::new()),
            (None, false) => None, // all
        }
    }

    fn receives_connections(&self) -> bool {
        self.connection_providers().map_or(true, |l| !l.is_empty())
    }

    /// Let this device itself use these connections (hubs only relay by default).
    pub fn use_connections(&self, providers: Vec<String>) -> Result<Value, CommandError> {
        self.store
            .sync_set_meta(
                "connection_providers",
                &serde_json::to_string(&providers).map_err(|e| fail(e.to_string()))?,
            )
            .map_err(fail)?;
        self.publish_device()?;
        Ok(json!({"providers": providers}))
    }

    /// Remove a device from the group: its sync stops everywhere and nothing
    /// is sealed for it any more. Nothing is deleted on the device itself.
    pub async fn remove_device(&self, who: &str) -> Result<Value, CommandError> {
        let devices = self.store.sync_records_of_kind(KIND_DEVICE).map_err(fail)?;
        let id = devices
            .iter()
            .find(|(k, _, p)| {
                k == who
                    || p["name"]
                        .as_str()
                        .is_some_and(|n| n.eq_ignore_ascii_case(who))
            })
            .map(|(k, _, _)| k.clone())
            .ok_or_else(|| {
                CommandError::new(ErrorCode::NotFound, "no device by that name in the group")
            })?;
        if id == self.device_id()? {
            return Err(CommandError::invalid_argument(
                "use stop on the other devices to leave the group",
            ));
        }
        self.store
            .sync_delete_local(KIND_DEVICE, &id)
            .map_err(fail)?;
        for (key, _, _) in self.store.sync_records_of_kind(KIND_SEALED).map_err(fail)? {
            if key.ends_with(&format!("/{id}")) {
                self.store
                    .sync_delete_local(KIND_SEALED, &key)
                    .map_err(fail)?;
            }
        }
        self.store.sync_peer_stop(&id).map_err(fail)?;
        self.apply_removals();
        let _ = self.sync_now(None).await;
        Ok(json!({"state": "removed", "deviceId": id}))
    }

    /// Stop links to devices the group has removed.
    fn apply_removals(&self) {
        if let Ok(peers) = self.store.sync_peers() {
            for p in peers.into_iter().filter(|p| p.state == "active") {
                if self.store.sync_device_removed(&p.peer_id).unwrap_or(false) {
                    let _ = self.store.sync_peer_stop(&p.peer_id);
                }
            }
        }
    }

    pub fn restore(&self, kind: &str, key: &str) -> Result<Value, CommandError> {
        self.store.sync_restore(kind, key).map_err(fail)?;
        Ok(json!({"restored": true, "kind": kind, "key": key}))
    }

    // ------------------------------------------------------------ peer side

    /// Handle one message from a peer (`device_sync_peer`).
    pub async fn handle_peer(&self, args: Value) -> Result<Value, CommandError> {
        let caller = CALLER
            .try_with(|c| c.clone())
            .map_err(|_| denied("device_sync_peer is only available to paired devices"))?;
        if !caller.owner {
            return Err(denied("device sync needs an owner-tier paired device"));
        }
        let op = args["op"].as_str().unwrap_or_default().to_owned();
        match op.as_str() {
            "hello" => Ok(json!({
                "deviceId": self.device_id()?, "name": self.name, "protocol": PROTOCOL, "hub": self.hub,
                "groupId": self.store.sync_group_id_if_any().map_err(fail)?,
            })),
            "request" => self.peer_request(&caller, &args),
            "confirm" => self.peer_confirm(&caller, &args),
            "exchange" => self.peer_exchange(&caller, &args).await,
            "hubs" => self.peer_hubs(&caller, &args).await,
            "admit" => self.peer_admit(&caller, &args),
            "receive_hub" => self.peer_receive_hub(&caller, &args).await,
            "unlink" => {
                let id = args["deviceId"].as_str().unwrap_or_default();
                self.require_link_owner(&caller, id)?;
                self.store.sync_peer_stop(id).map_err(fail)?;
                Ok(json!({"ok": true}))
            }
            _ => Err(CommandError::invalid_argument(
                "unknown device sync operation",
            )),
        }
    }

    /// The peer id of the active link this caller's token is bound to.
    fn caller_link(&self, caller: &Caller) -> Result<SyncPeer, CommandError> {
        for p in self.store.sync_peers().map_err(fail)? {
            if p.state == "active"
                && self
                    .store
                    .sync_meta(&format!("link:{}", p.peer_id))
                    .map_err(fail)?
                    .as_deref()
                    == Some(caller.device_id.as_str())
            {
                return Ok(p);
            }
        }
        Err(denied("this device is not linked to any sync peer here"))
    }

    fn admission_ok(&self, peer_id: &str, token_device: &str) -> Result<bool, CommandError> {
        let Some(grant) = self
            .store
            .sync_meta(&format!("admit:{peer_id}"))
            .map_err(fail)?
        else {
            return Ok(false);
        };
        let (id, expires) = grant.split_once('|').unwrap_or((&grant, "0"));
        let now = chrono::Utc::now().timestamp();
        Ok(id == token_device && expires.parse::<i64>().unwrap_or(0) > now)
    }

    /// Hub side: a linked member vouches for a new member and gets a token for it.
    fn peer_admit(&self, caller: &Caller, a: &Value) -> Result<Value, CommandError> {
        self.caller_link(caller)?;
        let minter = self
            .minter
            .get()
            .ok_or_else(|| fail("this device cannot admit new members"))?;
        let id = a["deviceId"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 64)
            .ok_or_else(|| CommandError::invalid_argument("invalid device"))?;
        if self.store.sync_device_removed(id).map_err(fail)? {
            return Err(denied("that device was removed from this group"));
        }
        let name: String = a["name"]
            .as_str()
            .unwrap_or("Device")
            .chars()
            .take(60)
            .collect();
        let (token_id, token) = minter.mint_owner(&format!("Sync: {name}")).map_err(fail)?;
        let expires = chrono::Utc::now().timestamp() + 600;
        self.store
            .sync_set_meta(&format!("admit:{id}"), &format!("{token_id}|{expires}"))
            .map_err(fail)?;
        Ok(json!({"hubId": self.device_id()?, "hubName": self.name, "token": token}))
    }

    /// Member side: hubs this device could hand to a new member, minted now.
    async fn peer_hubs(&self, caller: &Caller, a: &Value) -> Result<Value, CommandError> {
        let link = self.caller_link(caller)?;
        let new_id = link.peer_id.clone();
        let new_name = link.name.clone();
        let have: Vec<String> = serde_json::from_value(a["have"].clone()).unwrap_or_default();
        let mut grants = Vec::new();
        for (hub, dir_id, name) in self.hub_links()? {
            if have.contains(&hub) || hub == new_id {
                continue;
            }
            let Some(conn) = self.peers.connection(&dir_id) else {
                continue;
            };
            let client = RemoteClient::new(&conn).map_err(remote_error)?;
            let Ok(reply) = client
                .call_tool(
                    "device_sync_peer",
                    json!({"op":"admit","deviceId": new_id,"name": new_name}),
                )
                .await
            else {
                continue;
            };
            grants.push(
                json!({"hubId": hub, "hubName": name, "address": conn.address,
                "fingerprint": conn.fingerprint.map(|f| f.to_string()), "token": reply["token"]}),
            );
        }
        let mine: Vec<String> = self.hub_links()?.into_iter().map(|(id, _, _)| id).collect();
        Ok(json!({"grants": grants, "have": mine}))
    }

    /// A hub this device holds an initiator link to: `(hub id, directory id, name)`.
    fn hub_links(&self) -> Result<Vec<(String, String, String)>, CommandError> {
        let mut out = Vec::new();
        for p in self.store.sync_peers().map_err(fail)? {
            if p.state != "active" || p.role != "initiator" {
                continue;
            }
            let hub = self
                .store
                .sync_record(KIND_DEVICE, &p.peer_id)
                .map_err(fail)?
                .is_some_and(|(_, v)| v["hub"].as_bool() == Some(true));
            let dir = self
                .store
                .sync_meta(&format!("peer_ref:{}", p.peer_id))
                .map_err(fail)?;
            if let (true, Some(dir)) = (hub, dir) {
                out.push((p.peer_id.clone(), dir, p.name.clone()));
            }
        }
        Ok(out)
    }

    /// Member side: take a hub grant offered by a linked member and join it.
    async fn peer_receive_hub(&self, caller: &Caller, a: &Value) -> Result<Value, CommandError> {
        let link = self.caller_link(caller)?;
        self.join_grant(a, &link.categories).await?;
        Ok(json!({"ok": true}))
    }

    /// Join a hub with a grant (address, pin, minted token) without a code.
    async fn join_grant(&self, grant: &Value, categories: &[String]) -> Result<(), CommandError> {
        let address = burrata_remote::pairing::normalize_address(
            grant["address"].as_str().unwrap_or_default(),
        )
        .map_err(fail)?;
        let token = grant["token"]
            .as_str()
            .filter(|t| !t.is_empty())
            .ok_or_else(|| fail("bad grant"))?;
        let hub_name = grant["hubName"].as_str().unwrap_or("Hub").to_owned();
        let dir_id = self
            .peers
            .add(&hub_name, &address, grant["fingerprint"].as_str(), token)
            .map_err(fail)?;
        let client = self.dial(&dir_id)?;
        let hello = client
            .call_tool("device_sync_peer", json!({"op":"hello"}))
            .await
            .map_err(remote_error)?;
        let hub_id = hello["deviceId"]
            .as_str()
            .ok_or_else(|| fail("bad reply"))?
            .to_owned();
        if grant["hubId"].as_str().is_some_and(|g| g != hub_id) {
            return Err(fail("the hub is not the device that was offered"));
        }
        let nonce = hex(&ring_random::<16>()?);
        client
            .call_tool(
                "device_sync_peer",
                json!({"op":"request","deviceId": self.device_id()?,"name": self.name,
                    "categories": categories,"nonce": nonce,
                    "groupId": self.store.sync_group_id_if_any().map_err(fail)?}),
            )
            .await
            .map_err(remote_error)?;
        let reply = client
            .call_tool(
                "device_sync_peer",
                json!({"op":"confirm","deviceId": self.device_id()?,"proof":"admitted"}),
            )
            .await
            .map_err(remote_error)?;
        let agreed: Vec<String> = serde_json::from_value(reply["categories"].clone())
            .unwrap_or_else(|_| categories.to_vec());
        self.store
            .sync_peer_activate(&hub_id, &hub_name, &agreed, "initiator")
            .map_err(fail)?;
        self.store
            .sync_set_meta(&format!("peer_ref:{hub_id}"), &dir_id)
            .map_err(fail)?;
        self.sync_now(Some(&hub_id)).await?;
        Ok(())
    }

    /// After a new member link: swap hubs both ways so every member can reach
    /// every hub of the group, whichever member it joined through.
    async fn bring_hubs(&self, member_id: &str, dir_id: &str, categories: &[String]) {
        let _ = self.try_bring_hubs(member_id, dir_id, categories).await;
    }

    async fn try_bring_hubs(
        &self,
        member_id: &str,
        dir_id: &str,
        categories: &[String],
    ) -> Result<(), CommandError> {
        let client = self.dial(dir_id)?;
        let mine = self.hub_links()?;
        if self
            .store
            .sync_record(KIND_DEVICE, member_id)
            .map_err(fail)?
            .is_some_and(|(_, v)| v["hub"].as_bool() == Some(true))
        {
            return Ok(());
        }
        let have: Vec<String> = mine.iter().map(|(id, _, _)| id.clone()).collect();
        let reply = client
            .call_tool("device_sync_peer", json!({"op":"hubs","have": have}))
            .await
            .map_err(remote_error)?;
        for grant in reply["grants"].as_array().cloned().unwrap_or_default() {
            let _ = self.join_grant(&grant, categories).await;
        }
        let theirs: Vec<String> = serde_json::from_value(reply["have"].clone()).unwrap_or_default();
        let member_name = self
            .store
            .sync_peer(member_id)
            .map_err(fail)?
            .map(|p| p.name)
            .unwrap_or_default();
        for (hub, hub_dir, _) in mine {
            if theirs.contains(&hub) {
                continue;
            }
            let Some(conn) = self.peers.connection(&hub_dir) else {
                continue;
            };
            let hub_client = RemoteClient::new(&conn).map_err(remote_error)?;
            let Ok(grant) = hub_client
                .call_tool(
                    "device_sync_peer",
                    json!({"op":"admit","deviceId": member_id,"name": member_name}),
                )
                .await
            else {
                continue;
            };
            let mut grant = grant;
            grant["address"] = json!(conn.address);
            grant["fingerprint"] = json!(conn.fingerprint.map(|f| f.to_string()));
            let _ = client
                .call_tool("device_sync_peer", json!({"op":"receive_hub", "hubId": grant["hubId"], "hubName": grant["hubName"],
                    "address": grant["address"], "fingerprint": grant["fingerprint"], "token": grant["token"]}))
                .await;
        }
        Ok(())
    }

    fn require_link_owner(&self, caller: &Caller, peer_id: &str) -> Result<(), CommandError> {
        let bound = self
            .store
            .sync_meta(&format!("link:{peer_id}"))
            .map_err(fail)?;
        if bound.as_deref() != Some(caller.device_id.as_str()) {
            return Err(denied("this device is not linked to that sync peer"));
        }
        Ok(())
    }

    fn peer_request(&self, caller: &Caller, a: &Value) -> Result<Value, CommandError> {
        let peer_id = a["deviceId"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 64);
        let nonce = a["nonce"]
            .as_str()
            .filter(|s| s.len() >= 16 && s.len() <= 128);
        let (Some(peer_id), Some(nonce)) = (peer_id, nonce) else {
            return Err(CommandError::invalid_argument("invalid request"));
        };
        let categories = clean_categories(&a["categories"])?;
        if self.store.sync_device_removed(peer_id).map_err(fail)? {
            return Err(denied("that device was removed from this group"));
        }
        if let (Some(theirs), Some(ours)) = (
            a["groupId"].as_str(),
            self.store.sync_group_id_if_any().map_err(fail)?,
        ) {
            if theirs != ours {
                return Err(fail(
                    "that device already belongs to another sync group; remove it there first",
                ));
            }
        }
        let name: String = a["name"]
            .as_str()
            .unwrap_or("Another device")
            .chars()
            .take(80)
            .collect();
        let code = {
            let bytes = seal::unhex(&hex(&ring_random::<4>()?)).unwrap_or_default();
            let n = u32::from_be_bytes(bytes.try_into().unwrap_or([0; 4])) % 1_000_000;
            format!("{n:06}")
        };
        // A member already linked here vouched for this device (see `admit`).
        let admitted = self.admission_ok(peer_id, &caller.device_id)?;
        let mut inner = self.inner.lock().map_err(|_| fail("busy"))?;
        inner.incoming.insert(
            peer_id.to_owned(),
            Incoming {
                peer_id: peer_id.to_owned(),
                name,
                token_device: caller.device_id.clone(),
                categories,
                nonce: nonce.to_owned(),
                group: a["groupId"].as_str().map(str::to_owned),
                narrowed: None,
                code,
                expires: Instant::now() + CODE_TTL,
                accepted: admitted,
                admitted,
                attempts: 0,
            },
        );
        Ok(json!({"state": "pending"}))
    }

    fn peer_confirm(&self, caller: &Caller, a: &Value) -> Result<Value, CommandError> {
        let id = a["deviceId"].as_str().unwrap_or_default().to_owned();
        let presented = a["proof"].as_str().unwrap_or_default().to_owned();
        let mut inner = self.inner.lock().map_err(|_| fail("busy"))?;
        let Some(req) = inner.incoming.get_mut(&id) else {
            return Err(fail("no sync request from that device"));
        };
        if req.token_device != caller.device_id {
            return Err(denied("this request was made by another device"));
        }
        if req.expires < Instant::now() || req.attempts >= MAX_ATTEMPTS {
            inner.incoming.remove(&id);
            return Err(fail("the confirmation code expired; start again"));
        }
        if !req.accepted {
            return Err(fail("waiting for the other device to accept"));
        }
        req.attempts += 1;
        let vouched = req.admitted && presented == "admitted";
        if !vouched && !proof_ok(&req.nonce, &req.code, &presented) {
            return Err(fail("that code is wrong"));
        }
        let req = inner.incoming.remove(&id).expect("present");
        drop(inner);
        // Joining adds the device to this one's group (or founds it).
        let group = match (&req.group, self.store.sync_group_id_if_any().map_err(fail)?) {
            (_, Some(ours)) => ours,
            (Some(theirs), None) => {
                self.store.sync_adopt_group(theirs).map_err(fail)?;
                theirs.clone()
            }
            (None, None) => self.store.sync_group_id().map_err(fail)?,
        };
        let categories = match &req.narrowed {
            Some(n) => intersect(&req.categories, n),
            None => req.categories.clone(),
        };
        self.store
            .sync_peer_activate(&req.peer_id, &req.name, &categories, "responder")
            .map_err(fail)?;
        self.store
            .sync_set_meta(&format!("link:{}", req.peer_id), &req.token_device)
            .map_err(fail)?;
        Ok(
            json!({"ok": true, "name": self.name, "deviceId": self.device_id()?, "categories": categories, "groupId": group}),
        )
    }

    async fn peer_exchange(&self, caller: &Caller, a: &Value) -> Result<Value, CommandError> {
        let id = a["from"].as_str().unwrap_or_default().to_owned();
        self.require_link_owner(caller, &id)?;
        if self.store.sync_device_removed(&id).map_err(fail)? {
            self.store.sync_peer_stop(&id).map_err(fail)?;
            return Err(fail(
                "device sync link is not active: this device was removed from the group",
            ));
        }
        let link = self.link(&id)?;
        let ops: Vec<burrata_store::storage::device_sync::SyncOp> =
            serde_json::from_value(a["ops"].clone())
                .map_err(|_| CommandError::invalid_argument("bad ops"))?;
        if ops.len() > BATCH * 2 {
            return Err(CommandError::invalid_argument("too many ops"));
        }
        let peer_vv: BTreeMap<String, String> =
            serde_json::from_value(a["vv"].clone()).unwrap_or_default();
        let _gate = self.gate.lock().await;
        let outcome = self
            .store
            .sync_apply(&ops, &link.categories)
            .map_err(fail)?;
        self.store
            .sync_peer_progress(&id, Some(&peer_vv), outcome.conflicts as i64, None)
            .map_err(fail)?;
        let _ = self.publish_device();
        self.store.sync_collect().map_err(fail)?;
        let (out, more) = self
            .store
            .sync_ops_for(&peer_vv, &link.categories, BATCH)
            .map_err(fail)?;
        Ok(json!({"vv": self.store.sync_vv().map_err(fail)?, "ops": out, "more": more}))
    }

    // -------------------------------------------------------- initiator side

    fn dial(&self, directory_id: &str) -> Result<RemoteClient, CommandError> {
        let connection = self
            .peers
            .connection(directory_id)
            .ok_or_else(|| fail("that device is not paired with this one"))?;
        RemoteClient::new(&connection).map_err(remote_error)
    }

    fn resolve_directory(&self, peer: &str) -> Result<DirPeer, CommandError> {
        let list = self.peers.list();
        list.iter()
            .find(|p| p.id == peer || p.name.eq_ignore_ascii_case(peer))
            .cloned()
            .ok_or_else(|| CommandError::new(ErrorCode::NotFound, "no paired device by that name"))
    }

    /// The paired devices this one could sync with, with hub hints.
    pub async fn candidates(&self) -> Vec<Value> {
        let mut out = Vec::new();
        for p in self.peers.list() {
            let hello = match self.dial(&p.id) {
                Ok(client) => client
                    .call_tool("device_sync_peer", json!({"op":"hello"}))
                    .await
                    .ok(),
                Err(_) => None,
            };
            out.push(json!({
                "peer": p.id, "name": p.name,
                "reachable": hello.is_some(),
                "hub": hello.as_ref().is_some_and(|h| h["hub"].as_bool() == Some(true)),
            }));
        }
        out
    }

    /// Redeem a pairing code shown by another device and keep the owner-tier
    /// connection (the same path on every host). The token goes straight to the
    /// platform secret store.
    pub async fn pair_peer(
        &self,
        addresses: &[String],
        code: &str,
        fingerprint: Option<&str>,
    ) -> Result<Value, String> {
        let code = burrata_remote::pairing::normalize_code(code)?;
        let fingerprint = fingerprint
            .map(burrata_remote::Fingerprint::parse)
            .transpose()?;
        let mut last = "Enter the other device's address.".to_owned();
        for address in addresses {
            let address = burrata_remote::pairing::normalize_address(address)?;
            match burrata_remote::RemoteClient::pair(&address, fingerprint, &code, &self.name).await
            {
                Ok(device) => {
                    let id = self.peers.add(
                        &device.name,
                        &address,
                        fingerprint.map(|f| f.to_string()).as_deref(),
                        &device.token,
                    )?;
                    return Ok(json!({"peer": id, "name": device.name, "tier": device.tier}));
                }
                Err(error) => last = error.to_string(),
            }
        }
        Err(last)
    }

    pub async fn start(
        &self,
        peer: &str,
        categories: Vec<String>,
        dry_run: bool,
    ) -> Result<Value, CommandError> {
        let dir = self.resolve_directory(peer)?;
        let client = self.dial(&dir.id)?;
        let hello = client
            .call_tool("device_sync_peer", json!({"op":"hello"}))
            .await
            .map_err(remote_error)?;
        if hello["protocol"].as_u64() != Some(PROTOCOL as u64) {
            return Err(fail(
                "the other device runs an incompatible sync version; update it",
            ));
        }
        let peer_id = hello["deviceId"]
            .as_str()
            .ok_or_else(|| fail("bad reply"))?
            .to_owned();
        let hub = hello["hub"].as_bool() == Some(true);
        if let (Some(theirs), Some(ours)) = (
            hello["groupId"].as_str(),
            self.store.sync_group_id_if_any().map_err(fail)?,
        ) {
            if theirs != ours {
                return Err(fail(
                    "that device already belongs to another sync group; remove it there first",
                ));
            }
        }
        if peer_id == self.device_id()? {
            return Err(CommandError::invalid_argument("that is this device"));
        }
        if dry_run {
            self.store.sync_collect().map_err(fail)?;
            let (ops, _) = self
                .store
                .sync_ops_for(&BTreeMap::new(), &categories, usize::MAX / 2)
                .map_err(fail)?;
            return Ok(
                json!({"dryRun": true, "peer": hello["name"], "peerId": peer_id, "hub": hub,
                "categories": categories, "records": ops.len()}),
            );
        }
        let nonce = hex(&ring_random::<16>()?);
        client
            .call_tool(
                "device_sync_peer",
                json!({"op":"request","deviceId": self.device_id()?,"name": self.name,"categories": categories,"nonce": nonce,
                    "groupId": self.store.sync_group_id_if_any().map_err(fail)?}),
            )
            .await
            .map_err(remote_error)?;
        let name = hello["name"].as_str().unwrap_or(&dir.name).to_owned();
        self.inner
            .lock()
            .map_err(|_| fail("busy"))?
            .outgoing
            .insert(
                peer_id.clone(),
                Outgoing {
                    directory_id: dir.id,
                    peer_id: peer_id.clone(),
                    name,
                    categories,
                    nonce,
                    hub,
                },
            );
        Ok(
            json!({"state": "awaiting-code", "peerId": peer_id, "hub": hub,
            "next": "Accept the request on the other device, then enter the code it shows here."}),
        )
    }

    pub async fn confirm(&self, peer: &str, code: &str) -> Result<Value, CommandError> {
        let out = {
            let inner = self.inner.lock().map_err(|_| fail("busy"))?;
            inner
                .outgoing
                .values()
                .find(|o| o.peer_id == peer || o.name.eq_ignore_ascii_case(peer))
                .map(|o| {
                    (
                        o.directory_id.clone(),
                        o.peer_id.clone(),
                        o.name.clone(),
                        o.categories.clone(),
                        o.nonce.clone(),
                    )
                })
        };
        let Some((dir_id, peer_id, name, categories, nonce)) = out else {
            return Err(fail("no sync request is waiting for a code"));
        };
        let client = self.dial(&dir_id)?;
        let reply = client
            .call_tool(
                "device_sync_peer",
                json!({"op":"confirm","deviceId": self.device_id()?,"proof": proof(&nonce, code.trim())}),
            )
            .await
            .map_err(remote_error)?;
        let agreed: Vec<String> =
            serde_json::from_value(reply["categories"].clone()).unwrap_or(categories);
        if let Some(group) = reply["groupId"].as_str() {
            self.store.sync_adopt_group(group).map_err(fail)?;
        }
        self.store
            .sync_peer_activate(&peer_id, &name, &agreed, "initiator")
            .map_err(fail)?;
        self.store
            .sync_set_meta(&format!("peer_ref:{peer_id}"), &dir_id)
            .map_err(fail)?;
        if let Ok(mut inner) = self.inner.lock() {
            inner.outgoing.remove(&peer_id);
        }
        self.sync_now(Some(&peer_id)).await?;
        self.bring_hubs(&peer_id, &dir_id, &agreed).await;
        Ok(json!({"state": "active", "peerId": peer_id, "categories": agreed}))
    }

    pub fn accept(
        &self,
        peer: Option<&str>,
        accept: bool,
        narrowed: Option<Vec<String>>,
    ) -> Result<Value, CommandError> {
        let mut inner = self.inner.lock().map_err(|_| fail("busy"))?;
        let key = match peer {
            Some(p) => inner
                .incoming
                .iter()
                .find(|(k, v)| *k == p || v.name.eq_ignore_ascii_case(p))
                .map(|(k, _)| k.clone()),
            None if inner.incoming.len() == 1 => inner.incoming.keys().next().cloned(),
            None => None,
        };
        let Some(key) = key else {
            return Err(fail("no matching sync request"));
        };
        if !accept {
            inner.incoming.remove(&key);
            return Ok(json!({"state": "declined"}));
        }
        let req = inner.incoming.get_mut(&key).expect("present");
        req.accepted = true;
        req.narrowed = narrowed;
        Ok(json!({"state": "accepted", "next": "Tell the other device the code shown here."}))
    }

    /// Exchange with one peer (or every active initiator link) now.
    pub async fn sync_now(&self, peer: Option<&str>) -> Result<Value, CommandError> {
        let peers = self.store.sync_peers().map_err(fail)?;
        let mut reports = Vec::new();
        for p in peers
            .into_iter()
            .filter(|p| p.state == "active" && p.role == "initiator")
        {
            if peer.is_some_and(|w| w != p.peer_id && !w.eq_ignore_ascii_case(&p.name)) {
                continue;
            }
            let result = self.exchange_with(&p).await;
            let error = result.as_ref().err().map(|e| e.message.clone());
            if let Some(message) = &error {
                if message.contains("link is not active") {
                    self.store.sync_peer_stop(&p.peer_id).map_err(fail)?;
                }
                self.store
                    .sync_peer_progress(&p.peer_id, None, 0, Some(message))
                    .map_err(fail)?;
            }
            reports.push(json!({"peerId": p.peer_id, "ok": error.is_none(), "error": error}));
        }
        self.after_exchange().await;
        Ok(json!({"peers": reports}))
    }

    async fn exchange_with(&self, link: &SyncPeer) -> Result<(), CommandError> {
        let dir_id = self
            .store
            .sync_meta(&format!("peer_ref:{}", link.peer_id))
            .map_err(fail)?
            .ok_or_else(|| fail("no connection for this peer"))?;
        let client = self.dial(&dir_id)?;
        let me = self.device_id()?;
        let mut peer_vv = link.vv.clone();
        for _ in 0..200 {
            // The gate is held only around local store work, never across the
            // network, so two devices linked both ways cannot deadlock.
            let (ops, more_out, our_vv) = {
                let _gate = self.gate.lock().await;
                self.store.sync_collect().map_err(fail)?;
                let (ops, more) = self
                    .store
                    .sync_ops_for(&peer_vv, &link.categories, BATCH)
                    .map_err(fail)?;
                (ops, more, self.store.sync_vv().map_err(fail)?)
            };
            let reply = client
                .call_tool(
                    "device_sync_peer",
                    json!({"op":"exchange","from": me,"vv": our_vv,"ops": ops}),
                )
                .await
                .map_err(remote_error)?;
            let incoming: Vec<burrata_store::storage::device_sync::SyncOp> =
                serde_json::from_value(reply["ops"].clone()).map_err(|_| fail("bad reply"))?;
            let outcome = {
                let _gate = self.gate.lock().await;
                self.store
                    .sync_apply(&incoming, &link.categories)
                    .map_err(fail)?
            };
            peer_vv = serde_json::from_value(reply["vv"].clone()).unwrap_or_default();
            self.store
                .sync_peer_progress(
                    &link.peer_id,
                    Some(&peer_vv),
                    outcome.conflicts as i64,
                    None,
                )
                .map_err(fail)?;
            if !more_out && reply["more"].as_bool() != Some(true) {
                break;
            }
        }
        Ok(())
    }

    /// Publish this device, seal secrets for new devices, open ones sealed for
    /// this device, and drop acknowledged tombstones.
    async fn after_exchange(&self) {
        self.apply_removals();
        let _ = self.publish_device();
        let _ = self.reseal(false).await;
        let _ = self.receive_sealed().await;
        let _ = self.store.sync_compact();
    }

    fn publish_device(&self) -> Result<(), CommandError> {
        let keys = self.keys()?;
        self.store
            .sync_put_local(
                KIND_DEVICE,
                &self.device_id()?,
                &json!({"name": self.name, "pubkey": keys.public_hex(), "hub": self.hub,
                        "receivesConnections": self.receives_connections(),
                        "connectionProviders": self.connection_providers(),
                        "groupId": self.store.sync_group_id_if_any().map_err(fail)?}),
            )
            .map_err(fail)?;
        Ok(())
    }

    fn connection_links_exist(&self) -> bool {
        self.store
            .sync_peers()
            .map(|p| {
                p.iter().any(|p| {
                    p.state == "active" && p.categories.iter().any(|c| c == CATEGORY_CONNECTIONS)
                })
            })
            .unwrap_or(false)
    }

    /// Seal this device's connection secrets for every known device that
    /// receives connections and has no sealed copy yet (or `force`).
    pub async fn reseal(&self, force: bool) -> Result<usize, CommandError> {
        if !self.connection_links_exist() {
            return Ok(0);
        }
        let me = self.device_id()?;
        let items = self.connections.export().await;
        if items.is_empty() {
            return Ok(0);
        }
        let mut sealed = 0;
        for (device, _, payload) in self.store.sync_records_of_kind(KIND_DEVICE).map_err(fail)? {
            if device == me || payload["receivesConnections"].as_bool() != Some(true) {
                continue;
            }
            let allowed: Option<Vec<String>> =
                serde_json::from_value(payload["connectionProviders"].clone()).ok();
            let Some(pubkey) = payload["pubkey"].as_str() else {
                continue;
            };
            for item in &items {
                if item.provider == "youtube" {
                    continue; // never copied
                }
                if allowed
                    .as_ref()
                    .is_some_and(|l| !l.contains(&item.provider))
                {
                    continue; // a hub only holds what its owner opted in
                }
                let key = format!("{}/{device}", item.provider);
                let have = self.store.sync_record(KIND_SEALED, &key).map_err(fail)?;
                if have.is_some() && !force {
                    continue;
                }
                let aad = format!("{me}>{device}|{}", item.provider);
                let body = seal::seal(&item.to_plain_json(), pubkey, &aad).map_err(fail)?;
                self.store
                    .sync_put_local(
                        KIND_SEALED,
                        &key,
                        &json!({"from": me, "provider": item.provider, "sealed": body, "forced": force}),
                    )
                    .map_err(fail)?;
                sealed += 1;
            }
        }
        Ok(sealed)
    }

    /// Open secrets sealed for this device and hand them to the connection host.
    pub async fn receive_sealed(&self) -> Result<usize, CommandError> {
        if !self.receives_connections() {
            return Ok(0);
        }
        let me = self.device_id()?;
        let keys = self.keys()?;
        let mut applied = 0;
        for (key, hlc, payload) in self.store.sync_records_of_kind(KIND_SEALED).map_err(fail)? {
            if !key.ends_with(&format!("/{me}")) {
                continue;
            }
            let marker = format!("sealed-applied:{key}");
            if self.store.sync_meta(&marker).map_err(fail)?.as_deref() == Some(hlc.as_str()) {
                continue;
            }
            let provider = payload["provider"].as_str().unwrap_or_default().to_owned();
            let from = payload["from"].as_str().unwrap_or_default();
            let outcome = match keys
                .open(&payload["sealed"], &format!("{from}>{me}|{provider}"))
                .and_then(|plain| ConnItem::from_plain_json(&plain))
            {
                Ok(item) => {
                    self.connections
                        .import(item, &self.name, payload["forced"].as_bool() == Some(true))
                        .await
                }
                Err(_) => "unreadable".to_owned(),
            };
            self.store.sync_set_meta(&marker, &hlc).map_err(fail)?;
            if let Ok(mut inner) = self.inner.lock() {
                inner.outcomes.insert(provider, outcome);
            }
            applied += 1;
        }
        Ok(applied)
    }

    /// Test seam: try to open the sealed record `key` with this device's key.
    pub fn can_open_sealed(&self, key: &str) -> bool {
        let Ok(Some((_, payload))) = self.store.sync_record(KIND_SEALED, key) else {
            return false;
        };
        let (Ok(keys), Ok(me)) = (self.keys(), self.device_id()) else {
            return false;
        };
        let provider = payload["provider"].as_str().unwrap_or_default();
        let from = payload["from"].as_str().unwrap_or_default();
        keys.open(&payload["sealed"], &format!("{from}>{me}|{provider}"))
            .is_ok()
    }

    pub async fn stop(&self, peer: &str) -> Result<Value, CommandError> {
        let link = self
            .store
            .sync_peers()
            .map_err(fail)?
            .into_iter()
            .find(|p| p.peer_id == peer || p.name.eq_ignore_ascii_case(peer))
            .ok_or_else(|| {
                CommandError::new(ErrorCode::NotFound, "no sync link with that device")
            })?;
        self.store.sync_peer_stop(&link.peer_id).map_err(fail)?;
        if let Ok(Some(dir)) = self.store.sync_meta(&format!("peer_ref:{}", link.peer_id)) {
            if let Ok(client) = self.dial(&dir) {
                let _ = client
                    .call_tool(
                        "device_sync_peer",
                        json!({"op":"unlink","deviceId": self.device_id()?}),
                    )
                    .await;
            }
        }
        Ok(json!({"state": "stopped", "peerId": link.peer_id, "deleted": 0}))
    }

    /// Status for `get_device_sync_status`. Never carries secrets.
    pub fn status(&self) -> Result<Value, CommandError> {
        let inner = self.inner.lock().map_err(|_| fail("busy"))?;
        let devices: BTreeMap<String, Value> = self
            .store
            .sync_records_of_kind(KIND_DEVICE)
            .map_err(fail)?
            .into_iter()
            .map(|(k, _, p)| (k, p))
            .collect();
        let hubs: Vec<String> = self
            .store
            .sync_peers()
            .map_err(fail)?
            .iter()
            .filter(|p| {
                p.state == "active" && devices.get(&p.peer_id).is_some_and(|d| d["hub"] == true)
            })
            .map(|p| p.name.clone())
            .collect();
        let mut peers = Vec::new();
        for p in self.store.sync_peers().map_err(fail)? {
            let hub = devices.get(&p.peer_id).is_some_and(|d| d["hub"] == true);
            let state = match (p.state.as_str(), &p.last_error) {
                ("active", Some(_)) => "offline",
                (s, _) => s,
            };
            peers.push(json!({
                "peerId": p.peer_id, "name": p.name, "state": state, "categories": p.categories,
                "role": p.role, "hub": hub, "lastSyncAt": p.last_sync_at,
                "pendingLocal": self.store.sync_pending_for(&p.peer_id).map_err(fail)?,
                "conflictsResolved": p.conflicts_resolved, "lastError": p.last_error,
            }));
        }
        let known: Vec<Value> = devices
            .iter()
            .map(|(id, d)| json!({"deviceId": id, "name": d["name"], "hub": d["hub"]}))
            .collect();
        Ok(json!({
            "deviceId": self.device_id()?, "name": self.name, "hub": self.hub,
            "peers": peers,
            "knownDevices": known,
            "groupId": self.store.sync_group_id_if_any().map_err(fail)?,
            "trash": self.store.sync_trash().map_err(fail)?,
            "connectionProviders": self.connection_providers(),
            "syncedVia": hubs,
            "receivesConnections": self.receives_connections(),
            "connections": inner.outcomes.iter().map(|(k, v)| json!({"provider": k, "outcome": v})).collect::<Vec<_>>(),
            "incoming": inner.incoming.values().map(|i| json!({
                "peerId": i.peer_id, "name": i.name, "categories": i.categories,
                "accepted": i.accepted,
                "code": i.accepted.then_some(i.code.clone()),
                "expiresInSeconds": i.expires.saturating_duration_since(Instant::now()).as_secs(),
            })).collect::<Vec<_>>(),
            "outgoing": inner.outgoing.values().map(|o| json!({
                "peerId": o.peer_id, "name": o.name, "categories": o.categories, "hub": o.hub, "state": "awaiting-code",
            })).collect::<Vec<_>>(),
        }))
    }

    /// Background loop: periodic exchange on every initiator link.
    pub fn spawn(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let service = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(TICK).await;
                let _ = service.sync_now(None).await;
            }
        })
    }
}

fn ring_random<const N: usize>() -> Result<[u8; N], CommandError> {
    use ring::rand::SecureRandom;
    let mut out = [0u8; N];
    ring::rand::SystemRandom::new()
        .fill(&mut out)
        .map_err(|_| fail("no secure random source"))?;
    Ok(out)
}
