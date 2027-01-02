//! Version negotiation for the daemon (see `burrata_core::api_version`).
//!
//! Every response carries `X-Burrata-Server`. A request that declares its
//! version in `X-Burrata-Client` and is below the daemon's minimum client
//! contract is refused with HTTP 426 and a clear "update needed" message;
//! clients that send no header (curl, scripts, older builds) are served.
use axum::{
    body::Body,
    extract::Request,
    http::{header, HeaderValue, StatusCode},
    middleware::Next,
    response::Response,
};
use burrata_core::api_version::{
    self, ClientInfo, Compatibility, ServerInfo, CLIENT_HEADER, SERVER_HEADER, UPDATE_NEEDED_CODE,
};

/// This daemon: the app version (from `src-tauri/Cargo.toml`), the git build
/// id and the contract versions.
pub fn server_info() -> ServerInfo {
    ServerInfo {
        app_version: env!("BURRATA_APP_VERSION").to_owned(),
        build_id: env!("BURRATA_BUILD_ID").to_owned(),
        contract_version: api_version::CONTRACT_VERSION,
        min_client_contract: api_version::MIN_CLIENT_CONTRACT,
    }
}

/// The `server` object of `get_capabilities`.
pub fn server_json() -> serde_json::Value {
    let info = server_info();
    serde_json::json!({
        "appVersion": info.app_version,
        "buildId": info.build_id,
        "contractVersion": info.contract_version,
        "minClientContract": info.min_client_contract,
    })
}

pub async fn negotiate(request: Request, next: Next) -> Response {
    crate::quit::note_activity();
    let server = server_info();
    // Exact version and build only go back to a caller that presented a
    // credential and was not refused; everyone else sees the contract range.
    let credentialed = request.headers().contains_key(header::AUTHORIZATION)
        || request.headers().contains_key(header::COOKIE);
    let refusal = request
        .headers()
        .get(CLIENT_HEADER)
        .and_then(|value| value.to_str().ok())
        .and_then(ClientInfo::parse)
        .and_then(|client| match api_version::check(&client, &server) {
            Compatibility::UpdateNeeded(message) => Some(message),
            _ => None,
        });
    let mut response = match refusal {
        Some(message) => {
            let body = serde_json::json!({
                "ok": false,
                "isError": true,
                "error": {"code": UPDATE_NEEDED_CODE, "message": message}
            });
            Response::builder()
                .status(StatusCode::UPGRADE_REQUIRED)
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::CACHE_CONTROL, "no-store")
                .body(Body::from(body.to_string()))
                .expect("update-needed response")
        }
        None => next.run(request).await,
    };
    let identified = credentialed
        && !matches!(
            response.status(),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::UPGRADE_REQUIRED
        );
    let text = if identified {
        server.header_value()
    } else {
        server.public_header_value()
    };
    if let Ok(value) = HeaderValue::from_str(&text) {
        response.headers_mut().insert(SERVER_HEADER, value);
    }
    response
}
