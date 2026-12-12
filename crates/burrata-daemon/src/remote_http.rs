//! The HTTPS listener's routes: the same automation API as [`crate::http`],
//! for network clients.
//!
//! Differences from the loopback listener: the discovery tokens are not
//! accepted (only minted device tokens), there is no `Origin` rule (tokens are
//! sent explicitly, never ambient), the token's tier and the remote policy
//! ([`crate::remote`]) filter listings and gate calls, deletions are two-step,
//! the event streams are stripped of local paths and private URLs, and every
//! call is audited with the token's name. `/v1/tokens` is not mounted.
use crate::{
    remote::{Confirmations, RemotePolicy, Verdict},
    service::DaemonService,
    tokens::{Device, Tier, TokenStore},
};
use axum::{
    extract::{DefaultBodyLimit, State},
    http::{header, HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use burrata_service::{
    catalog, envelope, envelope::ToolCall, events::EventBus, events_http, CommandError, ErrorCode,
    Principal, Request,
};
use serde_json::{json, Value};
use std::sync::Arc;

const REQUEST_BODY_LIMIT: usize =
    burrata_providers::discovery::MAX_DISCOVERY_CURSOR_LENGTH + 64 * 1024;

/// The gated, audited device-token API. One instance is shared by the network
/// listener and by the loopback listener's cookie sessions, so both apply the
/// same tiers, remote-manage rule and confirmation store.
#[derive(Clone)]
pub struct RemoteState {
    service: Arc<DaemonService>,
    devices: Arc<TokenStore>,
    policy: RemotePolicy,
    confirmations: Arc<Confirmations>,
    signer: Arc<crate::stream::StreamSigner>,
}

impl RemoteState {
    pub fn new(
        service: Arc<DaemonService>,
        devices: Arc<TokenStore>,
        policy: RemotePolicy,
        signer: Arc<crate::stream::StreamSigner>,
    ) -> Self {
        Self {
            service,
            devices,
            signer,
            policy,
            confirmations: Arc::new(Confirmations::default()),
        }
    }

    /// The device behind a bearer token or, for the served web UI, the
    /// session cookie.
    pub fn service(&self) -> &Arc<DaemonService> {
        &self.service
    }

    pub fn signer(&self) -> &Arc<crate::stream::StreamSigner> {
        &self.signer
    }

    pub fn device(&self, headers: &HeaderMap) -> Option<Device> {
        device(self, headers)
    }
}

pub fn router(bus: Arc<EventBus>, state: RemoteState) -> Router {
    let events_state = state.clone();
    // Streaming accepts device tokens, cookie sessions and signed links.
    let stream_service = state.service.clone();
    let stream_devices = state.devices.clone();
    let stream_signer = state.signer.clone();
    let auth: events_http::Authenticator =
        Arc::new(move |headers| device(&events_state, headers).is_some());
    let revocation = revocation_watch(state.clone());
    Router::new()
        .route("/automation/tools", get(list_tools))
        .route("/automation/call", post(call_tool))
        .route("/v1/tools", get(list_tools))
        .route("/v1/call", post(call_tool))
        .route("/v1/commands", get(list_commands))
        .with_state(state)
        .layer(DefaultBodyLimit::max(REQUEST_BODY_LIMIT))
        .merge(events_http::router_revocable(
            bus,
            auth,
            events_http::HEARTBEAT,
            events_http::Privacy::Remote,
            Some(revocation),
        ))
        .merge(crate::stream::router(
            stream_service,
            crate::stream::device_authorizer(stream_devices),
            stream_signer,
        ))
}

/// Event connections end the moment their device is revoked or expires.
pub fn revocation_watch(state: RemoteState) -> events_http::Revocation {
    Arc::new(move |headers| {
        let device = device(&state, headers)?;
        let devices = state.devices.clone();
        Some(Box::pin(
            async move { devices.wait_revoked(&device.id).await },
        ))
    })
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}

fn device(state: &RemoteState, headers: &HeaderMap) -> Option<Device> {
    call_device(state, headers).filter(|d| d.tier != crate::tokens::Tier::Downloads)
}

fn call_device(state: &RemoteState, headers: &HeaderMap) -> Option<Device> {
    let device = match bearer(headers) {
        Some(token) => state.devices.authenticate(token),
        None => state
            .devices
            .authenticate(&crate::web::session_cookie(headers)?),
    }?;
    (!device.is_party_guest() || state.service.party.touch(&device.id)).then_some(device)
}

fn unauthorized_list() -> (StatusCode, Json<Value>) {
    (
        StatusCode::UNAUTHORIZED,
        Json(envelope::unauthorized_list_body()),
    )
}

fn listing(state: &RemoteState, headers: &HeaderMap, detailed: bool) -> (StatusCode, Json<Value>) {
    let Some(device) = device(state, headers) else {
        return unauthorized_list();
    };
    let tools: Vec<Value> = catalog::registry()
        .list()
        .iter()
        .filter(|spec| !spec.drives_ui() && state.policy.visible_to(&device, spec))
        .map(|spec| {
            if detailed {
                spec.command_definition()
            } else {
                spec.tool_definition()
            }
        })
        .collect();
    (StatusCode::OK, Json(json!({"tools":tools})))
}

async fn list_tools(State(state): State<RemoteState>, headers: HeaderMap) -> impl IntoResponse {
    listing(&state, &headers, false)
}

async fn list_commands(State(state): State<RemoteState>, headers: HeaderMap) -> impl IntoResponse {
    listing(&state, &headers, true)
}

/// `/v1/tools` and `/v1/commands` for the loopback listener's cookie sessions.
pub fn listing_response(
    state: &RemoteState,
    headers: &HeaderMap,
    detailed: bool,
) -> (StatusCode, Json<Value>) {
    listing(state, headers, detailed)
}

fn principal_for(device: &Device, tool: &str) -> Principal {
    // A party guest's token is read-only, but the party tools it may call
    // are control-scoped (the policy gate already allowed exactly those).
    if device.is_party_guest() && crate::party::is_guest_tool(tool) {
        Principal::Full
    } else if device.tier == Tier::Read {
        Principal::ReadOnly
    } else {
        Principal::Full
    }
}

/// The call after the gate: dispatch (or the first step of a deletion).
async fn gated_call(
    state: &RemoteState,
    device: &Device,
    call: &ToolCall,
    dry_run: bool,
    idempotency_key: Option<String>,
) -> Result<Value, CommandError> {
    // A download link must terminate at a standalone daemon. Never
    // forward a network request through another desktop's paired profile.
    if (call.name == "download_on_server"
        || (call.name == "list_download_operations" && call.arguments["linked"] == true))
        && state.service.ctx.downloads.destination() != "server"
    {
        return Err(CommandError::invalid_argument(
            "Pair a standalone download server",
        ));
    }
    if device.tier == Tier::Downloads
        && call.name == "list_download_operations"
        && call.arguments["linked"] != true
    {
        return Err(CommandError::invalid_argument(
            "Download links require linked=true",
        ));
    }
    let confirmation = call.confirmation()?;
    if idempotency_key
        .as_ref()
        .is_some_and(|key| key.len() + device.id.len() + 1 > burrata_service::IDEMPOTENCY_KEY_MAX)
    {
        return Err(CommandError::invalid_argument(
            "idempotencyKey is too long for a network client (at most 119 characters)",
        ));
    }
    // Catastrophic actions are refused by name, whether or not this build
    // knows a command of that name.
    if crate::remote::is_catastrophic(&call.name) {
        return Err(CommandError::new(
            ErrorCode::RemoteForbidden,
            format!(
                "{} is never available to remote clients; run it on the device",
                call.name
            ),
        ));
    }
    let spec = catalog::registry().lookup(&call.name);
    let mut preview_needed = false;
    if let Some(spec) = spec {
        let verdict = state.policy.check_device(device, spec)?;
        // A party guest sees the host's library only when the host shares it.
        if device.is_party_guest() && crate::party::is_library_read_tool(&spec.name) {
            crate::party::check_library_access(
                &crate::party::current_settings(&state.service.ctx),
                true,
                &spec.name,
            )?;
        }
        // Network clients never get local paths or provenance, whatever tier.
        if spec.name == "query_tracks" {
            burrata_service::policy::check_query_tracks(Principal::ReadOnly, &call.arguments)?;
        }
        if verdict == Verdict::NeedsConfirmation {
            if dry_run {
                preview_needed = true;
            } else {
                state.confirmations.consume(
                    confirmation.as_deref(),
                    device,
                    &call.name,
                    &call.arguments,
                )?;
            }
        }
    }
    let request = |dry_run: bool| Request {
        name: call.name.clone(),
        arguments: call.arguments.clone(),
        principal: principal_for(device, &call.name),
        dry_run,
        // Replay caches are keyed per principal class, so scope the key to
        // the device: one device's key never replays another's result.
        idempotency_key: idempotency_key
            .as_ref()
            .map(|key| format!("{}:{key}", device.id)),
    };
    if preview_needed {
        let spec = spec.expect("a deletion has a spec");
        let preview = if spec.dry_run {
            Some(
                catalog::registry()
                    .dispatch(
                        state.service.as_ref(),
                        &state.service.idempotency,
                        request(true),
                    )
                    .await?,
            )
        } else {
            None
        };
        let token = state
            .confirmations
            .issue(device, &call.name, &call.arguments);
        return Ok(json!({
            "dryRun": true,
            "requiresConfirmation": true,
            "tool": call.name,
            "confirmationToken": token,
            "expiresInSeconds": crate::remote::CONFIRMATION_TTL.as_secs(),
            "preview": preview,
            "next": "repeat the call without dryRun and with this confirmationToken to delete"
        }));
    }
    // The party tools learn who is asking from the device, never from the
    // arguments.
    let mut result = crate::party::CALLER
        .scope(
            device.clone(),
            catalog::registry().dispatch(
                state.service.as_ref(),
                &state.service.idempotency,
                request(dry_run),
            ),
        )
        .await?;
    if call.name == "get_capabilities" {
        narrow_capabilities(state, device, &mut result);
    }
    if device.is_guest() && call.name == "get_settings" {
        crate::remote::guest_settings(&mut result);
    }
    Ok(result)
}

fn narrow_capabilities(state: &RemoteState, device: &Device, result: &mut Value) {
    if let Some(tools) = result["tools"].as_array_mut() {
        tools.retain(|tool| {
            tool["name"]
                .as_str()
                .and_then(|name| catalog::registry().lookup(name))
                .is_some_and(|spec| state.policy.visible_to(device, spec))
        });
    }
    result["credentialScope"] = json!(device.tier.as_str());
    result["guest"] = json!(device.is_guest());
    result["remote"] = json!(true);
    result["remoteManage"] = json!(state.policy.remote_manage);
}

async fn call_tool(
    State(state): State<RemoteState>,
    headers: HeaderMap,
    call: Result<Json<ToolCall>, axum::extract::rejection::JsonRejection>,
) -> impl IntoResponse {
    call_response(&state, &headers, call).await
}

/// One `/v1/call`: also used by the loopback listener for cookie sessions.
pub async fn call_response(
    state: &RemoteState,
    headers: &HeaderMap,
    call: Result<Json<ToolCall>, axum::extract::rejection::JsonRejection>,
) -> (StatusCode, Json<Value>) {
    let Some(device) = call_device(state, headers) else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(envelope::unauthorized_call_body()),
        );
    };
    // A cookie is ambient: a cross-site form could send it. The custom header
    // cannot be set by a plain form, and SameSite=Strict covers the rest.
    if bearer(headers).is_none() && !crate::web::csrf_header_present(headers) {
        return (
            StatusCode::FORBIDDEN,
            Json(envelope::command_error_response(
                &CommandError::new(
                    ErrorCode::RemoteForbidden,
                    "browser sessions must send the X-Burrata-Request: 1 header",
                ),
                None,
            )),
        );
    }
    let state = state.clone();
    let call = match call {
        Ok(Json(call)) => call,
        Err(rejection) => {
            let error = CommandError::invalid_argument(rejection.body_text());
            state
                .service
                .remote_audit
                .record(&device, "?", false, error.code.as_str(), true);
            return (
                rejection.status(),
                Json(envelope::command_error_response(&error, None)),
            );
        }
    };
    let name = call.name.clone();
    let (dry_run, key) = match call.options() {
        Ok(options) => options,
        Err(error) => {
            state
                .service
                .remote_audit
                .record(&device, &name, false, error.code.as_str(), true);
            return (
                StatusCode::OK,
                Json(envelope::command_error_response(&error, Some(&name))),
            );
        }
    };
    let outcome = gated_call(&state, &device, &call, dry_run, key).await;
    let (code, durable) = match &outcome {
        Ok(value) if value["requiresConfirmation"] == json!(true) => ("CONFIRMATION_ISSUED", true),
        Ok(_) => (
            "OK",
            // Reads stay in the ring; anything that can change state is also
            // written to the durable log.
            catalog::registry()
                .lookup(&name)
                .is_none_or(|spec| spec.scope != burrata_service::Scope::Read),
        ),
        Err(error) => (error.code.as_str(), true),
    };
    state
        .service
        .remote_audit
        .record(&device, &name, dry_run, code, durable);
    let response = match outcome {
        Ok(result) => envelope::success_response(result),
        Err(error) => envelope::command_error_response(&error, Some(&name)),
    };
    (StatusCode::OK, Json(response))
}
