//! The owner window's routes on the player's loopback listener, with the rights the app has over
//! itself today: every tool, file paths, full playback rows. Threat model:
//! `docs/specs/player-split-functions.md`.
//!
//! * The window has its own value ([`LocalCredential`]), which only these routes accept; they
//!   accept no other, so an assistant holding the tools' value cannot open them.
//! * These routes are mounted on the loopback listener only, and only when the player is started
//!   for a window.
//! * The scope is decided here, once: every call runs as [`CallerScope::LocalApp`].
use crate::{service::DaemonService, window_host::DaemonWindow};
use axum::{
    extract::{DefaultBodyLimit, Request as HttpRequest, State},
    http::StatusCode,
    middleware::{self, Next},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    routing::{get, post},
    Json, Router,
};
use burrata_service::{
    catalog, envelope,
    envelope::ToolCall,
    events::{BusMessage, EventBus, NameFilter},
    local_credential::{direct_local_request, LocalCredential},
    tracks::CallerScope,
    CommandError, IdempotencyCache, Principal, Request,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{net::SocketAddr, sync::Arc};
use tokio::sync::{broadcast, watch};

/// A window call carries what the app's own commands carry (lists of ids, queue edits).
const BODY_LIMIT: usize = 4 * 1024 * 1024;

/// Playback events before they are cleaned for other clients; the window alone receives these.
pub type RawPlayback = broadcast::Sender<Arc<(String, Value)>>;

pub fn raw_playback() -> RawPlayback {
    broadcast::channel(32).0
}

#[derive(Clone)]
struct WindowState {
    service: Arc<DaemonService>,
    bus: Arc<EventBus>,
    playback: RawPlayback,
    stop: watch::Receiver<bool>,
    credential: LocalCredential,
    host: Arc<str>,
    /// Its own: a replayed answer holds file paths and must never reach another caller.
    idempotency: Arc<IdempotencyCache>,
    /// Requests for the window itself; each event stream counts as a window.
    window: Option<Arc<DaemonWindow>>,
}

/// The routes to merge into the listener bound to `addr`. Refuses any address but a loopback one.
pub(crate) fn router(
    service: Arc<DaemonService>,
    bus: Arc<EventBus>,
    playback: RawPlayback,
    stop: watch::Receiver<bool>,
    credential: LocalCredential,
    window: Option<Arc<DaemonWindow>>,
    addr: SocketAddr,
) -> Result<Router, String> {
    if !addr.ip().is_loopback() {
        return Err(format!("the window's routes do not go on {addr}"));
    }
    let state = WindowState {
        service,
        bus,
        playback,
        stop,
        credential,
        host: addr.to_string().into(),
        idempotency: Arc::new(IdempotencyCache::new()),
        window,
    };
    Ok(Router::new()
        .route("/v1/window/hello", post(hello))
        .route("/v1/window/tools", get(tools))
        .route("/v1/window/call", post(call))
        .route("/v1/window/events", get(events))
        .route_layer(middleware::from_fn_with_state(state.clone(), guard))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .with_state(state))
}

async fn guard(State(state): State<WindowState>, request: HttpRequest, next: Next) -> Response {
    if !direct_local_request(request.headers(), &state.host) {
        return StatusCode::FORBIDDEN.into_response();
    }
    // The proof comes first: a program sends the value only after it.
    if request.uri().path() != "/v1/window/hello" && !state.credential.accepts(request.headers()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(envelope::unauthorized_call_body()),
        )
            .into_response();
    }
    next.run(request).await
}

#[derive(Deserialize)]
struct Hello {
    nonce: String,
}

async fn hello(State(state): State<WindowState>, Json(hello): Json<Hello>) -> Response {
    if !(16..=128).contains(&hello.nonce.len()) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    Json(json!({"proof": state.credential.proof(&hello.nonce)})).into_response()
}

async fn tools(State(state): State<WindowState>) -> Json<Value> {
    let tools: Vec<Value> = CallerScope::LocalApp.sync(|| {
        catalog::registry()
            .list()
            .iter()
            .filter(|spec| state.service.lists(spec, true))
            .map(burrata_service::CommandSpec::tool_definition)
            .collect()
    });
    Json(json!({"tools": tools}))
}

async fn call(State(state): State<WindowState>, Json(call): Json<ToolCall>) -> Json<Value> {
    let name = call.name.clone();
    let failed = |error: &CommandError| envelope::command_error_response(error, Some(&name));
    let (dry_run, idempotency_key) = match call.options() {
        Ok(options) => options,
        Err(error) => return Json(json!(failed(&error))),
    };
    let request = Request {
        name: name.clone(),
        arguments: call.arguments,
        principal: Principal::Full,
        dry_run,
        idempotency_key,
    };
    // The owner at the device: assistant switches and remote tiers do not apply, and destructive
    // tools still ask for their own preview and confirmation.
    let handler = state.service.window_handler();
    let outcome = CallerScope::LocalApp
        .run(catalog::registry().dispatch(&handler, &state.idempotency, request))
        .await;
    Json(match outcome {
        Ok(result) => json!(envelope::success_response(result)),
        Err(error) => json!(failed(&error)),
    })
}

/// Every event of the player, and playback state uncleaned.
async fn events(State(state): State<WindowState>) -> impl IntoResponse {
    let feed = (
        state.bus.subscribe(None, NameFilter::parse(None)),
        state.playback.subscribe(),
        state.stop.clone(),
        state.window.as_ref().map(DaemonWindow::attach),
    );
    let stream = futures_util::stream::unfold(
        feed,
        |(mut bus, mut playback, mut stop, mut attached)| async move {
            let message = loop {
                tokio::select! {
                    message = bus.next() => match message? {
                        // The cleaned copy of what arrives on the other channel.
                        BusMessage::Event(event) if event.name.starts_with("native-playback-") => {}
                        message => break message.to_json(),
                    },
                    event = playback.recv() => match event {
                        Ok(event) => break json!({"seq": 0, "name": event.0, "payload": event.1}),
                        Err(broadcast::error::RecvError::Lagged(dropped)) => {
                            break json!({"seq": 0, "name": "lagged", "payload": {"dropped": dropped}})
                        }
                        Err(broadcast::error::RecvError::Closed) => return None,
                    },
                    Some(request) = async {
                        match attached.as_mut() {
                            Some(attached) => attached.requests.recv().await,
                            None => None,
                        }
                    } => break request,
                    // The guard `wait_for` returns must not live into the stream's state.
                    _ = async { let _ = stop.wait_for(|stopped| *stopped).await; } => return None,
                }
            };
            let event = Event::default().data(message.to_string());
            Some((
                Ok::<_, std::convert::Infallible>(event),
                (bus, playback, stop, attached),
            ))
        },
    );
    // Often, so that a window that is gone is noticed soon: its requests end with its stream.
    Sse::new(stream).keep_alive(KeepAlive::new().interval(std::time::Duration::from_secs(2)))
}
