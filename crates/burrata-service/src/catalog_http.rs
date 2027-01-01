//! Conditional detailed listings for authenticated loopback automation.
use std::sync::OnceLock;

use axum::{
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::{catalog, policy::Permissions, CommandSpec};

pub const AVAILABLE_TOOLS_HEADER: &str = "x-burrata-available-tools";

/// Only opt-in clients request the effective local dispatch tiers.
pub fn listing_permissions<E>(
    headers: &HeaderMap,
    load: impl FnOnce() -> Result<Permissions, E>,
) -> Result<Option<Permissions>, StatusCode> {
    if headers
        .get(AVAILABLE_TOOLS_HEADER)
        .is_some_and(|value| value == "1")
    {
        load()
            .map(Some)
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)
    } else {
        Ok(None)
    }
}

fn catalog_digest() -> &'static [u8; 32] {
    static DIGEST: OnceLock<[u8; 32]> = OnceLock::new();
    DIGEST.get_or_init(|| {
        let definitions: Vec<_> = catalog::registry()
            .list()
            .iter()
            .map(CommandSpec::command_definition)
            .collect();
        Sha256::digest(json!({ "tools": definitions }).to_string().as_bytes()).into()
    })
}

/// Build the listing only after the caller authenticates. The visibility predicate
/// must cover all per-request scope and host settings that affect the response.
pub fn detailed_listing(headers: &HeaderMap, visible: impl Fn(&CommandSpec) -> bool) -> Response {
    let specs = catalog::registry().list();
    let visibility: Vec<u8> = specs.iter().map(|spec| u8::from(visible(spec))).collect();

    // Detailed definitions are static within a process. Only the visible
    // subset needs hashing on each request, so unchanged polls clone no schemas.
    let mut digest = Sha256::new();
    digest.update(catalog_digest());
    digest.update(&visibility);
    let tag = format!("\"{:x}\"", digest.finalize());
    let validators = headers.get_all(header::IF_NONE_MATCH);
    let mut validators = validators.iter();
    let matches = validators
        .next()
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.strip_prefix("W/").unwrap_or(value) == tag)
        && validators.next().is_none();

    let mut response = if matches {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        let tools: Vec<Value> = specs
            .iter()
            .zip(visibility)
            .filter(|(_, allowed)| *allowed == 1)
            .map(|(spec, _)| spec.command_definition())
            .collect();
        Json(json!({ "tools": tools })).into_response()
    };
    let response_headers = response.headers_mut();
    response_headers.insert(
        header::ETAG,
        HeaderValue::from_str(&format!("W/{tag}")).expect("catalog digest is a valid entity tag"),
    );
    response_headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
    response_headers.insert(
        header::VARY,
        HeaderValue::from_static("Authorization, X-Burrata-Available-Tools"),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Principal;
    use axum::body::to_bytes;

    #[tokio::test]
    async fn current_visibility_controls_the_tag_and_preserves_the_detailed_response() {
        let visibility = |principal: Principal, ui_control: bool| {
            move |spec: &CommandSpec| {
                principal.allows(Some(spec.scope)) && (ui_control || !spec.drives_ui())
            }
        };
        let headers = HeaderMap::new();
        let full = detailed_listing(&headers, visibility(Principal::Full, true));
        assert_eq!(full.status(), StatusCode::OK);
        let full_tag = full.headers()[header::ETAG].clone();
        let expected: Vec<_> = catalog::registry()
            .list()
            .iter()
            .map(CommandSpec::command_definition)
            .collect();
        let body = to_bytes(full.into_body(), usize::MAX).await.unwrap();
        assert_eq!(
            body.as_ref(),
            json!({ "tools": expected }).to_string().as_bytes()
        );

        let mut conditional = HeaderMap::new();
        conditional.insert(header::IF_NONE_MATCH, full_tag.clone());
        let unchanged = detailed_listing(&conditional, visibility(Principal::Full, true));
        assert_eq!(unchanged.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(unchanged.headers()[header::ETAG], full_tag);
        assert!(to_bytes(unchanged.into_body(), 0).await.unwrap().is_empty());

        for (principal, ui_control) in [(Principal::ReadOnly, true), (Principal::Full, false)] {
            let narrowed = detailed_listing(&conditional, visibility(principal, ui_control));
            assert_eq!(narrowed.status(), StatusCode::OK);
            assert_ne!(narrowed.headers()[header::ETAG], full_tag);
            let actual = to_bytes(narrowed.into_body(), usize::MAX).await.unwrap();
            let tools: Vec<_> = catalog::registry()
                .list()
                .iter()
                .filter(|spec| visibility(principal, ui_control)(spec))
                .map(CommandSpec::command_definition)
                .collect();
            assert_eq!(
                actual.as_ref(),
                json!({ "tools": tools }).to_string().as_bytes()
            );
        }
    }

    #[test]
    fn malformed_conditional_headers_leave_the_normal_listing_available() {
        let full = detailed_listing(&HeaderMap::new(), |_| true);
        let tag = full.headers()[header::ETAG].clone();
        let mut headers = HeaderMap::new();
        headers.insert(
            header::IF_NONE_MATCH,
            HeaderValue::from_str(&format!("{} broken", tag.to_str().unwrap())).unwrap(),
        );
        assert_eq!(
            detailed_listing(&headers, |_| true).status(),
            StatusCode::OK
        );

        headers.insert(header::IF_NONE_MATCH, tag.clone());
        headers.append(header::IF_NONE_MATCH, tag);
        assert_eq!(
            detailed_listing(&headers, |_| true).status(),
            StatusCode::OK
        );
    }
}
