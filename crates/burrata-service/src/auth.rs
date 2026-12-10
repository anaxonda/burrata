//! Bearer-token and `Origin` rules for the automation HTTP surface, shared by
//! the desktop app and the headless daemon.
use crate::Principal;
use axum::http::{header, HeaderMap};

/// Whether the request's `Origin` (if any) is a local page. The desktop app's
/// own webview is only allowed when `tauri_webview` is set.
pub fn origin_allowed(headers: &HeaderMap, tauri_webview: bool) -> bool {
    headers.get(header::ORIGIN).is_none_or(|origin| {
        origin.to_str().ok().is_some_and(|text| {
            if tauri_webview && text == "tauri://localhost" {
                return true;
            }
            let Ok(url) = url::Url::parse(text) else {
                return false;
            };
            matches!(url.scheme(), "http" | "https")
                && matches!(url.path(), "" | "/")
                && url.query().is_none()
                && url.fragment().is_none()
                && url.username().is_empty()
                && url.password().is_none()
                && url.host_str().is_some_and(|host| {
                    matches!(host, "localhost" | "127.0.0.1" | "::1")
                        || (tauri_webview && host == "tauri.localhost")
                })
        })
    })
}

/// A non-empty bearer token presented from an allowed origin.
pub fn authorized(headers: &HeaderMap, token: &str, tauri_webview: bool) -> bool {
    if token.is_empty() || !origin_allowed(headers, tauri_webview) {
        return false;
    }
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .is_some_and(|presented| constant_time_eq(presented.as_bytes(), token.as_bytes()))
}

/// Which credential the request carries. Empty or equal tokens never
/// authenticate the read-only tier.
pub fn credential_principal(
    headers: &HeaderMap,
    full: &str,
    read_only: &str,
    tauri_webview: bool,
) -> Option<Principal> {
    if authorized(headers, full, tauri_webview) {
        Some(Principal::Full)
    } else if read_only != full && authorized(headers, read_only, tauri_webview) {
        Some(Principal::ReadOnly)
    } else {
        None
    }
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins_and_tokens() {
        let mut headers = HeaderMap::new();
        assert!(origin_allowed(&headers, false));
        headers.insert("origin", "tauri://localhost".parse().unwrap());
        assert!(!origin_allowed(&headers, false));
        assert!(origin_allowed(&headers, true));
        headers.insert("origin", "http://localhost.attacker.test".parse().unwrap());
        assert!(!origin_allowed(&headers, true));
        headers.remove("origin");
        headers.insert("authorization", "Bearer abc".parse().unwrap());
        assert_eq!(
            credential_principal(&headers, "abc", "def", false),
            Some(Principal::Full)
        );
        assert_eq!(
            credential_principal(&headers, "x", "abc", false),
            Some(Principal::ReadOnly)
        );
        assert_eq!(
            credential_principal(&headers, "abc", "abc", false),
            Some(Principal::Full)
        );
        assert_eq!(credential_principal(&headers, "", "", false), None);
    }
}
