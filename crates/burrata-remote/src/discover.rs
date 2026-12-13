//! Finding the Burrata that is showing a numeric pairing code, on the local
//! network, so typing the number is enough (no address, no link).
//!
//! The wire format is two small UDP datagrams (see `docs/specs/pairing-discovery.md`):
//!
//! - probe, from the device that typed the code: `"BPR1" | nonce(16) | tag(8)`;
//! - reply, from a host that is offering that code:
//!   `"BPA1" | nonce(16) | port(2, big endian) | fingerprint(32) | mac(32)`.
//!
//! Both are derived from the code through a deliberately slow key stretch
//! ([`STRETCH_ROUNDS`] SHA-256 rounds), so a device that merely overhears a
//! broadcast cannot recover an eight-digit code within its short life. The
//! reply is authenticated with a key only the two ends know (HMAC over the
//! nonce, port and certificate fingerprint), so the fingerprint that the
//! caller then pins comes from a host that really knows the code. The code
//! itself still goes only over the pinned HTTPS connection, is single use,
//! expires, and is rate limited by the host.
use crate::pin::Fingerprint;
use hmac::{Hmac, Mac};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The UDP port a host listens on while it offers a pairing code.
pub const DISCOVERY_PORT: u16 = 47870;
/// Probes are also sent to this multicast group (some networks drop broadcast).
pub const MULTICAST_GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 71, 87);
/// SHA-256 rounds of the key stretch. About a tenth of a second on a phone;
/// out of reach of a guesser who sees only a probe or a reply.
pub const STRETCH_ROUNDS: u32 = 100_000;
/// How long a typed code is searched for.
pub const FIND_TIMEOUT: Duration = Duration::from_millis(3000);

const PROBE_MAGIC: &[u8; 4] = b"BPR1";
const REPLY_MAGIC: &[u8; 4] = b"BPA1";
const NONCE_LEN: usize = 16;
const TAG_LEN: usize = 8;
const PROBE_LEN: usize = 4 + NONCE_LEN + TAG_LEN;
const REPLY_LEN: usize = 4 + NONCE_LEN + 2 + 32 + 32;
/// Unanswered probes one source may send per window before it is ignored.
const MISSES_PER_WINDOW: usize = 8;
const MISS_WINDOW: Duration = Duration::from_secs(60);
const MISS_PENALTY: Duration = Duration::from_secs(300);
const MAX_TRACKED_SOURCES: usize = 512;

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

/// The secrets derived from one code: the probe tag and the reply key.
#[derive(Clone)]
pub struct PairKey {
    key: [u8; 32],
    tag: [u8; TAG_LEN],
}

impl PairKey {
    pub fn new(code: &str) -> Result<Self, String> {
        let code = digits_only(code)?;
        let mut hash = Sha256::new();
        hash.update(b"burrata/pair/v1\0");
        hash.update(code.as_bytes());
        let mut key: [u8; 32] = hash.finalize().into();
        for _ in 0..STRETCH_ROUNDS {
            key = Sha256::digest(key).into();
        }
        let mut tag_hash = Sha256::new();
        tag_hash.update(b"burrata/pair/tag\0");
        tag_hash.update(key);
        let mut tag = [0u8; TAG_LEN];
        tag.copy_from_slice(&tag_hash.finalize()[..TAG_LEN]);
        Ok(Self { key, tag })
    }

    pub fn tag(&self) -> [u8; TAG_LEN] {
        self.tag
    }

    fn mac(&self, nonce: &[u8], port: u16, fingerprint: &Fingerprint) -> Hmac<Sha256> {
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&self.key).expect("any key length");
        mac.update(b"burrata/pair/reply/v1\0");
        mac.update(nonce);
        mac.update(&port.to_be_bytes());
        mac.update(&fingerprint.0);
        mac
    }
}

pub fn probe_packet(nonce: &[u8; NONCE_LEN], key: &PairKey) -> Vec<u8> {
    let mut packet = Vec::with_capacity(PROBE_LEN);
    packet.extend_from_slice(PROBE_MAGIC);
    packet.extend_from_slice(nonce);
    packet.extend_from_slice(&key.tag);
    packet
}

/// The host's side: answer a probe whose tag belongs to one of the codes it is
/// offering. Anything else gets no reply at all.
pub fn answer(
    packet: &[u8],
    keys: &[PairKey],
    port: u16,
    fingerprint: &Fingerprint,
) -> Option<Vec<u8>> {
    if packet.len() != PROBE_LEN || &packet[..4] != PROBE_MAGIC {
        return None;
    }
    let nonce = &packet[4..4 + NONCE_LEN];
    let tag = &packet[4 + NONCE_LEN..];
    let key = keys.iter().find(|key| key.tag.as_slice() == tag)?;
    let mac = key.mac(nonce, port, fingerprint).finalize().into_bytes();
    let mut reply = Vec::with_capacity(REPLY_LEN);
    reply.extend_from_slice(REPLY_MAGIC);
    reply.extend_from_slice(nonce);
    reply.extend_from_slice(&port.to_be_bytes());
    reply.extend_from_slice(&fingerprint.0);
    reply.extend_from_slice(&mac);
    Some(reply)
}

/// The client's side: the port and certificate fingerprint of a reply that
/// answers `nonce` and proves knowledge of the code.
pub fn verify_reply(
    packet: &[u8],
    nonce: &[u8; NONCE_LEN],
    key: &PairKey,
) -> Option<(u16, Fingerprint)> {
    if packet.len() != REPLY_LEN
        || &packet[..4] != REPLY_MAGIC
        || &packet[4..4 + NONCE_LEN] != nonce
    {
        return None;
    }
    let port = u16::from_be_bytes([packet[4 + NONCE_LEN], packet[5 + NONCE_LEN]]);
    let mut fingerprint = [0u8; 32];
    fingerprint.copy_from_slice(&packet[6 + NONCE_LEN..6 + NONCE_LEN + 32]);
    let fingerprint = Fingerprint(fingerprint);
    let mac = &packet[6 + NONCE_LEN + 32..];
    key.mac(nonce, port, &fingerprint).verify_slice(mac).ok()?;
    (port != 0).then_some((port, fingerprint))
}

/// A host found for a typed code: where it is and the certificate to pin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    /// `https://ip:port`
    pub address: String,
    pub fingerprint: Fingerprint,
}

fn random_nonce() -> [u8; NONCE_LEN] {
    *uuid::Uuid::new_v4().as_bytes()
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

/// Look for the host offering `code`. Blocking; call from a worker thread.
pub fn find_at(code: &str, targets: &[SocketAddr], timeout: Duration) -> Result<Found, String> {
    let key = PairKey::new(code)?;
    let nonce = random_nonce();
    let packet = probe_packet(&nonce, &key);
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
            return Err("No device on this network is showing that code. Check the number and that both are on the same network.".into());
        }
        // Broadcasts are not guaranteed: send the probe again once or twice.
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
                if let Some((port, fingerprint)) = verify_reply(&buffer[..length], &nonce, &key) {
                    let host = match from.ip() {
                        IpAddr::V4(ip) => ip.to_string(),
                        IpAddr::V6(ip) => format!("[{ip}]"),
                    };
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
    tokio::task::spawn_blocking(move || find_at(&code, &default_targets(), FIND_TIMEOUT))
        .await
        .map_err(|error| error.to_string())?
}

/// What a host is offering right now.
pub struct Offer {
    /// The owner codes that can still be redeemed.
    pub codes: Vec<String>,
    pub port: u16,
    pub fingerprint: Fingerprint,
}

/// Probes that matched nothing, per source: a source that keeps missing is
/// ignored for a while. (Guessing is already hopeless because every guess
/// costs the stretch; this keeps a noisy device from costing the host more.)
#[derive(Default)]
pub struct MissBudget {
    misses: HashMap<IpAddr, VecDeque<Instant>>,
    blocked: HashMap<IpAddr, Instant>,
}

impl MissBudget {
    pub fn allowed(&mut self, source: IpAddr, now: Instant) -> bool {
        match self.blocked.get(&source) {
            Some(until) if *until > now => false,
            Some(_) => {
                self.blocked.remove(&source);
                true
            }
            None => true,
        }
    }

    pub fn miss(&mut self, source: IpAddr, now: Instant) {
        if self.misses.len() >= MAX_TRACKED_SOURCES && !self.misses.contains_key(&source) {
            self.misses.retain(|_, times| {
                times
                    .back()
                    .is_some_and(|last| now.duration_since(*last) < MISS_WINDOW)
            });
            self.blocked.retain(|_, until| *until > now);
            if self.misses.len() >= MAX_TRACKED_SOURCES {
                return;
            }
        }
        let times = self.misses.entry(source).or_default();
        while times
            .front()
            .is_some_and(|first| now.duration_since(*first) > MISS_WINDOW)
        {
            times.pop_front();
        }
        times.push_back(now);
        if times.len() >= MISSES_PER_WINDOW {
            times.clear();
            self.blocked.insert(source, now + MISS_PENALTY);
        }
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
                let mut keys: HashMap<String, PairKey> = HashMap::new();
                let mut budget = MissBudget::default();
                let mut buffer = [0u8; 128];
                while !flag.load(Ordering::Relaxed) {
                    let Ok((length, from)) = socket.recv_from(&mut buffer) else {
                        continue;
                    };
                    let now = Instant::now();
                    if !budget.allowed(from.ip(), now) {
                        continue;
                    }
                    let Some(offer) = offer() else { continue };
                    // Stretch each code once while it is on offer.
                    keys.retain(|code, _| offer.codes.contains(code));
                    for code in &offer.codes {
                        if !keys.contains_key(code) {
                            if let Ok(key) = PairKey::new(code) {
                                keys.insert(code.clone(), key);
                            }
                        }
                    }
                    let active: Vec<PairKey> = keys.values().cloned().collect();
                    match answer(&buffer[..length], &active, offer.port, &offer.fingerprint) {
                        Some(reply) => {
                            let _ = socket.send_to(&reply, from);
                        }
                        None => budget.miss(from.ip(), now),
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

#[cfg(test)]
mod tests {
    use super::*;

    const FP: &str = "SHA256:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99";

    fn fingerprint() -> Fingerprint {
        Fingerprint::parse(FP).unwrap()
    }

    /// Reference values computed independently (Python hashlib/hmac) for
    /// code 12345678, nonce 00..0f, port 8787 and the fingerprint above. The
    /// Android app implements the same functions in Kotlin against these.
    #[test]
    fn known_answer_vector() {
        let key = PairKey::new("1234 5678").unwrap();
        assert_eq!(hex(&key.tag()), "a57e34603c3e1a75");
        let nonce: [u8; 16] = std::array::from_fn(|i| i as u8);
        let probe = probe_packet(&nonce, &key);
        assert_eq!(
            hex(&probe),
            "42505231000102030405060708090a0b0c0d0e0fa57e34603c3e1a75"
        );
        let reply = answer(&probe, &[key.clone()], 8787, &fingerprint()).unwrap();
        assert_eq!(hex(&reply), "42504131000102030405060708090a0b0c0d0e0f2253aabbccddeeff00112233445566778899aabbccddeeff00112233445566778899cdd01710a57af84e0c03fe1e48fcd23506caab9a265bd10ef33228ea762869af");
        assert_eq!(
            verify_reply(&reply, &nonce, &key),
            Some((8787, fingerprint()))
        );
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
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
    fn a_wrong_code_gets_no_answer_and_a_forged_reply_is_refused() {
        let right = PairKey::new("12345678").unwrap();
        let wrong = PairKey::new("12345679").unwrap();
        let nonce = [7u8; 16];
        assert!(answer(
            &probe_packet(&nonce, &wrong),
            &[right.clone()],
            1,
            &fingerprint()
        )
        .is_none());
        // A host that does not know the code cannot make a reply the client accepts.
        let forged = answer(
            &probe_packet(&nonce, &wrong),
            &[wrong.clone()],
            8787,
            &fingerprint(),
        )
        .unwrap();
        assert!(verify_reply(&forged, &nonce, &right).is_none());
        // A reply for another probe is refused, as is a tampered port or fingerprint.
        let reply = answer(
            &probe_packet(&nonce, &right),
            &[right.clone()],
            8787,
            &fingerprint(),
        )
        .unwrap();
        assert!(verify_reply(&reply, &[8u8; 16], &right).is_none());
        let mut port = reply.clone();
        port[4 + NONCE_LEN] ^= 1;
        assert!(verify_reply(&port, &nonce, &right).is_none());
        let mut fp = reply.clone();
        fp[8 + NONCE_LEN] ^= 1;
        assert!(verify_reply(&fp, &nonce, &right).is_none());
        // Garbage and truncated packets are ignored.
        assert!(answer(b"BPR1", &[right.clone()], 1, &fingerprint()).is_none());
        assert!(verify_reply(&reply[..REPLY_LEN - 1], &nonce, &right).is_none());
    }

    #[test]
    fn a_host_is_found_by_the_typed_code_over_udp() {
        let offered = Offer {
            codes: vec!["12345678".into()],
            port: 8787,
            fingerprint: fingerprint(),
        };
        let responder = Responder::spawn("127.0.0.1:0".parse().unwrap(), {
            let codes = offered.codes.clone();
            move || {
                Some(Offer {
                    codes: codes.clone(),
                    port: 8787,
                    fingerprint: fingerprint(),
                })
            }
        })
        .unwrap();
        let target = [responder.local_addr()];
        let found = find_at("1234 5678", &target, Duration::from_secs(10)).unwrap();
        assert_eq!(
            found,
            Found {
                address: "https://127.0.0.1:8787".into(),
                fingerprint: fingerprint()
            }
        );
        // Another code finds nothing.
        assert!(find_at("87654321", &target, Duration::from_millis(600)).is_err());
        // Nothing is on offer once the code is gone.
        drop(responder);
    }

    #[test]
    fn a_source_that_keeps_missing_is_ignored_for_a_while() {
        let mut budget = MissBudget::default();
        let source: IpAddr = "192.168.1.9".parse().unwrap();
        let other: IpAddr = "192.168.1.10".parse().unwrap();
        let now = Instant::now();
        for _ in 0..MISSES_PER_WINDOW {
            assert!(budget.allowed(source, now));
            budget.miss(source, now);
        }
        assert!(!budget.allowed(source, now));
        assert!(budget.allowed(other, now));
        assert!(budget.allowed(source, now + MISS_PENALTY + Duration::from_secs(1)));
    }
}
