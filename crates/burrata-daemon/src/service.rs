//! The daemon's [`Handler`]: audit, permission policy and the four tools the
//! registry leaves to the host (`get_automation_audit`, `get_capabilities`,
//! `get_app_status`, `wait_for`).
//!
//! The policy matches the desktop app's `AutomationService`: the user's
//! per-tier switches live in the store preference `automation.permissions.v1`
//! (defaults read+control, not manage), and read tokens may not request the
//! private `query_tracks` fields. The daemon never drives a UI, so UI-driving
//! commands are not listed and answer `UNSUPPORTED`.
use burrata_service::{
    handlers, AuditGuard, BoxFuture, CallCtx, CommandError, CommandSpec, ErrorCode, Handler,
    IdempotencyCache, Principal, Scope, ServiceCtx,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Instant,
};

pub const PERMISSIONS_KEY: &str = "automation.permissions.v1";
pub const AUDIT_CAPACITY: usize = 1_000;

const GUIDANCE: &str = "Headless Burrata daemon: data tools only. Commands that need the desktop window (UI tools, webview playback) answer UNSUPPORTED. From a shell, use burrata-cli with --data-dir pointing at the daemon's data directory.";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Permissions {
    pub read: bool,
    pub control: bool,
    pub manage: bool,
}

impl Default for Permissions {
    fn default() -> Self {
        Self {
            read: true,
            control: true,
            manage: false,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AuditEntry {
    tool: String,
    token_scope: &'static str,
    at: chrono::DateTime<chrono::Utc>,
    outcome_code: &'static str,
}

#[derive(Default)]
struct Audit(Mutex<VecDeque<AuditEntry>>);

struct PendingAudit<'a> {
    audit: &'a Audit,
    entry: Option<AuditEntry>,
}

impl AuditGuard for PendingAudit<'_> {
    fn finish(&mut self, outcome_code: &'static str) {
        if let Some(entry) = &mut self.entry {
            entry.outcome_code = outcome_code;
        }
    }
}

impl Drop for PendingAudit<'_> {
    fn drop(&mut self) {
        let Some(entry) = self.entry.take() else {
            return;
        };
        if let Ok(mut entries) = self.audit.0.lock() {
            if entries.len() == AUDIT_CAPACITY {
                entries.pop_front();
            }
            entries.push_back(entry);
        }
    }
}

pub struct DaemonService {
    pub ctx: ServiceCtx,
    pub idempotency: IdempotencyCache,
    audit: Audit,
    started: Instant,
}

fn unsupported(what: &str) -> CommandError {
    CommandError::new(
        ErrorCode::Unsupported,
        format!("{what} is not available in the headless daemon"),
    )
}

impl DaemonService {
    pub fn new(ctx: ServiceCtx) -> Arc<Self> {
        Arc::new(Self {
            ctx,
            idempotency: IdempotencyCache::new(),
            audit: Audit::default(),
            started: Instant::now(),
        })
    }

    pub fn permissions(&self) -> Result<Permissions, CommandError> {
        self.ctx
            .store
            .get_json_preference(PERMISSIONS_KEY)
            .map_err(CommandError::failed)?
            .map(serde_json::from_value)
            .transpose()
            .map(Option::unwrap_or_default)
            .map_err(|error| CommandError::failed(error.to_string()))
    }

    fn capabilities(&self, arguments: &Value) -> Result<Value, CommandError> {
        require_no_arguments(arguments, "get_capabilities")?;
        let tools: Vec<Value> = burrata_service::catalog::registry()
            .list()
            .iter()
            .filter(|spec| !spec.drives_ui())
            .map(|spec| json!({"name":spec.name,"scope":spec.scope.as_str()}))
            .collect();
        Ok(json!({
            "contractVersion":1,"schemaVersion":1,
            "tools":tools,"guidance":GUIDANCE,
            "features":{"headless":true,"uiControl":false,"playbackEngine":self.ctx.playback.is_some()}
        }))
    }

    fn app_status(&self, arguments: &Value) -> Result<Value, CommandError> {
        let summary = match arguments {
            Value::Null => false,
            Value::Object(object) => {
                match (object.len(), object.get("detail").and_then(Value::as_str)) {
                    (0, None) | (1, Some("full")) => false,
                    (1, Some("summary")) => true,
                    _ => {
                        return Err(CommandError::invalid_argument(
                            "detail must be summary or full",
                        ))
                    }
                }
            }
            _ => {
                return Err(CommandError::invalid_argument(
                    "Status arguments must be an object",
                ))
            }
        };
        let permissions = self.permissions()?;
        let playback = self
            .ctx
            .playback
            .as_ref()
            .map(|playback| playback.snapshot_page(0, 1))
            .unwrap_or_else(|| json!({"status":"idle"}));
        let mut status = json!({
            "running":true,"headless":true,
            "uptimeSeconds":self.started.elapsed().as_secs(),
            "permissions":{"read":permissions.read,"control":permissions.control,"manage":permissions.manage,"uiControl":false},
            "playback":playback,
        });
        if summary {
            status =
                json!({"running":true,"headless":true,"playback":status["playback"]["status"]});
        }
        Ok(status)
    }

    fn audit_log(&self, arguments: &Value) -> Result<Value, CommandError> {
        let limit = match arguments.get("limit") {
            None | Some(Value::Null) => 100,
            Some(value) => value
                .as_u64()
                .filter(|limit| (1..=AUDIT_CAPACITY as u64).contains(limit))
                .ok_or_else(|| CommandError::invalid_argument("limit must be 1 to 1000"))?
                as usize,
        };
        let entries = self
            .audit
            .0
            .lock()
            .map_err(|_| CommandError::failed("Automation audit is unavailable"))?;
        let items: Vec<&AuditEntry> = entries.iter().rev().take(limit).collect();
        Ok(json!({"items":items}))
    }
}

fn require_no_arguments(arguments: &Value, name: &str) -> Result<(), CommandError> {
    match arguments {
        Value::Null => Ok(()),
        Value::Object(object) if object.is_empty() => Ok(()),
        _ => Err(CommandError::invalid_argument(format!(
            "{name} takes no arguments"
        ))),
    }
}

impl Handler for DaemonService {
    fn begin_audit<'a>(&'a self, tool: &str, principal: Principal) -> Box<dyn AuditGuard + 'a> {
        let entry = matches!(
            burrata_service::catalog::registry()
                .lookup(tool)
                .map(|spec| spec.scope),
            Some(Scope::Control | Scope::Manage)
        )
        .then(|| AuditEntry {
            tool: tool.to_owned(),
            token_scope: principal.as_str(),
            at: chrono::Utc::now(),
            outcome_code: "INCOMPLETE",
        });
        Box::new(PendingAudit {
            audit: &self.audit,
            entry,
        })
    }

    fn check_arguments(
        &self,
        spec: &CommandSpec,
        principal: Principal,
        arguments: &Value,
    ) -> Result<(), CommandError> {
        if spec.name == "query_tracks" {
            let fields = burrata_service::tracks::query_track_fields(arguments)?;
            if principal == Principal::ReadOnly
                && fields.iter().any(|field| {
                    burrata_service::tracks::PRIVATE_QUERY_TRACK_FIELDS.contains(field)
                })
            {
                return Err(CommandError::new(
                    ErrorCode::TokenScopeDenied,
                    "localPath and provenance require full automation credentials",
                ));
            }
        }
        Ok(())
    }

    fn check_permission(&self, spec: &CommandSpec) -> Result<(), CommandError> {
        if spec.drives_ui() {
            return Err(unsupported(&format!(
                "{} (it drives the desktop window)",
                spec.name
            )));
        }
        let permissions = self.permissions()?;
        let allowed = match spec.scope {
            Scope::Read => permissions.read,
            Scope::Control => permissions.control,
            Scope::Manage => permissions.manage,
        };
        if allowed {
            Ok(())
        } else {
            Err(CommandError::new(
                ErrorCode::PermissionDenied,
                format!("{} permission is disabled", spec.scope.as_str()),
            ))
        }
    }

    fn call<'a>(
        &'a self,
        spec: &'a CommandSpec,
        mut arguments: Value,
        call: &'a CallCtx,
    ) -> BoxFuture<'a, Result<Value, CommandError>> {
        Box::pin(async move {
            // Envelope `dryRun` reaches the handler as its own argument.
            if call.dry_run {
                if arguments.is_null() {
                    arguments = json!({});
                }
                if let Some(object) = arguments.as_object_mut() {
                    object.insert("dryRun".into(), json!(true));
                }
            }
            if handlers::handles(&spec.name) {
                return handlers::call(&self.ctx, &spec.name, arguments).await;
            }
            match spec.name.as_str() {
                "get_automation_audit" => self.audit_log(&arguments),
                "get_capabilities" => self.capabilities(&arguments),
                "get_app_status" => self.app_status(&arguments),
                // TODO (step T): `wait_for` observes the app's playback update
                // channel, download jobs and analysis state; move that
                // machinery onto the EventBus/service before offering it.
                "wait_for" => Err(unsupported("wait_for")),
                other => Err(CommandError::new(
                    ErrorCode::UnknownTool,
                    format!("Unknown tool: {other}"),
                )),
            }
        })
    }
}
