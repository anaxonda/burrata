//! The browser surface of the daemon (step U1): the built web UI served at
//! `/`, owner pairing by one-time code, guest sessions, cookie
//! authentication and the read-scoped artwork route.
//!
//! Sessions are ordinary device tokens ([`crate::tokens`], stored hashed). A
//! browser receives its token only as an `HttpOnly; SameSite=Strict` cookie
//! (plus `Secure` on the HTTPS listener), so page scripts never read it.
//! Because a cookie is ambient, every state-changing request authenticated
//! by one must carry `X-Burrata-Request: 1` (a plain cross-site form cannot
//! set it) and, when it has an `Origin`, that origin must be this host.
//!
//! - **Owner**: `burrata-daemon pair` mints a single-use code valid
//!   [`DEFAULT_PAIR_TTL`]; redeeming it mints a `control` device token
//!   (`manage` only when the daemon runs with `remoteManage`), so the usual
//!   remote policy applies.
//! - **Guest**: `burrata-daemon guest create` mints a share code (reusable
//!   until it expires) or, with `--network-wide`, opens "anyone on this
//!   network" for the same period. A guest session is a `read` token that
//!   expires after [`GUEST_SESSION`]; it can browse the shared library and
//!   fetch artwork, never change the server. A guest's queue, history, likes
//!   and notes live in the browser (see `src/lib/guest-store.ts`).
use crate::{
    http::Tokens,
    remote_http::RemoteState,
    tokens::{Device, SavedGuestEntry, Tier, TokenStore},
};
use axum::{
    body::Body,
    extract::{Query, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use burrata_service::auth;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    net::IpAddr,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use uuid::Uuid;

/// The concrete interface accepted by a wildcard TLS listener.
#[derive(Clone, Copy)]
pub(crate) struct LocalIp(pub IpAddr);

/// Check the listener authority before dispatch, including UI assets and
/// read-only endpoints. Never resolve a caller-provided name to decide trust.
pub(crate) fn guard_host(
    app: Router,
    bound: std::net::SocketAddr,
    tls: Option<(Arc<Web>, Vec<String>)>,
) -> Router {
    let allowed = move |request: &axum::extract::Request| {
        let mut values = request.headers().get_all(header::HOST).iter();
        let raw = values.next()?.to_str().ok()?;
        if values.next().is_some()
            || raw.contains('@')
            || request
                .uri()
                .authority()
                .is_some_and(|a| !a.as_str().eq_ignore_ascii_case(raw))
        {
            return None;
        }
        let authority = raw.parse::<axum::http::uri::Authority>().ok()?;
        let host = authority.host();
        let port = if raw.len() == host.len() {
            if tls.is_some() {
                443
            } else {
                80
            }
        } else {
            authority.port_u16()?
        };
        if port != bound.port() {
            return None;
        }
        let name = host
            .strip_prefix('[')
            .and_then(|h| h.strip_suffix(']'))
            .unwrap_or(host);
        let ip = name.parse::<IpAddr>().ok();
        let local = request
            .extensions()
            .get::<LocalIp>()
            .map_or(bound.ip(), |v| v.0);
        if ip == Some(local) || (local.is_loopback() && name.eq_ignore_ascii_case("localhost")) {
            return Some(());
        }
        let (web, sans) = tls.as_ref()?;
        if sans.iter().any(|n| n.eq_ignore_ascii_case(name)) {
            return Some(());
        }
        // The provisioner can publish a new domain after the router starts.
        let setup = web.setup.read().ok()?;
        setup["names"]
            .as_array()?
            .iter()
            .any(|n| n.as_str().is_some_and(|n| n.eq_ignore_ascii_case(name)))
            .then_some(())
    };
    app.layer(axum::middleware::from_fn(
        move |req: axum::extract::Request, next: axum::middleware::Next| {
            let valid = allowed(&req).is_some();
            async move {
                if valid {
                    next.run(req).await
                } else {
                    StatusCode::MISDIRECTED_REQUEST.into_response()
                }
            }
        },
    ))
}

pub const COOKIE: &str = "burrata_session";
/// The session cookie of the plain-HTTP guest listeners. A different name from
/// [`COOKIE`], so cookies never cross between the listeners (browsers share
/// cookies across ports): the plain listeners never see an HTTPS session and
/// the HTTPS listener never sees a plain one.
pub const PLAIN_COOKIE: &str = "burrata_party";
pub const CSRF_HEADER: &str = "x-burrata-request";
pub const DEFAULT_PAIR_TTL: Duration = Duration::from_secs(5 * 60);
pub const DEFAULT_GUEST_TTL: Duration = Duration::from_secs(60 * 60);
pub const MAX_INVITE_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
pub const GUEST_SESSION: Duration = Duration::from_secs(12 * 60 * 60);
const OWNER_SESSION: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// Live sessions of each kind (guests, party guests). A full server refuses the next one
/// instead of signing someone out; owner sessions are not counted.
const MAX_GUEST_SESSIONS: usize = 200;
/// Joins from one address: a party of phones behind one address fits comfortably.
const JOINS_PER_PEER: usize = 60;
const JOIN_WINDOW: Duration = Duration::from_secs(10 * 60);
use crate::tokens::{GUEST_PREFIX, PARTY_GUEST_PREFIX};
const CODE_LEN: usize = 8;
/// No I, L, O, 0 or 1: codes are typed from a screen.
const CODE_ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
/// Failed redemptions allowed per window before the endpoint locks.
const MAX_FAILURES: usize = 8;
const FAILURE_WINDOW: Duration = Duration::from_secs(60);
const LOCKOUT: Duration = Duration::from_secs(60);

pub const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob: https:; media-src 'self' blob:; connect-src 'self'; font-src 'self' data:; frame-src 'none'; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Owner,
    Guest,
    /// A party-mode guest (item 73c): a guest that may use the party tools.
    Party,
    /// The Android shell's own WebView. Only the shell process can issue this invite (the invitation route takes
    /// "owner" or "guest"), and it redeems only on the plain loopback listener. See [`crate::tokens::EMBEDDED_PREFIX`].
    Embedded,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Owner => "owner",
            Role::Guest => "guest",
            Role::Embedded => "owner",
            Role::Party => "party",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum RedeemError {
    Invalid,
    /// Too many wrong codes recently.
    Locked,
}

struct Invite {
    code: String,
    role: Role,
    expires: Instant,
    reusable: bool,
}

/// Failed redemptions from one peer.
#[derive(Default)]
struct PeerFailures {
    failures: VecDeque<Instant>,
    locked_until: Option<Instant>,
}

/// The guessing limits of one budget.
#[derive(Default)]
struct Limits {
    /// Per-peer budgets: one device guessing codes locks only itself.
    peers: HashMap<Option<IpAddr>, PeerFailures>,
    /// Aggregate guessing limit across every peer.
    global_failures: VecDeque<Instant>,
    global_locked_until: Option<Instant>,
}

/// Which guessing budget a redemption counts against. They are separate so a
/// flood of wrong codes on one door (guests on the plain-HTTP party listener,
/// say) never locks another (the owner pairing a device over HTTPS).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Budget {
    /// Owner pairing of a Burrata app (`/v1/pair/device`).
    Owner,
    /// Browser joins and pairing on the HTTPS listener (`/v1/web/pair`).
    Web,
    /// The plain-HTTP party listener (party codes only).
    Plain,
}

impl Budget {
    fn index(self) -> usize {
        match self {
            Budget::Owner => 0,
            Budget::Web => 1,
            Budget::Plain => 2,
        }
    }
}

#[derive(Default)]
struct InviteState {
    /// Recent guest joins by address.
    joins: HashMap<IpAddr, Vec<Instant>>,
    invites: Vec<Invite>,
    limits: [Limits; 3],
    open_guest_until: Option<Instant>,
    guest_entry: Option<GuestEntry>,
}

#[derive(Clone)]
struct GuestEntry {
    expires: Option<Instant>,
    saved: SavedGuestEntry,
}

impl SavedGuestEntry {
    pub(crate) fn set_require_code(&mut self, require_code: bool) {
        if require_code != self.code.is_some() {
            self.code = require_code.then(|| random_code(Role::Guest));
        }
    }
}

impl GuestEntry {
    fn start(policy: &crate::guest_access::GuestPermissions) -> Self {
        use crate::guest_access::GuestDuration;
        let now = Instant::now();
        let lifetime = (policy.duration != GuestDuration::UntilStopped)
            .then(|| guest_lifetime(policy.duration).1);
        Self {
            expires: lifetime.map(|seconds| now + Duration::from_secs(seconds)),
            saved: SavedGuestEntry {
                expires_at: lifetime.map(|seconds| now_unix() + seconds),
                code: policy.require_code.then(|| random_code(Role::Guest)),
            },
        }
    }

    fn restore(saved: SavedGuestEntry, now: Instant, unix: u64) -> Option<Self> {
        let expires = match saved.expires_at {
            Some(at) if at > unix => Some(now.checked_add(Duration::from_secs(at - unix))?),
            Some(_) => return None,
            None => None,
        };
        Some(Self { expires, saved })
    }

    fn is_open(&self, now: Instant) -> bool {
        self.expires.is_none_or(|expires| expires > now)
    }
}

/// Peers tracked at once (bounded state under a flood of sources).
const MAX_TRACKED_PEERS: usize = 512;
/// Failed redemptions allowed per window across all peers before everyone locks.
const MAX_GLOBAL_FAILURES: usize = 64;

/// The transport address of the connection a request arrived on, attached by
/// the TLS accept loops. IPv6 peers are keyed by their /64.
#[derive(Debug, Clone, Copy)]
pub struct PeerAddr(pub IpAddr);

/// Extractor: the peer's rate-limit key, `None` for the loopback listener.
pub struct Peer(pub Option<IpAddr>);

impl<S: Send + Sync> axum::extract::FromRequestParts<S> for Peer {
    type Rejection = std::convert::Infallible;
    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _: &S,
    ) -> Result<Self, Self::Rejection> {
        let ip = parts
            .extensions
            .get::<PeerAddr>()
            .map(|peer| peer.0)
            .or_else(|| {
                parts
                    .extensions
                    .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
                    .map(|info| info.0.ip())
            });
        Ok(Peer(ip.map(peer_key)))
    }
}

fn peer_key(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => {
                let mut octets = v6.octets();
                octets[8..].fill(0);
                IpAddr::V6(octets.into())
            }
        },
        v4 => v4,
    }
}

/// One-time codes (in memory: a restart voids them).
#[derive(Default)]
pub struct Invitations(Mutex<InviteState>);

fn random_byte() -> u8 {
    use ring::rand::SecureRandom;
    let mut byte = [0u8; 1];
    // A failing system RNG must never yield a predictable code.
    ring::rand::SystemRandom::new()
        .fill(&mut byte)
        .expect("system random source");
    byte[0]
}

/// Owner pairing codes are numbers only (typed on a phone, `CODE_LEN` digits:
/// about 26.6 bits). That is enough because a code is single use, lives
/// [`DEFAULT_PAIR_TTL`] (5 minutes) and every wrong guess counts against the
/// peer (8 a minute) and the whole server (64 a minute, then a minute of
/// lockout), so an attacker gets a few hundred guesses at most: about a
/// 1 in 300 000 chance per code. Other codes keep the lettered alphabet.
fn random_code(role: Role) -> String {
    match role {
        Role::Owner | Role::Embedded => numeric_code_from_bytes(random_byte),
        Role::Guest | Role::Party => code_from_bytes(random_byte),
    }
}

/// `CODE_LEN` decimal digits, uniformly: bytes of 250 and above are skipped so
/// no digit is more likely than another.
fn numeric_code_from_bytes(mut next_byte: impl FnMut() -> u8) -> String {
    let mut code = String::with_capacity(CODE_LEN);
    while code.len() < CODE_LEN {
        let byte = next_byte();
        if byte < 250 {
            code.push((b'0' + byte % 10) as char);
        }
    }
    code
}

/// Sample a code from `next_byte` with rejection sampling: only bytes below
/// the largest multiple of the alphabet size are used, so every symbol is
/// equally likely and no byte carries fixed (UUID version/variant) bits.
fn code_from_bytes(mut next_byte: impl FnMut() -> u8) -> String {
    let limit = CODE_ALPHABET.len() * (256 / CODE_ALPHABET.len());
    let mut code = String::with_capacity(CODE_LEN);
    while code.len() < CODE_LEN {
        let byte = next_byte() as usize;
        if byte < limit {
            code.push(CODE_ALPHABET[byte % CODE_ALPHABET.len()] as char);
        }
    }
    code
}

/// Upper-case, drop separators and spaces ("abcd-efgh" == "ABCDEFGH").
pub fn normalize_code(text: &str) -> String {
    text.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

/// `ABCD-EFGH` (or `1234 5678` for a numeric code), for display.
pub fn display_code(code: &str) -> String {
    let separator = if code.bytes().all(|b| b.is_ascii_digit()) {
        ' '
    } else {
        '-'
    };
    format!(
        "{}{separator}{}",
        &code[..CODE_LEN / 2],
        &code[CODE_LEN / 2..]
    )
}

impl Invitations {
    pub(crate) fn restore_party(&self, code: &str, remaining: u64) -> bool {
        if code.len() != CODE_LEN
            || !code.bytes().all(|b| CODE_ALPHABET.contains(&b))
            || remaining == 0
            || remaining > crate::party::LINK_TTL.as_secs()
        {
            return false;
        }
        let mut state = self.lock();
        if state.invites.iter().any(|i| i.code == code) {
            return false;
        }
        state.invites.push(Invite {
            code: code.into(),
            role: Role::Party,
            expires: Instant::now() + Duration::from_secs(remaining),
            reusable: true,
        });
        true
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, InviteState> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Mint a code. `reusable` codes (guest share links) stay valid until they
    /// expire; others are consumed by their first redemption.
    pub fn issue(&self, role: Role, ttl: Duration, reusable: bool) -> (String, Duration) {
        self.issue_at(role, ttl, reusable, Instant::now())
    }

    pub fn issue_at(
        &self,
        role: Role,
        ttl: Duration,
        reusable: bool,
        now: Instant,
    ) -> (String, Duration) {
        let ttl = ttl.min(MAX_INVITE_TTL);
        let mut state = self.lock();
        state.invites.retain(|invite| invite.expires > now);
        let code = random_code(role);
        state.invites.push(Invite {
            code: code.clone(),
            role,
            expires: now + ttl,
            reusable,
        });
        (code, ttl)
    }

    /// The owner codes that can still be redeemed (what a host offers to
    /// devices searching the local network for a typed number).
    pub fn owner_codes(&self) -> Vec<String> {
        let now = Instant::now();
        self.lock()
            .invites
            .iter()
            .filter(|invite| invite.role == Role::Owner && invite.expires > now)
            .map(|invite| invite.code.clone())
            .collect()
    }

    /// Allow guest sessions without a code ("anyone on this network") until
    /// `ttl` from now.
    pub fn open_guest_access(&self, ttl: Duration, now: Instant) {
        self.lock().open_guest_until = Some(now + ttl.min(MAX_INVITE_TTL));
    }

    /// Forget every outstanding code of `role` (ending a party voids its link).
    pub fn revoke_role(&self, role: Role) {
        self.lock().invites.retain(|invite| invite.role != role);
    }

    pub fn close_guest_access(&self) {
        self.lock().open_guest_until = None;
    }

    /// Only a deliberate toggle may renew or close the current window.
    pub fn update_guest_access(&self, change: Option<bool>, ttl: Duration, now: Instant) {
        match change {
            Some(true) => self.open_guest_access(ttl, now),
            Some(false) => self.close_guest_access(),
            None => {}
        }
    }

    pub fn guest_expiry(&self) -> Option<u64> {
        self.lock()
            .open_guest_until?
            .checked_duration_since(Instant::now())
            .map(|left| now_unix() + left.as_secs())
    }

    pub fn guest_open_remaining(&self, now: Instant) -> Option<Duration> {
        self.lock()
            .open_guest_until
            .and_then(|until| until.checked_duration_since(now))
            .filter(|left| !left.is_zero())
    }

    pub fn guest_open(&self, now: Instant) -> bool {
        self.lock()
            .open_guest_until
            .is_some_and(|until| until > now)
    }

    pub(crate) fn set_guest_sharing(
        &self,
        devices: &TokenStore,
        policy: Option<crate::guest_access::GuestPermissions>,
        admission: Option<&str>,
        resume: Option<bool>,
    ) -> Result<(), String> {
        let mut state = self.lock();
        let entry = match (admission, &policy) {
            (Some("stop"), _) | (_, None) => None,
            (Some("start"), Some(policy)) => Some(GuestEntry::start(policy)),
            (_, Some(policy)) => state
                .guest_entry
                .clone()
                .filter(|entry| entry.is_open(Instant::now()))
                .map(|mut entry| {
                    entry.saved.set_require_code(policy.require_code);
                    entry
                }),
        };
        devices.set_guest_sharing(
            policy,
            resume,
            entry.as_ref().map(|entry| entry.saved.clone()),
            admission == Some("stop"),
        )?;
        state.guest_entry = entry;
        Ok(())
    }

    fn guest_entry_status(&self, now: Instant) -> (bool, bool) {
        let state = self.lock();
        state
            .guest_entry
            .as_ref()
            .filter(|entry| entry.is_open(now))
            .map_or((false, false), |entry| (true, entry.saved.code.is_some()))
    }

    pub(crate) fn guest_entry(&self, now: Instant) -> Option<(Option<u64>, Option<String>)> {
        let state = self.lock();
        let entry = state
            .guest_entry
            .as_ref()
            .filter(|entry| entry.is_open(now))?;
        Some((entry.saved.expires_at, entry.saved.code.clone()))
    }

    fn admit_guest<T>(
        &self,
        code: Option<&str>,
        mint: impl FnOnce(Option<Duration>) -> Result<T, String>,
    ) -> Result<T, String> {
        let now = Instant::now();
        let state = self.lock();
        let entry = state
            .guest_entry
            .as_ref()
            .filter(|entry| entry.is_open(now));
        let Some(entry) = entry else {
            return Err("Guest sharing is closed".into());
        };
        match (entry.saved.code.as_deref(), code) {
            (Some(expected), Some(code))
                if auth::constant_time_eq(expected.as_bytes(), normalize_code(code).as_bytes()) => {
            }
            (None, None) => {}
            _ => return Err("The guest code changed".into()),
        }
        // Keep admission open through minting so stop can pause every admitted session.
        mint(entry.expires.map(|expires| expires - now))
    }

    pub fn redeem(&self, text: &str) -> Result<Role, RedeemError> {
        self.redeem_at(text, Instant::now())
    }

    pub fn redeem_at(&self, text: &str, now: Instant) -> Result<Role, RedeemError> {
        self.redeem_budget(Budget::Web, None, text, now, None)
    }

    /// Redeem a code on behalf of `peer` against the owner pairing budget.
    /// Wrong codes count against that peer (and the budget's aggregate
    /// limit), so one noisy source cannot lock out others.
    pub fn redeem_from(
        &self,
        peer: Option<IpAddr>,
        text: &str,
        now: Instant,
    ) -> Result<Role, RedeemError> {
        self.redeem_budget(Budget::Owner, peer, text, now, None)
    }

    /// [`Self::redeem_budget`] for a listener that may only mint some roles (the
    /// plain-HTTP party listener, with its own budget): a code of another role
    /// is refused as invalid, counts as a wrong guess and is not consumed.
    pub fn redeem_scoped(
        &self,
        peer: Option<IpAddr>,
        text: &str,
        now: Instant,
        allowed: Option<&[Role]>,
    ) -> Result<Role, RedeemError> {
        let budget = if allowed.is_some() {
            Budget::Plain
        } else {
            Budget::Web
        };
        self.redeem_budget(budget, peer, text, now, allowed)
    }

    /// Count one guest join from `peer`; false once that address joined too often. The
    /// host's own machine (`None`) is not limited.
    pub fn admit_join(&self, peer: Option<IpAddr>, now: Instant) -> bool {
        let Some(peer) = peer else { return true };
        let mut state = self.lock();
        state.joins.retain(|_, at| {
            at.retain(|at| now.duration_since(*at) < JOIN_WINDOW);
            !at.is_empty()
        });
        if state.joins.len() >= MAX_TRACKED_PEERS && !state.joins.contains_key(&peer) {
            return false;
        }
        let joins = state.joins.entry(peer).or_default();
        if joins.len() >= JOINS_PER_PEER {
            return false;
        }
        joins.push(now);
        true
    }

    /// Seconds until `peer` may try again on `budget` (0 when not locked).
    pub fn retry_after(&self, budget: Budget, peer: Option<IpAddr>, now: Instant) -> u64 {
        let state = self.lock();
        let limits = &state.limits[budget.index()];
        let peer_lock = limits.peers.get(&peer).and_then(|p| p.locked_until);
        [limits.global_locked_until, peer_lock]
            .into_iter()
            .flatten()
            .filter(|until| *until > now)
            .map(|until| (until - now).as_secs_f64().ceil() as u64)
            .max()
            .unwrap_or(0)
    }

    pub fn redeem_budget(
        &self,
        budget: Budget,
        peer: Option<IpAddr>,
        text: &str,
        now: Instant,
        allowed: Option<&[Role]>,
    ) -> Result<Role, RedeemError> {
        self.redeem_invite(budget, peer, text, now, allowed, false)
    }

    fn redeem_invite(
        &self,
        budget: Budget,
        peer: Option<IpAddr>,
        text: &str,
        now: Instant,
        allowed: Option<&[Role]>,
        guest_entry: bool,
    ) -> Result<Role, RedeemError> {
        let code = normalize_code(text);
        let mut state = self.lock();
        state.invites.retain(|invite| invite.expires > now);
        let state = &mut *state;
        let limits = &mut state.limits[budget.index()];
        if limits.global_locked_until.is_some_and(|until| until > now)
            || limits
                .peers
                .get(&peer)
                .and_then(|p| p.locked_until)
                .is_some_and(|until| until > now)
        {
            return Err(RedeemError::Locked);
        }
        if guest_entry
            && state.guest_entry.as_ref().is_some_and(|entry| {
                entry.is_open(now)
                    && entry.saved.code.as_ref().is_some_and(|expected| {
                        code.len() == CODE_LEN
                            && auth::constant_time_eq(expected.as_bytes(), code.as_bytes())
                    })
            })
        {
            return Ok(Role::Guest);
        }
        let found = state.invites.iter().position(|invite| {
            !guest_entry
                && code.len() == CODE_LEN
                && allowed.is_none_or(|roles| roles.contains(&invite.role))
                && auth::constant_time_eq(invite.code.as_bytes(), code.as_bytes())
        });
        match found {
            Some(index) => {
                let role = state.invites[index].role;
                if !state.invites[index].reusable {
                    state.invites.remove(index);
                }
                Ok(role)
            }
            None => {
                let recent = |at: &Instant| now.duration_since(*at) <= FAILURE_WINDOW;
                limits.global_failures.retain(recent);
                limits.global_failures.push_back(now);
                if limits.global_failures.len() >= MAX_GLOBAL_FAILURES {
                    limits.global_locked_until = Some(now + LOCKOUT);
                    limits.global_failures.clear();
                    return Err(RedeemError::Locked);
                }
                if limits.peers.len() >= MAX_TRACKED_PEERS && !limits.peers.contains_key(&peer) {
                    limits.peers.retain(|_, p| {
                        p.locked_until.is_some_and(|until| until > now)
                            || p.failures.iter().any(recent)
                    });
                    if limits.peers.len() >= MAX_TRACKED_PEERS {
                        // Still full of live entries: drop the quietest one.
                        let quietest = limits
                            .peers
                            .iter()
                            .min_by_key(|(_, p)| p.failures.back().copied())
                            .map(|(key, _)| *key);
                        if let Some(key) = quietest {
                            limits.peers.remove(&key);
                        }
                    }
                }
                let entry = limits.peers.entry(peer).or_default();
                entry.failures.retain(recent);
                entry.failures.push_back(now);
                if entry.failures.len() >= MAX_FAILURES {
                    entry.locked_until = Some(now + LOCKOUT);
                    entry.failures.clear();
                    return Err(RedeemError::Locked);
                }
                Err(RedeemError::Invalid)
            }
        }
    }
}

/// A source of the built web UI that is not a directory (the desktop app
/// serves the assets it embeds). `path` is absolute, e.g. `/index.html`.
pub trait UiAssets: Send + Sync {
    fn get(&self, path: &str) -> Option<Vec<u8>>;
}

pub struct Web {
    /// Built web UI (`dist/`), when one is configured or packaged.
    pub ui_dir: Option<PathBuf>,
    /// Embedded UI assets; used instead of `ui_dir` when set (before routing).
    assets: OnceLock<Arc<dyn UiAssets>>,
    pub data_dir: PathBuf,
    devices: Arc<TokenStore>,
    pub invites: Invitations,
    remote_manage: bool,
    /// Base URLs clients can open, set once the listeners are bound.
    urls: std::sync::RwLock<Vec<String>>,
    /// SHA-256 of the pinned (self-signed) certificate, `AB:CD:..`, once networked.
    fingerprint: OnceLock<String>,
    /// The TLS identity, to learn which certificate each advertised address serves.
    identity: OnceLock<Arc<crate::tls::TlsIdentity>>,
    /// The browser TLS chain result shown by the setup screen.
    setup: std::sync::RwLock<Value>,
    /// The LAN plain-HTTP address of the party guest listener, while it runs.
    plain_url: std::sync::RwLock<Option<String>>,
    /// The ordinary Guest link is advertised only on the opt-in LAN listener.
    ordinary_lan_url: std::sync::RwLock<Option<String>>,
    /// The port of the save window ([`crate::save_window`]) beside the LAN guest listener.
    save_window_port: std::sync::RwLock<Option<u16>>,
    /// Why there is no plain-HTTP guest link although it was asked for.
    plain_note: std::sync::RwLock<Option<String>>,
    /// Who is signed in to this machine's Tailscale account; set when same-account pairing is on.
    tailnet: OnceLock<Arc<dyn crate::tailscale::TailnetIdentity>>,
    /// HMAC key for signed artwork URLs.
    url_key: Vec<u8>,
    /// Signed stream links (same key, its own context).
    signer: Arc<crate::stream::StreamSigner>,
}

impl Web {
    pub fn new(
        ui_dir: Option<PathBuf>,
        data_dir: PathBuf,
        devices: Arc<TokenStore>,
        remote_manage: bool,
    ) -> Arc<Self> {
        devices.expire_legacy_browser_sessions(chrono::Duration::seconds(
            OWNER_SESSION.as_secs() as i64
        ));
        let data_dir_for_key = data_dir.clone();
        let url_key = crate::secrets::url_hmac_key(&data_dir_for_key).unwrap_or_else(|_| {
            // No writable secrets directory: sign with a per-process key
            // (links die with the process, which is the safe failure).
            let mut key = Uuid::new_v4().as_bytes().to_vec();
            key.extend_from_slice(Uuid::new_v4().as_bytes());
            key
        });
        let invites = Invitations::default();
        if let Some(saved) = devices.saved_guest_entry() {
            invites.lock().guest_entry = GuestEntry::restore(saved, Instant::now(), now_unix());
        }
        Arc::new(Self {
            ui_dir,
            assets: OnceLock::new(),
            data_dir,
            signer: Arc::new(crate::stream::StreamSigner::new(
                url_key.clone(),
                devices.clone(),
            )),
            devices,
            invites,
            remote_manage,
            urls: std::sync::RwLock::new(Vec::new()),
            fingerprint: OnceLock::new(),
            identity: OnceLock::new(),
            setup: std::sync::RwLock::new(json!({"state":"pending"})),
            plain_url: std::sync::RwLock::new(None),
            ordinary_lan_url: std::sync::RwLock::new(None),
            save_window_port: std::sync::RwLock::new(None),
            plain_note: std::sync::RwLock::new(None),
            tailnet: OnceLock::new(),
            url_key,
        })
    }

    /// Turn on pairing without a code for devices of the same Tailscale account.
    pub fn set_tailnet_identity(&self, identity: Arc<dyn crate::tailscale::TailnetIdentity>) {
        let _ = self.tailnet.set(identity);
    }

    /// Serve the UI from embedded assets (call before building the router).
    pub fn set_ui_assets(&self, assets: Arc<dyn UiAssets>) {
        let _ = self.assets.set(assets);
    }

    /// Whether a web UI is served (a directory or embedded assets).
    pub fn serves_ui(&self) -> bool {
        self.ui_dir.is_some() || self.assets.get().is_some()
    }

    /// Answer devices on this network that search for an owner code someone
    /// typed, or that paired earlier and are locating this one again after its
    /// address changed (`burrata_remote::discover`). Dropping the result stops it. `port`
    /// is the HTTPS port they should pair on.
    pub fn announce_pairing(
        self: &Arc<Self>,
        port: u16,
    ) -> Option<burrata_remote::discover::Responder> {
        let web = self.clone();
        let offer = move || {
            let codes = web.invites.owner_codes();
            let fingerprint = burrata_remote::Fingerprint::parse(web.fingerprint()?).ok()?;
            Some(burrata_remote::discover::Offer {
                codes,
                port,
                fingerprint,
            })
        };
        let bind = burrata_remote::discover::configured_bind()?;
        match burrata_remote::discover::Responder::spawn(bind, offer) {
            Ok(responder) => Some(responder),
            Err(error) => {
                eprintln!("burrata: {error}");
                None
            }
        }
    }

    /// The pinned certificate fingerprint (`AB:CD:..`), once networked.
    pub fn fingerprint(&self) -> Option<&str> {
        self.fingerprint.get().map(String::as_str)
    }

    /// Signs stream links; shared with the stream routes.
    pub fn signer(&self) -> Arc<crate::stream::StreamSigner> {
        self.signer.clone()
    }

    /// Publish the TLS chain status (`/v1/web/setup`).
    pub fn set_setup(&self, status: crate::chain::ChainStatus) {
        if let Ok(value) = serde_json::to_value(status) {
            *self.setup.write().unwrap_or_else(|p| p.into_inner()) = value;
        }
    }

    pub fn setup(&self) -> Value {
        let mut value = self.setup.read().unwrap_or_else(|p| p.into_inner()).clone();
        if let Some(map) = value.as_object_mut() {
            map.insert("urls".into(), json!(self.urls()));
            map.insert("ui".into(), json!(self.serves_ui()));
        }
        value
    }

    /// The unauthenticated view of [`Web::setup`]: stable fields only. Attempt
    /// details (file paths, provisioning errors, command output) and
    /// free-form warnings stay on the trusted surfaces (`setup`).
    pub fn public_setup(&self) -> Value {
        let mut value = self.setup();
        if let Some(map) = value.as_object_mut() {
            if let Some(attempts) = map.get_mut("attempts").and_then(Value::as_array_mut) {
                for attempt in attempts {
                    if let Some(attempt) = attempt.as_object_mut() {
                        attempt.remove("detail");
                    }
                }
            }
            if let Some(warnings) = map.get_mut("warnings").and_then(Value::as_array_mut) {
                warnings.retain(|warning| {
                    warning
                        .as_str()
                        .is_some_and(|text| text.starts_with("allowPlainHttp is on"))
                });
            }
        }
        value
    }

    /// The address to open in a browser: the chain's own URL (Tailscale,
    /// domain, built-in CA name) once known. A pinned native URL is not a browser fallback.
    pub fn primary_url(&self) -> Option<String> {
        self.browser_endpoint().0
    }

    pub(crate) fn browser_endpoint(&self) -> (Option<String>, bool) {
        let setup = self.setup();
        let url = match setup["state"].as_str() {
            Some("ready" | "needsTrust") => setup["url"].as_str().map(str::to_owned),
            Some("loopback") => self.urls().into_iter().next(),
            // No resolvable name: link by the LAN address. The daemon's own certificate carries the address and the
            // link shows its fingerprint, so pairing needs no DNS.
            Some("unavailable") => lan_first(self.urls()),
            _ => None,
        };
        (url, setup["state"] == "pending")
    }

    /// Prefer browser-trusted HTTPS unless it is a Tailscale-only name and
    /// the host has enabled the LAN Party listener. Returns the address, whether the certificate
    /// is still being prepared (never for plain HTTP) and whether it is plain.
    pub(crate) fn party_endpoint(&self) -> (Option<String>, bool, bool) {
        let (url, pending) = self.browser_endpoint();
        let setup = self.setup();
        if setup["state"] == "ready" && setup["kind"] != "tailscale" && url.is_some() {
            return (url, pending, false);
        }
        match self.plain_url() {
            Some(plain) => (Some(plain), false, true),
            None => (url, pending, false),
        }
    }

    pub fn set_plain_url(&self, url: Option<String>) {
        *self.plain_url.write().unwrap_or_else(|p| p.into_inner()) = url;
    }

    pub(crate) fn set_ordinary_lan_url(&self, url: Option<String>) {
        *self
            .ordinary_lan_url
            .write()
            .unwrap_or_else(|p| p.into_inner()) = url;
    }

    pub(crate) fn set_save_window_port(&self, port: Option<u16>) {
        *self
            .save_window_port
            .write()
            .unwrap_or_else(|p| p.into_inner()) = port;
    }

    pub(crate) fn ordinary_lan_url(&self) -> Option<String> {
        self.ordinary_lan_url
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn set_plain_note(&self, note: Option<String>) {
        *self.plain_note.write().unwrap_or_else(|p| p.into_inner()) = note;
    }

    pub fn plain_note(&self) -> Option<String> {
        self.plain_note
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn plain_url(&self) -> Option<String> {
        self.plain_url
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn set_urls(&self, urls: Vec<String>) {
        *self.urls.write().unwrap() = urls;
    }

    pub fn urls(&self) -> Vec<String> {
        self.urls.read().unwrap().clone()
    }

    pub fn set_fingerprint(&self, fingerprint: String) {
        let _ = self.fingerprint.set(fingerprint);
    }

    pub fn set_identity(&self, identity: Arc<crate::tls::TlsIdentity>) {
        let _ = self.identity.set(identity);
    }

    /// The fingerprint of the certificate a client opening `base` is served: the
    /// browser-trusted chain's for its names, the pinned one for an IP (no
    /// SNI). A pairing link must carry this one or the app's pin mismatches.
    pub fn served_fingerprint(&self, base: &str) -> Option<String> {
        let pinned = self.fingerprint.get()?;
        let Some(identity) = self.identity.get() else {
            return Some(pinned.clone());
        };
        let host = url::Url::parse(base).ok().and_then(|url| {
            url.host_str()
                .map(|h| h.trim_matches(['[', ']']).to_owned())
        });
        let sni = host.filter(|host| host.parse::<std::net::IpAddr>().is_err());
        Some(identity.served_fingerprint(sni.as_deref()))
    }

    /// `burrata://pair?...` for the Burrata apps: every https address, the
    /// one-time code and the certificate fingerprint to pin. Browsers use the
    /// `#pair=` link instead. Loopback addresses are included only when they
    /// are the only ones (a same-machine app).
    pub fn app_link(&self, code: &str) -> String {
        // One fingerprint covers the link: keep only the addresses that serve
        // the same certificate as the first one (the primary address).
        let urls = self.urls();
        let lead = self
            .primary_url()
            .filter(|primary| urls.contains(primary))
            .or_else(|| urls.iter().find(|u| u.starts_with("https://")).cloned());
        let fingerprint = lead
            .as_deref()
            .and_then(|base| self.served_fingerprint(base));
        let urls: Vec<String> = match (&lead, &fingerprint) {
            (Some(_), Some(fp)) => urls
                .into_iter()
                .filter(|url| {
                    !url.starts_with("https://")
                        || self.served_fingerprint(url).as_ref() == Some(fp)
                })
                .collect(),
            _ => urls,
        };
        app_pairing_link(&urls, code, fingerprint.as_deref())
    }

    pub(crate) fn owner_tier(&self) -> Tier {
        if self.remote_manage {
            Tier::Manage
        } else {
            Tier::Control
        }
    }

    /// Mint a durable native-app device token (no expiry; revoked from device
    /// management). Browser sessions use [`Web::mint_session`], which expires.
    pub fn mint_native_device(&self, label: &str) -> Result<(Device, String), String> {
        self.mint_native_device_at(label, self.owner_tier())
    }

    /// Like [`Web::mint_native_device`] at an explicit tier (the desktop's
    /// downloads-only server link).
    pub fn mint_native_device_at(
        &self,
        label: &str,
        tier: Tier,
    ) -> Result<(Device, String), String> {
        self.mint_native_device_as(label, tier, crate::device_access::DeviceType::App)
    }

    /// Like [`Web::mint_native_device_at`], recording what kind of device paired (the app, or a
    /// server acting as a hub). The kind comes from the pairing path, never a user agent.
    pub fn mint_native_device_as(
        &self,
        label: &str,
        tier: Tier,
        kind: crate::device_access::DeviceType,
    ) -> Result<(Device, String), String> {
        let (info, token) = self
            .devices
            .create(&owner_name(&self.devices, label), tier)?;
        self.devices.set_device_type(&info.id, kind)?;
        Ok((
            Device {
                id: info.id,
                name: info.name,
                tier: info.tier,
                sync_allowed: info.sync_allowed,
                device_type: kind,
                permissions: None,
            },
            token,
        ))
    }

    /// Mint a browser session token for `role`; returns (token, max-age).
    /// Every browser session carries the deadline its cookie has.
    pub fn mint_session(&self, role: Role, label: &str) -> Result<(Device, String, u64), String> {
        self.mint_session_for(role, label, false)
    }

    fn mint_session_for(
        &self,
        role: Role,
        label: &str,
        lan_guest: bool,
    ) -> Result<(Device, String, u64), String> {
        self.mint_at_tier(role, label, self.owner_tier(), false, None, lan_guest)
    }

    fn mint_at_tier(
        &self,
        role: Role,
        label: &str,
        tier: Tier,
        guest_entry: bool,
        admission_remaining: Option<Duration>,
        lan_guest: bool,
    ) -> Result<(Device, String, u64), String> {
        let suffix = &Uuid::new_v4().simple().to_string()[..6];
        match role {
            Role::Embedded => {
                let expires =
                    Utc::now() + chrono::Duration::seconds(OWNER_SESSION.as_secs() as i64);
                let (info, token) = self.devices.create_embedded(suffix, tier, Some(expires))?;
                Ok((
                    Device {
                        id: info.id,
                        name: info.name,
                        tier: info.tier,
                        sync_allowed: info.sync_allowed,
                        device_type: info.device_type,
                        permissions: None,
                    },
                    token,
                    OWNER_SESSION.as_secs(),
                ))
            }
            Role::Owner => {
                let expires =
                    Utc::now() + chrono::Duration::seconds(OWNER_SESSION.as_secs() as i64);
                let (info, token) = self.devices.create_expiring(
                    &owner_name(&self.devices, label),
                    tier,
                    Some(expires),
                )?;
                self.devices
                    .set_device_type(&info.id, crate::device_access::DeviceType::Browser)?;
                Ok((
                    Device {
                        id: info.id,
                        name: info.name,
                        tier: info.tier,
                        sync_allowed: info.sync_allowed,
                        device_type: crate::device_access::DeviceType::Browser,
                        permissions: None,
                    },
                    token,
                    OWNER_SESSION.as_secs(),
                ))
            }
            Role::Guest | Role::Party => {
                let now = Utc::now();
                let mut live = 0;
                for info in self.devices.list()? {
                    if !info.name.starts_with(GUEST_PREFIX) {
                        continue;
                    }
                    if info.expires_at.is_some_and(|at| at <= now) {
                        let _ = self.devices.revoke(&info.id);
                    } else if info.name.starts_with(PARTY_GUEST_PREFIX) == (role == Role::Party) {
                        live += 1;
                    }
                }
                if live >= MAX_GUEST_SESSIONS {
                    return Err("Too many guests are connected".into());
                }
                let expires =
                    Utc::now() + chrono::Duration::seconds(GUEST_SESSION.as_secs() as i64);
                let prefix = if role == Role::Party {
                    PARTY_GUEST_PREFIX
                } else if lan_guest {
                    crate::tokens::LAN_GUEST_PREFIX
                } else {
                    GUEST_PREFIX
                };
                // A plain guest starts with the host's policy, or with the default the settings
                // page shows while none is saved, and that policy's lifetime; a party guest
                // carries no switches.
                let policy = (role == Role::Guest).then(|| {
                    self.devices
                        .guest_policy()
                        .unwrap_or_else(crate::guest_access::GuestPermissions::new_guest_default)
                });
                let (expires, max_age) = match &policy {
                    Some(policy) => guest_lifetime(policy.duration),
                    None => (Some(expires), GUEST_SESSION.as_secs()),
                };
                let (expires, max_age) = if let Some(remaining) = admission_remaining {
                    let seconds = max_age.min(remaining.as_secs());
                    (
                        Some(Utc::now() + chrono::Duration::seconds(seconds as i64)),
                        seconds,
                    )
                } else {
                    (expires, max_age)
                };
                let (info, token) = self.devices.create_guest(
                    &format!("{prefix}{suffix}"),
                    Tier::Read,
                    expires,
                    policy,
                )?;
                Ok((
                    Device {
                        id: info.id,
                        name: info.name,
                        tier: info.tier,
                        sync_allowed: info.sync_allowed,
                        device_type: crate::device_access::DeviceType::Browser,
                        permissions: None,
                    },
                    token,
                    max_age,
                ))
            }
        }
    }
}

/// Expiry and cookie lifetime of a guest session for the host's chosen duration.
fn guest_lifetime(duration: crate::guest_access::GuestDuration) -> (Option<DateTime<Utc>>, u64) {
    use crate::guest_access::GuestDuration;
    let now = Utc::now();
    let seconds: u64 = match duration {
        GuestDuration::OneHour => 3600,
        GuestDuration::Today => {
            let local = chrono::Local::now();
            let midnight = local
                .date_naive()
                .succ_opt()
                .and_then(|day| day.and_hms_opt(0, 0, 0))
                .and_then(|naive| naive.and_local_timezone(chrono::Local).earliest());
            midnight.map_or(86_400, |at| (at - local).num_seconds().max(1) as u64)
        }
        // Until the host stops them: a year bounds the cookie; the host removes the guest.
        GuestDuration::UntilStopped => 365 * 86_400,
    };
    (
        Some(now + chrono::Duration::seconds(seconds as i64)),
        seconds,
    )
}

/// A browser's name in the device list: the label it sent ("Firefox on Android"), with " (2)",
/// " (3)" only when another device already has that name. Without a label, "Browser".
fn owner_name(devices: &TokenStore, label: &str) -> String {
    let label: String = label.chars().filter(|c| !c.is_control()).take(32).collect();
    let base = match label.trim() {
        "" => "Browser",
        text => text,
    };
    let taken: Vec<String> = devices
        .list()
        .map(|all| all.into_iter().map(|d| d.name.to_lowercase()).collect())
        .unwrap_or_default();
    let mut name = base.to_owned();
    let mut n = 2;
    while taken.contains(&name.to_lowercase()) {
        name = format!("{base} ({n})");
        n += 1;
    }
    name
}

pub fn role_of(device: &Device) -> Role {
    if device.is_party_guest() {
        Role::Party
    } else if device.name.starts_with(GUEST_PREFIX) {
        Role::Guest
    } else {
        Role::Owner
    }
}

/// The session token in the `Cookie` header, if any.
pub fn session_cookie(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == COOKIE)
        .map(|(_, value)| value.to_owned())
        .filter(|value| !value.is_empty())
}

pub fn csrf_header_present(headers: &HeaderMap) -> bool {
    headers
        .get(CSRF_HEADER)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value == "1")
}

/// `Origin`, when sent, must be this host (a browser sends it on POSTs).
pub(crate) fn same_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    let origin = origin
        .to_str()
        .ok()
        .and_then(|text| url::Url::parse(text).ok());
    match (origin, host) {
        (Some(origin), Some(host)) => {
            // `host_str` keeps the brackets of an IPv6 literal, like `Host`.
            let authority = match origin.port() {
                Some(port) => format!("{}:{port}", origin.host_str().unwrap_or_default()),
                None => origin.host_str().unwrap_or_default().to_owned(),
            };
            authority.eq_ignore_ascii_case(host)
        }
        _ => false,
    }
}

/// Browser mutations: an `Origin` must be present and be exactly this server's
/// origin (authority and, when the listener's scheme is known, scheme).
/// Absent, `null` or opaque origins are refused.
pub(crate) fn same_origin_strict(headers: &HeaderMap, secure: Option<bool>) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return false;
    };
    if let Some(secure) = secure {
        let scheme = origin
            .to_str()
            .ok()
            .and_then(|text| url::Url::parse(text).ok())
            .map(|url| url.scheme().to_owned());
        if scheme.as_deref() != Some(if secure { "https" } else { "http" }) {
            return false;
        }
    }
    same_origin(headers)
}

fn set_cookie(name: &str, token: &str, secure: bool, max_age: u64) -> HeaderValue {
    let secure = if secure { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "{name}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}{secure}"
    ))
    .expect("token is ASCII")
}

fn clear_cookie(name: &str, secure: bool) -> HeaderValue {
    set_cookie(name, "", secure, 0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Listener {
    /// The normal web surface (HTTPS and the loopback HTTP listener).
    Standard,
    /// The older plain-HTTP party listener: only party codes redeem.
    PartyOnly,
    /// The explicit `visibility.guestHttp` LAN guest-only listener: ordinary
    /// reusable guest links and Party links share the plain cookie.
    LanGuest,
}

impl Listener {
    fn cleartext(self) -> bool {
        !matches!(self, Listener::Standard)
    }

    fn party_only(self) -> bool {
        matches!(self, Listener::PartyOnly)
    }

    fn lan_guest(self) -> bool {
        matches!(self, Listener::LanGuest)
    }
}

fn pair_allowed_roles(listener: Listener) -> Option<&'static [Role]> {
    match listener {
        Listener::Standard => None,
        Listener::PartyOnly => Some(&[Role::Party]),
        Listener::LanGuest => Some(&[Role::Guest, Role::Party]),
    }
}

fn session_device(state: &WebState, headers: &HeaderMap) -> Option<Device> {
    let device = state.remote.device(headers)?;
    (!state.listener.cleartext() || device.is_party_guest() || device.is_lan_guest())
        .then_some(device)
}

impl WebState {
    fn cookie_name(&self) -> &'static str {
        if self.listener.cleartext() {
            PLAIN_COOKIE
        } else {
            COOKIE
        }
    }
}

#[derive(Clone)]
struct WebState {
    listener: Listener,
    web: Arc<Web>,
    remote: RemoteState,
    /// The two loopback discovery tokens, on the loopback listener only.
    loopback: Option<Arc<Tokens>>,
    secure: bool,
}

/// Latency tuning for an accepted socket: small responses (a 500-byte page, a
/// JSON answer) must not wait for a delayed ACK behind Nagle's algorithm.
pub(crate) fn tune_socket(tcp: &tokio::net::TcpStream) {
    let _ = tcp.set_nodelay(true);
}

/// gzip/br for JSON and text; never audio, images or event streams.
pub(crate) fn compressed(app: Router) -> Router {
    use tower_http::compression::{
        predicate::{DefaultPredicate, NotForContentType, Predicate},
        CompressionLayer,
    };
    // HTTP/2 carries the host as `:authority`, with no Host header; every host
    // and origin check reads Host, so synthesize it before they run.
    let app = app.layer(axum::middleware::from_fn(
        |mut req: axum::extract::Request, next: axum::middleware::Next| async move {
            if !req.headers().contains_key(header::HOST) {
                if let Some(value) = req
                    .uri()
                    .authority()
                    .and_then(|a| HeaderValue::from_str(a.as_str()).ok())
                {
                    req.headers_mut().insert(header::HOST, value);
                }
            }
            next.run(req).await
        },
    ));
    app.layer(
        CompressionLayer::new().compress_when(
            DefaultPredicate::new()
                .and(NotForContentType::const_new("audio/"))
                .and(NotForContentType::const_new("video/"))
                .and(NotForContentType::const_new("application/zip"))
                .and(NotForContentType::const_new("application/octet-stream")),
        ),
    )
}

/// Serve one TLS connection: HTTP/2 when the client negotiated `h2`,
/// HTTP/1.1 (with WebSocket upgrades) otherwise.
pub(crate) async fn serve_tls_connection<I>(io: I, app: Router)
where
    I: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let builder =
        hyper_util::server::conn::auto::Builder::new(hyper_util::rt::TokioExecutor::new());
    let _ = builder
        .serve_connection_with_upgrades(
            hyper_util::rt::TokioIo::new(io),
            hyper_util::service::TowerToHyperService::new(app),
        )
        .await;
}

fn json_response(status: StatusCode, body: Value) -> Response {
    (status, Json(body)).into_response()
}

fn error_response(status: StatusCode, code: &str, message: &str) -> Response {
    json_response(status, json!({"error":{"code":code,"message":message}}))
}

/// The routes. `loopback` is `Some` on the loopback listener, which also
/// mounts invitation creation (full discovery token only).
pub fn router(
    web: Arc<Web>,
    remote: RemoteState,
    loopback: Option<Arc<Tokens>>,
    secure: bool,
) -> Router {
    build_router(web, remote, loopback, secure, Listener::Standard)
}

/// The routes for the plain-HTTP party listener: [`crate::plain_http`] limits
/// what is reachable; here only party codes may be redeemed.
pub(crate) fn party_router(web: Arc<Web>, remote: RemoteState) -> Router {
    build_router(web, remote, None, false, Listener::PartyOnly)
}

/// The routes for an explicitly enabled `visibility.guestHttp` LAN guest-only
/// listener: ordinary reusable guest links and Party links are accepted, while
/// [`crate::plain_http::lan_guest_scope`] limits the surface to guests.
pub fn lan_guest_router(web: Arc<Web>, remote: RemoteState) -> Router {
    build_router(web, remote, None, false, Listener::LanGuest)
}

fn build_router(
    web: Arc<Web>,
    remote: RemoteState,
    loopback: Option<Arc<Tokens>>,
    secure: bool,
    listener: Listener,
) -> Router {
    let serves_ui = web.serves_ui();
    let mut router = Router::new()
        .route("/v1/web/status", get(status))
        .route("/v1/web/session", get(session))
        .route("/v1/web/records/visible", post(visible_records))
        .route("/v1/web/pair", post(pair))
        .route("/v1/pair/device", post(pair_device))
        .route("/v1/web/logout", post(logout))
        .route("/v1/web/setup", get(setup))
        .route("/v1/web/ca.crt", get(ca_certificate))
        .route("/v1/assets/artwork", get(artwork))
        .route("/v1/assets/artwork/track", get(track_artwork))
        .route("/v1/assets/artwork/sign", post(sign_artwork))
        .route("/v1/stream/sign", post(sign_stream))
        .route("/v1/zip", post(start_zip))
        .route("/v1/zip/{id}", get(zip_progress).delete(cancel_zip));
    if loopback.is_some() {
        router = router.route("/v1/web/invitations", post(create_invitation));
    }
    if listener.lan_guest() {
        router = router.route("/v1/save-window", post(name_ticket));
    }
    if serves_ui {
        router = router.fallback(static_files);
    }
    router.with_state(WebState {
        listener,
        web,
        remote,
        loopback,
        secure,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VisibleRecordsBody {
    track_ids: Vec<String>,
}

/// A guest's history and likes live in its browser. It asks here which of those songs it may still
/// be shown; the others stay there, hidden.
async fn visible_records(
    State(state): State<WebState>,
    headers: HeaderMap,
    body: Result<Json<VisibleRecordsBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    if let Err(refusal) = reader_for_post(&state, &headers) {
        return refusal;
    }
    let ids = match body {
        Ok(Json(body))
            if body.track_ids.len() <= 500
                && body
                    .track_ids
                    .iter()
                    .all(|id| !id.is_empty() && id.len() <= 2000) =>
        {
            body.track_ids
        }
        _ => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "expected up to 500 trackIds",
            )
        }
    };
    let visible = match session_device(&state, &headers) {
        Some(device) => {
            let asked = crate::stream::guest_record_visibility(
                &state.remote.service().ctx,
                &state.web.devices,
                &device,
                &ids,
            );
            match state.remote.within_guest_budget(&device.id, asked).await {
                Some(visible) => visible,
                None => {
                    return error_response(
                        StatusCode::TOO_MANY_REQUESTS,
                        "RATE_LIMITED",
                        "Guest request limit reached. Try again shortly.",
                    )
                }
            }
        }
        None => None,
    };
    let Some(visible) = visible else {
        return error_response(
            StatusCode::FORBIDDEN,
            "TOKEN_SCOPE_DENIED",
            "for listening guests only",
        );
    };
    let (ids, tracks): (Vec<String>, Vec<Option<_>>) = visible.into_iter().unzip();
    let rows = tracks
        .into_iter()
        .flatten()
        .map(|track| json!(track))
        .collect();
    json_response(
        StatusCode::OK,
        json!({
            "visible": ids,
            "tracks": crate::remote_http::guest_track_rows(rows)["items"],
        }),
    )
}

/// The setup screen's data: which TLS option the daemon picked and the one
/// step (if any) the user still has to do. No secrets.
async fn setup(State(state): State<WebState>) -> Response {
    let mut response = json_response(StatusCode::OK, state.web.public_setup());
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// The built-in CA's public certificate (never the key), for the one-time
/// "Trust this server" step.
async fn ca_certificate(State(state): State<WebState>) -> Response {
    let path = crate::ca::ca_cert_path(&state.web.data_dir);
    let bytes = tokio::task::spawn_blocking(move || regular_file_limited(&path, 16 * 1024))
        .await
        .ok()
        .flatten();
    let Some(bytes) = bytes else {
        return error_response(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "no local CA on this server",
        );
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/x-x509-ca-cert")
        .header(
            header::CONTENT_DISPOSITION,
            "attachment; filename=\"burrata-ca.crt\"",
        )
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(bytes))
        .expect("static response parts")
}

/// "Allow only this machine" for the opt-in plain-HTTP listener: a cleartext
/// pairing code or token on a LAN is readable by anyone on it.
pub async fn loopback_only(
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if peer.ip().to_canonical().is_loopback() {
        next.run(request).await
    } else {
        error_response(
            StatusCode::FORBIDDEN,
            "LOOPBACK_ONLY",
            "plain HTTP is only served to this machine; use HTTPS",
        )
    }
}

async fn status(State(state): State<WebState>) -> Response {
    let (guest_entry_open, guest_entry_requires_code) = if state.listener.party_only() {
        (false, false)
    } else {
        state.web.invites.guest_entry_status(Instant::now())
    };
    json_response(
        StatusCode::OK,
        json!({
            "ui": state.web.serves_ui(),
            "guestOpen": state.web.invites.guest_open(Instant::now()),
            "guestEntryOpen": guest_entry_open,
            "guestEntryRequiresCode": guest_entry_requires_code,
            "secure": state.secure,
            // True only on the plain-HTTP LAN guest listener: its front page is the guest entry,
            // never the owner pairing box.
            "lanGuest": state.listener.lan_guest(),
            // Public on purpose: a party guest whose session stopped working
            // asks whether the party is still on ("The party has ended").
            "party": state.remote.service().party.is_active(),
        }),
    )
}

async fn session(State(state): State<WebState>, headers: HeaderMap) -> Response {
    // Same origin rule as every cookie-authenticated request.
    if state.remote.closed_session(&headers) {
        return error_response(
            StatusCode::FORBIDDEN,
            "GUEST_SHARING_CLOSED",
            "Guest sharing is closed",
        );
    }
    let Some(device) = session_device(&state, &headers)
        .filter(|_| session_cookie(&headers).is_some() && same_origin(&headers))
    else {
        return error_response(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", "Unauthorized");
    };
    let role = role_of(&device);
    // A party guest is a guest to the web client (read-only session); the
    // `party` flag selects the party view.
    let party = role == Role::Party;
    let display = party.then(|| state.remote.service().party.guest_name(&device.id));
    // Only for those who may use it: the guests of the plain listener, except party guests.
    let window = (state.listener.lan_guest() && device.is_lan_guest() && !party).then(|| {
        *state
            .web
            .save_window_port
            .read()
            .unwrap_or_else(|p| p.into_inner())
    });
    json_response(
        StatusCode::OK,
        json!({
            "saveWindowPort": window.flatten(),
            "role": if party { "guest" } else { role.as_str() },
            "party": party,
            "displayName": display.flatten(),
            "name": device.name,
            // A guest's browser keeps its history and likes under this host.
            "hostId": state.web.devices.host_id(),
            "tier": device.tier.as_str(),
            "remoteManage": state.web.remote_manage,
            // The shell re-pairs an older session that predates the embedded role.
            "embedded": device.is_embedded(),
        }),
    )
}

#[derive(Deserialize)]
struct PairBody {
    code: Option<String>,
    /// Join as a guest without a code (only while "anyone on this network"
    /// is open).
    #[serde(default)]
    guest: bool,
    #[serde(default)]
    guest_entry: bool,
    /// Join as an owner without a code, as a device of the same Tailscale account.
    #[serde(default)]
    tailnet: bool,
    /// Optional browser label shown in `token list`. For a party link this is
    /// the display name the guest chose.
    name: Option<String>,
    /// A random id the guest's browser keeps; lets a blocked guest stay out
    /// of a party (best effort: clearing browser storage gets a new one).
    client: Option<String>,
}

fn browser_request_ok(headers: &HeaderMap, secure: bool) -> Result<(), Response> {
    if !csrf_header_present(headers) {
        return Err(error_response(
            StatusCode::FORBIDDEN,
            "CSRF_HEADER_REQUIRED",
            "send the X-Burrata-Request: 1 header",
        ));
    }
    if !same_origin_strict(headers, Some(secure)) {
        return Err(error_response(
            StatusCode::FORBIDDEN,
            "ORIGIN_MISMATCH",
            "cross-origin request refused",
        ));
    }
    Ok(())
}

/// `429 PAIRING_LOCKED` with `Retry-After`: the wait is this peer's or the
/// budget's own, never another door's.
fn locked_response(
    invites: &Invitations,
    budget: Budget,
    peer: Option<IpAddr>,
    now: Instant,
) -> Response {
    let wait = invites.retry_after(budget, peer, now).max(1);
    let mut response = error_response(
        StatusCode::TOO_MANY_REQUESTS,
        "PAIRING_LOCKED",
        &format!("too many wrong codes; try again in {wait} seconds"),
    );
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(wait));
    response
}

/// Audit every browser pairing attempt (no codes, tokens or addresses): the door,
/// what was tried and how it ended. Rate-limit lockouts are not logged, to keep a
/// flood from growing the log; the failures that caused the lock are.
async fn pair(
    State(state): State<WebState>,
    peer: Peer,
    headers: HeaderMap,
    body: Result<Json<PairBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let door = match state.listener {
        Listener::Standard if state.secure => "https",
        Listener::Standard => "loopback",
        Listener::PartyOnly => "party_http",
        Listener::LanGuest => "lan_guest",
    };
    let attempt = match &body {
        Ok(Json(b)) if b.guest_entry && b.code.as_deref().is_some_and(|c| !c.trim().is_empty()) => {
            "guest_entry_code"
        }
        Ok(Json(b)) if b.guest_entry => "guest_entry",
        Ok(Json(b)) if b.tailnet => "tailnet",
        Ok(Json(b)) if b.guest => "guest",
        Ok(_) => "code",
        Err(_) => "malformed",
    };
    let service = state.remote.service().clone();
    let response = pair_inner(axum::extract::State(state), peer, headers, body).await;
    let status = response.status();
    if status != StatusCode::TOO_MANY_REQUESTS {
        let outcome = match status.as_u16() {
            200 => "OK",
            401 => "INVALID_CODE",
            403 => "FORBIDDEN",
            400 => "INVALID_ARGUMENT",
            _ => "FAILED",
        };
        service
            .remote_audit
            .record_event(&format!("web_pair:{door}:{attempt}"), outcome);
    }
    response
}

async fn pair_inner(
    State(state): State<WebState>,
    Peer(peer): Peer,
    headers: HeaderMap,
    body: Result<Json<PairBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    if let Err(refusal) = browser_request_ok(&headers, state.secure) {
        return refusal;
    }
    let Ok(Json(body)) = body else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "expected {\"code\": ...}",
        );
    };
    let party = &state.remote.service().party;
    let generation = party.generation();
    let now = Instant::now();
    // Each door has its own guessing budget (see [`Budget`]).
    let budget = if state.listener.cleartext() {
        Budget::Plain
    } else {
        Budget::Web
    };
    if body.guest_entry && state.listener.party_only() {
        return error_response(
            StatusCode::UNAUTHORIZED,
            "INVALID_CODE",
            "Guest sharing is closed",
        );
    }
    let role = match body.code.as_deref().filter(|code| !code.trim().is_empty()) {
        Some(code) => match state.web.invites.redeem_invite(
            budget,
            peer,
            code,
            now,
            pair_allowed_roles(state.listener),
            body.guest_entry,
        ) {
            Ok(role) => role,
            Err(RedeemError::Locked) => {
                return locked_response(&state.web.invites, budget, peer, now)
            }
            Err(RedeemError::Invalid) => {
                return error_response(
                    StatusCode::UNAUTHORIZED,
                    "INVALID_CODE",
                    "that code is wrong or has expired",
                )
            }
        },
        None if body.guest_entry => {
            if state.web.invites.guest_entry_status(now) == (true, false) {
                Role::Guest
            } else {
                return error_response(
                    StatusCode::UNAUTHORIZED,
                    "INVALID_CODE",
                    "Guest sharing is closed or needs a code",
                );
            }
        }
        None if body.tailnet && state.listener == Listener::Standard => {
            match tailnet_owner(&state, peer).await {
                Ok(_) => Role::Owner,
                Err(refusal) => return refusal,
            }
        }
        // "Ask guests for a code": the host's guest policy closes the code-free way in.
        None if body.guest
            && !state.listener.party_only()
            && state.web.invites.guest_open(now)
            && !state
                .web
                .devices
                .guest_policy()
                .is_some_and(|policy| policy.require_code) =>
        {
            Role::Guest
        }
        None => {
            return error_response(
                StatusCode::UNAUTHORIZED,
                "INVALID_CODE",
                "enter the pairing or guest code",
            )
        }
    };
    if role == Role::Guest && state.listener.lan_guest() && !body.guest_entry {
        return error_response(
            StatusCode::UNAUTHORIZED,
            "INVALID_CODE",
            "Use the host's guest link",
        );
    }
    // The embedded app's session is for the loopback plain listener only: never the TLS door, the party door or a LAN peer.
    if role == Role::Embedded
        && (state.secure || state.listener.cleartext() || peer.is_some_and(|ip| !ip.is_loopback()))
    {
        return error_response(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "that code is only for the app on this device",
        );
    }
    // Party joins count too: each one starts with fresh queue, rate and vote limits.
    if matches!(role, Role::Guest | Role::Party)
        && !state
            .web
            .invites
            .admit_join(peer.filter(|ip| !ip.is_loopback()), now)
    {
        return error_response(
            StatusCode::TOO_MANY_REQUESTS,
            "PAIRING_LOCKED",
            "Too many joins from this address; try again in a few minutes",
        );
    }
    let ((device, token, max_age), display) = if role == Role::Party {
        match party.join_redeemed(
            &normalize_code(body.code.as_deref().unwrap_or_default()),
            generation.as_deref(),
            body.name.as_deref(),
            body.client.as_deref(),
        ) {
            Ok((session, name)) => (session, Some(name)),
            Err(error) => {
                return error_response(StatusCode::FORBIDDEN, error.code.as_str(), &error.message)
            }
        }
    } else {
        let label = body.name.as_deref().unwrap_or("");
        let lan_guest = state.listener.lan_guest();
        let session = if body.guest_entry {
            state
                .web
                .invites
                .admit_guest(body.code.as_deref(), |remaining| {
                    state.web.mint_at_tier(
                        role,
                        label,
                        state.web.owner_tier(),
                        true,
                        remaining,
                        lan_guest,
                    )
                })
        } else {
            state.web.mint_session_for(role, label, lan_guest)
        };
        match session {
            Ok(session) => (session, None),
            Err(_) if body.guest_entry => {
                return error_response(
                    StatusCode::UNAUTHORIZED,
                    "INVALID_CODE",
                    "Could not join as a guest",
                );
            }
            Err(message) => {
                return error_response(StatusCode::INTERNAL_SERVER_ERROR, "FAILED", &message)
            }
        }
    };
    let mut response = json_response(
        StatusCode::OK,
        json!({
            "role": if role == Role::Party { "guest" } else { role.as_str() },
            "party": role == Role::Party,
            "displayName": display,
            "name": device.name,
            "tier": device.tier.as_str(),
        }),
    );
    response.headers_mut().insert(
        header::SET_COOKIE,
        set_cookie(state.cookie_name(), &token, state.secure, max_age),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[derive(Deserialize)]
struct DeviceBody {
    #[serde(default, rename = "downloadsOnly")]
    downloads_only: bool,
    /// "app" (default) or "server": what is pairing. Never a browser: that is the web page's path.
    #[serde(default, rename = "deviceType")]
    device_type: Option<String>,
    code: Option<String>,
    /// No code: the caller is a device of the same Tailscale account (checked with Tailscale).
    #[serde(default)]
    tailnet: bool,
    /// Label shown in `token list` (the app's name for itself).
    name: Option<String>,
}

/// Pairing with no code for a caller on the tailnet signed in to the same Tailscale account as
/// this server: the server asks Tailscale who owns the caller's address. Never over plain HTTP,
/// never from outside the tailnet, never for tagged or shared-in devices; every use is logged.
async fn tailnet_owner(state: &WebState, peer: Option<IpAddr>) -> Result<String, Response> {
    tailnet_check(
        state.web.tailnet.get(),
        state.secure,
        state.listener.cleartext(),
        peer,
    )
    .await
    .map_err(|(status, message)| error_response(status, "TAILNET_PAIRING", &message))
}

/// The whole rule, apart from the HTTP: a code-less pairing needs the feature on, HTTPS, a caller
/// on the tailnet, and Tailscale saying the caller is the same user as this server.
async fn tailnet_check(
    identity: Option<&Arc<dyn crate::tailscale::TailnetIdentity>>,
    secure: bool,
    cleartext_guest: bool,
    peer: Option<IpAddr>,
) -> Result<String, (StatusCode, String)> {
    let refuse = |message: &str| Err((StatusCode::FORBIDDEN, message.to_owned()));
    let Some(identity) = identity else {
        return refuse("pairing without a code is turned off on this server; use a pairing code");
    };
    if !secure || cleartext_guest {
        return refuse("pairing without a code needs the HTTPS address");
    }
    let Some(ip) = peer.filter(|ip| crate::tailscale::is_tailnet_ip(*ip)) else {
        return refuse("pairing without a code works only from a device on your Tailscale network");
    };
    match identity.same_user(ip).await {
        Ok(login) => {
            eprintln!("burrata: paired a device without a code: {ip} is signed in as {login}");
            Ok(login)
        }
        Err(reason) => refuse(&reason),
    }
}

/// Pairing for the Burrata apps: the same one-time owner code as the browser
/// flow, but the device token comes back in the body (the app keeps it in the
/// OS keyring) instead of a cookie. Guest codes are for browsers only.
async fn pair_device(
    State(state): State<WebState>,
    Peer(peer): Peer,
    body: Result<Json<DeviceBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(body)) = body else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "expected {\"code\": ...}",
        );
    };
    let code = body.code.as_deref().filter(|code| !code.trim().is_empty());
    let via_tailnet = code.is_none() && body.tailnet;
    if via_tailnet {
        if let Err(refusal) = tailnet_owner(&state, peer).await {
            return refusal;
        }
    }
    let Some(code) = code.or(via_tailnet.then_some("")) else {
        return error_response(
            StatusCode::UNAUTHORIZED,
            "INVALID_CODE",
            "enter the pairing code",
        );
    };
    let now = Instant::now();
    match if via_tailnet {
        Ok(Role::Owner)
    } else {
        state
            .web
            .invites
            .redeem_budget(Budget::Owner, peer, code, now, None)
    } {
        Ok(Role::Owner) => {}
        Ok(Role::Embedded) => {
            return error_response(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "that code is only for the app on this device",
            )
        }
        Ok(Role::Guest | Role::Party) => {
            return error_response(
                StatusCode::FORBIDDEN,
                "GUEST_CODE",
                "guest codes join through the browser; create a pairing code with `burrata-daemon pair`",
            )
        }
        Err(RedeemError::Locked) => {
            return locked_response(&state.web.invites, Budget::Owner, peer, now)
        }
        Err(RedeemError::Invalid) => {
            return error_response(
                StatusCode::UNAUTHORIZED,
                "INVALID_CODE",
                "that code is wrong or has expired",
            )
        }
    }
    let kind = match body.device_type.as_deref() {
        None | Some("app") => crate::device_access::DeviceType::App,
        Some("server") => crate::device_access::DeviceType::Server,
        Some(_) => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "deviceType must be app or server",
            )
        }
    };
    let (device, token) = match if body.downloads_only {
        state
            .web
            .mint_native_device_as("Desktop downloads", Tier::Downloads, kind)
    } else {
        state.web.mint_native_device_as(
            body.name.as_deref().unwrap_or("Burrata app"),
            state.web.owner_tier(),
            kind,
        )
    } {
        Ok(minted) => minted,
        Err(message) => {
            return error_response(StatusCode::INTERNAL_SERVER_ERROR, "FAILED", &message)
        }
    };
    let mut response = json_response(
        StatusCode::OK,
        json!({
            "token": token,
            "deviceId": device.id,
            "name": device.name,
            "tier": device.tier.as_str(),
            "role": "owner",
            "remoteManage": state.web.remote_manage,
        }),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn logout(State(state): State<WebState>, headers: HeaderMap) -> Response {
    if let Err(refusal) = browser_request_ok(&headers, state.secure) {
        return refusal;
    }
    // Only a cookie session logs out (a bearer token is not ours to revoke).
    let mut revoked = true;
    if !headers.contains_key(header::AUTHORIZATION) && session_cookie(&headers).is_some() {
        if let Some(device) = session_device(&state, &headers) {
            revoked = state.web.devices.revoke(&device.id).is_ok();
        }
    }
    // The cookie is always cleared. A revocation that could not be written is
    // reported (the server keeps retrying it) instead of claiming success.
    let mut response = if revoked {
        json_response(StatusCode::OK, json!({"loggedOut":true}))
    } else {
        error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "REVOCATION_PENDING",
            "signed out here, but the server could not save the revocation yet; it will retry",
        )
    };
    response.headers_mut().insert(
        header::SET_COOKIE,
        clear_cookie(state.cookie_name(), state.secure),
    );
    response
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InvitationBody {
    role: String,
    ttl_seconds: Option<u64>,
    #[serde(default)]
    network_wide: Option<bool>,
}

async fn create_invitation(
    State(state): State<WebState>,
    headers: HeaderMap,
    body: Result<Json<InvitationBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let full = state.loopback.as_ref().map(|tokens| tokens.full.as_str());
    if !full.is_some_and(|token| auth::authorized(&headers, token, false)) {
        return error_response(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", "Unauthorized");
    }
    let Ok(Json(body)) = body else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "expected {\"role\":\"owner\"|\"guest\",...}",
        );
    };
    let role = match body.role.as_str() {
        "owner" => Role::Owner,
        "guest" => Role::Guest,
        _ => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "role must be owner or guest",
            )
        }
    };
    let default_ttl = match role {
        Role::Owner | Role::Embedded => DEFAULT_PAIR_TTL,
        Role::Guest | Role::Party => DEFAULT_GUEST_TTL,
    };
    let ttl = body
        .ttl_seconds
        .map(Duration::from_secs)
        .unwrap_or(default_ttl);
    if ttl.is_zero() {
        return error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "ttlSeconds must be positive",
        );
    }
    if body.network_wide == Some(true) && role != Role::Guest {
        return error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "networkWide applies to guest invitations only",
        );
    }
    json_response(
        StatusCode::OK,
        state.web.issue_invitation(role, ttl, body.network_wide),
    )
}

impl Web {
    /// Issue a pairing code (owner, single use) or a guest code and describe it: the code, how long it
    /// lasts, the links that pair without typing, the certificate fingerprint to pin. The one place both the
    /// loopback `/v1/web/invitations` route and the `create_share_invite` tool get an invitation from.
    pub fn issue_invitation(&self, role: Role, ttl: Duration, network_wide: Option<bool>) -> Value {
        let state = self;
        let now = Instant::now();
        if role == Role::Owner {
            // A re-issued pairing code replaces the previous unused one.
            state.invites.revoke_role(Role::Owner);
        }
        let (code, ttl) = state.invites.issue_at(role, ttl, role == Role::Guest, now);
        if role == Role::Guest {
            state.invites.update_guest_access(network_wide, ttl, now);
        }
        let urls: Vec<_> = state.primary_url().into_iter().collect();
        // One link for browsers and apps: owners' links also carry the pinned fingerprint.
        let served = urls.first().and_then(|url| state.served_fingerprint(url));
        let fragment = match (role, served.as_deref().or(state.fingerprint())) {
            (Role::Owner, Some(fingerprint)) => format!("pair={code}&fp=SHA256:{fingerprint}"),
            _ => format!("pair={code}"),
        };
        json!({
            "role": role.as_str(),
            "code": code,
            "display": display_code(&code),
            "expiresInSeconds": ttl.as_secs(),
            "singleUse": role == Role::Owner,
            "networkWide": state.invites.guest_open(now),
            "networkWideExpiresInSeconds": state.invites.guest_open_remaining(now).map(|d| d.as_secs()),
            // Opening a URL with the fragment pairs without typing.
            "links": urls.iter().map(|url| format!("{url}/#{fragment}")).collect::<Vec<_>>(),
            "appLink": (role == Role::Owner).then(|| state.app_link(&code)),
            "fingerprint": served.as_deref().or(state.fingerprint()).map(|fp| format!("SHA256:{fp}")),
            "urls": urls,
            "setup": state.setup(),
        })
    }
}

#[derive(Deserialize)]
struct ArtworkQuery {
    key: String,
    /// With `sig`: a signed URL, which needs no other credential.
    exp: Option<u64>,
    sig: Option<String>,
}

fn any_reader(state: &WebState, headers: &HeaderMap) -> bool {
    if let Some(tokens) = &state.loopback {
        if auth::credential_principal(headers, &tokens.full, &tokens.read_only, false).is_some() {
            return true;
        }
        if headers.contains_key(header::AUTHORIZATION) {
            return false;
        }
        if !auth::origin_allowed(headers, false) {
            return false;
        }
    }
    session_device(state, headers).is_some()
}

fn now_unix() -> u64 {
    Utc::now().timestamp().max(0) as u64
}

/// Reader credentials, with the CSRF rule for cookie sessions on POSTs.
fn reader_for_post(state: &WebState, headers: &HeaderMap) -> Result<(), Response> {
    if state.remote.closed_session(headers) {
        return Err(error_response(
            StatusCode::FORBIDDEN,
            "GUEST_SHARING_CLOSED",
            "Guest sharing is closed",
        ));
    }
    if !any_reader(state, headers) {
        return Err(error_response(
            StatusCode::UNAUTHORIZED,
            "UNAUTHORIZED",
            "Unauthorized",
        ));
    }
    if !headers.contains_key(header::AUTHORIZATION) && session_cookie(headers).is_some() {
        browser_request_ok(headers, state.secure)?;
    }
    Ok(())
}

// An artwork cache key carries no library or playlist identity. Explicitly scoped guests
// use track-scoped artwork so possession of an unrelated cache key cannot widen their grant.
fn check_unscoped_artwork(state: &WebState, headers: &HeaderMap) -> Result<(), Response> {
    if session_device(state, headers).is_some_and(|device| {
        // Party guests too: an arbitrary key would tell what the host has cached.
        device.is_guest()
    }) {
        return Err(error_response(
            StatusCode::FORBIDDEN,
            "TOKEN_SCOPE_DENIED",
            "Use artwork for a shared track",
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
struct SignBody {
    keys: Vec<String>,
}

/// Mint 1-hour signed URLs for artwork keys so `<img src>` works without
/// custom headers.
async fn sign_artwork(
    State(state): State<WebState>,
    headers: HeaderMap,
    body: Result<Json<SignBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    if let Err(refusal) = reader_for_post(&state, &headers) {
        return refusal;
    }
    if let Err(refusal) = check_unscoped_artwork(&state, &headers) {
        return refusal;
    }
    let Ok(Json(body)) = body else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "expected {\"keys\":[...]}",
        );
    };
    if body.keys.is_empty()
        || body.keys.len() > 200
        || body
            .keys
            .iter()
            .any(|key| key.is_empty() || key.len() > crate::artwork::MAX_KEY_LEN)
    {
        return error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "send 1-200 artwork keys of at most 2048 characters",
        );
    }
    let now = now_unix();
    let urls: serde_json::Map<String, Value> = body
        .keys
        .iter()
        .map(|key| {
            (
                key.clone(),
                json!(crate::artwork::signed_url(&state.web.url_key, key, now)),
            )
        })
        .collect();
    json_response(
        StatusCode::OK,
        json!({"urls": urls, "expiresInSeconds": crate::artwork::SIGNED_TTL.as_secs()}),
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StreamSignBody {
    track_id: String,
    /// Also resolve the source now and answer what the browser would learn
    /// from a `HEAD` (and warm the daemon's plan cache): one round trip.
    #[serde(default)]
    probe: bool,
    #[serde(default)]
    format: Option<String>,
    /// The page makes its next song ready; it may never play it.
    #[serde(default)]
    preload: bool,
}

fn add_stream_source_details(
    answer: &mut Value,
    upload: Option<Value>,
    mut source_tag: Option<&str>,
    guest: bool,
    linked_album_allowed: bool,
) {
    if let Some(mut upload) = upload.filter(|upload| {
        source_tag.is_some()
            || (guest
                && (upload["sourceMetadata"]["aiMatched"] == true
                    || upload["sourceMetadata"]["matching"]["otherVersion"].is_object()))
    }) {
        if !linked_album_allowed
            && upload["sourceMetadata"][burrata_providers::album_fallback::METADATA]["linked"]
                == true
        {
            source_tag = None;
            burrata_service::tracks::strip_linked_album_source(&mut upload);
        }
        answer["info"]["unverified"] = upload;
    }
    if let Some(source_tag) = source_tag {
        let url = answer["url"].as_str().unwrap_or_default();
        answer["url"] = json!(format!("{url}&src={source_tag}"));
    }
}

/// Mint 1-hour signed stream and download links for one track, bound to the
/// caller's device, so `<audio src>` and a plain download link work without
/// custom headers. Only include a download link when the device can save the song.
async fn sign_stream(
    State(state): State<WebState>,
    headers: HeaderMap,
    body: Result<Json<StreamSignBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    if let Err(refusal) = reader_for_post(&state, &headers) {
        return refusal;
    }
    let Ok(Json(body)) = body else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "expected {\"trackId\":\"...\"}",
        );
    };
    if body.track_id.is_empty()
        || body.track_id.len() > 300
        || body.track_id.chars().any(char::is_control)
    {
        return error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "trackId must be 1-300 characters",
        );
    }
    // A loopback discovery token has no device: its links are bound to a
    // fixed marker; every other caller is its own device.
    let device = session_device(&state, &headers);
    let revision = device
        .as_ref()
        .and_then(|d| state.web.devices.transfer_revision(&d.id));
    // A party guest gets links for queued tracks only (any track while the
    // host shares the library); the stream endpoint checks the same rule.
    if device.as_ref().is_some_and(|device| {
        device.is_party_guest()
            && !state.remote.service().party.stream_allowed(
                &state.remote.service().ctx,
                device,
                &body.track_id,
            )
    }) {
        return error_response(
            StatusCode::FORBIDDEN,
            "TOKEN_SCOPE_DENIED",
            "party guests can stream tracks in the party queue only",
        );
    }
    let entitled_track = match crate::stream::authorize_stream(
        &state.remote.service().ctx,
        &state.web.devices,
        &state.remote.service().party,
        device.as_ref(),
        &body.track_id,
        false,
        true,
    )
    .await
    {
        Ok(track) => track,
        Err(refusal) => return refusal.response(),
    };
    let guest = device.as_ref().is_some_and(|d| d.is_guest());
    let owner = device
        .as_ref()
        .is_some_and(crate::stream::owner_diagnostics);
    let crate::stream::StreamGrant {
        track: entitled_track,
        public_only,
    } = entitled_track;
    // A starter can play a party song outside their own library grant.
    let allow_download = match device.as_ref() {
        Some(d) if !crate::stream::download_allowed(&state.web.devices, d) => false,
        Some(d)
            if d.is_guest()
                && state
                    .remote
                    .service()
                    .party
                    .starter_stream(d, &body.track_id) =>
        {
            crate::stream::authorize_guest_stream(
                &state.remote.service().ctx,
                &state.web.devices,
                Some(d),
                &body.track_id,
                true,
                false,
            )
            .await
            .is_ok()
        }
        Some(d) if d.is_guest() => !body.track_id.starts_with("radio:"),
        _ => true,
    };
    let device_id = match device {
        Some(device) => device.id,
        None if state.loopback.as_ref().is_some_and(|tokens| {
            auth::credential_principal(&headers, &tokens.full, &tokens.read_only, false).is_some()
        }) =>
        {
            crate::stream::LOOPBACK_DEVICE.to_owned()
        }
        None => return error_response(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", "Unauthorized"),
    };
    let now = now_unix();
    let signer = state.remote.signer();
    let mut answer = json!({
        "url": signer.sign(&body.track_id, &device_id, false, now),
        "expiresInSeconds": crate::stream::SIGNED_TTL.as_secs(),
    });
    if allow_download {
        answer["downloadUrl"] = json!(signer.sign(&body.track_id, &device_id, true, now));
    }
    if body.probe {
        match crate::stream::probe(
            state.remote.service(),
            &body.track_id,
            body.format.as_deref(),
            false,
            entitled_track,
            public_only,
            guest,
            &format!("device:{device_id}"),
            if guest {
                if body.preload {
                    crate::stream::Purpose::GuestWithoutAsking
                } else {
                    crate::stream::Purpose::GuestListens
                }
            } else {
                crate::stream::Purpose::of_listener(owner, !body.preload)
            },
        )
        .await
        {
            Ok(info) => {
                answer["info"] = json!({
                    "transcoded": info.transcoded,
                    "duration": info.duration,
                    "mimeType": info.mime_type,
                });
                if let (Some((device, guest)), Some(song)) =
                    (beat_device(&state, &headers), info.beats)
                {
                    let beats = &state.remote.service().stream.beats;
                    let listener = guest.as_ref().map(|_| device.clone());
                    if let Some(key) = beats.offer(device, song, guest) {
                        if let Some(listener) = listener.filter(|_| !public_only) {
                            beats.share(key, shared_check(&state, listener, body.track_id.clone()));
                        }
                        answer["info"]["beatKey"] = json!(key);
                    }
                }
                if let Some(id) = info.analysis_source_id {
                    answer["info"]["analysisSourceId"] = json!(id);
                }
                let linked_album_allowed =
                    session_device(&state, &headers)
                        .as_ref()
                        .is_some_and(|device| {
                            state
                                .remote
                                .may_view_linked_album_source(device, state.loopback.is_some())
                        });
                add_stream_source_details(
                    &mut answer,
                    info.unverified,
                    owner.then_some(info.source_tag.as_str()),
                    guest,
                    linked_album_allowed,
                );
            }
            // Report the refusal with the signature so the client does not repeat the
            // resolution with a HEAD (older clients ignore the field and still fall back).
            Err(refusal) => {
                answer["probeError"] = json!({ "status": refusal.status().as_u16() });
                if let Some(code) = refusal.headers().get(crate::stream::ERROR_CODE) {
                    answer["probeError"]["code"] = json!(code.to_str().unwrap_or_default());
                }
            }
        }
    }
    if guest && (revision.is_none() || state.web.devices.transfer_revision(&device_id) != revision)
    {
        return error_response(
            StatusCode::FORBIDDEN,
            "TOKEN_SCOPE_DENIED",
            "Guest permissions changed",
        );
    }
    json_response(StatusCode::OK, answer)
}

/// The device of a caller that passed the reader check; `None` is the local discovery token.
fn zip_caller(state: &WebState, headers: &HeaderMap) -> crate::stream::Caller {
    let device = session_device(state, headers);
    let key = device
        .as_ref()
        .map_or(crate::stream::LOOPBACK_DEVICE, |device| device.id.as_str());
    crate::stream::Caller::listener(key.to_owned(), device)
}

/// Start making one zip file of several songs. Every song is checked and fetched like a single
/// download; see [`crate::stream::zip`].
async fn start_zip(
    State(state): State<WebState>,
    headers: HeaderMap,
    body: Result<Json<crate::stream::zip::Wanted>, axum::extract::rejection::JsonRejection>,
) -> Response {
    if let Err(refusal) = reader_for_post(&state, &headers) {
        return refusal;
    }
    let Ok(Json(wanted)) = body else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "expected {\"name\":\"...\",\"kind\":\"album\",\"tracks\":[{\"id\":\"...\"}]}",
        );
    };
    let caller = zip_caller(&state, &headers);
    let service = state.remote.service().clone();
    match crate::stream::zip::start(service, state.remote.signer().clone(), caller, wanted) {
        Ok(started) => json_response(StatusCode::ACCEPTED, started),
        Err(refusal) => error_response(refusal.status, refusal.code, &refusal.message),
    }
}

async fn zip_progress(
    State(state): State<WebState>,
    headers: HeaderMap,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Response {
    if state.remote.closed_session(&headers) {
        return error_response(
            StatusCode::FORBIDDEN,
            "GUEST_SHARING_CLOSED",
            "Guest sharing is closed",
        );
    }
    if !any_reader(&state, &headers) {
        return error_response(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", "Unauthorized");
    }
    let caller = zip_caller(&state, &headers);
    let zips = &state.remote.service().stream.zips;
    let Some(mut answer) = zips.progress(&id, &caller) else {
        return error_response(
            StatusCode::NOT_FOUND,
            "ZIP_GONE",
            "This zip file is no longer there. Try again.",
        );
    };
    if answer["state"] == "ready" {
        let device = caller
            .device
            .as_ref()
            .map_or(crate::stream::LOOPBACK_DEVICE, |device| device.id.as_str());
        let id = format!("{}{id}", crate::stream::zip::ID_PREFIX);
        answer["downloadUrl"] = json!(state.remote.signer().sign(&id, device, true, now_unix()));
    }
    json_response(StatusCode::OK, answer)
}

async fn cancel_zip(
    State(state): State<WebState>,
    headers: HeaderMap,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Response {
    if let Err(refusal) = reader_for_post(&state, &headers) {
        return refusal;
    }
    let caller = zip_caller(&state, &headers);
    state.remote.service().stream.zips.cancel(&id, &caller);
    json_response(StatusCode::OK, json!({"ok": true}))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NameTicketBody {
    ticket: String,
    /// One song, with the `format` of its download link.
    track_id: Option<String>,
    format: Option<String>,
    /// Or several, as for `POST /v1/zip`.
    zip: Option<crate::stream::zip::Wanted>,
    // Neither: the page could not load the songs.
}

/// Say what the save window an app has just opened is to save; see [`crate::save_window`]. What
/// is wrong is told in the window too, as the app behind it may not be running.
async fn name_ticket(
    State(state): State<WebState>,
    headers: HeaderMap,
    body: Result<Json<NameTicketBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    use crate::{save_window, stream::zip};
    if let Err(refusal) = reader_for_post(&state, &headers) {
        return refusal;
    }
    let bad = |message| error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", message);
    let Ok(Json(body)) = body else {
        return bad("expected {\"ticket\":\"...\",\"trackId\":\"...\"}");
    };
    if !save_window::valid(&body.ticket) {
        return bad("a ticket is 32 lowercase hex digits");
    }
    if body
        .track_id
        .as_ref()
        .is_some_and(|id| id.is_empty() || id.len() > 300 || id.chars().any(char::is_control))
        || !crate::stream::known_format(body.format.as_deref())
    {
        return bad("unknown song or format");
    }
    let caller = zip_caller(&state, &headers);
    let device = caller.device.as_ref().map(|device| device.id.clone());
    let Some((device, revision)) =
        device.and_then(|id| Some((id.clone(), state.web.devices.transfer_revision(&id)?)))
    else {
        return error_response(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", "Unauthorized");
    };
    let service = state.remote.service().clone();
    let mut refusal = None;
    let wanted = match (body.track_id, body.zip) {
        (Some(_), None)
            if caller
                .device
                .as_ref()
                .is_some_and(|d| !crate::stream::download_allowed(&state.web.devices, d)) =>
        {
            save_window::Wanted::Nothing(
                "TOKEN_SCOPE_DENIED",
                "The host has not allowed guest downloads.".into(),
            )
        }
        (Some(id), None)
            if !crate::stream::count_saved_song(
                &service.ctx,
                &state.web.devices,
                caller.device.as_ref(),
                &id,
            )
            .await =>
        {
            let (code, message) = (
                "RATE_LIMITED",
                "Too many requests in a short time. Wait a moment.",
            );
            refusal = Some(error_response(StatusCode::TOO_MANY_REQUESTS, code, message));
            save_window::Wanted::Nothing(code, message.into())
        }
        (Some(id), None) => save_window::Wanted::Song {
            id,
            format: body.format,
        },
        (None, Some(songs)) => {
            match zip::start(
                service.clone(),
                state.remote.signer().clone(),
                caller,
                songs,
            ) {
                Ok(started) => {
                    save_window::Wanted::Zip(started["id"].as_str().unwrap_or_default().to_owned())
                }
                Err(problem) => {
                    refusal = Some(error_response(
                        problem.status,
                        problem.code,
                        &problem.message,
                    ));
                    save_window::Wanted::Nothing(problem.code, problem.message)
                }
            }
        }
        _ => save_window::Wanted::Nothing("NO_SONGS", "The songs could not be loaded.".into()),
    };
    if !service
        .stream
        .save_tickets
        .put(body.ticket, device, revision, wanted)
    {
        return error_response(
            StatusCode::CONFLICT,
            "TICKET_TAKEN",
            "this window was already told what to save",
        );
    }
    refusal.unwrap_or_else(|| json_response(StatusCode::ACCEPTED, json!({"ok": true})))
}

/// Cached artwork by its source key: only files the artwork cache itself
/// recorded (`<sha256 of key>.lookup` -> `<sha256 of bytes>.<ext>`), never an
/// arbitrary path. A miss is filled from a registered asset's embedded art or
/// a public image URL (see [`crate::artwork::fill`]).
async fn artwork(
    State(state): State<WebState>,
    headers: HeaderMap,
    Query(query): Query<ArtworkQuery>,
) -> Response {
    if let Err(refusal) = check_unscoped_artwork(&state, &headers) {
        return refusal;
    }
    // Only a paired (non-guest) caller at control tier or above may make the
    // daemon fetch a URL; signed links and guests get cached/asset keys only.
    let mut may_fetch_urls = false;
    match (query.exp, query.sig.as_deref()) {
        (Some(exp), Some(sig)) => {
            match crate::artwork::verify(&state.web.url_key, &query.key, exp, sig, now_unix()) {
                Ok(()) => {}
                Err(crate::artwork::SignError::Expired) => {
                    return error_response(
                        StatusCode::FORBIDDEN,
                        "LINK_EXPIRED",
                        "this link has expired",
                    )
                }
                Err(crate::artwork::SignError::Invalid) => {
                    return error_response(StatusCode::FORBIDDEN, "FORBIDDEN", "invalid link")
                }
            }
        }
        (None, None) => {
            if !any_reader(&state, &headers) {
                return error_response(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", "Unauthorized");
            }
            may_fetch_urls = match &state.loopback {
                Some(tokens) if auth::authorized(&headers, &tokens.full, false) => true,
                _ => session_device(&state, &headers)
                    .is_some_and(|d| role_of(&d) == Role::Owner && d.tier >= Tier::Control),
            };
        }
        _ => {
            return error_response(StatusCode::FORBIDDEN, "FORBIDDEN", "invalid link");
        }
    }
    if query.key.is_empty() || query.key.len() > crate::artwork::MAX_KEY_LEN {
        return error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "bad artwork key",
        );
    }
    serve_artwork(&state, &headers, query.key, may_fetch_urls).await
}

#[derive(Deserialize)]
struct TrackArtworkQuery {
    track: String,
}

/// Embedded cover of a library track the caller may already play, by track id. Scoped guests cannot
/// use cache keys (those carry no grant), so this is their way to see a shared track's artwork.
async fn track_artwork(
    State(state): State<WebState>,
    headers: HeaderMap,
    Query(query): Query<TrackArtworkQuery>,
) -> Response {
    if !any_reader(&state, &headers) {
        return error_response(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", "Unauthorized");
    }
    if query.track.is_empty()
        || query.track.len() > 300
        || query.track.chars().any(char::is_control)
    {
        return error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", "bad track id");
    }
    let ctx = &state.remote.service().ctx;
    let device = session_device(&state, &headers);
    // A cookie removed between the two authentication checks must never
    // fall through to the device-less loopback grant.
    if device.is_none()
        && !state.loopback.as_ref().is_some_and(|tokens| {
            auth::credential_principal(&headers, &tokens.full, &tokens.read_only, false).is_some()
        })
    {
        return error_response(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", "Unauthorized");
    }
    if device.as_ref().is_some_and(|device| {
        device.is_party_guest()
            && !state
                .remote
                .service()
                .party
                .stream_allowed(ctx, device, &query.track)
    }) {
        return error_response(StatusCode::FORBIDDEN, "TOKEN_SCOPE_DENIED", "not shared");
    }
    let grant = crate::stream::authorize_stream(
        ctx,
        &state.web.devices,
        &state.remote.service().party,
        device.as_ref(),
        &query.track,
        false,
        false,
    )
    .await;
    // Public playback does not authorize a lookup in the host artwork cache.
    let granted = match grant {
        Ok(grant) if !grant.public_only => grant.track,
        _ => return error_response(StatusCode::FORBIDDEN, "TOKEN_SCOPE_DENIED", "not shared"),
    };
    let store = ctx.store.clone();
    let id = query.track.clone();
    let (server_track, key) = tokio::task::spawn_blocking(move || {
        // A guest's cover comes from the listing it was granted: a track shared from a media
        // server carries no host file, even when the host saved its own copy.
        let track = match granted {
            Some(track) => track,
            None => match store.get_track(&id).ok().flatten() {
                Some(track) => track,
                None => return (None, None),
            },
        };
        let key = track
            .asset_id
            .as_deref()
            .and_then(|asset| store.get_asset_by_id(asset).ok().flatten())
            .map(|asset| format!("asset:{}:{}", asset.id, asset.hash));
        (Some((track.provider, track.id)), key)
    })
    .await
    .unwrap_or_default();
    if let Some(key) = key {
        return serve_artwork(&state, &headers, key, false).await;
    }
    // A media-server track has no stored cover: its server is asked, as it is for the audio.
    let cover = match server_track {
        Some((provider, id)) => burrata_service::handlers::track_cover(ctx, &provider, &id).await,
        None => None,
    };
    let Some((mime, bytes)) = cover else {
        return error_response(StatusCode::NOT_FOUND, "NOT_FOUND", "artwork is not cached");
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .header(header::CACHE_CONTROL, "private, max-age=86400")
        .header(header::REFERRER_POLICY, "no-referrer")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .body(Body::from(bytes))
        .expect("static response parts")
}

async fn serve_artwork(
    state: &WebState,
    headers: &HeaderMap,
    key: String,
    may_fetch_urls: bool,
) -> Response {
    let directory = state.web.data_dir.join("artwork");
    let lookup = {
        let (directory, key) = (directory.clone(), key.clone());
        move || read_cached_artwork(&directory, &key)
    };
    let mut found = tokio::task::spawn_blocking(lookup.clone())
        .await
        .ok()
        .flatten();
    if found.is_none()
        && crate::artwork::fill(
            &state.remote.service().ctx.store,
            &state.web.data_dir,
            &key,
            may_fetch_urls,
        )
        .await
    {
        found = tokio::task::spawn_blocking(lookup).await.ok().flatten();
    }
    let Some((name, ext, bytes)) = found else {
        return error_response(StatusCode::NOT_FOUND, "NOT_FOUND", "artwork is not cached");
    };
    let mime = match ext.as_str() {
        "jpg" => "image/jpeg",
        "png" => "image/png",
        _ => "image/webp",
    };
    let etag = format!("\"{}\"", name.split('.').next().unwrap_or_default());
    if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value == etag)
    {
        return StatusCode::NOT_MODIFIED.into_response();
    }
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .header(header::ETAG, etag)
        .header(
            header::CACHE_CONTROL,
            "private, max-age=31536000, immutable",
        )
        .header(header::REFERRER_POLICY, "no-referrer")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .body(Body::from(bytes))
        .expect("static response parts")
}

const MAX_ARTWORK_BYTES: u64 = 8 * 1024 * 1024;

fn read_cached_artwork(directory: &Path, key: &str) -> Option<(String, String, Vec<u8>)> {
    let digest: String = Sha256::digest(key.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let lookup = directory.join(format!("{digest}.lookup"));
    let name = regular_file_limited(&lookup, 80)?;
    let name = String::from_utf8(name).ok()?;
    let (hash, ext) = name.split_once('.')?;
    if hash.len() != 64
        || !hash.bytes().all(|b| b.is_ascii_hexdigit())
        || !["jpg", "png", "webp"].contains(&ext)
    {
        return None;
    }
    let bytes = regular_file_limited(&directory.join(&name), MAX_ARTWORK_BYTES)?;
    Some((name.clone(), ext.to_owned(), bytes))
}

fn regular_file_limited(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > limit {
        return None;
    }
    std::fs::read(path).ok()
}

fn mime_for(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("html") | Some("htm") => "text/html; charset=utf-8",
        Some("js") | Some("mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") | Some("map") => "application/json",
        Some("webmanifest") => "application/manifest+json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("wasm") => "application/wasm",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// Resolve a request path inside `root`: only normal components, and the
/// canonical file must stay under the canonical root (symlinks cannot escape).
fn resolve_in(root: &Path, request_path: &str) -> Option<PathBuf> {
    let relative = Path::new(request_path.trim_start_matches('/'));
    let mut joined = root.to_path_buf();
    for component in relative.components() {
        match component {
            Component::Normal(part) => {
                if part.to_str()?.contains('\\') {
                    return None;
                }
                joined.push(part)
            }
            Component::CurDir => {}
            _ => return None,
        }
    }
    let canonical = joined.canonicalize().ok()?;
    let root = root.canonicalize().ok()?;
    (canonical.starts_with(&root) && canonical.is_file()).then_some(canonical)
}

fn percent_decode(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn file_response(path: &Path, bytes: Vec<u8>, request_path: &str, head: bool) -> Response {
    let hashed = request_path.starts_with("/assets/");
    let is_html = mime_for(path).starts_with("text/html");
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime_for(path))
        .header(header::CONTENT_LENGTH, bytes.len())
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::REFERRER_POLICY, "no-referrer")
        .header(
            header::CACHE_CONTROL,
            if hashed {
                "public, max-age=31536000, immutable"
            } else {
                "no-cache"
            },
        );
    if is_html {
        builder = builder
            .header(header::CONTENT_SECURITY_POLICY, CONTENT_SECURITY_POLICY)
            .header(header::X_FRAME_OPTIONS, "DENY");
    }
    builder
        .body(if head {
            Body::empty()
        } else {
            Body::from(bytes)
        })
        .expect("static response parts")
}

async fn static_files(State(state): State<WebState>, method: Method, uri: Uri) -> Response {
    let assets = state.web.assets.get().cloned();
    let root = state.web.ui_dir.clone();
    if root.is_none() && assets.is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    if method != Method::GET && method != Method::HEAD {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let head = method == Method::HEAD;
    let path = uri.path().to_owned();
    // API namespaces never fall back to the page.
    if path.starts_with("/v1/") || path.starts_with("/automation/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(decoded) = percent_decode(&path) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let wants_file = Path::new(&decoded).extension().is_some();
    let lookup = if decoded == "/" {
        "/index.html".to_owned()
    } else {
        decoded.clone()
    };
    let result = tokio::task::spawn_blocking(move || {
        if let Some(assets) = assets {
            // Embedded assets: names are plain keys, no filesystem involved.
            if !lookup.split('/').any(|part| part == "..") {
                if let Some(bytes) = assets.get(&lookup) {
                    return Some((PathBuf::from(&lookup), bytes, lookup));
                }
            }
            if wants_file {
                return None;
            }
            let bytes = assets.get("/index.html")?;
            return Some((
                PathBuf::from("/index.html"),
                bytes,
                "/index.html".to_owned(),
            ));
        }
        let root = root?;
        if let Some(file) = resolve_in(&root, &lookup) {
            let bytes = std::fs::read(&file).ok()?;
            return Some((file, bytes, lookup));
        }
        if wants_file {
            return None;
        }
        // SPA fallback: client-side routes serve the app shell.
        let index = resolve_in(&root, "/index.html")?;
        let bytes = std::fs::read(&index).ok()?;
        Some((index, bytes, "/index.html".to_owned()))
    })
    .await
    .ok()
    .flatten();
    match result {
        Some((file, bytes, served)) => file_response(&file, bytes, &served, head),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// Where the packaged web UI lives, when `--web-ui` / `webUi` are not given:
/// `web` or `dist` next to the executable (or one level up, for
/// `bin/` + `share`-style layouts), if it has an `index.html`.
pub fn default_ui_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    [
        dir.join("web"),
        dir.join("dist"),
        dir.join("../share/burrata/web"),
    ]
    .into_iter()
    .find(|candidate| candidate.join("index.html").is_file())
}

/// Browser-openable base URLs for the listeners.
/// See [`Web::app_link`].
pub fn app_pairing_link(urls: &[String], code: &str, fingerprint: Option<&str>) -> String {
    let secure: Vec<&String> = urls
        .iter()
        .filter(|url| url.starts_with("https://") && !is_loopback_url(url))
        .collect();
    let chosen: Vec<&String> = if secure.is_empty() {
        urls.iter().filter(|url| is_loopback_url(url)).collect()
    } else {
        secure
    };
    let mut link = url::Url::parse("burrata://pair").expect("static url");
    {
        let mut query = link.query_pairs_mut();
        for url in chosen {
            query.append_pair("address", url);
        }
        query.append_pair("code", code);
        if let Some(fingerprint) = fingerprint {
            query.append_pair("fp", &format!("SHA256:{fingerprint}"));
        }
    }
    link.to_string()
}

fn is_loopback_url(url: &str) -> bool {
    url::Url::parse(url).ok().is_some_and(|parsed| {
        matches!(parsed.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
    })
}

pub fn advertised_urls(
    loopback: std::net::SocketAddr,
    network: Option<std::net::SocketAddr>,
    sans: &[String],
) -> Vec<String> {
    let mut urls = Vec::new();
    if let Some(network) = network {
        for san in sans {
            if matches!(san.as_str(), "localhost" | "127.0.0.1" | "::1") {
                continue;
            }
            let host = if san.contains(':') {
                format!("[{san}]")
            } else {
                san.clone()
            };
            urls.push(format!("https://{host}:{}", network.port()));
        }
        // Always offer the actual bound listener, even when no LAN name or
        // address was detected.
        if urls.is_empty() {
            let ip = network.ip();
            let host = if ip.is_unspecified() || ip.is_loopback() {
                if ip.is_ipv6() { "[::1]" } else { "127.0.0.1" }.to_string()
            } else if ip.is_ipv6() {
                format!("[{ip}]")
            } else {
                ip.to_string()
            };
            urls.push(format!("https://{host}:{}", network.port()));
        }
    }
    urls.push(format!("http://127.0.0.1:{}", loopback.port()));
    urls
}

#[cfg(test)]
mod tests {
    #[test]
    fn signed_probe_only_reveals_linked_playlist_to_management_clients() {
        let linked = json!({"id":"youtube:fixture-song","sourceMetadata":{
            "playbackOnly":true,
            "albumSongSource":{"linked":true,"id":"PLsynthetic-unlisted","title":"Synthetic playlist","owner":"Synthetic owner"}
        }});
        for (owner_diagnostics, guest, allowed) in [
            (true, false, true),
            (true, false, false),
            (false, true, false),
        ] {
            let mut answer = json!({"url":"/track?fixture","info":{}});
            add_stream_source_details(
                &mut answer,
                Some(linked.clone()),
                owner_diagnostics.then_some("album-tag"),
                guest,
                allowed,
            );
            let upload = &answer["info"]["unverified"];
            assert_eq!(
                upload["id"].as_str(),
                owner_diagnostics.then_some("youtube:fixture-song")
            );
            assert_eq!(
                upload["sourceMetadata"].get("albumSongSource").is_some(),
                allowed
            );
            assert_eq!(
                answer["url"].as_str().unwrap().contains("src=album-tag"),
                allowed
            );
        }
    }

    #[test]
    fn browsers_are_named_by_their_label_and_numbered_only_when_names_collide() {
        let dir = tempfile::tempdir().unwrap();
        let devices = TokenStore::open(dir.path()).unwrap();
        assert_eq!(
            owner_name(&devices, "Firefox on Android"),
            "Firefox on Android"
        );
        devices.create("Firefox on Android", Tier::Control).unwrap();
        assert_eq!(
            owner_name(&devices, "firefox on android"),
            "firefox on android (2)"
        );
        assert_eq!(
            owner_name(&devices, "Firefox on Android"),
            "Firefox on Android (2)"
        );
        assert_eq!(owner_name(&devices, "  "), "Browser");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn party_joins_from_one_address_are_limited() {
        burrata_engine::native_output::use_null_output_for_tests();
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::DaemonConfig::new(dir.path().to_owned());
        config.secrets_file = Some(dir.path().join("test-secrets"));
        let host = crate::start(config).await.unwrap();
        let client = reqwest::Client::new();
        let started: serde_json::Value = client
            .post(format!("http://{}/v1/call", host.addr))
            .bearer_auth(&host.tokens.full)
            .json(&serde_json::json!({"name":"party_start","arguments":{"autoStart":false}}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let code = started["structuredContent"]["result"]["link"]["code"]
            .as_str()
            .unwrap_or_else(|| panic!("{started}"))
            .to_owned();
        let remote = crate::remote_http::RemoteState::new(
            host.service.clone(),
            host.devices.clone(),
            crate::remote::RemotePolicy {
                remote_manage: false,
            },
            host.web.signer(),
        );
        // Another machine on the network, as a listener would report it.
        let app = party_router(host.web.clone(), remote)
            .layer(axum::Extension(PeerAddr("192.168.1.50".parse().unwrap())));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        for n in 0..=JOINS_PER_PEER {
            let response = client
                .post(format!("http://{address}/v1/web/pair"))
                .header("x-burrata-request", "1")
                .header("origin", format!("http://{address}"))
                .json(
                    &serde_json::json!({"code": code, "name": format!("Guest {n}"),
                    "client": format!("client-party-{n:08}")}),
                )
                .send()
                .await
                .unwrap();
            let expected = if n < JOINS_PER_PEER { 200 } else { 429 };
            assert_eq!(response.status().as_u16(), expected, "join {n}");
        }
        server.abort();
        host.shutdown().await;
    }

    struct Fake(Result<String, String>);
    #[async_trait::async_trait]
    impl crate::tailscale::TailnetIdentity for Fake {
        async fn same_user(&self, _: IpAddr) -> Result<String, String> {
            self.0.clone()
        }
    }

    #[tokio::test]
    async fn pairing_without_a_code_needs_https_the_tailnet_and_the_same_tailscale_user() {
        let mine: Arc<dyn crate::tailscale::TailnetIdentity> =
            Arc::new(Fake(Ok("me@x.com".into())));
        let other: Arc<dyn crate::tailscale::TailnetIdentity> = Arc::new(Fake(Err(
            "that device is signed in to another Tailscale account".into(),
        )));
        let tailnet: Option<IpAddr> = Some("100.74.67.100".parse().unwrap());
        // The same user, over HTTPS, from the tailnet: accepted.
        assert_eq!(
            tailnet_check(Some(&mine), true, false, tailnet)
                .await
                .as_deref(),
            Ok("me@x.com")
        );
        // Another Tailscale account: refused.
        assert!(tailnet_check(Some(&other), true, false, tailnet)
            .await
            .is_err());
        // Never from the local network, loopback or a public address, whatever Tailscale says.
        for ip in ["192.168.1.20", "127.0.0.1", "8.8.8.8", "100.63.0.1"] {
            let peer: Option<IpAddr> = Some(ip.parse().unwrap());
            assert!(
                tailnet_check(Some(&mine), true, false, peer).await.is_err(),
                "{ip}"
            );
        }
        assert!(tailnet_check(Some(&mine), true, false, None).await.is_err());
        // Never over plain HTTP or the party guest door, and not when the feature is off.
        assert!(tailnet_check(Some(&mine), false, false, tailnet)
            .await
            .is_err());
        assert!(tailnet_check(Some(&mine), true, true, tailnet)
            .await
            .is_err());
        assert!(tailnet_check(None, true, false, tailnet).await.is_err());
    }

    use super::*;

    #[test]
    fn app_pairing_link_lists_secure_addresses_code_and_fingerprint() {
        let urls = vec![
            "https://192.168.1.5:7878".to_owned(),
            "https://[fd00::5]:7878".to_owned(),
            "http://127.0.0.1:41000".to_owned(),
            "http://192.168.1.5:7879".to_owned(),
        ];
        let link = app_pairing_link(&urls, "ABCDEFGH", Some("AA:BB"));
        let parsed = url::Url::parse(&link).unwrap();
        assert_eq!(parsed.scheme(), "burrata");
        let pairs: Vec<(String, String)> = parsed
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert_eq!(
            pairs,
            vec![
                ("address".into(), "https://192.168.1.5:7878".into()),
                ("address".into(), "https://[fd00::5]:7878".into()),
                ("code".into(), "ABCDEFGH".into()),
                ("fp".into(), "SHA256:AA:BB".into()),
            ],
            "plain http and loopback addresses are left out when https ones exist"
        );
        // A same-machine daemon only has loopback addresses.
        let local = app_pairing_link(&["http://127.0.0.1:41000".to_owned()], "ABCDEFGH", None);
        assert!(local.contains("address=http%3A%2F%2F127.0.0.1%3A41000") && !local.contains("fp="));
    }

    #[test]
    fn pairing_links_pin_the_certificate_their_own_address_serves() {
        let dir = tempfile::tempdir().unwrap();
        let devices = Arc::new(TokenStore::open(dir.path()).unwrap());
        let web = Web::new(None, dir.path().to_owned(), devices, false);
        let identity = Arc::new(
            crate::tls::load_or_create(dir.path(), vec!["localhost".into(), "10.0.0.5".into()])
                .unwrap(),
        );
        let ca = crate::ca::load_or_create(dir.path()).unwrap();
        let issued = crate::ca::issue_server_cert(&ca, &["box.example.ts.net".to_owned()]).unwrap();
        identity
            .install_chain(
                vec!["box.example.ts.net".into()],
                &issued.chain_pem,
                &issued.key_pem,
            )
            .unwrap();
        web.set_fingerprint(identity.fingerprint.clone());
        web.set_identity(identity.clone());
        // The IP serves the pinned certificate; the name serves the chain's.
        let by_ip = web.served_fingerprint("https://10.0.0.5:8787").unwrap();
        let by_name = web
            .served_fingerprint("https://box.example.ts.net:8787")
            .unwrap();
        assert_eq!(by_ip, identity.fingerprint);
        assert_ne!(by_name, identity.fingerprint);
        assert_eq!(
            by_name,
            identity.served_fingerprint(Some("box.example.ts.net"))
        );
        // The app link keeps only addresses that serve the fingerprint it carries.
        web.set_urls(vec![
            "https://10.0.0.5:8787".into(),
            "https://box.example.ts.net:8787".into(),
        ]);
        let link = web.app_link("ABCDEFGH");
        assert!(link.contains("10.0.0.5") && !link.contains("box.example"));
        assert!(link.contains(&by_ip.replace(':', "%3A")) || link.contains(&by_ip));
    }

    #[test]
    fn pending_browser_setup_does_not_offer_a_native_ip_as_a_browser_url() {
        let dir = tempfile::tempdir().unwrap();
        let devices = Arc::new(TokenStore::open(dir.path()).unwrap());
        let web = Web::new(None, dir.path().to_owned(), devices, false);
        web.set_urls(vec!["https://192.168.1.3:8787".into()]);
        assert_eq!(web.browser_endpoint(), (None, true));
        web.set_setup(crate::chain::ChainStatus {
            state: "ready".into(),
            url: Some("https://share.example:8787".into()),
            ..Default::default()
        });
        assert_eq!(
            web.browser_endpoint(),
            (Some("https://share.example:8787".into()), false)
        );
        assert!(web.app_link("EXAMPLE").contains("192.168.1.3"));
    }

    #[test]
    fn lan_party_uses_its_own_endpoint_alongside_a_tailnet_browser() {
        let dir = tempfile::tempdir().unwrap();
        let devices = Arc::new(TokenStore::open(dir.path()).unwrap());
        let web = Web::new(None, dir.path().to_owned(), devices, false);
        let tailnet = "https://host.example.ts.net:8787";
        let lan = "http://192.168.1.3:8788";
        web.set_setup(crate::chain::ChainStatus {
            state: "ready".into(),
            kind: Some(crate::chain::Kind::Tailscale),
            url: Some(tailnet.into()),
            ..Default::default()
        });
        assert_eq!(web.party_endpoint(), (Some(tailnet.into()), false, false));
        web.set_plain_url(Some(lan.into()));
        assert_eq!(web.party_endpoint(), (Some(lan.into()), false, true));
        assert_eq!(web.primary_url().as_deref(), Some(tailnet));

        let trusted = "https://share.example:8787";
        web.set_setup(crate::chain::ChainStatus {
            state: "ready".into(),
            kind: Some(crate::chain::Kind::OwnDomain),
            url: Some(trusted.into()),
            ..Default::default()
        });
        assert_eq!(web.party_endpoint(), (Some(trusted.into()), false, false));
    }

    #[test]
    fn without_a_resolvable_name_the_browser_link_uses_the_lan_address() {
        let dir = tempfile::tempdir().unwrap();
        let devices = Arc::new(TokenStore::open(dir.path()).unwrap());
        let web = Web::new(None, dir.path().to_owned(), devices, false);
        web.set_urls(vec![
            "https://127.0.0.1:8787".into(),
            "https://192.168.1.3:8787".into(),
        ]);
        web.set_setup(crate::chain::ChainStatus {
            state: "unavailable".into(),
            ..Default::default()
        });
        assert_eq!(
            web.browser_endpoint(),
            (Some("https://192.168.1.3:8787".into()), false)
        );
        assert_eq!(
            web.primary_url().as_deref(),
            Some("https://192.168.1.3:8787")
        );
    }

    #[test]
    fn saved_guest_admission_cannot_outlive_its_original_deadline() {
        let now = Instant::now();
        let saved = SavedGuestEntry {
            expires_at: Some(100),
            code: None,
        };
        let entry = GuestEntry::restore(saved.clone(), now, 99).unwrap();
        assert!(entry.is_open(now));
        assert!(!entry.is_open(now + Duration::from_secs(1)));
        assert!(GuestEntry::restore(saved, now, 100).is_none());
    }

    #[test]
    fn a_guest_without_a_saved_policy_gets_what_the_settings_page_shows() {
        let dir = tempfile::tempdir().unwrap();
        let devices = Arc::new(TokenStore::open(dir.path()).unwrap());
        let web = Web::new(None, dir.path().to_owned(), devices.clone(), false);
        let (guest, _, _) = web.mint_session(Role::Guest, "Ann").unwrap();
        assert_eq!(
            devices.guest_permissions(&guest.id),
            Some(crate::guest_access::GuestPermissions::new_guest_default())
        );
    }

    #[test]
    fn lan_guest_sessions_are_transport_bound_reusable_and_keep_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let devices = Arc::new(TokenStore::open(dir.path()).unwrap());
        let policy = crate::guest_access::GuestPermissions {
            duration: crate::guest_access::GuestDuration::OneHour,
            require_code: true,
            ..Default::default()
        };
        devices
            .set_guest_sharing(Some(policy.clone()), None, None, false)
            .unwrap();
        let web = Web::new(None, dir.path().to_owned(), devices.clone(), false);

        // Ordinary guest links on the LAN guest listener mint reusable,
        // transport-bound sessions that start with the host's guest policy.
        let (first, token1, max_age) = web.mint_session_for(Role::Guest, "Ann", true).unwrap();
        let (second, token2, _) = web.mint_session_for(Role::Guest, "Bo", true).unwrap();
        assert_ne!(token1, token2);
        assert_eq!(max_age, 3600);
        for device in [&first, &second] {
            assert!(device.is_lan_guest(), "{}", device.name);
            assert!(device.is_guest() && !device.is_party_guest());
            assert_eq!(role_of(device), Role::Guest);
        }
        let stored = devices
            .list()
            .unwrap()
            .into_iter()
            .find(|info| info.id == first.id)
            .unwrap();
        assert_eq!(stored.guest_permissions, Some(policy.mapped()));

        // A guest entry session is cut to the remaining admission deadline.
        let (entry, _, entry_age) = web
            .mint_at_tier(
                Role::Guest,
                "Entry",
                Tier::Read,
                true,
                Some(Duration::from_secs(120)),
                true,
            )
            .unwrap();
        assert!(entry.is_lan_guest());
        assert!((1..=120).contains(&entry_age));

        // Sessions minted on another transport, Party sessions and paired
        // devices are not ordinary LAN guest sessions.
        let (_, https_token, _) = web.mint_session(Role::Guest, "Https").unwrap();
        let (_, party_token, _) = web.mint_session_for(Role::Party, "", true).unwrap();
        let (_, owner_token, _) = web.mint_session(Role::Owner, "Browser").unwrap();
        assert!(devices.authenticate(&token1).is_none());
        assert_eq!(
            devices
                .authenticate_lan_guest(&token1)
                .map(|device| device.id),
            Some(first.id.clone())
        );
        assert!(devices.authenticate_lan_guest(&https_token).is_none());
        assert!(devices.authenticate_lan_guest(&owner_token).is_none());
        assert!(devices
            .authenticate_lan_guest(&party_token)
            .unwrap()
            .is_party_guest());
        assert!(devices
            .give_lasting_access(&first.id, "Lasting", true)
            .is_err());

        // Only the LAN guest listener redeems ordinary reusable guest codes
        // and party codes; owner codes are neither redeemable nor consumed.
        let invites = Invitations::default();
        let now = Instant::now();
        let (guest_code, _) = invites.issue_at(Role::Guest, Duration::from_secs(600), true, now);
        for _ in 0..2 {
            assert_eq!(
                invites.redeem_budget(
                    Budget::Plain,
                    None,
                    &guest_code,
                    now,
                    pair_allowed_roles(Listener::LanGuest),
                ),
                Ok(Role::Guest)
            );
        }
        assert!(matches!(
            invites.redeem_budget(
                Budget::Plain,
                None,
                &guest_code,
                now,
                pair_allowed_roles(Listener::PartyOnly),
            ),
            Err(RedeemError::Invalid)
        ));
        let (party_code, _) = invites.issue_at(Role::Party, Duration::from_secs(600), true, now);
        assert_eq!(
            invites.redeem_budget(
                Budget::Plain,
                None,
                &party_code,
                now,
                pair_allowed_roles(Listener::LanGuest),
            ),
            Ok(Role::Party)
        );
        let (owner_code, _) = invites.issue_at(Role::Owner, DEFAULT_PAIR_TTL, false, now);
        assert!(matches!(
            invites.redeem_budget(
                Budget::Plain,
                None,
                &owner_code,
                now,
                pair_allowed_roles(Listener::LanGuest),
            ),
            Err(RedeemError::Invalid)
        ));
        assert_eq!(
            invites.redeem_budget(
                Budget::Owner,
                None,
                &owner_code,
                now,
                pair_allowed_roles(Listener::Standard),
            ),
            Ok(Role::Owner)
        );
    }

    #[test]
    fn codes_are_single_use_expire_and_lock() {
        let invites = Invitations::default();
        let now = Instant::now();
        let (code, _) = invites.issue_at(Role::Owner, DEFAULT_PAIR_TTL, false, now);
        assert_eq!(code.len(), CODE_LEN);
        // Owner pairing codes are numbers only.
        assert!(code.bytes().all(|b| b.is_ascii_digit()));
        // Typed with a space or dash still works, once.
        let typed = format!("{} {}", &code[..4], &code[4..]);
        assert_eq!(invites.redeem_at(&typed, now), Ok(Role::Owner));
        assert_eq!(invites.redeem_at(&code, now), Err(RedeemError::Invalid));
        // TTL.
        let (code, _) = invites.issue_at(Role::Owner, DEFAULT_PAIR_TTL, false, now);
        let late = now + DEFAULT_PAIR_TTL + Duration::from_secs(1);
        assert_eq!(invites.redeem_at(&code, late), Err(RedeemError::Invalid));
        // Guest codes are reusable until they expire.
        // Revoking the previous owner code on re-issue (as the handler does).
        let (first, _) = invites.issue_at(Role::Owner, DEFAULT_PAIR_TTL, false, now);
        invites.revoke_role(Role::Owner);
        let (second, _) = invites.issue_at(Role::Owner, DEFAULT_PAIR_TTL, false, now);
        assert_eq!(invites.redeem_at(&first, now), Err(RedeemError::Invalid));
        assert_eq!(invites.redeem_at(&second, now), Ok(Role::Owner));
        let (guest, _) = invites.issue_at(Role::Guest, Duration::from_secs(600), true, now);
        assert_eq!(invites.redeem_at(&guest, now), Ok(Role::Guest));
        assert_eq!(invites.redeem_at(&guest, now), Ok(Role::Guest));
        // Guessing locks the endpoint, even for the right code.
        for _ in 0..MAX_FAILURES {
            let _ = invites.redeem_at("WRONGCDE", now);
        }
        assert_eq!(invites.redeem_at(&guest, now), Err(RedeemError::Locked));
        let after = now + LOCKOUT + Duration::from_secs(1);
        assert_eq!(invites.redeem_at(&guest, after), Ok(Role::Guest));
    }

    #[test]
    fn numeric_codes_are_uniform_digits_and_lock_out_guessing() {
        // Bytes 250..=255 are rejected so every digit is equally likely.
        let mut bytes = vec![255u8, 250, 249, 0, 1, 2, 3, 4, 5, 6, 7].into_iter();
        assert_eq!(
            numeric_code_from_bytes(|| bytes.next().unwrap()),
            "90123456"
        );
        let invites = Invitations::default();
        let now = Instant::now();
        let (code, _) = invites.issue_at(Role::Owner, DEFAULT_PAIR_TTL, false, now);
        assert_eq!(code.len(), 8);
        assert_eq!(display_code(&code).len(), 9);
        assert!(display_code(&code).contains(' '));
        // Guessing from several peers: one peer locks itself after 8 wrong
        // codes; the whole server locks (even for the right code) after 64.
        let peer = |n: u8| Some(IpAddr::from([192, 168, 1, n]));
        let wrong = if code == "00000000" {
            "11111111"
        } else {
            "00000000"
        };
        for _ in 0..MAX_FAILURES {
            let _ = invites.redeem_from(peer(1), wrong, now);
        }
        assert_eq!(
            invites.redeem_from(peer(1), &code, now),
            Err(RedeemError::Locked)
        );
        for n in 2..=9u8 {
            for _ in 0..MAX_FAILURES - 1 {
                let _ = invites.redeem_from(peer(n), wrong, now);
            }
        }
        assert_eq!(
            invites.redeem_from(peer(50), &code, now),
            Err(RedeemError::Locked)
        );
        let after = now + LOCKOUT + Duration::from_secs(1);
        assert_eq!(invites.redeem_from(peer(50), &code, after), Ok(Role::Owner));
        // A listener that mints only party sessions never consumes an owner code.
        let (owner, _) = invites.issue_at(Role::Owner, DEFAULT_PAIR_TTL, false, after);
        assert_eq!(
            invites.redeem_scoped(peer(60), &owner, after, Some(&[Role::Party])),
            Err(RedeemError::Invalid)
        );
        assert_eq!(
            invites.redeem_from(peer(60), &owner, after),
            Ok(Role::Owner)
        );
    }

    #[test]
    fn a_flood_on_one_budget_never_locks_another() {
        let invites = Invitations::default();
        let now = Instant::now();
        let peer = |n: u8| Some(IpAddr::from([192, 168, 1, n]));
        // 64 wrong codes from eight peers on the plain-listener budget lock it ...
        for n in 1..=8u8 {
            for _ in 0..MAX_FAILURES {
                let _ = invites.redeem_budget(Budget::Plain, peer(n), "00000000", now, None);
            }
        }
        assert_eq!(
            invites.redeem_budget(Budget::Plain, peer(99), "00000000", now, None),
            Err(RedeemError::Locked)
        );
        assert!(invites.retry_after(Budget::Plain, peer(99), now) >= 59);
        // ... but owner pairing and HTTPS joins, even from the same peers, are open.
        for budget in [Budget::Owner, Budget::Web] {
            assert_eq!(invites.retry_after(budget, peer(1), now), 0);
            let (code, _) = invites.issue_at(Role::Owner, DEFAULT_PAIR_TTL, false, now);
            assert_eq!(
                invites.redeem_budget(budget, peer(1), &code, now, None),
                Ok(Role::Owner),
                "{budget:?}"
            );
        }
        // A locked peer is told how long to wait; the code is not consumed.
        let (code, _) = invites.issue_at(Role::Owner, DEFAULT_PAIR_TTL, false, now);
        for _ in 0..MAX_FAILURES {
            let _ = invites.redeem_budget(Budget::Web, peer(5), "11111111", now, None);
        }
        assert_eq!(
            invites.redeem_budget(Budget::Web, peer(5), &code, now, None),
            Err(RedeemError::Locked)
        );
        assert_eq!(invites.retry_after(Budget::Web, peer(5), now), 60);
        assert_eq!(
            invites.retry_after(Budget::Web, peer(5), now + Duration::from_secs(45)),
            15
        );
        assert_eq!(invites.retry_after(Budget::Web, peer(6), now), 0);
        let after = now + LOCKOUT + Duration::from_secs(1);
        assert_eq!(
            invites.redeem_budget(Budget::Web, peer(5), &code, after, None),
            Ok(Role::Owner)
        );
    }

    #[test]
    fn concurrent_redemptions_of_one_code_have_a_single_winner() {
        let invites = Arc::new(Invitations::default());
        let now = Instant::now();
        let (code, _) = invites.issue_at(Role::Owner, DEFAULT_PAIR_TTL, false, now);
        let barrier = Arc::new(std::sync::Barrier::new(16));
        let handles: Vec<_> = (0..16u8)
            .map(|n| {
                let (invites, code, barrier) = (invites.clone(), code.clone(), barrier.clone());
                std::thread::spawn(move || {
                    barrier.wait();
                    invites.redeem_budget(
                        Budget::Owner,
                        Some(IpAddr::from([10, 0, 0, n])),
                        &code,
                        now,
                        None,
                    )
                })
            })
            .collect();
        let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        assert_eq!(results.iter().filter(|r| **r == Ok(Role::Owner)).count(), 1);
        assert_eq!(
            results
                .iter()
                .filter(|r| **r == Err(RedeemError::Invalid))
                .count(),
            15
        );
    }

    #[test]
    fn code_sampling_rejects_the_biased_tail_and_uses_every_byte() {
        // 31 symbols: bytes 0..=247 are used, 248..=255 are rejected.
        let mut bytes = vec![255u8, 248, 247, 0, 31, 62, 1, 2, 3, 4].into_iter();
        let code = code_from_bytes(|| bytes.next().unwrap());
        assert_eq!(code.len(), CODE_LEN);
        let at = |i: usize| CODE_ALPHABET[i] as char;
        assert_eq!(
            code,
            [
                at(247 % 31),
                at(0),
                at(0),
                at(0),
                at(1),
                at(2),
                at(3),
                at(4)
            ]
            .iter()
            .collect::<String>()
        );
    }

    #[test]
    fn cookie_parsing_and_origin_rule() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            "a=b; burrata_session=brt_x_y; c=d".parse().unwrap(),
        );
        assert_eq!(session_cookie(&headers).as_deref(), Some("brt_x_y"));
        assert!(same_origin(&headers));
        headers.insert(header::HOST, "nas.lan:8787".parse().unwrap());
        headers.insert(header::ORIGIN, "https://nas.lan:8787".parse().unwrap());
        assert!(same_origin(&headers));
        headers.insert(header::ORIGIN, "https://evil.test".parse().unwrap());
        assert!(!same_origin(&headers));
    }

    #[test]
    fn static_paths_cannot_escape_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("dist");
        std::fs::create_dir_all(root.join("assets")).unwrap();
        std::fs::write(root.join("index.html"), "x").unwrap();
        std::fs::write(dir.path().join("secret.txt"), "s").unwrap();
        assert!(resolve_in(&root, "/index.html").is_some());
        assert!(resolve_in(&root, "/../secret.txt").is_none());
        assert!(resolve_in(&root, "/assets/../../secret.txt").is_none());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.path().join("secret.txt"), root.join("link.txt"))
                .unwrap();
            assert!(resolve_in(&root, "/link.txt").is_none());
        }
    }
}

/// The first https address that is not loopback, else the first address.
fn lan_first(urls: Vec<String>) -> Option<String> {
    urls.iter()
        .find(|url| {
            !url.contains("://127.") && !url.contains("://localhost") && !url.contains("://[::1]")
        })
        .or_else(|| urls.first())
        .cloned()
}

// Only issue a beat ticket to a caller allowed to use the control command. A
// listening guest's ticket carries the check that its switches still stand.
fn beat_device(
    state: &WebState,
    headers: &HeaderMap,
) -> Option<(String, Option<crate::stream::web_beats::Guard>)> {
    if state
        .loopback
        .as_ref()
        .is_some_and(|t| auth::authorized(headers, &t.full, false))
    {
        return Some((crate::stream::LOOPBACK_DEVICE.into(), None));
    }
    let device = session_device(state, headers)?;
    if crate::stream::web_beats::allowed(&device) {
        return Some((device.id, None));
    }
    if !device.is_guest() {
        return None;
    }
    let party = device
        .is_party_guest()
        .then(|| Arc::downgrade(state.remote.service()));
    let devices = state.web.devices.clone();
    let id = device.id.clone();
    let revision = devices.transfer_revision(&id)?;
    // Any change to this guest (switches, shared scope, revocation) ends the ticket.
    let guard: crate::stream::web_beats::Guard = Arc::new(move || {
        devices.transfer_revision(&id) == Some(revision)
            && match &party {
                Some(service) => service
                    .upgrade()
                    .is_some_and(|s| s.party.beats_allowed(&id)),
                None => devices
                    .listening_guest_permissions(&id)
                    .flatten()
                    .is_some_and(|p| p.beats),
            }
    });
    guard().then_some((device.id, Some(guard)))
}

/// The check made for playing a shared song, for the host's saved beats of it.
fn shared_check(
    state: &WebState,
    guest: String,
    track_id: String,
) -> crate::stream::web_beats::Shared {
    let devices = state.web.devices.clone();
    let service = Arc::downgrade(state.remote.service());
    Arc::new(move || {
        let (devices, service) = (devices.clone(), service.clone());
        let (guest, track_id) = (guest.clone(), track_id.clone());
        Box::pin(async move {
            let Some(service) = service.upgrade() else {
                return false;
            };
            let Some(perms) = devices.listening_guest_permissions(&guest).flatten() else {
                return false;
            };
            crate::stream::guest_has_shared_listing(&service.ctx, &perms, &track_id).await
        })
    })
}

#[cfg(test)]
mod guest_limit_tests {
    use super::*;

    #[test]
    fn a_party_behind_one_address_fits_and_a_flood_does_not() {
        let invites = Invitations::default();
        let peer = Some("192.168.1.9".parse().unwrap());
        let now = Instant::now();
        assert!((0..JOINS_PER_PEER).all(|_| invites.admit_join(peer, now)));
        assert!(!invites.admit_join(peer, now));
        assert!(invites.admit_join(Some("192.168.1.10".parse().unwrap()), now));
        assert!(invites.admit_join(None, now));
        assert!(invites.admit_join(peer, now + JOIN_WINDOW));
    }
}
