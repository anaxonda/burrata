//! The user-permission switches, the bounded audit ring and the
//! `query_tracks` private-field rule, shared by the desktop app and the
//! headless daemon.
use crate::{AuditGuard, CommandError, ErrorCode, Principal, Scope};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::VecDeque, sync::Mutex};

/// Store preference holding [`Permissions`].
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
    pub fn check(self, scope: Scope) -> Result<(), CommandError> {
        let allowed = match scope {
            Scope::Read => self.read,
            Scope::Control => self.control,
            Scope::Manage => self.manage,
        };
        if allowed {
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
        let entry = matches!(
            crate::catalog::registry()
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
