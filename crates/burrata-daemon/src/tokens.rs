//! Device tokens: the credentials a network client uses.
//!
//! Loopback keeps the two discovery tokens (full and read-only). Everything
//! that arrives over the network must present a token minted here, on this
//! machine, by `burrata-daemon token create`. A token has a tier, a name (the
//! device it was minted for), a creation time and a last-used time. Only a
//! SHA-256 of the secret is stored; the clear token is printed once.
//!
//! Token format: `brt_<id>_<secret>` (`id` = 8 hex characters, the public
//! handle used by `token revoke`; `secret` = 64 hex characters).
//!
//! The store is `device-tokens.json` (owner-only, atomic writes). While a
//! daemon runs it is the only writer; the CLI then goes through the daemon's
//! loopback `/v1/tokens` routes. With no daemon running the CLI writes the
//! file itself under the daemon's data-dir lock.
use crate::device_access::{self, DevicePermissions, DeviceType};
use crate::guest_access::GuestPermissions;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use uuid::Uuid;

/// Browser guest sessions are named `guest-<suffix>` (see `web.rs`).
pub const GUEST_PREFIX: &str = "guest-";
/// The session the Android shell mints for its own WebView at startup. Ordinary creation and renaming refuse this
/// prefix, so only [`TokenStore::create_embedded`] can produce a device the policy treats as "the person holding this device".
pub const EMBEDDED_PREFIX: &str = "embedded-app:";
/// Party-mode guests (item 73c) are guests whose name carries this prefix
/// (`guest-party-<suffix>`); plain guest suffixes are hex, so no ordinary
/// guest session can look like one.
pub const PARTY_GUEST_PREFIX: &str = "guest-party-";
/// An ordinary guest session minted over LAN HTTP, never a device credential.
pub(crate) const LAN_GUEST_PREFIX: &str = "guest-lan-";
pub const TOKENS_FILE: &str = "device-tokens.json";
const PREFIX: &str = "brt_";
/// Last-used times are persisted at most this often.
const PERSIST_INTERVAL: Duration = Duration::from_secs(30);
const MAX_NAME: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    Downloads,
    Read,
    Control,
    Manage,
    /// Minted on the device itself; the only tier that may run ordinary
    /// deletions remotely (two-step, audited), and only when the daemon runs
    /// with `remoteManage`.
    Admin,
}

impl Tier {
    pub const fn as_str(self) -> &'static str {
        match self {
            Tier::Downloads => "downloads",
            Tier::Read => "read",
            Tier::Control => "control",
            Tier::Manage => "manage",
            Tier::Admin => "admin",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "read" => Some(Tier::Read),
            "control" => Some(Tier::Control),
            "manage" => Some(Tier::Manage),
            "admin" => Some(Tier::Admin),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    // Runtime-only. Restored listening sessions wait for an open admission.
    #[serde(skip)]
    paused: bool,
    // Bound only by a validated party checkpoint. A paused listening
    // cookie can rejoin that party, without reopening guest listening.
    #[serde(skip)]
    party_only: bool,
    #[serde(skip)]
    revision: u64,
    id: String,
    name: String,
    tier: Tier,
    /// Hex SHA-256 of the secret part.
    hash: String,
    created_at: DateTime<Utc>,
    last_used_at: Option<DateTime<Utc>>,
    /// Browser guest sessions expire; ordinary device tokens never do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expires_at: Option<DateTime<Utc>>,
    /// The owner allowed this one device to sync the library and connections.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    sync_allowed: bool,
    /// The device asked for sync access and the owner has not answered yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    sync_requested: bool,
    /// The switches of a permissioned guest (see `crate::guest_access`); absent for devices; a guest without them shares nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    guest: Option<GuestPermissions>,
    /// How this device paired (app, browser or server). Absent on older records: see [`Record::kind`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    device_type: Option<DeviceType>,
    /// The device's switches. Absent on older records: they are held to what their tier allowed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    permissions: Option<DevicePermissions>,
}

impl Record {
    fn session_name(&self) -> String {
        if self.party_only && self.paused {
            format!("{PARTY_GUEST_PREFIX}{}", self.id)
        } else {
            self.name.clone()
        }
    }
    /// The kind of device. An older record carries none: a browser session always expires with
    /// its cookie (older ones were given that deadline when the server started), so a record that
    /// never expires was paired by an app through the native pairing path and stays an app, with
    /// its sync link intact.
    fn kind(&self) -> DeviceType {
        self.device_type.unwrap_or(if self.expires_at.is_some() {
            DeviceType::Browser
        } else {
            DeviceType::App
        })
    }

    fn switches(&self) -> DevicePermissions {
        self.permissions
            .clone()
            .unwrap_or_else(|| device_access::from_tier(self.tier, self.kind(), self.sync_allowed))
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File_ {
    version: u32,
    tokens: Vec<Record>,
    /// What new guest sessions start with. Absent: the defaults of a new guest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    guest_policy: Option<GuestPermissions>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    guest_restart: Option<GuestRestart>,
    /// Tells this host from any other a browser meets at the same address. Not a secret.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    host_id: Option<String>,
}

/// Present only when the owner opts in. The entry may still be closed.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct GuestRestart {
    entry: Option<SavedGuestEntry>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct SavedGuestEntry {
    pub(crate) expires_at: Option<u64>,
    pub(crate) code: Option<String>,
}

impl std::fmt::Debug for SavedGuestEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SavedGuestEntry")
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// What `token list` shows (never the hash or the secret).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenInfo {
    pub id: String,
    pub name: String,
    pub tier: Tier,
    pub created_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub sync_allowed: bool,
    #[serde(default)]
    pub sync_requested: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guest_permissions: Option<GuestPermissions>,
    /// How the device paired.
    #[serde(default)]
    pub device_type: DeviceType,
    /// What the device may do, as switches (older records: what their tier allowed).
    #[serde(default)]
    pub permissions: DevicePermissions,
}

/// Whether a device of this tier and name may ever be given sync access:
/// never a guest, never a downloads-only or read-only device.
pub fn can_hold_sync(tier: Tier, name: &str) -> bool {
    !guest_name(name) && matches!(tier, Tier::Control | Tier::Manage | Tier::Admin)
}

/// An authenticated device.
#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub tier: Tier,
    /// The owner allowed this device to sync (see [`TokenStore::set_sync`]).
    pub sync_allowed: bool,
    pub device_type: DeviceType,
    /// The saved switches; `None` for an older record (see [`device_access::of`]).
    pub permissions: Option<DevicePermissions>,
}

/// What a session's switches are. A browser guest's record without any shares nothing; party
/// guests and paired devices have none.
fn switches(record: &Record) -> Option<GuestPermissions> {
    if guest_name(&record.name) && !record.name.starts_with(PARTY_GUEST_PREFIX) {
        Some(record.guest.clone().unwrap_or_default().mapped())
    } else {
        record.guest.clone().map(GuestPermissions::mapped)
    }
}

pub(crate) fn guest_name(name: &str) -> bool {
    name.starts_with(GUEST_PREFIX)
}

impl Device {
    pub(crate) fn connections_only_sync(&self) -> bool {
        self.tier == Tier::Read
            && self.sync_allowed
            && self.device_type != DeviceType::Browser
            && !self.is_guest()
            && self
                .permissions
                .as_ref()
                .is_some_and(|p| p.sync_connections && !p.sync_library)
    }

    /// A browser guest session: read-only and kept away from server
    /// configuration (see [`crate::remote::guest_allows`]).
    pub fn is_guest(&self) -> bool {
        guest_name(&self.name)
    }

    pub(crate) fn is_lan_guest(&self) -> bool {
        self.name.starts_with(LAN_GUEST_PREFIX)
    }

    /// A guest that joined through a party link (may use the party tools).
    pub fn is_party_guest(&self) -> bool {
        self.name.starts_with(PARTY_GUEST_PREFIX)
    }

    /// The embedded app's own session (see [`EMBEDDED_PREFIX`]).
    pub fn is_embedded(&self) -> bool {
        self.name.starts_with(EMBEDDED_PREFIX)
    }
}

impl From<&Record> for TokenInfo {
    fn from(record: &Record) -> Self {
        Self {
            id: record.id.clone(),
            name: record.name.clone(),
            tier: record.tier,
            created_at: record.created_at,
            last_used_at: record.last_used_at,
            expires_at: record.expires_at,
            sync_allowed: record.sync_allowed,
            sync_requested: record.sync_requested,
            guest_permissions: switches(record),
            device_type: record.kind(),
            permissions: record.switches(),
        }
    }
}

fn hash_secret(secret: &str) -> String {
    Sha256::digest(secret.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn random_hex(bytes_pairs: usize) -> String {
    (0..bytes_pairs)
        .map(|_| Uuid::new_v4().simple().to_string())
        .collect()
}

struct State {
    file: File_,
    dirty: bool,
    /// A revocation is applied in memory but not yet on disk. Retried on
    /// every lookup and at shutdown; while set, the old file would resurrect
    /// the device after a restart.
    revocation_pending: bool,
    persisted_at: Instant,
    /// Bumped for every snapshot taken for the disk; a stale snapshot never overwrites a newer one.
    sequence: u64,
}

/// Write snapshot `sequence`, unless a newer one is already on disk.
fn write_snapshot(
    written: &Mutex<u64>,
    path: &Path,
    sequence: u64,
    bytes: &[u8],
) -> Result<(), String> {
    let mut newest = written
        .lock()
        .map_err(|_| "token store is unavailable".to_owned())?;
    if sequence <= *newest {
        return Ok(());
    }
    write_atomic(path, bytes)?;
    *newest = sequence;
    Ok(())
}

/// Write `bytes` to `path` through a private temp file and an atomic rename, with an fsync.
/// The old file stays complete until the rename replaces it, on Windows too.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let temp = path.with_extension(format!("{}.tmp", Uuid::new_v4()));
    let result = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    // Make the rename itself durable where a directory can be flushed.
    #[cfg(unix)]
    if result.is_ok() {
        if let Some(directory) = path.parent().and_then(|p| std::fs::File::open(p).ok()) {
            let _ = directory.sync_all();
        }
    }
    result.map_err(|error| format!("cannot write {}: {error}", path.display()))
}

pub struct TokenStore {
    path: PathBuf,
    state: Mutex<State>,
    /// The newest snapshot sequence on disk; also serializes the writes.
    written: Arc<Mutex<u64>>,
    /// Bumped on every revocation so open streams re-check their device.
    revoked: tokio::sync::watch::Sender<u64>,
}

fn pause_unresumed_guests(file: &mut File_) {
    let resume = file
        .guest_restart
        .as_ref()
        .and_then(|r| r.entry.as_ref())
        .is_some_and(|e| {
            e.expires_at
                .is_none_or(|at| at > Utc::now().timestamp() as u64)
        });
    for r in &mut file.tokens {
        r.paused = !resume && guest_name(&r.name) && !r.name.starts_with(PARTY_GUEST_PREFIX);
    }
}

/// The stores open in this process. Two on one file would each overwrite the other's
/// saves, and a removed device would keep its access in one of them.
static OPEN: Mutex<Vec<(PathBuf, std::sync::Weak<TokenStore>)>> = Mutex::new(Vec::new());

impl TokenStore {
    /// The store of `data_dir`: the one this process already has open, else loaded from
    /// `data_dir/device-tokens.json` (absent means no tokens).
    pub fn open(data_dir: &Path) -> Result<Arc<Self>, String> {
        let key = std::fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
        let mut stores = OPEN.lock().map_err(|_| "token store is unavailable")?;
        stores.retain(|(_, store)| store.strong_count() > 0);
        if let Some(store) = stores
            .iter()
            .find_map(|(dir, store)| (*dir == key).then(|| store.upgrade()).flatten())
        {
            return Ok(store);
        }
        let store = Arc::new(Self::load(data_dir)?);
        stores.push((key, Arc::downgrade(&store)));
        Ok(store)
    }

    /// What starting to share does to guests: those whose sessions are not resumed wait.
    pub(crate) fn pause_unresumed_guests(&self) -> Result<(), String> {
        pause_unresumed_guests(&mut self.lock()?.file);
        Ok(())
    }

    fn load(data_dir: &Path) -> Result<Self, String> {
        let path = data_dir.join(TOKENS_FILE);
        let mut file = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice::<File_>(&bytes)
                .map_err(|error| format!("{} is malformed: {error}", path.display()))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => File_ {
                version: 1,
                tokens: Vec::new(),
                guest_policy: None,
                guest_restart: None,
                host_id: None,
            },
            Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
        };
        pause_unresumed_guests(&mut file);
        Ok(Self {
            path,
            state: Mutex::new(State {
                file,
                dirty: false,
                revocation_pending: false,
                persisted_at: Instant::now(),
                sequence: 0,
            }),
            written: Arc::new(Mutex::new(0)),
            revoked: tokio::sync::watch::channel(0).0,
        })
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, State>, String> {
        self.state
            .lock()
            .map_err(|_| "token store is unavailable".to_owned())
    }

    fn persist(&self, state: &mut State) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(&state.file).map_err(|error| error.to_string())?;
        state.sequence += 1;
        write_snapshot(&self.written, &self.path, state.sequence, &bytes)?;
        state.dirty = false;
        state.revocation_pending = false;
        state.persisted_at = Instant::now();
        Ok(())
    }

    /// Retry a revocation that could not be written yet.
    fn retry_pending(&self, state: &mut State) {
        if state.revocation_pending {
            let _ = self.persist(state);
        }
    }

    /// True while a revocation is applied in memory but not durable.
    pub fn revocation_pending(&self) -> bool {
        self.state
            .lock()
            .map(|s| s.revocation_pending)
            .unwrap_or(true)
    }

    /// Give browser sessions minted before they carried a deadline the one
    /// their cookie had. Only the exact default name (`Browser <6 hex>`) is
    /// treated as identifiable; anything else is left for device management.
    pub fn expire_legacy_browser_sessions(&self, lifetime: chrono::Duration) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        let mut changed = false;
        for record in &mut state.file.tokens {
            let legacy = record.expires_at.is_none()
                && record.name.strip_prefix("Browser ").is_some_and(|suffix| {
                    suffix.len() == 6 && suffix.chars().all(|c| c.is_ascii_hexdigit())
                });
            if legacy {
                record.expires_at = Some(record.created_at + lifetime);
                changed = true;
            }
        }
        if changed {
            let _ = self.persist(&mut state);
        }
    }

    /// Mint a token; returns its info and the clear token (shown once).
    pub fn create(&self, name: &str, tier: Tier) -> Result<(TokenInfo, String), String> {
        // Only the guest doors mint guest sessions.
        if guest_name(name.trim()) {
            return Err(format!(
                "names starting with {GUEST_PREFIX:?} are reserved for guest sessions"
            ));
        }
        self.create_expiring(name, tier, None)
    }

    /// [`TokenStore::create`] with an optional expiry (browser guest sessions).
    /// Expired tokens stop authenticating and are purged on the next mint.
    pub fn create_expiring(
        &self,
        name: &str,
        tier: Tier,
        expires_at: Option<DateTime<Utc>>,
    ) -> Result<(TokenInfo, String), String> {
        self.create_guest(name, tier, expires_at, None)
    }

    /// [`TokenStore::create_expiring`] carrying a guest's permission switches.
    pub fn create_guest(
        &self,
        name: &str,
        tier: Tier,
        expires_at: Option<DateTime<Utc>>,
        guest: Option<GuestPermissions>,
    ) -> Result<(TokenInfo, String), String> {
        if name.trim().starts_with(EMBEDDED_PREFIX) {
            return Err("That name is reserved".into());
        }
        self.create_named(name, tier, expires_at, guest)
    }

    /// The embedded shell's own session: the only way to get a device named with [`EMBEDDED_PREFIX`].
    pub fn create_embedded(
        &self,
        suffix: &str,
        tier: Tier,
        expires_at: Option<DateTime<Utc>>,
    ) -> Result<(TokenInfo, String), String> {
        self.create_named(
            &format!("{EMBEDDED_PREFIX}{suffix}"),
            tier,
            expires_at,
            None,
        )
    }

    fn create_named(
        &self,
        name: &str,
        tier: Tier,
        expires_at: Option<DateTime<Utc>>,
        guest: Option<GuestPermissions>,
    ) -> Result<(TokenInfo, String), String> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > MAX_NAME || name.chars().any(char::is_control)
        {
            return Err(format!(
                "--name must be 1-{MAX_NAME} characters without control characters"
            ));
        }
        let mut state = self.lock()?;
        let now = Utc::now();
        state
            .file
            .tokens
            .retain(|record| record.expires_at.is_none_or(|at| at > now));
        if state
            .file
            .tokens
            .iter()
            .any(|record| record.name.eq_ignore_ascii_case(name))
        {
            return Err(format!("a token named {name:?} already exists"));
        }
        let id = loop {
            let id = random_hex(1)[..8].to_owned();
            if state.file.tokens.iter().all(|record| record.id != id) {
                break id;
            }
        };
        let secret = random_hex(2);
        let guest = guest.map(|mut p| {
            p.daily_ai_requests = None;
            p.guest_conversions = None;
            p
        });
        let record = Record {
            paused: false,
            party_only: false,
            revision: 0,
            id: id.clone(),
            name: name.to_owned(),
            tier,
            hash: hash_secret(&secret),
            created_at: now,
            last_used_at: None,
            expires_at,
            sync_allowed: false,
            sync_requested: false,
            guest,
            device_type: None,
            permissions: None,
        };
        let info = TokenInfo::from(&record);
        state.file.version = 1;
        state.file.tokens.push(record);
        self.persist(&mut state)?;
        Ok((info, format!("{PREFIX}{id}_{secret}")))
    }

    pub fn list(&self) -> Result<Vec<TokenInfo>, String> {
        Ok(self
            .lock()?
            .file
            .tokens
            .iter()
            .map(TokenInfo::from)
            .collect())
    }

    /// Revoke by id (or by name when that is unambiguous). Returns the
    /// revoked token's info.
    pub fn revoke(&self, id_or_name: &str) -> Result<TokenInfo, String> {
        let mut state = self.lock()?;
        let position = state
            .file
            .tokens
            .iter()
            .position(|record| record.id == id_or_name)
            .or_else(|| {
                state
                    .file
                    .tokens
                    .iter()
                    .position(|record| record.name.eq_ignore_ascii_case(id_or_name))
            })
            .ok_or_else(|| format!("no token {id_or_name:?}"))?;
        self.remove_at(&mut state, position)
    }

    /// Automatic revocation: by id only, never by a display name, and `Ok`
    /// only once the token is off the disk. A token already gone from memory
    /// may still be in the file after a failed write, so write again then.
    pub fn revoke_id(&self, id: &str) -> Result<(), String> {
        let mut state = self.lock()?;
        match state.file.tokens.iter().position(|record| record.id == id) {
            Some(position) => self.remove_at(&mut state, position).map(|_| ()),
            None => self.persist(&mut state),
        }
    }

    fn remove_at(&self, state: &mut State, position: usize) -> Result<TokenInfo, String> {
        let record = state.file.tokens.remove(position);
        let persisted = self.persist(state);
        if persisted.is_err() {
            state.revocation_pending = true;
        }
        // End the device's open streams and event connections at once, even
        // if the file write failed (the in-memory list no longer has it).
        self.revoked.send_modify(|generation| *generation += 1);
        persisted?;
        Ok(TokenInfo::from(&record))
    }

    pub(crate) fn paused(&self, id: &str) -> bool {
        self.state.lock().is_ok_and(|s| {
            s.file.tokens.iter().any(|r| {
                r.id == id
                    && r.paused
                    && !r.party_only
                    && r.expires_at.is_none_or(|at| at > Utc::now())
            })
        })
    }

    /// Resolves once the device is no longer live: revoked at once, or expired
    /// (checked every few seconds). Open streams and event connections race
    /// this so a revoked device loses them immediately, not only new requests.
    pub async fn wait_revoked(&self, device_id: &str) {
        let mut changes = self.revoked.subscribe();
        loop {
            if self.lookup(device_id).is_none() {
                return;
            }
            let _ = tokio::time::timeout(Duration::from_secs(5), changes.changed()).await;
        }
    }

    pub(crate) fn transfer_revision(&self, id: &str) -> Option<u64> {
        let state = self.state.lock().ok()?;
        state
            .file
            .tokens
            .iter()
            .find(|r| {
                r.id == id
                    && (!r.paused || r.party_only)
                    && r.expires_at.is_none_or(|at| at > Utc::now())
            })
            .map(|r| r.revision)
    }

    pub(crate) async fn wait_transfer_change(&self, id: &str, revision: u64) {
        let mut changes = self.revoked.subscribe();
        while self.transfer_revision(id) == Some(revision) {
            let _ = tokio::time::timeout(Duration::from_secs(2), changes.changed()).await;
        }
    }

    /// Only reveal a paused session to its own authenticated transport.
    pub(crate) fn closed_token(&self, token: &str, lan: bool) -> bool {
        let Some((id, secret)) = token.strip_prefix(PREFIX).and_then(|s| s.split_once('_')) else {
            return false;
        };
        self.state.lock().is_ok_and(|state| {
            state.file.tokens.iter().any(|r| {
                r.paused
                    && !r.party_only
                    && r.id == id
                    && r.name.starts_with(LAN_GUEST_PREFIX) == lan
                    && r.expires_at.is_none_or(|at| at > Utc::now())
                    && burrata_service::auth::constant_time_eq(
                        r.hash.as_bytes(),
                        hash_secret(secret).as_bytes(),
                    )
            })
        })
    }

    /// Resolve a presented bearer token. Updates the last-used time (written
    /// at most every [`PERSIST_INTERVAL`]; [`TokenStore::flush`] writes it at
    /// shutdown).
    pub fn authenticate(&self, presented: &str) -> Option<Device> {
        self.authenticate_on(presented, false)
    }

    pub(crate) fn authenticate_lan_guest(&self, presented: &str) -> Option<Device> {
        self.authenticate_on(presented, true)
    }

    fn authenticate_on(&self, presented: &str, lan_guests: bool) -> Option<Device> {
        let rest = presented.strip_prefix(PREFIX)?;
        let (id, secret) = rest.split_once('_')?;
        let digest = hash_secret(secret);
        let mut state = self.state.lock().ok()?;
        self.retry_pending(&mut state);
        let record = state
            .file
            .tokens
            .iter_mut()
            .find(|record| record.id == id)?;
        if !burrata_service::auth::constant_time_eq(record.hash.as_bytes(), digest.as_bytes()) {
            return None;
        }
        if record.expires_at.is_some_and(|at| at <= Utc::now()) {
            return None;
        }
        if record.paused && !record.party_only {
            return None;
        }
        let lan_guest = record.name.starts_with(LAN_GUEST_PREFIX);
        if (lan_guests && !lan_guest && !record.name.starts_with(PARTY_GUEST_PREFIX))
            || (!lan_guests && lan_guest)
        {
            return None;
        }
        record.last_used_at = Some(Utc::now());
        let device = Device {
            id: record.id.clone(),
            name: record.session_name(),
            tier: record.tier,
            sync_allowed: record.sync_allowed,
            device_type: record.kind(),
            permissions: record.permissions.clone(),
        };
        state.dirty = true;
        // The last-used time is only a convenience: write it from a background thread, so a slow disk
        // (an fsync behind a busy sync) never holds the request or the token lock.
        let snapshot = (state.persisted_at.elapsed() >= PERSIST_INTERVAL
            && !state.revocation_pending)
            .then(|| serde_json::to_vec_pretty(&state.file).ok())
            .flatten();
        let sequence = snapshot.as_ref().map(|_| {
            state.persisted_at = Instant::now();
            state.sequence += 1;
            state.sequence
        });
        drop(state);
        if let (Some(bytes), Some(sequence)) = (snapshot, sequence) {
            let (written, path) = (self.written.clone(), self.path.clone());
            std::thread::spawn(move || {
                let _ = write_snapshot(&written, &path, sequence, &bytes);
            });
        }
        Some(device)
    }

    /// The live (not revoked, not expired) device with this id. Used to
    /// validate signed stream links; does not touch the last-used time.
    pub fn lookup(&self, id: &str) -> Option<Device> {
        let mut state = self.state.lock().ok()?;
        self.retry_pending(&mut state);
        let record = state.file.tokens.iter().find(|record| record.id == id)?;
        if record.expires_at.is_some_and(|at| at <= Utc::now()) {
            return None;
        }
        if record.paused && !record.party_only {
            return None;
        }
        Some(Device {
            id: record.id.clone(),
            name: record.session_name(),
            tier: record.tier,
            sync_allowed: record.sync_allowed,
            device_type: record.kind(),
            permissions: record.permissions.clone(),
        })
    }

    /// What new guest sessions start with (absent: the defaults of a new guest).
    pub fn guest_policy(&self) -> Option<GuestPermissions> {
        self.state.lock().ok()?.file.guest_policy.clone()
    }

    pub(crate) fn guest_resume_enabled(&self) -> bool {
        self.state
            .lock()
            .is_ok_and(|state| state.file.guest_restart.is_some())
    }

    pub(crate) fn saved_guest_entry(&self) -> Option<SavedGuestEntry> {
        self.state
            .lock()
            .ok()?
            .file
            .guest_restart
            .as_ref()?
            .entry
            .clone()
    }

    pub(crate) fn set_guest_sharing(
        &self,
        policy: Option<GuestPermissions>,
        resume: Option<bool>,
        entry: Option<SavedGuestEntry>,
        stop: bool,
    ) -> Result<(), String> {
        let mut state = self.lock()?;
        let enabled = resume.unwrap_or(state.file.guest_restart.is_some());
        let entry = entry.filter(|_| policy.is_some());
        let reopen = entry.is_some();
        let close = stop || policy.is_none();
        let old = std::mem::replace(
            &mut state.file.guest_restart,
            enabled.then_some(GuestRestart { entry }),
        );
        let old_policy = std::mem::replace(&mut state.file.guest_policy, policy);
        let saved = self.persist(&mut state);
        // Closing takes effect now even if the file cannot be written; the caller still gets the error.
        if saved.is_err() && !close {
            state.file.guest_restart = old;
            state.file.guest_policy = old_policy;
            return saved;
        }
        state.revocation_pending |= saved.is_err(); // written again later
                                                    // A policy-only update must leave independently invited guests alone.
        if !close && !reopen {
            return Ok(());
        }
        // Change the admission and session state under one lock. A party
        // has its own lifetime, independent of the listening entry.
        for r in &mut state.file.tokens {
            if guest_name(&r.name) && !r.name.starts_with(PARTY_GUEST_PREFIX) && r.paused == reopen
            {
                r.paused = !reopen;
                r.revision += 1;
            }
        }
        self.revoked.send_modify(|g| *g += 1);
        saved
    }

    /// Made on first use and kept with the sessions.
    pub(crate) fn host_id(&self) -> Option<String> {
        let mut state = self.lock().ok()?;
        if state.file.host_id.is_none() {
            state.file.host_id = Some(random_hex(1));
            state.dirty = true;
            // A failed write stays dirty and is tried again by the next flush.
            let _ = self.persist(&mut state);
        }
        state.file.host_id.clone()
    }

    /// A live listening guest can carry explicit switches or the legacy policy.
    /// An absent, expired or different kind of device cannot fall back to the legacy policy.
    pub(crate) fn listening_guest_permissions(&self, id: &str) -> Option<Option<GuestPermissions>> {
        let state = self.state.lock().ok()?;
        let record = state.file.tokens.iter().find(|record| record.id == id)?;
        if record.paused
            || !guest_name(&record.name)
            || record.name.starts_with(PARTY_GUEST_PREFIX)
            || record.expires_at.is_some_and(|at| at <= Utc::now())
        {
            return None;
        }
        Some(switches(record))
    }

    /// The switches of a live permissioned guest session.
    pub fn guest_permissions(&self, id: &str) -> Option<GuestPermissions> {
        let state = self.state.lock().ok()?;
        let record = state.file.tokens.iter().find(|record| record.id == id)?;
        if record.expires_at.is_some_and(|at| at <= Utc::now()) {
            return None;
        }
        switches(record)
    }

    pub(crate) fn set_party_starter(&self, id: &str, active: bool) -> bool {
        let Ok(mut state) = self.lock() else {
            return false;
        };
        let Some(r) = state.file.tokens.iter_mut().find(|r| r.id == id) else {
            return false;
        };
        if active
            && (!guest_name(&r.name)
                || r.name.starts_with(PARTY_GUEST_PREFIX)
                || r.tier != Tier::Read
                || r.expires_at.is_some_and(|t| t <= Utc::now())
                || !switches(r).is_some_and(|p| p.can_start_party))
        {
            return false;
        }
        r.party_only = active;
        true
    }

    /// Withdraw a temporary party stream grant without cancelling guest listening.
    pub(crate) fn end_party_streams(&self, id: &str) {
        let Ok(mut state) = self.lock() else { return };
        if let Some(record) = state
            .file
            .tokens
            .iter_mut()
            .find(|r| r.id == id && guest_name(&r.name))
        {
            record.revision += 1;
            self.revoked.send_modify(|generation| *generation += 1);
            let _ = self.persist(&mut state);
        }
    }

    /// Ends what party guests have open (streams, signed links' bodies); their sessions stay.
    pub(crate) fn bump_party_guests(&self) {
        let Ok(mut state) = self.lock() else { return };
        for record in &mut state.file.tokens {
            if record.name.starts_with(PARTY_GUEST_PREFIX) {
                record.revision += 1;
            }
        }
        self.revoked.send_modify(|g| *g += 1);
        let _ = self.persist(&mut state);
    }

    /// Replace one guest's switches. Only browser guests (not party guests, not devices) carry them.
    pub fn set_guest_permissions(
        &self,
        id: &str,
        permissions: GuestPermissions,
    ) -> Result<TokenInfo, String> {
        let mut state = self.lock()?;
        let record = state
            .file
            .tokens
            .iter_mut()
            .find(|record| record.id == id)
            .ok_or("No such guest")?;
        if !guest_name(&record.name) || record.name.starts_with(PARTY_GUEST_PREFIX) {
            return Err("only a guest session has permission switches".into());
        }
        let mut permissions = permissions;
        permissions.daily_ai_requests = None;
        permissions.guest_conversions = None;
        if record.guest.as_ref() != Some(&permissions) {
            record.revision += 1;
            self.revoked.send_modify(|g| *g += 1);
        }
        record.guest = Some(permissions);
        let info = TokenInfo::from(&*record);
        self.persist(&mut state)?;
        Ok(info)
    }

    pub(crate) fn guest_commit_guard(
        &self,
        id: &str,
        expected: &GuestPermissions,
    ) -> Option<impl Drop + '_> {
        let state = self.state.lock().ok()?;
        state.file.tokens.iter().find(|record| {
            record.id == id
                && guest_name(&record.name)
                && !record.name.starts_with(PARTY_GUEST_PREFIX)
                && record.expires_at.is_none_or(|at| at > Utc::now())
                && !record.paused
                && switches(record).as_ref() == Some(expected)
        })?;
        Some(state)
    }

    /// "Give lasting access": a guest becomes a paired device that never expires.
    /// `control` picks the control tier (else read-only); sync stays off until the owner allows it.
    pub fn give_lasting_access(
        &self,
        id: &str,
        name: &str,
        control: bool,
    ) -> Result<TokenInfo, String> {
        let name = name.trim();
        if name.is_empty()
            || name.chars().count() > MAX_NAME
            || name.chars().any(char::is_control)
            || guest_name(name)
        {
            return Err(format!(
                "the name must be 1-{MAX_NAME} characters, without control characters"
            ));
        }
        let mut state = self.lock()?;
        if state
            .file
            .tokens
            .iter()
            .any(|r| r.id != id && r.name.eq_ignore_ascii_case(name))
        {
            return Err(format!("a device named {name:?} already exists"));
        }
        let record = state
            .file
            .tokens
            .iter_mut()
            .find(|record| record.id == id)
            .ok_or("No such guest")?;
        if !guest_name(&record.name) || record.name.starts_with(PARTY_GUEST_PREFIX) {
            return Err("only a guest session can be given lasting access".into());
        }
        if record.name.starts_with(LAN_GUEST_PREFIX) {
            return Err("Pair this device over HTTPS to give it lasting access".into());
        }
        record.name = name.to_owned();
        record.tier = if control { Tier::Control } else { Tier::Read };
        record.expires_at = None;
        record.paused = false;
        record.revision += 1;
        self.revoked.send_modify(|g| *g += 1);
        record.guest = None;
        let info = TokenInfo::from(&*record);
        self.persist(&mut state)?;
        Ok(info)
    }

    /// A device asks the owner for sync access. Refused for guests and for
    /// downloads-only or read-only devices; a no-op when already allowed.
    pub fn request_sync(&self, id: &str) -> Result<TokenInfo, String> {
        let mut state = self.lock()?;
        let record = state
            .file
            .tokens
            .iter_mut()
            .find(|record| record.id == id)
            .ok_or("No such paired device")?;
        if !can_hold_sync(record.tier, &record.name) {
            return Err("this device cannot be given sync access".into());
        }
        if !record.sync_allowed {
            record.sync_requested = true;
        }
        let info = TokenInfo::from(&*record);
        self.persist(&mut state)?;
        Ok(info)
    }

    /// The owner answers: `allowed` grants sync to this one device (clearing
    /// the request); false declines or revokes it. The device keeps its tier.
    pub fn set_sync(&self, id: &str, allowed: bool) -> Result<TokenInfo, String> {
        let mut state = self.lock()?;
        let record = state
            .file
            .tokens
            .iter_mut()
            .find(|record| record.id == id)
            .ok_or("No such paired device")?;
        if allowed && !can_hold_sync(record.tier, &record.name) {
            return Err("this device cannot be given sync access".into());
        }
        if allowed && record.kind() == DeviceType::Browser {
            return Err("a web browser cannot sync: it uses this library directly".into());
        }
        // Sync is a pair of switches in the device's record; keep them and the flag one thing.
        let mut perms = record.switches();
        perms.sync_library = allowed;
        perms.sync_connections = allowed;
        record.device_type = Some(record.kind());
        record.permissions = Some(perms);
        record.sync_allowed = allowed;
        record.sync_requested = false;
        let info = TokenInfo::from(&*record);
        self.persist(&mut state)?;
        Ok(info)
    }

    /// The owner renames one paired device and/or switches its control: `control`
    /// true gives the control tier, false the read-only tier. Only Read and
    /// Control devices can be switched; guests, downloads-only, manage and admin
    /// devices keep their tier. Names stay unique and never look like a guest.
    pub fn update(
        &self,
        id: &str,
        name: Option<&str>,
        control: Option<bool>,
    ) -> Result<TokenInfo, String> {
        let name = name.map(str::trim);
        if let Some(name) = name {
            if name.is_empty()
                || name.chars().count() > MAX_NAME
                || name.chars().any(char::is_control)
            {
                return Err(format!(
                    "The name must be 1-{MAX_NAME} characters without control characters"
                ));
            }
            if guest_name(name) || name.starts_with(EMBEDDED_PREFIX) {
                return Err("That name is reserved".into());
            }
        }
        let mut state = self.lock()?;
        if let Some(name) = name {
            if state
                .file
                .tokens
                .iter()
                .any(|record| record.id != id && record.name.eq_ignore_ascii_case(name))
            {
                return Err(format!("A device named {name:?} already exists"));
            }
        }
        let record = state
            .file
            .tokens
            .iter_mut()
            .find(|record| record.id == id)
            .ok_or("No such paired device")?;
        if guest_name(&record.name) {
            return Err("A guest session cannot be changed".into());
        }
        if let Some(control) = control {
            if !matches!(record.tier, Tier::Read | Tier::Control) {
                return Err("This device's access cannot be changed here".into());
            }
            record.tier = if control { Tier::Control } else { Tier::Read };
            if !control {
                // Sync needs at least the control tier.
                record.sync_allowed = false;
                record.sync_requested = false;
            }
        }
        if let Some(name) = name {
            record.name = name.to_owned();
        }
        let info = TokenInfo::from(&*record);
        self.persist(&mut state)?;
        Ok(info)
    }

    /// Record how a device paired (from the pairing path, never a user agent).
    pub fn set_device_type(&self, id: &str, kind: DeviceType) -> Result<(), String> {
        let mut state = self.lock()?;
        let record = state
            .file
            .tokens
            .iter_mut()
            .find(|record| record.id == id)
            .ok_or("No such paired device")?;
        record.device_type = Some(kind);
        record.permissions = None;
        self.persist(&mut state)
    }

    /// Set a device's switches. They are fitted to its kind (a browser keeps no sync switch), the
    /// tier enforcement uses and its sync access follow from them. Guests are not changed here.
    pub fn set_permissions(&self, id: &str, perms: DevicePermissions) -> Result<TokenInfo, String> {
        let mut state = self.lock()?;
        let record = state
            .file
            .tokens
            .iter_mut()
            .find(|record| record.id == id)
            .ok_or("No such paired device")?;
        if guest_name(&record.name) {
            return Err("A guest session cannot be changed here".into());
        }
        let perms = device_access::normalize(perms, record.kind());
        record.device_type = Some(record.kind());
        record.tier = device_access::derive_tier(&perms);
        record.sync_allowed = perms.syncs();
        if !record.sync_allowed {
            record.sync_requested = false;
        }
        record.permissions = Some(perms);
        let info = TokenInfo::from(&*record);
        self.persist(&mut state)?;
        Ok(info)
    }

    /// Write pending last-used times.
    pub fn flush(&self) {
        if let Ok(mut state) = self.state.lock() {
            if state.dirty || state.revocation_pending {
                let _ = self.persist(&mut state);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guest_pause_preserves_transport_and_party_lifetime_but_not_removed_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let store = TokenStore::open(dir.path()).unwrap();
        let (guest, token) = store
            .create_expiring("guest-lan-x", Tier::Read, None)
            .unwrap();
        let (_, party) = store
            .create_expiring("guest-party-x", Tier::Read, None)
            .unwrap();
        drop(store);
        let store = TokenStore::open(dir.path()).unwrap();
        assert!(store.closed_token(&token, true));
        assert!(!store.closed_token(&token, false));
        assert!(!store.closed_token(&format!("{token}x"), true));
        assert!(store.authenticate_lan_guest(&token).is_none());
        assert!(store.authenticate(&party).is_some());
        store.revoke(&guest.id).unwrap();
        assert!(!store.closed_token(&token, true));
        store
            .set_guest_sharing(
                Some(Default::default()),
                None,
                Some(SavedGuestEntry {
                    expires_at: None,
                    code: None,
                }),
                false,
            )
            .unwrap();
        assert!(store.authenticate_lan_guest(&token).is_none());
    }

    #[test]
    fn live_listening_guest_lookup_distinguishes_legacy_policy_and_revocation() {
        let dir = tempfile::tempdir().unwrap();
        let tokens = TokenStore::open(dir.path()).unwrap();
        let (legacy, _) = tokens
            .create_expiring(&format!("{GUEST_PREFIX}legacy"), Tier::Read, None)
            .unwrap();
        let (owner, _) = tokens.create("owner", Tier::Manage).unwrap();
        assert_eq!(
            tokens.listening_guest_permissions(&legacy.id),
            Some(Some(GuestPermissions::default().mapped()))
        );
        assert_eq!(tokens.listening_guest_permissions(&owner.id), None);
        tokens.revoke(&legacy.id).unwrap();
        assert_eq!(tokens.listening_guest_permissions(&legacy.id), None);
    }

    #[test]
    fn only_the_shell_can_create_the_embedded_device_name() {
        let dir = tempfile::tempdir().unwrap();
        let store = TokenStore::open(dir.path()).unwrap();
        let reserved = format!("{EMBEDDED_PREFIX}x1");
        assert!(store.create(&reserved, Tier::Manage).is_err());
        assert!(store
            .create_expiring(&format!(" {reserved}"), Tier::Manage, None)
            .is_err());
        let (phone, _) = store.create("Phone", Tier::Manage).unwrap();
        assert!(store.update(&phone.id, Some(&reserved), None).is_err());
        let (info, secret) = store.create_embedded("x1", Tier::Manage, None).unwrap();
        assert!(info.name.starts_with(EMBEDDED_PREFIX));
        let _ = secret;
        assert!(store.lookup(&info.id).unwrap().is_embedded());
        assert!(!store.lookup(&phone.id).unwrap().is_embedded());
    }

    #[test]
    fn owner_renames_and_switches_control_only_for_read_and_control_devices() {
        let dir = tempfile::tempdir().unwrap();
        let store = TokenStore::open(dir.path()).unwrap();
        let (phone, _) = store.create("Phone", Tier::Control).unwrap();
        let (tablet, _) = store.create("Tablet", Tier::Read).unwrap();
        let (manager, _) = store.create("Manager", Tier::Manage).unwrap();
        let (guest, _) = store
            .create_expiring(&format!("{GUEST_PREFIX}abc"), Tier::Read, None)
            .unwrap();
        let renamed = store
            .update(&phone.id, Some("  Kitchen phone "), None)
            .unwrap();
        assert_eq!(renamed.name, "Kitchen phone");
        assert!(store
            .update(&tablet.id, Some("kitchen PHONE"), None)
            .is_err());
        assert!(store.update(&tablet.id, Some("guest-x"), None).is_err());
        assert!(store.update(&tablet.id, Some(""), None).is_err());
        assert_eq!(
            store.update(&tablet.id, None, Some(true)).unwrap().tier,
            Tier::Control
        );
        store.set_sync(&tablet.id, true).unwrap();
        let read_only = store.update(&tablet.id, None, Some(false)).unwrap();
        assert_eq!(read_only.tier, Tier::Read);
        assert!(
            !read_only.sync_allowed,
            "losing control also ends sync access"
        );
        assert!(store.update(&manager.id, None, Some(false)).is_err());
        assert!(store.update(&guest.id, Some("Mine"), None).is_err());
        assert!(store.update("nope", Some("X"), None).is_err());
    }

    #[test]
    fn sync_access_is_per_device_and_never_for_guests_or_downloads_only_devices() {
        let dir = tempfile::tempdir().unwrap();
        let store = TokenStore::open(dir.path()).unwrap();
        let (phone, phone_token) = store.create("Phone", Tier::Control).unwrap();
        let (other, other_token) = store.create("Tablet", Tier::Control).unwrap();
        let (dl, _) = store.create("Desktop downloads", Tier::Downloads).unwrap();
        let (read, _) = store.create("Viewer", Tier::Read).unwrap();
        let (guest, _) = store
            .create_expiring(&format!("{GUEST_PREFIX}abc"), Tier::Read, None)
            .unwrap();

        // A request alone grants nothing; declining keeps the control tier.
        assert!(store.request_sync(&phone.id).unwrap().sync_requested);
        assert!(!store.authenticate(&phone_token).unwrap().sync_allowed);
        let declined = store.set_sync(&phone.id, false).unwrap();
        assert!(!declined.sync_requested && !declined.sync_allowed);
        assert_eq!(
            store.authenticate(&phone_token).unwrap().tier,
            Tier::Control
        );

        // Accepting enables sync for that device only, and the tier is unchanged.
        store.request_sync(&phone.id).unwrap();
        let accepted = store.set_sync(&phone.id, true).unwrap();
        assert!(accepted.sync_allowed && !accepted.sync_requested);
        let device = store.authenticate(&phone_token).unwrap();
        assert!(device.sync_allowed && device.tier == Tier::Control);
        assert!(!store.authenticate(&other_token).unwrap().sync_allowed);
        assert!(!other.sync_allowed);

        // It survives a restart, and revoking removes it.
        drop(store);
        let reopened = TokenStore::open(dir.path()).unwrap();
        assert!(reopened.authenticate(&phone_token).unwrap().sync_allowed);
        reopened.set_sync(&phone.id, false).unwrap();
        assert!(!reopened.authenticate(&phone_token).unwrap().sync_allowed);

        // Downloads-only, read-only and guest devices can never hold it.
        for target in [&dl.id, &read.id, &guest.id] {
            assert!(reopened.request_sync(target).is_err());
            assert!(reopened.set_sync(target, true).is_err());
        }
        assert!(!can_hold_sync(Tier::Downloads, "x"));
        assert!(!can_hold_sync(
            Tier::Control,
            &format!("{PARTY_GUEST_PREFIX}1")
        ));
    }

    #[test]
    fn the_reserved_guest_prefix_cannot_be_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        let store = TokenStore::open(dir.path()).unwrap();
        for name in ["guest-mine", " guest-party-mine", "guest-lan-mine"] {
            let error = store.create(name, Tier::Manage).unwrap_err();
            assert!(error.contains("reserved"), "{error}");
        }
        // Internal minting of guest sessions keeps working.
        store
            .create_expiring("guest-inside", Tier::Read, None)
            .unwrap();
    }

    #[test]
    fn a_guest_record_without_switches_shares_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let store = TokenStore::open(dir.path()).unwrap();
        let (guest, _) = store
            .create_expiring("guest-old", Tier::Read, None)
            .unwrap();
        let nothing = GuestPermissions::default().mapped();
        assert_eq!(
            store.listening_guest_permissions(&guest.id),
            Some(Some(nothing.clone()))
        );
        assert_eq!(store.guest_permissions(&guest.id), Some(nothing.clone()));
        assert!(store.guest_commit_guard(&guest.id, &nothing).is_some());
        // Party guests and paired devices carry no switches, as before.
        let (party, _) = store
            .create_expiring("guest-party-old", Tier::Read, None)
            .unwrap();
        let (owner, _) = store.create("Phone", Tier::Read).unwrap();
        assert_eq!(store.guest_permissions(&party.id), None);
        assert_eq!(store.guest_permissions(&owner.id), None);
    }

    #[test]
    fn mint_authenticate_list_revoke() {
        let dir = tempfile::tempdir().unwrap();
        let store = TokenStore::open(dir.path()).unwrap();
        let (info, token) = store.create("Kitchen phone", Tier::Control).unwrap();
        assert!(token.starts_with(&format!("brt_{}_", info.id)));
        assert_eq!(
            store.authenticate(&token),
            Some(Device {
                id: info.id.clone(),
                name: "Kitchen phone".into(),
                tier: Tier::Control,
                sync_allowed: false,
                device_type: DeviceType::App,
                permissions: None,
            })
        );
        // The file holds a hash, never the secret.
        let stored = std::fs::read_to_string(dir.path().join(TOKENS_FILE)).unwrap();
        let secret = token.rsplit('_').next().unwrap();
        assert!(!stored.contains(secret));
        assert!(stored.contains(&hash_secret(secret)));
        // Wrong secret, wrong id, malformed.
        assert!(store
            .authenticate(&format!("brt_{}_{}", info.id, "0".repeat(64)))
            .is_none());
        assert!(store.authenticate("brt_deadbeef_x").is_none());
        assert!(store.authenticate("abc").is_none());
        assert!(store.authenticate("").is_none());
        // last used is recorded, list shows no secrets.
        let listed = store.list().unwrap();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].last_used_at.is_some());
        assert!(!serde_json::to_string(&listed).unwrap().contains(secret));
        // Duplicate names are refused; revoke by name works.
        assert!(store.create("kitchen PHONE", Tier::Read).is_err());
        store.revoke("kitchen phone").unwrap();
        assert!(store.authenticate(&token).is_none());
        assert!(store.revoke("kitchen phone").is_err());
    }

    #[tokio::test]
    async fn wait_revoked_resolves_at_once_on_revoke() {
        let dir = tempfile::tempdir().unwrap();
        let store = TokenStore::open(dir.path()).unwrap();
        let (info, _) = store.create("phone", Tier::Read).unwrap();
        let waiter = {
            let store = store.clone();
            let id = info.id.clone();
            tokio::spawn(async move { store.wait_revoked(&id).await })
        };
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!waiter.is_finished(), "a live device is not revoked");
        store.revoke(&info.id).unwrap();
        tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("revocation must be seen well under the poll interval")
            .unwrap();
        // Unknown ids count as revoked.
        store.wait_revoked("nope").await;
    }

    #[test]
    fn the_host_id_stays_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let first = TokenStore::open(dir.path()).unwrap().host_id().unwrap();
        assert!(!first.is_empty());
        assert_eq!(
            TokenStore::open(dir.path()).unwrap().host_id(),
            Some(first.clone())
        );
        let other = tempfile::tempdir().unwrap();
        assert_ne!(
            TokenStore::open(other.path()).unwrap().host_id(),
            Some(first)
        );
    }

    #[test]
    fn one_store_per_profile_so_a_removal_holds_everywhere() {
        let dir = tempfile::tempdir().unwrap();
        // The listener's and device sync's, opened apart.
        let listener = TokenStore::open(dir.path()).unwrap();
        let (phone, token) = listener.create("phone", Tier::Admin).unwrap();
        let (guest, guest_token) = listener.create("Guest abc", Tier::Read).unwrap();
        let sync = TokenStore::open(dir.path()).unwrap();
        sync.revoke_id(&phone.id).unwrap();
        sync.revoke_id(&guest.id).unwrap();
        assert!(listener.authenticate(&token).is_none());
        assert!(listener.authenticate(&guest_token).is_none());
        // A later save by either side must not bring them back.
        listener.create("tv", Tier::Read).unwrap();
        listener.flush();
        sync.flush();
        drop((listener, sync));
        let restarted = TokenStore::open(dir.path()).unwrap();
        assert!(restarted.authenticate(&token).is_none());
        assert!(restarted.lookup(&guest.id).is_none());
    }

    #[test]
    fn persistence_and_flush() {
        let dir = tempfile::tempdir().unwrap();
        let (token, id) = {
            let store = TokenStore::open(dir.path()).unwrap();
            let (info, token) = store.create("tv", Tier::Admin).unwrap();
            assert!(store.authenticate(&token).is_some());
            store.flush();
            (token, info.id)
        };
        let store = TokenStore::open(dir.path()).unwrap();
        assert_eq!(store.authenticate(&token).unwrap().tier, Tier::Admin);
        let listed = store.list().unwrap();
        assert_eq!(listed[0].id, id);
        assert!(listed[0].last_used_at.is_some());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join(TOKENS_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn names_are_validated_and_tiers_parse() {
        let dir = tempfile::tempdir().unwrap();
        let store = TokenStore::open(dir.path()).unwrap();
        assert!(store.create("", Tier::Read).is_err());
        assert!(store.create("a\nb", Tier::Read).is_err());
        assert!(store.create(&"x".repeat(65), Tier::Read).is_err());
        for tier in [Tier::Read, Tier::Control, Tier::Manage, Tier::Admin] {
            assert_eq!(Tier::parse(tier.as_str()), Some(tier));
        }
        assert_eq!(Tier::parse("root"), None);
        assert!(Tier::Read < Tier::Control && Tier::Manage < Tier::Admin);
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_revocation_write_is_retained_and_retried() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let store = TokenStore::open(dir.path()).unwrap();
        let (info, token) = store.create("phone", Tier::Control).unwrap();
        // The replacement cannot be created: the directory is read-only.
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
        if std::fs::File::create(dir.path().join("probe")).is_ok() {
            eprintln!("skipped: directory permissions are not enforced (root?)");
            return;
        }
        assert!(store.revoke(&info.id).is_err(), "failure must be reported");
        assert!(store.revocation_pending());
        assert!(store.authenticate(&token).is_none());
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        store.flush();
        assert!(!store.revocation_pending());
        let reopened = TokenStore::open(dir.path()).unwrap();
        assert!(
            reopened.authenticate(&token).is_none(),
            "revocation must survive a restart"
        );
    }

    #[test]
    fn expired_records_stay_rejected_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let (token, id) = {
            let store = TokenStore::open(dir.path()).unwrap();
            let past = Utc::now() - chrono::Duration::seconds(5);
            let (info, token) = store
                .create_expiring("Browser abcdef", Tier::Control, Some(past))
                .unwrap();
            (token, info.id)
        };
        let store = TokenStore::open(dir.path()).unwrap();
        assert!(store.authenticate(&token).is_none());
        assert!(store.lookup(&id).is_none());
    }

    #[test]
    fn legacy_browser_sessions_receive_a_deadline_but_native_devices_do_not() {
        let dir = tempfile::tempdir().unwrap();
        let store = TokenStore::open(dir.path()).unwrap();
        let (browser, _) = store.create("Browser a1b2c3", Tier::Control).unwrap();
        let (native, _) = store.create("Burrata app", Tier::Control).unwrap();
        store.expire_legacy_browser_sessions(chrono::Duration::days(30));
        let listed = store.list().unwrap();
        let find = |id: &str| listed.iter().find(|t| t.id == id).unwrap().clone();
        assert!(find(&browser.id).expires_at.is_some());
        assert!(find(&native.id).expires_at.is_none());
    }
}
