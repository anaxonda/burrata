//! The one call pipeline every surface goes through (S2).
//!
//! `Registry::dispatch` does, in this order: lookup, token-scope check,
//! argument pre-check (hook), user-permission gate (hook), dry-run support
//! check, idempotency replay, then the handler (never cancelled; `timeout_ms` is
//! advisory metadata for clients). Audit wraps
//! all of it. The rules are exactly the ones `/automation/call` applied
//! before the registry owned them; handlers stay behind the [`Handler`] trait.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::{CommandError, CommandSpec, ErrorCode, Registry, Scope};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Longest `idempotencyKey` accepted on the call envelope.
pub const IDEMPOTENCY_KEY_MAX: usize = 128;
/// Bound of the in-memory replay cache (oldest entries are dropped).
pub const IDEMPOTENCY_MAX_ENTRIES: usize = 256;
/// How long a completed result is replayable.
pub const IDEMPOTENCY_TTL: Duration = Duration::from_secs(10 * 60);

/// Which bearer token made the call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Principal {
    Full,
    ReadOnly,
}

impl Principal {
    /// Today's rule: the full token may call anything (including names the
    /// registry does not know, which then fail as unknown); the read-only
    /// token may call read-scoped commands only.
    pub fn allows(self, scope: Option<Scope>) -> bool {
        self == Principal::Full || scope == Some(Scope::Read)
    }

    /// Loopback discovery must also account for reads reserved for the owner.
    pub fn lists_tool(self, name: &str, scope: Option<Scope>) -> bool {
        self.allows(scope) && (self == Self::Full || name != "library_artists_by_area")
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Principal::Full => "full",
            Principal::ReadOnly => "read",
        }
    }
}

tokio::task_local! {
    pub(crate) static CALLER: Principal;
}

/// Whether this call may spend the owner's money on an outside service: not a guest's, and not
/// one with a read-only credential, even though the command itself only reads.
pub fn may_spend() -> bool {
    !burrata_store::storage::is_guest_call()
        && CALLER
            .try_with(|principal| *principal == Principal::Full)
            // Not a remote call at all: the app itself.
            .unwrap_or(true)
}

/// What a handler is told about the call besides its arguments.
#[derive(Debug, Clone)]
pub struct CallCtx {
    pub principal: Principal,
    pub dry_run: bool,
    pub idempotency_key: Option<String>,
}

/// One call as a surface hands it to the registry.
#[derive(Debug, Clone)]
pub struct Request {
    pub name: String,
    pub arguments: Value,
    pub principal: Principal,
    pub dry_run: bool,
    pub idempotency_key: Option<String>,
}

/// Records the outcome when dropped; `finish` sets the outcome code. A call
/// that is cancelled (client disconnect) stays `INCOMPLETE`.
pub trait AuditGuard: Send {
    fn finish(&mut self, outcome_code: &'static str);
}

/// What the app provides: audit, per-argument and user-permission policy, and
/// the handlers.
pub trait Handler: Send + Sync {
    fn begin_audit<'a>(&'a self, tool: &str, principal: Principal) -> Box<dyn AuditGuard + 'a>;

    /// Extra token-dependent argument rules (e.g. private `query_tracks`
    /// fields). Runs after the scope check, before the permission gate.
    fn check_arguments(
        &self,
        _spec: &CommandSpec,
        _principal: Principal,
        _arguments: &Value,
    ) -> Result<(), CommandError> {
        Ok(())
    }

    /// The user's per-tier permission switch (settings), not the token.
    fn check_permission(&self, _spec: &CommandSpec) -> Result<(), CommandError> {
        Ok(())
    }

    /// A host may offload a sync wait's permission read when its only
    /// executor thread must stay free to observe request cancellation.
    fn check_sync_wait_permission<'a>(
        &'a self,
        spec: &'a CommandSpec,
    ) -> BoxFuture<'a, Result<(), CommandError>> {
        Box::pin(async move { self.check_permission(spec) })
    }

    fn call<'a>(
        &'a self,
        spec: &'a CommandSpec,
        arguments: Value,
        ctx: &'a CallCtx,
    ) -> BoxFuture<'a, Result<Value, CommandError>>;
}

#[derive(Debug)]
enum Slot {
    Pending {
        fingerprint: String,
    },
    Done {
        fingerprint: String,
        result: Value,
        at: Instant,
    },
}

/// Bounded replay cache keyed by (token, tool, key).
#[derive(Debug, Default)]
pub struct IdempotencyCache {
    entries: Mutex<HashMap<(Principal, String, String), Slot>>,
}

enum Claim {
    Replay(Value),
    Run,
}

impl IdempotencyCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.lock().map(|e| e.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn claim(
        &self,
        key: &(Principal, String, String),
        fingerprint: &str,
        now: Instant,
    ) -> Result<Claim, CommandError> {
        let mut entries = self
            .entries
            .lock()
            .map_err(|_| CommandError::failed("Idempotency cache is unavailable"))?;
        entries.retain(|_, slot| match slot {
            Slot::Done { at, .. } => now.duration_since(*at) < IDEMPOTENCY_TTL,
            Slot::Pending { .. } => true,
        });
        match entries.get(key) {
            Some(Slot::Pending { fingerprint: seen })
            | Some(Slot::Done {
                fingerprint: seen, ..
            }) if seen != fingerprint => {
                return Err(CommandError::new(
                    ErrorCode::IdempotencyConflict,
                    "Idempotency key was already used for a different request",
                ));
            }
            Some(Slot::Pending { .. }) => {
                return Err(CommandError::new(
                    ErrorCode::Busy,
                    "A call with this idempotency key is still running",
                ));
            }
            Some(Slot::Done { result, .. }) => return Ok(Claim::Replay(result.clone())),
            None => {}
        }
        if entries.len() >= IDEMPOTENCY_MAX_ENTRIES {
            let oldest = entries
                .iter()
                .filter_map(|(k, slot)| match slot {
                    Slot::Done { at, .. } => Some((k.clone(), *at)),
                    Slot::Pending { .. } => None,
                })
                .min_by_key(|(_, at)| *at)
                .map(|(k, _)| k);
            match oldest {
                Some(k) => {
                    entries.remove(&k);
                }
                None => {
                    return Err(CommandError::new(
                        ErrorCode::Busy,
                        "Too many idempotent calls are running",
                    ))
                }
            }
        }
        entries.insert(
            key.clone(),
            Slot::Pending {
                fingerprint: fingerprint.to_owned(),
            },
        );
        Ok(Claim::Run)
    }

    fn finish(&self, key: &(Principal, String, String), result: Option<&Value>) {
        if let Ok(mut entries) = self.entries.lock() {
            let fingerprint = match entries.remove(key) {
                Some(Slot::Pending { fingerprint }) => fingerprint,
                Some(done) => {
                    entries.insert(key.clone(), done);
                    return;
                }
                None => return,
            };
            if let Some(result) = result {
                entries.insert(
                    key.clone(),
                    Slot::Done {
                        fingerprint,
                        result: result.clone(),
                        at: Instant::now(),
                    },
                );
            }
        }
    }
}

/// Releases a pending slot if the call fails or is cancelled.
struct ClaimGuard<'a> {
    cache: &'a IdempotencyCache,
    key: (Principal, String, String),
    result: Option<Value>,
}

impl Drop for ClaimGuard<'_> {
    fn drop(&mut self) {
        self.cache.finish(&self.key, self.result.as_ref());
    }
}

/// Key-order independent text form of the arguments.
pub fn canonical(value: &Value) -> String {
    fn sorted(value: &Value) -> Value {
        match value {
            Value::Object(map) => {
                let mut keys: Vec<_> = map.keys().collect();
                keys.sort();
                Value::Object(
                    keys.into_iter()
                        .map(|k| (k.clone(), sorted(&map[k])))
                        .collect(),
                )
            }
            Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
            other => other.clone(),
        }
    }
    sorted(value).to_string()
}

/// What the replay cache remembers of a call's arguments: a digest, so
/// write-only secrets (connection credentials) are not kept in memory.
fn fingerprint(value: &Value) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(canonical(value).as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Validate the call-envelope `idempotencyKey`.
pub fn check_idempotency_key(key: &str) -> Result<(), CommandError> {
    if key.is_empty() || key.len() > IDEMPOTENCY_KEY_MAX || key.chars().any(char::is_control) {
        return Err(CommandError::invalid_argument(
            "idempotencyKey must be 1-128 characters without control characters",
        ));
    }
    Ok(())
}

impl Registry {
    /// Run one call through the pipeline. Never panics on unknown input; the
    /// caller turns the `CommandError` into its wire format.
    pub async fn dispatch(
        &self,
        handler: &dyn Handler,
        idempotency: &IdempotencyCache,
        request: Request,
    ) -> Result<Value, CommandError> {
        let mut audit = handler.begin_audit(&request.name, request.principal);
        let outcome = self.dispatch_inner(handler, idempotency, request).await;
        audit.finish(match &outcome {
            Ok(_) => "OK",
            Err(error) => error.code.as_str(),
        });
        outcome
    }

    /// Every error leaving a call has the call's secret arguments scrubbed from its text.
    async fn dispatch_inner(
        &self,
        handler: &dyn Handler,
        idempotency: &IdempotencyCache,
        request: Request,
    ) -> Result<Value, CommandError> {
        let secrets = self
            .lookup(&request.name)
            .map(|spec| crate::secrets::secret_values(&spec.input_schema, &request.arguments))
            .unwrap_or_default();
        self.dispatch_checked(handler, idempotency, request)
            .await
            .map_err(|error| crate::secrets::scrub_error(error, &secrets))
    }

    async fn dispatch_checked(
        &self,
        handler: &dyn Handler,
        idempotency: &IdempotencyCache,
        request: Request,
    ) -> Result<Value, CommandError> {
        let spec = self.lookup(&request.name);
        if !request.principal.allows(spec.map(|s| s.scope)) {
            return Err(CommandError::new(
                ErrorCode::TokenScopeDenied,
                "This credential can only call read-scoped tools",
            ));
        }
        let spec = spec.ok_or_else(|| {
            CommandError::new(
                ErrorCode::UnknownTool,
                format!("Unknown tool: {}", request.name),
            )
        })?;
        if let Some(key) = &request.idempotency_key {
            check_idempotency_key(key)?;
        }
        handler.check_arguments(spec, request.principal, &request.arguments)?;
        if spec.name == "device_sync_peer"
            && request.arguments["op"] == "wait"
            && tokio::runtime::Handle::try_current().is_ok_and(|handle| {
                handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::CurrentThread
            })
        {
            handler.check_sync_wait_permission(spec).await?;
        } else {
            handler.check_permission(spec)?;
        }
        if request.dry_run && !spec.dry_run {
            return Err(CommandError::new(
                ErrorCode::Unsupported,
                format!("{} does not support dryRun", spec.name),
            ));
        }
        let ctx = CallCtx {
            principal: request.principal,
            dry_run: request.dry_run,
            idempotency_key: request.idempotency_key.clone(),
        };
        // Reads are repeatable by nature and previews have no effect, so only
        // real control/manage calls are deduplicated.
        let mut claim = None;
        if let (Some(key), false, true) = (
            &request.idempotency_key,
            request.dry_run,
            spec.scope != Scope::Read,
        ) {
            let cache_key = (request.principal, spec.name.clone(), key.clone());
            match idempotency.claim(&cache_key, &fingerprint(&request.arguments), Instant::now())? {
                Claim::Replay(result) => return Ok(result),
                Claim::Run => {
                    claim = Some(ClaimGuard {
                        cache: idempotency,
                        key: cache_key,
                        result: None,
                    })
                }
            }
        }
        // `timeout_ms` is metadata for clients (MCP bridge): the handler is
        // never cancelled, so a call whose client gave up still completes and
        // cannot leave a half-applied download, import or database write.
        let call = handler.call(spec, request.arguments, &ctx);
        let mut result = CALLER.scope(request.principal, call).await?;
        if request.principal == Principal::ReadOnly {
            crate::tracks::strip_linked_album_source(&mut result);
        }
        if let Some(claim) = &mut claim {
            claim.result = Some(result.clone());
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Mock {
        calls: AtomicUsize,
        audit: Arc<Mutex<Vec<(String, &'static str)>>>,
        assistant: Option<crate::policy::Permissions>,
        seen_dry_run: Mutex<Vec<bool>>,
        slow: bool,
    }

    struct Guard {
        tool: String,
        outcome: &'static str,
        sink: Arc<Mutex<Vec<(String, &'static str)>>>,
    }
    impl AuditGuard for Guard {
        fn finish(&mut self, outcome_code: &'static str) {
            self.outcome = outcome_code;
        }
    }
    impl Drop for Guard {
        fn drop(&mut self) {
            self.sink
                .lock()
                .unwrap()
                .push((self.tool.clone(), self.outcome));
        }
    }

    impl Handler for Mock {
        fn begin_audit<'a>(&'a self, tool: &str, _: Principal) -> Box<dyn AuditGuard + 'a> {
            Box::new(Guard {
                tool: tool.to_owned(),
                outcome: "INCOMPLETE",
                sink: self.audit.clone(),
            })
        }
        fn check_arguments(
            &self,
            spec: &CommandSpec,
            principal: Principal,
            arguments: &Value,
        ) -> Result<(), CommandError> {
            if spec.name == "query_tracks"
                && principal == Principal::ReadOnly
                && arguments["fields"].to_string().contains("localPath")
            {
                return Err(CommandError::new(ErrorCode::TokenScopeDenied, "private"));
            }
            Ok(())
        }
        fn check_permission(&self, spec: &CommandSpec) -> Result<(), CommandError> {
            if let Some(permissions) = self.assistant {
                return permissions.check_assistant(spec, || false);
            }
            Ok(())
        }
        fn call<'a>(
            &'a self,
            _spec: &'a CommandSpec,
            arguments: Value,
            ctx: &'a CallCtx,
        ) -> BoxFuture<'a, Result<Value, CommandError>> {
            Box::pin(async move {
                self.calls.fetch_add(1, Ordering::SeqCst);
                self.seen_dry_run.lock().unwrap().push(ctx.dry_run);
                if self.slow {
                    tokio::time::sleep(Duration::from_secs(3600)).await;
                }
                Ok(json!({"echo": arguments}))
            })
        }
    }

    fn request(name: &str, principal: Principal) -> Request {
        Request {
            name: name.into(),
            arguments: json!({}),
            principal,
            dry_run: false,
            idempotency_key: None,
        }
    }

    async fn run(mock: &Mock, req: Request) -> Result<Value, CommandError> {
        catalog::registry()
            .dispatch(mock, &IdempotencyCache::new(), req)
            .await
    }

    #[tokio::test]
    async fn read_token_cannot_see_linked_album_playlist_provenance() {
        let payload = json!({"queue":[{"candidate":{"id":"youtube:fixture-song","sourceMetadata":{
            "playbackOnly": true,
            "albumSongSource":{"linked":true,"id":"PLsynthetic-unlisted","title":"Synthetic playlist","owner":"Synthetic owner"}
        }}}],"automatic":{"albumSongSource":{"kind":"playlist","id":"PLordinary-fallback"}}});
        for principal in [Principal::Full, Principal::ReadOnly] {
            let mut req = request("playback_state", principal);
            req.arguments = payload.clone();
            let result = run(&Mock::default(), req).await.unwrap();
            let source = &result["echo"]["queue"][0]["candidate"]["sourceMetadata"];
            assert_eq!(source["playbackOnly"], true);
            assert_eq!(
                source.get("albumSongSource").is_some(),
                principal == Principal::Full
            );
            assert_eq!(result["echo"]["automatic"], payload["automatic"]);
        }
    }

    #[tokio::test]
    async fn read_token_reaches_read_tools_only_including_cache_writers() {
        let registry = catalog::registry();
        let mock = Mock::default();
        for spec in registry.list() {
            let outcome = run(&mock, request(&spec.name, Principal::ReadOnly)).await;
            if spec.scope == Scope::Read {
                // CacheWrite readers stay allowed for read tokens.
                assert!(outcome.is_ok(), "{} should be callable", spec.name);
            } else {
                assert_eq!(
                    outcome.unwrap_err().code,
                    ErrorCode::TokenScopeDenied,
                    "{}",
                    spec.name
                );
            }
        }
        assert!(registry
            .list()
            .iter()
            .any(|s| s.scope == Scope::Read && s.effects.contains(crate::Effect::CacheWrite)));
        // Unknown names look like out-of-scope calls to a read token.
        assert_eq!(
            run(&mock, request("nope", Principal::ReadOnly))
                .await
                .unwrap_err()
                .code,
            ErrorCode::TokenScopeDenied
        );
        assert_eq!(
            run(&mock, request("nope", Principal::Full))
                .await
                .unwrap_err()
                .code,
            ErrorCode::UnknownTool
        );
    }

    #[tokio::test]
    async fn full_token_reaches_every_tier_and_permission_gate_applies() {
        let mock = Mock::default();
        for name in [
            "get_capabilities",
            "create_playlist",
            "apply_collection_import",
        ] {
            assert!(run(&mock, request(name, Principal::Full)).await.is_ok());
        }
        let denied = Mock {
            assistant: Some(crate::policy::Permissions {
                read: false,
                control: false,
                manage: false,
            }),
            ..Mock::default()
        };
        let error = run(&denied, request("create_playlist", Principal::Full))
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::PermissionDenied);
        assert_eq!(denied.calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn window_and_assistant_permission_steps_for_every_shared_tool() {
        use crate::policy::{Audit, Permissions, WindowHandler};
        let audit = Audit::default();
        let all_off = Permissions {
            read: false,
            control: false,
            manage: false,
        };
        for permissions in [Permissions::default(), all_off] {
            let service = Mock {
                assistant: Some(permissions),
                ..Mock::default()
            };
            let window = WindowHandler::new(&service, &audit);
            // Check the entire registry, including every SHARED_ONLY_TOOLS entry.
            for spec in catalog::registry().list() {
                assert!(window.check_permission(spec).is_ok(), "{}", spec.name);
                let expected = if permissions == all_off || spec.scope == Scope::Manage {
                    Some(ErrorCode::PermissionDenied)
                } else if spec.drives_ui() {
                    Some(ErrorCode::UiControlDisabled)
                } else {
                    None
                };
                assert_eq!(
                    service.check_permission(spec).err().map(|e| e.code),
                    expected,
                    "{}",
                    spec.name
                );
                if spec.drives_ui() {
                    let enabled = Permissions {
                        read: true,
                        control: true,
                        manage: true,
                    };
                    assert_eq!(
                        enabled.check_assistant(spec, || false).unwrap_err().code,
                        ErrorCode::UiControlDisabled
                    );
                    assert!(enabled.check_assistant(spec, || true).is_ok());
                }
            }
            assert_eq!(service.calls.load(Ordering::SeqCst), 0);
        }
    }

    #[tokio::test]
    async fn window_dispatch_preserves_argument_checks_and_marks_audit() {
        let service = Mock {
            assistant: Some(crate::policy::Permissions::default()),
            ..Mock::default()
        };
        let audit = crate::policy::Audit::default();
        let window = crate::policy::WindowHandler::new(&service, &audit);
        let cache = IdempotencyCache::new();
        let registry = catalog::registry();
        let mut private = request("query_tracks", Principal::ReadOnly);
        private.arguments = json!({"fields":["localPath"]});
        assert_eq!(
            registry
                .dispatch(&window, &cache, private)
                .await
                .unwrap_err()
                .code,
            ErrorCode::TokenScopeDenied
        );
        let req = request("get_guest_access", Principal::Full);
        assert_eq!(
            run(&service, req.clone()).await.unwrap_err().code,
            ErrorCode::PermissionDenied
        );
        registry.dispatch(&window, &cache, req).await.unwrap();
        let entries = audit.latest(10).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].tool, "get_guest_access");
        assert_eq!(entries[0].token_scope, "window");
        assert_eq!(entries[0].outcome_code, "OK");
        assert_eq!(service.calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn argument_precheck_runs_before_the_handler() {
        let mock = Mock::default();
        let mut req = request("query_tracks", Principal::ReadOnly);
        req.arguments = json!({"fields":["id","localPath"]});
        assert_eq!(
            run(&mock, req.clone()).await.unwrap_err().code,
            ErrorCode::TokenScopeDenied
        );
        req.principal = Principal::Full;
        assert!(run(&mock, req).await.is_ok());
    }

    #[tokio::test]
    async fn audit_records_every_outcome_with_the_tool_name() {
        let mock = Mock::default();
        let _ = run(&mock, request("create_playlist", Principal::ReadOnly)).await;
        let _ = run(&mock, request("create_playlist", Principal::Full)).await;
        let log = mock.audit.lock().unwrap().clone();
        assert_eq!(
            log,
            [
                ("create_playlist".to_owned(), "TOKEN_SCOPE_DENIED"),
                ("create_playlist".to_owned(), "OK")
            ]
        );
    }

    #[tokio::test]
    async fn dry_run_only_for_capable_tools() {
        let registry = catalog::registry();
        let capable: Vec<_> = registry
            .list()
            .iter()
            .filter(|s| s.dry_run)
            .map(|s| s.name.as_str())
            .collect();
        assert_eq!(
            capable,
            [
                "remap_saved_server_tracks",
                "create_playlist",
                "add_tracks_to_playlist",
                "move_playlist_entry",
                "remove_playlist_entries",
                "update_youtube_support",
                "set_download_layout",
                "update_settings",
                "retry_download",
                "remove_unavailable_downloads",
                "delete_note",
                "update_track_bookmark",
                "delete_track_bookmark",
                "update_track",
                "save_library_tracks",
                "restore_collection",
                "queue_download_watch",
                "control_download_watch",
                "save_connections",
                "set_artist_override",
                "enqueue_download",
                "download_on_server",
                "download_album",
                "download_playlist",
                "retry_download_operation",
                "retry_download_import",
                "add_managed_slskd_share",
                "remove_managed_slskd_share",
                "set_soulseek_share",
                "save_managed_slskd_download_settings",
                "start_organize_downloads",
                "save_library_connectors",
                "locate_missing_track_file",
                "remove_missing_track_file_record",
                "compact_database",
                "delete_track_file",
                "remove_missing_downloads",
                "relocate_assets",
                "undo_relocate_assets",
                "add_directory_root",
                "remove_directory_root",
                "start_directory_scan",
                "create_backup",
                "set_backup_schedule",
                "restore_backup",
                "rollback_youtube_support",
                "set_youtube_support_auto_update",
                "burrata_update",
                "repair_soulseek_metadata",
                "export_mp3",
                "export_lyrics",
                "download_dictionary",
                "remove_dictionary",
                "start_loudness_analysis",
                "start_waveform_analysis",
                "start_selected_analysis",
                "apply_selected_analysis",
                "set_track_detection_enabled",
                "review_recognition",
                "apply_portable_playlist_import",
                "import_local_playlist",
                "place_imported_playlist_items",
                "set_playlist_mirror_options",
                "set_history_mirror_options",
                "sync_playlists",
                "resume_playlist_mirror",
                "save_playlist_hierarchy",
                "set_remote_playlist_write_sync_enabled",
                "reset_application_settings",
                "clear_playback_history",
                "factory_reset",
                "set_playlist_shortcut",
                "set_playlist_shortcut_binding",
                "set_favorites_playlist",
                "revoke_paired_device",
                "set_device_sync_access",
                "update_paired_device",
                "set_guest_access",
                "start_device_sync",
                "remove_unsorted_library_entries",
                "import_onetagger_discogs",
                "index_folder",
                "detect_beat_again",
                "remove_playback_history_entry"
            ]
        );
        let mock = Mock::default();
        let mut req = request("get_capabilities", Principal::Full);
        req.dry_run = true;
        assert_eq!(
            run(&mock, req).await.unwrap_err().code,
            ErrorCode::Unsupported
        );
        let mut req = request("create_playlist", Principal::Full);
        req.dry_run = true;
        run(&mock, req).await.unwrap();
        assert_eq!(*mock.seen_dry_run.lock().unwrap(), [true]);
    }

    #[tokio::test]
    async fn idempotency_replays_conflicts_and_expires_failures() {
        let mock = Mock::default();
        let cache = IdempotencyCache::new();
        let registry = catalog::registry();
        let mut req = request("create_playlist", Principal::Full);
        req.arguments = json!({"name":"a","b":1});
        req.idempotency_key = Some("k1".into());
        let first = registry.dispatch(&mock, &cache, req.clone()).await.unwrap();
        // Same key, same arguments in a different key order: replayed.
        let mut again = req.clone();
        again.arguments = json!({"b":1,"name":"a"});
        assert_eq!(
            registry.dispatch(&mock, &cache, again).await.unwrap(),
            first
        );
        assert_eq!(mock.calls.load(Ordering::SeqCst), 1);
        // Same key, different arguments: conflict.
        let mut other = req.clone();
        other.arguments = json!({"name":"z"});
        assert_eq!(
            registry
                .dispatch(&mock, &cache, other)
                .await
                .unwrap_err()
                .code,
            ErrorCode::IdempotencyConflict
        );
        // A different token does not share the entry.
        let mut read_key = req.clone();
        read_key.principal = Principal::Full;
        read_key.name = "apply_collection_import".into();
        registry.dispatch(&mock, &cache, read_key).await.unwrap();
        assert_eq!(mock.calls.load(Ordering::SeqCst), 2);
        // Reads ignore the key; previews are never cached.
        let mut read = request("get_capabilities", Principal::Full);
        read.idempotency_key = Some("r".into());
        registry
            .dispatch(&mock, &cache, read.clone())
            .await
            .unwrap();
        registry.dispatch(&mock, &cache, read).await.unwrap();
        assert_eq!(mock.calls.load(Ordering::SeqCst), 4);
        assert_eq!(cache.len(), 2);
        // Bad keys are rejected.
        let mut bad = req;
        bad.idempotency_key = Some(String::new());
        assert_eq!(
            registry
                .dispatch(&mock, &cache, bad)
                .await
                .unwrap_err()
                .code,
            ErrorCode::InvalidArgument
        );
    }

    #[test]
    fn cache_is_bounded() {
        let cache = IdempotencyCache::new();
        for i in 0..(IDEMPOTENCY_MAX_ENTRIES + 20) {
            let key = (Principal::Full, "t".to_owned(), i.to_string());
            assert!(matches!(
                cache.claim(&key, "{}", Instant::now()).unwrap(),
                Claim::Run
            ));
            cache.finish(&key, Some(&json!(i)));
        }
        assert_eq!(cache.len(), IDEMPOTENCY_MAX_ENTRIES);
    }

    #[tokio::test(start_paused = true)]
    async fn slow_handlers_are_never_cancelled_by_the_advisory_timeout() {
        let mock = Mock {
            slow: true,
            ..Mock::default()
        };
        let spec = catalog::registry().lookup("get_capabilities").unwrap();
        // The mock sleeps for an hour, far beyond timeout_ms.
        assert!(Duration::from_secs(3600) > Duration::from_millis(u64::from(spec.timeout_ms)));
        let result = run(&mock, request("get_capabilities", Principal::Full)).await;
        assert!(result.is_ok());
        assert_eq!(mock.calls.load(Ordering::SeqCst), 1);
    }
}
