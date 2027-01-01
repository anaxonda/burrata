//! The `/automation/call` request and response envelope, shared by the
//! desktop app and the headless daemon.
use crate::{catalog, CommandError, ErrorCode, Principal, Scope};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Debug, Deserialize)]
pub struct ToolCall {
    pub name: String,
    #[serde(default)]
    pub arguments: Value,
    /// Envelope-level preview flag (only for tools the registry marks
    /// dry-run capable). Kept raw so a malformed value is a typed error
    /// instead of being silently ignored.
    #[serde(default, rename = "dryRun")]
    pub dry_run: Value,
    /// Envelope-level replay key, see [`crate::IdempotencyCache`].
    #[serde(default, rename = "idempotencyKey")]
    pub idempotency_key: Value,
    /// Second step of a remote deletion: the token a `dryRun` of the same
    /// call returned. Ignored by local surfaces.
    #[serde(default, rename = "confirmationToken")]
    pub confirmation_token: Value,
}

impl ToolCall {
    /// `dryRun` / `idempotencyKey`: absent or null means not requested;
    /// anything of the wrong type is a typed error rather than a silently
    /// ignored (and therefore executed) request.
    pub fn options(&self) -> Result<(bool, Option<String>), CommandError> {
        let dry_run = match &self.dry_run {
            Value::Null => false,
            Value::Bool(value) => *value,
            _ => return Err(CommandError::invalid_argument("dryRun must be a boolean")),
        };
        let key = match &self.idempotency_key {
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
}

impl ToolCall {
    /// The envelope `confirmationToken` (absent or null: none).
    pub fn confirmation(&self) -> Result<Option<String>, CommandError> {
        match &self.confirmation_token {
            Value::Null => Ok(None),
            Value::String(value) if !value.is_empty() && value.len() <= 128 => {
                Ok(Some(value.clone()))
            }
            _ => Err(CommandError::invalid_argument(
                "confirmationToken must be a non-empty string",
            )),
        }
    }
}

/// `{code, message, retryable, details}` for an error of `tool`.
pub fn error_payload(code: &str, message: &str, tool: Option<&str>) -> Value {
    let scope = tool
        .and_then(|name| catalog::registry().lookup(name))
        .map(|spec| spec.scope);
    let retryable = match code {
        "FRONTEND_NOT_READY" | "RATE_LIMITED" | "BUSY" => true,
        // A timed-out mutation can already have been accepted. Only a read
        // timeout is safe for an agent to retry without reconciliation.
        "TIMEOUT" => scope == Some(Scope::Read),
        _ => false,
    };
    let mut details = json!({});
    if let (Some(tool), Some(_)) = (tool, scope) {
        details["tool"] = json!(tool);
    }
    if code == "STALE_QUEUE_UI" {
        details["requiresRefresh"] = json!(true);
    }
    json!({"code":code,"message":message,"retryable":retryable,"details":details})
}

pub fn error_response(code: &str, message: &str, tool: Option<&str>) -> Value {
    json!({
        "content": [{"type":"text","text":message}],
        "structuredContent": {"error":error_payload(code, message, tool)},
        "isError":true
    })
}

pub fn command_error_response(error: &CommandError, tool: Option<&str>) -> Value {
    error_response(error.code.as_str(), &error.message, tool)
}

/// The 401 body of `GET /tools` and `GET /commands`.
pub fn unauthorized_list_body() -> Value {
    json!({"error":error_payload(
        ErrorCode::Unauthorized.as_str(),
        "Invalid local automation credentials",
        None,
    )})
}

/// The 401 body of `POST /call`.
pub fn unauthorized_call_body() -> Value {
    error_response(ErrorCode::Unauthorized.as_str(), "Unauthorized", None)
}

/// Narrow `get_capabilities` to what the caller's credential may use.
pub fn narrow_capabilities(result: &mut Value, principal: Principal) {
    if let Some(tools) = result["tools"].as_array_mut() {
        tools.retain(|tool| {
            principal.lists_tool(
                tool["name"].as_str().unwrap_or_default(),
                tool["scope"].as_str().and_then(Scope::parse),
            )
        });
    }
    result["credentialScope"] = json!(principal.as_str());
}

/// A successful call: the result as text plus structured content.
pub fn success_response(result: Value) -> Value {
    json!({"content":[{"type":"text","text":result.to_string()}],"structuredContent":{"result":result},"isError":false})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_payload_marks_retryable_and_details() {
        let payload = error_payload("TIMEOUT", "slow", Some("library_stats"));
        assert_eq!(payload["retryable"], true);
        assert_eq!(payload["details"]["tool"], "library_stats");
        let mutation = error_payload("TIMEOUT", "slow", Some("create_playlist"));
        assert_eq!(mutation["retryable"], false);
        let stale = error_payload("STALE_QUEUE_UI", "stale", None);
        assert_eq!(stale["details"], json!({"requiresRefresh":true}));
        assert_eq!(error_payload("BUSY", "b", None)["retryable"], true);
        assert_eq!(
            error_payload("X", "m", Some("no_such_tool"))["details"],
            json!({})
        );
    }

    #[test]
    fn envelope_options_are_typed() {
        let call = |value: Value| serde_json::from_value::<ToolCall>(value).unwrap();
        assert_eq!(call(json!({"name":"x"})).options().unwrap(), (false, None));
        assert!(call(json!({"name":"x","dryRun":"y"})).options().is_err());
    }
}
