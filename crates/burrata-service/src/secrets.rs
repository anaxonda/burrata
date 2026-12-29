//! Secret tool arguments. The registry marks a write-only credential field with
//! `"x-secret": true` in the tool's input schema; this module is the one place that finds
//! those values, redacts them from any copy of the arguments and scrubs them from error
//! text, so no log, audit row, diagnostic or error message can carry one.
use crate::CommandError;
use serde_json::Value;

pub const SECRET_KEYWORD: &str = "x-secret";
pub const REDACTED: &str = "[redacted]";
/// Values shorter than this are not scrubbed from text (they would mangle ordinary words).
const MIN_SCRUB_LEN: usize = 3;

fn is_secret(schema: &Value) -> bool {
    schema.get(SECRET_KEYWORD).and_then(Value::as_bool) == Some(true)
}

/// The names of the secret properties of an input schema (nested objects as `a.b`).
pub fn secret_paths(schema: &Value) -> Vec<String> {
    fn walk(schema: &Value, prefix: &str, out: &mut Vec<String>) {
        let Some(props) = schema.get("properties").and_then(Value::as_object) else {
            return;
        };
        for (name, prop) in props {
            let path = format!("{prefix}{name}");
            if is_secret(prop) {
                out.push(path.clone());
            }
            walk(prop, &format!("{path}."), out);
        }
    }
    let mut out = Vec::new();
    walk(schema, "", &mut out);
    out
}

fn at<'a>(value: &'a mut Value, path: &str) -> Option<&'a mut Value> {
    path.split('.').try_fold(value, |v, key| v.get_mut(key))
}

/// The string values the arguments hold in secret fields.
pub fn secret_values(schema: &Value, arguments: &Value) -> Vec<String> {
    let mut secrets = Vec::new();
    for path in secret_paths(schema) {
        let Some(value) = path.split('.').try_fold(arguments, |v, key| v.get(key)) else {
            continue;
        };
        let values = match value {
            Value::Array(items) => items.as_slice(),
            _ => std::slice::from_ref(value),
        };
        for text in values.iter().filter_map(Value::as_str) {
            if text.len() >= MIN_SCRUB_LEN {
                secrets.push(text.to_owned());
            }
        }
    }
    secrets
}

/// A copy of the arguments that is safe to log or record.
pub fn redact_arguments(schema: &Value, arguments: &Value) -> Value {
    let mut copy = arguments.clone();
    for path in secret_paths(schema) {
        if let Some(value) = at(&mut copy, &path) {
            if !value.is_null() {
                *value = Value::String(REDACTED.into());
            }
        }
    }
    copy
}

/// Error text without any of the secret values.
pub fn scrub(text: &str, secrets: &[String]) -> String {
    secrets.iter().fold(text.to_owned(), |text, secret| {
        text.replace(secret.as_str(), REDACTED)
    })
}

/// An error whose message cannot reveal the call's secret arguments.
pub fn scrub_error(mut error: CommandError, secrets: &[String]) -> CommandError {
    if !secrets.is_empty() {
        error.message = scrub(&error.message, secrets);
    }
    error
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema() -> Value {
        json!({"properties": {
            "endpoint": {"type": "string"},
            "password": {"type": "string", "x-secret": true},
            "settings": {"type": "object", "properties": {"apiKey": {"x-secret": true}}}
        }})
    }

    #[test]
    fn secrets_are_found_redacted_and_scrubbed() {
        let args = json!({"endpoint": "https://m.example", "password": "hunter2!", "settings": {"apiKey": "k-123456"}});
        assert_eq!(secret_paths(&schema()), ["password", "settings.apiKey"]);
        let redacted = redact_arguments(&schema(), &args);
        assert_eq!(redacted["password"], REDACTED);
        assert_eq!(redacted["settings"]["apiKey"], REDACTED);
        assert_eq!(redacted["endpoint"], "https://m.example");
        let secrets = secret_values(&schema(), &args);
        assert_eq!(secrets, ["hunter2!", "k-123456"]);
        let error = scrub_error(
            CommandError::failed("login failed for hunter2! (k-123456)"),
            &secrets,
        );
        assert_eq!(error.message, "login failed for [redacted] ([redacted])");
        assert!(!format!("{error:?}").contains("hunter2"));
    }

    /// A tool property that looks like a credential must be marked secret, so a new tool
    /// cannot slip a password or API key past the redaction.
    #[test]
    fn every_credential_looking_registry_argument_is_marked_secret() {
        // Single-use confirmation and queue tokens are not credentials.
        const NOT_SECRET: &[&str] = &[
            "cardToken",
            "occurrenceToken",
            "reviewToken",
            "token",
            "confirmationToken",
        ];
        fn names(props: &serde_json::Map<String, Value>, out: &mut Vec<(String, bool)>) {
            for (name, prop) in props {
                // A yes/no switch (such as useConfiguredApiKey) cannot carry a credential.
                if prop.get("type").and_then(Value::as_str) == Some("boolean") {
                    continue;
                }
                out.push((name.clone(), is_secret(prop)));
                if let Some(inner) = prop.get("properties").and_then(Value::as_object) {
                    names(inner, out);
                }
            }
        }
        let looks_secret = |name: &str| {
            let lower = name.to_lowercase();
            [
                "password",
                "secret",
                "apikey",
                "cookie",
                "credential",
                "passphrase",
                "token",
            ]
            .iter()
            .any(|word| lower.contains(word))
        };
        for spec in crate::catalog::registry().list() {
            let Some(props) = spec
                .input_schema
                .get("properties")
                .and_then(Value::as_object)
            else {
                continue;
            };
            let mut all = Vec::new();
            names(props, &mut all);
            for (name, marked) in all {
                if looks_secret(&name) && !NOT_SECRET.contains(&name.as_str()) {
                    assert!(
                        marked,
                        "{}.{name} looks like a credential but is not x-secret",
                        spec.name
                    );
                }
            }
        }
    }

    #[test]
    fn playlist_undo_tokens_are_redacted_and_scrubbed_individually() {
        let spec = crate::catalog::registry()
            .lookup("append_playlist_entries")
            .unwrap();
        let args = json!({"playlistId": "mix", "undoTokens": ["undo-one", "undo-two"]});
        assert_eq!(
            redact_arguments(&spec.input_schema, &args),
            json!({"playlistId": "mix", "undoTokens": REDACTED})
        );
        let secrets = secret_values(&spec.input_schema, &args);
        let error = scrub_error(CommandError::failed("undo-one and undo-two"), &secrets);
        assert_eq!(error.message, "[redacted] and [redacted]");
    }

    #[test]
    fn the_connect_tools_mark_the_password_secret() {
        for tool in ["connect_jellyfin", "connect_subsonic"] {
            let spec = crate::catalog::registry().lookup(tool).unwrap();
            assert_eq!(secret_paths(&spec.input_schema), ["password"]);
        }
    }

    #[test]
    fn the_audit_ring_never_holds_arguments() {
        let audit = crate::policy::Audit::default();
        drop(audit.begin("connect_jellyfin", crate::Principal::Full));
        let rows = serde_json::to_string(&audit.latest(10).unwrap()).unwrap();
        assert!(rows.contains("connect_jellyfin"));
        assert!(!rows.contains("password") && !rows.contains("argument"));
    }
}
