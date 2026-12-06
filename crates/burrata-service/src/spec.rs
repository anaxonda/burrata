use serde_json::{json, Value};

use crate::Effects;

/// Request timeout the MCP bridge applies when a command has no override
/// (`CALL_TIMEOUT_MS` in `mcp/server.js`).
pub const DEFAULT_TIMEOUT_MS: u32 = 65_000;

/// Authorization tier: which credential may call the command. Independent of
/// [`Effects`]. Wire strings are the ones `/automation/tools` already uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scope {
    Read,
    Control,
    Manage,
}

impl Scope {
    pub const fn as_str(self) -> &'static str {
        match self {
            Scope::Read => "read",
            Scope::Control => "control",
            Scope::Manage => "manage",
        }
    }

    pub fn parse(scope: &str) -> Option<Self> {
        match scope {
            "read" => Some(Scope::Read),
            "control" => Some(Scope::Control),
            "manage" => Some(Scope::Manage),
            _ => None,
        }
    }
}

/// Bit set of the surfaces a command is offered on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Surfaces(u8);

impl Surfaces {
    pub const HTTP: Surfaces = Surfaces(1);
    pub const MCP: Surfaces = Surfaces(2);
    pub const CLI: Surfaces = Surfaces(4);
    pub const TAURI: Surfaces = Surfaces(8);
    /// Default for automation tools.
    pub const AUTOMATION: Surfaces = Surfaces(1 | 2 | 4);

    pub const fn union(self, other: Surfaces) -> Surfaces {
        Surfaces(self.0 | other.0)
    }

    pub const fn contains(self, other: Surfaces) -> bool {
        self.0 & other.0 == other.0
    }
}

/// Everything a surface needs to know about one command, except its handler
/// (handlers join in S3).
#[derive(Debug, Clone, PartialEq)]
pub struct CommandSpec {
    pub name: String,
    pub description: String,
    pub scope: Scope,
    pub effects: Effects,
    pub surfaces: Surfaces,
    /// JSON Schema of the arguments object, exactly as `/automation/tools`
    /// publishes it.
    pub input_schema: Value,
    /// JSON Schema of the result; none are declared yet (results are untyped).
    pub output_schema: Option<Value>,
    /// The command can run in preview mode without side effects. No existing
    /// tool does; dispatch support arrives with S2.
    pub dry_run: bool,
    /// Repeating an identical call is safe: reads, or a caller-UUID receipt.
    pub idempotent: bool,
    pub timeout_ms: u32,
}

impl CommandSpec {
    pub fn new(name: impl Into<String>, description: impl Into<String>, scope: Scope) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            scope,
            effects: Effects::PURE,
            surfaces: Surfaces::AUTOMATION,
            input_schema: json!({"type":"object","properties":{}}),
            output_schema: None,
            dry_run: false,
            idempotent: false,
            timeout_ms: DEFAULT_TIMEOUT_MS,
        }
    }

    /// The entry `/automation/tools` publishes for this command.
    pub fn tool_definition(&self) -> Value {
        json!({
            "name": self.name,
            "description": self.description,
            "scope": self.scope.as_str(),
            "inputSchema": self.input_schema,
        })
    }
}
