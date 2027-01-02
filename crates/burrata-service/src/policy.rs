//! The user-permission switches, the bounded audit ring and the
//! `query_tracks` private-field rule, shared by the desktop app and the
//! headless daemon.
use crate::{
    AuditGuard, BoxFuture, CallCtx, CommandError, CommandSpec, ErrorCode, Handler, Principal, Scope,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::VecDeque, sync::Mutex};

/// Store preference holding [`Permissions`].
/// Setting: let agents drive the visible UI. Off by default.
pub const UI_CONTROL_KEY: &str = "automationUiControl";
/// Isolated qualification and smoke launches (fresh profiles) opt in through the process
/// environment; nothing reachable over the automation API can set this.
const UI_CONTROL_ENV: &str = "BURRATA_AUTOMATION_UI_CONTROL";

/// Whether the user allows agents to drive the visible UI.
pub fn ui_control_enabled(store: &burrata_store::storage::Store) -> bool {
    std::env::var(UI_CONTROL_ENV).as_deref() == Ok("1")
        || matches!(
            store.get_json_preference(UI_CONTROL_KEY),
            Ok(Some(serde_json::Value::Bool(true)))
        )
}

/// The user's assistant switches as saved.
pub fn permissions(store: &burrata_store::storage::Store) -> Result<Permissions, String> {
    store
        .get_json_preference(PERMISSIONS_KEY)
        .map_err(|e| e.to_string())?
        .map(serde_json::from_value)
        .transpose()
        .map(Option::unwrap_or_default)
        .map_err(|e| e.to_string())
}

/// Saves the switches the window shows. Reading stays on; `ui_control` is left alone when absent.
pub fn set_permission_values(
    store: &burrata_store::storage::Store,
    control: bool,
    manage: bool,
    ui_control: Option<bool>,
) -> Result<(), String> {
    let permissions = Permissions {
        read: true,
        control,
        manage,
    };
    store
        .set_json_preference(
            PERMISSIONS_KEY,
            &serde_json::to_value(permissions).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
    if let Some(enabled) = ui_control {
        store
            .set_json_preference(UI_CONTROL_KEY, &serde_json::json!(enabled))
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub const PERMISSIONS_KEY: &str = "automation.permissions.v1";
pub const AUDIT_CAPACITY: usize = 1_000;

/// The user's per-tier switches (default read+control, not manage).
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

impl Permissions {
    /// Desktop HTTP automation checks the tier before the independent UI switch.
    pub fn check_assistant(
        self,
        spec: &CommandSpec,
        ui_enabled: impl FnOnce() -> bool,
    ) -> Result<(), CommandError> {
        self.check(spec.scope)?;
        if spec.drives_ui() && !ui_enabled() {
            return Err(CommandError::new(
                ErrorCode::UiControlDisabled,
                "Agents may not drive the app's UI. Use discover_music, search_tracks or search_library for data, or ask the user to turn on \"Allow agents to drive the UI\" in Settings > Automation.",
            ));
        }
        Ok(())
    }

    pub fn allows(self, scope: Scope) -> bool {
        match scope {
            Scope::Read => self.read,
            Scope::Control => self.control,
            Scope::Manage => self.manage,
        }
    }

    pub fn check(self, scope: Scope) -> Result<(), CommandError> {
        if self.allows(scope) {
            Ok(())
        } else {
            Err(CommandError::new(
                ErrorCode::PermissionDenied,
                format!("{} permission is disabled", scope.as_str()),
            ))
        }
    }
}

/// Read tokens may not request the private `query_tracks` fields.
pub fn check_query_tracks(principal: Principal, arguments: &Value) -> Result<(), CommandError> {
    let fields = crate::tracks::query_track_fields(arguments)?;
    if principal == Principal::ReadOnly
        && fields
            .iter()
            .any(|field| crate::tracks::PRIVATE_QUERY_TRACK_FIELDS.contains(field))
    {
        return Err(CommandError::new(
            ErrorCode::TokenScopeDenied,
            "localPath and provenance require full automation credentials",
        ));
    }
    Ok(())
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditEntry {
    pub tool: String,
    pub token_scope: &'static str,
    pub at: chrono::DateTime<chrono::Utc>,
    pub outcome_code: &'static str,
}

/// Bounded record of control/manage calls (metadata only).
#[derive(Default)]
pub struct Audit(Mutex<VecDeque<AuditEntry>>);

pub struct PendingAudit<'a> {
    audit: &'a Audit,
    entry: Option<AuditEntry>,
}

impl Audit {
    /// Control and manage tools are recorded; reads are not.
    pub fn begin(&self, tool: &str, principal: Principal) -> PendingAudit<'_> {
        self.begin_with_scope(tool, principal.as_str())
    }

    fn begin_with_scope(&self, tool: &str, token_scope: &'static str) -> PendingAudit<'_> {
        let entry = matches!(
            crate::catalog::registry()
                .lookup(tool)
                .map(|spec| spec.scope),
            Some(Scope::Control | Scope::Manage)
        )
        .then(|| AuditEntry {
            tool: tool.to_owned(),
            token_scope,
            at: chrono::Utc::now(),
            outcome_code: "INCOMPLETE",
        });
        PendingAudit { audit: self, entry }
    }

    pub fn latest(&self, limit: usize) -> Result<Vec<AuditEntry>, CommandError> {
        let entries = self
            .0
            .lock()
            .map_err(|_| CommandError::failed("Automation audit is unavailable"))?;
        Ok(entries
            .iter()
            .rev()
            .take(limit.min(AUDIT_CAPACITY))
            .cloned()
            .collect())
    }
}

impl PendingAudit<'_> {
    pub fn finish(&mut self, outcome_code: &'static str) {
        if let Some(entry) = &mut self.entry {
            entry.outcome_code = outcome_code;
        }
    }
}

impl AuditGuard for PendingAudit<'_> {
    fn finish(&mut self, outcome_code: &'static str) {
        PendingAudit::finish(self, outcome_code);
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

/// Selected by the local Tauri command or Android's authenticated embedded
/// loopback session only. No request option or principal selects this handler.
pub struct WindowHandler<'a> {
    service: &'a dyn Handler,
    audit: &'a Audit,
}

impl<'a> WindowHandler<'a> {
    pub fn new(service: &'a dyn Handler, audit: &'a Audit) -> Self {
        Self { service, audit }
    }
}

impl Handler for WindowHandler<'_> {
    fn begin_audit<'a>(&'a self, tool: &str, _: Principal) -> Box<dyn AuditGuard + 'a> {
        Box::new(self.audit.begin_with_scope(tool, "window"))
    }

    fn check_arguments(
        &self,
        spec: &CommandSpec,
        principal: Principal,
        arguments: &Value,
    ) -> Result<(), CommandError> {
        self.service.check_arguments(spec, principal, arguments)
    }

    // Keep Handler's default check_permission: assistant switches don't govern the owner.
    fn call<'a>(
        &'a self,
        spec: &'a CommandSpec,
        arguments: Value,
        ctx: &'a CallCtx,
    ) -> BoxFuture<'a, Result<Value, CommandError>> {
        self.service.call(spec, arguments, ctx)
    }
}
