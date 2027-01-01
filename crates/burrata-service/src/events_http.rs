//! HTTP adapters for the [`EventBus`]: Server-Sent Events and WebSocket.
//!
//! Routes (mounted by the app next to the automation routes; the caller
//! supplies the same bearer authentication as `/v1/call`, and any valid
//! credential, including the read-only one, may subscribe):
//! - `GET /v1/events` (alias `/automation/events`): `text/event-stream`
//! - `GET /v1/events/ws` (alias `/automation/events/ws`): WebSocket
//!
//! Query: `names=a,b` (exact names or `prefix*`), `since=<seq>` (replay from
//! the in-memory ring; the SSE `Last-Event-ID` header is used when `since` is
//! absent). Every message is the JSON `{seq,name,payload,atUnixMs}`; a slow
//! consumer sees `{"name":"lagged",...}` (see [`crate::BusMessage`]).
//! Heartbeat: an SSE comment line / WebSocket ping every [`HEARTBEAT`].

use crate::events::{BusMessage, EventBus, NameFilter, Subscription};
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Query, Request, State,
    },
    http::{header, HeaderMap, StatusCode},
    middleware::Next,
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    routing::get,
    Json, Router,
};
use serde::Deserialize;
use serde_json::json;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

pub const HEARTBEAT: Duration = Duration::from_secs(15);

/// Returns true when the request carries valid automation credentials.
pub type Authenticator = Arc<dyn Fn(&HeaderMap) -> bool + Send + Sync>;

/// What leaves the host on the stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Privacy {
    /// Loopback clients (the app's own automation surface): native playback
    /// state events (`native-playback-*`) carry the whole queue, so their
    /// local file paths and signed or private URLs are removed. Other events
    /// pass unchanged.
    Local,
    /// Network clients: every event payload is stripped of local paths and
    /// signed or private URLs.
    Remote,
}

impl Privacy {
    /// The wire JSON of `message` with private fields removed.
    pub fn wire(self, message: &BusMessage) -> serde_json::Value {
        let mut json = message.to_json();
        let strip = match self {
            Privacy::Remote => true,
            Privacy::Local => json["name"]
                .as_str()
                .is_some_and(|name| name.starts_with("native-playback-")),
        };
        if strip {
            if let Some(payload) = json.get_mut("payload") {
                crate::tracks::strip_native_playback_fields(payload);
            }
        }
        json
    }
}

/// Resolves when the credential in the request headers is revoked; open event
/// connections end at that moment. `None` for credentials that cannot be
/// revoked (the discovery tokens).
pub type Revocation = Arc<
    dyn Fn(&HeaderMap) -> Option<std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>>
        + Send
        + Sync,
>;

/// What one restricted client (a guest) may see on the stream. Built per
/// connection from its credential; `None` means the client is unrestricted.
/// The client's own `names` and `since` never widen a scope: both are ignored.
pub struct EventScope {
    /// Whether this client may receive the message (evaluated per message, so
    /// permission edits apply to open connections).
    pub allow: Arc<dyn Fn(&BusMessage) -> bool + Send + Sync>,
    /// Polled about once a second; a returned wire message is sent to this
    /// client only (for example "your permissions changed").
    pub poll: Option<Arc<dyn Fn() -> Option<serde_json::Value> + Send + Sync>>,
    /// Sent as the last message when the credential is revoked or expires.
    pub ended: serde_json::Value,
    /// The only payload fields of `native-playback-*` events this client gets.
    pub playback_fields: Option<&'static [&'static str]>,
}

impl EventScope {
    fn narrow(&self, mut json: serde_json::Value) -> serde_json::Value {
        let playback = json["name"]
            .as_str()
            .is_some_and(|name| name.starts_with("native-playback-"));
        if let (true, Some(payload)) = (playback, json.get_mut("payload")) {
            if let (Some(fields), Some(object)) = (self.playback_fields, payload.as_object_mut()) {
                object.retain(|key, _| fields.contains(&key.as_str()));
            }
            // The rows inside are cleaned as a call's are.
            crate::tracks::strip_file_fields(payload);
            crate::tracks::strip_host_track_state(payload);
            crate::tracks::blank_song_addresses(payload);
            crate::tracks::clear_provenance(payload);
        }
        json
    }
}

/// Resolves the [`EventScope`] of a request, if its credential is restricted.
pub type Scoper = Arc<dyn Fn(&HeaderMap) -> Option<EventScope> + Send + Sync>;

/// How often a scope's `poll` runs.
const SCOPE_POLL: Duration = Duration::from_secs(1);

/// A wire message that did not come from the bus (`seq` 0, like `lagged`).
pub fn synthetic(name: &str, payload: serde_json::Value) -> serde_json::Value {
    json!({
        "seq": 0,
        "name": name,
        "payload": payload,
        "atUnixMs": chrono::Utc::now().timestamp_millis(),
    })
}

#[derive(Clone)]
struct State_ {
    guest_streams: Arc<tokio::sync::Semaphore>,
    bus: Arc<EventBus>,
    heartbeat: Duration,
    privacy: Privacy,
    revocation: Option<Revocation>,
    scoper: Option<Scoper>,
    album_source_access: Authenticator,
}

fn guest_streams() -> Arc<tokio::sync::Semaphore> {
    Arc::new(tokio::sync::Semaphore::new(32))
}

impl State_ {
    fn stream_permit(
        &self,
        scoped: bool,
    ) -> Result<Option<tokio::sync::OwnedSemaphorePermit>, tokio::sync::TryAcquireError> {
        scoped
            .then(|| self.guest_streams.clone().try_acquire_owned())
            .transpose()
    }
}

#[derive(Deserialize)]
struct EventsQuery {
    names: Option<String>,
    since: Option<u64>,
}

pub fn router(bus: Arc<EventBus>, auth: Authenticator) -> Router {
    router_with_heartbeat(bus, auth, HEARTBEAT)
}

pub fn router_with_heartbeat(
    bus: Arc<EventBus>,
    auth: Authenticator,
    heartbeat: Duration,
) -> Router {
    router_with(bus, auth, heartbeat, Privacy::Local)
}

pub fn router_with(
    bus: Arc<EventBus>,
    auth: Authenticator,
    heartbeat: Duration,
    privacy: Privacy,
) -> Router {
    router_revocable(bus, auth, heartbeat, privacy, None)
}

pub fn router_revocable(
    bus: Arc<EventBus>,
    auth: Authenticator,
    heartbeat: Duration,
    privacy: Privacy,
    revocation: Option<Revocation>,
) -> Router {
    router_scoped(bus, auth, heartbeat, privacy, revocation, None)
}

pub fn router_scoped(
    bus: Arc<EventBus>,
    auth: Authenticator,
    heartbeat: Duration,
    privacy: Privacy,
    revocation: Option<Revocation>,
    scoper: Option<Scoper>,
) -> Router {
    router_with_album_source_access(
        bus,
        auth,
        heartbeat,
        privacy,
        revocation,
        scoper,
        Arc::new(|_| false),
    )
}

pub fn router_with_album_source_access(
    bus: Arc<EventBus>,
    auth: Authenticator,
    heartbeat: Duration,
    privacy: Privacy,
    revocation: Option<Revocation>,
    scoper: Option<Scoper>,
    album_source_access: Authenticator,
) -> Router {
    Router::new()
        .route("/v1/events", get(sse))
        .route("/v1/events/ws", get(ws))
        .route("/automation/events", get(sse))
        .route("/automation/events/ws", get(ws))
        // Auth is a layer so it runs before any extractor (an anonymous
        // non-upgrade probe of the WebSocket route must still see 401).
        .layer(axum::middleware::from_fn_with_state(
            auth,
            |State(auth): State<Authenticator>, request: Request, next: Next| async move {
                if auth(request.headers()) {
                    next.run(request).await
                } else {
                    unauthorized()
                }
            },
        ))
        .with_state(State_ {
            guest_streams: guest_streams(),
            bus,
            heartbeat,
            privacy,
            revocation,
            scoper,
            album_source_access,
        })
}

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({"error":{"code":"UNAUTHORIZED","message":"Unauthorized"}})),
    )
        .into_response()
}

fn scope_of(state: &State_, headers: &HeaderMap) -> Option<EventScope> {
    state.scoper.as_ref().and_then(|scoper| scoper(headers))
}

fn subscribe(
    state: &State_,
    headers: &HeaderMap,
    query: &EventsQuery,
    scoped: bool,
) -> Subscription {
    if scoped {
        // A restricted client chooses neither names nor a replay point.
        return state.bus.subscribe(None, NameFilter::parse(None));
    }
    let since = query.since.or_else(|| {
        headers
            .get("last-event-id")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse().ok())
    });
    state
        .bus
        .subscribe(since, NameFilter::parse(query.names.as_deref()))
}

async fn sse(
    State(state): State<State_>,
    headers: HeaderMap,
    Query(query): Query<EventsQuery>,
) -> Response {
    let scope = scope_of(&state, &headers);
    let Ok(permit) = state.stream_permit(scope.is_some()) else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    let subscription = subscribe(&state, &headers, &query, scope.is_some());
    let projection = EventProjection::new(&state, &headers);
    let revoked = revoked_future(&state, &headers);
    let mut ticker = tokio::time::interval(SCOPE_POLL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let stream = futures_util::stream::unfold(
        (subscription, revoked, scope, ticker, projection, false),
        move |(mut sub, mut revoked, scope, mut ticker, projection, finished)| async move {
            if finished {
                return None;
            }
            loop {
                let polling = scope.as_ref().is_some_and(|s| s.poll.is_some());
                let message = tokio::select! {
                    biased;
                    _ = wait_revoked(&mut revoked) => {
                        let last = scope.as_ref().map(|scope| scope.ended.clone())?;
                        return Some((
                            Ok::<Event, Infallible>(Event::default().data(last.to_string())),
                            (sub, revoked, scope, ticker, projection, true),
                        ));
                    }
                    message = sub.next() => message?,
                    _ = ticker.tick(), if polling => {
                        let note = scope.as_ref().and_then(|s| s.poll.as_ref()).and_then(|poll| poll());
                        if let Some(note) = note {
                            return Some((
                                Ok(Event::default().data(note.to_string())),
                                (sub, revoked, scope, ticker, projection, false),
                            ));
                        }
                        continue;
                    }
                };
                if scope.as_ref().is_some_and(|scope| !(scope.allow)(&message)) {
                    continue;
                }
                return Some((
                    Ok(sse_event(
                        &message,
                        projection.wire(&message, scope.as_ref()),
                    )),
                    (sub, revoked, scope, ticker, projection, false),
                ));
            }
        },
    );
    // Hold the slot in the response body until disconnect, including idle streams.
    let stream = futures_util::StreamExt::map(stream, move |item| {
        let _keep_alive = &permit;
        item
    });
    let mut response = Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(state.heartbeat).text("heartbeat"))
        .into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, "no-cache".parse().unwrap());
    response
}

#[derive(Clone)]
struct EventProjection {
    privacy: Privacy,
    album_source_access: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
}

impl EventProjection {
    fn new(state: &State_, headers: &HeaderMap) -> Self {
        let album_source_access = (state.album_source_access)(headers).then(|| {
            let access = state.album_source_access.clone();
            let headers = headers.clone();
            // A paired device can lose Manage access while this connection is open.
            Arc::new(move || access(&headers)) as Arc<dyn Fn() -> bool + Send + Sync>
        });
        Self {
            privacy: state.privacy,
            album_source_access,
        }
    }

    fn wire(&self, message: &BusMessage, scope: Option<&EventScope>) -> serde_json::Value {
        let mut wire = self.privacy.wire(message);
        if !self
            .album_source_access
            .as_ref()
            .is_some_and(|access| access())
        {
            if let Some(payload) = wire.get_mut("payload") {
                crate::tracks::strip_linked_album_source(payload);
            }
        }
        match scope {
            Some(scope) => scope.narrow(wire),
            None => wire,
        }
    }
}

/// `id: <seq>` (events only) + `data: <json>`.
fn sse_event(message: &BusMessage, wire: serde_json::Value) -> Event {
    let event = Event::default().data(wire.to_string());
    match message.seq() {
        Some(seq) => event.id(seq.to_string()),
        None => event,
    }
}

type RevokedFuture = Option<std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>>;

fn revoked_future(state: &State_, headers: &HeaderMap) -> RevokedFuture {
    state.revocation.as_ref().and_then(|watch| watch(headers))
}

/// Pending forever when the credential cannot be revoked.
async fn wait_revoked(revoked: &mut RevokedFuture) {
    match revoked {
        Some(future) => future.await,
        None => std::future::pending().await,
    }
}

async fn ws(
    State(state): State<State_>,
    headers: HeaderMap,
    Query(query): Query<EventsQuery>,
    upgrade: WebSocketUpgrade,
) -> Response {
    let scope = scope_of(&state, &headers);
    let Ok(permit) = state.stream_permit(scope.is_some()) else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    let subscription = subscribe(&state, &headers, &query, scope.is_some());
    let heartbeat = state.heartbeat;
    let projection = EventProjection::new(&state, &headers);
    let revoked = revoked_future(&state, &headers);
    // The subscription is one-way. Clients only need small control messages.
    upgrade
        .max_frame_size(16 * 1024)
        .max_message_size(16 * 1024)
        .on_upgrade(move |socket| async move {
            let _permit = permit;
            ws_loop(socket, subscription, heartbeat, projection, revoked, scope).await
        })
}

async fn ws_loop(
    mut socket: WebSocket,
    mut sub: Subscription,
    heartbeat: Duration,
    projection: EventProjection,
    mut revoked: RevokedFuture,
    scope: Option<EventScope>,
) {
    let mut ticker = tokio::time::interval(heartbeat);
    ticker.tick().await;
    let mut poller = tokio::time::interval(SCOPE_POLL);
    poller.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let polling = scope.as_ref().is_some_and(|s| s.poll.is_some());
    loop {
        tokio::select! {
            biased;
            _ = wait_revoked(&mut revoked) => {
                if let Some(scope) = &scope {
                    let _ = socket.send(Message::Text(scope.ended.to_string().into())).await;
                }
                break;
            }
            _ = poller.tick(), if polling => {
                let note = scope.as_ref().and_then(|s| s.poll.as_ref()).and_then(|poll| poll());
                if let Some(note) = note {
                    if socket.send(Message::Text(note.to_string().into())).await.is_err() {
                        break;
                    }
                }
            }
            message = sub.next() => {
                let Some(message) = message else { break };
                if scope.as_ref().is_some_and(|scope| !(scope.allow)(&message)) {
                    continue;
                }
                let text = projection.wire(&message, scope.as_ref()).to_string();
                if socket.send(Message::Text(text.into())).await.is_err() {
                    break;
                }
            }
            _ = ticker.tick() => {
                if socket.send(Message::Ping(Vec::new().into())).await.is_err() {
                    break;
                }
            }
            incoming = socket.recv() => {
                // Subscriptions are one-way; pongs and text are ignored,
                // close or a broken connection ends the stream.
                match incoming {
                    None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                    Some(Ok(_)) => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use burrata_core::event_sink::EventSink;
    use serde_json::Value;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    #[tokio::test]
    async fn guest_stream_capacity_returns_when_body_drops() {
        let state = State_ {
            guest_streams: guest_streams(),
            bus: EventBus::new(None),
            heartbeat: HEARTBEAT,
            privacy: Privacy::Remote,
            revocation: None,
            scoper: Some(Arc::new(|_| {
                Some(EventScope {
                    playback_fields: None,
                    allow: Arc::new(|_| true),
                    poll: None,
                    ended: json!({}),
                })
            })),
            album_source_access: Arc::new(|_| false),
        };
        let open = || {
            sse(
                State(state.clone()),
                HeaderMap::new(),
                Query(EventsQuery {
                    names: None,
                    since: None,
                }),
            )
        };
        let mut live = Vec::new();
        for _ in 0..32 {
            let response = open().await;
            assert_eq!(response.status(), StatusCode::OK);
            live.push(response);
        }
        assert_eq!(open().await.status(), StatusCode::TOO_MANY_REQUESTS);
        live.pop();
        assert_eq!(open().await.status(), StatusCode::OK);
    }

    const FULL: &str = "full-token";
    const READ: &str = "read-token";

    fn auth() -> Authenticator {
        Arc::new(|headers: &HeaderMap| {
            let token = headers
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("Bearer "));
            matches!(token, Some(FULL) | Some(READ))
        })
    }

    async fn serve(bus: Arc<EventBus>, heartbeat: Duration) -> std::net::SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = router_with_heartbeat(bus, auth(), heartbeat);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        addr
    }

    async fn open(addr: std::net::SocketAddr, request: &str) -> TcpStream {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        stream
    }

    fn get_request(path: &str, token: Option<&str>, extra: &str) -> String {
        let auth = token
            .map(|t| format!("Authorization: Bearer {t}\r\n"))
            .unwrap_or_default();
        format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n{auth}{extra}Connection: close\r\n\r\n")
    }

    /// Read until `needle` appears (or fail after 3 s).
    async fn read_until(stream: &mut TcpStream, needle: &str) -> String {
        let mut collected = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            if String::from_utf8_lossy(&collected).contains(needle) {
                return String::from_utf8_lossy(&collected).into_owned();
            }
            let mut buffer = [0u8; 4096];
            let n = tokio::time::timeout_at(deadline, stream.read(&mut buffer))
                .await
                .unwrap_or_else(|_| {
                    panic!(
                        "timed out waiting for {needle:?}; got {:?}",
                        String::from_utf8_lossy(&collected)
                    )
                })
                .unwrap();
            assert!(n > 0, "closed before {needle:?}");
            collected.extend_from_slice(&buffer[..n]);
        }
    }

    #[tokio::test]
    async fn a_scoped_client_sees_only_allowed_events_and_cannot_widen_the_scope() {
        let bus = EventBus::new(None);
        bus.emit_json("settings-changed", json!({"secret": "host-only"}));
        let scoper: Scoper = Arc::new(|_| {
            Some(EventScope {
                playback_fields: None,
                allow: Arc::new(|message| match message {
                    BusMessage::Event(event) => event.name == "allowed-event",
                    _ => true,
                }),
                poll: None,
                ended: synthetic("guest-access-ended", json!({})),
            })
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = router_scoped(
            bus.clone(),
            auth(),
            Duration::from_secs(60),
            Privacy::Remote,
            None,
            Some(scoper),
        );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        // since=0 and names=settings-changed would replay the private event for an owner.
        let mut stream = open(
            addr,
            &get_request("/v1/events?since=0&names=settings-changed", Some(READ), ""),
        )
        .await;
        read_until(&mut stream, "200 OK").await;
        bus.emit_json("settings-changed", json!({"secret": "host-only"}));
        bus.emit_json("allowed-event", json!({"n": 1}));
        let seen = read_until(&mut stream, "allowed-event").await;
        assert!(!seen.contains("host-only"), "{seen}");
    }

    #[test]
    fn a_scoped_client_gets_song_rows_cleaned_as_a_call_gives_them() {
        let scope = EventScope {
            playback_fields: Some(&["status", "queue", "track"]),
            allow: Arc::new(|_| true),
            poll: None,
            ended: json!({}),
        };
        let row = json!({"id":"local:hash","provider":"local","providerId":"/private/a.flac",
            "sourceUrl":"https://a.test/x?key=s","favorite":true,"assetId":"a1",
            "disposition":"accepted","dateAdded":"2026-01-01","localAvailability":"owned",
            "provenance":{"playlistEntry":"/private/a.flac","rating":5,"tags":["hiddentag"],
                "portableIdentity":{"title":"hiddenidentity"},
                "acquisition":{"source":{"username":"peer"}}}});
        let wire = scope.narrow(synthetic(
            "native-playback-state",
            json!({"status":"playing","track":row,"queue":[row],"radioHistory":["x"]}),
        ));
        let text = wire.to_string();
        for secret in [
            "/private",
            "key=s",
            "peer",
            "a1",
            "accepted",
            "2026-01-01",
            "radioHistory",
        ] {
            assert!(!text.contains(secret), "{secret}: {text}");
        }
        assert!(!text.contains("hidden"), "{text}");
        assert_eq!(wire["payload"]["queue"][0]["provenance"], json!({}));
        let mut titled = json!({"results":[
            {"title":"https://files.example.test/a.flac?token=hidden","track":
                {"title":"http://me:pw@files.example.test/b?token=hidden"}},
            {"title":"AC/DC: https://not only an address"}]});
        crate::tracks::strip_host_track_state(&mut titled);
        assert_eq!(titled["results"][0]["title"], "files.example.test");
        assert_eq!(titled["results"][0]["track"]["title"], "files.example.test");
        assert_eq!(
            titled["results"][1]["title"],
            "AC/DC: https://not only an address"
        );
        let mut reply = wire["payload"].clone();
        crate::tracks::strip_host_track_state(&mut reply);
        crate::tracks::clear_provenance(&mut reply);
        assert_eq!(reply, wire["payload"]);
        assert_eq!(wire["payload"]["queue"][0]["id"], "local:hash");
        assert_eq!(wire["payload"]["queue"][0]["favorite"], false);
    }

    #[tokio::test]
    async fn privacy_strips_paths_and_private_urls() {
        let bus = EventBus::new(None);
        let state = json!({
            "status":"playing",
            "queue":[{"title":"A","localPath":"/home/me/a.flac","artwork":"file:///home/me/a.jpg",
                      "stream":"https://cdn.example/a?sig=abc"}],
            "cover":"https://cdn.example/cover.jpg"
        });
        bus.emit_json("native-playback-state", state.clone());
        bus.emit_json(
            "library-changed",
            json!({"importPath":"/home/me/music","n":1}),
        );
        let mut sub = bus.subscribe(Some(0), NameFilter::parse(None));
        let playback = sub.next().await.unwrap();
        let library = sub.next().await.unwrap();
        for privacy in [Privacy::Local, Privacy::Remote] {
            let wire = privacy.wire(&playback).to_string();
            assert!(!wire.contains("/home/me"), "{privacy:?}: {wire}");
            assert!(
                !wire.contains("sig=abc") && !wire.contains("file://"),
                "{wire}"
            );
            assert!(wire.contains("cdn.example/cover.jpg") && wire.contains("playing"));
        }
        // Local clients keep other events as they are; network clients get
        // every payload stripped.
        assert!(Privacy::Local
            .wire(&library)
            .to_string()
            .contains("/home/me/music"));
        let remote = Privacy::Remote.wire(&library);
        assert!(!remote.to_string().contains("/home/me"));
        assert_eq!(remote["payload"]["n"], 1);
    }

    #[tokio::test]
    async fn linked_album_source_requires_full_access_on_sse_and_websocket() {
        let bus = EventBus::new(None);
        bus.emit_json(
            "native-playback-state",
            json!({"candidate":{"id":"youtube:publicvideo","sourceMetadata":{
                "playbackOnly":true,
                "albumSongSource":{"linked":true,"id":"PLsynthetic-unlisted","title":"Synthetic playlist","owner":"Synthetic owner"}
            }}}),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = router_with_album_source_access(
            bus,
            auth(),
            HEARTBEAT,
            Privacy::Remote,
            None,
            None,
            Arc::new(|headers| headers[header::AUTHORIZATION] == "Bearer full-token"),
        );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let upgrade = "Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n";
        for token in [FULL, READ] {
            let sse = get_request("/v1/events?since=0", Some(token), "");
            let ws = format!("GET /v1/events/ws?since=0 HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\n{upgrade}\r\n");
            for request in [sse, ws] {
                let mut stream = open(address, &request).await;
                let text = read_until(&mut stream, "\"seq\":1}").await;
                assert!(text.contains("youtube:publicvideo") && text.contains("playbackOnly"));
                for value in [
                    "PLsynthetic-unlisted",
                    "Synthetic playlist",
                    "Synthetic owner",
                ] {
                    assert_eq!(text.contains(value), token == FULL, "{text}");
                }
            }
        }
    }

    #[tokio::test]
    async fn events_require_a_bearer_token() {
        let bus = EventBus::new(None);
        let addr = serve(bus, HEARTBEAT).await;
        for (path, token) in [
            ("/v1/events", None),
            ("/v1/events", Some("wrong")),
            ("/automation/events", None),
            ("/v1/events/ws", None),
        ] {
            let mut stream = open(addr, &get_request(path, token, "")).await;
            let mut raw = String::new();
            stream.read_to_string(&mut raw).await.unwrap();
            assert!(raw.starts_with("HTTP/1.1 401"), "{path}: {raw}");
            assert!(raw.contains("UNAUTHORIZED"));
        }
    }

    #[tokio::test]
    async fn read_token_streams_sse_with_framing_filter_and_replay() {
        let bus = EventBus::new(None);
        bus.emit_json("old", json!({"n": 1}));
        bus.emit_json("keep", json!({"n": 2}));
        bus.emit_json("skip", json!({"n": 3}));
        let addr = serve(bus.clone(), HEARTBEAT).await;
        let mut stream = open(
            addr,
            &get_request("/v1/events?names=keep,live&since=1", Some(READ), ""),
        )
        .await;
        let head = read_until(&mut stream, "id: 2\n").await;
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert!(head
            .to_lowercase()
            .contains("content-type: text/event-stream"));
        bus.emit_json("live", json!({"n": 4}));
        let body = read_until(&mut stream, "id: 4\n").await;
        // Replayed `keep` (seq 2) then live (seq 4); `old` and `skip` filtered/older.
        let all = format!("{head}{body}");
        assert!(
            !all.contains("\"old\"") && !all.contains("\"skip\""),
            "{all}"
        );
        let data: Vec<Value> = all
            .lines()
            .filter_map(|l| l.strip_prefix("data: "))
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(data.len(), 2, "{all}");
        assert_eq!(data[0]["seq"], 2);
        assert_eq!(data[0]["name"], "keep");
        assert_eq!(data[0]["payload"], json!({"n": 2}));
        assert!(data[0]["atUnixMs"].as_i64().unwrap() > 0);
        assert_eq!(data[1]["name"], "live");
        // Each frame is a `data:` line plus an `id:` line, ended by a blank line.
        assert!(all.contains("\"seq\":2}\nid: 2\n\n"), "{all}");
        assert!(all.contains("\"seq\":4}\nid: 4\n\n"), "{all}");
    }

    #[tokio::test]
    async fn last_event_id_header_resumes_and_heartbeats_arrive() {
        let bus = EventBus::new(None);
        bus.emit_json("a", json!(1));
        bus.emit_json("b", json!(2));
        let addr = serve(bus, Duration::from_millis(100)).await;
        let mut stream = open(
            addr,
            &get_request("/v1/events", Some(FULL), "Last-Event-ID: 1\r\n"),
        )
        .await;
        let text = read_until(&mut stream, "id: 2\n").await;
        assert!(!text.contains("id: 1\n"), "{text}");
        let beat = read_until(&mut stream, "heartbeat").await;
        assert!(beat.contains("heartbeat"), "{beat}");
    }

    #[tokio::test]
    async fn websocket_streams_text_frames_after_authenticated_upgrade() {
        let bus = EventBus::new(None);
        let addr = serve(bus.clone(), HEARTBEAT).await;
        let upgrade = "Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n";
        // Unauthenticated upgrade is refused before switching protocols.
        let mut denied = open(addr, &get_request("/v1/events/ws", None, upgrade)).await;
        let mut raw = String::new();
        denied.read_to_string(&mut raw).await.unwrap();
        assert!(raw.starts_with("HTTP/1.1 401"), "{raw}");
        // `Connection: close` would end the upgrade; send it by hand.
        let request = format!(
            "GET /v1/events/ws?names=hi HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {READ}\r\n{upgrade}\r\n"
        );
        let mut stream = open(addr, &request).await;
        let head = read_until(&mut stream, "\r\n\r\n").await;
        assert!(head.starts_with("HTTP/1.1 101"), "{head}");
        assert!(head.contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="), "{head}");
        bus.emit_json("other", json!(0));
        bus.emit_json("hi", json!({"x": 1}));
        // Server frames are unmasked: 0x81, len (< 126), payload.
        let mut header = [0u8; 2];
        tokio::time::timeout(Duration::from_secs(3), stream.read_exact(&mut header))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(header[0], 0x81);
        let mut payload = vec![0u8; (header[1] & 0x7f) as usize];
        assert!(header[1] & 0x7f < 126);
        stream.read_exact(&mut payload).await.unwrap();
        let message: Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(message["name"], "hi");
        assert_eq!(message["seq"], 2);
        assert_eq!(message["payload"], json!({"x": 1}));
    }
}
