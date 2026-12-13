//! The error contract of the provider operations, kept byte for byte from the Node
//! workers: codes, messages, the phase and status suffixes, and the credential-shape check
//! applied to every outgoing result.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    Input,
    Auth,
    Verify,
    Rate,
    ApiDenied,
    NotFound,
    ProviderChanged,
    CursorResetRequired,
    Deadline,
    Provider,
    CreationOutcomeUnknown,
    OutcomeUnknown,
}

impl ErrorKind {
    pub fn code_and_message(self) -> (&'static str, &'static str) {
        match self {
            ErrorKind::Input => ("UNSUPPORTED", "The Spotify worker request is invalid."),
            ErrorKind::Auth => (
                "SIGN_IN_REQUIRED",
                "Spotify authentication is unavailable. Sign in again and retry.",
            ),
            ErrorKind::Verify => (
                "VERIFICATION_REQUIRED",
                "Spotify requires verification. Complete it in the browser and retry.",
            ),
            ErrorKind::Rate => (
                "RATE_LIMITED",
                "Spotify is rate limiting requests. Try again shortly.",
            ),
            ErrorKind::ApiDenied => (
                "API_DENIED",
                "Spotify denied catalog access for this session or application.",
            ),
            ErrorKind::NotFound => (
                "TRACK_NOT_FOUND",
                "Spotify does not expose this catalog item through the current API.",
            ),
            ErrorKind::ProviderChanged => (
                "PROVIDER_CHANGED",
                "Spotify returned a response that did not match the requested catalog item.",
            ),
            ErrorKind::CursorResetRequired => (
                "CURSOR_RESET_REQUIRED",
                "The Spotify profile cursor expired or changed. Refresh the profile and start again.",
            ),
            ErrorKind::Deadline => (
                "REQUEST_TIMEOUT",
                "The Spotify request timed out. Try again shortly.",
            ),
            ErrorKind::Provider => (
                "PROVIDER_CHANGED",
                "Spotify returned an unsupported response.",
            ),
            ErrorKind::CreationOutcomeUnknown => (
                "OUTCOME_UNKNOWN",
                "Spotify playlist creation may have succeeded. Do not retry creation; inspect the provider library.",
            ),
            ErrorKind::OutcomeUnknown => (
                "OUTCOME_UNKNOWN",
                "Spotify may have received playlist changes. Refresh the playlist before trying again.",
            ),
        }
    }
}

/// The catalog GraphQL operation names that may appear in an error.
pub const CATALOG_GRAPHQL_OPERATIONS: &[&str] = &[
    "queryArtistMinimal",
    "queryArtistDiscographyAll",
    "getAlbum",
    "queryAlbumTracks",
    "getListsContents",
    "queryNpvArtist",
];

#[derive(Debug, Clone, Default)]
pub struct Diagnostics {
    pub phase: String,
    pub http_status: Option<u16>,
    pub retry_after_seconds: Option<u32>,
    pub operation_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderError {
    pub code: &'static str,
    pub message: String,
    pub phase: Option<String>,
    pub operation_name: Option<String>,
    pub http_status: Option<u16>,
    pub retry_after_seconds: Option<u32>,
}

fn phase_is_valid(phase: &str) -> bool {
    (1..=40).contains(&phase.len()) && phase.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
}

/// Builds the error the workers returned for a failure.
pub fn fail(kind: ErrorKind, diagnostics: Option<&Diagnostics>) -> ProviderError {
    let (code, message) = kind.code_and_message();
    let mut error = ProviderError {
        code,
        message: message.to_owned(),
        phase: None,
        operation_name: None,
        http_status: None,
        retry_after_seconds: None,
    };
    let Some(d) = diagnostics else { return error };
    if d.phase != "worker_start" && phase_is_valid(&d.phase) {
        error.phase = Some(d.phase.clone());
        if kind == ErrorKind::Rate && d.phase == "owner_profile" {
            error.message =
                "Spotify temporarily limited profile browsing. Try again shortly.".into();
            if let Some(seconds) = d.retry_after_seconds {
                error.message = format!(
                    "Spotify temporarily limited profile browsing. Try again in {seconds} seconds."
                );
            }
        } else {
            error.message.push_str(&format!(" (phase={}", d.phase));
            if let Some(status) = d.http_status {
                error.message.push_str(&format!(", HTTP {status}"));
            }
            error.message.push(')');
            if let Some(seconds) = d.retry_after_seconds {
                error
                    .message
                    .push_str(&format!(" (retry-after={seconds}s)"));
            }
        }
    }
    if d.phase == "catalog_graphql" {
        if let Some(name) = d
            .operation_name
            .as_deref()
            .filter(|name| CATALOG_GRAPHQL_OPERATIONS.contains(name))
        {
            error.operation_name = Some(name.to_owned());
        }
    }
    error.http_status = d.http_status;
    error.retry_after_seconds = d.retry_after_seconds;
    error
}

/// True when text looks like it carries a credential: a bearer token, a token or cookie
/// field name, or a Spotify cookie. Results that match are replaced by an error.
pub fn contains_credential_shape(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if ["accesstoken", "cookieheader", "sp_dc=", "sp_key="]
        .iter()
        .any(|needle| lower.contains(needle))
    {
        return true;
    }
    let bytes = lower.as_bytes();
    let mut from = 0;
    while let Some(at) = lower[from..].find("bearer") {
        let after = from + at + "bearer".len();
        let rest = &bytes[after..];
        let spaces = rest.iter().take_while(|b| b.is_ascii_whitespace()).count();
        if spaces > 0 {
            let token = rest[spaces..]
                .iter()
                .take_while(|b| {
                    b.is_ascii_alphanumeric() || matches!(**b, b'.' | b'_' | b'~' | b'-')
                })
                .count();
            if token >= 8 {
                return true;
            }
        }
        from = after;
    }
    for field in ["\"secret\"", "\"authorization\"", "\"cookie\""] {
        let mut from = 0;
        while let Some(at) = lower[from..].find(field) {
            let after = from + at + field.len();
            if lower[after..].trim_start().starts_with(':') {
                return true;
            }
            from = after;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diagnostics(phase: &str, status: Option<u16>, retry: Option<u32>) -> Diagnostics {
        Diagnostics {
            phase: phase.into(),
            http_status: status,
            retry_after_seconds: retry,
            operation_name: None,
        }
    }

    #[test]
    fn messages_match_the_worker_table_and_suffix_rules() {
        let plain = fail(ErrorKind::Auth, None);
        assert_eq!(plain.code, "SIGN_IN_REQUIRED");
        assert_eq!(
            plain.message,
            "Spotify authentication is unavailable. Sign in again and retry."
        );
        let phased = fail(
            ErrorKind::Rate,
            Some(&diagnostics("search", Some(429), Some(7))),
        );
        assert_eq!(
            phased.message,
            "Spotify is rate limiting requests. Try again shortly. (phase=search, HTTP 429) (retry-after=7s)"
        );
        assert_eq!(
            (phased.http_status, phased.retry_after_seconds),
            (Some(429), Some(7))
        );
        // The worker_start phase and malformed phases add nothing.
        for phase in ["worker_start", "Bad Phase", "", &"a".repeat(41)] {
            let error = fail(ErrorKind::Provider, Some(&diagnostics(phase, None, None)));
            assert_eq!(
                error.message, "Spotify returned an unsupported response.",
                "{phase}"
            );
            assert!(error.phase.is_none());
        }
    }

    #[test]
    fn profile_rate_limits_have_their_own_wording() {
        let waiting = fail(
            ErrorKind::Rate,
            Some(&diagnostics("owner_profile", Some(429), Some(30))),
        );
        assert_eq!(
            waiting.message,
            "Spotify temporarily limited profile browsing. Try again in 30 seconds."
        );
        let unknown = fail(
            ErrorKind::Rate,
            Some(&diagnostics("owner_profile", None, None)),
        );
        assert_eq!(
            unknown.message,
            "Spotify temporarily limited profile browsing. Try again shortly."
        );
    }

    #[test]
    fn only_known_catalog_operations_are_named() {
        let mut d = diagnostics("catalog_graphql", Some(403), None);
        d.operation_name = Some("getAlbum".into());
        assert_eq!(
            fail(ErrorKind::ApiDenied, Some(&d))
                .operation_name
                .as_deref(),
            Some("getAlbum")
        );
        d.operation_name = Some("somethingElse".into());
        assert!(fail(ErrorKind::ApiDenied, Some(&d))
            .operation_name
            .is_none());
    }

    #[test]
    fn unknown_outcomes_say_not_to_retry() {
        assert!(fail(ErrorKind::CreationOutcomeUnknown, None)
            .message
            .contains("Do not retry creation"));
        assert_eq!(
            fail(ErrorKind::OutcomeUnknown, None).code,
            "OUTCOME_UNKNOWN"
        );
    }

    #[test]
    fn credential_shaped_text_is_caught() {
        for bad in [
            r#"{"accessToken":"x"}"#,
            "Authorization: Bearer abcdefgh12345",
            "cookieHeader",
            "sp_dc=abc",
            "x sp_key=1",
            r#"{"Cookie" : "a=b"}"#,
            r#"{"secret":1}"#,
            r#"{"authorization":"x"}"#,
        ] {
            assert!(contains_credential_shape(bad), "{bad}");
        }
        for fine in [
            r#"{"name":"Bearer of news","items":[]}"#,
            "bearer short",
            r#"{"tracks":[{"title":"Secret Garden"}]}"#,
        ] {
            assert!(!contains_credential_shape(fine), "{fine}");
        }
    }
}
