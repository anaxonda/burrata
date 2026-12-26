//! Direct sync routes. The directory retains the only pairing, credential and TLS pin.
//! The local store may remember one advertised address on the other network.
use super::{
    fail, hex, remote_error, ring_random, verified_hello, CommandError, Connection,
    DeviceSyncService, RemoteClient, BATCH_CALL_TIMEOUT, PROTOCOL,
};
use burrata_remote::RemoteError;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    net::{IpAddr, SocketAddr},
    time::{Duration, Instant},
};

const CHECK_TIMEOUT: Duration = Duration::from_secs(3);
const RETRY_AFTER: Duration = Duration::from_secs(60);
const SEARCH_AGAIN_MAX: Duration = Duration::from_secs(30 * 60);

/// When each link may next search for a moved device: 1 minute, doubling to 30.
#[derive(Default)]
pub(super) struct Relocation {
    next: std::collections::BTreeMap<String, (Instant, Duration)>,
}

impl Relocation {
    /// `asked`: a person asked to sync now, which does not wait.
    fn begin(&mut self, dir: &str, now: Instant, asked: bool) -> bool {
        let last = self.next.get(dir).copied();
        if !asked && last.is_some_and(|(at, _)| now < at) {
            return false;
        }
        let delay = last.map_or(RETRY_AFTER, |(_, d)| (d * 2).min(SEARCH_AGAIN_MAX));
        self.next.insert(dir.to_owned(), (now + delay, delay));
        true
    }

    fn found(&mut self, dir: &str) {
        self.next.remove(dir);
    }
}

/// Whether the address may have been left behind: nothing answered, or some other
/// device now has it. Any answer from the paired device means it has not moved.
fn gone<T>(check: &Result<T, RemoteError>) -> bool {
    matches!(
        check,
        Err(RemoteError::Unreachable(_) | RemoteError::PinMismatch)
    )
}

/// Only a successful primary exchange can trigger a visibility read. A transient
/// failure leaves a cooldown for the next natural exchange, never a wakeup.
#[derive(Default)]
pub(super) struct RouteLearning {
    checks: std::collections::BTreeMap<String, LearnState>,
}

enum LearnState {
    RetryAt(Instant),
    Complete,
}

impl RouteLearning {
    fn begin(&mut self, dir: &str, now: Instant) -> bool {
        match self.checks.get(dir) {
            Some(LearnState::Complete) => return false,
            Some(LearnState::RetryAt(at)) if now < *at => return false,
            _ => {}
        }
        // Cancellation or timeout leaves this retry window intact.
        self.checks
            .insert(dir.to_owned(), LearnState::RetryAt(now + RETRY_AFTER));
        true
    }

    fn finish(&mut self, dir: &str, result: &Result<Value, RemoteError>) {
        if !matches!(result, Err(RemoteError::Unreachable(_))) {
            // Includes old hosts that reject the tool and terminal authorization errors.
            self.checks.insert(dir.to_owned(), LearnState::Complete);
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Network {
    #[default]
    Auto,
    LocalNetwork,
    Tailscale,
}

#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Routes {
    // The owner's choice has its own key so a concurrent cache update cannot undo it.
    #[serde(skip)]
    preference: Network,
    alternate_verified: bool,
    alternate: Option<SocketAddr>,
    prefer_alternate: bool,
}

// Literal private IPs only. DNS names, public servers and loopback keep their original dial path.
fn network(ip: IpAddr) -> Option<Network> {
    match ip {
        IpAddr::V4(ip) if ip.octets()[0] == 100 && (64..128).contains(&ip.octets()[1]) => {
            Some(Network::Tailscale)
        }
        IpAddr::V6(ip) if ip.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0] => {
            Some(Network::Tailscale)
        }
        IpAddr::V4(ip) if ip.is_private() => Some(Network::LocalNetwork),
        IpAddr::V6(ip) if ip.is_unique_local() => Some(Network::LocalNetwork),
        _ => None,
    }
}

fn primary_socket(connection: &Connection) -> Option<SocketAddr> {
    connection.fingerprint?;
    connection
        .address
        .strip_prefix("https://")?
        .parse::<SocketAddr>()
        .ok()
        .filter(|socket| network(socket.ip()).is_some())
}

fn opposite(primary: SocketAddr, other: SocketAddr) -> bool {
    primary.port() != 0
        && primary.port() == other.port()
        && matches!(
            (network(primary.ip()), network(other.ip())),
            (Some(Network::LocalNetwork), Some(Network::Tailscale))
                | (Some(Network::Tailscale), Some(Network::LocalNetwork))
        )
}

/// Only use an actual HTTPS listener the paired host reported via its own visibility tool.
/// A saved setting, available interface or plain guest listener alone never qualifies.
fn advertised(primary: SocketAddr, status: &Value) -> Option<SocketAddr> {
    let key = match network(primary.ip())? {
        Network::LocalNetwork => "tailscale",
        Network::Tailscale => "localNetwork",
        Network::Auto => return None,
    };
    if status["running"][key] != true || status["port"].as_u64()? != u64::from(primary.port()) {
        return None;
    }
    let ip = status["available"][key].as_str()?.parse::<IpAddr>().ok()?;
    let other = SocketAddr::new(ip, primary.port());
    let listening = status["running"]["listening"]
        .as_array()?
        .iter()
        .take(8)
        .any(|a| a.as_str().and_then(|s| s.parse::<SocketAddr>().ok()) == Some(other));
    (listening && opposite(primary, other)).then_some(other)
}

impl Routes {
    fn ordered(&self, primary: SocketAddr) -> Vec<SocketAddr> {
        let mut targets = vec![primary];
        if let Some(other) = self.alternate.filter(|other| opposite(primary, *other)) {
            targets.push(other);
        }
        if self.preference != Network::Auto {
            targets.retain(|target| network(target.ip()) == Some(self.preference));
        } else if self.prefer_alternate {
            targets.reverse();
        }
        targets
    }
}

fn same_peer(hello: &Value, challenge: &str, peer: &str, public: &str, signing: &str) -> bool {
    hello["deviceId"] == peer
        && hello["protocol"].as_u64() == Some(PROTOCOL as u64)
        && verified_hello(hello, challenge)
            .is_ok_and(|proof| proof.pubkey == public && proof.sigkey == signing)
}

async fn select_route<T, F: std::future::Future<Output = Result<T, RemoteError>>>(
    targets: Vec<SocketAddr>,
    mut check: impl FnMut(SocketAddr) -> F,
) -> Result<(T, SocketAddr), RemoteError> {
    // Only this read-only choice may pass over an address another device now has: its
    // certificate fails the pin in the TLS handshake, before the credential is sent.
    let mut failed: Option<RemoteError> = None;
    for target in targets {
        match check(target).await {
            Ok(client) => return Ok((client, target)),
            // The wrong certificate says more than an address that does not answer.
            Err(RemoteError::Unreachable(_)) if failed == Some(RemoteError::PinMismatch) => {}
            Err(error @ (RemoteError::Unreachable(_) | RemoteError::PinMismatch)) => {
                failed = Some(error);
            }
            Err(error) => return Err(error),
        }
    }
    Err(failed.unwrap_or_else(|| {
        RemoteError::Invalid("This device has no verified address on the selected network.".into())
    }))
}

impl DeviceSyncService {
    fn read_routes(&self, dir: &str) -> Result<Routes, CommandError> {
        let mut routes: Routes = match self
            .store
            .sync_meta(&format!("routes:{dir}"))
            .map_err(fail)?
        {
            Some(value) => serde_json::from_str(&value)
                .map_err(|_| fail("Cannot read the saved sync addresses."))?,
            None => Routes::default(),
        };
        if let Some(pref) = self
            .store
            .sync_meta(&format!("sync-network:{dir}"))
            .map_err(fail)?
        {
            routes.preference = serde_json::from_str(&pref)
                .map_err(|_| fail("Cannot read this device's network choice."))?;
        }
        Ok(routes)
    }

    // Other direct calls (including candidate status reads) must honor a strict
    // selection too, and may never use an unverified candidate.
    pub(super) fn selected_connection(&self, dir: &str) -> Option<Connection> {
        let mut conn = self.peers.connection(dir)?;
        let routes = self.read_routes(dir).ok()?;
        if routes.preference == Network::Auto && !routes.prefer_alternate {
            return Some(conn);
        }
        let primary = primary_socket(&conn)?;
        let target = routes.ordered(primary).into_iter().next()?;
        if target != primary {
            if !routes.alternate_verified {
                return None;
            }
            conn.address = format!("https://{target}");
        }
        Some(conn)
    }

    // The directory ID is local. Never send the addresses or the credential in status.
    pub(super) fn network_view(&self, peer: &str) -> Option<Value> {
        let dir = self.store.sync_meta(&format!("peer_ref:{peer}")).ok()??;
        let routes = self.read_routes(&dir).ok()?;
        routes.alternate?;
        Some(json!(routes.preference))
    }

    pub(crate) fn set_sync_network(
        &self,
        peer: &str,
        network: &str,
        dry_run: bool,
    ) -> Result<Value, CommandError> {
        self.require_local()?;
        let preference: Network = serde_json::from_value(json!(network)).map_err(|_| {
            CommandError::invalid_argument("Choose auto, localNetwork or tailscale.")
        })?;
        let unavailable = || {
            fail("Only an outgoing link with two advertised networks can change its sync network.")
        };
        let link = self
            .store
            .sync_peer(peer)
            .map_err(fail)?
            .ok_or_else(unavailable)?;
        if link.role != "initiator" || self.store.sync_device_removed(peer).map_err(fail)? {
            return Err(unavailable());
        }
        let dir = self
            .store
            .sync_meta(&format!("peer_ref:{peer}"))
            .map_err(fail)?
            .ok_or_else(unavailable)?;
        let primary = self
            .peers
            .connection(&dir)
            .as_ref()
            .and_then(primary_socket)
            .ok_or_else(unavailable)?;
        let routes = self.read_routes(&dir)?;
        if !routes
            .alternate
            .is_some_and(|other| opposite(primary, other))
        {
            return Err(unavailable());
        }
        if !dry_run {
            self.store
                .sync_set_meta(
                    &format!("sync-network:{dir}"),
                    &json!(preference).to_string(),
                )
                .map_err(fail)?;
            // The normal background loop skips stopped links.
            if link.state == "active" {
                self.wake.notify_one();
            }
        }
        Ok(json!({"peerId":peer,"network":preference,"dryRun":dry_run}))
    }

    // A signed hello is read-only. Never retry an exchange or an unlink on another address.
    async fn verify_route(
        &self,
        peer: &str,
        connection: &Connection,
        target: SocketAddr,
    ) -> Result<RemoteClient, RemoteError> {
        let mismatch = || {
            RemoteError::Invalid("This address does not belong to the paired sync device.".into())
        };
        let (public, signing, _) = self.pinned_full(peer).ok_or_else(mismatch)?;
        let challenge = hex(&ring_random::<16>().map_err(|_| mismatch())?);
        let mut route = connection.clone();
        route.address = format!("https://{target}");
        let client = RemoteClient::new(&route)?.with_call_timeout(CHECK_TIMEOUT);
        let hello = client
            .call_tool(
                "device_sync_peer",
                json!({"op":"hello","challenge": challenge}),
            )
            .await?;
        if !same_peer(&hello, &challenge, peer, &public, &signing) {
            return Err(mismatch());
        }
        Ok(client.with_call_timeout(BATCH_CALL_TIMEOUT))
    }

    pub(super) async fn dial_sync(
        &self,
        peer: &str,
        dir: &str,
    ) -> Result<(RemoteClient, Option<SocketAddr>), CommandError> {
        let connection = self
            .peers
            .connection(dir)
            .ok_or_else(|| self.not_paired())?;
        let key = format!("routes:{dir}");
        let saved = self.read_routes(dir)?;
        let direct = || {
            RemoteClient::new(&connection)
                .map(|c| c.with_call_timeout(BATCH_CALL_TIMEOUT))
                .map_err(remote_error)
        };
        let primary = primary_socket(&connection);
        let unavailable = || fail("This device has no verified address on the selected network.");
        let Some(primary) = primary else {
            return if saved.preference == Network::Auto {
                direct().map(|client| (client, None))
            } else {
                Err(unavailable())
            };
        };
        let mut next = saved.clone();
        let (client, active) = if saved.alternate.is_none() && saved.preference == Network::Auto {
            // Single-address and legacy links keep the original connection and timeouts.
            (direct()?, primary)
        } else {
            select_route(saved.ordered(primary), |target| {
                self.verify_route(peer, &connection, target)
            })
            .await
            .map_err(remote_error)?
        };
        next.prefer_alternate = active != primary;
        if active != primary {
            next.alternate_verified = true;
        }
        if next != saved {
            // This local cache never writes the directory, so an unlink during
            // verification cannot recreate a pairing or its credential.
            if let Ok(value) = serde_json::to_string(&next) {
                let _ = self.store.sync_set_meta(&key, &value);
            }
        }
        let learn = saved.preference == Network::Auto && active == primary;
        Ok((client, learn.then_some(primary)))
    }

    /// Search `targets` instead of the local network and let loopback stand in for it.
    #[doc(hidden)]
    pub fn set_discovery_targets(&self, targets: Vec<SocketAddr>) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.discovery_targets = Some(targets);
        }
    }

    pub(super) fn reset_relocation(&self, dir: &str) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.relocation.found(dir);
        }
    }

    /// After a failed exchange: if no saved address answers, find the paired device on the
    /// local network again. A found address is kept only once the device there has the
    /// pinned certificate (checked in the TLS handshake, before the credential is sent) and
    /// signs a fresh challenge with the pinned sync key. Returns whether an address changed.
    pub(super) async fn relocate(&self, peer: &str, dir: &str, asked: bool) -> bool {
        let Some(connection) = self.peers.connection(dir) else {
            return false;
        };
        let (Some(fingerprint), Ok(saved)) = (connection.fingerprint, self.read_routes(dir)) else {
            return false;
        };
        // Discovery is local network only; a Tailscale-only choice rules it out.
        if saved.preference == Network::Tailscale {
            return false;
        }
        let targets = match self.inner.lock() {
            Ok(inner) => inner.discovery_targets.clone(),
            Err(_) => return false,
        };
        let local = |socket: &SocketAddr| {
            network(socket.ip()) == Some(Network::LocalNetwork)
                || (targets.is_some() && socket.ip().is_loopback())
        };
        let Some(primary) = connection
            .address
            .strip_prefix("https://")
            .and_then(|a| a.parse::<SocketAddr>().ok())
        else {
            return false;
        };
        let primary_is_local = local(&primary);
        let Some(old) = Some(primary)
            .filter(|_| primary_is_local)
            .or_else(|| saved.alternate.filter(local))
        else {
            return false;
        };
        if !self
            .inner
            .lock()
            .is_ok_and(|mut inner| inner.relocation.begin(dir, Instant::now(), asked))
        {
            return false;
        }
        let mut current = saved.ordered(primary);
        if current.is_empty() {
            current.push(old);
        }
        for address in current {
            if !gone(&self.verify_route(peer, &connection, address).await) {
                return false;
            }
        }
        let found = burrata_remote::discover::locate(fingerprint, targets.clone()).await;
        for address in found.into_iter().filter(|a| *a != old && local(a)) {
            if self.verify_route(peer, &connection, address).await.is_err() {
                continue;
            }
            // Read again: the choice may have changed while searching.
            let Ok(mut routes) = self.read_routes(dir) else {
                return false;
            };
            if routes.preference == Network::Tailscale {
                return false;
            }
            if primary_is_local {
                if self
                    .peers
                    .set_address(dir, &format!("https://{address}"))
                    .is_err()
                {
                    return false;
                }
                routes.prefer_alternate = false;
            } else {
                routes.alternate = Some(address);
                routes.alternate_verified = true;
                routes.prefer_alternate = true;
            }
            if let Ok(value) = serde_json::to_string(&routes) {
                let _ = self.store.sync_set_meta(&format!("routes:{dir}"), &value);
            }
            self.reset_relocation(dir);
            return true;
        }
        false
    }

    pub(super) async fn learn_after_exchange(
        &self,
        dir: &str,
        primary: SocketAddr,
        client: &RemoteClient,
    ) {
        if !self
            .inner
            .lock()
            .is_ok_and(|mut inner| inner.route_learning.begin(dir, Instant::now()))
        {
            return;
        }
        let read = client.call_tool("get_server_visibility", json!({}));
        let Ok(result) = tokio::time::timeout(CHECK_TIMEOUT, read).await else {
            return;
        };
        if let Ok(mut inner) = self.inner.lock() {
            inner.route_learning.finish(dir, &result);
        }
        let Some(other) = result.ok().and_then(|status| advertised(primary, &status)) else {
            return;
        };
        let Ok(mut routes) = self.read_routes(dir) else {
            return;
        };
        if routes.preference != Network::Auto || routes.alternate == Some(other) {
            return;
        }
        // Keep the advertisement as a candidate only. First use still requires
        // the existing TLS pin and a fresh signed hello from the expected peer.
        routes.alternate = Some(other);
        routes.alternate_verified = false;
        if let Ok(value) = serde_json::to_string(&routes) {
            let _ = self.store.sync_set_meta(&format!("routes:{dir}"), &value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device_sync::{hello_message, seal::SyncKeys};

    fn addresses() -> (SocketAddr, SocketAddr) {
        (
            "192.168.1.2:8787".parse().unwrap(),
            "100.74.67.100:8787".parse().unwrap(),
        )
    }

    #[test]
    fn transient_visibility_failure_retries_on_a_later_exchange_but_old_hosts_do_not() {
        let mut learning = RouteLearning::default();
        let now = Instant::now();
        assert!(learning.begin("phone", now));
        learning.finish("phone", &Err(RemoteError::Unreachable("offline".into())));
        assert!(!learning.begin("phone", now + Duration::from_secs(1)));
        assert!(learning.begin("phone", now + RETRY_AFTER));
        // A timeout drops the read without finish. The next exchange can still learn.
        assert!(learning.begin("phone", now + RETRY_AFTER * 2));
        learning.finish("phone", &Ok(json!({})));
        assert!(!learning.begin("phone", now + RETRY_AFTER * 3));
        assert!(learning.begin("old", now));
        learning.finish(
            "old",
            &Err(RemoteError::Daemon {
                status: 404,
                code: "UNKNOWN_TOOL".into(),
                message: "unsupported".into(),
            }),
        );
        assert!(!learning.begin("old", now + RETRY_AFTER));
    }

    #[test]
    fn only_an_active_opposite_network_listener_is_a_candidate() {
        let (lan, tail) = addresses();
        let mut status = json!({
            "available": {"localNetwork": lan.ip(), "tailscale": tail.ip()},
            "running": {"localNetwork": true, "tailscale": true, "listening":[lan,tail]},
            "port":8787
        });
        assert_eq!(advertised(lan, &status), Some(tail));
        assert_eq!(advertised(tail, &status), Some(lan));
        status["running"]["tailscale"] = json!(false);
        assert_eq!(advertised(lan, &status), None);
        status["running"]["tailscale"] = json!(true);
        status["running"]["listening"] = json!([lan]);
        status["running"]["guestHttp"] = json!(tail);
        assert_eq!(advertised(lan, &status), None);
        for bad in [
            "127.0.0.1:8787",
            "10.0.0.2:8787",
            "100.74.67.100:8788",
            "203.0.113.9:8787",
        ] {
            assert!(!opposite(lan, bad.parse().unwrap()));
        }
    }

    #[test]
    fn legacy_default_and_strict_routes_survive_restart() {
        let (lan, tail) = addresses();
        let mut routes: Routes = serde_json::from_str("{}").unwrap();
        assert_eq!(routes.ordered(lan), vec![lan]);
        routes.preference = Network::Tailscale;
        assert!(routes.ordered(lan).is_empty());
        routes.alternate = Some(tail);
        let saved = serde_json::to_string(&routes).unwrap();
        let mut restored: Routes = serde_json::from_str(&saved).unwrap();
        assert!(!restored.alternate_verified);
        let choice = serde_json::to_string(&routes.preference).unwrap();
        restored.preference = serde_json::from_str(&choice).unwrap();
        assert_eq!(restored.ordered(lan), vec![tail]);
        restored.preference = Network::LocalNetwork;
        restored.prefer_alternate = true;
        assert_eq!(restored.ordered(lan), vec![lan]);
        restored.preference = Network::Auto;
        assert_eq!(restored.ordered(lan), vec![tail, lan]);
    }

    #[tokio::test]
    async fn only_an_absent_or_reassigned_address_may_try_the_second_one() {
        let (lan, tail) = addresses();
        for error in [
            RemoteError::PinMismatch,
            RemoteError::Unauthorized,
            RemoteError::Invalid("wrong peer".into()),
            RemoteError::Unreachable("offline".into()),
        ] {
            let mut tried = vec![];
            let result = select_route(vec![lan, tail], |address| {
                tried.push(address);
                std::future::ready(if address == lan {
                    Err(error.clone())
                } else {
                    Ok(())
                })
            })
            .await;
            if matches!(
                error,
                RemoteError::Unreachable(_) | RemoteError::PinMismatch
            ) {
                assert_eq!(result, Ok(((), tail)));
                assert_eq!(tried, vec![lan, tail]);
            } else {
                assert_eq!(result, Err(error));
                assert_eq!(tried, vec![lan]);
            }
        }
    }

    /// Audit 15: the old address now belongs to someone else.
    #[tokio::test]
    async fn an_address_with_another_certificate_is_skipped_for_the_next_one() {
        let (lan, tail) = addresses();
        let run = |second: Result<(), RemoteError>| {
            select_route(vec![lan, tail], move |address| {
                std::future::ready(if address == lan {
                    Err(RemoteError::PinMismatch)
                } else {
                    second.clone()
                })
            })
        };
        assert_eq!(run(Ok(())).await, Ok(((), tail)));
        // Nothing else answered: the wrong certificate stays the reason shown.
        assert_eq!(
            run(Err(RemoteError::Unreachable("offline".into()))).await,
            Err(RemoteError::PinMismatch)
        );
        assert_eq!(
            run(Err(RemoteError::Unauthorized)).await,
            Err(RemoteError::Unauthorized)
        );
    }

    #[test]
    fn searching_for_a_moved_device_backs_off_and_a_person_may_ask_at_once() {
        let mut search = Relocation::default();
        let mut now = Instant::now();
        assert!(search.begin("phone", now, false));
        assert!(!search.begin("phone", now + Duration::from_secs(59), false));
        assert!(search.begin("phone", now + Duration::from_secs(1), true));
        now += SEARCH_AGAIN_MAX;
        for _ in 0..10 {
            assert!(search.begin("phone", now, false));
            now += SEARCH_AGAIN_MAX;
        }
        assert_eq!(search.next["phone"].1, SEARCH_AGAIN_MAX);
        search.found("phone");
        assert!(search.begin("phone", now, false));
        assert_eq!(search.next["phone"].1, RETRY_AFTER);
    }

    #[test]
    fn a_valid_proof_must_match_the_pinned_device_and_fresh_challenge() {
        let keys = SyncKeys::generate().unwrap();
        let public = keys.public_hex();
        let signing = keys.sign_public_hex();
        let hello = json!({"deviceId":"phone","protocol":PROTOCOL,"pubkey":public,"sigkey":signing,
            "hub":false,"seq":2,"proof":keys.sign(&hello_message("fresh","phone",false,2))});
        assert!(same_peer(&hello, "fresh", "phone", &public, &signing));
        assert!(!same_peer(&hello, "old", "phone", &public, &signing));
        assert!(!same_peer(&hello, "fresh", "tablet", &public, &signing));
        assert!(!same_peer(&hello, "fresh", "phone", "different", &signing));
        assert!(!same_peer(&hello, "fresh", "phone", &public, "different"));
    }
}
