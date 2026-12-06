//! Redaction of sensitive text before it reaches diagnostics.

pub fn safe_failure_text(raw: &str, max_chars: usize) -> String {
    let mut redact_next = 0usize;
    raw.split_whitespace()
        .map(|part| {
            if redact_next > 0 {
                redact_next -= 1;
                return "[redacted]".to_owned();
            }
            let lower = part.to_ascii_lowercase();
            let path = part.trim_start_matches(['(', '\"', '\'']);
            if ["http://", "https://", "ftp://", "file://"]
                .iter()
                .any(|scheme| lower.contains(scheme))
                || (path.starts_with('/') && part != "/")
                || path.starts_with("\\\\")
                || (path.as_bytes().get(1) == Some(&b':') && path.as_bytes().get(2) == Some(&b'\\'))
            {
                return "[source]".to_owned();
            }
            let keys = [
                "token",
                "access_token",
                "access-token",
                "refresh_token",
                "refresh-token",
                "authorization",
                "password",
                "cookie",
                "signature",
                "sig",
                "api_key",
                "api-key",
                "apikey",
            ];
            if keys.iter().any(|key| {
                lower == *key
                    || lower.starts_with(&format!("{key}="))
                    || lower.starts_with(&format!("{key}:"))
            }) {
                if lower == "authorization" || lower.starts_with("authorization:") {
                    redact_next = 2;
                } else if !lower.contains(['=', ':']) || lower.ends_with(['=', ':']) {
                    redact_next = 1;
                }
                return "[redacted]".to_owned();
            }
            if lower == "bearer" {
                redact_next = 1;
                return "[redacted]".to_owned();
            }
            part.chars().filter(|c| !c.is_control()).collect()
        })
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max_chars)
        .collect()
}
