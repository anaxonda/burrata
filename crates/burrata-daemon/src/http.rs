//! The automation HTTP API, byte-compatible with the desktop app's:
//! `/v1/tools`, `/v1/commands`, `/v1/call`, `/v1/events`, `/v1/events/ws` and
//! the `/automation/*` aliases. Same bearer rules (full and read-only token,
//! loopback `Origin` only) and the same response envelope.
use crate::service::DaemonService;
use axum::{
    extract::{DefaultBodyLimit, State},
    http::{header, HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use burrata_service::{
    catalog, events::EventBus, events_http, CommandError, ErrorCode, Principal, Request, Scope,
};
use serde::Deserialize;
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

#[derive(Debug, Deserialize)]
struct ToolCall {
    name: String,
    #[serde(default)]
    arguments: Value,
    #[serde(default, rename = "dryRun")]
    dry_run: Value,
    #[serde(default, rename = "idempotencyKey")]
    idempotency_key: Value,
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
    if authorized(headers, &tokens.full) {
        Some(Principal::Full)
    } else if tokens.read_only != tokens.full && authorized(headers, &tokens.read_only) {
        Some(Principal::ReadOnly)
    } else {
        None
    }
}

fn origin_allowed(headers: &HeaderMap) -> bool {
    headers.get(header::ORIGIN).is_none_or(|origin| {
        origin.to_str().ok().is_some_and(|text| {
            let Ok(url) = url::Url::parse(text) else {
                return false;
            };
            matches!(url.scheme(), "http" | "https")
                && matches!(url.path(), "" | "/")
                && url.query().is_none()
                && url.fragment().is_none()
                && url.username().is_empty()
                && url.password().is_none()
                && url
                    .host_str()
                    .is_some_and(|host| matches!(host, "localhost" | "127.0.0.1" | "::1"))
        })
    })
}

fn authorized(headers: &HeaderMap, token: &str) -> bool {
    if token.is_empty() || !origin_allowed(headers) {
        return false;
    }
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .is_some_and(|presented| constant_time_eq(presented.as_bytes(), token.as_bytes()))
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

fn error_payload(error: &CommandError, tool: Option<&str>) -> Value {
    let scope = tool
        .and_then(|name| catalog::registry().lookup(name))
        .map(|spec| spec.scope);
    let retryable = match error.code {
        ErrorCode::Busy => true,
        ErrorCode::Timeout => scope == Some(Scope::Read),
        other => matches!(other.as_str(), "FRONTEND_NOT_READY" | "RATE_LIMITED"),
    };
    let mut details = json!({});
    if let (Some(tool), Some(_)) = (tool, scope) {
        details["tool"] = json!(tool);
    }
    json!({"code":error.code.as_str(),"message":error.message,"retryable":retryable,"details":details})
}

fn error_response(error: &CommandError, tool: Option<&str>) -> Value {
    json!({
        "content": [{"type":"text","text":error.message}],
        "structuredContent": {"error":error_payload(error, tool)},
        "isError":true
    })
}

fn unauthorized_list() -> (StatusCode, Json<Value>) {
    let error = CommandError::new(
        ErrorCode::Unauthorized,
        "Invalid local automation credentials",
    );
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({"error":error_payload(&error, None)})),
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

fn envelope_options(call: &ToolCall) -> Result<(bool, Option<String>), CommandError> {
    let dry_run = match &call.dry_run {
        Value::Null => false,
        Value::Bool(value) => *value,
        _ => return Err(CommandError::invalid_argument("dryRun must be a boolean")),
    };
    let key = match &call.idempotency_key {
        Value::Null => None,
        Value::String(value) => Some(value.clone()),
        _ => {
            return Err(CommandError::invalid_argument(
                "idempotencyKey must be a string",
            ))
        }
    };
    Ok((dry_run, key))
}

async fn call_tool(
    State(state): State<HttpState>,
    headers: HeaderMap,
    call: Result<Json<ToolCall>, axum::extract::rejection::JsonRejection>,
) -> impl IntoResponse {
    let Some(principal) = credential_scope(&state.tokens, &headers) else {
        let error = CommandError::new(ErrorCode::Unauthorized, "Unauthorized");
        return (StatusCode::UNAUTHORIZED, Json(error_response(&error, None)));
    };
    let call = match call {
        Ok(Json(call)) => call,
        Err(rejection) => {
            let error = CommandError::invalid_argument(rejection.body_text());
            return (rejection.status(), Json(error_response(&error, None)));
        }
    };
    let name = call.name.clone();
    let (dry_run, idempotency_key) = match envelope_options(&call) {
        Ok(options) => options,
        Err(error) => return (StatusCode::OK, Json(error_response(&error, Some(&name)))),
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
                if let Some(tools) = result["tools"].as_array_mut() {
                    tools.retain(|tool| {
                        principal.allows(tool["scope"].as_str().and_then(Scope::parse))
                    });
                }
                result["credentialScope"] = json!(principal.as_str());
            }
            json!({"content":[{"type":"text","text":result.to_string()}],"structuredContent":{"result":result},"isError":false})
        }
        Err(error) => error_response(&error, Some(&name)),
    };
    (StatusCode::OK, Json(response))
}
