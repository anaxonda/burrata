//! When a daemon the CLI started goes away again: `burrata-cli stop`, or half an hour with
//! nothing playing, no download running and no request (the rule of "Keep playing when the
//! window is closed"). A daemon run as a service never quits by itself.
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::{
    http::{header, HeaderMap, StatusCode},
    routing::post,
    Json, Router,
};
use serde_json::json;
use tokio::sync::Notify;

/// When the player was last wanted: a request, or sound or work seen by the idle check.
static LAST_ACTIVITY: Mutex<Option<Instant>> = Mutex::new(None);

pub(crate) fn note_activity() {
    *LAST_ACTIVITY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Instant::now());
}

pub(crate) fn last_activity() -> Option<Instant> {
    *LAST_ACTIVITY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) fn active_within(limit: Duration) -> bool {
    LAST_ACTIVITY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .is_some_and(|last| last.elapsed() < limit)
}

/// For the loopback listener only, behind the full token.
pub(crate) fn router(full_token: String, quit: Arc<Notify>) -> Router {
    Router::new().route(
        "/automation/quit",
        post(move |headers: HeaderMap| {
            let allowed = may_quit(&headers, &full_token);
            let quit = quit.clone();
            async move {
                if !allowed {
                    return (StatusCode::UNAUTHORIZED, Json(json!({"quitting": false})));
                }
                quit.notify_one();
                (StatusCode::ACCEPTED, Json(json!({"quitting": true})))
            }
        }),
    )
}

/// A web page cannot send this: browsers add `Origin` to a cross-site post, and a page that
/// points its own name at this machine sends that name as `Host`.
fn may_quit(headers: &HeaderMap, full_token: &str) -> bool {
    !headers.contains_key(header::ORIGIN)
        && headers
            .get(header::HOST)
            .and_then(|value| value.to_str().ok())
            .is_some_and(loopback_host)
        && headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .is_some_and(|token| {
                burrata_service::auth::constant_time_eq(token.as_bytes(), full_token.as_bytes())
            })
}

fn loopback_host(host: &str) -> bool {
    let name = match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|byte| byte.is_ascii_digit()) => name,
        _ => host,
    };
    matches!(name, "127.0.0.1" | "localhost" | "[::1]")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_full_token_from_this_machine_and_no_web_page_may_quit() {
        let mut headers = HeaderMap::new();
        assert!(!may_quit(&headers, "full"));
        headers.insert(header::AUTHORIZATION, "Bearer read".parse().unwrap());
        assert!(!may_quit(&headers, "full"));
        headers.insert(header::AUTHORIZATION, "Bearer full".parse().unwrap());
        assert!(!may_quit(&headers, "full"), "no Host");
        for foreign in [
            "evil.example",
            "127.0.0.1.evil.example:80",
            "203.0.113.5:80",
        ] {
            headers.insert(header::HOST, foreign.parse().unwrap());
            assert!(!may_quit(&headers, "full"), "{foreign}");
        }
        for local in ["localhost:9", "[::1]:9", "127.0.0.1:9"] {
            headers.insert(header::HOST, local.parse().unwrap());
            assert!(may_quit(&headers, "full"), "{local}");
        }
        headers.insert(header::ORIGIN, "http://evil.example".parse().unwrap());
        assert!(!may_quit(&headers, "full"));
    }
}
