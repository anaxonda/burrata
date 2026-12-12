//! The plain-HTTP party guest listener of "Share on network".
//!
//! A party link must open on any guest's phone without installing a
//! certificate, so the embedded server can run a second, separate listener
//! that speaks plain HTTP. It exists for one purpose only and is fenced in:
//!
//! - **LAN only**: it accepts connections from private, link-local and
//!   unique-local addresses (and loopback), never from public addresses, and
//!   not the Tailscale range either (a tailnet has HTTPS names instead);
//! - **Host checked**: the `Host` header must be the very interface address
//!   the connection arrived on ([`crate::web::guard_host`] without names), so a
//!   DNS-rebinding page cannot reach it under another name;
//! - **party scope only**: it serves the web UI files and the party guest API
//!   ([`scope`]). Pairing redeems party codes only; every other request
//!   needs a party guest session. Bearer tokens, owner and paired-device
//!   sessions, open-network guests, invitations, certificate setup, device
//!   pairing and downloads are refused with `403 PLAIN_HTTP_SCOPE`.
//!
//! Owner and paired devices stay on the HTTPS listener. The host can switch
//! this listener off; party links then use HTTPS.
use crate::{remote_http::RemoteState, SHUTDOWN_GRACE};
use axum::{
    extract::Request,
    http::{header, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json, Router,
};
use hyper_util::{rt::TokioIo, service::TowerToHyperService};
use serde_json::json;
use std::{net::IpAddr, time::Duration};
use tokio::{net::TcpListener, sync::watch};

/// First port tried for the plain listener (the HTTPS one is 8787).
pub const DEFAULT_PLAIN_PORT: u16 = 8788;

/// "Local network" for the plain listener: private, link-local and
/// unique-local addresses, and loopback (the same machine). Public
/// addresses, and the Tailscale CGNAT range, are not.
pub fn is_private_peer(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_private_peer(IpAddr::V4(v4));
            }
            v6.is_loopback()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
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

/// What a request may reach over plain HTTP.
#[derive(Debug, PartialEq, Eq)]
enum Access {
    /// Needs no session: the UI files and the status line.
    Open,
    /// Needs a party guest session.
    PartyGuest,
    /// Never over plain HTTP.
    Never,
}

fn classify(method: &Method, path: &str) -> Access {
    let get = *method == Method::GET || *method == Method::HEAD;
    match (get, path) {
        (true, "/v1/web/status") => Access::Open,
        // Redeeming a party code is the way in; the handler accepts party
        // codes only on this listener.
        (false, "/v1/web/pair") if *method == Method::POST => Access::Open,
        (true, "/v1/web/session" | "/v1/tools" | "/v1/events" | "/v1/events/ws") => {
            Access::PartyGuest
        }
        (false, "/v1/web/logout" | "/v1/call" | "/v1/assets/artwork/sign" | "/v1/stream/sign")
            if *method == Method::POST =>
        {
            Access::PartyGuest
        }
        // Signed artwork links and streams of queued items.
        (true, "/v1/assets/artwork") => Access::PartyGuest,
        (true, p) if p.starts_with("/v1/stream/") && !p.ends_with("/download") => {
            Access::PartyGuest
        }
        // The UI itself; the API namespaces are never a page.
        (true, p) if !p.starts_with("/v1/") && !p.starts_with("/automation/") => Access::Open,
        _ => Access::Never,
    }
}

/// Fence `app` to the party guest scope (see the module docs). The caller
/// layers the host check around the result.
pub(crate) fn scope(app: Router, remote: RemoteState) -> Router {
    app.layer(axum::middleware::from_fn(
        move |request: Request, next: Next| {
            let remote = remote.clone();
            async move {
                let headers = request.headers();
                // Tokens sent in the clear would be sniffable: never accepted.
                if headers.contains_key(header::AUTHORIZATION) {
                    return refuse(
                        StatusCode::FORBIDDEN,
                        "PLAIN_HTTP_SCOPE",
                        "bearer tokens are not accepted over plain HTTP; use the HTTPS address",
                    );
                }
                match classify(request.method(), request.uri().path()) {
                    Access::Open => {}
                    Access::Never => {
                        return refuse(
                            StatusCode::FORBIDDEN,
                            "PLAIN_HTTP_SCOPE",
                            "this is not available over plain HTTP; use the HTTPS address",
                        )
                    }
                    Access::PartyGuest => match remote.device(headers) {
                        Some(device) if device.is_party_guest() => {}
                        Some(_) => {
                            return refuse(
                                StatusCode::FORBIDDEN,
                                "PLAIN_HTTP_SCOPE",
                                "only party guests can use plain HTTP; use the HTTPS address",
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

/// Accept plain-HTTP connections until `stop` turns true.
pub(crate) async fn serve(
    listener: TcpListener,
    app: Router,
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
                if lan_only && !is_private_peer(peer.ip()) {
                    continue;
                }
                let Ok(local) = tcp.local_addr() else { continue };
                let app = app
                    .clone()
                    .layer(axum::Extension(crate::web::LocalIp(local.ip())))
                    .layer(axum::Extension(crate::web::PeerAddr(peer.ip())));
                connections.spawn(async move {
                    let connection = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(tcp), TowerToHyperService::new(app))
                        .with_upgrades();
                    let _ = connection.await;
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
            "127.0.0.1",
            "fd00::5",
            "fe80::1",
            "::1",
            "::ffff:192.168.1.4",
        ] {
            assert!(is_private_peer(ok.parse().unwrap()), "{ok}");
        }
        for bad in [
            "8.8.8.8",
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
        for never in [
            (&post, "/v1/pair/device"),
            (&post, "/v1/web/invitations"),
            (&get, "/v1/web/setup"),
            (&get, "/v1/web/ca.crt"),
            (&get, "/v1/commands"),
            (&get, "/automation/tools"),
            (&post, "/automation/call"),
            (&get, "/v1/stream/abc/download"),
            (&post, "/"),
            (&Method::DELETE, "/v1/call"),
        ] {
            assert_eq!(classify(never.0, never.1), Access::Never, "{}", never.1);
        }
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
