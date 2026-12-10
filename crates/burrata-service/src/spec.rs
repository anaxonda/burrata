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

    pub fn names(self) -> Vec<&'static str> {
        [
            (Surfaces::HTTP, "http"),
            (Surfaces::MCP, "mcp"),
            (Surfaces::CLI, "cli"),
            (Surfaces::TAURI, "tauri"),
        ]
        .into_iter()
        .filter(|(surface, _)| self.contains(*surface))
        .map(|(_, name)| name)
        .collect()
    }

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
    /// The command can run in preview mode without side effects (its handler
    /// honours `dryRun`). Only tools whose handler already previews are marked.
    pub dry_run: bool,
    /// Repeating an identical call is safe: reads, or a caller-UUID receipt.
    pub idempotent: bool,
    pub timeout_ms: u32,
}

/// Description prefix of every command that drives the visible UI.
pub const UI_CONTROL_PREFIX: &str =
    "Changes what the user sees in the app; for data use discover_music, search_tracks or search_library.";

impl CommandSpec {
    /// True when the command acts on the user's visible window. Surfaces hide
    /// these, and refuse calls to them, unless the user allows UI control.
    pub fn drives_ui(&self) -> bool {
        self.effects.contains(crate::Effect::UiBridge)
    }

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

    /// MCP tool annotations derived from scope and effects. Read-scoped
    /// commands keep `readOnlyHint` only (as the bridge always did).
    pub fn annotations(&self) -> Value {
        if self.scope == Scope::Read {
            return json!({"readOnlyHint": true});
        }
        json!({
            "readOnlyHint": false,
            "destructiveHint": self.scope == Scope::Manage || self.effects.contains(crate::Effect::Destructive),
            "idempotentHint": self.idempotent,
        })
    }

    /// Opt-in detail listing (`GET /v1/commands`): the tool definition plus
    /// everything a surface needs beyond it. `/automation/tools` never
    /// carries these fields.
    pub fn command_definition(&self) -> Value {
        let mut value = self.tool_definition();
        value["effects"] = json!(self.effects.names());
        value["surfaces"] = json!(self.surfaces.names());
        value["timeoutMs"] = json!(self.timeout_ms);
        value["dryRun"] = json!(self.dry_run);
        value["idempotent"] = json!(self.idempotent);
        value["annotations"] = self.annotations();
        value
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
