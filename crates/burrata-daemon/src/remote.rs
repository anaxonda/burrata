//! What a network client may do.
//!
//! Everything arriving on the TLS listener is "remote". A remote call needs a
//! device token (see [`crate::tokens`]) and passes this gate before the
//! normal registry pipeline:
//!
//! - **Tier**: `read` tokens call read tools, `control` adds control tools,
//!   `manage` and `admin` may also call manage tools, but only when the
//!   daemon runs with `remoteManage: true` (config `daemon.json`, default
//!   false).
//! - **Ordinary deletions** (effect `Destructive`, or a `delete_`/`remove_`/
//!   `clear_` command, or `cancel_download`): only with an `admin` token and
//!   `remoteManage`, in two steps. A `dryRun` call returns a
//!   `confirmationToken` bound to the tool, the arguments and the token, valid
//!   [`CONFIRMATION_TTL`] and usable once; the real call must echo it.
//! - **Catastrophic actions** (factory reset, restoring a backup, wipe
//!   library, delete all downloads, account removal): never remote, whatever the token:
//!   `REMOTE_FORBIDDEN`.
//! - Every remote call is audited with the token's name ([`RemoteAudit`]).
use crate::tokens::{Device, Tier};
use burrata_service::{CommandError, CommandSpec, Effect, ErrorCode, Scope};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{HashMap, VecDeque},
    io::Write,
    path::PathBuf,
    sync::Mutex,
    time::{Duration, Instant},
};
use uuid::Uuid;

pub const CONFIRMATION_TTL: Duration = Duration::from_secs(120);
const MAX_CONFIRMATIONS: usize = 256;
pub const REMOTE_AUDIT_CAPACITY: usize = 1_000;
pub const REMOTE_AUDIT_FILE: &str = "remote-audit.log";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Normal,
    /// Track/file/playlist/bookmark/download-job/radio-station style removals.
    Deletion,
    /// Never remote.
    Catastrophic,
}

const CATASTROPHIC_NAMES: &[&str] = &[
    "restore_backup",
    "factory_reset",
    "reset_application_settings",
    "clear_playback_history",
    "reset_profile",
    "wipe_library",
    "delete_library",
    "clear_library",
    "delete_all_downloads",
    "clear_all_downloads",
    "remove_account",
    "delete_account",
    "remove_all_accounts",
];

/// Whether `name` is a catastrophic action. By name so a future command is
/// refused remotely without a registry change: the listed names, anything
/// starting `wipe_`, `factory_reset`, `delete_all_`, `remove_all_`,
/// `clear_all_`, or a `delete_`/`remove_` command on an account.
pub fn is_catastrophic(name: &str) -> bool {
    CATASTROPHIC_NAMES.contains(&name)
        || [
            "wipe_",
            "factory_reset",
            "delete_all_",
            "remove_all_",
            "clear_all_",
        ]
        .iter()
        .any(|prefix| name.starts_with(prefix))
        || ((name.starts_with("delete_") || name.starts_with("remove_"))
            && name.contains("account"))
}

pub fn classify(spec: &CommandSpec) -> Class {
    let name = spec.name.as_str();
    if is_catastrophic(name) {
        Class::Catastrophic
    } else if spec.effects.contains(Effect::Destructive)
        || ["delete_", "remove_", "clear_"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
        || name == "cancel_download"
    {
        Class::Deletion
    } else {
        Class::Normal
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    /// Allowed only as the two-step flow (admin token).
    NeedsConfirmation,
}

#[derive(Debug, Clone, Copy)]
pub struct RemotePolicy {
    /// Config `remoteManage` (default false).
    pub remote_manage: bool,
}

impl RemotePolicy {
    pub fn check(&self, tier: Tier, spec: &CommandSpec) -> Result<Verdict, CommandError> {
        let class = classify(spec);
        if class == Class::Catastrophic {
            return Err(CommandError::new(
                ErrorCode::RemoteForbidden,
                format!(
                    "{} is never available to remote clients; run it on the device",
                    spec.name
                ),
            ));
        }
        let tier_allows = match spec.scope {
            Scope::Read => true,
            Scope::Control => tier >= Tier::Control,
            Scope::Manage => tier >= Tier::Manage,
        };
        if !tier_allows {
            return Err(CommandError::new(
                ErrorCode::TokenScopeDenied,
                format!(
                    "a {} token cannot call {}-scoped tools",
                    tier.as_str(),
                    spec.scope.as_str()
                ),
            ));
        }
        if (spec.scope == Scope::Manage || class == Class::Deletion) && !self.remote_manage {
            return Err(CommandError::new(
                ErrorCode::RemoteForbidden,
                "remote manage is off: set remoteManage to true in daemon.json on the device and restart",
            ));
        }
        if class == Class::Deletion {
            if tier != Tier::Admin {
                return Err(CommandError::new(
                    ErrorCode::TokenScopeDenied,
                    "remote deletions need an admin token minted on the device",
                ));
            }
            return Ok(Verdict::NeedsConfirmation);
        }
        Ok(Verdict::Allow)
    }

    /// Whether `tier` may see (and use) `spec` in listings.
    pub fn visible(&self, tier: Tier, spec: &CommandSpec) -> bool {
        self.check(tier, spec).is_ok()
    }
}

struct Pending {
    device_id: String,
    tool: String,
    arguments: String,
    expires: Instant,
}

/// Outstanding confirmation tokens (in memory: a restart voids them).
#[derive(Default)]
pub struct Confirmations(Mutex<HashMap<String, Pending>>);

fn bound_arguments(arguments: &Value) -> String {
    let value = if arguments.is_null() {
        &serde_json::json!({})
    } else {
        arguments
    };
    burrata_service::canonical(value)
}

impl Confirmations {
    pub fn issue(&self, device: &Device, tool: &str, arguments: &Value) -> String {
        self.issue_at(device, tool, arguments, Instant::now())
    }

    pub fn issue_at(&self, device: &Device, tool: &str, arguments: &Value, now: Instant) -> String {
        let token = format!("cfm_{}", Uuid::new_v4().simple());
        let mut pending = self.0.lock().unwrap_or_else(|e| e.into_inner());
        pending.retain(|_, entry| entry.expires > now);
        if pending.len() >= MAX_CONFIRMATIONS {
            if let Some(oldest) = pending
                .iter()
                .min_by_key(|(_, entry)| entry.expires)
                .map(|(key, _)| key.clone())
            {
                pending.remove(&oldest);
            }
        }
        pending.insert(
            token.clone(),
            Pending {
                device_id: device.id.clone(),
                tool: tool.to_owned(),
                arguments: bound_arguments(arguments),
                expires: now + CONFIRMATION_TTL,
            },
        );
        token
    }

    pub fn consume(
        &self,
        presented: Option<&str>,
        device: &Device,
        tool: &str,
        arguments: &Value,
    ) -> Result<(), CommandError> {
        self.consume_at(presented, device, tool, arguments, Instant::now())
    }

    /// Single use: a presented token is spent whether or not it matches.
    pub fn consume_at(
        &self,
        presented: Option<&str>,
        device: &Device,
        tool: &str,
        arguments: &Value,
        now: Instant,
    ) -> Result<(), CommandError> {
        let required = || {
            CommandError::new(
                ErrorCode::ConfirmationRequired,
                format!(
                    "{tool} deletes data: call it with dryRun first, then repeat the call with the returned confirmationToken"
                ),
            )
        };
        let token = presented.ok_or_else(required)?;
        let entry = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(token)
            .ok_or_else(|| {
                CommandError::new(
                    ErrorCode::ConfirmationRequired,
                    "confirmationToken is unknown or already used; request a new one with dryRun",
                )
            })?;
        if entry.expires <= now {
            return Err(CommandError::new(
                ErrorCode::ConfirmationRequired,
                "confirmationToken expired; request a new one with dryRun",
            ));
        }
        if entry.device_id != device.id
            || entry.tool != tool
            || entry.arguments != bound_arguments(arguments)
        {
            return Err(CommandError::new(
                ErrorCode::ConfirmationRequired,
                "confirmationToken was issued for a different call or token; request a new one with dryRun",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteAuditEntry {
    pub at: DateTime<Utc>,
    pub token_name: String,
    pub token_id: String,
    pub tier: &'static str,
    pub tool: String,
    pub dry_run: bool,
    pub outcome_code: String,
}

/// Every remote call, with the token's name. Held in a bounded ring; calls
/// that change something (anything beyond a read) and every refusal are also
/// appended to `remote-audit.log` (one JSON object per line) so they survive
/// a restart.
#[derive(Default)]
pub struct RemoteAudit {
    ring: Mutex<VecDeque<RemoteAuditEntry>>,
    file: Option<PathBuf>,
}

impl RemoteAudit {
    pub fn with_file(path: PathBuf) -> Self {
        Self {
            ring: Mutex::default(),
            file: Some(path),
        }
    }

    pub fn record(&self, device: &Device, tool: &str, dry_run: bool, outcome: &str, durable: bool) {
        let entry = RemoteAuditEntry {
            at: Utc::now(),
            token_name: device.name.clone(),
            token_id: device.id.clone(),
            tier: device.tier.as_str(),
            tool: tool.to_owned(),
            dry_run,
            outcome_code: outcome.to_owned(),
        };
        if durable || outcome != "OK" {
            if let (Some(path), Ok(line)) = (&self.file, serde_json::to_string(&entry)) {
                if let Ok(mut file) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                {
                    let _ = writeln!(file, "{line}");
                }
            }
        }
        let mut ring = self.ring.lock().unwrap_or_else(|e| e.into_inner());
        if ring.len() == REMOTE_AUDIT_CAPACITY {
            ring.pop_front();
        }
        ring.push_back(entry);
    }

    pub fn latest(&self, limit: usize) -> Vec<RemoteAuditEntry> {
        let ring = self.ring.lock().unwrap_or_else(|e| e.into_inner());
        ring.iter().rev().take(limit).cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use burrata_service::catalog::registry;
    use serde_json::json;

    fn device(tier: Tier) -> Device {
        Device {
            id: "d1".into(),
            name: "phone".into(),
            tier,
        }
    }

    fn spec(name: &str) -> &'static CommandSpec {
        registry().lookup(name).unwrap_or_else(|| panic!("{name}"))
    }

    #[test]
    fn classification_of_the_registry() {
        let deletions: Vec<_> = registry()
            .list()
            .iter()
            .filter(|spec| classify(spec) == Class::Deletion)
            .map(|spec| spec.name.as_str())
            .collect();
        for expected in [
            "remove_radio_station",
            "remove_playlist_entries",
            "clear_playback_diagnostics",
            "cancel_download",
        ] {
            assert!(deletions.contains(&expected), "{expected} in {deletions:?}");
        }
        // restore_backup (it replaces the whole profile) and the slice 8
        // resets are catastrophic and local-only; the other names are refused regardless, and a new command
        // matching them would be too.
        let catastrophic: Vec<_> = registry()
            .list()
            .iter()
            .filter(|s| classify(s) == Class::Catastrophic)
            .map(|s| s.name.as_str())
            .collect();
        assert_eq!(
            catastrophic,
            [
                "restore_backup",
                "reset_application_settings",
                "clear_playback_history",
                "factory_reset"
            ]
        );
        for name in [
            "factory_reset",
            "wipe_library",
            "delete_all_downloads",
            "remove_account",
            "delete_account",
            "wipe_everything",
            "delete_provider_account",
        ] {
            assert!(is_catastrophic(name), "{name}");
        }
        assert!(!is_catastrophic("remove_radio_station"));
        assert!(!is_catastrophic("play_tracks"));
    }

    #[test]
    fn tiers_scope_the_tools() {
        let policy = RemotePolicy {
            remote_manage: true,
        };
        let read = spec("library_stats");
        let control = spec("pause_playback");
        let manage = spec("create_track_bookmark");
        assert_eq!(policy.check(Tier::Read, read), Ok(Verdict::Allow));
        assert_eq!(
            policy.check(Tier::Read, control).unwrap_err().code,
            ErrorCode::TokenScopeDenied
        );
        assert_eq!(policy.check(Tier::Control, control), Ok(Verdict::Allow));
        assert_eq!(
            policy.check(Tier::Control, manage).unwrap_err().code,
            ErrorCode::TokenScopeDenied
        );
        assert_eq!(policy.check(Tier::Manage, manage), Ok(Verdict::Allow));
        assert_eq!(policy.check(Tier::Admin, manage), Ok(Verdict::Allow));
    }

    #[test]
    fn remote_manage_is_off_by_default() {
        let policy = RemotePolicy {
            remote_manage: false,
        };
        let manage = spec("create_track_bookmark");
        for tier in [Tier::Manage, Tier::Admin] {
            assert_eq!(
                policy.check(tier, manage).unwrap_err().code,
                ErrorCode::RemoteForbidden
            );
        }
        // Control tools still work without remoteManage.
        assert_eq!(
            policy.check(Tier::Control, spec("pause_playback")),
            Ok(Verdict::Allow)
        );
        assert!(!policy.visible(Tier::Admin, manage));
        assert!(policy.visible(Tier::Admin, spec("pause_playback")));
    }

    #[test]
    fn deletions_need_admin_and_confirmation() {
        let policy = RemotePolicy {
            remote_manage: true,
        };
        let deletion = spec("remove_playlist_entries");
        assert_eq!(
            policy.check(Tier::Admin, deletion),
            Ok(Verdict::NeedsConfirmation)
        );
        for tier in [Tier::Control, Tier::Manage] {
            assert_eq!(
                policy.check(tier, deletion).unwrap_err().code,
                ErrorCode::TokenScopeDenied
            );
        }
        let off = RemotePolicy {
            remote_manage: false,
        };
        assert_eq!(
            off.check(Tier::Admin, deletion).unwrap_err().code,
            ErrorCode::RemoteForbidden
        );
    }

    #[test]
    fn confirmation_is_bound_single_use_and_expires() {
        let confirmations = Confirmations::default();
        let admin = device(Tier::Admin);
        let args = json!({"playlistId":"p","trackIds":["a"]});
        let now = Instant::now();
        let token = confirmations.issue_at(&admin, "remove_playlist_entries", &args, now);
        // Different args, tool or device: refused, and the token is spent.
        for (device, tool, arguments) in [
            (
                admin.clone(),
                "remove_playlist_entries",
                json!({"playlistId":"p","trackIds":["b"]}),
            ),
            (admin.clone(), "remove_radio_station", args.clone()),
            (
                Device {
                    id: "d2".into(),
                    ..admin.clone()
                },
                "remove_playlist_entries",
                args.clone(),
            ),
        ] {
            let token = confirmations.issue_at(&admin, "remove_playlist_entries", &args, now);
            let error = confirmations
                .consume_at(Some(&token), &device, tool, &arguments, now)
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::ConfirmationRequired);
            assert!(confirmations
                .consume_at(Some(&token), &admin, "remove_playlist_entries", &args, now)
                .is_err());
        }
        // The real one works once; key order does not matter.
        let reordered = json!({"trackIds":["a"],"playlistId":"p"});
        confirmations
            .consume_at(
                Some(&token),
                &admin,
                "remove_playlist_entries",
                &reordered,
                now,
            )
            .unwrap();
        assert!(confirmations
            .consume_at(Some(&token), &admin, "remove_playlist_entries", &args, now)
            .is_err());
        // Missing and expired.
        assert_eq!(
            confirmations
                .consume_at(None, &admin, "remove_playlist_entries", &args, now)
                .unwrap_err()
                .code,
            ErrorCode::ConfirmationRequired
        );
        let token = confirmations.issue_at(&admin, "remove_playlist_entries", &args, now);
        assert!(confirmations
            .consume_at(
                Some(&token),
                &admin,
                "remove_playlist_entries",
                &args,
                now + CONFIRMATION_TTL + Duration::from_secs(1)
            )
            .is_err());
        // Null and empty arguments bind the same.
        let token = confirmations.issue_at(&admin, "x", &Value::Null, now);
        confirmations
            .consume_at(Some(&token), &admin, "x", &json!({}), now)
            .unwrap();
    }

    #[test]
    fn audit_keeps_token_names() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(REMOTE_AUDIT_FILE);
        let audit = RemoteAudit::with_file(path.clone());
        let phone = device(Tier::Control);
        audit.record(&phone, "library_stats", false, "OK", false);
        audit.record(&phone, "pause_playback", false, "OK", true);
        audit.record(
            &phone,
            "create_track_bookmark",
            false,
            "TOKEN_SCOPE_DENIED",
            true,
        );
        let latest = audit.latest(10);
        assert_eq!(latest.len(), 3);
        assert_eq!(latest[0].token_name, "phone");
        let logged = std::fs::read_to_string(path).unwrap();
        assert_eq!(logged.lines().count(), 2, "reads are ring-only: {logged}");
        assert!(logged.contains("\"tokenName\":\"phone\""));
    }
}
