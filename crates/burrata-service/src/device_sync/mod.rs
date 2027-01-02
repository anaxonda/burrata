//! Device sync service (see docs/specs/device-sync.md): link handshake,
//! version-vector exchange over owner-paired connections, hub relay and
//! end-to-end sealed connection secrets.
pub mod connections;
mod relay;
mod revocation;
use revocation::token_of;
mod routes;
pub mod seal;
pub mod session_sign_ins;

#[cfg(all(target_os = "android", debug_assertions))]
use burrata_store::android_sync_io;
#[cfg(all(target_os = "android", debug_assertions))]
pub use burrata_store::android_sync_io::enable_android_sync_io;

use crate::{CommandError, ErrorCode};
use burrata_remote::{Connection, RemoteClient};
use burrata_store::storage::device_sync::{
    ShownChange, SyncOp, SyncPeer, SyncPeerStop, ALL_CATEGORIES, CATEGORY_CONNECTIONS,
    CATEGORY_LIBRARY, KIND_DEVICE, KIND_REMOVAL, KIND_SEALED, LIBRARY_ENABLED,
};
use burrata_store::storage::Store;
use connections::{ConnItem, ConnectionsHost};
use futures_util::{stream, StreamExt};
use ring::hmac;
use seal::{hex, SyncKeys};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// Whether this process accepts connections from other devices: 0 unknown (always, for a server),
/// 1 listening, 2 not. The desktop's sharing switch sets it; a paired device that dials in
/// (a "responder" link here) cannot reach a computer that is not listening.
static LISTENING: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub fn set_listening(listening: bool) {
    LISTENING.store(
        if listening { 1 } else { 2 },
        std::sync::atomic::Ordering::Relaxed,
    );
}

fn not_listening() -> bool {
    LISTENING.load(std::sync::atomic::Ordering::Relaxed) == 2
}

/// Why a link is not moving, in words a person can act on; `None` when nothing blocks it.
/// A responder link only ever receives, so a computer that is not visible on the network is
/// silently unreachable: the state stays "active" with no error, which hid the problem.
fn blocked_reason(
    role: &str,
    state: &str,
    last_error: Option<&str>,
    listening_off: bool,
) -> Option<(&'static str, Option<&'static str>)> {
    if state == "stopped" {
        return None;
    }
    if role == "responder" && listening_off {
        return Some((
            "This computer isn't visible on your network, so the other device can't reach it",
            Some("turnOnSharing"),
        ));
    }
    let _ = last_error;
    None
}

// v4 peers must persist archivedText before acknowledging its delivery.
pub const PROTOCOL: u32 = 4;
const BATCH: usize = 500;
const CODE_TTL: Duration = Duration::from_secs(600);
const MAX_ATTEMPTS: u32 = 5;
const TICK: Duration = Duration::from_secs(30);
/// A link this device waits on (the other device holds the connection) that has not been
/// heard from for this long, with changes pending, is reported as waiting.
const WAITING_FOR_PEER: Duration = Duration::from_secs(15 * 60);

fn last_heard_over(last: &Option<String>, limit: Duration) -> bool {
    match last
        .as_deref()
        .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
    {
        Some(at) => {
            chrono::Utc::now().signed_duration_since(at).num_seconds() > limit.as_secs() as i64
        }
        None => true,
    }
}
/// How long a link counts as syncing after its last batch.
const PROGRESS_IDLE: Duration = Duration::from_secs(10);

/// How often a failed connection import is attempted before it is acknowledged as failed.
const SEALED_IMPORT_ATTEMPTS: u32 = 8;

/// Who is calling `device_sync_peer`; set by the network listener from the
/// authenticated token. Absent for local callers (UI, CLI, loopback).
#[derive(Debug, Clone)]
pub struct Caller {
    pub device_id: String,
    pub name: String,
    /// Non-guest token with owner or sync authorization.
    pub owner: bool,
    /// The token only opens a direct Connections link and cannot introduce hubs.
    pub connections_only: bool,
    /// A person at that device itself: its own browser session or an admin
    /// token minted on it. A remote bearer manage token is not.
    pub local: bool,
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
    /// Why the saved list cannot be read. `list` and `connection` find nothing then,
    /// which does not mean that nothing is paired.
    fn check(&self) -> Result<(), String> {
        Ok(())
    }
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
    /// Keep the new address of a device that proved it is the paired one.
    fn set_address(&self, id: &str, address: &str) -> Result<(), String>;
    /// Forget a device (a grant that did not check out).
    fn remove(&self, id: &str) -> Result<(), String>;
    /// Token ids this device still has to revoke. Kept here, outside the
    /// library: restoring a backup must neither drop nor bring in any.
    fn revocations(&self) -> Result<Vec<String>, String>;
    /// One locked, durable read and change of that list.
    fn update_revocations(&self, change: &dyn Fn(&mut Vec<String>)) -> Result<(), String>;
}

#[derive(Clone, Copy, Default)]
pub struct SyncPermissions {
    pub library: bool,
    pub connections: bool,
}

/// Mints an owner-tier device token on a hub, so a member vouched for by an
/// existing member can join without a pairing code. Headless servers only.
pub trait TokenMinter: Send + Sync {
    /// Revoke a device token (removal of a device, an admission never used).
    fn revoke(&self, token_id: &str) -> Result<(), String>;
    /// `(token id, token)`; the token is returned once and never stored here.
    fn mint_owner(&self, name: &str) -> Result<(String, String), String>;
    /// Current per-peer permission, read from the authoritative token store.
    fn sync_permissions(&self, _token_id: &str) -> SyncPermissions {
        SyncPermissions::default()
    }
    /// Current tier and switches for a live, non-guest sync token. Fail closed.
    fn wait_permissions(&self, _token_id: &str) -> Option<(u8, SyncPermissions)> {
        None
    }
    /// Seconds since this device token was issued (`None` when unknown). A token issued a moment
    /// ago by redeeming a pairing code shows an owner added this device on purpose.
    fn token_age_seconds(&self, _token_id: &str) -> Option<i64> {
        None
    }
}

/// Platform secret storage for the device's sync private key.
pub trait SecretStore: Send + Sync {
    /// `Ok(None)` only when the secret is really missing; a read error is an error.
    fn get(&self, name: &str) -> Result<Option<String>, String>;
    fn set(&self, name: &str, value: &str) -> Result<(), String>;
}

#[derive(Default)]
pub struct MemorySecrets(Mutex<BTreeMap<String, String>>);

impl SecretStore for MemorySecrets {
    fn get(&self, name: &str) -> Result<Option<String>, String> {
        Ok(self
            .0
            .lock()
            .map_err(|_| "poisoned".to_string())?
            .get(name)
            .cloned())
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
    pubkey: String,
    sigkey: String,
    /// Role and sequence the requester proved with its own key.
    hub: bool,
    seq: u64,
    expires: Instant,
    accepted: bool,
    /// Joined through a hub admission (the code step was vouched for by a member).
    admitted: bool,
    /// Other keys or another role are pinned here for this device id.
    identity_changed: bool,
    /// The owner of this device chose to replace them.
    replace_identity: bool,
    attempts: u32,
}

struct Outgoing {
    directory_id: String,
    peer_id: String,
    name: String,
    categories: Vec<String>,
    nonce: String,
    hub: bool,
    seq: u64,
    pubkey: String,
    sigkey: String,
    /// The other device accepted on its own (an own device just paired by its owner).
    admitted: bool,
    /// Other keys or another role are pinned here for this device id.
    identity_changed: bool,
}

#[derive(Default)]
struct Inner {
    route_learning: routes::RouteLearning,
    relocation: routes::Relocation,
    /// Tests only: where to search instead of the local network.
    discovery_targets: Option<Vec<std::net::SocketAddr>>,
    incoming: BTreeMap<String, Incoming>,
    outgoing: BTreeMap<String, Outgoing>,
    /// provider -> outcome, never any secret.
    outcomes: BTreeMap<String, String>,
}

/// What one link has moved during its current sync, shown by the status so a long first sync is visible.
#[derive(Default, Clone)]
struct Progress {
    received: usize,
    sent: usize,
    rounds: u32,
    /// An initiator exchange is running.
    active: bool,
    touched: Option<Instant>,
}

/// How an exchange with one device ended.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Left {
    Nothing,
    /// The page limit was reached with more to come: go on at once.
    More,
    /// More to come, but no page got through any more: wait for the next run.
    Stuck,
}

/// Pages one exchange moves before the other devices get their turn.
const MAX_ROUNDS: usize = 200;
/// So many pages in a row that neither side could take end an exchange.
const MAX_ROUNDS_WITHOUT_PROGRESS: usize = 20;

/// Set while an exchange with this device ended, or broke off, with more to come.
fn incomplete_key(peer: &str) -> String {
    format!("incomplete:{peer}")
}

/// Tells open pages that a sync changed something. The first change is told at once; while
/// more keep coming the gap doubles, so a first sync of many pages causes few reloads.
struct ShownChanges {
    library: Arc<ShownPage>,
    history: Arc<ShownPage>,
}

impl ShownChanges {
    fn new(events: Arc<dyn burrata_core::event_sink::EventSink>) -> Self {
        let page = |name| {
            Arc::new(ShownPage {
                name,
                events: events.clone(),
                state: Mutex::default(),
            })
        };
        Self {
            library: page("automation-library-changed"),
            history: page("play-history-changed"),
        }
    }

    fn note(&self, change: ShownChange) {
        if change.library {
            self.library.note();
        }
        if change.history {
            self.history.note();
        }
    }
}

// A long playlist import must not delay the first history notification.
struct ShownPage {
    name: &'static str,
    events: Arc<dyn burrata_core::event_sink::EventSink>,
    state: Mutex<ShownState>,
}

#[derive(Default)]
struct ShownState {
    /// A notification is pending for this page.
    scheduled: bool,
    last: Option<Instant>,
    gap: Duration,
}

const SHOWN_GAP: Duration = Duration::from_secs(1);
const SHOWN_GAP_MAX: Duration = Duration::from_secs(16);

impl ShownPage {
    fn note(self: &Arc<Self>) {
        let wait = {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            if state.scheduled {
                return;
            }
            let since = state.last.map(|at| at.elapsed());
            // After a full quiet interval, a new burst starts at the minimum
            // gap even if the previous large sync reached the maximum.
            if since.is_none_or(|since| since >= (state.gap * 2).min(SHOWN_GAP_MAX)) {
                state.gap = Duration::ZERO;
            }
            let wait = since.map_or(Duration::ZERO, |since| state.gap.saturating_sub(since));
            state.scheduled = true;
            wait
        };
        let runtime = tokio::runtime::Handle::try_current();
        match runtime {
            Ok(runtime) if !wait.is_zero() => {
                let changes = Arc::clone(self);
                runtime.spawn(async move {
                    tokio::time::sleep(wait).await;
                    changes.tell();
                });
            }
            _ => self.tell(),
        }
    }

    fn tell(&self) {
        {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            state.scheduled = false;
            state.last = Some(Instant::now());
            state.gap = (state.gap * 2).clamp(SHOWN_GAP, SHOWN_GAP_MAX);
        }
        // No names or ids: guests with a shared library receive library events too.
        let _ = burrata_core::event_sink::try_emit(
            self.events.as_ref(),
            self.name,
            json!({"at": chrono::Utc::now().to_rfc3339(), "source": "sync"}),
        );
    }
}

/// How long one sync batch may take on the peer, queueing included.
const BATCH_CALL_TIMEOUT: Duration = Duration::from_secs(300);

// Candidate reachability is a hint for status, so it has its own latency budget.
const CANDIDATE_PROBE_CONCURRENCY: usize = 4;
const CANDIDATE_PROBE_TIMEOUT: Duration = Duration::from_millis(750);
const CANDIDATE_STATUS_BUDGET: Duration = Duration::from_secs(1);

/// Complete a bounded set of probes without losing or reordering directory rows.
async fn probe_candidates<F>(peers: Vec<DirPeer>, mut probe: impl FnMut(String) -> F) -> Vec<Value>
where
    F: std::future::Future<Output = Option<bool>>,
{
    let mut candidates: Vec<_> = peers
        .iter()
        .map(|peer| json!({"peer": peer.id, "name": peer.name, "reachable": false, "hub": false}))
        .collect();
    let deadline = tokio::time::Instant::now() + CANDIDATE_STATUS_BUDGET;
    let probes = stream::iter(peers.into_iter().enumerate())
        .map(|(index, peer)| {
            let probe = probe(peer.id);
            async move {
                let hub = tokio::time::timeout(CANDIDATE_PROBE_TIMEOUT, probe)
                    .await
                    .ok()
                    .flatten();
                (index, hub)
            }
        })
        .buffer_unordered(CANDIDATE_PROBE_CONCURRENCY);
    futures_util::pin_mut!(probes);
    while tokio::time::Instant::now() < deadline {
        let Ok(Some((index, hub))) = tokio::time::timeout_at(deadline, probes.next()).await else {
            break;
        };
        if let Some(hub) = hub {
            candidates[index]["reachable"] = json!(true);
            candidates[index]["hub"] = json!(hub);
        }
    }
    candidates
}

type GateGuard = tokio::sync::OwnedMutexGuard<()>;

struct ActiveExchange<'a> {
    service: &'a DeviceSyncService,
    peer_id: &'a str,
}

impl Drop for ActiveExchange<'_> {
    fn drop(&mut self) {
        if let Ok(mut all) = self.service.progress.lock() {
            if let Some(progress) = all.get_mut(self.peer_id) {
                progress.active = false;
                progress.touched = Some(Instant::now());
            }
        }
    }
}

// Expire queued work before a client retries it. Never cancel a running
// merge or let a timed-out waiter update a cursor after the client has left.
async fn exchange_slot(
    gate: &Arc<tokio::sync::Mutex<()>>,
    wait: Duration,
) -> Result<GateGuard, CommandError> {
    tokio::time::timeout(wait, Arc::clone(gate).lock_owned())
        .await
        .map_err(|_| fail("This device is busy syncing. Burrata will retry automatically."))
}

/// A first sync that outlasts this wait carries on in the background loop.
const FIRST_SYNC_WAIT_MS: u64 = 20_000;

/// Store preference holding the owner's chosen name for this device.
const DEVICE_NAME_KEY: &str = "deviceName";

mod fast;
#[cfg(target_os = "android")]
pub use fast::mobile_state;

pub struct DeviceSyncService {
    // A gated store task can outlive the async request that started it.
    service: std::sync::Weak<Self>,
    fast: fast::Fast,
    store: Arc<Store>,
    peers: Arc<dyn PeerDirectory>,
    secrets: Arc<dyn SecretStore>,
    connections: Arc<dyn ConnectionsHost>,
    name: String,
    hub: bool,
    #[cfg(test)]
    before_reply: std::sync::OnceLock<Box<dyn Fn(&Self, &Value) + Send + Sync>>,
    minter: std::sync::OnceLock<Arc<dyn TokenMinter>>,
    embedded_permissions: Mutex<Option<std::sync::Weak<dyn TokenMinter>>>,
    shown: std::sync::OnceLock<Arc<ShownChanges>>,
    sharing_lock: Mutex<()>,
    key_lock: Mutex<()>,
    inner: Mutex<Inner>,
    progress: Mutex<BTreeMap<String, Progress>>,
    /// How long confirming a link waits for its first sync (milliseconds).
    first_sync_wait_ms: std::sync::atomic::AtomicU64,
    stops: Stops,
    /// The device that had the last beat turn; the next pass starts after it.
    last_beat_turn: Mutex<Option<String>>,
    /// Pages one exchange moves at most (`MAX_ROUNDS`; fewer in tests).
    max_rounds: std::sync::atomic::AtomicUsize,
    /// Wakes the background loop (a sync that outlasted the wait for it).
    wake: tokio::sync::Notify,
    /// One exchange at a time per process keeps merge and materialise atomic.
    /// Owned guards travel into blocking store work, so cancelling a waiter
    /// cannot release the gate before that work finishes.
    gate: Arc<tokio::sync::Mutex<()>>,
}

const CLOCK_MESSAGE: &str =
    "Some changes were not applied: the clocks of the two devices differ by more than 5 minutes. Set both to automatic time.";

fn fail(message: impl Into<String>) -> CommandError {
    CommandError::failed(message)
}

/// Run a short blocking store call from async code without pinning a worker: on
/// a multi-thread runtime the worker's queue moves to another thread while it
/// waits on the store's writer lock (a sync batch holds that for seconds), so a
/// small runtime keeps accepting and answering connections.
fn inline<T>(work: impl FnOnce() -> T) -> T {
    let multi = tokio::runtime::Handle::try_current()
        .is_ok_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread);
    if multi {
        tokio::task::block_in_place(work)
    } else {
        work()
    }
}

/// Run store work off the async workers and keep the gate inside the blocking closure. If the
/// async waiter is dropped (for example by a first-sync timeout), the gate is
/// released only when the detached store task actually finishes.
async fn on_store_gated<T, E>(
    store: &Arc<Store>,
    gate: GateGuard,
    work: impl FnOnce(&Store) -> Result<T, E> + Send + 'static,
) -> Result<(Result<T, E>, GateGuard), CommandError>
where
    T: Send + 'static,
    E: Send + 'static,
{
    let store = store.clone();
    tokio::task::spawn_blocking(move || {
        let result = work(&store);
        (result, gate)
    })
    .await
    .map_err(|e| fail(format!("store task failed: {e}")))
}

/// Known id, other keys: a reset key store, a copied database or another device.
fn identity_refused(name: &str) -> CommandError {
    denied(format!(
        "{name} was linked before with a different identity. This happens when its sign-in store was reset or its data was copied to another device. If you did that, confirm replacing the old identity to link it again."
    ))
}

/// The one item with this id or, when no id fits, the only one with this name.
fn pick<T: Clone>(
    items: &[T],
    who: &str,
    is_id: impl Fn(&T) -> bool,
    name: impl Fn(&T) -> &str,
) -> Result<Option<T>, CommandError> {
    if let Some(item) = items.iter().find(|item| is_id(item)) {
        return Ok(Some(item.clone()));
    }
    let mut named = items
        .iter()
        .filter(|item| name(item).eq_ignore_ascii_case(who));
    match (named.next(), named.next()) {
        (_, Some(_)) => Err(fail(format!(
            "more than one device is called {who}; use its id"
        ))),
        (one, None) => Ok(one.cloned()),
    }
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

/// Everything a device signs is a JSON array, so no field can run into another.
fn framed(parts: Vec<Value>) -> String {
    Value::Array(parts).to_string()
}

/// What a sender signs over one sealed secret.
pub fn sealed_message(from: &str, to: &str, provider: &str, body: &Value) -> String {
    framed(vec![
        json!("sealed"),
        json!(from),
        json!(to),
        json!(provider),
        body["epk"].clone(),
        body["nonce"].clone(),
        body["ct"].clone(),
    ])
}

/// What a member signs to vouch for another device's keys after confirming it.
pub fn endorse_message(id: &str, pubkey: &str, sigkey: &str) -> String {
    framed(vec![
        json!("endorse"),
        json!(id),
        json!(pubkey),
        json!(sigkey),
    ])
}

/// What a device signs to prove who it is. `hub` and `seq` are inside the
/// signature, so the role a device is pinned with was proven by its own key
/// over a fresh challenge; a later record cannot change it.
fn hello_message(challenge: &str, id: &str, hub: bool, seq: u64) -> String {
    framed(vec![
        json!("hello"),
        json!(challenge),
        json!(id),
        json!(hub),
        json!(seq),
    ])
}

/// What a device signs to remove another from the group.
pub fn removal_message(target: &str, by: &str, at: i64) -> String {
    framed(vec![json!("remove"), json!(target), json!(by), json!(at)])
}

/// A short, comparable form of a device's two public keys (shown on both
/// devices so the person can check that they approve the right one).
pub fn fingerprint(pubkey: &str, sigkey: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(b"burrata-device-fingerprint-v1");
    h.update(pubkey.as_bytes());
    h.update(b"|");
    h.update(sigkey.as_bytes());
    let digest = hex(&h.finalize());
    digest[..24]
        .as_bytes()
        .chunks(4)
        .map(|c| std::str::from_utf8(c).unwrap_or_default())
        .collect::<Vec<_>>()
        .join("-")
}

/// What a device proved in `hello`.
struct Hello {
    pubkey: String,
    sigkey: String,
    hub: bool,
    seq: u64,
}

/// The text a device signs to authenticate its own record (including a
/// sequence number that only grows, so an old record cannot be replayed).
pub fn record_message(id: &str, p: &Value) -> String {
    framed(vec![
        json!("device"),
        json!(id),
        p["name"].clone(),
        p["pubkey"].clone(),
        p["sigkey"].clone(),
        p["hub"].clone(),
        p["receivesConnections"].clone(),
        p["connectionProviders"].clone(),
        p["seq"].clone(),
    ])
}

/// The keys and role a device claims in `hello`, after it proved it holds the signing key.
fn verified_hello(hello: &Value, challenge: &str) -> Result<Hello, CommandError> {
    let (Some(id), Some(pubkey), Some(sigkey), Some(proof)) = (
        hello["deviceId"].as_str(),
        hello["pubkey"].as_str(),
        hello["sigkey"].as_str(),
        hello["proof"].as_str(),
    ) else {
        return Err(fail(
            "the other device runs an older sync version; update it",
        ));
    };
    let hub = hello["hub"].as_bool().unwrap_or(false);
    let seq = hello["seq"].as_u64().unwrap_or(0);
    if !seal::verify(sigkey, &hello_message(challenge, id, hub, seq), proof) {
        return Err(fail("the other device could not prove its identity"));
    }
    Ok(Hello {
        pubkey: pubkey.to_owned(),
        sigkey: sigkey.to_owned(),
        hub,
        seq,
    })
}

/// A device whose keys this one trusts, and what it asked to receive.
#[derive(Debug, Clone)]
struct Trusted {
    pubkey: String,
    sigkey: String,
    hub: bool,
    receives: bool,
    providers: Option<Vec<String>>,
    accepts_ai: bool,
}

/// `(trusted devices, devices waiting for approval)`.
type TrustView = (
    BTreeMap<String, Trusted>,
    Vec<(String, String, String, bool)>,
);

/// Most unconfirmed devices that are listed for approval.
const MAX_PENDING_APPROVALS: usize = 16;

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
                    "categories may only be library, history, settings, connections and sources",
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

fn require_protocol(message: &Value) -> Result<(), CommandError> {
    if message["protocol"].as_u64() != Some(PROTOCOL as u64) {
        return Err(fail(
            "the other device runs an incompatible sync version; update it",
        ));
    }
    Ok(())
}

fn wire_vv(
    mut vv: BTreeMap<String, String>,
    permissions: SyncPermissions,
) -> BTreeMap<String, String> {
    for (key, enabled) in [
        (LIBRARY_ENABLED, permissions.library),
        ("@connections-enabled", permissions.connections),
    ] {
        vv.insert(key.into(), if enabled { "~1" } else { "~0" }.into());
    }
    vv
}

// Bind the delivery sequence to the authenticated hop, never to a relayed
// origin or an arbitrary third party named in a message.
fn exchange_page(
    message: &Value,
    peer: &str,
) -> Result<(BTreeMap<String, String>, Vec<SyncOp>), CommandError> {
    require_protocol(message)?;
    let vv = serde_json::from_value(message["vv"].clone()).map_err(|_| fail("bad sync vector"))?;
    let ops: Vec<SyncOp> =
        serde_json::from_value(message["ops"].clone()).map_err(|_| fail("bad sync operations"))?;
    let mut last = 0;
    if ops.len() > BATCH
        || !ops.iter().all(|op| {
            let Some((sender, seq)) = &op.delivery else {
                return false;
            };
            if sender != peer || *seq <= last {
                return false;
            }
            last = *seq;
            true
        })
    {
        return Err(fail("invalid sync delivery sequence"));
    }
    Ok((vv, ops))
}

fn is_active(store: &Store, peer: &str) -> Result<bool, String> {
    Ok(store.sync_peer(peer)?.is_some_and(|p| p.state == "active"))
}

const STOPPED: &str = "Sync with this device was stopped.";

/// How often each link was stopped or unlinked. An exchange notes the count when it is
/// admitted, so it knows of every later stop, also of one that comes while it resumes a
/// link that was stopped before.
#[derive(Default)]
struct Stops(Mutex<BTreeMap<String, tokio::sync::watch::Sender<u64>>>);

impl Stops {
    fn of<T>(&self, peer: &str, with: impl FnOnce(&tokio::sync::watch::Sender<u64>) -> T) -> T {
        let mut links = self.0.lock().unwrap_or_else(|e| e.into_inner());
        with(
            links
                .entry(peer.to_owned())
                .or_insert_with(|| tokio::sync::watch::channel(0).0),
        )
    }

    fn raise(&self, peer: &str) {
        self.of(peer, |count| count.send_modify(|n| *n += 1));
    }

    fn admit(&self, peer: &str) -> Running {
        let count = self.of(peer, |count| count.subscribe());
        let admitted = *count.borrow();
        Running {
            peer: peer.to_owned(),
            count,
            admitted,
            active: false,
        }
    }
}

/// An exchange that was admitted on a link. Every store step of it asks `step` while it
/// holds the gate: once the link was stopped, the exchange changes nothing more.
#[derive(Clone)]
struct Running {
    peer: String,
    count: tokio::sync::watch::Receiver<u64>,
    admitted: u64,
    /// The link was active, so a stop by another process shows in the store. Not set
    /// while a stopped link is being resumed.
    active: bool,
}

impl Running {
    fn check(&self) -> Result<(), String> {
        if *self.count.borrow() == self.admitted {
            Ok(())
        } else {
            Err(STOPPED.into())
        }
    }

    fn step(&self, store: &Store) -> Result<(), String> {
        self.check()?;
        if self.active && !is_active(store, &self.peer)? {
            return Err(STOPPED.into());
        }
        Ok(())
    }

    /// The reply of the other device, unless the link is stopped while waiting for it.
    async fn call(&self, client: &RemoteClient, message: Value) -> Option<CallResult> {
        let mut count = self.count.clone();
        tokio::select! {
            biased;
            _ = count.wait_for(|n| *n != self.admitted) => None,
            reply = client.call_tool("device_sync_peer", message) => Some(reply),
        }
    }
}

type CallResult = Result<Value, burrata_remote::RemoteError>;

/// One side of a `beats` message (see `storage_beat_sync.rs`): how far this device has
/// read the peer's, and the next page for the peer once its own position is known.
fn beats_part(store: &Store, peer: &str, theirs: Option<&Value>) -> Result<Value, String> {
    let mut part = json!({"have": store.beat_sync_position(peer)?});
    if let Some(have) = theirs.and_then(|t| t["have"].as_str()) {
        let page = store.beat_sync_page(peer, have)?;
        for field in ["epoch", "upto", "items", "more"] {
            part[field] = page[field].clone();
        }
    }
    Ok(part)
}

/// The peer already has everything `part` could tell it.
fn beats_known(part: &Value, theirs: &Value) -> bool {
    part["more"] != true
        && part["items"].as_array().is_some_and(Vec::is_empty)
        && theirs["have"].as_str()
            == Some(&format!(
                "{}:{}",
                part["epoch"].as_str().unwrap_or_default(),
                part["upto"]
            ))
}

/// A link whose ordinary exchange is done and whose peer takes beats.
struct BeatTurn {
    link: SyncPeer,
    running: Running,
    client: burrata_remote::RemoteClient,
    peer_vv: BTreeMap<String, String>,
    theirs: Option<Value>,
}

/// One sync spends at most this long on beats. The background loop goes on after
/// every device had its ordinary exchange again.
const BEATS_BUDGET: Duration = Duration::from_secs(20);

/// Give each of `turns` a step in turn until it has nothing left (`None`) or `budget`
/// is spent. A step that does not answer in half of it is dropped, so that one device
/// cannot use up the time of the others. Returns whether others were left waiting.
async fn take_turns<T, F>(mut turns: Vec<T>, budget: Duration, step: impl Fn(T) -> F) -> bool
where
    F: std::future::Future<Output = Option<T>>,
{
    let started = Instant::now();
    while !turns.is_empty() {
        let mut left = Vec::new();
        for turn in turns {
            let time = budget.saturating_sub(started.elapsed());
            if time.is_zero() {
                return true;
            }
            match tokio::time::timeout(time.min(budget / 2), step(turn)).await {
                Ok(next) => left.extend(next),
                Err(_) => eprintln!("device sync: a device did not answer in time for beats"),
            }
        }
        turns = left;
    }
    false
}

/// Start after the device that had the last turn, so that devices which do not answer
/// use up the time of one pass only and not of every pass.
fn start_after<T>(turns: &mut Vec<T>, last: Option<&str>, id: impl Fn(&T) -> &str) {
    turns.sort_by(|a, b| id(a).cmp(id(b)));
    if let Some(last) = last {
        let next = turns.partition_point(|turn| id(turn) <= last);
        let count = turns.len().max(1);
        turns.rotate_left(next % count);
    }
}

fn apply_beats(
    store: &Store,
    peer: &str,
    theirs: &Value,
    check: &dyn Fn() -> Result<(), String>,
) -> Result<(), String> {
    if theirs["items"].is_array() {
        store.beat_sync_apply_checked(peer, theirs, check)?;
    }
    Ok(())
}

/// Beats follow the library: both devices have to share it.
fn shares_beats(categories: &[String]) -> bool {
    categories.iter().any(|c| c == CATEGORY_LIBRARY)
}

fn peer_categories(
    link: &SyncPeer,
    vv: &BTreeMap<String, String>,
    permissions: SyncPermissions,
) -> Vec<String> {
    link.categories
        .iter()
        .filter(|category| {
            let (key, allowed) = if category.as_str() == CATEGORY_CONNECTIONS {
                ("@connections-enabled", permissions.connections)
            } else {
                (LIBRARY_ENABLED, permissions.library)
            };
            allowed && vv.get(key).is_some_and(|v| v == "~1")
        })
        .cloned()
        .collect()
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
        // A device record only enters the store with a valid self-signature.
        store.set_sync_verifier(Arc::new(|_, key, p| {
            match (
                p["sigkey"].as_str(),
                p["sig"].as_str(),
                p["pubkey"].as_str(),
            ) {
                (Some(sigkey), Some(sig), Some(_)) => {
                    seal::verify(sigkey, &record_message(key, p), sig)
                }
                _ => false,
            }
        }));
        Arc::new_cyclic(|service| Self {
            service: service.clone(),
            fast: fast::Fast::new(),
            store,
            peers,
            secrets,
            connections,
            name: name.into(),
            hub,
            #[cfg(test)]
            before_reply: std::sync::OnceLock::new(),
            minter: std::sync::OnceLock::new(),
            embedded_permissions: Mutex::new(None),
            shown: std::sync::OnceLock::new(),
            sharing_lock: Mutex::new(()),
            key_lock: Mutex::new(()),
            inner: Mutex::new(Inner::default()),
            progress: Mutex::new(BTreeMap::new()),
            wake: tokio::sync::Notify::new(),
            first_sync_wait_ms: std::sync::atomic::AtomicU64::new(FIRST_SYNC_WAIT_MS),
            stops: Stops::default(),
            last_beat_turn: Mutex::new(None),
            max_rounds: std::sync::atomic::AtomicUsize::new(MAX_ROUNDS),
            gate: Arc::new(tokio::sync::Mutex::new(())),
        })
    }

    pub fn set_event_sink(&self, events: Arc<dyn burrata_core::event_sink::EventSink>) {
        let _ = self.shown.set(Arc::new(ShownChanges::new(events)));
    }

    /// Let this device vouch new members into the group (headless servers).
    /// Whether a member can be admitted here on behalf of a device this one syncs with.
    pub fn admits_members(&self) -> bool {
        self.minter.get().is_some()
    }

    pub fn set_token_minter(&self, minter: Arc<dyn TokenMinter>) {
        let _ = self.minter.set(minter);
        self.flush_revocations();
    }

    /// Use the active embedded listener's token store for permission checks
    /// without enabling hub admissions on the desktop.
    pub fn set_embedded_permissions(&self, permissions: &Arc<dyn TokenMinter>) {
        if let Ok(mut slot) = self.embedded_permissions.lock() {
            *slot = Some(Arc::downgrade(permissions));
            self.wake.notify_one();
        }
        self.flush_revocations();
    }

    /// Run only for a person at this device (its own UI, or an admin token
    /// minted on it), never for a remote manage token.
    pub fn require_local(&self) -> Result<(), CommandError> {
        match CALLER.try_with(|c| c.local) {
            Ok(false) => Err(denied(
                "this action needs someone at this device: use its own app, or an admin token created on it",
            )),
            _ => Ok(()),
        }
    }

    /// Is the current caller allowed to see pairing codes?
    pub fn caller_is_local(&self) -> bool {
        CALLER.try_with(|c| c.local).unwrap_or(true)
    }

    /// Whether other keys, or another role, are already trusted here for this id.
    fn identity_changed(
        &self,
        id: &str,
        pubkey: &str,
        sigkey: &str,
        hub: bool,
    ) -> Result<bool, CommandError> {
        // A read error must never look like an unknown device.
        if let Some(pin) = self
            .store
            .sync_meta(&format!("member:{id}"))
            .map_err(fail)?
        {
            let mut parts = pin.split('|');
            return Ok(parts.next() != Some(pubkey)
                || parts.next() != Some(sigkey)
                || (parts.next() == Some("1")) != hub);
        }
        let approved = self
            .store
            .sync_meta(&format!("approved:{id}"))
            .map_err(fail)?;
        Ok(approved.is_some_and(|keys| {
            let mut parts = keys.split('|');
            parts.next() != Some(pubkey) || parts.next() != Some(sigkey)
        }))
    }

    /// The owner replaces a device's identity: revoke the tokens of the old one, take
    /// back what was sealed for its keys and forget its link before new keys are pinned.
    /// `token` is the one the device uses now.
    fn retire_identity(&self, id: &str, token: Option<&str>) -> Result<(), CommandError> {
        for key in [format!("link:{id}"), format!("admit:{id}")] {
            let Some(bound) = self.store.sync_meta(&key).map_err(fail)? else {
                continue;
            };
            let old = bound.split('|').next().unwrap_or_default();
            if !old.is_empty() && token != Some(old) {
                self.queue_revocation(old)?;
            }
        }
        self.flush_revocations();
        let me = self.device_id()?;
        for (key, _, payload) in self.store.sync_records_of_kind(KIND_SEALED).map_err(fail)? {
            if key.ends_with(&format!("/{id}")) && payload["from"].as_str() == Some(me.as_str()) {
                self.store
                    .sync_delete_local(KIND_SEALED, &key)
                    .map_err(fail)?;
            }
        }
        self.store.sync_retire_identity(id).map_err(fail)
    }

    /// Pin a device's keys and role after a human-confirmed link. `hub` comes
    /// from the challenge-verified hello and is never taken from a later record.
    /// Keys already pinned here are never replaced: see `retire_identity`.
    fn pin_member(
        &self,
        id: &str,
        pubkey: &str,
        sigkey: &str,
        hub: bool,
        seq: u64,
    ) -> Result<(), CommandError> {
        if self.identity_changed(id, pubkey, sigkey, hub)? {
            return Err(identity_refused("This device"));
        }
        self.store
            .sync_set_meta(
                &format!("member:{id}"),
                &format!(
                    "{pubkey}|{sigkey}|{}|{}",
                    u8::from(hub),
                    chrono::Utc::now().timestamp_millis()
                ),
            )
            .map_err(fail)?;
        // Nothing older than what the device proved at the link is accepted.
        let seen: u64 = self
            .store
            .sync_meta(&format!("seq:{id}"))
            .map_err(fail)?
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        if seq > seen {
            self.store
                .sync_set_meta(&format!("seq:{id}"), &seq.to_string())
                .map_err(fail)?;
        }
        Ok(())
    }

    /// `(pubkey, sigkey, hub)` fixed when the device was pinned here.
    fn pinned_full(&self, id: &str) -> Option<(String, String, bool)> {
        let v = self
            .store
            .sync_meta(&format!("member:{id}"))
            .ok()
            .flatten()?;
        let mut parts = v.splitn(4, '|');
        let (a, b) = (parts.next()?, parts.next()?);
        Some((a.to_owned(), b.to_owned(), parts.next() == Some("1")))
    }

    /// When (ms) this device's current keys were pinned or approved here; a
    /// removal certificate older than that belongs to an earlier pairing.
    fn trust_epoch(&self, id: &str) -> i64 {
        let at = |key: String, index: usize| -> i64 {
            self.store
                .sync_meta(&key)
                .ok()
                .flatten()
                .and_then(|v| v.split('|').nth(index).and_then(|t| t.parse().ok()))
                .unwrap_or(0)
        };
        at(format!("member:{id}"), 3).max(at(format!("approved:{id}"), 2))
    }

    /// Was this device pinned as a hub when the owner linked it?
    fn is_hub(&self, id: &str) -> bool {
        self.pinned_full(id).is_some_and(|(_, _, hub)| hub)
    }

    fn my_seq(&self) -> u64 {
        self.store
            .sync_meta("device_seq")
            .ok()
            .flatten()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    }

    /// Initiator: check the responder's confirm reply and pin its keys.
    fn accept_confirm_reply(
        &self,
        peer_id: &str,
        hello: &Hello,
        reply: &Value,
        replacing: bool,
    ) -> Result<(), CommandError> {
        let (pubkey, sigkey) = (hello.pubkey.as_str(), hello.sigkey.as_str());
        let keys = self.keys()?;
        let mine = endorse_message(
            &self.device_id()?,
            &keys.public_hex(),
            &keys.sign_public_hex(),
        );
        let sig = reply["endorsement"].as_str().unwrap_or_default();
        if !seal::verify(sigkey, &mine, sig) {
            return Err(fail("the other device did not vouch for this one's keys"));
        }
        if replacing {
            self.retire_identity(peer_id, None)?;
        }
        self.pin_member(peer_id, pubkey, sigkey, hello.hub, hello.seq)
    }

    /// Devices whose keys are authentic enough to seal secrets to or open
    /// secrets from. A device qualifies when it carries a valid self-signature
    /// with a sequence number that never went backwards, was not removed, and
    /// was (a) pinned here over a confirmed link or (b) approved here by the
    /// person at this device. There are no endorsement chains: nothing another
    /// device (a hub included) publishes can make a device trusted here.
    fn trusted_devices(&self) -> Result<BTreeMap<String, Trusted>, CommandError> {
        Ok(self.device_trust()?.0)
    }

    /// `(trusted, pending approval)`: group devices nobody confirmed here wait
    /// for the owner. Pending entries are `(id, name, fingerprint)`, capped.
    fn device_trust(&self) -> Result<TrustView, CommandError> {
        let records = self.store.sync_records_of_kind(KIND_DEVICE).map_err(fail)?;
        let me = self.device_id()?;
        let mut trusted: BTreeMap<String, Trusted> = BTreeMap::new();
        let mut pending: Vec<(String, String, String, bool)> = Vec::new();
        for (id, _, p) in &records {
            if *id == me || self.store.sync_device_removed(id).map_err(fail)? {
                continue;
            }
            let (Some(pubkey), Some(sigkey), Some(sig)) = (
                p["pubkey"].as_str(),
                p["sigkey"].as_str(),
                p["sig"].as_str(),
            ) else {
                continue;
            };
            if !seal::verify(sigkey, &record_message(id, p), sig) {
                continue;
            }
            let pin = self.pinned_full(id);
            let approved = self.approved(id);
            let confirmed = pin
                .as_ref()
                .map(|(a, b, _)| (a, b))
                .or(approved.as_ref().map(|(a, b)| (a, b)))
                .is_some_and(|(pk, sk)| pk == pubkey && sk == sigkey);
            if !confirmed {
                // Nothing is stored for a device nobody confirmed here.
                if pending.len() < MAX_PENDING_APPROVALS {
                    pending.push((
                        id.clone(),
                        p["name"]
                            .as_str()
                            .unwrap_or("Device")
                            .chars()
                            .take(80)
                            .collect(),
                        fingerprint(pubkey, sigkey),
                        p["hub"].as_bool() == Some(true),
                    ));
                }
                continue;
            }
            let seq = p["seq"].as_u64().unwrap_or(0);
            // A record older than one already seen is a replay.
            let seen: u64 = self
                .store
                .sync_meta(&format!("seq:{id}"))
                .map_err(fail)?
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            if seq < seen {
                continue;
            }
            if seq > seen {
                self.store
                    .sync_set_meta(&format!("seq:{id}"), &seq.to_string())
                    .map_err(fail)?;
            }
            // The role was fixed when the device was pinned; the record's own
            // `hub` flag and `receivesConnections` are never believed for a hub.
            // A record may only restrict: one that says it is a hub is treated
            // as one (an approved server never signs removals or opts itself in).
            let hub = pin.as_ref().is_some_and(|(_, _, h)| *h) || p["hub"].as_bool() == Some(true);
            let (receives, providers) = if hub {
                let grant = self.hub_grant(id);
                (!grant.is_empty(), Some(grant))
            } else {
                (
                    p["receivesConnections"].as_bool().unwrap_or(false),
                    serde_json::from_value(p["connectionProviders"].clone()).ok(),
                )
            };
            trusted.insert(
                id.clone(),
                Trusted {
                    pubkey: pubkey.to_owned(),
                    sigkey: sigkey.to_owned(),
                    hub,
                    receives,
                    // A legacy "all" is not consent. This list is covered by the
                    // device signature, and a hub still needs our separate grant.
                    accepts_ai: p["receivesConnections"] == true
                        && p["connectionProviders"]
                            .as_array()
                            .is_some_and(|list| list.iter().any(|name| name == connections::AI)),
                    providers,
                },
            );
        }
        Ok((trusted, pending))
    }

    /// Providers the person at this device allowed a hub to hold (none by default).
    fn hub_grant(&self, hub_id: &str) -> Vec<String> {
        self.store
            .sync_meta(&format!("hubgrant:{hub_id}"))
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// Let a hub hold sealed copies of these providers (local owner only).
    /// An empty list takes the permission back. Only a device pinned as a hub
    /// here can be given this.
    pub fn allow_hub(&self, who: &str, providers: Vec<String>) -> Result<Value, CommandError> {
        let id = self.resolve_device(who)?;
        if !self.is_hub(&id) {
            return Err(fail("that device was not linked here as a hub"));
        }
        let _guard = self.sharing_lock.lock().map_err(|_| fail(STOPPED))?;
        let previous = self.hub_grant(&id);
        self.store
            .sync_set_sharing(
                &format!("hubgrant:{id}"),
                &serde_json::to_string(&providers).map_err(|e| fail(e.to_string()))?,
                |provider, to| {
                    to == id
                        && !(previous.iter().any(|p| p == provider)
                            && providers.iter().any(|p| p == provider))
                },
            )
            .map_err(fail)?;
        self.connections_changed();
        Ok(json!({"hub": id, "providers": providers}))
    }

    fn approved(&self, id: &str) -> Option<(String, String)> {
        let v = self
            .store
            .sync_meta(&format!("approved:{id}"))
            .ok()
            .flatten()?;
        let mut parts = v.splitn(3, '|');
        let (a, b) = (parts.next()?, parts.next()?);
        Some((a.to_owned(), b.to_owned()))
    }

    /// Find one group device by id, key fingerprint or (when unambiguous) name.
    fn resolve_device(&self, who: &str) -> Result<String, CommandError> {
        let records = self.store.sync_records_of_kind(KIND_DEVICE).map_err(fail)?;
        let who_fp = who.trim().to_ascii_lowercase();
        let hits: Vec<&(String, String, Value)> = records
            .iter()
            .filter(|(k, _, p)| {
                k == who
                    || fingerprint(
                        p["pubkey"].as_str().unwrap_or_default(),
                        p["sigkey"].as_str().unwrap_or_default(),
                    ) == who_fp
            })
            .collect();
        let hits = if hits.is_empty() {
            records
                .iter()
                .filter(|(_, _, p)| {
                    p["name"]
                        .as_str()
                        .is_some_and(|n| n.eq_ignore_ascii_case(who))
                })
                .collect()
        } else {
            hits
        };
        match hits.as_slice() {
            [] => Err(CommandError::new(
                ErrorCode::NotFound,
                "no such device in the group",
            )),
            [one] => Ok(one.0.clone()),
            _ => Err(fail(
                "more than one device has that name; use its id or key fingerprint",
            )),
        }
    }

    /// The person at this device accepts a group device nobody confirmed over
    /// a direct link here. They match it by key fingerprint, not by name.
    /// Only then do secrets flow to or from it.
    pub async fn approve_device(&self, who: &str) -> Result<Value, CommandError> {
        let id = self.resolve_device(who)?;
        let (_, _, p) = self
            .store
            .sync_records_of_kind(KIND_DEVICE)
            .map_err(fail)?
            .into_iter()
            .find(|(k, _, _)| *k == id)
            .ok_or_else(|| CommandError::new(ErrorCode::NotFound, "no such device in the group"))?;
        if self.store.sync_device_removed(&id).map_err(fail)? {
            return Err(denied("that device was removed from this group"));
        }
        let (pubkey, sigkey) = (
            p["pubkey"].as_str().unwrap_or_default(),
            p["sigkey"].as_str().unwrap_or_default(),
        );
        if !seal::verify(
            sigkey,
            &record_message(&id, &p),
            p["sig"].as_str().unwrap_or_default(),
        ) {
            return Err(fail("that device's record is not validly signed"));
        }
        // The pin of a direct link outranks an approval, so approving would change nothing.
        if self
            .pinned_full(&id)
            .is_some_and(|(pk, sk, _)| pk != pubkey || sk != sigkey)
        {
            return Err(fail(
                "that device was linked here before with a different identity; pair it with this device again and confirm replacing the old identity",
            ));
        }
        self.store
            .sync_set_meta(
                &format!("approved:{id}"),
                &format!(
                    "{pubkey}|{sigkey}|{}",
                    chrono::Utc::now().timestamp_millis()
                ),
            )
            .map_err(fail)?;
        self.store
            .sync_set_meta(
                &format!("seq:{id}"),
                &p["seq"].as_u64().unwrap_or(0).to_string(),
            )
            .map_err(fail)?;
        self.after_exchange().await;
        Ok(json!({"approved": id, "fingerprint": fingerprint(pubkey, sigkey)}))
    }

    pub fn device_id(&self) -> Result<String, CommandError> {
        self.store.sync_device_id().map_err(fail)
    }

    fn keys(&self) -> Result<SyncKeys, CommandError> {
        let _once = self.key_lock.lock().map_err(|_| fail("busy"))?;
        // A read error must never look like "no key": that would replace the key.
        if let Some(mut text) = self.secrets.get("device-sync-key").map_err(fail)? {
            let keys = SyncKeys::from_hex(&text);
            zeroize::Zeroize::zeroize(&mut text);
            return keys.ok_or_else(|| {
                fail("the stored device sync key is unreadable; it was not replaced")
            });
        }
        let keys = SyncKeys::generate().map_err(fail)?;
        let mut hex_secret = keys.secret_hex();
        let stored = self.secrets.set("device-sync-key", &hex_secret);
        zeroize::Zeroize::zeroize(&mut hex_secret);
        stored.map_err(fail)?;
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

    pub fn set_ai_key_enabled(&self, enabled: bool) -> Result<Value, CommandError> {
        let _guard = self.sharing_lock.lock().map_err(|_| fail(STOPPED))?;
        // An older version may have left live slots behind while disabled.
        let reset = !enabled || !connections::ai_enabled(&self.store);
        self.store
            .sync_set_sharing(
                connections::AI_SWITCH,
                if enabled { "1" } else { "0" },
                |provider, _| reset && connections::with_ai_switch(provider),
            )
            .map_err(fail)?;
        self.publish_device()?;
        self.connections_changed();
        Ok(json!({"syncAiKey": enabled}))
    }

    fn advertised_providers(&self) -> Option<Vec<String>> {
        let mut list = self.connection_providers();
        let ai = connections::shares_ai(&self.store);
        if ai && !self.hub {
            let providers = list.get_or_insert_with(connections::standard_providers);
            if !providers.iter().any(|p| p == connections::AI) {
                providers.push(connections::AI.into());
            }
        }
        if let Some(providers) = &mut list {
            if !ai {
                providers.retain(|p| !connections::with_ai_switch(p));
            } else if providers.iter().any(|p| p == connections::AI) {
                // Receiving the AI key includes the other key behind the same switch.
                connections::add_keys_with_ai(providers);
            }
        }
        list
    }

    fn receives_connections(&self) -> bool {
        self.connections_enabled() && self.advertised_providers().map_or(true, |l| !l.is_empty())
    }

    /// The per-device switch for the connections category (on by default). Off: nothing is
    /// sealed for this device, nothing is sealed from it, and received secrets are not opened.
    pub fn connections_enabled(&self) -> bool {
        self.store
            .sync_meta("connections_enabled")
            .is_ok_and(|v| v.as_deref() != Some("0"))
    }

    pub fn set_connections_enabled(&self, enabled: bool) -> Result<Value, CommandError> {
        let _guard = self.sharing_lock.lock().map_err(|_| fail(STOPPED))?;
        let reset = !enabled || !self.connections_enabled();
        self.store
            .sync_set_sharing(
                "connections_enabled",
                if enabled { "1" } else { "0" },
                |_, _| reset,
            )
            .map_err(fail)?;
        self.publish_device()?;
        self.connections_changed();
        Ok(json!({"connectionsEnabled": enabled}))
    }

    /// A connection on this device was added or changed: share it now instead of at the next tick.
    /// (Sign-in and credential saves signal this themselves through
    /// `burrata_providers::connections::connections_changed`.)
    pub fn connections_changed(&self) {
        if fast::eligible() {
            self.wake.notify_one();
        }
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

    fn stopped_by(&self, id: &str) -> String {
        if self.store.sync_device_removed(id).unwrap_or(false) {
            return "removed".into();
        }
        self.store
            .sync_meta(&format!("stopped-by:{id}"))
            .ok()
            .flatten()
            .unwrap_or_else(|| "us".into())
    }

    fn pending_stop_notice(&self, id: &str, key: &str) -> Option<(String, String)> {
        let notice = self.store.sync_meta(key).ok()??;
        let link = self.store.sync_peer(id).ok()??;
        if link.state != "stopped" || self.store.sync_device_removed(id).ok()? {
            return None;
        }
        let owner = self.store.sync_meta(&format!("stopped-by:{id}")).ok()?;
        if owner.as_deref().is_some_and(|owner| owner != "us") {
            return None;
        }
        let dir = self.store.sync_meta(&format!("peer_ref:{id}")).ok()??;
        Some((notice, dir))
    }

    /// Tell each device whose link this device stopped, until it has heard.
    async fn send_stop_notices(&self) {
        let pending = inline(|| self.store.sync_meta_keys("stop-notice:")).unwrap_or_default();
        stream::iter(pending)
            .for_each_concurrent(2, |key| async move {
                let id = key.trim_start_matches("stop-notice:");
                let queue = self.fast.queue(id);
                let Ok(delivery) = queue.stop_delivery.try_lock() else {
                    return;
                };
                self.send_stop_notice(id, &queue, delivery, false).await;
            })
            .await;
    }

    async fn send_stop_notice(
        &self,
        id: &str,
        queue: &fast::Queue,
        delivery: tokio::sync::MutexGuard<'_, ()>,
        direct: bool,
    ) {
        let running = self.stops.admit(id);
        let turn = if direct {
            // Stop has already cancelled the previous exchange. Wait for its
            // local cleanup, unless another Stop supersedes this request.
            let mut count = running.count.clone();
            tokio::select! {
                biased;
                _ = count.wait_for(|n| *n != running.admitted) => {
                    drop(delivery);
                    self.wake.notify_one();
                    return;
                }
                turn = queue.stop_turn() => turn,
            }
        } else {
            let Some(turn) = queue.try_turn() else {
                return;
            };
            turn
        };
        let key = format!("stop-notice:{id}");
        let epoch = self.store.sync_restore_epoch();
        let Some((notice, dir)) = inline(|| self.pending_stop_notice(id, &key)) else {
            return;
        };
        let sent = async {
            let (Some(connection), Ok(me)) = (self.peers.connection(&dir), self.device_id()) else {
                return false;
            };
            let Ok((client, _)) = self.dial_sync(id, &dir).await else {
                return false;
            };
            // Route verification can await the network. Recheck the exact notice
            // and pairing before dispatch; a new Stop or removal may have won.
            if self.store.sync_restore_epoch() != epoch
                || !inline(|| self.pending_stop_notice(id, &key))
                    .is_some_and(|(current, target)| current == notice && target == dir)
                || !self.peers.connection(&dir).is_some_and(|current| {
                    current.address == connection.address
                        && current.fingerprint == connection.fingerprint
                        && current.token == connection.token
                })
                || running.check().is_err()
            {
                return false;
            }
            client
                .call_tool("device_sync_peer", json!({"op":"unlink","deviceId": me}))
                .await
                .is_ok_and(|reply| reply["ok"] == true)
        }
        .await;
        if sent && self.store.sync_restore_epoch() == epoch {
            let _ = inline(|| self.store.sync_delete_meta_if(&key, &notice));
        }
        drop(turn);
        drop(delivery);
        if inline(|| self.pending_stop_notice(id, &key))
            .is_some_and(|(current, _)| current != notice)
        {
            self.wake.notify_one();
        }
    }

    /// Remove a device from the group: its sync stops everywhere and nothing
    /// is sealed for it any more. Nothing is deleted on the device itself.
    /// The removal travels as a certificate this device signs; other devices
    /// act on it only when a trusted, non-hub device signed it.
    pub async fn remove_device(&self, who: &str) -> Result<Value, CommandError> {
        let id = self.resolve_device(who)?;
        let me = self.device_id()?;
        if id == me {
            return Err(CommandError::invalid_argument(
                "use stop on the other devices to leave the group",
            ));
        }
        // Noted before anything changes, to say afterwards what happened to them.
        let (sign_ins, shared) = self
            .sign_ins_of(std::slice::from_ref(&id), &id)
            .map_err(fail)?;
        let at = chrono::Utc::now().timestamp_millis();
        let sig = self.keys()?.sign(&removal_message(&id, &me, at));
        self.store
            .sync_put_local(
                KIND_REMOVAL,
                &id,
                &json!({"id": id, "by": me, "at": at, "sig": sig}),
            )
            .map_err(fail)?;
        self.apply_removals();
        let pending = self.unrevoked(&id, &sign_ins);
        let access = if pending == 0 && sign_ins.is_empty() && shared > 0 {
            "it can still sign in to this device"
        } else if pending == 0 {
            "its access tokens were revoked on this device"
        } else {
            "its access to this device is NOT revoked yet (Burrata revokes it as soon as sharing is on here)"
        };
        let kept = if shared == 0 {
            ""
        } else {
            " It shares a sign-in with another linked device, and that sign-in was kept: to shut it out, remove that other device too and link it again."
        };
        let _ = self.sync_now(None).await;
        Ok(
            json!({"state": "removed", "deviceId": id, "tokensRevoked": sign_ins.len() - pending,
            "tokensPending": pending, "tokensShared": shared,
            "note": format!("Its sync stopped everywhere and {access}; every other device that holds one revokes it as the removal reaches it. Secrets it already received are not recalled: change the passwords or keys of its connections if it is lost.{kept}")}),
        )
    }

    /// Take a removal back on this device so the device can be paired again
    /// (the person still has to link it and confirm the code). Local only.
    pub fn forget_removal(&self, who: &str) -> Result<Value, CommandError> {
        let known: Vec<String> = self
            .store
            .sync_records_of_kind(KIND_REMOVAL)
            .map_err(fail)?
            .into_iter()
            .map(|(k, _, _)| k)
            .collect();
        let id = if known.iter().any(|k| k == who) {
            who.to_owned()
        } else {
            self.resolve_device(who)?
        };
        let had = self.store.sync_device_removed(&id).map_err(fail)?;
        if !had && !known.contains(&id) {
            return Err(fail("that device was not removed"));
        }
        for meta in [
            format!("removed:{id}"),
            format!("seq:{id}"),
            format!("approved:{id}"),
        ] {
            let _ = self.store.sync_delete_meta(&meta);
        }
        let _ = self.store.sync_delete_local(KIND_REMOVAL, &id);
        Ok(json!({"cleared": id,
            "note": "Link the device again from Share on network and confirm the code. Do the same on every other device that should accept it."}))
    }

    /// Revoke hub admissions that were never redeemed within their window.
    fn sweep_admissions(&self) {
        let Some(minter) = self.minter.get() else {
            return;
        };
        let Ok(Some(text)) = self.store.sync_meta("admit_pending") else {
            return;
        };
        let list: Vec<Value> = serde_json::from_str(&text).unwrap_or_default();
        let now = chrono::Utc::now().timestamp();
        let mut keep = Vec::new();
        for entry in list {
            let device = entry["device"].as_str().unwrap_or_default().to_owned();
            let redeemed = self
                .store
                .sync_meta(&format!("admit-redeemed:{device}"))
                .ok()
                .flatten()
                .is_some();
            if redeemed {
                continue;
            }
            if entry["expires"].as_i64().unwrap_or(0) < now {
                if let Some(token) = entry["token"].as_str() {
                    let _ = minter.revoke(token);
                }
                continue;
            }
            keep.push(entry);
        }
        let _ = self
            .store
            .sync_set_meta("admit_pending", &Value::Array(keep).to_string());
    }

    // Keep the service alive for removal checks inside the gated store task.
    // Even a failed page may have committed before a final playlist rebuild failed.
    fn removal_check(&self, ops: &[SyncOp], probe: bool) -> Option<Arc<Self>> {
        if probe
            || ops
                .iter()
                .any(|op| matches!(op.kind.as_str(), KIND_REMOVAL | KIND_DEVICE))
        {
            self.service.upgrade()
        } else {
            None
        }
    }

    /// Make every removal final on this device, whichever device removed it:
    /// a permanent marker, no pins, no sealing, no sync link, and its access
    /// tokens revoked here (the hub holds the token the removed phone uses).
    /// A removal counts only with a certificate signed by this device or by a
    /// trusted device that is not a hub. Returns the number of tokens revoked.
    fn apply_removals(&self) {
        self.flush_revocations();
        let (Ok(me), Ok(certs), Ok(trusted)) = (
            self.device_id(),
            self.store.sync_records_of_kind(KIND_REMOVAL),
            self.trusted_devices(),
        ) else {
            return;
        };
        let my_sigkey = self.keys().map(|k| k.sign_public_hex()).ok();
        let mut targets: Vec<String> = Vec::new();
        for (target, _, cert) in &certs {
            let (Some(by), Some(at), Some(sig)) = (
                cert["by"].as_str(),
                cert["at"].as_i64(),
                cert["sig"].as_str(),
            ) else {
                continue;
            };
            if by == target || at <= self.trust_epoch(target) {
                continue; // or a certificate from before the device was paired again
            }
            let sigkey = if by == me {
                my_sigkey.clone()
            } else {
                trusted.get(by).filter(|t| !t.hub).map(|t| t.sigkey.clone())
            };
            if sigkey.is_some_and(|k| seal::verify(&k, &removal_message(target, by, at), sig)) {
                targets.push(target.clone());
            }
        }
        // Pending revocations of devices removed earlier are retried too.
        for key in self.store.sync_meta_keys("link:").unwrap_or_default() {
            let id = key.trim_start_matches("link:").to_owned();
            if self.store.sync_device_removed(&id).unwrap_or(false) {
                targets.push(id);
            }
        }
        for key in self.store.sync_meta_keys("admit:").unwrap_or_default() {
            let id = key.trim_start_matches("admit:").to_owned();
            if self.store.sync_device_removed(&id).unwrap_or(false) {
                targets.push(id);
            }
        }
        targets.sort();
        targets.dedup();
        for id in &targets {
            // Queued before the removal counts as done: the library's note of a
            // sign-in does not survive a Replace restore. The note stays until a
            // revoke worked here.
            let sign_ins = self.sign_ins_of(&targets, id).map(|(own, _)| own);
            for token in sign_ins.iter().flatten() {
                let _ = self.queue_revocation(token);
            }
            let revoker = self.revoker();
            for key in [format!("link:{id}"), format!("admit:{id}")] {
                // Unknown sign-ins keep their notes; the next sweep tries again.
                let (Ok(sign_ins), Ok(Some(bound))) = (&sign_ins, self.store.sync_meta(&key))
                else {
                    continue;
                };
                let token = token_of(&bound);
                // One another device still uses is only forgotten here.
                if !sign_ins.iter().any(|t| t == token)
                    || revoker.as_ref().is_some_and(|r| r.revoke(token).is_ok())
                {
                    let _ = self.store.sync_delete_meta(&key);
                }
            }
            let _ = self.store.sync_set_meta(&format!("removed:{id}"), "1");
            let _ = self.stop_link(
                &id,
                "this device was removed from the sync group",
                SyncPeerStop::Removed,
            );
            for meta in [
                format!("member:{id}"),
                format!("approved:{id}"),
                format!("hubgrant:{id}"),
            ] {
                let _ = self.store.sync_delete_meta(&meta);
            }
            // Nothing this device sealed for it stays.
            if let Ok(sealed) = self.store.sync_records_of_kind(KIND_SEALED) {
                for (key, _, _) in sealed {
                    if key.ends_with(&format!("/{id}")) {
                        let _ = self.store.sync_delete_local(KIND_SEALED, &key);
                    }
                }
            }
        }
        self.flush_revocations();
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
        if caller.connections_only && matches!(op.as_str(), "hubs" | "admit" | "receive_hub") {
            return Err(denied("this token can only sync connections directly"));
        }
        match op.as_str() {
            "hello" => {
                let keys = self.keys()?;
                let id = self.device_id()?;
                let challenge = args["challenge"]
                    .as_str()
                    .unwrap_or_default()
                    .chars()
                    .take(64)
                    .collect::<String>();
                let seq = self.my_seq();
                Ok(json!({
                    "deviceId": id, "name": self.own_name(), "protocol": PROTOCOL, "hub": self.hub, "seq": seq,
                    "groupId": self.store.sync_group_id_if_any().map_err(fail)?,
                    "pubkey": keys.public_hex(), "sigkey": keys.sign_public_hex(),
                    "proof": keys.sign(&hello_message(&challenge, &id, self.hub, seq)),
                }))
            }
            "request" | "confirm" | "exchange" | "request_v2" | "confirm_v2" | "exchange_v2"
            | "request_v3" | "confirm_v3" | "exchange_v3" => Err(fail(
                "the other device runs an incompatible sync version; update it",
            )),
            "request_v4" => self.peer_request(&caller, &args),
            "confirm_v4" => self.peer_confirm(&caller, &args),
            "exchange_v4" => self.peer_exchange(&caller, &args).await,
            "wait" => self.peer_wait(&caller, &args).await,
            "beats" => self.peer_beats(&caller, &args).await,
            "hubs" => self.peer_hubs(&caller, &args).await,
            "admit" => self.peer_admit(&caller, &args),
            "receive_hub" => self.peer_receive_hub(&caller, &args).await,
            "unlink" => {
                let id = args["deviceId"].as_str().unwrap_or_default();
                self.require_link_owner(&caller, id)?;
                let who = self
                    .store
                    .sync_peer(id)
                    .ok()
                    .flatten()
                    .map(|p| p.name)
                    .unwrap_or_else(|| "The other device".into());
                let reason = format!("{who} stopped syncing with this device");
                let stop = || {
                    self.stop_link(id, &reason, SyncPeerStop::Remote)
                        .map_err(fail)
                };
                inline(&stop)?;
                // Not confirmed while a step on this link still runs: the other device
                // then says it again later.
                let _gate = exchange_slot(&self.gate, Duration::from_secs(30)).await?;
                self.require_link_owner(&caller, id)?;
                inline(stop)?;
                inline(|| self.finish_pages(Some(id)));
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
        // One live grant per device: a repeated call replaces (and revokes) the old one.
        let prior = self.store.sync_meta(&format!("admit:{id}")).map_err(fail)?;
        let mut pending: Vec<Value> = self
            .store
            .sync_meta("admit_pending")
            .map_err(fail)?
            .and_then(|v| serde_json::from_str(&v).ok())
            .unwrap_or_default();
        if let Some(old) = prior
            .as_deref()
            .and_then(|g| g.split_once('|'))
            .map(|(t, _)| t.to_owned())
        {
            if self
                .store
                .sync_meta(&format!("admit-redeemed:{id}"))
                .map_err(fail)?
                .is_none()
            {
                let _ = minter.revoke(&old);
            }
            pending.retain(|p| p["device"].as_str() != Some(id));
        }
        if pending.len() >= 8 {
            return Err(fail(
                "too many pending admissions on this hub; try again in a few minutes",
            ));
        }
        let (token_id, token) = minter.mint_owner(&format!("Sync: {name}")).map_err(fail)?;
        let expires = chrono::Utc::now().timestamp() + 600;
        self.store
            .sync_set_meta(&format!("admit:{id}"), &format!("{token_id}|{expires}"))
            .map_err(fail)?;
        self.store
            .sync_delete_meta(&format!("admit-redeemed:{id}"))
            .map_err(fail)?;
        pending.push(json!({"device": id, "token": token_id, "expires": expires}));
        self.store
            .sync_set_meta("admit_pending", &Value::Array(pending).to_string())
            .map_err(fail)?;
        Ok(json!({"hubId": self.device_id()?, "hubName": self.own_name(), "token": token}))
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
            let Some(conn) = self.selected_connection(&dir_id) else {
                continue;
            };
            let pins = self.pinned_full(&hub);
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
                "fingerprint": conn.fingerprint.map(|f| f.to_string()), "token": reply["token"],
                "hubPubkey": pins.as_ref().map(|p| p.0.clone()), "hubSigkey": pins.as_ref().map(|p| p.1.clone())}),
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
            let hub = self.is_hub(&p.peer_id);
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
        self.join_grant(a, &link.categories, &link.peer_id).await?;
        Ok(json!({"ok": true}))
    }

    /// Join a hub with a grant (address, pin, minted token) without a code.
    async fn join_grant(
        &self,
        grant: &Value,
        categories: &[String],
        introducer: &str,
    ) -> Result<(), CommandError> {
        let address = burrata_remote::pairing::normalize_address(
            grant["address"].as_str().unwrap_or_default(),
        )
        .map_err(fail)?;
        let token = grant["token"]
            .as_str()
            .filter(|t| !t.is_empty())
            .ok_or_else(|| fail("bad grant"))?;
        let hub_name = grant["hubName"].as_str().unwrap_or("Hub").to_owned();
        // A hub is introduced once, by a device pinned here over a confirmed
        // link that is not itself a hub, with the hub keys it pinned. Nothing
        // is stored or published as an endorsement; the hub must still prove
        // those exact keys and its hub role with its own signature before
        // anything is dialled for real, and the role is pinned from that proof.
        let offered = grant["hubId"].as_str().unwrap_or_default();
        let (Some(pubkey), Some(sigkey)) = (
            grant["hubPubkey"].as_str().filter(|k| k.len() == 64),
            grant["hubSigkey"].as_str().filter(|k| k.len() == 64),
        ) else {
            return Err(fail("that hub is not a device of this group"));
        };
        if offered.is_empty()
            || self.pinned_full(introducer).is_none()
            || self.is_hub(introducer)
            || self.store.sync_device_removed(offered).map_err(fail)?
        {
            return Err(fail("that hub is not a device of this group"));
        }
        let known = (pubkey.to_owned(), sigkey.to_owned());
        let dir_id = self
            .peers
            .add(&hub_name, &address, grant["fingerprint"].as_str(), token)
            .map_err(fail)?;
        let joined = self
            .join_grant_dialed(&dir_id, offered, known, &hub_name, categories)
            .await;
        if joined.is_ok() {
            let _ = self
                .store
                .sync_set_meta(&format!("introduced:{offered}"), introducer);
        }
        if joined.is_err() {
            // An address and token that did not check out are not kept.
            let _ = self.peers.remove(&dir_id);
        }
        joined
    }

    async fn join_grant_dialed(
        &self,
        dir_id: &str,
        offered: &str,
        known: (String, String),
        hub_name: &str,
        categories: &[String],
    ) -> Result<(), CommandError> {
        let client = self.dial(dir_id)?;
        let challenge = hex(&ring_random::<16>()?);
        let hello = client
            .call_tool(
                "device_sync_peer",
                json!({"op":"hello","challenge": challenge}),
            )
            .await
            .map_err(remote_error)?;
        require_protocol(&hello)?;
        let proven = verified_hello(&hello, &challenge)?;
        let (hub_pubkey, hub_sigkey) = (proven.pubkey.clone(), proven.sigkey.clone());
        let hub_id = hello["deviceId"]
            .as_str()
            .ok_or_else(|| fail("bad reply"))?
            .to_owned();
        if hub_id != offered || !proven.hub || known.0 != hub_pubkey || known.1 != hub_sigkey {
            return Err(fail("the hub is not the device that was offered"));
        }
        // Only the owner replaces a pinned identity, never an introduction.
        if self.identity_changed(&hub_id, &hub_pubkey, &hub_sigkey, true)? {
            return Err(identity_refused(hub_name));
        }
        let nonce = hex(&ring_random::<16>()?);
        client
            .call_tool(
                "device_sync_peer",
                self.request_args(&nonce, categories.to_vec())?,
            )
            .await
            .map_err(remote_error)?;
        let reply = client
            .call_tool(
                "device_sync_peer",
                json!({"op":"confirm_v4","deviceId": self.device_id()?,"proof":"admitted",
                    "endorsement": self.keys()?.sign(&endorse_message(&hub_id, &hub_pubkey, &hub_sigkey))}),
            )
            .await
            .map_err(remote_error)?;
        self.accept_confirm_reply(&hub_id, &proven, &reply, false)?;
        let agreed: Vec<String> = serde_json::from_value(reply["categories"].clone())
            .unwrap_or_else(|_| categories.to_vec());
        self.store
            .sync_peer_activate(&hub_id, hub_name, &agreed, "initiator")
            .map_err(fail)?;
        self.store
            .sync_set_meta(&format!("peer_ref:{hub_id}"), dir_id)
            .map_err(fail)?;
        self.first_sync(&hub_id).await?;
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
        if self.is_hub(member_id) {
            return Ok(());
        }
        let have: Vec<String> = mine.iter().map(|(id, _, _)| id.clone()).collect();
        let reply = client
            .call_tool("device_sync_peer", json!({"op":"hubs","have": have}))
            .await
            .map_err(remote_error)?;
        for grant in reply["grants"].as_array().cloned().unwrap_or_default() {
            let _ = self.join_grant(&grant, categories, member_id).await;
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
            let Some(conn) = self.selected_connection(&hub_dir) else {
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
            let pins = self.pinned_full(&hub);
            grant["hubPubkey"] = json!(pins.as_ref().map(|p| p.0.clone()));
            grant["hubSigkey"] = json!(pins.as_ref().map(|p| p.1.clone()));
            let _ = client
                .call_tool("device_sync_peer", json!({"op":"receive_hub", "hubId": grant["hubId"], "hubName": grant["hubName"],
                    "address": grant["address"], "fingerprint": grant["fingerprint"], "token": grant["token"],
                    "hubPubkey": grant["hubPubkey"], "hubSigkey": grant["hubSigkey"]}))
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
        if caller.connections_only && categories.iter().any(|c| c != CATEGORY_CONNECTIONS) {
            return Err(denied("this token can only sync connections"));
        }
        let (pubkey, sigkey) = (
            a["pubkey"]
                .as_str()
                .filter(|k| k.len() == 64)
                .unwrap_or_default()
                .to_owned(),
            a["sigkey"]
                .as_str()
                .filter(|k| k.len() == 64)
                .unwrap_or_default()
                .to_owned(),
        );
        if pubkey.is_empty() || sigkey.is_empty() {
            return Err(CommandError::invalid_argument(
                "the request carries no device keys",
            ));
        }
        if self.store.sync_device_removed(peer_id).map_err(fail)? {
            return Err(denied("that device was removed from this group"));
        }
        let hub = a["hub"].as_bool().unwrap_or(false);
        let seq = a["seq"].as_u64().unwrap_or(0);
        if !seal::verify(
            &sigkey,
            &hello_message(nonce, peer_id, hub, seq),
            a["rolesig"].as_str().unwrap_or_default(),
        ) {
            return Err(fail("the other device could not prove its identity"));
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
        let vouched = self.admission_ok(peer_id, &caller.device_id)?;
        // Other keys than the pinned ones always wait for the owner of this device.
        let identity_changed = self.identity_changed(peer_id, &pubkey, &sigkey, hub)?;
        if vouched && identity_changed {
            return Err(identity_refused(&name));
        }
        let admitted = vouched
            || (!identity_changed
                && a["autoJoin"].as_bool() == Some(true)
                && self.freshly_paired(caller, peer_id));
        let mut inner = self.inner.lock().map_err(|_| fail("busy"))?;
        inner.incoming.retain(|_, r| r.expires > Instant::now());
        if let Some(existing) = inner.incoming.get(peer_id) {
            if existing.token_device != caller.device_id {
                return Err(denied(
                    "another device already has a pending request for that id",
                ));
            }
        }
        if inner.incoming.len() >= 16 && !inner.incoming.contains_key(peer_id) {
            return Err(fail("too many pending sync requests"));
        }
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
                pubkey,
                sigkey,
                hub,
                seq,
                expires: Instant::now() + CODE_TTL,
                accepted: admitted,
                admitted,
                identity_changed,
                replace_identity: false,
                attempts: 0,
            },
        );
        Ok(json!({"state": "pending", "admitted": admitted}))
    }

    /// An own device the owner has just paired (redeemed a pairing code a moment ago) joins the
    /// sync group without a request/accept/confirm round: adding it was the owner's decision.
    fn freshly_paired(&self, caller: &Caller, peer_id: &str) -> bool {
        const FRESH_SECONDS: i64 = 600;
        caller.owner
            && !self.store.sync_device_removed(peer_id).unwrap_or(true)
            && self
                .minter
                .get()
                .and_then(|m| m.token_age_seconds(&caller.device_id))
                .is_some_and(|age| (0..=FRESH_SECONDS).contains(&age))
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
        // Checked again: another link may have pinned this id since the request.
        let replacing = self.identity_changed(&req.peer_id, &req.pubkey, &req.sigkey, req.hub)?;
        if replacing && !req.replace_identity {
            return Err(identity_refused(&req.name));
        }
        let categories = match &req.narrowed {
            Some(n) => intersect(&req.categories, n),
            None => req.categories.clone(),
        };
        // The host may have narrowed the token after the request was made.
        if caller.connections_only && categories.iter().any(|c| c != CATEGORY_CONNECTIONS) {
            return Err(denied("this token can only sync connections"));
        }
        req.attempts += 1;
        let vouched = req.admitted && presented == "admitted";
        if vouched {
            let _ = self
                .store
                .sync_set_meta(&format!("admit-redeemed:{}", req.peer_id), "1");
        }
        if !vouched && !proof_ok(&req.nonce, &req.code, &presented) {
            return Err(fail("that code is wrong"));
        }
        let req = inner.incoming.remove(&id).expect("present");
        drop(inner);
        let keys = self.keys()?;
        // The initiator vouches for this device's keys; we vouch for theirs.
        let their_endorsement = a["endorsement"].as_str().unwrap_or_default();
        let my_id = self.device_id()?;
        if !seal::verify(
            &req.sigkey,
            &endorse_message(&my_id, &keys.public_hex(), &keys.sign_public_hex()),
            their_endorsement,
        ) {
            return Err(fail("the other device did not vouch for this one's keys"));
        }
        if replacing {
            self.retire_identity(&req.peer_id, Some(&req.token_device))?;
        }
        self.pin_member(&req.peer_id, &req.pubkey, &req.sigkey, req.hub, req.seq)?;
        let endorsement = keys.sign(&endorse_message(&req.peer_id, &req.pubkey, &req.sigkey));
        // Joining adds the device to this one's group (or founds it).
        let group = match (&req.group, self.store.sync_group_id_if_any().map_err(fail)?) {
            (_, Some(ours)) => ours,
            (Some(theirs), None) => {
                self.store.sync_adopt_group(theirs).map_err(fail)?;
                theirs.clone()
            }
            (None, None) => self.store.sync_group_id().map_err(fail)?,
        };
        self.store
            .sync_peer_activate(&req.peer_id, &req.name, &categories, "responder")
            .map_err(fail)?;
        self.store
            .sync_set_meta(&format!("link:{}", req.peer_id), &req.token_device)
            .map_err(fail)?;
        Ok(
            json!({"ok": true, "name": self.own_name(), "deviceId": self.device_id()?, "categories": categories, "groupId": group,
                "endorsement": endorsement, "endorser": my_id}),
        )
    }

    async fn peer_exchange(&self, caller: &Caller, a: &Value) -> Result<Value, CommandError> {
        let id = a["from"].as_str().unwrap_or_default().to_owned();
        inline(|| self.require_link_owner(caller, &id))?;
        let (peer_vv, ops) = exchange_page(a, &id)?;
        let running = self.stops.admit(&id);
        let began = Instant::now();
        let mut gate = exchange_slot(&self.gate, Duration::from_secs(30)).await?;
        let gate_wait = began.elapsed();
        // The gate is held from here to the reply, so a stop waits for all of it.
        let link = inline(|| -> Result<SyncPeer, CommandError> {
            running.check().map_err(fail)?;
            self.require_link_owner(caller, &id)?;
            if self.store.sync_device_removed(&id).map_err(fail)? {
                self.stop_link(
                    &id,
                    "this device was removed from the sync group",
                    SyncPeerStop::Removed,
                )
                .map_err(fail)?;
                return Err(fail(
                    "device sync link is not active: this device was removed from the group",
                ));
            }
            // A device that stopped the link on its own side and now calls again has resumed it.
            if self.stopped_by(&id) == "them" {
                self.store
                    .sync_peer_resume(&id, true, || running.check())
                    .map_err(fail)?;
            }
            self.link(&id)
        })?;
        let sealed_in = ops.iter().any(|op| op.kind == KIND_SEALED && !op.deleted);
        let ops_in = ops.len();
        // Only the first page of a session needs a full local snapshot.
        let first = !a["continue"].as_bool().unwrap_or(false);
        let removals = self.removal_check(&ops, first);
        let publish = removals.is_some();
        // Membership and sealed sign-ins are written directly as sync records;
        // a Connections-only link never needs a local library snapshot.
        let collect = first && link.categories.iter().any(|c| c != CATEGORY_CONNECTIONS);
        let (permissions, check) = self.page_permissions(&id)?;
        let categories = peer_categories(&link, &peer_vv, permissions);
        let peer = id.clone();
        let shown = self.shown.get().cloned();
        let more_in = a["more"] == true;
        let mut cleanup = fast::Finish::new(&self.fast, &id);
        let step = running.clone();
        let (outcome, next) = on_store_gated(&self.store, gate, move |s| {
            #[cfg(all(target_os = "android", debug_assertions))]
            let _sync_io = android_sync_io::sample("responder_apply");
            step.check()?;
            if first {
                s.sync_admit_peer(&peer)?;
            }
            let outcome = s.sync_apply_page_checked(
                &peer,
                permissions.connections,
                &ops,
                &categories,
                collect,
                more_in,
                &check,
            );
            if let Some(sync) = removals {
                sync.apply_removals();
            }
            let outcome = outcome?;
            if let Some(shown) = &shown {
                shown.note(outcome.shown);
            }
            Ok::<_, String>(outcome)
        })
        .await?;
        gate = next;
        self.fast.rebuild.notify_one();
        let outcome = outcome.map_err(fail)?;
        running.check().map_err(fail)?;
        let applied = began.elapsed();
        if sealed_in {
            // Secrets sealed for this device are stored: open them now, not at the next tick.
            self.wake.notify_one();
        }
        {
            let (id, peer_vv) = (id.clone(), peer_vv.clone());
            let step = running.clone();
            let (progress, next) = on_store_gated(&self.store, gate, move |s| {
                step.check()?;
                s.sync_peer_progress(&id, Some(&peer_vv), outcome.conflicts as i64, None)
            })
            .await?;
            gate = next;
            progress.map_err(fail)?;
        }
        inline(|| self.note_skew(&id, outcome.skewed > 0));
        // Exchange begins with a permissions probe. Membership may arrive on any page.
        if publish {
            inline(|| {
                let _ = self.publish_device();
            });
            // sync_apply_with already collected local changes before merging.
            // publish_device writes its record directly. A second snapshot
            // here needlessly rescans every playlist while other peers wait.
        }
        // Collecting a large local library can take time. Read the current
        // permission again before selecting data to disclose to the peer.
        let (permissions, check) = self.page_permissions(&id)?;
        let send_categories = peer_categories(&link, &peer_vv, permissions);
        let peer = id.clone();
        running.check().map_err(fail)?;
        let at = self.fast.snapshot(
            &running,
            send_categories.clone(),
            self.store.sync_restore_epoch(),
        );
        let can_wait = self.fast.ready()
            && self.wait_rights(caller, &running).is_ok()
            && send_categories.iter().any(|c| c != CATEGORY_CONNECTIONS);
        let beats = shares_beats(&send_categories);
        let step = running.clone();
        let select_check = check.clone();
        let (served, _gate) = on_store_gated(&self.store, gate, move |s| {
            step.check()?;
            #[cfg(all(target_os = "android", debug_assertions))]
            let _sync_io = android_sync_io::sample("responder_select");
            select_check()?;
            let (out, more) = s.sync_ops_for_peer(&peer, &peer_vv, &send_categories, BATCH)?;
            Ok::<_, String>((out, more, s.sync_vv_for(&peer)?))
        })
        .await?;
        let (out, more, vv) = served.map_err(fail)?;
        let vv = wire_vv(vv, permissions);
        if began.elapsed() > Duration::from_secs(10) {
            eprintln!(
                "device sync: served an exchange of {ops_in} ops in {:?} (waited {gate_wait:?} for the gate, applied by {applied:?})",
                began.elapsed()
            );
        }
        let mut reply = json!({"protocol":PROTOCOL,"vv": vv, "ops": out, "more": more});
        if can_wait {
            reply["at"] = json!(at);
            reply["wait"] = json!(true);
        }
        if beats {
            // This version answers `beats`; one without it is never asked.
            reply["beats"] = json!(true);
        }
        #[cfg(test)]
        if let Some(before_reply) = self.before_reply.get() {
            before_reply(self, &reply);
        }
        self.release_envelopes(&mut reply, more_in)?;
        self.note_progress(&id, ops_in, reply["ops"].as_array().map_or(0, Vec::len));
        check().map_err(fail)?;
        cleanup.done();
        Ok(reply)
    }

    /// One page of beats each way. Apart from the exchange: it holds the store for a
    /// moment only and never comes before other records.
    async fn peer_beats(&self, caller: &Caller, a: &Value) -> Result<Value, CommandError> {
        let id = a["from"].as_str().unwrap_or_default().to_owned();
        inline(|| self.require_link_owner(caller, &id))?;
        let (peer_vv, _) = exchange_page(a, &id)?;
        let running = self.stops.admit(&id);
        let gate = exchange_slot(&self.gate, Duration::from_secs(30)).await?;
        let link = inline(|| -> Result<SyncPeer, CommandError> {
            running.check().map_err(fail)?;
            self.require_link_owner(caller, &id)?;
            if self.store.sync_device_removed(&id).map_err(fail)? {
                return Err(fail("device sync link is not active"));
            }
            self.link(&id)
        })?;
        let (permissions, check) = self.page_permissions(&id)?;
        if !shares_beats(&peer_categories(&link, &peer_vv, permissions)) {
            return Ok(json!({}));
        }
        let theirs = a["beats"].clone();
        let select_check = check.clone();
        let (part, _gate) = on_store_gated(&self.store, gate, move |s| {
            apply_beats(s, &id, &theirs, &select_check)?;
            select_check()?;
            beats_part(s, &id, Some(&theirs))
        })
        .await?;
        let reply = json!({"beats": part.map_err(fail)?});
        check().map_err(fail)?;
        Ok(reply)
    }

    // -------------------------------------------------------- initiator side

    /// Why a saved connection was not found.
    fn not_paired(&self) -> CommandError {
        fail(match self.peers.check() {
            Ok(()) => "that device is not paired with this one".to_owned(),
            Err(damaged) => damaged,
        })
    }

    fn dial(&self, directory_id: &str) -> Result<RemoteClient, CommandError> {
        let connection = self
            .selected_connection(directory_id)
            .ok_or_else(|| self.not_paired())?;
        // One batch can wait behind the peer's other exchange (it handles one at a time), so a batch gets
        // far longer than an ordinary call before the sync gives up on it.
        RemoteClient::new(&connection)
            .map(|client| client.with_call_timeout(BATCH_CALL_TIMEOUT))
            .map_err(remote_error)
    }

    fn resolve_directory(&self, peer: &str) -> Result<DirPeer, CommandError> {
        self.peers.check().map_err(fail)?;
        pick(&self.peers.list(), peer, |p| p.id == peer, |p| &p.name)?
            .ok_or_else(|| CommandError::new(ErrorCode::NotFound, "no paired device by that name"))
    }

    /// Dial this device through `dir_id` from now on. The entry of an earlier pairing
    /// with the same device, now proven by its keys, is forgotten.
    fn use_directory(&self, peer_id: &str, dir_id: &str) -> Result<(), CommandError> {
        let key = format!("peer_ref:{peer_id}");
        let old = self.store.sync_meta(&key).map_err(fail)?;
        self.store.sync_set_meta(&key, dir_id).map_err(fail)?;
        let Some(old) = old.filter(|old| old != dir_id) else {
            return Ok(());
        };
        for other in self.store.sync_meta_keys("peer_ref:").map_err(fail)? {
            if self.store.sync_meta(&other).map_err(fail)?.as_ref() == Some(&old) {
                return Ok(());
            }
        }
        // A leftover entry is harmless: it is only listed twice.
        let _ = self.forget_directory(&old);
        Ok(())
    }

    fn forget_directory(&self, dir_id: &str) -> Result<(), CommandError> {
        self.peers.remove(dir_id).map_err(fail)?;
        for key in [format!("routes:{dir_id}"), format!("sync-network:{dir_id}")] {
            let _ = self.store.sync_delete_meta(&key);
        }
        Ok(())
    }

    /// The paired devices this one could sync with, with hub hints.
    pub async fn candidates(&self) -> Vec<Value> {
        probe_candidates(self.peers.list(), |peer_id| async move {
            let client = self.dial(&peer_id).ok()?;
            let hello = client
                .call_tool("device_sync_peer", json!({"op":"hello"}))
                .await
                .ok()?;
            Some(hello["hub"].as_bool() == Some(true))
        })
        .await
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
        // Do not use up a pairing code when the result cannot be saved.
        self.peers.check()?;
        let tailnet = code.trim().is_empty();
        let code = if tailnet {
            String::new()
        } else {
            burrata_remote::pairing::normalize_code(code)?
        };
        let mut fingerprint = fingerprint
            .map(burrata_remote::Fingerprint::parse)
            .transpose()?;
        // A typed number alone is enough: the device showing it answers a search
        // of the local network with its address and the certificate to pin.
        let mut found = Vec::new();
        if addresses.is_empty() {
            let host = burrata_remote::discover::find(code.clone()).await?;
            fingerprint = Some(host.fingerprint);
            found.push(host.address);
        }
        let addresses = if found.is_empty() {
            addresses
        } else {
            &found[..]
        };
        let mut last = "Enter the other device's address.".to_owned();
        for address in addresses {
            let address = burrata_remote::pairing::normalize_address(address)?;
            let attempt = if tailnet {
                burrata_remote::RemoteClient::pair_tailnet(&address, fingerprint, &self.own_name())
                    .await
            } else {
                burrata_remote::RemoteClient::pair(&address, fingerprint, &code, &self.own_name())
                    .await
            };
            match attempt {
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

    /// Pair with a server from the text a person has: a pairing link (`burrata://pair?...` or the
    /// https `#pair=` link, also inside the whole text `burrata-daemon pair` printed), a typed
    /// number (searched on this network, the tailnet and servers seen before), or an address and
    /// code. This device only dials out: its own "Share on network" can stay off. Returns the
    /// paired device's id (`peer`), which `start_device_sync` and `unlink_server` take.
    pub async fn link_device(&self, args: &Value) -> Result<Value, String> {
        let payload = resolve_pairing(args).await?;
        let fingerprint = payload.fingerprint.map(|f| f.to_string());
        let mut paired = self
            .pair_peer(&payload.addresses, &payload.code, fingerprint.as_deref())
            .await
            .map_err(explain_pin_mismatch)?;
        paired["kind"] = json!("device");
        paired["address"] = json!(payload.addresses.first());
        // Own devices sync once added: join the sync group in the same step (the owner just paired
        // this device). Pass `sync: false` to link without syncing.
        if args["sync"].as_bool() != Some(false) {
            if let Some(peer) = paired["peer"].as_str().map(str::to_owned) {
                match self.join_group(&peer).await {
                    Ok(joined) => paired["sync"] = joined,
                    Err(error) => paired["syncError"] = json!(error.message),
                }
            }
        }
        Ok(paired)
    }

    /// Request, auto-accept and confirm in one step for a device the owner just paired; falls back
    /// to "awaiting-code" (the other device must accept) when it did not auto-accept.
    pub async fn join_group(&self, peer: &str) -> Result<Value, CommandError> {
        let all: Vec<String> = ALL_CATEGORIES.iter().map(|c| c.to_string()).collect();
        let started = self.start_with(peer, all, false, true).await?;
        if started["admitted"].as_bool() != Some(true) {
            return Ok(started);
        }
        let peer_id = started["peerId"].as_str().unwrap_or(peer).to_owned();
        self.confirm(&peer_id, "").await
    }

    /// The devices this one dials out to (servers and other devices it paired as a client).
    /// The `get_server_link_status` answer for devices. A damaged pairing list
    /// is reported, never shown as nothing paired.
    fn linked_devices_report(&self) -> Result<Value, CommandError> {
        let problem = self.pairing_error();
        let devices = self.linked_devices();
        match problem {
            Some(error) if devices.is_empty() => Err(fail(error)),
            Some(error) => Ok(json!({"devices": devices, "pairingError": error})),
            None => Ok(json!({"devices": devices})),
        }
    }

    /// Why the saved pairing list cannot be read, if it cannot.
    pub fn pairing_error(&self) -> Option<String> {
        self.peers.check().err()
    }

    pub fn linked_devices(&self) -> Vec<Value> {
        self.peers
            .list()
            .into_iter()
            .map(|p| json!({"peer": p.id, "name": p.name}))
            .collect()
    }

    /// Forget a linked device and its token. Synced data stays; sync with it stops.
    pub fn unlink_device(&self, peer: &str) -> Result<Value, CommandError> {
        let dir = self.resolve_directory(peer)?;
        self.forget_directory(&dir.id)?;
        Ok(json!({"unlinked": {"peer": dir.id, "name": dir.name}}))
    }

    /// Ask the owner of a linked server to let this device sync with it (the server shows the
    /// request; no sharing needs to be on here).
    pub async fn request_access_from(&self, peer: &str) -> Result<Value, CommandError> {
        let dir = self.resolve_directory(peer)?;
        self.dial(&dir.id)?
            .call_tool("request_device_sync_access", json!({}))
            .await
            .map_err(remote_error)
    }

    /// `Ok(self)` for a caller at this device, a refusal for a remote token: linking dials out
    /// and stores a connection, which only a person at this device may do.
    pub fn require_local_then(self: Arc<Self>) -> Result<Arc<Self>, CommandError> {
        self.require_local()?;
        Ok(self)
    }

    /// `link_server`, `get_server_link_status` and `unlink_server` for `kind: "device"`: the
    /// servers and devices this one pairs with to sync. The app-side kinds (library, downloads)
    /// belong to the desktop.
    pub async fn server_link_tool(&self, name: &str, args: &Value) -> Result<Value, CommandError> {
        match name {
            "link_server" => self.link_device(args).await.map_err(CommandError::failed),
            "unlink_server" => self.unlink_device(
                args["peer"]
                    .as_str()
                    .filter(|p| !p.is_empty())
                    .ok_or_else(|| CommandError::invalid_argument("peer is required"))?,
            ),
            _ => self.linked_devices_report(),
        }
    }

    /// The `request` message: keys plus the role and sequence this device
    /// proves with its own signing key (bound to the request nonce).
    fn request_args(&self, nonce: &str, categories: Vec<String>) -> Result<Value, CommandError> {
        let keys = self.keys()?;
        let id = self.device_id()?;
        let seq = self.my_seq();
        Ok(
            json!({"op":"request_v4","deviceId": id,"name": self.own_name(),
            "categories": categories,"nonce": nonce,
            "pubkey": keys.public_hex(), "sigkey": keys.sign_public_hex(),
            "hub": self.hub, "seq": seq,
            "rolesig": keys.sign(&hello_message(nonce, &id, self.hub, seq)),
            "groupId": self.store.sync_group_id_if_any().map_err(fail)?}),
        )
    }

    pub async fn start(
        &self,
        peer: &str,
        categories: Vec<String>,
        dry_run: bool,
    ) -> Result<Value, CommandError> {
        self.start_with(peer, categories, dry_run, false).await
    }

    /// `auto_join`: ask the other device to accept at once because the owner just paired this
    /// device (it honours that only for a token issued a moment ago).
    async fn start_with(
        &self,
        peer: &str,
        categories: Vec<String>,
        dry_run: bool,
        auto_join: bool,
    ) -> Result<Value, CommandError> {
        let dir = self.resolve_directory(peer)?;
        let client = self.dial(&dir.id)?;
        let challenge = hex(&ring_random::<16>()?);
        let hello = client
            .call_tool(
                "device_sync_peer",
                json!({"op":"hello","challenge": challenge}),
            )
            .await
            .map_err(remote_error)?;
        require_protocol(&hello)?;
        let proven = verified_hello(&hello, &challenge)?;
        let peer_id = hello["deviceId"]
            .as_str()
            .ok_or_else(|| fail("bad reply"))?
            .to_owned();
        let hub = proven.hub;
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
        let identity_changed =
            self.identity_changed(&peer_id, &proven.pubkey, &proven.sigkey, hub)?;
        if dry_run {
            let gate = Arc::clone(&self.gate).lock_owned().await;
            let preview_categories = categories.clone();
            let (records, _gate) = on_store_gated(&self.store, gate, move |s| {
                if preview_categories.iter().any(|c| c != CATEGORY_CONNECTIONS) {
                    s.sync_collect()?;
                }
                let (ops, _) =
                    s.sync_ops_for(&BTreeMap::new(), &preview_categories, usize::MAX / 2)?;
                Ok::<_, String>(ops.len())
            })
            .await?;
            return Ok(
                json!({"dryRun": true, "peer": hello["name"], "peerId": peer_id, "hub": hub,
                "categories": categories, "records": records.map_err(fail)?}),
            );
        }
        let nonce = hex(&ring_random::<16>()?);
        let requested = client
            .call_tool("device_sync_peer", {
                let mut args = self.request_args(&nonce, categories.clone())?;
                // Replacing a known identity takes both owners and the code.
                if auto_join && !identity_changed {
                    args["autoJoin"] = json!(true);
                }
                args
            })
            .await
            .map_err(remote_error)?;
        let admitted = !identity_changed && requested["admitted"].as_bool() == Some(true);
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
                    seq: proven.seq,
                    pubkey: proven.pubkey.clone(),
                    sigkey: proven.sigkey.clone(),
                    admitted,
                    identity_changed,
                },
            );
        Ok(
            json!({"state": if admitted { "accepted" } else { "awaiting-code" }, "peerId": peer_id, "hub": hub, "admitted": admitted,
            "identityChanged": identity_changed,
            "next": "Accept the request on the other device, then enter the code it shows here."}),
        )
    }

    pub async fn confirm(&self, peer: &str, code: &str) -> Result<Value, CommandError> {
        self.confirm_with(peer, code, false).await
    }

    /// `replace_identity`: the owner of this device accepts that the other one no longer
    /// has the keys it was linked with here.
    pub async fn confirm_with(
        &self,
        peer: &str,
        code: &str,
        replace_identity: bool,
    ) -> Result<Value, CommandError> {
        let out = {
            let inner = self.inner.lock().map_err(|_| fail("busy"))?;
            let waiting: Vec<&Outgoing> = inner.outgoing.values().collect();
            pick(
                &waiting,
                peer,
                |o| o.peer_id == peer || o.directory_id == peer,
                |o| &o.name,
            )?
            .map(|o| {
                (
                    o.directory_id.clone(),
                    o.peer_id.clone(),
                    o.name.clone(),
                    o.categories.clone(),
                    o.nonce.clone(),
                    Hello {
                        pubkey: o.pubkey.clone(),
                        sigkey: o.sigkey.clone(),
                        hub: o.hub,
                        seq: o.seq,
                    },
                    o.admitted,
                )
            })
        };
        let Some((dir_id, peer_id, name, categories, nonce, proven, admitted)) = out else {
            return Err(fail("no sync request is waiting for a code"));
        };
        let replacing =
            self.identity_changed(&peer_id, &proven.pubkey, &proven.sigkey, proven.hub)?;
        if replacing && !replace_identity {
            return Err(identity_refused(&name));
        }
        let client = self.dial(&dir_id)?;
        let reply = client
            .call_tool(
                "device_sync_peer",
                json!({"op":"confirm_v4","deviceId": self.device_id()?,"proof": if admitted && code.trim().is_empty() { "admitted".to_owned() } else { proof(&nonce, code.trim()) },
                    "endorsement": self.keys()?.sign(&endorse_message(&peer_id, &proven.pubkey, &proven.sigkey))}),
            )
            .await
            .map_err(remote_error)?;
        // A reply on the old, now revoked token must not stop the new link.
        // Publish the new directory and activation together between exchange steps.
        let gate = Arc::clone(&self.gate).lock_owned().await;
        self.accept_confirm_reply(&peer_id, &proven, &reply, replacing)?;
        self.stops.raise(&peer_id);
        let agreed: Vec<String> =
            serde_json::from_value(reply["categories"].clone()).unwrap_or(categories);
        if let Some(group) = reply["groupId"].as_str() {
            self.store.sync_adopt_group(group).map_err(fail)?;
        }
        self.store
            .sync_peer_activate(&peer_id, &name, &agreed, "initiator")
            .map_err(fail)?;
        self.use_directory(&peer_id, &dir_id)?;
        drop(gate);
        if let Ok(mut inner) = self.inner.lock() {
            inner.outgoing.remove(&peer_id);
        }
        let finished = self.first_sync(&peer_id).await?;
        self.bring_hubs(&peer_id, &dir_id, &agreed).await;
        Ok(
            json!({"state": "active", "peerId": peer_id, "categories": agreed, "syncing": !finished}),
        )
    }

    pub fn accept(
        &self,
        peer: Option<&str>,
        accept: bool,
        narrowed: Option<Vec<String>>,
    ) -> Result<Value, CommandError> {
        self.accept_with(peer, accept, narrowed, false)
    }

    /// `replace_identity`: the owner of this device accepts that the other one no longer
    /// has the keys it was linked with here.
    pub fn accept_with(
        &self,
        peer: Option<&str>,
        accept: bool,
        narrowed: Option<Vec<String>>,
        replace_identity: bool,
    ) -> Result<Value, CommandError> {
        let mut inner = self.inner.lock().map_err(|_| fail("busy"))?;
        let key = match peer {
            Some(p) => {
                let waiting: Vec<&Incoming> = inner.incoming.values().collect();
                pick(&waiting, p, |r| r.peer_id == p, |r| &r.name)?.map(|r| r.peer_id.clone())
            }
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
        if req.identity_changed && !replace_identity {
            return Err(identity_refused(&req.name));
        }
        req.replace_identity = replace_identity;
        req.accepted = true;
        req.narrowed = narrowed;
        Ok(json!({"state": "accepted", "next": "Tell the other device the code shown here."}))
    }

    /// Exchange with one peer (or every active initiator link) now.
    /// How long confirming a link waits for its first sync before handing it to the background loop.
    pub fn set_first_sync_wait(&self, wait: Duration) {
        self.first_sync_wait_ms.store(
            wait.as_millis() as u64,
            std::sync::atomic::Ordering::Relaxed,
        );
    }

    pub fn set_max_rounds(&self, rounds: usize) {
        self.max_rounds
            .store(rounds, std::sync::atomic::Ordering::Relaxed);
    }

    fn claim_exchange<'a>(
        &'a self,
        peer_id: &'a str,
    ) -> Result<Option<ActiveExchange<'a>>, CommandError> {
        let mut all = self.progress.lock().map_err(|_| fail("busy"))?;
        if all.get(peer_id).is_some_and(|p| p.active) {
            return Ok(None);
        }
        *all.entry(peer_id.to_owned()).or_default() = Progress {
            active: true,
            touched: Some(Instant::now()),
            ..Progress::default()
        };
        Ok(Some(ActiveExchange {
            service: self,
            peer_id,
        }))
    }

    fn note_progress(&self, peer_id: &str, received: usize, sent: usize) {
        if let Ok(mut all) = self.progress.lock() {
            let p = all.entry(peer_id.to_owned()).or_default();
            if !p.active && p.touched.is_none_or(|t| t.elapsed() > PROGRESS_IDLE) {
                // A peer's own exchange arriving after a quiet spell starts a new count.
                *p = Progress::default();
            }
            if received + sent > 0 {
                p.rounds += 1;
            }
            p.received += received;
            p.sent += sent;
            p.touched = Some(Instant::now());
        }
    }

    /// The link named (by id, else by a name only one link has), or every link.
    fn links_named(&self, peer: Option<&str>) -> Result<Vec<SyncPeer>, CommandError> {
        let peers = self.store.sync_peers().map_err(fail)?;
        Ok(match peer {
            Some(who) => pick(&peers, who, |p| p.peer_id == who, |p| &p.name)?
                .into_iter()
                .collect(),
            None => peers,
        })
    }

    /// The links an exchange is running on right now (for the one named, or any when `None`).
    pub fn already_syncing(&self, peer: Option<&str>) -> Vec<Value> {
        // A name two links share is left for `sync_now` to refuse.
        let peers = self.links_named(peer).unwrap_or_default();
        peers
            .into_iter()
            .filter(|p| self.is_syncing(&p.peer_id))
            .map(|p| {
                json!({"peerId": p.peer_id, "ok": true, "alreadySyncing": true, "error": null,
                    "note": "Already syncing with this device",
                    "syncing": self.progress_of(&p.peer_id, None)})
            })
            .collect()
    }

    /// Whether an exchange that this device started runs right now.
    pub fn exchanging(&self) -> bool {
        self.progress
            .lock()
            .is_ok_and(|all| all.values().any(|p| p.active))
    }

    fn is_syncing(&self, peer_id: &str) -> bool {
        self.progress
            .lock()
            .ok()
            .and_then(|all| all.get(peer_id).map(|p| p.active))
            .unwrap_or(false)
    }

    fn progress_of(&self, peer_id: &str, pending: Option<i64>) -> Value {
        let found = self
            .progress
            .lock()
            .ok()
            .and_then(|all| all.get(peer_id).cloned());
        match found {
            Some(p) if p.active || p.touched.is_some_and(|t| t.elapsed() < PROGRESS_IDLE) => {
                // `toSend` is what is still waiting to go to this device, so a first sync of
                // thousands of records shows how far along it is.
                let to_send =
                    pending.unwrap_or_else(|| self.store.sync_pending_for(peer_id).unwrap_or(0));
                json!({"received": p.received, "sent": p.sent, "rounds": p.rounds, "toSend": to_send, "active": p.active})
            }
            _ => Value::Null,
        }
    }

    /// The first sync of a new link: wait for it for a while, then leave it to the background loop
    /// (progress is saved after every batch, so it carries on where it stopped). Returns whether it finished.
    async fn first_sync(&self, peer_id: &str) -> Result<bool, CommandError> {
        match tokio::time::timeout(
            Duration::from_millis(
                self.first_sync_wait_ms
                    .load(std::sync::atomic::Ordering::Relaxed),
            ),
            self.sync_now_from(Some(peer_id), "pairing"),
        )
        .await
        {
            Ok(result) => result.map(|report| {
                report["peers"]
                    .as_array()
                    .is_none_or(|peers| peers.iter().all(|p| p["complete"] == true))
            }),
            Err(_) => {
                self.wake.notify_one();
                Ok(false)
            }
        }
    }

    /// Stop a link and keep the reason, so the status can say why it is stopped.
    /// An exchange that is still running ends at its next step.
    fn stop_link(&self, peer_id: &str, reason: &str, stop: SyncPeerStop<'_>) -> Result<(), String> {
        self.stops.raise(peer_id);
        self.store.sync_record_peer_stop(peer_id, reason, stop)
    }

    /// Exchange with the links this device holds. A link that was stopped is taken up again when
    /// it is named (a person asks to resume it) and the other device still has the link: the
    /// background loop never revives one on its own. A link the other device no longer has stays
    /// stopped and says so.
    pub async fn sync_now(&self, peer: Option<&str>) -> Result<Value, CommandError> {
        self.sync_now_from(peer, "explicit").await
    }

    async fn sync_now_from(
        &self,
        peer: Option<&str>,
        origin: &'static str,
    ) -> Result<Value, CommandError> {
        self.run_links(peer, origin, None).await
    }

    async fn run_links(
        &self,
        peer: Option<&str>,
        origin: &'static str,
        signal: Option<Vec<Running>>,
    ) -> Result<Value, CommandError> {
        let probe = (cfg!(debug_assertions)
            && std::env::var("BURRATA_SYNC_FIXTURE_TRACE").as_deref() == Ok("1"))
        .then_some(origin);
        // Resolved before anything is contacted: naming a link can resume it.
        // A stop that comes after this request also ends it while it waits for its turn.
        let peers: Vec<_> = self
            .links_named(peer)?
            .into_iter()
            .filter_map(|p| {
                let asked = match &signal {
                    Some(links) => links.iter().find(|r| r.peer == p.peer_id)?.clone(),
                    None => self.stops.admit(&p.peer_id),
                };
                Some((asked, p))
            })
            .collect();
        let named = peer.is_some();
        let mut reports = Vec::new();
        let mut beats = Vec::new();
        let mut unfinished = false;
        let jobs = peers
            .into_iter()
            .map(|(asked, p)| self.run_link(asked, p, named, origin, probe));
        for result in futures_util::future::join_all(jobs).await {
            let (report, beat, more) = result?;
            reports.extend(report);
            beats.extend(beat);
            unfinished |= more;
        }
        if reports.is_empty() {
            if let Some(name) = peer {
                reports.push(
                    json!({"peerId": name, "ok": false, "error": "no sync link with that device"}),
                );
            }
        }
        self.after_exchange().await;
        if !named {
            // Broad/manual and scheduled exchanges can retry offline stops.
            // A named exchange never waits for another peer's notice.
            self.send_stop_notices().await;
        }
        if unfinished {
            self.wake.notify_one();
        }
        if origin == "pairing" {
            // Whoever links the devices does not wait for beats.
            if !beats.is_empty() {
                self.wake.notify_one();
            }
        } else {
            self.exchange_beats(beats, BEATS_BUDGET).await;
        }
        Ok(json!({"peers": reports}))
    }

    async fn run_link(
        &self,
        asked: Running,
        p: SyncPeer,
        named: bool,
        origin: &'static str,
        probe: Option<&'static str>,
    ) -> Result<(Option<Value>, Option<BeatTurn>, bool), CommandError> {
        let mut report = None;
        if p.role != "initiator" {
            if named {
                report = Some(json!({"peerId": p.peer_id, "ok": false,
                        "error": format!("{} connects to this device; it syncs when it next does", p.name)}));
            }
            return Ok((report, None, false));
        }

        if !named && self.store.sync_backing_off(&p.peer_id) {
            return Ok((report, None, false));
        }
        if !named && p.state != "active" {
            return Ok((report, None, false));
        }
        let queue = self.fast.queue(&p.peer_id);
        let mut count = asked.count.clone();
        // A cancelled turn still belongs to this link. An empty report would
        // tell a named caller that the link did not exist.
        let cancelled = || {
            let report = json!({"peerId": p.peer_id, "ok": false, "error": STOPPED});
            Ok((Some(report), None, false))
        };
        // A queued turn will read current receipts, so automatic wakes can
        // coalesce. Explicit and pairing callers need their own result (and
        // may be resuming a link). Wait here before claiming a global permit.
        let queued = if matches!(origin, "background" | "signal") {
            let Ok(queued) = queue.next.try_lock() else {
                return Ok((None, None, false));
            };
            queued
        } else {
            tokio::select! {
                biased;
                _ = count.wait_for(|n| *n != asked.admitted) => return cancelled(),
                queued = queue.next.lock() => queued,
            }
        };
        let _turn = tokio::select! {
            biased;
            _ = count.wait_for(|n| *n != asked.admitted) => return cancelled(),
            turn = queue.exchange_turn() => turn,
        };
        drop(queued);
        if matches!(origin, "background" | "signal") && queue.cooling() {
            return Ok((None, None, false));
        }
        let Some(_active) = self.claim_exchange(&p.peer_id)? else {
            return Ok((None, None, false));
        };
        let _permit = tokio::select! {
            biased;
            _ = count.wait_for(|n| *n != asked.admitted) => return cancelled(),
            permit = self.fast.permit() => permit?,
        };
        if origin == "signal" && (!fast::eligible() || queue.polling()) {
            return Ok((None, None, false));
        }
        // A cancelled exchange may still be committing its cursor.
        let (link, mut running) = {
            let _gate = tokio::select! {
                biased;
                _ = count.wait_for(|n| *n != asked.admitted) => return cancelled(),
                gate = self.gate.lock() => gate,
            };
            let running = asked;
            (self.store.sync_peer(&p.peer_id).map_err(fail)?, running)
        };
        let Some(link) = link else {
            return Ok((report, None, false));
        };
        if running.check().is_err() {
            return cancelled();
        }
        if origin == "signal"
            && self
                .store
                .sync_device_removed(&link.peer_id)
                .map_err(fail)?
        {
            return Ok((None, None, false));
        }
        let stopped = link.state != "active";
        running.active = !stopped;
        if stopped
            && (!named
                || self
                    .store
                    .sync_device_removed(&link.peer_id)
                    .map_err(fail)?
                || self
                    .store
                    .sync_meta(&format!("stopped-by:{}", link.peer_id))
                    .map_err(fail)?
                    .as_deref()
                    == Some("removed"))
        {
            if named {
                report = Some(json!({"peerId": link.peer_id, "ok": false,
                        "error": "this device was removed from the sync group; link it again"}));
            }
            return Ok((report, None, false));
        }
        // For a stopped link the other end must still hold it: its "exchange" answers
        // "link is not active" when it does not.
        let notice_key = format!("stop-notice:{}", link.peer_id);
        let pending_notice = if stopped {
            self.store.sync_meta(&notice_key).map_err(fail)?
        } else {
            None
        };
        queue.start();
        let mut cleanup = fast::Finish::new(&self.fast, &link.peer_id);
        let result = tokio::select! {
            _ = self.fast.stalled(&queue) => Err(fail("Sync timed out.")),
            _ = count.wait_for(|n| *n != running.admitted) => Err(fail(STOPPED)),
            result = self.exchange_with(&link, &running, probe, origin == "explicit") => result,
        };
        drop(_permit);
        if let Some(origin) = probe {
            eprintln!(
                "[sync-fixture] origin={origin} exchange_end ok={}",
                result.is_ok()
            );
        }
        let _gate = Arc::clone(&self.gate).lock_owned().await;
        inline(|| self.finish_pages(Some(&link.peer_id)));
        cleanup.done();
        let gone = running.step(&self.store).is_err();
        if !gone {
            let advanced = self
                .store
                .sync_peer(&link.peer_id)
                .ok()
                .flatten()
                .is_some_and(|now| {
                    now.vv.iter().any(|(key, v)| {
                        v.parse::<i64>().unwrap_or(0)
                            > link
                                .vv
                                .get(key)
                                .and_then(|v| v.parse::<i64>().ok())
                                .unwrap_or(0)
                    })
                });
            queue.progress(
                origin == "signal",
                advanced || queue.accepted.load(std::sync::atomic::Ordering::Relaxed),
            );
        }
        let error = if gone {
            Some(STOPPED.to_owned())
        } else {
            result.as_ref().err().map(|e| e.message.clone())
        };
        if gone {
            // Stopped while it ran: the link keeps the state and reason it was given.
        } else if let Some(message) = &error {
            if (message.contains("link is not active")
                || message.contains("no longer accepts this device"))
                && !stopped
            {
                let why = if message.contains("removed from the group")
                    || message.contains("no longer accepts this device")
                {
                    SyncPeerStop::Removed
                } else {
                    SyncPeerStop::Remote
                };
                self.stop_link(&p.peer_id, message, why).map_err(fail)?;
            } else if stopped {
                let reason = if message.contains("link is not active") {
                    format!("{} no longer has this link; link the devices again", p.name)
                } else {
                    message.clone()
                };
                let _ = self
                    .store
                    .sync_peer_resume_error(&p.peer_id, &reason, || running.check());
            } else {
                self.store
                    .sync_peer_progress(&p.peer_id, None, 0, Some(message))
                    .map_err(fail)?;
            }
        } else if stopped {
            if !self
                .store
                .sync_peer_resume(&running.peer, false, || running.check())
                .map_err(fail)?
            {
                return Err(fail(STOPPED));
            }
            // A stop it has not heard of yet is no longer true. A new
            // Stop may already have published its own pending notice.
            if let Some(notice) = pending_notice {
                let _ = self.store.sync_delete_meta_if(&notice_key, &notice);
            }
        }
        let (turn, left) = result.unwrap_or((None, Left::Nothing));
        let beat = turn.filter(|_| !gone).map(|mut turn| {
            // Resumed by now, if it had been stopped.
            turn.running.active = true;
            turn
        });
        let mut report = json!({"peerId": p.peer_id, "ok": error.is_none(), "error": error,
                "resumed": stopped && error.is_none(),
                "complete": error.is_none() && left == Left::Nothing});
        if left != Left::Nothing {
            report["note"] = json!("Not everything is synced yet. It continues by itself.");
        }
        if !gone && (error.is_some() || left == Left::Stuck) {
            queue.failed();
        }
        Ok::<_, CommandError>((Some(report), beat, left == Left::More && !gone))
    }

    async fn exchange_with(
        &self,
        link: &SyncPeer,
        running: &Running,
        probe: Option<&'static str>,
        asked: bool,
    ) -> Result<(Option<BeatTurn>, Left), CommandError> {
        let dir_id = self
            .store
            .sync_meta(&format!("peer_ref:{}", link.peer_id))
            .map_err(fail)?
            .ok_or_else(|| fail("no connection for this peer"))?;
        let dialed = self.exchange_at(link, running, &dir_id, probe).await;
        match dialed {
            // It answered: should it move later, the search starts without a long wait.
            Ok(beats) => {
                self.reset_relocation(&dir_id);
                Ok(beats)
            }
            // The device may have a new address. Exchanges resume from their receipts, so
            // trying again at the verified address is what the next tick would do.
            Err(_)
                if inline(|| running.step(&self.store)).is_ok()
                    && self.relocate(&link.peer_id, &dir_id, asked).await =>
            {
                self.exchange_at(link, running, &dir_id, probe).await
            }
            result => result,
        }
    }

    async fn exchange_at(
        &self,
        link: &SyncPeer,
        running: &Running,
        dir_id: &str,
        probe: Option<&'static str>,
    ) -> Result<(Option<BeatTurn>, Left), CommandError> {
        let (client, primary) = self.dial_sync(&link.peer_id, dir_id).await?;
        let me = self.device_id()?;
        let (beats, left) = self
            .exchange_rounds(link, running, &client, me, probe)
            .await?;
        if let Some(primary) = primary {
            self.learn_after_exchange(dir_id, primary, &client).await;
        }
        let beats = beats.map(|peer_vv| BeatTurn {
            link: link.clone(),
            running: running.clone(),
            client,
            peer_vv,
            theirs: None,
        });
        Ok((beats, left))
    }

    async fn exchange_rounds(
        &self,
        link: &SyncPeer,
        running: &Running,
        client: &RemoteClient,
        me: String,
        probe: Option<&'static str>,
    ) -> Result<(Option<BTreeMap<String, String>>, Left), CommandError> {
        let mut peer_vv = BTreeMap::new();
        let max_rounds = self.max_rounds.load(std::sync::atomic::Ordering::Relaxed);
        let mut left = Left::More;
        // What each side had taken after the last page that got through.
        let (mut reached, mut idle_rounds) = ((BTreeMap::new(), BTreeMap::new()), 0);
        let mut takes_beats = false;
        let library_negotiated = link.categories.iter().any(|c| c != CATEGORY_CONNECTIONS);
        for round in 0..max_rounds {
            let first = round == 0;
            let sample = probe.filter(|_| round < 2 || round % 8 == 0);
            let prepare_probe = sync_fixture_phase(sample, round, "collect_select");
            // The gate is held only around local store work, never across the
            // network, so two devices linked both ways cannot deadlock.
            let (ops, more_out, our_vv, check, gate) = {
                let gate = Arc::clone(&self.gate).lock_owned().await;
                let peer = link.peer_id.clone();
                let (permissions, check) = self.page_permissions(&peer)?;
                let pv = peer_vv.clone();
                let send = peer_categories(link, &pv, permissions);
                let running = running.clone();
                let shown = self.shown.get().cloned();
                let prepare_check = check.clone();
                let (result, _gate) = on_store_gated(&self.store, gate, move |s| {
                    running.step(s)?;
                    #[cfg(all(target_os = "android", debug_assertions))]
                    let _sync_io = android_sync_io::sample_initiator(first);
                    if first {
                        s.sync_admit_peer(&peer)?;
                    }
                    // Local edits can land while this link waits for a permit.
                    // Collect on its first page, even if another link already collected.
                    let outcome = s.sync_apply_peer_with_checked(
                        &peer,
                        permissions.connections,
                        &[],
                        &send,
                        first && library_negotiated,
                        &prepare_check,
                    )?;
                    if let Some(shown) = &shown {
                        shown.note(outcome.shown);
                    }
                    // Always refresh remote permissions and receipts before uploading,
                    // including on a migrated, reset or reactivated link.
                    let (ops, more) = if first {
                        (Vec::new(), true)
                    } else {
                        prepare_check()?;
                        s.sync_ops_for_peer(&peer, &pv, &send, BATCH)?
                    };
                    Ok::<_, String>((ops, more, s.sync_vv_for(&peer)?))
                })
                .await?;
                let (ops, more, vv) = result.map_err(fail)?;
                (ops, more, wire_vv(vv, permissions), check, _gate)
            };
            finish_sync_fixture_phase(prepare_probe, round, "collect_select");
            let mut message = json!({"op":"exchange_v4","protocol":PROTOCOL,"from": me,"vv": our_vv,"ops": ops,"continue":!first,"more":more_out});
            self.release_envelopes(&mut message, false)?;
            let more_out = message["more"] == true;
            // Serialize selection and final validation with incoming withdrawals.
            drop(gate);
            let ops_sent = message["ops"].as_array().map_or(0, Vec::len);
            check().map_err(fail)?;
            let called = Instant::now();
            let request_probe = sync_fixture_phase(sample, round, "request");
            let reply = running
                .call(client, message)
                .await
                .ok_or_else(|| fail(STOPPED))?
                .map_err(|error| {
                    if first && error.to_string().contains("unknown device sync operation") {
                        fail("the other device runs an incompatible sync version; update it")
                    } else {
                        remote_error(error)
                    }
                })?;
            finish_sync_fixture_phase(request_probe, round, "request");
            if called.elapsed() > Duration::from_secs(10) {
                eprintln!(
                    "device sync: exchange call (round {round}, {} ops sent) took {:?}",
                    ops_sent,
                    called.elapsed()
                );
            }
            let apply_probe = sync_fixture_phase(sample, round, "apply");
            let (vv, incoming) = exchange_page(&reply, &link.peer_id)?;
            peer_vv = vv;
            let ops_received = incoming.len();
            if let Some(origin) = sample {
                use burrata_store::storage::device_sync::{KIND_ENTRY, KIND_SAVED_TRACK};
                let playlist_entries = incoming.iter().filter(|op| op.kind == KIND_ENTRY).count();
                let saved_tracks = incoming
                    .iter()
                    .filter(|op| op.kind == KIND_SAVED_TRACK)
                    .count();
                eprintln!(
                    "[sync-fixture] origin={origin} round={round} playlist_entries={playlist_entries} saved_tracks={saved_tracks}"
                );
            }
            self.note_progress(&link.peer_id, incoming.len(), ops_sent);
            let gate = Arc::clone(&self.gate).lock_owned().await;
            let (peer_id, vv) = (link.peer_id.clone(), peer_vv.clone());
            let (permissions, check) = self.page_permissions(&peer_id)?;
            let categories = peer_categories(link, &vv, permissions);
            takes_beats = reply["beats"] == true && shares_beats(&categories);
            let shown = self.shown.get().cloned();
            self.fast
                .snapshot(running, categories.clone(), self.store.sync_restore_epoch());
            let step = running.clone();
            let more_in = reply["more"].as_bool() == Some(true);
            let more = more_out || more_in;
            // On the first page this side has not looked yet whether it has more to send.
            let known_more = more_in || (more_out && !first);
            let removals = self.removal_check(&incoming, false);
            let (result, gate) = on_store_gated(&self.store, gate, move |s| {
                step.step(s)?;
                #[cfg(all(target_os = "android", debug_assertions))]
                let _sync_io = android_sync_io::sample("initiator_apply_progress");
                let outcome = s.sync_apply_page_checked(
                    &peer_id,
                    permissions.connections,
                    &incoming,
                    &categories,
                    false,
                    more_in,
                    &check,
                );
                if let Some(sync) = removals {
                    sync.apply_removals();
                }
                let outcome = outcome?;
                if let Some(shown) = &shown {
                    shown.note(outcome.shown);
                }
                step.step(s)?;
                s.sync_peer_progress(&peer_id, Some(&vv), outcome.conflicts as i64, None)?;
                // Kept in the store, so it also shows after a lost connection or a restart.
                let key = incomplete_key(&peer_id);
                match s.sync_meta(&key)? {
                    None if known_more => s.sync_set_meta(&key, "1")?,
                    Some(_) if !more => s.sync_delete_meta(&key)?,
                    _ => {}
                }
                Ok::<_, String>((
                    outcome.skewed > 0,
                    s.sync_vv_for(&peer_id)?,
                    outcome.applied > 0,
                ))
            })
            .await?;
            self.fast.rebuild.notify_one();
            let (skewed, taken, accepted) = result.map_err(fail)?;
            let receipt_moved = taken.iter().any(|(key, v)| {
                key.starts_with("@2:")
                    && v.parse::<i64>().unwrap_or(0)
                        > our_vv
                            .get(key)
                            .and_then(|s| s.parse::<i64>().ok())
                            .unwrap_or(0)
            });
            if accepted || receipt_moved {
                self.fast
                    .queue(&link.peer_id)
                    .accepted
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            }
            self.fast.queue(&link.peer_id).page();
            if !more && running.step(&self.store).is_ok() {
                self.fast
                    .offer(running, &reply, self.store.sync_restore_epoch());
            }
            inline(|| self.note_skew(&link.peer_id, skewed));
            // Never held across the network or into another step.
            drop(gate);
            finish_sync_fixture_phase(apply_probe, round, "apply");
            if let Some(origin) = sample {
                eprintln!(
                    "[sync-fixture] origin={origin} round={round} sent={ops_sent} received={ops_received}"
                );
            }
            if !more {
                left = Left::Nothing;
                break;
            }
            let now = (taken, peer_vv.clone());
            idle_rounds = if now == reached { idle_rounds + 1 } else { 0 };
            reached = now;
            if idle_rounds >= MAX_ROUNDS_WITHOUT_PROGRESS {
                left = Left::Stuck;
                break;
            }
        }
        // Beats never go before other changes.
        Ok((
            (takes_beats && left == Left::Nothing).then_some(peer_vv),
            left,
        ))
    }

    /// Beats, after every device had its ordinary exchange: one page per device and
    /// round, until all are done or the time is up. Beats can be computed again, so a
    /// failure ends that device's turns without failing its sync.
    async fn exchange_beats(&self, mut turns: Vec<BeatTurn>, budget: Duration) {
        let last = self.last_beat_turn.lock().ok().and_then(|l| l.clone());
        start_after(&mut turns, last.as_deref(), |turn| &turn.link.peer_id);
        let waiting = take_turns(turns, budget, |mut turn| async move {
            if let Ok(mut last) = self.last_beat_turn.lock() {
                *last = Some(turn.link.peer_id.clone());
            }
            match self.beat_turn(&mut turn).await {
                Ok(more) => more.then_some(turn),
                Err(error) => {
                    eprintln!(
                        "device sync: beats with {} stopped: {}",
                        turn.link.name, error.message
                    );
                    None
                }
            }
        })
        .await;
        if waiting {
            self.wake.notify_one();
        }
    }

    /// Returns whether there is more to exchange.
    async fn beat_turn(&self, turn: &mut BeatTurn) -> Result<bool, CommandError> {
        let peer = turn.link.peer_id.clone();
        let gate = Arc::clone(&self.gate).lock_owned().await;
        let (permissions, check) = self.page_permissions(&peer)?;
        if !shares_beats(&peer_categories(&turn.link, &turn.peer_vv, permissions)) {
            return Ok(false);
        }
        let theirs = turn.theirs.take();
        let running = turn.running.clone();
        let select_check = check.clone();
        let (made, _gate) = on_store_gated(&self.store, gate, move |s| {
            running.step(s)?;
            select_check()?;
            let part = beats_part(s, &peer, theirs.as_ref())?;
            let known = theirs.as_ref().is_some_and(|t| beats_known(&part, t));
            let more = theirs.is_none_or(|t| t["more"] == true);
            Ok::<_, String>((part, s.sync_vv_for(&peer)?, known && !more))
        })
        .await?;
        let (part, vv, done) = made.map_err(fail)?;
        if done {
            return Ok(false);
        }
        drop(_gate);
        let message = json!({"op":"beats","protocol":PROTOCOL,"from": self.device_id()?,
            "vv": wire_vv(vv, permissions),"ops": [],"beats": part});
        check().map_err(fail)?;
        let reply = turn
            .running
            .call(&turn.client, message)
            .await
            .ok_or_else(|| fail(STOPPED))?
            .map_err(remote_error)?;
        let Some(theirs) = reply.get("beats").filter(|b| b.is_object()).cloned() else {
            return Ok(false);
        };
        let (peer, page) = (turn.link.peer_id.clone(), theirs.clone());
        let running = turn.running.clone();
        let gate = Arc::clone(&self.gate).lock_owned().await;
        let (permissions, check) = self.page_permissions(&peer)?;
        if !shares_beats(&peer_categories(&turn.link, &turn.peer_vv, permissions)) {
            return Ok(false);
        }
        let (applied, _gate) = on_store_gated(&self.store, gate, move |s| {
            running.step(s)?;
            apply_beats(s, &peer, &page, &check)
        })
        .await?;
        applied.map_err(fail)?;
        turn.theirs = Some(theirs);
        Ok(true)
    }

    /// Remember (or forget) that this link's clocks are far apart. It is a
    /// warning next to a working link, not a link error.
    fn note_skew(&self, peer_id: &str, skewed: bool) {
        let key = format!("clock-skew:{peer_id}");
        let _ = if skewed {
            self.store.sync_set_meta(&key, "1")
        } else {
            self.store.sync_delete_meta(&key)
        };
    }

    /// Publish this device, seal secrets for new devices, open ones sealed for
    /// this device, and compact acknowledged tombstones.
    async fn after_exchange(&self) {
        // Local materialization shares the exchange gate, but resealing and
        // sealed import stay outside it.
        {
            let _gate = Arc::clone(&self.gate).lock_owned().await;
            inline(|| {
                #[cfg(all(target_os = "android", debug_assertions))]
                let _sync_io = android_sync_io::sample("post_exchange_membership");
                self.sweep_admissions();
                self.apply_removals();
                let _ = self.publish_device();
            });
        }
        // Every exchange re-checks the group's Liked Songs playlist, so a member that already
        // held the record (an older build, a record that came first) adopts it too.
        {
            let gate = Arc::clone(&self.gate).lock_owned().await;
            let _ = on_store_gated(&self.store, gate, |s| {
                #[cfg(all(target_os = "android", debug_assertions))]
                let _sync_io = android_sync_io::sample("post_exchange_favorites");
                s.sync_reconcile_favorites()
            })
            .await;
        }
        let _ = self.reseal(false).await;
        let _ = self.receive_sealed().await;
        {
            let gate = Arc::clone(&self.gate).lock_owned().await;
            let shown = self.shown.get().cloned();
            let _ = on_store_gated(&self.store, gate, move |s| {
                #[cfg(all(target_os = "android", debug_assertions))]
                let _sync_io = android_sync_io::sample("post_exchange_compact");
                if let (Some(shown), Ok((_, _, change))) =
                    (&shown, s.sync_retry_unmaterialized_with_changes())
                {
                    shown.note(change);
                }
                let _ = s.sync_compact();
                s.sync_expire_unconfirmed(7 * 24 * 3600 * 1000)
            })
            .await;
        }
    }

    fn publish_device(&self) -> Result<(), CommandError> {
        let keys = self.keys()?;
        let id = self.device_id()?;
        if self.store.sync_device_removed(&id).map_err(fail)? {
            return Ok(()); // a removed device does not publish itself back in
        }
        let mut record = json!({"name": self.own_name(), "pubkey": keys.public_hex(),
            "sigkey": keys.sign_public_hex(), "hub": self.hub,
            "receivesConnections": self.receives_connections(),
            "connectionProviders": self.advertised_providers(),
            "groupId": self.store.sync_group_id_if_any().map_err(fail)?});
        // The sequence number grows whenever the content changes, never otherwise.
        let content = record.to_string();
        let mut seq: u64 = self
            .store
            .sync_meta("device_seq")
            .map_err(fail)?
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        if self
            .store
            .sync_meta("device_content")
            .map_err(fail)?
            .as_deref()
            != Some(content.as_str())
        {
            seq = (chrono::Utc::now().timestamp_millis() as u64).max(seq + 1);
            self.store
                .sync_set_meta("device_seq", &seq.to_string())
                .map_err(fail)?;
            self.store
                .sync_set_meta("device_content", &content)
                .map_err(fail)?;
        }
        record["seq"] = json!(seq);
        record["sig"] = json!(keys.sign(&record_message(&id, &record)));
        self.store
            .sync_put_local(KIND_DEVICE, &id, &record)
            .map_err(fail)?;
        Ok(())
    }

    fn paired_device_id(&self, peer: &str) -> Result<Option<String>, CommandError> {
        self.store.sync_meta(&format!("link:{peer}")).map_err(fail)
    }

    /// Outbound-only links have no local token. The accepting host sets
    /// its permission in the exchange. A missing or revoked local token fails closed.
    fn peer_permissions(&self, peer: &str) -> Result<SyncPermissions, CommandError> {
        let paired_id = self.paired_device_id(peer)?;
        Ok(self.paired_permissions(paired_id.as_deref()))
    }

    // Resolve the hop under the exchange gate. The commit check runs inside a
    // store transaction, so it must only read the token store, never SQLite.
    fn page_permissions(
        &self,
        peer: &str,
    ) -> Result<
        (
            SyncPermissions,
            impl Fn() -> Result<(), String> + Clone + Send + 'static,
        ),
        CommandError,
    > {
        let id = self.paired_device_id(peer)?;
        let granted = self.paired_permissions(id.as_deref());
        let service = self.service.clone();
        Ok((granted, move || {
            let Some(id) = &id else { return Ok(()) };
            let sync = service.upgrade().ok_or(STOPPED)?;
            let now = sync.paired_permissions(Some(id));
            if (granted.library && !now.library) || (granted.connections && !now.connections) {
                return Err("Sync permissions changed.".into());
            }
            Ok(())
        }))
    }

    fn paired_permissions(&self, paired_id: Option<&str>) -> SyncPermissions {
        let Some(id) = paired_id else {
            return SyncPermissions {
                library: true,
                connections: true,
            };
        };
        if let Some(minter) = self.minter.get() {
            return minter.sync_permissions(id);
        }
        self.embedded_permissions
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().and_then(std::sync::Weak::upgrade))
            .map(|permissions| permissions.sync_permissions(id))
            .unwrap_or_default()
    }

    fn peer_connections_allowed(&self, peer: &str) -> Result<bool, CommandError> {
        Ok(self.peer_permissions(peer)?.connections)
    }

    // A device reached via another peer has no direct link here. When
    // there is one, a second path must not widen its negotiated categories.
    fn ai_allowed(&self, peer: &str) -> Result<bool, CommandError> {
        Ok(connections::shares_ai(&self.store)
            && self.store.sync_peer(peer).map_err(fail)?.is_none_or(|p| {
                p.state == "active" && p.categories.iter().any(|c| c == CATEGORY_CONNECTIONS)
            }))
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

    fn provider_allowed(
        &self,
        device: &str,
        member: &Trusted,
        provider: &str,
    ) -> Result<bool, CommandError> {
        Ok((!connections::with_ai_switch(provider)
            || (member.accepts_ai && self.ai_allowed(device)?))
            && member
                .providers
                .as_ref()
                .is_none_or(|list| list.iter().any(|p| p == provider)))
    }

    /// Seal this device's connection secrets for every known device that
    /// receives connections and has no sealed copy yet (or `force`).
    pub async fn reseal(&self, force: bool) -> Result<usize, CommandError> {
        self.reseal_matching(force, None).await
    }

    pub(crate) async fn resend_connections(
        &self,
        device_id: &str,
        providers: &[String],
    ) -> Result<usize, CommandError> {
        self.reseal_matching(true, Some((device_id, providers)))
            .await
    }

    async fn reseal_matching(
        &self,
        force: bool,
        scope: Option<(&str, &[String])>,
    ) -> Result<usize, CommandError> {
        if !self.connections_enabled() || !self.connection_links_exist() {
            return Ok(0);
        }
        let me = self.device_id()?;
        let items = self.connections.export().await;
        if items.is_empty() {
            return Ok(0);
        }
        // Export can await a keyring. Serialize only the final consent check
        // and writes with withdrawal, never hold this lock over an await.
        let _guard = self.sharing_lock.lock().map_err(|_| fail(STOPPED))?;
        if !self.connections_enabled() {
            return Ok(0);
        }
        let mut sealed = 0;
        let keys = self.keys()?;
        // Only devices whose keys were confirmed or approved here can receive secrets.
        for (device, member) in self.trusted_devices()? {
            if device == me
                || scope.is_some_and(|(recipient, _)| device != recipient)
                || !member.receives
                || !self.peer_connections_allowed(&device)?
                || self.store.sync_device_removed(&device).map_err(fail)?
            {
                continue;
            }
            let pubkey = member.pubkey.as_str();
            for item in &items {
                if !self.provider_allowed(&device, &member, &item.provider)?
                    || scope.is_some_and(|(_, providers)| !providers.contains(&item.provider))
                {
                    continue;
                }
                let legacy = format!("{}/{device}", item.provider);
                let own_slot = format!("{}/{me}/{device}", item.provider);
                let existing = self.store.sync_record(KIND_SEALED, &legacy).map_err(fail)?;
                let own = self
                    .store
                    .sync_record(KIND_SEALED, &own_slot)
                    .map_err(fail)?;
                // An envelope from another device must not block our sign-in.
                // Recipients route both key formats by the final device ID.
                let (key, have) = match existing {
                    Some((_, payload)) if payload["from"].as_str() != Some(me.as_str()) => {
                        (own_slot, own.is_some())
                    }
                    existing if own.is_none() => (legacy, existing.is_some()),
                    _ => (own_slot, true),
                };
                if have && !force {
                    continue;
                }
                let aad = format!("{me}>{device}|{}", item.provider);
                let plain = zeroize::Zeroizing::new(item.to_plain_json());
                let body = seal::seal(&plain, pubkey, &aad).map_err(fail)?;
                let sig = keys.sign(&sealed_message(&me, &device, &item.provider, &body));
                self.store
                    .sync_put_local(
                        KIND_SEALED,
                        &key,
                        &json!({"from": me, "provider": item.provider, "sealed": body, "sig": sig}),
                    )
                    .map_err(fail)?;
                sealed += 1;
            }
        }
        if sealed > 0 && !force {
            // New sealed records travel with the next exchange: run one now.
            self.wake.notify_one();
        }
        Ok(sealed)
    }

    /// Open secrets sealed for this device and hand them to the connection host.
    /// An import that fails with a storage error is not acknowledged: it is retried
    /// on later exchanges (30 s, 1 min, 2 min, ... capped at 6 h) for a bounded
    /// number of attempts, then acknowledged as failed.
    pub async fn receive_sealed(&self) -> Result<usize, CommandError> {
        if !self.receives_connections() {
            return Ok(0);
        }
        let me = self.device_id()?;
        let keys = self.keys()?;
        let trusted = self.trusted_devices()?;
        let providers = self.advertised_providers();
        let mut applied = 0;
        for (key, hlc, payload) in self.store.sync_records_of_kind(KIND_SEALED).map_err(fail)? {
            if !key.ends_with(&format!("/{me}")) {
                continue;
            }
            let marker = format!("sealed-applied:{key}");
            if self.store.sync_meta(&marker).map_err(fail)?.as_deref() == Some(hlc.as_str()) {
                continue;
            }
            // A failed import is retried with a growing delay (see below).
            let retry_key = format!("sealed-retry:{key}");
            let (mut attempts, mut retry_at) = (0u32, 0i64);
            if let Some(state) = self.store.sync_meta(&retry_key).map_err(fail)? {
                let mut parts = state.splitn(3, '|');
                if parts.next() == Some(hlc.as_str()) {
                    attempts = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                    retry_at = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                }
            }
            let now_ms = chrono::Utc::now().timestamp_millis();
            if attempts > 0 && now_ms < retry_at {
                continue;
            }
            let provider = payload["provider"].as_str().unwrap_or_default().to_owned();
            let from = payload["from"].as_str().unwrap_or_default();
            if (connections::with_ai_switch(&provider) && !self.ai_allowed(from)?)
                || providers
                    .as_ref()
                    .is_some_and(|list| !list.contains(&provider))
            {
                continue;
            }
            if !self.peer_connections_allowed(from)? {
                continue; // Retry without an applied marker if permission is restored.
            }
            // Only a secret signed by a trusted member is opened at all.
            let signed = trusted.get(from).is_some_and(|sender| {
                seal::verify(
                    &sender.sigkey,
                    &sealed_message(from, &me, &provider, &payload["sealed"]),
                    payload["sig"].as_str().unwrap_or_default(),
                )
            });
            if !signed && !trusted.contains_key(from) {
                // The sender is not trusted here (yet): wait, and try again
                // once it is approved. Nothing is marked as handled.
                if let Ok(mut inner) = self.inner.lock() {
                    inner
                        .outcomes
                        .insert(provider, "waiting-for-approval".to_owned());
                }
                continue;
            }
            let outcome = if !signed {
                "rejected".to_owned()
            } else {
                match keys
                    .open(&payload["sealed"], &format!("{from}>{me}|{provider}"))
                    .and_then(|plain| ConnItem::from_plain_json(&plain))
                {
                    // Never overwrites a sign-in this device already has.
                    Ok(item) if item.provider == provider => {
                        self.connections.import(item, &self.own_name(), false).await
                    }
                    Ok(_) => "rejected".to_owned(),
                    Err(_) => "unreadable".to_owned(),
                }
            };
            if outcome == "failed" && attempts + 1 < SEALED_IMPORT_ATTEMPTS {
                // A storage failure is not a decision: leave the record unacknowledged
                // so a later exchange tries again, with a bounded backoff.
                attempts += 1;
                let delay_ms = (30_000i64 << attempts.min(10)).min(6 * 3600 * 1000);
                self.store
                    .sync_set_meta(
                        &retry_key,
                        &format!("{hlc}|{attempts}|{}", now_ms + delay_ms),
                    )
                    .map_err(fail)?;
                if let Ok(mut inner) = self.inner.lock() {
                    inner.outcomes.insert(provider, outcome);
                }
                continue;
            }
            self.store.sync_set_meta(&marker, &hlc).map_err(fail)?;
            let _ = self.store.sync_delete_meta(&retry_key);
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

    /// How long a stop waits for the step that is running.
    fn stop_wait(&self) -> Duration {
        Duration::from_secs(if cfg!(test) { 1 } else { 30 })
    }

    pub async fn stop(&self, peer: &str) -> Result<Value, CommandError> {
        let link = self.store.sync_peers().map_err(fail)?;
        let link = pick(&link, peer, |p| p.peer_id == peer, |p| &p.name)?.ok_or_else(|| {
            CommandError::new(ErrorCode::NotFound, "no sync link with that device")
        })?;
        let queue = self.fast.queue(&link.peer_id);
        // Reserve immediate delivery before publishing the pending row.
        // Never wait on an older delivery before recording this Stop.
        let delivery = queue.stop_delivery.try_lock().ok();
        let reason = "Sync with this device was stopped here";
        // The other device is told now, or at the next contact if it cannot be reached.
        let notice = uuid::Uuid::new_v4().to_string();
        inline(|| {
            self.stop_link(
                &link.peer_id,
                reason,
                SyncPeerStop::Local {
                    notice: Some(&notice),
                },
            )
        })
        .map_err(fail)?;
        // A running exchange may be in the middle of a store step, which ends with a new
        // receipt on the link. Its next step sees the stop.
        let Ok(gate) = exchange_slot(&self.gate, self.stop_wait()).await else {
            return Err(fail(format!(
                "Sync with {} is switched off, but a step that was running has not ended yet. Stop it again in a moment.",
                link.name
            )));
        };
        inline(|| self.stop_link(&link.peer_id, reason, SyncPeerStop::Local { notice: None }))
            .map_err(fail)?;
        inline(|| self.finish_pages(Some(&link.peer_id)));
        drop(gate);
        if let Some(delivery) = delivery {
            self.send_stop_notice(&link.peer_id, &queue, delivery, true)
                .await;
        } else {
            self.wake.notify_one();
        }
        Ok(json!({"state": "stopped", "peerId": link.peer_id, "deleted": 0}))
    }

    /// This device's own name, as other devices and Devices and Sharing see it:
    /// the one the owner chose, else the host's default.
    pub fn device_name(&self) -> String {
        self.own_name()
    }

    fn own_name(&self) -> String {
        self.store
            .get_json_preference(DEVICE_NAME_KEY)
            .ok()
            .flatten()
            .and_then(|value| value.as_str().map(str::trim).map(str::to_owned))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| self.name.clone())
    }

    /// `get_device_name`: the name in use, the default, and whether it is custom.
    pub fn device_name_view(&self) -> Value {
        let name = self.own_name();
        json!({"name": name, "default": self.name, "custom": name != self.name})
    }

    /// `set_device_name`: an empty name goes back to the default.
    pub fn set_device_name(&self, name: &str) -> Result<Value, CommandError> {
        let name = name.trim();
        if name.chars().count() > 64 || name.contains(char::is_control) {
            return Err(CommandError::invalid_argument(
                "name must be text of at most 64 characters",
            ));
        }
        self.store
            .set_json_preference(DEVICE_NAME_KEY, &json!(name))
            .map_err(CommandError::failed)?;
        Ok(self.device_name_view())
    }

    /// Status for `get_device_sync_status`. Never carries secrets.
    pub fn status(&self) -> Result<Value, CommandError> {
        self.status_for(true)
    }

    /// `show_codes` is false for remote callers: a pairing code is shown to a
    /// person at the device, never to a remote token.
    pub fn status_for(&self, show_codes: bool) -> Result<Value, CommandError> {
        let devices: BTreeMap<String, Value> = self
            .store
            .sync_records_of_kind(KIND_DEVICE)
            .map_err(fail)?
            .into_iter()
            .map(|(k, _, p)| (k, p))
            .collect();
        let sync_peers = self.store.sync_peers().map_err(fail)?;
        let hubs: Vec<String> = sync_peers
            .iter()
            .filter(|p| p.state == "active" && self.is_hub(&p.peer_id))
            .map(|p| p.name.clone())
            .collect();
        let pairing_error = self.pairing_error();
        let revocation_error = self.revocation_problem();
        let mut peers = Vec::new();
        for p in sync_peers {
            let hub = self.is_hub(&p.peer_id);
            let clock_warning = self
                .store
                .sync_meta(&format!("clock-skew:{}", p.peer_id))
                .ok()
                .flatten()
                .map(|_| CLOCK_MESSAGE);
            // Confirmed inbound links store the local paired device ID used by
            // get_network_share. Display names can change or coincide.
            let paired_id = self.paired_device_id(&p.peer_id)?;
            let blocked =
                blocked_reason(&p.role, &p.state, p.last_error.as_deref(), not_listening());
            let pending = self.store.sync_pending_for(&p.peer_id).map_err(fail)?;
            let delivery_warning = self.store.sync_delivery_warning(&p.peer_id).map_err(fail)?;
            let removed = self.store.sync_device_removed(&p.peer_id).unwrap_or(false);
            // An old stopped direct link to a device that is now a member of the group, reachable
            // through a hub, is superseded by the membership: it is not a dead peer.
            let via_hub = p.state == "stopped"
                && !removed
                && !hub
                && !hubs.is_empty()
                && devices.contains_key(&p.peer_id);
            let state = match (p.state.as_str(), &p.last_error) {
                _ if via_hub => "via-hub",
                ("active", Some(_)) => "offline",
                ("active", None) if blocked.is_some() => "paused",
                (s, _) => s,
            };
            let can_resume = p.state == "stopped" && p.role == "initiator" && !removed && !via_hub;
            // Why this link is not syncing, in words: the reason it stopped, the last failure, or
            // (on the device that waits to be called) that the other one has not come by.
            let blocked_reason = match (p.state.as_str(), &p.last_error) {
                _ if via_hub => None,
                ("stopped", Some(reason)) => Some(format!("Stopped: {reason}")),
                ("stopped", None) => Some("Stopped, no reason was recorded".to_owned()),
                ("active", Some(error)) => Some(format!("Could not sync: {error}")),
                ("active", None) if p.role == "responder" && pending > 0 && last_heard_over(&p.last_sync_at, WAITING_FOR_PEER) => {
                    Some(format!("Waiting for {} to connect; it syncs when that device next reaches this one", p.name))
                }
                _ => None,
            };
            peers.push(json!({
                "peerId": p.peer_id, "name": p.name, "state": state, "categories": p.categories,
                "role": p.role, "hub": hub, "lastSyncAt": p.last_sync_at,
                "pairedDeviceId": paired_id,
                "syncNetwork": if show_codes && p.role == "initiator" && !removed && !via_hub {
                    self.network_view(&p.peer_id)
                } else { None },
                "canResume": can_resume,
                "viaHubs": if via_hub { json!(hubs) } else { Value::Null },
                "pendingLocal": pending,
                "conflictsResolved": p.conflicts_resolved, "lastError": p.last_error,
                // When this link last moved changes, and why it is not moving right now.
                "lastAttemptAt": p.last_sync_at,
                "deliveryWarning": delivery_warning,
                // A link this device dials cannot run without the pairing list.
                "blockedReason": revocation_error.clone().or_else(|| pairing_error.clone().filter(|_| p.role == "initiator")).or(blocked_reason).or(delivery_warning.clone()).or_else(|| blocked.map(|(reason, _)| reason.to_owned())),
                "blockedFix": blocked.and_then(|(_, fix)| fix),
                "clockWarning": clock_warning,
                "connectionsWarning": null,
                "syncing": self.progress_of(&p.peer_id, Some(pending)),
                // The last exchange ended with more to come. It continues by itself.
                "incomplete": p.state == "active"
                    && self.store.sync_meta(&incomplete_key(&p.peer_id)).map_err(fail)?.is_some(),
                // Why a stopped link stopped, and what can be done about it.
                "stoppedBy": (p.state == "stopped").then(|| self.stopped_by(&p.peer_id)),
                "canLinkAgain": p.state == "stopped",
                "introducedBy": self.store.sync_meta(&format!("introduced:{}", p.peer_id)).ok().flatten()
                    .and_then(|id| self.store.sync_peer(&id).ok().flatten().map(|m| m.name)),
            }));
        }
        let known: Vec<Value> = devices
            .iter()
            .filter(|(id, _)| !self.store.sync_device_removed(id).unwrap_or(false))
            .map(|(id, d)| {
                json!({"deviceId": id, "name": d["name"], "hub": self.is_hub(id),
                    "fingerprint": fingerprint(
                        d["pubkey"].as_str().unwrap_or_default(),
                        d["sigkey"].as_str().unwrap_or_default())})
            })
            .collect();
        let (conflict_total, conflict_items) = self.store.sync_conflict_log(20).map_err(fail)?;
        let (connections, incoming, outgoing) = {
            let inner = self.inner.lock().map_err(|_| fail("busy"))?;
            let connections: Vec<_> = inner
                .outcomes
                .iter()
                .map(|(k, v)| json!({"provider": k, "outcome": v}))
                .collect();
            let incoming: Vec<_> = inner.incoming.values().map(|i| json!({
                "peerId": i.peer_id, "name": i.name, "categories": i.categories,
                "accepted": i.accepted, "identityChanged": i.identity_changed,
                "code": (i.accepted && show_codes).then_some(i.code.clone()),
                "expiresInSeconds": i.expires.saturating_duration_since(Instant::now()).as_secs(),
            })).collect();
            let outgoing: Vec<_> = inner.outgoing.values().map(|o| json!({
                "peerId": o.peer_id, "name": o.name, "categories": o.categories, "hub": o.hub, "state": "awaiting-code",
                "identityChanged": o.identity_changed,
            })).collect();
            (connections, incoming, outgoing)
        };
        Ok(json!({
            "deviceId": self.device_id()?, "name": self.own_name(), "hub": self.hub,
            "peers": peers,
            "pairingError": pairing_error,
            "revocationError": revocation_error,
            "knownDevices": known,
            "pendingApproval": self.device_trust().map(|(_, p)| p).unwrap_or_default().iter()
                .map(|(id, name, fp, hub)| json!({"deviceId": id, "name": name, "fingerprint": fp, "claimsHub": hub})).collect::<Vec<_>>(),
            "fingerprint": self.keys().map(|k| fingerprint(&k.public_hex(), &k.sign_public_hex())).ok(),
            // What the person is told; the count after it includes source hints.
            "unappliedChanges": self.store.sync_unapplied_changes().unwrap_or(0),
            "unappliedRecords": self.store.sync_unmaterialized().map(|v| v.len()).unwrap_or(0),
            "groupId": self.store.sync_group_id_if_any().map_err(fail)?,
            "trash": self.store.sync_trash().map_err(fail)?,
            "conflictLog": {"total": conflict_total, "items": conflict_items},
            "connectionProviders": self.connection_providers(),
            "syncedVia": hubs,
            "receivesConnections": self.receives_connections(),
            "connectionsEnabled": self.connections_enabled(),
            "syncAiKey": connections::ai_enabled(&self.store),
            "connections": connections,
            "incoming": incoming,
            "outgoing": outgoing,
        }))
    }

    /// After stopping exchange admission and joining the background task,
    /// drain store work that retained the gate after its waiter was cancelled.
    pub async fn wait_for_store_idle(&self) {
        let _gate = self.gate.lock().await;
    }

    /// Background loop: periodic exchange on every initiator link.
    pub fn spawn(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        self.background()
    }
}

fn sync_fixture_phase(
    origin: Option<&'static str>,
    round: usize,
    phase: &'static str,
) -> Option<(&'static str, Instant)> {
    origin.map(|origin| {
        eprintln!("[sync-fixture] origin={origin} round={round} phase={phase} start");
        (origin, Instant::now())
    })
}

fn finish_sync_fixture_phase(
    probe: Option<(&'static str, Instant)>,
    round: usize,
    phase: &'static str,
) {
    if let Some((origin, started)) = probe {
        eprintln!(
            "[sync-fixture] origin={origin} round={round} phase={phase} end elapsed_ms={}",
            started.elapsed().as_millis()
        );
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

/// The pairing payload for `link_server`: the pasted link or code, the optional address and
/// fingerprint arguments, and discovery for a typed number with no address.
pub async fn resolve_pairing(
    args: &Value,
) -> Result<burrata_remote::pairing::PairingPayload, String> {
    use burrata_remote::{pairing::PairingPayload, Fingerprint};
    // No code: a server of the same Tailscale account, which decides by Tailscale's own answer.
    if let Some(target) = args["tailnet"].as_str().filter(|t| !t.trim().is_empty()) {
        let (address, fingerprint) = resolve_tailnet_server(target.trim()).await?;
        return Ok(PairingPayload {
            addresses: vec![address],
            code: String::new(),
            fingerprint: Some(fingerprint),
        });
    }
    let text = args["link"]
        .as_str()
        .or_else(|| args["code"].as_str())
        .filter(|t| !t.trim().is_empty());
    let mut payload = PairingPayload::parse(text.ok_or("give the pairing link or code")?)?;
    if let Some(addresses) = args["addresses"].as_array() {
        payload.addresses = addresses
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
    }
    if let Some(fingerprint) = args["fingerprint"].as_str().filter(|f| !f.is_empty()) {
        payload.fingerprint = Some(Fingerprint::parse(fingerprint)?);
    }
    if payload.addresses.is_empty() {
        let hosts = args["hosts"]
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .filter_map(|h| h.trim().trim_matches(['[', ']']).parse().ok())
                    .collect()
            })
            .unwrap_or_default();
        let found = burrata_remote::discover::find_with_hosts(payload.code.clone(), hosts).await?;
        payload.addresses = vec![found.address];
        payload.fingerprint = Some(found.fingerprint);
    }
    Ok(payload)
}

/// A pin mismatch is the one pairing failure a person cannot read from the raw error: a server
/// presents a different certificate by name than by IP address, and each form has its own pin.
pub fn explain_pin_mismatch(error: String) -> String {
    let lower = error.to_lowercase();
    if lower.contains("certificate") || lower.contains("tls") || lower.contains("handshake") {
        format!(
            "{error}. The server's certificate does not match the fingerprint that was given. \
             A server presents one certificate by IP address and another by its name, each with its \
             own fingerprint: use the link printed by `burrata-daemon pair` (it carries the right one), \
             or the typed number, which asks the server itself."
        )
    } else {
        error
    }
}

/// The port a Burrata server listens on when its address names none.
const TAILNET_PORT: u16 = 8787;

/// `junco`, `junco.tailnet.ts.net`, `100.x.y.z` or `https://host:port` to the address to dial and
/// the certificate it presents now. The tailnet itself authenticates the address (WireGuard), and
/// the server then asks Tailscale whether this device belongs to the same account.
async fn resolve_tailnet_server(
    target: &str,
) -> Result<(String, burrata_remote::Fingerprint), String> {
    let bare = target
        .trim_start_matches("https://")
        .trim_end_matches('/')
        .to_owned();
    let (host, port) = match bare.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => (
            host.to_owned(),
            port.parse::<u16>()
                .map_err(|_| "that port is not a number")?,
        ),
        _ => (bare.clone(), TAILNET_PORT),
    };
    let probe_host = host.clone();
    let fingerprint = tokio::task::spawn_blocking(move || {
        burrata_remote::pin::probe_fingerprint(&probe_host, port)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| {
        format!("{e}. Is Burrata running on {host} and is it on your Tailscale network?")
    })?;
    let address = burrata_remote::pairing::normalize_address(&format!("https://{host}:{port}"))?;
    Ok((address, fingerprint))
}

/// A device on the tailnet signed in to the same Tailscale account as this one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailnetPeer {
    pub name: String,
    pub dns_name: String,
    pub ip: String,
}

/// The online devices of this device's own Tailscale account, from `tailscale status --json`.
pub fn same_account_peers(status: &str) -> Vec<TailnetPeer> {
    let Ok(value) = serde_json::from_str::<Value>(status) else {
        return Vec::new();
    };
    let Some(own) = value["Self"]["UserID"].as_i64().filter(|id| *id > 0) else {
        return Vec::new();
    };
    let mut peers: Vec<TailnetPeer> = value["Peer"]
        .as_object()
        .into_iter()
        .flat_map(|map| map.values())
        .filter(|p| p["UserID"].as_i64() == Some(own) && p["Online"].as_bool() == Some(true))
        .filter_map(|p| {
            Some(TailnetPeer {
                name: p["HostName"].as_str()?.to_owned(),
                dns_name: p["DNSName"].as_str()?.trim_end_matches('.').to_owned(),
                ip: p["TailscaleIPs"].as_array()?.iter().find_map(|ip| {
                    ip.as_str()
                        .filter(|ip| !ip.contains(':'))
                        .map(str::to_owned)
                })?,
            })
        })
        .collect();
    peers.sort_by(|a, b| a.name.cmp(&b.name));
    peers
}

/// Burrata servers among this account's tailnet devices: the ones that answer TLS on the default
/// port ("Found on Tailscale: junco").
pub async fn tailnet_servers() -> Vec<Value> {
    let status = tokio::task::spawn_blocking(|| {
        std::process::Command::new("tailscale")
            .args(["status", "--json"])
            .stderr(std::process::Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
    })
    .await
    .ok()
    .flatten()
    .unwrap_or_default();
    let probes = same_account_peers(&status)
        .into_iter()
        .map(|peer| async move {
            let ip = peer.ip.clone();
            let seen = tokio::time::timeout(
                Duration::from_secs(3),
                tokio::task::spawn_blocking(move || {
                    burrata_remote::pin::probe_fingerprint(&ip, TAILNET_PORT)
                }),
            )
            .await;
            matches!(seen, Ok(Ok(Ok(_)))).then(|| {
                json!({"name": peer.name,
                "address": format!("https://{}:{TAILNET_PORT}", peer.dns_name),
                "ip": peer.ip})
            })
        });
    futures_util::future::join_all(probes)
        .await
        .into_iter()
        .flatten()
        .collect()
}

#[cfg(test)]
mod tailnet_tests {
    use super::*;

    #[test]
    fn only_online_devices_of_the_same_account_are_offered() {
        let status = r#"{"Self":{"UserID":7},"Peer":{
            "a":{"UserID":7,"Online":true,"HostName":"junco","DNSName":"junco.t.ts.net.","TailscaleIPs":["100.1.1.1","fd7a:115c:a1e0::1"]},
            "b":{"UserID":7,"Online":false,"HostName":"asleep","DNSName":"asleep.t.ts.net.","TailscaleIPs":["100.1.1.2"]},
            "c":{"UserID":9,"Online":true,"HostName":"theirs","DNSName":"theirs.t.ts.net.","TailscaleIPs":["100.1.1.3"]}}}"#;
        let peers = same_account_peers(status);
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].name, "junco");
        assert_eq!(peers[0].dns_name, "junco.t.ts.net");
        assert_eq!(peers[0].ip, "100.1.1.1");
        assert!(same_account_peers("{}").is_empty());
    }
}

#[cfg(test)]
mod exchange_tests {
    use super::*;

    #[tokio::test]
    async fn pending_library_reload_does_not_delay_the_first_play() {
        let bus = crate::events::EventBus::new(None);
        let shown = ShownChanges::new(bus.clone());
        let library = ShownChange {
            library: true,
            history: false,
        };
        shown.note(library);
        shown.note(library);
        assert_eq!(bus.last_seq(), 1);
        shown.note(ShownChange {
            library: false,
            history: true,
        });
        assert_eq!(bus.last_seq(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn stalled_candidate_probes_keep_status_bounded_and_ordered() {
        let count = 12;
        let peers = (0..count)
            .map(|index| DirPeer {
                id: index.to_string(),
                name: format!("Peer {index}"),
            })
            .collect();
        let mut started = 0;
        let before = tokio::time::Instant::now();
        let candidates = probe_candidates(peers, |id| {
            started += 1;
            async move {
                match id.as_str() {
                    "1" => Some(true),
                    "2" => Some(false),
                    _ => std::future::pending().await,
                }
            }
        })
        .await;

        assert!(before.elapsed() >= CANDIDATE_STATUS_BUDGET);
        assert!(before.elapsed() < CANDIDATE_PROBE_TIMEOUT * 2);
        assert!(started > CANDIDATE_PROBE_CONCURRENCY);
        assert!(started < count);
        assert_eq!(candidates.len(), count);
        for (index, candidate) in candidates.iter().enumerate() {
            assert_eq!(
                *candidate,
                json!({
                    "peer": index.to_string(), "name": format!("Peer {index}"),
                    "reachable": matches!(index, 1 | 2), "hub": index == 1,
                })
            );
        }
    }

    #[test]
    fn rr7_refuse_legacy_relay_page_before_accepting_receipts() {
        let mut page = json!({"protocol":3,"vv":{"note":"42"},"ops":[]});
        assert!(exchange_page(&page, "relay").is_err());
        page["protocol"] = json!(4);
        assert!(exchange_page(&page, "relay").is_ok());
    }

    #[test]
    fn sync_requires_current_version_and_authenticated_ordered_pages() {
        for legacy in 1..PROTOCOL {
            assert!(require_protocol(&json!({"protocol":legacy})).is_err());
        }
        assert!(require_protocol(&json!({})).is_err());
        assert!(require_protocol(&json!({"protocol":PROTOCOL})).is_ok());
        let op = json!({"kind":"note","key":"x","origin":"source","hlc":"h","deleted":false,"delivery":["relay",4]});
        let page = json!({"protocol":PROTOCOL,"vv":{},"ops":[op]});
        assert!(exchange_page(&page, "relay").is_ok());
        assert!(exchange_page(&page, "source").is_err());
        assert!(
            exchange_page(&json!({"protocol":PROTOCOL,"vv":{},"ops":[op,op]}), "relay").is_err()
        );
    }

    #[test]
    fn protocol_v2_permission_probe_and_wire_receipts_resume_library() {
        let dir = tempfile::tempdir().unwrap();
        let open = |name: &str| {
            Store::open(
                &dir.path().join(name),
                Arc::new(burrata_store::hooks::NoopStoreHooks),
            )
            .unwrap()
        };
        let a = open("a.sqlite");
        let b = open("b.sqlite");
        let sender = a.sync_device_id().unwrap();
        let receiver = b.sync_device_id().unwrap();
        let categories = vec!["library".to_owned(), CATEGORY_CONNECTIONS.to_owned()];
        a.sync_peer_activate(&receiver, "B", &categories, "initiator")
            .unwrap();
        let link = a.sync_peer(&receiver).unwrap().unwrap();
        let enabled = SyncPermissions {
            library: true,
            connections: true,
        };
        assert!(peer_categories(&link, &BTreeMap::new(), enabled).is_empty());
        a.set_note("artist", "name:x", "X", "withheld", None)
            .unwrap();
        a.sync_collect().unwrap();
        a.sync_put_local(KIND_DEVICE, &sender, &json!({"name":"A"}))
            .unwrap();
        for library in [false, true] {
            let permissions = SyncPermissions {
                library,
                connections: true,
            };
            let vv = wire_vv(b.sync_vv_for(&sender).unwrap(), permissions);
            let send = peer_categories(&link, &vv, enabled);
            let (ops, more) = a.sync_ops_for(&vv, &send, 1).unwrap();
            assert!(!more);
            assert_eq!(ops.len(), 1);
            let message = json!({"protocol":PROTOCOL,"vv":wire_vv(a.sync_vv_for(&receiver).unwrap(),enabled),"ops":ops});
            let (remote, received) = exchange_page(&message, &sender).unwrap();
            let receive = peer_categories(&link, &remote, permissions);
            assert_eq!(
                b.sync_apply_peer_with(&sender, true, &received, &receive, true)
                    .unwrap()
                    .applied,
                1
            );
            assert_eq!(b.get_note("artist", "name:x").unwrap().is_some(), library);
            let ack = wire_vv(b.sync_vv_for(&sender).unwrap(), permissions);
            a.sync_peer_progress(&receiver, Some(&ack), 0, None)
                .unwrap();
            assert_eq!(
                a.sync_pending_for(&receiver).unwrap(),
                if library { 0 } else { 1 }
            );
        }
    }

    #[tokio::test]
    async fn expired_waiters_leave_the_next_exchange_unblocked() {
        let gate = Arc::new(tokio::sync::Mutex::new(()));
        let active = Arc::clone(&gate).lock_owned().await;
        assert!(exchange_slot(&gate, Duration::from_millis(1))
            .await
            .is_err());
        drop(active);
        assert!(exchange_slot(&gate, Duration::from_secs(1)).await.is_ok());
    }

    /// A cancelled waiter (such as a timed-out first sync) must not release the
    /// gate while the detached blocking store task is still running.
    #[tokio::test]
    async fn cancelled_gate_holder_keeps_serialization_until_blocking_work_finishes() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(
            Store::open(
                &dir.path().join("sync.sqlite"),
                Arc::new(burrata_store::hooks::NoopStoreHooks),
            )
            .unwrap(),
        );
        let gate = Arc::new(tokio::sync::Mutex::new(()));
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let first_gate = Arc::clone(&gate).lock_owned().await;
        let first_store = Arc::clone(&store);
        let first = tokio::spawn(async move {
            let _ = on_store_gated(&first_store, first_gate, move |_| {
                let _ = entered_tx.send(());
                release_rx.recv().unwrap();
                Ok::<(), String>(())
            })
            .await;
        });
        tokio::time::timeout(Duration::from_secs(5), entered_rx)
            .await
            .expect("blocking store work started")
            .unwrap();
        first.abort();
        assert!(first.await.unwrap_err().is_cancelled());
        assert!(
            Arc::clone(&gate).try_lock_owned().is_err(),
            "the gate was released before the detached blocking work finished"
        );
        release_tx.send(()).unwrap();
        let _held = tokio::time::timeout(Duration::from_secs(5), Arc::clone(&gate).lock_owned())
            .await
            .expect("the gate was released after the blocking work finished");
    }

    #[test]
    fn a_responder_link_is_paused_while_this_computer_is_not_listening() {
        let blocked = blocked_reason("responder", "active", None, true).unwrap();
        assert!(blocked.0.contains("isn't visible on your network"));
        assert_eq!(blocked.1, Some("turnOnSharing"));
        assert!(
            blocked_reason("responder", "active", None, false).is_none(),
            "visible: nothing blocks it"
        );
        assert!(
            blocked_reason("initiator", "active", None, true).is_none(),
            "an initiator dials out"
        );
        assert!(
            blocked_reason("responder", "stopped", None, true).is_none(),
            "a stopped link is not blocked"
        );
    }
}

#[cfg(test)]
mod beat_turn_tests {
    use super::*;

    #[tokio::test]
    async fn a_device_that_does_not_answer_cannot_hold_up_the_others() {
        let budget = Duration::from_millis(400);
        let done = std::sync::Mutex::new(Vec::new());
        let step = |(name, pages): (&'static str, u32)| {
            let done = &done;
            async move {
                if name == "stalled" {
                    std::future::pending::<()>().await;
                }
                done.lock().unwrap().push(name);
                (pages > 1).then_some((name, pages - 1))
            }
        };
        let started = Instant::now();
        let waiting = take_turns(vec![("stalled", 9), ("one", 2), ("two", 1)], budget, step).await;
        assert!(!waiting, "the stalled one does not start the next run");
        assert_eq!(*done.lock().unwrap(), ["one", "two", "one"]);
        assert!(started.elapsed() < Duration::from_secs(5));
        // Two that stall use up the time; the third is told apart.
        done.lock().unwrap().clear();
        let turns = vec![("stalled", 1), ("stalled", 1), ("one", 1)];
        assert!(take_turns(turns, budget, step).await);
        assert!(done.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn devices_that_stall_first_do_not_starve_the_others_over_several_passes() {
        let done = std::sync::Mutex::new(Vec::new());
        let last = std::sync::Mutex::new(None::<String>);
        let mut waiting = Vec::new();
        for pages_left in (1..=3).rev() {
            let mut turns = vec![("a-stalled", 1), ("b-stalled", 1), ("c", pages_left)];
            let start = last.lock().unwrap().clone();
            start_after(&mut turns, start.as_deref(), |turn| turn.0);
            let step = |(name, pages): (&'static str, u32)| {
                let (done, last) = (&done, &last);
                async move {
                    *last.lock().unwrap() = Some(name.to_owned());
                    if name.ends_with("stalled") {
                        std::future::pending::<()>().await;
                    }
                    done.lock().unwrap().push(name);
                    (pages > 1).then_some((name, pages - 1))
                }
            };
            waiting.push(take_turns(turns, Duration::from_millis(200), step).await);
        }
        assert!(waiting[0], "the first pass never reaches the third device");
        assert_eq!(*done.lock().unwrap(), ["c", "c"], "each later pass does");
        // A device that is gone, or none at all, does not break the order.
        let mut turns = vec!["d", "a"];
        start_after(&mut turns, Some("b"), |turn| turn);
        assert_eq!(turns, ["d", "a"]);
        start_after(&mut turns, Some("z"), |turn| turn);
        assert_eq!(turns, ["a", "d"]);
        start_after(&mut Vec::<&str>::new(), Some("z"), |turn| turn);
    }
}
