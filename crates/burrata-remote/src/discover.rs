//! Finding the Burrata that is showing a numeric pairing code, on the local
//! network, so typing the number is enough (no address, no link).
//!
//! The number is the password of a SPAKE2 exchange (Ed25519 group, the
//! RustCrypto `spake2` crate), carried by two small UDP datagrams (see
//! `docs/specs/pairing-discovery.md`):
//!
//! - probe, from the device that typed the code: `"BPR2" | A(33)`;
//! - reply, from a host that is offering a code:
//!   `"BPA2" | B(33) | port(2, big endian) | fingerprint(32) | mac(32)`
//!   where `mac = HMAC-SHA-256(K, label | A | B | port | fingerprint)` and `K`
//!   is the shared key the exchange derives from the code.
//!
//! A device that only listens learns nothing about the code (an eight-digit
//! number cannot be tested offline against what it sees). A device that
//! answers or probes actively gets one guess per exchange, and hosts count
//! exchanges ([`ProbeBudget`]). The client trusts the certificate fingerprint
//! in a reply only when its MAC verifies under `K`, i.e. when the host knows
//! the code; the caller then pins exactly that certificate. The code itself
//! still goes only over that pinned HTTPS connection, is single use,
//! expires, and is rate limited by the host.
use crate::pin::Fingerprint;
use hmac::{Hmac, Mac};
use rand_core::{CryptoRng, RngCore};
use serde::Serialize;
use spake2::{Ed25519Group, Identity, Password, Spake2};
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

type HmacSha256 = Hmac<sha2::Sha256>;

/// The UDP port a host listens on while it offers a pairing code.
pub const DISCOVERY_PORT: u16 = 47870;
/// Probes are also sent to this multicast group (some networks drop broadcast).
pub const MULTICAST_GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 71, 87);
/// How long a typed code is searched for.
pub const FIND_TIMEOUT: Duration = Duration::from_millis(3000);

const PROBE_MAGIC: &[u8; 4] = b"BPR2";
const REPLY_MAGIC: &[u8; 4] = b"BPA2";
/// A SPAKE2 message on the Ed25519 group: one side byte and a 32-byte point.
const PAKE_LEN: usize = 33;
const PROBE_LEN: usize = 4 + PAKE_LEN;
const REPLY_LEN: usize = 4 + PAKE_LEN + 2 + 32 + 32;
// Finding an already paired device again after its address changed. The probe names the
// certificate only as a hash salted with a fresh nonce, so a device stays silent to anyone
// who does not already know its certificate. A reply is a hint and proves nothing: the
// caller must still connect with the pinned certificate before it sends any credential.
const LOCATE_MAGIC: &[u8; 4] = b"BPL1";
const LOCATED_MAGIC: &[u8; 4] = b"BPF1";
const NONCE_LEN: usize = 16;
const LOCATE_LEN: usize = 4 + NONCE_LEN + 32;
const LOCATED_LEN: usize = 4 + 2 + 32;
/// How long the replies to one locate probe are collected.
pub const LOCATE_TIMEOUT: Duration = Duration::from_millis(2000);
/// Addresses one locate returns at most.
pub const LOCATE_MAX: usize = 4;
const ID_CLIENT: &[u8] = b"burrata/pair/client/v2";
const ID_HOST: &[u8] = b"burrata/pair/host/v2";
const CONFIRM_LABEL: &[u8] = b"burrata/pair/confirm/v2\0";
/// Distinct exchanges one source may start per window.
const PER_SOURCE: usize = 8;
/// Distinct exchanges all sources together may start per window.
const GLOBAL: usize = 40;
const WINDOW: Duration = Duration::from_secs(60);
/// The same probe repeated within this long is one exchange (the client resends it).
const REPEAT: Duration = Duration::from_secs(30);
const MAX_TRACKED: usize = 512;

/// A numeric code reduced to digits; discovery only serves the eight-digit
/// owner codes.
pub fn digits_only(code: &str) -> Result<String, String> {
    let digits: String = code
        .chars()
        .filter(|c| !matches!(c, '-' | ' ' | '\t'))
        .collect();
    if digits.len() == 8 && digits.chars().all(|c| c.is_ascii_digit()) {
        Ok(digits)
    } else {
        Err("a pairing code is 8 digits (for example 1234 5678)".into())
    }
}

/// A random source that replays one fixed seed, so the client can rebuild the
/// state of the exchange it started (the exchange consumes its state).
struct SeedRng {
    seed: [u8; 64],
    at: usize,
}

impl RngCore for SeedRng {
    fn next_u32(&mut self) -> u32 {
        let mut bytes = [0u8; 4];
        self.fill_bytes(&mut bytes);
        u32::from_le_bytes(bytes)
    }
    fn next_u64(&mut self) -> u64 {
        let mut bytes = [0u8; 8];
        self.fill_bytes(&mut bytes);
        u64::from_le_bytes(bytes)
    }
    fn fill_bytes(&mut self, dest: &mut [u8]) {
        for byte in dest {
            *byte = self.seed[self.at % self.seed.len()];
            self.at += 1;
        }
    }
    fn try_fill_bytes(&mut self, dest: &mut [u8]) -> Result<(), rand_core::Error> {
        self.fill_bytes(dest);
        Ok(())
    }
}
impl CryptoRng for SeedRng {}

fn random_seed() -> [u8; 64] {
    let mut seed = [0u8; 64];
    for chunk in seed.chunks_mut(16) {
        chunk.copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    seed
}

/// The client's side of the exchange for `digits` and `seed`: its state and
/// the message `A` that goes in the probe. The same inputs give the same pair.
fn client_start(digits: &str, seed: [u8; 64]) -> (Spake2<Ed25519Group>, Vec<u8>) {
    Spake2::<Ed25519Group>::start_a_with_rng(
        &Password::new(digits.as_bytes()),
        &Identity::new(ID_CLIENT),
        &Identity::new(ID_HOST),
        SeedRng { seed, at: 0 },
    )
}

fn confirmation(
    key: &[u8],
    a: &[u8],
    b: &[u8],
    port: u16,
    fingerprint: &Fingerprint,
) -> HmacSha256 {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(key).expect("any key length");
    mac.update(CONFIRM_LABEL);
    mac.update(a);
    mac.update(b);
    mac.update(&port.to_be_bytes());
    mac.update(&fingerprint.0);
    mac
}

pub fn probe_packet(a: &[u8]) -> Vec<u8> {
    let mut packet = Vec::with_capacity(PROBE_LEN);
    packet.extend_from_slice(PROBE_MAGIC);
    packet.extend_from_slice(a);
    packet
}

/// The message `A` of a well-formed probe.
pub fn parse_probe(packet: &[u8]) -> Option<&[u8]> {
    (packet.len() == PROBE_LEN && &packet[..4] == PROBE_MAGIC).then(|| &packet[4..])
}

/// The host's side: one reply per outstanding code (normally one), each from
/// its own exchange with the probe's message. A device that does not know the
/// code cannot read anything out of a reply.
pub fn answer(
    packet: &[u8],
    codes: &[String],
    port: u16,
    fingerprint: &Fingerprint,
) -> Vec<Vec<u8>> {
    let Some(a) = parse_probe(packet) else {
        return Vec::new();
    };
    codes
        .iter()
        .filter_map(|code| {
            let digits = digits_only(code).ok()?;
            let (state, b) = Spake2::<Ed25519Group>::start_b(
                &Password::new(digits.as_bytes()),
                &Identity::new(ID_CLIENT),
                &Identity::new(ID_HOST),
            );
            let key = state.finish(a).ok()?;
            let mac = confirmation(&key, a, &b, port, fingerprint)
                .finalize()
                .into_bytes();
            let mut reply = Vec::with_capacity(REPLY_LEN);
            reply.extend_from_slice(REPLY_MAGIC);
            reply.extend_from_slice(&b);
            reply.extend_from_slice(&port.to_be_bytes());
            reply.extend_from_slice(&fingerprint.0);
            reply.extend_from_slice(&mac);
            Some(reply)
        })
        .collect()
}

/// The client's side: the port and certificate fingerprint of a reply whose
/// confirmation verifies under the key derived from `digits` for the probe it
/// answers (`seed` rebuilds that probe's exchange).
pub fn verify_reply(packet: &[u8], digits: &str, seed: [u8; 64]) -> Option<(u16, Fingerprint)> {
    if packet.len() != REPLY_LEN || &packet[..4] != REPLY_MAGIC {
        return None;
    }
    let b = &packet[4..4 + PAKE_LEN];
    let port = u16::from_be_bytes([packet[4 + PAKE_LEN], packet[5 + PAKE_LEN]]);
    let mut fp = [0u8; 32];
    fp.copy_from_slice(&packet[6 + PAKE_LEN..6 + PAKE_LEN + 32]);
    let fingerprint = Fingerprint(fp);
    let mac = &packet[6 + PAKE_LEN + 32..];
    let (state, a) = client_start(digits, seed);
    let key = state.finish(b).ok()?;
    confirmation(&key, &a, b, port, &fingerprint)
        .verify_slice(mac)
        .ok()?;
    (port != 0).then_some((port, fingerprint))
}

fn locate_tag(label: &[u8], nonce: &[u8], fingerprint: &Fingerprint, port: u16) -> [u8; 32] {
    use sha2::Digest;
    let mut hash = sha2::Sha256::new();
    hash.update(label);
    hash.update(nonce);
    hash.update(fingerprint.0);
    hash.update(port.to_be_bytes());
    hash.finalize().into()
}

fn locate_packet(nonce: &[u8; NONCE_LEN], fingerprint: &Fingerprint) -> Vec<u8> {
    let tag = locate_tag(b"burrata/locate/probe\0", nonce, fingerprint, 0);
    [&LOCATE_MAGIC[..], nonce, &tag].concat()
}

/// The host's side: a reply only to a probe that names this host's own certificate.
fn answer_locate(packet: &[u8], port: u16, fingerprint: &Fingerprint) -> Option<Vec<u8>> {
    if packet.len() != LOCATE_LEN || &packet[..4] != LOCATE_MAGIC {
        return None;
    }
    let nonce = &packet[4..4 + NONCE_LEN];
    if packet[4 + NONCE_LEN..] != locate_tag(b"burrata/locate/probe\0", nonce, fingerprint, 0) {
        return None;
    }
    let tag = locate_tag(b"burrata/locate/reply\0", nonce, fingerprint, port);
    Some([&LOCATED_MAGIC[..], &port.to_be_bytes(), &tag].concat())
}

/// Only devices on a private network (or this machine, or a tailnet) are answered.
fn nearby(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || (ip.octets()[0] == 100 && (64..128).contains(&ip.octets()[1]))
        }
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local(),
    }
}

/// Where the host with this certificate may be now: at most [`LOCATE_MAX`] addresses, none
/// of them verified. One probe, repeated once. Blocking; call from a worker thread.
pub fn locate_at(
    fingerprint: &Fingerprint,
    targets: &[SocketAddr],
    timeout: Duration,
) -> Vec<SocketAddr> {
    let mut nonce = [0u8; NONCE_LEN];
    nonce.copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    let packet = locate_packet(&nonce, fingerprint);
    let mut found: Vec<SocketAddr> = Vec::new();
    let Ok(socket) = UdpSocket::bind("0.0.0.0:0") else {
        return found;
    };
    let _ = socket.set_broadcast(true);
    let send = || {
        for target in targets {
            let _ = socket.send_to(&packet, target);
        }
    };
    send();
    let started = Instant::now();
    let mut resent = false;
    let mut buffer = [0u8; 64];
    while found.len() < LOCATE_MAX {
        let elapsed = started.elapsed();
        if elapsed >= timeout {
            break;
        }
        if !resent && elapsed >= timeout / 2 {
            if !found.is_empty() {
                break;
            }
            send();
            resent = true;
        }
        let wait = (timeout - elapsed).min(Duration::from_millis(100));
        if socket
            .set_read_timeout(Some(wait.max(Duration::from_millis(1))))
            .is_err()
        {
            break;
        }
        // A timeout, or an unreachable target's error, only ends this wait.
        let Ok((length, from)) = socket.recv_from(&mut buffer) else {
            continue;
        };
        if length != LOCATED_LEN || &buffer[..4] != LOCATED_MAGIC {
            continue;
        }
        let port = u16::from_be_bytes([buffer[4], buffer[5]]);
        let tag = locate_tag(b"burrata/locate/reply\0", &nonce, fingerprint, port);
        let address = SocketAddr::new(from.ip(), port);
        if port != 0 && buffer[6..length] == tag && !found.contains(&address) {
            found.push(address);
        }
    }
    found
}

/// [`locate_at`] on the local network only, off the async runtime.
pub async fn locate(fingerprint: Fingerprint, targets: Option<Vec<SocketAddr>>) -> Vec<SocketAddr> {
    tokio::task::spawn_blocking(move || {
        let targets = targets.unwrap_or_else(default_targets);
        locate_at(&fingerprint, &targets, LOCATE_TIMEOUT)
    })
    .await
    .unwrap_or_default()
}

/// A host found for a typed code: where it is and the certificate to pin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    /// `https://ip:port`
    pub address: String,
    pub fingerprint: Fingerprint,
}

/// Where probes go: the local broadcast, the multicast group, the subnet's
/// broadcast address and this machine (a second Burrata on the same computer).
pub fn default_targets() -> Vec<SocketAddr> {
    let port = DISCOVERY_PORT;
    let mut targets = vec![
        SocketAddr::from((Ipv4Addr::BROADCAST, port)),
        SocketAddr::from((MULTICAST_GROUP, port)),
        SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
    ];
    // The address this machine uses to reach the network (nothing is sent).
    if let Ok(probe) = UdpSocket::bind("0.0.0.0:0") {
        if probe.connect("192.0.2.1:9").is_ok() {
            if let Ok(SocketAddr::V4(local)) = probe.local_addr() {
                let [a, b, c, _] = local.ip().octets();
                targets.push(SocketAddr::from((Ipv4Addr::new(a, b, c, 255), port)));
            }
        }
    }
    targets
}

/// IPv4 addresses of this machine's Tailscale peers (`tailscale status --json`), so a server that is
/// reachable only over a tailnet is searched too. Empty when Tailscale is absent or slow.
pub fn tailnet_peers() -> Vec<Ipv4Addr> {
    let mut child = match std::process::Command::new("tailscale")
        .args(["status", "--json"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return Vec::new(),
    };
    let deadline = Instant::now() + Duration::from_millis(1500);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Vec::new();
            }
        }
    }
    let mut text = String::new();
    if let Some(mut out) = child.stdout.take() {
        let _ = std::io::Read::read_to_string(&mut out, &mut text);
    }
    parse_tailnet_peers(&text)
}

/// The IPv4 `TailscaleIPs` of every peer in `tailscale status --json` output.
pub fn parse_tailnet_peers(json: &str) -> Vec<Ipv4Addr> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    if let Some(peers) = value.get("Peer").and_then(|p| p.as_object()) {
        for peer in peers.values() {
            for ip in peer
                .get("TailscaleIPs")
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
            {
                if let Some(Ok(v4)) = ip.as_str().map(str::parse::<Ipv4Addr>) {
                    found.push(v4);
                }
            }
        }
    }
    found
}

/// Servers that answered before (this run), tried first by unicast.
static SEEN: std::sync::Mutex<Vec<IpAddr>> = std::sync::Mutex::new(Vec::new());

/// Targets for a search beyond the local network: tailnet peers, previously seen servers and any
/// extra hosts the caller knows (for example a linked server's address).
pub fn extended_targets(extra_hosts: &[IpAddr]) -> Vec<SocketAddr> {
    let mut targets = default_targets();
    let mut hosts: Vec<IpAddr> = SEEN.lock().map(|seen| seen.clone()).unwrap_or_default();
    hosts.extend(extra_hosts.iter().copied());
    hosts.extend(tailnet_peers().into_iter().map(IpAddr::V4));
    for host in hosts {
        let target = SocketAddr::new(host, DISCOVERY_PORT);
        if !targets.contains(&target) {
            targets.push(target);
        }
    }
    targets
}

/// Look for the host offering `code`. Blocking; call from a worker thread.
pub fn find_at(code: &str, targets: &[SocketAddr], timeout: Duration) -> Result<Found, String> {
    let digits = digits_only(code)?;
    let seed = random_seed();
    let (_, a) = client_start(&digits, seed);
    let packet = probe_packet(&a);
    let socket = UdpSocket::bind("0.0.0.0:0")
        .map_err(|error| format!("cannot search the network: {error}"))?;
    let _ = socket.set_broadcast(true);
    let mut sent = false;
    for target in targets {
        sent |= socket.send_to(&packet, target).is_ok();
    }
    if !sent {
        return Err("cannot search the network (no connection?)".into());
    }
    let deadline = Instant::now() + timeout;
    let mut buffer = [0u8; 256];
    let mut resend = Instant::now() + Duration::from_millis(900);
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err("No device on this network or tailnet is showing that code. Check the number, or paste the other device's link.".into());
        }
        // Broadcasts are not guaranteed: send the same probe again once or twice.
        if now >= resend {
            for target in targets {
                let _ = socket.send_to(&packet, target);
            }
            resend = now + Duration::from_millis(900);
        }
        let wait = (deadline - now).min(Duration::from_millis(300));
        socket
            .set_read_timeout(Some(wait.max(Duration::from_millis(1))))
            .map_err(|error| error.to_string())?;
        match socket.recv_from(&mut buffer) {
            Ok((length, from)) => {
                if let Some((port, fingerprint)) = verify_reply(&buffer[..length], &digits, seed) {
                    let host = match from.ip() {
                        IpAddr::V4(ip) => ip.to_string(),
                        IpAddr::V6(ip) => format!("[{ip}]"),
                    };
                    if let Ok(mut seen) = SEEN.lock() {
                        if !seen.contains(&from.ip()) {
                            seen.push(from.ip());
                        }
                    }
                    return Ok(Found {
                        address: format!("https://{host}:{port}"),
                        fingerprint,
                    });
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(error) => return Err(format!("cannot search the network: {error}")),
        }
    }
}

/// [`find_at`] on the default targets, off the async runtime.
pub async fn find(code: String) -> Result<Found, String> {
    find_with_hosts(code, Vec::new()).await
}

/// [`find`] that also asks tailnet peers, previously seen servers and `hosts` directly.
pub async fn find_with_hosts(code: String, hosts: Vec<IpAddr>) -> Result<Found, String> {
    tokio::task::spawn_blocking(move || find_at(&code, &extended_targets(&hosts), FIND_TIMEOUT))
        .await
        .map_err(|error| error.to_string())?
}

/// What a host is offering right now.
pub struct Offer {
    /// The owner codes that can still be redeemed (often none: the host then only answers
    /// devices that are locating it again).
    pub codes: Vec<String>,
    pub port: u16,
    pub fingerprint: Fingerprint,
}

/// How many exchanges a host starts. An active guesser gets one guess per
/// exchange, so this is what bounds guessing during a code's few minutes: a
/// source may start 8 per minute, all sources together 40. A repeated probe
/// (the client resends the same one) is the same exchange and is free.
#[derive(Default)]
pub struct ProbeBudget {
    seen: HashMap<Vec<u8>, Instant>,
    per_source: HashMap<IpAddr, VecDeque<Instant>>,
    global: VecDeque<Instant>,
}

impl ProbeBudget {
    pub fn allow(&mut self, source: IpAddr, a: &[u8], now: Instant) -> bool {
        self.seen.retain(|_, at| now.duration_since(*at) < REPEAT);
        if self.seen.contains_key(a) {
            return true;
        }
        while self
            .global
            .front()
            .is_some_and(|first| now.duration_since(*first) > WINDOW)
        {
            self.global.pop_front();
        }
        if self.per_source.len() >= MAX_TRACKED && !self.per_source.contains_key(&source) {
            self.per_source.retain(|_, times| {
                times
                    .back()
                    .is_some_and(|last| now.duration_since(*last) < WINDOW)
            });
        }
        if self.global.len() >= GLOBAL || self.seen.len() >= MAX_TRACKED {
            return false;
        }
        let times = self.per_source.entry(source).or_default();
        while times
            .front()
            .is_some_and(|first| now.duration_since(*first) > WINDOW)
        {
            times.pop_front();
        }
        if times.len() >= PER_SOURCE {
            return false;
        }
        times.push_back(now);
        self.global.push_back(now);
        self.seen.insert(a.to_vec(), now);
        true
    }
}

/// The host side: answers probes while it is alive. Dropping it stops it.
pub struct Responder {
    stop: Arc<AtomicBool>,
    local: SocketAddr,
}

impl Responder {
    /// Listen on `bind` (normally `0.0.0.0:`[`DISCOVERY_PORT`]). `offer`
    /// returns what is on offer now, or `None` while nothing is.
    pub fn spawn(
        bind: SocketAddr,
        offer: impl Fn() -> Option<Offer> + Send + 'static,
    ) -> Result<Self, String> {
        let socket = UdpSocket::bind(bind)
            .map_err(|error| format!("cannot listen for pairing searches on {bind}: {error}"))?;
        let local = socket.local_addr().map_err(|error| error.to_string())?;
        if let SocketAddr::V4(v4) = local {
            if v4.ip().is_unspecified() {
                let _ = socket.join_multicast_v4(&MULTICAST_GROUP, &Ipv4Addr::UNSPECIFIED);
            }
        }
        socket
            .set_read_timeout(Some(Duration::from_millis(500)))
            .map_err(|error| error.to_string())?;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        std::thread::Builder::new()
            .name("pair-announce".into())
            .spawn(move || {
                let mut budget = ProbeBudget::default();
                let mut buffer = [0u8; 128];
                while !flag.load(Ordering::Relaxed) {
                    let Ok((length, from)) = socket.recv_from(&mut buffer) else {
                        continue;
                    };
                    let packet = &buffer[..length];
                    if packet.starts_with(LOCATE_MAGIC) {
                        if !nearby(from.ip()) {
                            continue;
                        }
                        let reply = offer().and_then(|offer| {
                            answer_locate(packet, offer.port, &offer.fingerprint)
                        });
                        if let Some(reply) = reply {
                            let _ = socket.send_to(&reply, from);
                        }
                        continue;
                    }
                    let Some(a) = parse_probe(packet) else {
                        continue;
                    };
                    // Nothing on offer: say nothing and spend nothing.
                    let Some(offer) = offer().filter(|offer| !offer.codes.is_empty()) else {
                        continue;
                    };
                    if !budget.allow(from.ip(), a, Instant::now()) {
                        continue;
                    }
                    for reply in answer(packet, &offer.codes, offer.port, &offer.fingerprint) {
                        let _ = socket.send_to(&reply, from);
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(Self { stop, local })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local
    }
}

impl Drop for Responder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// `0.0.0.0:`[`DISCOVERY_PORT`], where a host listens.
pub fn default_bind() -> SocketAddr {
    SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, DISCOVERY_PORT))
}

/// Where a host listens for pairing searches: `BURRATA_DISCOVERY_BIND` (`off` disables
/// it, or an `ip:port`, `127.0.0.1:0` for an ephemeral port) or [`default_bind`].
/// Tests use this so several daemons on one machine never fight over the port.
pub fn configured_bind() -> Option<SocketAddr> {
    match std::env::var("BURRATA_DISCOVERY_BIND") {
        Ok(value) if value.eq_ignore_ascii_case("off") => None,
        Ok(value) => Some(value.parse().unwrap_or_else(|_| default_bind())),
        Err(_) => Some(default_bind()),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn tailnet_peer_addresses_are_read_from_tailscale_status() {
        let json = r#"{"Self":{"TailscaleIPs":["100.64.0.1"]},"Peer":{"k1":{"TailscaleIPs":["100.64.0.2","fd7a::2"]},"k2":{"TailscaleIPs":["100.64.0.3"]}}}"#;
        let mut peers = parse_tailnet_peers(json);
        peers.sort();
        assert_eq!(
            peers,
            vec![Ipv4Addr::new(100, 64, 0, 2), Ipv4Addr::new(100, 64, 0, 3)]
        );
        assert!(parse_tailnet_peers("not json").is_empty());
    }

    use super::*;

    const FP: &str = "SHA256:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99";
    const PORT: u16 = 8787;

    fn fingerprint() -> Fingerprint {
        Fingerprint::parse(FP).unwrap()
    }

    /// One whole exchange on the client side: its probe, and what it makes of
    /// each packet it is sent back.
    struct Client {
        digits: String,
        seed: [u8; 64],
        probe: Vec<u8>,
    }

    impl Client {
        fn new(code: &str) -> Self {
            let digits = digits_only(code).unwrap();
            let seed = random_seed();
            let (_, a) = client_start(&digits, seed);
            Self {
                probe: probe_packet(&a),
                digits,
                seed,
            }
        }
        fn accepts(&self, reply: &[u8]) -> Option<(u16, Fingerprint)> {
            verify_reply(reply, &self.digits, self.seed)
        }
    }

    #[test]
    fn the_same_seed_gives_the_same_probe_and_a_new_seed_a_new_one() {
        let seed = random_seed();
        assert_eq!(
            client_start("12345678", seed).1,
            client_start("12345678", seed).1
        );
        assert_ne!(
            client_start("12345678", seed).1,
            client_start("12345678", random_seed()).1
        );
        assert_eq!(client_start("12345678", seed).1.len(), PAKE_LEN);
    }

    #[test]
    fn a_probe_and_reply_round_trip_gives_the_certificate_to_pin() {
        let client = Client::new("1234 5678");
        assert_eq!(client.probe.len(), PROBE_LEN);
        let replies = answer(&client.probe, &["12345678".into()], PORT, &fingerprint());
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0].len(), REPLY_LEN);
        assert_eq!(client.accepts(&replies[0]), Some((PORT, fingerprint())));
    }

    #[test]
    fn a_host_with_several_codes_answers_for_each_and_only_the_right_one_verifies() {
        let client = Client::new("12345678");
        let replies = answer(
            &client.probe,
            &["87654321".into(), "12345678".into(), "not a code".into()],
            PORT,
            &fingerprint(),
        );
        assert_eq!(replies.len(), 2);
        let verified: Vec<_> = replies
            .iter()
            .filter_map(|reply| client.accepts(reply))
            .collect();
        assert_eq!(verified, vec![(PORT, fingerprint())]);
    }

    #[test]
    fn the_wrong_code_derives_a_different_key_and_is_refused() {
        let client = Client::new("12345678");
        let replies = answer(&client.probe, &["12345679".into()], PORT, &fingerprint());
        assert_eq!(replies.len(), 1);
        assert!(client.accepts(&replies[0]).is_none());
    }

    #[test]
    fn an_impostor_that_does_not_know_the_code_cannot_make_the_client_pin_its_certificate() {
        let client = Client::new("12345678");
        let evil = Fingerprint([0xEE; 32]);
        // It answers honestly in form, with its own certificate, for every code it can think of.
        for guess in ["00000000", "12345679", "87654321"] {
            for reply in answer(&client.probe, &[guess.into()], PORT, &evil) {
                assert!(client.accepts(&reply).is_none(), "{guess}");
            }
        }
        // It cannot lift a genuine reply and swap in its own certificate or port either.
        let genuine = answer(&client.probe, &["12345678".into()], PORT, &fingerprint()).remove(0);
        let mut swapped = genuine.clone();
        swapped[6 + PAKE_LEN..6 + PAKE_LEN + 32].copy_from_slice(&evil.0);
        assert!(client.accepts(&swapped).is_none());
        let mut moved = genuine.clone();
        moved[4 + PAKE_LEN] ^= 1;
        assert!(client.accepts(&moved).is_none());
        let mut forged_mac = genuine.clone();
        *forged_mac.last_mut().unwrap() ^= 1;
        assert!(client.accepts(&forged_mac).is_none());
        let mut other_point = genuine.clone();
        other_point[5] ^= 1;
        assert!(client.accepts(&other_point).is_none());
        // The genuine reply still verifies.
        assert!(client.accepts(&genuine).is_some());
    }

    #[test]
    fn a_reply_does_not_carry_over_to_another_probe_and_garbage_is_ignored() {
        let first = Client::new("12345678");
        let second = Client::new("12345678");
        let reply = answer(&first.probe, &["12345678".into()], PORT, &fingerprint()).remove(0);
        assert!(
            second.accepts(&reply).is_none(),
            "a recorded reply is useless against a fresh probe"
        );
        assert!(first.accepts(&reply[..REPLY_LEN - 1]).is_none());
        assert!(first.accepts(b"BPA2").is_none());
        assert!(answer(b"BPR2", &["12345678".into()], PORT, &fingerprint()).is_empty());
        assert!(answer(
            &[b'x'; PROBE_LEN],
            &["12345678".into()],
            PORT,
            &fingerprint()
        )
        .is_empty());
    }

    #[test]
    fn only_eight_digit_codes() {
        assert_eq!(digits_only("1234 5678").unwrap(), "12345678");
        assert_eq!(digits_only("1234-5678").unwrap(), "12345678");
        for bad in ["", "1234567", "123456789", "ABCDEFGH", "1234 567x"] {
            assert!(digits_only(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_host_is_found_by_the_typed_code_over_udp() {
        let responder = Responder::spawn("127.0.0.1:0".parse().unwrap(), || {
            Some(Offer {
                codes: vec!["12345678".into()],
                port: PORT,
                fingerprint: fingerprint(),
            })
        })
        .unwrap();
        let target = [responder.local_addr()];
        let found = find_at("1234 5678", &target, Duration::from_secs(10)).unwrap();
        assert_eq!(
            found,
            Found {
                address: format!("https://127.0.0.1:{PORT}"),
                fingerprint: fingerprint()
            }
        );
        // Another code finds nothing.
        assert!(find_at("87654321", &target, Duration::from_millis(1200)).is_err());
    }

    #[test]
    fn a_host_with_nothing_on_offer_stays_silent() {
        let responder = Responder::spawn("127.0.0.1:0".parse().unwrap(), || None).unwrap();
        assert!(find_at(
            "12345678",
            &[responder.local_addr()],
            Duration::from_millis(1200)
        )
        .is_err());
    }

    #[test]
    fn a_host_is_located_only_by_its_own_certificate() {
        let responder = Responder::spawn("127.0.0.1:0".parse().unwrap(), || {
            Some(Offer {
                codes: vec![],
                port: PORT,
                fingerprint: fingerprint(),
            })
        })
        .unwrap();
        let target = [responder.local_addr()];
        let wait = Duration::from_millis(600);
        assert_eq!(
            locate_at(&fingerprint(), &target, wait),
            vec![SocketAddr::from((Ipv4Addr::LOCALHOST, PORT))]
        );
        assert!(locate_at(&Fingerprint([7; 32]), &target, wait).is_empty());
        // With no code on offer a pairing search still gets nothing.
        assert!(find_at("12345678", &target, wait).is_err());
    }

    #[test]
    fn only_nearby_sources_are_answered() {
        for yes in ["192.168.1.4", "10.0.0.2", "100.74.1.1", "127.0.0.1"] {
            assert!(nearby(yes.parse().unwrap()), "{yes}");
        }
        assert!(!nearby("203.0.113.9".parse().unwrap()));
    }

    #[test]
    fn guessing_is_bounded_per_source_and_overall_and_repeats_are_free() {
        let mut budget = ProbeBudget::default();
        let now = Instant::now();
        let source: IpAddr = "192.168.1.9".parse().unwrap();
        let other: IpAddr = "192.168.1.10".parse().unwrap();
        let probe = |n: u8| vec![n; PAKE_LEN];
        for n in 0..PER_SOURCE as u8 {
            assert!(budget.allow(source, &probe(n), now));
            // The client's resend of the same probe is the same exchange.
            assert!(budget.allow(source, &probe(n), now));
        }
        assert!(
            !budget.allow(source, &probe(100), now),
            "a ninth distinct exchange from one source is refused"
        );
        assert!(budget.allow(other, &probe(101), now));
        // All sources together are bounded too.
        let mut overall = ProbeBudget::default();
        let mut allowed = 0;
        for n in 0..=255u8 {
            let from: IpAddr = format!("10.0.{}.{}", n / 4, n % 4 + 1).parse().unwrap();
            if overall.allow(from, &probe(n), now) {
                allowed += 1;
            }
        }
        assert_eq!(allowed, GLOBAL);
        // A minute later the budget has recovered.
        assert!(budget.allow(source, &probe(100), now + WINDOW + Duration::from_secs(1)));
    }
}
