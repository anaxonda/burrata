//! The automation HTTP API, byte-compatible with the desktop app's:
//! `/v1/tools`, `/v1/commands`, `/v1/call`, `/v1/events`, `/v1/events/ws` and
//! the `/automation/*` aliases. Same bearer rules (full and read-only token,
//! loopback `Origin` only) and the same response envelope.
use crate::service::DaemonService;
use axum::{
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use burrata_service::{
    auth, catalog, envelope, envelope::ToolCall, events::EventBus, events_http, CommandError,
    Principal, Request,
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
}

pub fn router(service: Arc<DaemonService>, bus: Arc<EventBus>, tokens: Tokens) -> Router {
    let tokens = Arc::new(tokens);
    let events_tokens = tokens.clone();
    let auth: events_http::Authenticator =
        Arc::new(move |headers| credential_scope(&events_tokens, headers).is_some());
    Router::new()
        .route("/automation/tools", get(list_tools))
        .route("/automation/call", post(call_tool))
        .route("/v1/tools", get(list_tools))
        .route("/v1/call", post(call_tool))
        .route("/v1/commands", get(list_commands))
        .with_state(HttpState { service, tokens })
        .layer(DefaultBodyLimit::max(REQUEST_BODY_LIMIT))
        .merge(events_http::router(bus, auth))
}

fn credential_scope(tokens: &Tokens, headers: &HeaderMap) -> Option<Principal> {
    auth::credential_principal(headers, &tokens.full, &tokens.read_only, false)
}

fn unauthorized_list() -> (StatusCode, Json<Value>) {
    (
        StatusCode::UNAUTHORIZED,
        Json(envelope::unauthorized_list_body()),
    )
}

async fn list_tools(State(state): State<HttpState>, headers: HeaderMap) -> impl IntoResponse {
    let Some(principal) = credential_scope(&state.tokens, &headers) else {
        return unauthorized_list();
    };
    let tools: Vec<Value> = catalog::registry()
        .list()
        .iter()
        .filter(|spec| principal.allows(Some(spec.scope)) && !spec.drives_ui())
        .map(burrata_service::CommandSpec::tool_definition)
        .collect();
    (StatusCode::OK, Json(json!({"tools":tools})))
}

async fn list_commands(State(state): State<HttpState>, headers: HeaderMap) -> impl IntoResponse {
    let Some(principal) = credential_scope(&state.tokens, &headers) else {
        return unauthorized_list();
    };
    let commands: Vec<Value> = catalog::registry()
        .list()
        .iter()
        .filter(|spec| principal.allows(Some(spec.scope)) && !spec.drives_ui())
        .map(burrata_service::CommandSpec::command_definition)
        .collect();
    (StatusCode::OK, Json(json!({"tools":commands})))
}

async fn call_tool(
    State(state): State<HttpState>,
    headers: HeaderMap,
    call: Result<Json<ToolCall>, axum::extract::rejection::JsonRejection>,
) -> impl IntoResponse {
    let Some(principal) = credential_scope(&state.tokens, &headers) else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(envelope::unauthorized_call_body()),
        );
    };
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
    let response = match catalog::registry()
        .dispatch(state.service.as_ref(), &state.service.idempotency, request)
        .await
    {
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
