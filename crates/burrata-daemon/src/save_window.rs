//! The window an iPhone's home-screen app saves files in, on a small plain-HTTP listener of its own.
//!
//! An iOS home-screen app cannot save a file: a link to one replaces the app. A page on another
//! *origin* opens in a window of iOS with an X that leads back, and in there a download works. So
//! next to the plain-HTTP guest listener ([`crate::plain_http`]) there is a second port that
//! serves one static page and what that page needs:
//!
//! - the signed download links of the guest listener, with the same checks on every request;
//! - `GET /v1/save-window/{ticket}`: what to save. There is no cookie or session here. The app
//!   makes up a ticket when it opens the window and tells the guest listener what the ticket is
//!   for (`POST /v1/save-window`, an ordinary guest request). The window can therefore wait by
//!   itself while iOS has suspended the app behind it.
//!
//! A ticket is a random number that lives briefly, belongs to the device that named it, and gives
//! out its link once. It adds no access: the link is one the device could have signed anyway.
use crate::{
    remote_http::RemoteState,
    stream::{zip, Caller, StreamSigner},
    tokens::TokenStore,
};
use axum::{
    extract::{Path, Request, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio::net::TcpListener;

const PAGE: &str = include_str!("save_window/index.html");
const SCRIPT: &str = include_str!("save_window/window.js");
const STYLE: &str = include_str!("save_window/window.css");
const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// How long a ticket waits for its window. One for a zip file lasts while the window asks.
const KEEP: Duration = Duration::from_secs(2 * 60);
/// Tickets of one device, and of all of them.
const PER_DEVICE: usize = 4;
const ALL: usize = 1000;

/// What a window is to save.
pub(crate) enum Wanted {
    Song {
        id: String,
        /// The checked `format` of the download link.
        format: Option<String>,
    },
    /// A job of [`zip`].
    Zip(String),
    /// Nothing, for this reason.
    Nothing(&'static str, String),
}

struct Ticket {
    device: String,
    /// The state of the device's permissions when it asked.
    revision: u64,
    wanted: Wanted,
    seen: Instant,
}

#[derive(Default)]
pub(crate) struct Tickets(Mutex<HashMap<String, Ticket>>);

pub(crate) fn valid(ticket: &str) -> bool {
    ticket.len() == 32
        && ticket
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl Tickets {
    /// Say what a ticket is for. False: it is taken, or there are too many.
    pub(crate) fn put(
        &self,
        ticket: String,
        device: String,
        revision: u64,
        wanted: Wanted,
    ) -> bool {
        let mut all = self.0.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|_, t| t.seen.elapsed() < KEEP);
        if all.contains_key(&ticket) {
            return false;
        }
        while all.values().filter(|t| t.device == device).count() >= PER_DEVICE {
            let oldest = all
                .iter()
                .filter(|(_, t)| t.device == device)
                .min_by_key(|(_, t)| t.seen)
                .map(|(id, _)| id.clone());
            all.remove(&oldest.expect("counted"));
        }
        if all.len() >= ALL {
            return false;
        }
        let seen = Instant::now();
        all.insert(
            ticket,
            Ticket {
                device,
                revision,
                wanted,
                seen,
            },
        );
        true
    }

    /// What the window is told. An unknown, used or expired ticket is still "waiting": the app
    /// may not have named it yet, and a stranger learns nothing.
    pub(crate) fn ask(
        &self,
        ticket: &str,
        devices: &TokenStore,
        zips: &zip::Zips,
        signer: &StreamSigner,
        now: u64,
    ) -> Value {
        let mut all = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = all.get_mut(ticket).filter(|t| t.seen.elapsed() < KEEP) else {
            return json!({"state": "waiting"});
        };
        let failed = |code: &str, message: &str| json!({"state": "failed", "error": {"code": code, "message": message, "shown": true}});
        let answer = if devices.transfer_revision(&entry.device) != Some(entry.revision) {
            failed(
                "TOKEN_SCOPE_DENIED",
                "The host changed what guests may do, so the download stopped.",
            )
        } else {
            match &entry.wanted {
                Wanted::Nothing(code, message) => failed(code, message),
                Wanted::Song { id, format } => {
                    let mut link = signer.sign(id, &entry.device, true, now);
                    if let Some(format) = format {
                        link.push_str("&format=");
                        link.push_str(format);
                    }
                    json!({"state": "ready", "downloadUrl": link})
                }
                Wanted::Zip(job) => {
                    let device = devices.lookup(&entry.device);
                    let caller = Caller::listener(entry.device.clone(), device);
                    let mut answer = zips
                        .progress(job, &caller)
                        .unwrap_or_else(|| failed("ZIP_GONE", "This zip file is no longer there."));
                    if answer["state"] == "ready" {
                        let id = format!("{}{job}", zip::ID_PREFIX);
                        answer["downloadUrl"] = json!(signer.sign(&id, &entry.device, true, now));
                    } else if answer["state"] == "failed" {
                        answer["error"]["shown"] = json!(true);
                    }
                    answer
                }
            }
        };
        if answer["state"] == "running" {
            entry.seen = Instant::now();
        } else {
            all.remove(ticket);
        }
        answer
    }
}

/// Whether the listener serves this at all.
fn serves(method: &Method, path: &str) -> bool {
    let one = |path: &str| !path.is_empty() && !path.contains('/');
    (*method == Method::GET || *method == Method::HEAD)
        && (matches!(path, "/" | "/window.js" | "/window.css")
            || path.strip_prefix("/v1/save-window/").is_some_and(one)
            || path
                .strip_prefix("/v1/stream/")
                .and_then(|rest| rest.strip_suffix("/download"))
                .is_some_and(one))
}

fn file(kind: &'static str, content: &'static str) -> Response {
    let headers = [
        (header::CONTENT_TYPE, kind),
        (header::CONTENT_SECURITY_POLICY, POLICY),
        (header::X_FRAME_OPTIONS, "DENY"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::CACHE_CONTROL, "no-cache"),
    ];
    (headers, content).into_response()
}

async fn ask(State(remote): State<RemoteState>, Path(ticket): Path<String>) -> Response {
    let stream = &remote.service().stream;
    let signer = remote.signer();
    let now = chrono::Utc::now().timestamp().max(0) as u64;
    let answer = stream
        .save_tickets
        .ask(&ticket, signer.devices(), &stream.zips, signer, now);
    let mut response = Json(answer).into_response();
    let no_store = HeaderValue::from_static("no-store");
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, no_store);
    response
}

/// Everything on the port. `remote` is the guest listener's: its links are signed by the same key.
fn app(remote: RemoteState, addr: SocketAddr) -> Router {
    let app = Router::new()
        .route(
            "/",
            get(|| async { file("text/html; charset=utf-8", PAGE) }),
        )
        .route(
            "/window.js",
            get(|| async { file("text/javascript; charset=utf-8", SCRIPT) }),
        )
        .route(
            "/window.css",
            get(|| async { file("text/css; charset=utf-8", STYLE) }),
        )
        .route("/v1/save-window/{ticket}", get(ask))
        .with_state(remote.clone())
        .merge(crate::stream::signed_download_router(
            remote.service().clone(),
            remote.signer().clone(),
        ))
        .layer(axum::middleware::from_fn(
            |mut request: Request, next: Next| async move {
                if crate::plain_http::proxied(request.headers()) {
                    return StatusCode::FORBIDDEN.into_response();
                }
                if !serves(request.method(), request.uri().path()) {
                    return StatusCode::NOT_FOUND.into_response();
                }
                // Browsers send a host's cookies to all of its ports. Nothing here may count on one.
                forget_credentials(request.headers_mut());
                next.run(request).await
            },
        ));
    crate::web::guard_host(app, addr, None)
}

fn forget_credentials(headers: &mut HeaderMap) {
    headers.remove(header::COOKIE);
    headers.remove(header::AUTHORIZATION);
}

/// The listener for the guest listener at `guest`: the next free port after it. `None` (and a
/// line in the log) when there is none; the web page then says to use Safari, as before.
pub(crate) async fn open(
    remote: &RemoteState,
    guest: SocketAddr,
    avoid: Option<u16>,
) -> Option<(TcpListener, Router, u16)> {
    let bound = bind(guest.ip(), guest.port(), avoid).await;
    let bound = bound.and_then(|listener| Ok((listener.local_addr()?, listener)));
    match bound {
        Ok((addr, listener)) => Some((listener, app(remote.clone(), addr), addr.port())),
        Err(error) => {
            eprintln!("burrata: iPhone home-screen apps cannot save files from the guest page: no second port after {guest}: {error}");
            None
        }
    }
}

async fn bind(ip: IpAddr, guest: u16, avoid: Option<u16>) -> std::io::Result<TcpListener> {
    let first = guest
        .checked_add(1)
        .ok_or(std::io::ErrorKind::AddrNotAvailable)?;
    crate::plain_http::bind_searching(ip, first, 50, avoid).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_page_its_ticket_and_download_links_are_served() {
        let (get, head) = (Method::GET, Method::HEAD);
        for path in [
            "/",
            "/window.js",
            "/window.css",
            "/v1/save-window/0123",
            "/v1/stream/youtube:abc/download",
            "/v1/stream/zip%3Aabc/download",
        ] {
            assert!(serves(&get, path) && serves(&head, path), "{path}");
            for other in [Method::POST, Method::PUT, Method::DELETE, Method::OPTIONS] {
                assert!(!serves(&other, path), "{other} {path}");
            }
        }
        for path in [
            "/index.html",
            "/favicon.ico",
            "/assets/app.js",
            "/v1/call",
            "/v1/tools",
            "/v1/commands",
            "/v1/events",
            "/v1/events/ws",
            "/v1/web/status",
            "/v1/web/session",
            "/v1/web/pair",
            "/v1/web/setup",
            "/v1/web/ca.crt",
            "/v1/pair/device",
            "/v1/assets/artwork",
            "/v1/stream/sign",
            "/v1/stream/abc",
            "/v1/stream//download",
            "/v1/stream/a/b/download",
            "/v1/save-window",
            "/v1/save-window/",
            "/v1/save-window/a/b",
            "/v1/zip",
            "/v1/zip/abc",
            "/automation/tools",
            "//",
        ] {
            assert!(!serves(&get, path), "{path}");
        }
    }

    #[test]
    fn tickets_are_bounded_and_named_once() {
        let tickets = Tickets::default();
        let name = |n: usize| format!("{n:032x}");
        let put = |n: usize, device: &str| {
            let wanted = Wanted::Nothing("FAILED", "x".into());
            tickets.put(name(n), device.into(), 0, wanted)
        };
        assert!(put(0, "a"));
        assert!(!put(0, "b"), "a ticket cannot be taken over");
        for n in 1..=PER_DEVICE {
            assert!(put(n, "a"));
        }
        let kept = |n: usize| tickets.0.lock().unwrap().contains_key(&name(n));
        assert!(!kept(0) && kept(1), "the oldest of a device makes way");
        for n in 0..ALL - PER_DEVICE {
            assert!(put(100 + n, &format!("other-{n}")));
        }
        assert!(!put(5000, "one more"));
        // The expired ones are not in the way.
        for ticket in tickets.0.lock().unwrap().values_mut() {
            ticket.seen = Instant::now().checked_sub(KEEP).expect("uptime");
        }
        assert!(put(5000, "one more"));
        assert_eq!(tickets.0.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_ticket_is_32_lowercase_hex_digits() {
        assert!(valid("0123456789abcdef0123456789abcdef"));
        for bad in [
            "",
            "0123",
            "0123456789ABCDEF0123456789ABCDEF",
            "0123456789abcdef0123456789abcdeg",
        ] {
            assert!(!valid(bad), "{bad}");
        }
    }

    #[tokio::test]
    async fn the_port_is_the_next_free_one_after_the_guest_port() {
        let ip: IpAddr = "127.0.0.1".parse().unwrap();
        let guest = TcpListener::bind((ip, 0)).await.unwrap();
        let port = guest.local_addr().unwrap().port();
        let first = bind(ip, port, None).await.unwrap();
        let first = (first.local_addr().unwrap().port(), first);
        assert!(first.0 > port);
        // In use, or the server's own HTTPS port: the one after.
        let second = bind(ip, port, None).await.unwrap();
        assert!(second.local_addr().unwrap().port() > first.0);
        drop(first.1);
        let other = bind(ip, port, Some(first.0)).await.unwrap();
        assert!(other.local_addr().unwrap().port() > first.0);
        assert!(bind(ip, u16::MAX, None).await.is_err());
    }
}
