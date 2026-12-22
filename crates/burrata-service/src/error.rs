use std::fmt;

/// Stable wire codes. The strings are the ones `/automation/call` already
/// returns, so MCP and CLI behaviour is unchanged when surfaces move onto the
/// registry. `Unsupported` is new: a headless daemon answers it for commands
/// that need the webview.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorCode {
    GuestSharingClosed,
    GuestPlaylistLimit,
    Busy,
    Cancelled,
    FrontendNotReady,
    IdempotencyConflict,
    Incomplete,
    InvalidArgument,
    InvalidResponse,
    IsolatedProfileRequired,
    NotFound,
    OperationFailed,
    PermissionDenied,
    RateLimited,
    RemoteForbidden,
    ConfirmationRequired,
    ResponseTooLarge,
    StaleQueueUi,
    Timeout,
    TokenScopeDenied,
    Unauthorized,
    UnknownTool,
    Unsupported,
    UiControlDisabled,
}

impl ErrorCode {
    pub const ALL: [ErrorCode; 24] = [
        ErrorCode::GuestSharingClosed,
        ErrorCode::GuestPlaylistLimit,
        ErrorCode::Busy,
        ErrorCode::Cancelled,
        ErrorCode::FrontendNotReady,
        ErrorCode::IdempotencyConflict,
        ErrorCode::Incomplete,
        ErrorCode::InvalidArgument,
        ErrorCode::InvalidResponse,
        ErrorCode::IsolatedProfileRequired,
        ErrorCode::NotFound,
        ErrorCode::OperationFailed,
        ErrorCode::PermissionDenied,
        ErrorCode::RateLimited,
        ErrorCode::RemoteForbidden,
        ErrorCode::ConfirmationRequired,
        ErrorCode::ResponseTooLarge,
        ErrorCode::StaleQueueUi,
        ErrorCode::Timeout,
        ErrorCode::TokenScopeDenied,
        ErrorCode::Unauthorized,
        ErrorCode::UnknownTool,
        ErrorCode::Unsupported,
        ErrorCode::UiControlDisabled,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            ErrorCode::GuestSharingClosed => "GUEST_SHARING_CLOSED",
            ErrorCode::GuestPlaylistLimit => "GUEST_PLAYLIST_LIMIT",
            ErrorCode::Busy => "BUSY",
            ErrorCode::Cancelled => "CANCELLED",
            ErrorCode::FrontendNotReady => "FRONTEND_NOT_READY",
            ErrorCode::IdempotencyConflict => "IDEMPOTENCY_CONFLICT",
            ErrorCode::Incomplete => "INCOMPLETE",
            ErrorCode::InvalidArgument => "INVALID_ARGUMENT",
            ErrorCode::InvalidResponse => "INVALID_RESPONSE",
            ErrorCode::IsolatedProfileRequired => "ISOLATED_PROFILE_REQUIRED",
            ErrorCode::NotFound => "NOT_FOUND",
            ErrorCode::OperationFailed => "OPERATION_FAILED",
            ErrorCode::PermissionDenied => "PERMISSION_DENIED",
            ErrorCode::RateLimited => "RATE_LIMITED",
            ErrorCode::RemoteForbidden => "REMOTE_FORBIDDEN",
            ErrorCode::ConfirmationRequired => "CONFIRMATION_REQUIRED",
            ErrorCode::ResponseTooLarge => "RESPONSE_TOO_LARGE",
            ErrorCode::StaleQueueUi => "STALE_QUEUE_UI",
            ErrorCode::Timeout => "TIMEOUT",
            ErrorCode::TokenScopeDenied => "TOKEN_SCOPE_DENIED",
            ErrorCode::Unauthorized => "UNAUTHORIZED",
            ErrorCode::UnknownTool => "UNKNOWN_TOOL",
            ErrorCode::Unsupported => "UNSUPPORTED",
            ErrorCode::UiControlDisabled => "UI_CONTROL_DISABLED",
        }
    }

    pub fn parse(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|known| known.as_str() == code)
    }
}

/// Typed command failure (replaces the app's `ToolError { code: &'static str }`
/// when dispatch moves here).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandError {
    pub code: ErrorCode,
    pub message: String,
}

impl CommandError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn invalid_argument(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidArgument, message)
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::OperationFailed, message)
    }

    /// Whether repeating the same call can reasonably succeed.
    pub const fn retryable(&self) -> bool {
        matches!(
            self.code,
            ErrorCode::Busy
                | ErrorCode::FrontendNotReady
                | ErrorCode::RateLimited
                | ErrorCode::Timeout
        )
    }
}

impl fmt::Display for CommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for CommandError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_unique_and_round_trip() {
        let mut seen = std::collections::HashSet::new();
        for code in ErrorCode::ALL {
            assert!(seen.insert(code.as_str()));
            assert_eq!(ErrorCode::parse(code.as_str()), Some(code));
        }
        assert_eq!(ErrorCode::parse("NOPE"), None);
    }

    #[test]
    fn retryable_and_display() {
        assert!(CommandError::new(ErrorCode::Busy, "x").retryable());
        let error = CommandError::invalid_argument("bad");
        assert!(!error.retryable());
        assert_eq!(error.to_string(), "INVALID_ARGUMENT: bad");
    }
}
