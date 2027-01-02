//! The automation HTTP API, byte-compatible with the desktop app's:
//! `/v1/tools`, `/v1/commands`, `/v1/call`, `/v1/events`, `/v1/events/ws` and
//! the `/automation/*` aliases. Same bearer rules (full and read-only token,
//! loopback `Origin` only) and the same response envelope.
use crate::service::LOCAL_ASSISTANT;
use crate::{
    remote_http::{self, RemoteState},
    service::DaemonService,
    tokens::{Tier, TokenStore},
};
use axum::{
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{delete, get, post},
    Json, Router,
};
use burrata_service::{
    auth, catalog, catalog_http, envelope, envelope::ToolCall, events::EventBus, events_http,
    CommandError, Principal, Request,
};
use serde_json::{json, Value};
use std::sync::Arc;

const REQUEST_BODY_LIMIT: usize =
    burrata_providers::discovery::MAX_DISCOVERY_CURSOR_LENGTH + 64 * 1024;

/// The two bearer tokens. Empty or equal tokens never authenticate.
#[derive(Clone)]
pub struct Tokens {
    pub full: String,
    pub read_only: String,
}

#[derive(Clone)]
struct HttpState {
    service: Arc<DaemonService>,
    tokens: Arc<Tokens>,
    devices: Arc<TokenStore>,
    /// Cookie sessions of the served web UI are gated exactly like network
    /// device tokens.
    remote: RemoteState,
}

pub fn router(
    service: Arc<DaemonService>,
    bus: Arc<EventBus>,
    tokens: Tokens,
    devices: Arc<TokenStore>,
    remote: RemoteState,
    // Behind a window: no device management and no audio stream.
    behind_window: bool,
) -> Router {
    let tokens = Arc::new(tokens);
    let stream_tokens = tokens.clone();
    let stream_devices = devices.clone();
    let stream_signer = remote.signer().clone();
    let stream_service = service.clone();
    let events_tokens = tokens.clone();
    let events_remote = remote.clone();
    let revocation: events_http::Revocation = {
        let watch_tokens = tokens.clone();
        let watch_remote = remote.clone();
        let devices = devices.clone();
        Arc::new(move |headers| {
            // Only web-UI cookie sessions are revocable; the discovery
            // tokens are the app's own credentials.
            if credential_scope(&watch_tokens, headers).is_some() {
                return None;
            }
            // A cookie that no longer resolves was revoked after the
            // middleware accepted it: end the connection, don't keep it.
            Some(crate::remote_http::watch_device(
                &devices,
                cookie_session(&watch_remote, headers),
            ))
        })
    };
    let auth: events_http::Authenticator =
        Arc::new(
            move |headers| match credential_scope(&events_tokens, headers) {
                Some(principal) => {
                    note_owner(&principal);
                    true
                }
                None => cookie_session(&events_remote, headers)
                    .inspect(crate::remote_http::note_device)
                    .is_some(),
            },
        );
    let album_access: events_http::Authenticator = {
        let tokens = tokens.clone();
        let remote = remote.clone();
        Arc::new(move |headers: &HeaderMap| {
            credential_scope(&tokens, headers) == Some(Principal::Full)
                || cookie_session(&remote, headers)
                    .as_ref()
                    .is_some_and(|device| remote.may_view_linked_album_source(device, true))
        })
    };
    // Device-token management: loopback listener, full token only (the network listener never
    // mounts these).
    let manage = Router::new()
        .route("/v1/tokens", get(tokens_list).post(tokens_create))
        .route("/v1/tokens/{id}", delete(tokens_revoke));
    let state = HttpState {
        service,
        tokens,
        devices,
        remote,
    };
    let routes = Router::new()
        .route("/automation/tools", get(list_tools))
        .route("/automation/call", post(call_tool))
        .route("/v1/tools", get(list_tools))
        .route("/v1/call", post(call_tool))
        .route("/v1/commands", get(list_commands))
        .with_state(state.clone())
        .layer(DefaultBodyLimit::max(REQUEST_BODY_LIMIT))
        .merge(events_http::router_with_album_source_access(
            bus,
            auth,
            events_http::HEARTBEAT,
            events_http::Privacy::Local,
            Some(revocation),
            None,
            album_access,
        ));
    if behind_window {
        return routes;
    }
    routes
        .merge(
            manage
                .with_state(state)
                .layer(DefaultBodyLimit::max(REQUEST_BODY_LIMIT)),
        )
        .merge(crate::stream::router(
            stream_service,
            crate::stream::loopback_authorizer(stream_tokens, stream_devices),
            stream_signer,
        ))
}

/// Only this computer's full credential keeps an idle player awake; the read-only one does not.
fn note_owner(principal: &Principal) {
    if *principal == Principal::Full {
        crate::quit::note_activity();
    }
}

fn credential_scope(tokens: &Tokens, headers: &HeaderMap) -> Option<Principal> {
    auth::credential_principal(headers, &tokens.full, &tokens.read_only, false)
}

/// A web-UI cookie session, from an allowed (loopback) origin. Bearer
/// credentials are handled separately and win.
fn cookie_session(remote: &RemoteState, headers: &HeaderMap) -> Option<crate::tokens::Device> {
    if headers.contains_key(axum::http::header::AUTHORIZATION)
        || !auth::origin_allowed(headers, false)
    {
        return None;
    }
    remote.device(headers)
}

/// A paired device on the loopback listener: its web cookie session, or its
/// device token as a bearer (`/v1/pair/device`), which a client such as the
/// browser companion on the same phone holds. A bearer is explicit, so it
/// needs no `Origin` check (an extension page's origin is not a loopback
/// one); the device's tier and the remote policy still gate every call.
fn device_credential(remote: &RemoteState, headers: &HeaderMap) -> bool {
    if headers.contains_key(axum::http::header::AUTHORIZATION) {
        return remote.device(headers).is_some();
    }
    cookie_session(remote, headers).is_some()
}

fn unauthorized_list() -> (StatusCode, Json<Value>) {
    (
        StatusCode::UNAUTHORIZED,
        Json(envelope::unauthorized_list_body()),
    )
}

async fn list_tools(State(state): State<HttpState>, headers: HeaderMap) -> impl IntoResponse {
    let Some(principal) = credential_scope(&state.tokens, &headers) else {
        if device_credential(&state.remote, &headers) {
            return remote_http::listing_response(&state.remote, &headers, false);
        }
        return unauthorized_list();
    };
    note_owner(&principal);
    let tools: Vec<Value> = catalog::registry()
        .list()
        .iter()
        .filter(|spec| {
            principal.lists_tool(&spec.name, Some(spec.scope))
                && LOCAL_ASSISTANT.sync_scope((), || state.service.offers(spec, true))
        })
        .map(burrata_service::CommandSpec::tool_definition)
        .collect();
    (StatusCode::OK, Json(json!({"tools":tools})))
}

async fn list_commands(State(state): State<HttpState>, headers: HeaderMap) -> impl IntoResponse {
    let Some(principal) = credential_scope(&state.tokens, &headers) else {
        if device_credential(&state.remote, &headers) {
            return remote_http::listing_response(&state.remote, &headers, true).into_response();
        }
        return unauthorized_list().into_response();
    };
    note_owner(&principal);
    let permissions =
        match catalog_http::listing_permissions(&headers, || state.service.permissions()) {
            Ok(permissions) => permissions,
            Err(status) => return status.into_response(),
        };
    catalog_http::detailed_listing(&headers, |spec| {
        principal.lists_tool(&spec.name, Some(spec.scope))
            && permissions.is_none_or(|permissions| permissions.allows(spec.scope))
            && LOCAL_ASSISTANT.sync_scope((), || state.service.offers(spec, true))
    })
}

async fn call_tool(
    State(state): State<HttpState>,
    headers: HeaderMap,
    call: Result<Json<ToolCall>, axum::extract::rejection::JsonRejection>,
) -> impl IntoResponse {
    let Some(principal) = credential_scope(&state.tokens, &headers) else {
        if device_credential(&state.remote, &headers) {
            return remote_http::call_response(&state.remote, &headers, call, true).await;
        }
        return (
            StatusCode::UNAUTHORIZED,
            Json(envelope::unauthorized_call_body()),
        );
    };
    note_owner(&principal);
    let call = match call {
        Ok(Json(call)) => call,
        Err(rejection) => {
            let error = CommandError::invalid_argument(rejection.body_text());
            return (
                rejection.status(),
                Json(envelope::command_error_response(&error, None)),
            );
        }
    };
    let name = call.name.clone();
    let (dry_run, idempotency_key) = match call.options() {
        Ok(options) => options,
        Err(error) => {
            return (
                StatusCode::OK,
                Json(envelope::command_error_response(&error, Some(&name))),
            )
        }
    };
    let request = Request {
        name: name.clone(),
        arguments: call.arguments,
        principal,
        dry_run,
        idempotency_key,
    };
    // Only this path, reached with this computer's own assistant credentials, may ask the page.
    let dispatched = LOCAL_ASSISTANT
        .scope(
            (),
            catalog::registry().dispatch(
                state.service.as_ref(),
                &state.service.idempotency,
                request,
            ),
        )
        .await;
    let response = match dispatched {
        Ok(mut result) => {
            if name == "get_capabilities" {
                envelope::narrow_capabilities(&mut result, principal);
            }
            envelope::success_response(result)
        }
        Err(error) => envelope::command_error_response(&error, Some(&name)),
    };
    (StatusCode::OK, Json(response))
}

fn full_only(state: &HttpState, headers: &HeaderMap) -> Result<(), (StatusCode, Json<Value>)> {
    match credential_scope(&state.tokens, headers) {
        Some(Principal::Full) => Ok(()),
        Some(_) => Err((
            StatusCode::FORBIDDEN,
            Json(envelope::unauthorized_list_body()),
        )),
        None => Err(unauthorized_list()),
    }
}

fn token_error(message: String) -> (StatusCode, Json<Value>) {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({"error":{"message":message}})),
    )
}

async fn tokens_list(State(state): State<HttpState>, headers: HeaderMap) -> impl IntoResponse {
    if let Err(denied) = full_only(&state, &headers) {
        return denied;
    }
    match state.devices.list() {
        Ok(tokens) => (StatusCode::OK, Json(json!({"tokens":tokens}))),
        Err(message) => token_error(message),
    }
}

#[derive(serde::Deserialize)]
struct CreateToken {
    name: String,
    tier: String,
}

async fn tokens_create(
    State(state): State<HttpState>,
    headers: HeaderMap,
    body: Result<Json<CreateToken>, axum::extract::rejection::JsonRejection>,
) -> impl IntoResponse {
    if let Err(denied) = full_only(&state, &headers) {
        return denied;
    }
    let Ok(Json(body)) = body else {
        return token_error("expected {\"name\":...,\"tier\":...}".into());
    };
    let Some(tier) = Tier::parse(&body.tier) else {
        return token_error("tier must be read, control, manage or admin".into());
    };
    match state.devices.create(&body.name, tier) {
        Ok((info, token)) => (StatusCode::OK, Json(json!({"token":token,"info":info}))),
        Err(message) => token_error(message),
    }
}

async fn tokens_revoke(
    State(state): State<HttpState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> impl IntoResponse {
    if let Err(denied) = full_only(&state, &headers) {
        return denied;
    }
    match state.devices.revoke(&id) {
        Ok(info) => (StatusCode::OK, Json(json!({"revoked":info}))),
        Err(message) => (
            StatusCode::NOT_FOUND,
            Json(json!({"error":{"message":message}})),
        ),
    }
}
