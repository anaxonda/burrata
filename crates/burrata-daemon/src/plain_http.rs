//! The plain-HTTP guest listener of "Share on network".
//!
//! A guest link must open on any guest's phone without installing a
//! certificate, so the server can run a second, separate listener that speaks
//! plain HTTP. It is fenced in:
//!
//! - **LAN only**: it accepts connections from private, link-local and
//!   unique-local addresses, never from public addresses, not the Tailscale
//!   range (a tailnet has HTTPS names instead) and not loopback (a local
//!   reverse proxy or tunnel would otherwise forward the internet to it), and
//!   it refuses any request that carries `Forwarded` / `X-Forwarded-*` style
//!   headers, which a proxy adds;
//! - **Host checked**: the `Host` header must be the very interface address
//!   the connection arrived on ([`crate::web::guard_host`] without names), so a
//!   DNS-rebinding page cannot reach it under another name;
//! - **its own cookie**: the session cookie has a different name from the
//!   HTTPS listener's, so a cookie set by one is never read by the other;
//! - **bounded**: a cap on open connections (overall and per peer) and a
//!   header read timeout;
//! - **guest scope only**: it serves the web UI files and the guest API
//!   ([`scope`] and [`lan_guest_scope`]). The older party-only listener
//!   ([`scope`]) redeems party codes only and needs a party guest session;
//!   the explicit `visibility.guestHttp` listener ([`lan_guest_scope`]) also
//!   redeems ordinary reusable host guest links (including guest admission)
//!   and accepts only guest sessions bound to this cleartext transport.
//!   Bearer tokens, owner and paired-device sessions, HTTPS-minted ordinary
//!   guest sessions, invitations, certificate setup, device pairing and
//!   downloads are refused (except a LAN guest's own Save to device) with `403 PLAIN_HTTP_SCOPE`.
//!
//! Owner and paired devices stay on the HTTPS listener. The host can switch
//! this listener off; guest and party links then use HTTPS.
use crate::{remote_http::RemoteState, tokens::Device, SHUTDOWN_GRACE};
use axum::{
    extract::Request,
    http::{header, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json, Router,
};
use hyper_util::{rt::TokioIo, service::TowerToHyperService};
use serde_json::json;
use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, sync::watch};

/// Open connections at once on the plain listener, and per peer.
const MAX_CONNECTIONS: usize = 128;
const MAX_CONNECTIONS_PER_PEER: usize = 16;
/// A client has this long to send a request head (slowloris).
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(10);
/// Headers a reverse proxy or tunnel adds; a request with one did not come
/// straight from a guest's phone.
const PROXY_HEADERS: &[&str] = &[
    "forwarded",
    "x-forwarded-for",
    "x-forwarded-host",
    "x-forwarded-proto",
    "x-forwarded-port",
    "x-forwarded-server",
    "x-real-ip",
    "via",
];

/// First port tried for the plain listener (the HTTPS one is 8787).
pub const DEFAULT_PLAIN_PORT: u16 = 8788;

/// "Local network" for the plain listener: private, link-local and
/// unique-local addresses. Loopback (a local proxy or tunnel), public
/// addresses and the Tailscale CGNAT range are not.
pub fn is_private_peer(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_private_peer(IpAddr::V4(v4));
            }
            (v6.segments()[0] & 0xfe00) == 0xfc00 || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

fn refuse(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(json!({"error": {"code": code, "message": message}})),
    )
        .into_response()
}

/// Whether a reverse proxy or tunnel passed the request on.
pub(crate) fn proxied(headers: &axum::http::HeaderMap) -> bool {
    PROXY_HEADERS.iter().any(|name| headers.contains_key(*name))
}

/// What a request may reach over plain HTTP.
#[derive(Debug, PartialEq, Eq)]
enum Access {
    /// Needs no session: the UI files and the status line.
    Open,
    /// Needs a guest session allowed by this listener's scope.
    PartyGuest,
    /// Keeping a copy: only an ordinary LAN guest session (never a party guest),
    /// and the stream handler applies the same per-track rules as streaming,
    /// plus the guest's Save-to-device switch.
    GuestDownload,
    /// Never over plain HTTP.
    Never,
}

fn classify(method: &Method, path: &str) -> Access {
    let get = *method == Method::GET || *method == Method::HEAD;
    match (get, path) {
        (true, "/v1/web/status") => Access::Open,
        // Redeeming a host guest or party code is the way in; the handler
        // limits which roles each listener may redeem.
        (false, "/v1/web/pair") if *method == Method::POST => Access::Open,
        (true, "/v1/web/session" | "/v1/tools" | "/v1/events" | "/v1/events/ws") => {
            Access::PartyGuest
        }
        (
            false,
            "/v1/web/logout"
            | "/v1/call"
            | "/v1/assets/artwork/sign"
            | "/v1/stream/sign"
            | "/v1/web/records/visible",
        ) if *method == Method::POST => Access::PartyGuest,
        // Signed artwork links, covers of listings (the handler applies the
        // per-track rules of streaming) and streams of queued items.
        (true, "/v1/assets/artwork" | "/v1/assets/artwork/track") => Access::PartyGuest,
        (true, p) if p.starts_with("/v1/stream/") && p.ends_with("/download") => {
            Access::GuestDownload
        }
        // Several songs as one file: started, watched and cancelled by the same guests.
        // The same songs in the window of a home-screen app.
        (false, "/v1/zip" | "/v1/save-window") if *method == Method::POST => Access::GuestDownload,
        (true, p) if p.starts_with("/v1/zip/") => Access::GuestDownload,
        (false, p) if p.starts_with("/v1/zip/") && *method == Method::DELETE => {
            Access::GuestDownload
        }
        (true, p) if p.starts_with("/v1/stream/") => Access::PartyGuest,
        // The UI itself; the API namespaces are never a page.
        (true, p) if !p.starts_with("/v1/") && !p.starts_with("/automation/") => Access::Open,
        _ => Access::Never,
    }
}

/// Make the plain listener's own session cookie ([`crate::web::PLAIN_COOKIE`])
/// the only one the handlers see, under the usual name. The HTTPS listener's
/// cookie, which a browser also sends to this host, is dropped.
fn own_cookie(headers: &mut axum::http::HeaderMap) {
    let mut kept = Vec::new();
    for value in headers.get_all(header::COOKIE) {
        let Ok(text) = value.to_str() else { continue };
        for pair in text.split(';') {
            let pair = pair.trim();
            match pair.split_once('=') {
                Some((name, value)) if name == crate::web::PLAIN_COOKIE => {
                    kept.push(format!("{}={value}", crate::web::COOKIE))
                }
                _ => {}
            }
        }
    }
    headers.remove(header::COOKIE);
    if !kept.is_empty() {
        if let Ok(value) = header::HeaderValue::from_str(&kept.join("; ")) {
            headers.insert(header::COOKIE, value);
        }
    }
}

/// Which guest sessions a plain-HTTP listener accepts.
#[derive(Clone, Copy)]
enum GuestScope {
    /// Older standalone/embedded party listeners: party guests only.
    PartyOnly,
    /// Explicit `visibility.guestHttp` listener: party guests and ordinary
    /// guest sessions minted on this cleartext transport.
    LanGuest,
}

impl GuestScope {
    fn allows(self, device: &Device) -> bool {
        match self {
            GuestScope::PartyOnly => device.is_party_guest(),
            GuestScope::LanGuest => device.is_party_guest() || device.is_lan_guest(),
        }
    }

    fn refusal(self) -> &'static str {
        match self {
            GuestScope::PartyOnly => "only party guests can use plain HTTP; use the HTTPS address",
            GuestScope::LanGuest => "only guests can use the LAN guest page; use the HTTPS address",
        }
    }
}

/// Fence `app` to the party guest scope (see the module docs). The caller
/// layers the host check around the result.
pub(crate) fn scope(app: Router, remote: RemoteState) -> Router {
    scope_with(app, remote, GuestScope::PartyOnly)
}

/// Fence `app` to the LAN guest-only scope for an explicitly enabled
/// `visibility.guestHttp` listener. Ordinary reusable guest links join through
/// [`crate::web::lan_guest_router`] and are accepted only when their session
/// was minted on this cleartext transport; Party sessions keep working.
pub fn lan_guest_scope(app: Router, remote: RemoteState) -> Router {
    scope_with(app, remote, GuestScope::LanGuest)
}

fn scope_with(app: Router, remote: RemoteState, scope: GuestScope) -> Router {
    app.layer(axum::middleware::from_fn(
        move |request: Request, next: Next| {
            let remote = remote.clone();
            async move {
                let mut request = request;
                if proxied(request.headers()) {
                    return refuse(
                        StatusCode::FORBIDDEN,
                        "PLAIN_HTTP_SCOPE",
                        "proxied requests are not accepted over plain HTTP",
                    );
                }
                own_cookie(request.headers_mut());
                let headers = request.headers();
                // Tokens sent in the clear would be sniffable: never accepted.
                if headers.contains_key(header::AUTHORIZATION) {
                    return refuse(
                        StatusCode::FORBIDDEN,
                        "PLAIN_HTTP_SCOPE",
                        "bearer tokens are not accepted over plain HTTP; use the HTTPS address",
                    );
                }
                let access = classify(request.method(), request.uri().path());
                if matches!(access, Access::PartyGuest | Access::GuestDownload)
                    && remote.closed_session(headers)
                {
                    if request.uri().path() == "/v1/call" {
                        return (
                            StatusCode::FORBIDDEN,
                            Json(burrata_service::envelope::error_response(
                                "GUEST_SHARING_CLOSED",
                                "Guest sharing is closed",
                                None,
                            )),
                        )
                            .into_response();
                    }
                    return refuse(
                        StatusCode::FORBIDDEN,
                        "GUEST_SHARING_CLOSED",
                        "Guest sharing is closed",
                    );
                }
                match access {
                    Access::Open => {}
                    Access::Never => {
                        return refuse(
                            StatusCode::FORBIDDEN,
                            "PLAIN_HTTP_SCOPE",
                            "this is not available over plain HTTP; use the HTTPS address",
                        )
                    }
                    Access::GuestDownload => match remote.device(headers) {
                        Some(device)
                            if matches!(scope, GuestScope::LanGuest)
                                && device.is_lan_guest()
                                && !device.is_party_guest() => {}
                        Some(_) => {
                            return refuse(
                                StatusCode::FORBIDDEN,
                                "PLAIN_HTTP_SCOPE",
                                "downloads are not available here; use the HTTPS address",
                            )
                        }
                        None => {
                            return refuse(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", "Unauthorized")
                        }
                    },
                    Access::PartyGuest => match remote.device(headers) {
                        Some(device) if scope.allows(&device) => {}
                        Some(_) => {
                            return refuse(
                                StatusCode::FORBIDDEN,
                                "PLAIN_HTTP_SCOPE",
                                scope.refusal(),
                            )
                        }
                        None => {
                            return refuse(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", "Unauthorized")
                        }
                    },
                }
                next.run(request).await
            }
        },
    ))
}

/// One open connection of a peer, released on drop.
struct PeerSlot {
    peers: Arc<Mutex<HashMap<IpAddr, usize>>>,
    ip: IpAddr,
}

impl PeerSlot {
    fn take(peers: &Arc<Mutex<HashMap<IpAddr, usize>>>, ip: IpAddr, open: usize) -> Option<Self> {
        if open >= MAX_CONNECTIONS {
            return None;
        }
        let mut map = peers.lock().unwrap_or_else(|e| e.into_inner());
        let count = map.entry(ip).or_default();
        if *count >= MAX_CONNECTIONS_PER_PEER {
            return None;
        }
        *count += 1;
        Some(Self {
            peers: peers.clone(),
            ip,
        })
    }
}

impl Drop for PeerSlot {
    fn drop(&mut self) {
        let mut map = self.peers.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = map.get_mut(&self.ip) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                map.remove(&self.ip);
            }
        }
    }
}

/// The guest listener and, on its own port, the save window that goes with it: one task, so that
/// both end together. `window` is what [`crate::save_window::open`] gave.
pub(crate) async fn serve_with_window(
    listener: TcpListener,
    app: Router,
    window: Option<(TcpListener, Router, u16)>,
    stop: watch::Receiver<bool>,
    lan_only: bool,
) {
    let guests = serve(listener, app, stop.clone(), lan_only);
    match window {
        Some((listener, app, _)) => {
            tokio::join!(guests, serve(listener, app, stop, lan_only));
        }
        None => guests.await,
    }
}

/// Accept plain-HTTP connections until `stop` turns true.
pub(crate) async fn serve(
    listener: TcpListener,
    app: Router,
    mut stop: watch::Receiver<bool>,
    lan_only: bool,
) {
    let mut connections = tokio::task::JoinSet::new();
    let per_peer: Arc<Mutex<HashMap<IpAddr, usize>>> = Default::default();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((tcp, peer)) = accepted else {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                };
                if lan_only && !is_private_peer(peer.ip()) {
                    continue;
                }
                while connections.try_join_next().is_some() {}
                // Over the cap the connection is dropped, not queued.
                let Some(slot) = PeerSlot::take(&per_peer, peer.ip(), connections.len()) else {
                    continue;
                };
                let Ok(local) = tcp.local_addr() else { continue };
                crate::web::tune_socket(&tcp);
                let app = crate::web::compressed(app.clone())
                    .layer(axum::Extension(crate::web::LocalIp(local.ip())))
                    .layer(axum::Extension(crate::web::PeerAddr(peer.ip())));
                connections.spawn(async move {
                    let _slot = slot;
                    let connection = hyper::server::conn::http1::Builder::new()
                        .timer(hyper_util::rt::TokioTimer::new())
                        .header_read_timeout(HEADER_READ_TIMEOUT)
                        .serve_connection(TokioIo::new(tcp), TowerToHyperService::new(app))
                        .with_upgrades();
                    let _ = connection.await;
                });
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

/// Bind `preferred` or, when it is taken, the next free port after it (up to
/// `extra` more), never `avoid`. A `preferred` of 0 asks the system.
pub async fn bind_searching(
    ip: IpAddr,
    preferred: u16,
    extra: u16,
    avoid: Option<u16>,
) -> std::io::Result<TcpListener> {
    let mut last = None;
    for step in 0..=extra {
        let Some(port) = preferred.checked_add(step) else {
            break;
        };
        if preferred != 0 && Some(port) == avoid {
            continue;
        }
        match TcpListener::bind(std::net::SocketAddr::new(ip, port)).await {
            Ok(listener) => return Ok(listener),
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse && preferred != 0 => {
                last = Some(error)
            }
            Err(error) => return Err(error),
        }
    }
    Err(last.unwrap_or_else(|| std::io::ErrorKind::AddrInUse.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_private_peers_are_local() {
        for ok in [
            "192.168.1.9",
            "10.0.0.2",
            "172.16.5.5",
            "169.254.1.1",
            "fd00::5",
            "fe80::1",
            "::ffff:192.168.1.4",
        ] {
            assert!(is_private_peer(ok.parse().unwrap()), "{ok}");
        }
        for bad in [
            "8.8.8.8",
            "127.0.0.1",
            "::1",
            "::ffff:127.0.0.1",
            "100.100.1.1",
            "172.32.0.1",
            "2001:db8::1",
            "::ffff:8.8.8.8",
        ] {
            assert!(!is_private_peer(bad.parse().unwrap()), "{bad}");
        }
    }

    #[test]
    fn only_the_party_guest_scope_is_reachable() {
        let get = Method::GET;
        let post = Method::POST;
        assert_eq!(classify(&get, "/"), Access::Open);
        assert_eq!(classify(&get, "/assets/app.js"), Access::Open);
        assert_eq!(classify(&post, "/v1/web/pair"), Access::Open);
        assert_eq!(classify(&post, "/v1/call"), Access::PartyGuest);
        assert_eq!(classify(&get, "/v1/stream/abc"), Access::PartyGuest);
        assert_eq!(
            classify(&get, "/v1/stream/abc/download"),
            Access::GuestDownload
        );
        assert_eq!(classify(&post, "/v1/stream/abc/download"), Access::Never);
        assert_eq!(classify(&post, "/v1/zip"), Access::GuestDownload);
        assert_eq!(classify(&get, "/v1/zip/abc"), Access::GuestDownload);
        assert_eq!(
            classify(&Method::DELETE, "/v1/zip/abc"),
            Access::GuestDownload
        );
        assert_eq!(classify(&get, "/v1/zip"), Access::Never);
        assert_eq!(classify(&post, "/v1/save-window"), Access::GuestDownload);
        assert_eq!(classify(&get, "/v1/save-window"), Access::Never);
        assert_eq!(classify(&get, "/v1/save-window/abc"), Access::Never);
        for never in [
            (&post, "/v1/pair/device"),
            (&post, "/v1/web/invitations"),
            (&get, "/v1/web/setup"),
            (&get, "/v1/web/ca.crt"),
            (&get, "/v1/commands"),
            (&get, "/automation/tools"),
            (&post, "/automation/call"),
            (&post, "/"),
            (&Method::DELETE, "/v1/call"),
        ] {
            assert_eq!(classify(never.0, never.1), Access::Never, "{}", never.1);
        }
    }

    #[test]
    fn lan_guest_scope_accepts_only_cleartext_guest_sessions_and_party() {
        let device = |name: &str| Device {
            id: name.to_owned(),
            name: name.to_owned(),
            tier: crate::tokens::Tier::Read,
            sync_allowed: false,
            device_type: crate::device_access::DeviceType::Browser,
            permissions: None,
        };
        let owner = device("Browser abcdef");
        let paired = device("phone");
        let https_guest = device("guest-abc123");
        let lan_guest = device("guest-lan-abc123");
        let party = device("guest-party-abc123");

        for allowed in [&lan_guest, &party] {
            assert!(GuestScope::LanGuest.allows(allowed), "{}", allowed.name);
        }
        for denied in [&owner, &paired, &https_guest] {
            assert!(!GuestScope::LanGuest.allows(denied), "{}", denied.name);
        }
        // The older party-only listener stays party-only.
        assert!(GuestScope::PartyOnly.allows(&party));
        for denied in [&owner, &paired, &https_guest, &lan_guest] {
            assert!(!GuestScope::PartyOnly.allows(denied), "{}", denied.name);
        }
    }

    #[test]
    fn the_guest_listener_surface_keeps_guest_links_and_excludes_downloads() {
        let get = Method::GET;
        let post = Method::POST;
        assert_eq!(classify(&get, "/v1/web/status"), Access::Open);
        assert_eq!(classify(&post, "/v1/web/pair"), Access::Open);
        for guest in [
            (&get, "/v1/web/session"),
            (&post, "/v1/web/logout"),
            (&get, "/v1/tools"),
            (&get, "/v1/events"),
            (&get, "/v1/events/ws"),
            (&post, "/v1/call"),
            (&post, "/v1/assets/artwork/sign"),
            (&post, "/v1/stream/sign"),
            (&post, "/v1/web/records/visible"),
            (&get, "/v1/assets/artwork"),
            (&get, "/v1/assets/artwork/track"),
            (&get, "/v1/stream/track"),
        ] {
            assert_eq!(
                classify(guest.0, guest.1),
                Access::PartyGuest,
                "{}",
                guest.1
            );
        }
        for never in [
            (&post, "/v1/pair/device"),
            (&post, "/v1/web/invitations"),
            (&get, "/v1/web/setup"),
            (&get, "/v1/web/ca.crt"),
        ] {
            assert_eq!(classify(never.0, never.1), Access::Never, "{}", never.1);
        }
    }

    #[test]
    fn only_the_plain_cookie_survives_and_is_renamed() {
        let mut headers = axum::http::HeaderMap::new();
        headers.append(
            header::COOKIE,
            "burrata_session=https-token; a=b; burrata_party=plain-token"
                .parse()
                .unwrap(),
        );
        own_cookie(&mut headers);
        assert_eq!(
            crate::web::session_cookie(&headers).as_deref(),
            Some("plain-token")
        );
        let mut headers = axum::http::HeaderMap::new();
        headers.append(
            header::COOKIE,
            "burrata_session=https-token".parse().unwrap(),
        );
        own_cookie(&mut headers);
        assert!(crate::web::session_cookie(&headers).is_none());
    }

    #[test]
    fn connections_are_capped_per_peer_and_released() {
        let peers: Arc<Mutex<HashMap<IpAddr, usize>>> = Default::default();
        let a: IpAddr = "192.168.1.5".parse().unwrap();
        let b: IpAddr = "192.168.1.6".parse().unwrap();
        let held: Vec<_> = (0..MAX_CONNECTIONS_PER_PEER)
            .map(|_| PeerSlot::take(&peers, a, 0).expect("under the cap"))
            .collect();
        assert!(PeerSlot::take(&peers, a, 0).is_none());
        assert!(PeerSlot::take(&peers, b, 0).is_some());
        assert!(PeerSlot::take(&peers, b, MAX_CONNECTIONS).is_none());
        drop(held);
        assert!(PeerSlot::take(&peers, a, 0).is_some());
    }

    #[tokio::test]
    async fn the_next_free_port_is_taken_and_the_avoided_one_skipped() {
        let ip: IpAddr = "127.0.0.1".parse().unwrap();
        let first = bind_searching(ip, 0, 0, None).await.unwrap();
        let taken = first.local_addr().unwrap().port();
        // Busy: the next port is used.
        let next = bind_searching(ip, taken, 40, None).await.unwrap();
        let got = next.local_addr().unwrap().port();
        assert!(got > taken);
        // The avoided port is skipped even when it is free.
        drop(next);
        let skipped = bind_searching(ip, taken, 40, Some(got)).await.unwrap();
        assert!(skipped.local_addr().unwrap().port() > got);
        // Strict search (no extra ports) reports the conflict.
        let error = bind_searching(ip, taken, 0, None).await.unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
    }
}
