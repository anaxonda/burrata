//! The error of a request to the page.
use super::*;
use crate::CommandError;

#[derive(Debug)]
pub struct ToolError {
    pub code: &'static str,
    pub message: String,
}

impl From<ToolError> for crate::CommandError {
    fn from(error: ToolError) -> Self {
        crate::CommandError::new(
            crate::ErrorCode::parse(error.code).unwrap_or(crate::ErrorCode::OperationFailed),
            error.message,
        )
    }
}

impl From<crate::CommandError> for ToolError {
    fn from(error: crate::CommandError) -> Self {
        Self {
            code: error.code.as_str(),
            message: error.message,
        }
    }
}

impl ToolError {
    pub fn payload(&self, tool: Option<&str>) -> Value {
        crate::envelope::error_payload(self.code, &self.message, tool)
    }

    pub fn response(&self, tool: Option<&str>) -> Value {
        crate::envelope::error_response(self.code, &self.message, tool)
    }

    pub fn bad(s: impl Into<String>) -> Self {
        Self {
            code: "INVALID_ARGUMENT",
            message: s.into(),
        }
    }
    pub fn failed(s: impl Into<String>) -> Self {
        Self {
            code: "OPERATION_FAILED",
            message: s.into(),
        }
    }
}
