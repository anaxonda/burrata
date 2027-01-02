//! The daemon's [`Handler`]: audit, permission policy and the four tools the
//! registry leaves to the host (`get_automation_audit`, `get_capabilities`,
//! `get_app_status`, `wait_for`).
//!
//! The policy matches the desktop app's `AutomationService`: the user's
//! per-tier switches live in the store preference `automation.permissions.v1`
//! (defaults read+control, not manage), and read tokens may not request the
//! private `query_tracks` fields. The daemon never drives a UI, so UI-driving
//! commands are not listed and answer `UNSUPPORTED`.
use crate::remote::RemoteAudit;
use burrata_service::{
    events::{EventBus, NameFilter},
    handlers,
    policy::Audit,
    AuditGuard, BoxFuture, CallCtx, CommandError, CommandSpec, ErrorCode, Handler,
    IdempotencyCache, Principal, ServiceCtx,
};
use serde_json::{json, Value};
use std::{sync::Arc, time::Instant};

pub use burrata_service::policy::{Permissions, AUDIT_CAPACITY, PERMISSIONS_KEY};

/// The one desktop-window command a daemon host can run itself: its provider sign-in window.
const LOGIN_WINDOW_TOOL: &str = "start_managed_provider_login";

const GUIDANCE: &str = "Headless Burrata daemon: data tools and playback control (audio plays on the daemon machine's default output device; unless started with --no-playback). Commands that need the desktop window (UI tools) answer UNSUPPORTED. From a shell, use burrata-cli with --data-dir pointing at the daemon's data directory.";

tokio::task_local! {
    /// Set while a call or a listing arrives with an assistant credential of this computer. Never
    /// for paired devices, guests, browser sessions or network clients.
    pub(crate) static LOCAL_ASSISTANT: ();
}

pub struct DaemonService {
    pub ctx: ServiceCtx,
    pub(crate) writers: tokio::sync::watch::Sender<bool>,
    pub idempotency: IdempotencyCache,
    audit: Audit,
    /// Every call that arrived over the network, with the token's name.
    pub remote_audit: RemoteAudit,
    /// Concurrency and rate limits for `/v1/stream`.
    pub stream: crate::stream::StreamLimits,
    started: Instant,
    bus: Arc<EventBus>,
    /// "Share on network" control, set by the desktop's embedded host only.
    pub share: std::sync::OnceLock<Arc<dyn crate::embedded::ShareControl>>,
    /// Runtime on/off for the daemon's own network listener (the Android app).
    /// "Share on network" as the desktop app does it, on a player behind a window.
    pub(crate) app_share: std::sync::OnceLock<Arc<crate::app_share::AppShare>>,
    pub share_manager: std::sync::OnceLock<Arc<crate::embedded::ShareManager>>,
    /// The paired-device tools on a daemon without an embedded share host.
    pub device_tools: std::sync::OnceLock<Arc<dyn crate::embedded::ShareControl>>,
    /// Where the server listens now (for `get_server_visibility`) and how to restart it.
    pub visibility: std::sync::OnceLock<crate::visibility::Running>,
    pub restart_signal: std::sync::OnceLock<Arc<crate::backups::RestartSignal>>,
    data_dir: std::path::PathBuf,
    /// Set on the app's library: where its links to other servers are kept.
    pub server_links: std::sync::OnceLock<(
        std::path::PathBuf,
        Arc<dyn burrata_providers::connections::CredentialStore>,
    )>,
    /// Party mode (item 73c): state and tools of the shared party.
    pub party: Arc<crate::party::Party>,
}

fn unsupported(what: &str) -> CommandError {
    CommandError::new(
        ErrorCode::Unsupported,
        format!("{what} is not available in the headless daemon"),
    )
}

impl DaemonService {
    /// What runs now; an address Tailscale reported after start-up is filled in.
    fn running_visibility(&self) -> crate::visibility::Running {
        let mut running = self.visibility.get().cloned().unwrap_or_default();
        if running.tailscale_ip.is_none() {
            running.tailscale_ip = crate::tailscale::known_ipv4();
        }
        running
    }

    pub fn new(ctx: ServiceCtx, bus: Arc<EventBus>, data_dir: &std::path::Path) -> Arc<Self> {
        Arc::new(Self {
            ctx,
            writers: tokio::sync::watch::channel(false).0,
            idempotency: IdempotencyCache::new(),
            audit: Audit::default(),
            remote_audit: RemoteAudit::with_file(data_dir.join(crate::remote::REMOTE_AUDIT_FILE)),
            stream: crate::stream::StreamLimits::new(data_dir),
            started: Instant::now(),
            bus,
            share: std::sync::OnceLock::new(),
            share_manager: std::sync::OnceLock::new(),
            app_share: std::sync::OnceLock::new(),
            device_tools: std::sync::OnceLock::new(),
            visibility: std::sync::OnceLock::new(),
            restart_signal: std::sync::OnceLock::new(),
            data_dir: data_dir.to_path_buf(),
            server_links: std::sync::OnceLock::new(),
            party: crate::party::Party::new(),
        })
    }

    pub(crate) fn window_handler(&self) -> burrata_service::policy::WindowHandler<'_> {
        burrata_service::policy::WindowHandler::new(self, &self.audit)
    }

    pub fn permissions(&self) -> Result<Permissions, CommandError> {
        // Runs on request workers: a busy store (a large sync holding every
        // connection) must not pin one, so hand the worker's queue to another.
        Self::read_permissions(&self.ctx.store)
    }

    fn read_permissions(
        store: &burrata_store::storage::Store,
    ) -> Result<Permissions, CommandError> {
        crate::off_worker(|| store.get_json_preference(PERMISSIONS_KEY))
            .map_err(CommandError::failed)?
            .map(serde_json::from_value)
            .transpose()
            .map(Option::unwrap_or_default)
            .map_err(|error| CommandError::failed(error.to_string()))
    }

    fn check_tool_permission(
        spec: &CommandSpec,
        permissions: Permissions,
    ) -> Result<(), CommandError> {
        if spec.name == "reject_ai_match"
            && crate::party::CALLER
                .try_with(|device| {
                    let local = burrata_service::device_sync::CALLER
                        .try_with(|caller| caller.local)
                        .unwrap_or(false);
                    crate::remote_http::browser_rejection(local, device, &spec.name)
                })
                .unwrap_or(false)
        {
            return permissions.check(burrata_service::Scope::Control);
        }
        permissions.check(spec.scope)
    }

    fn capabilities(&self, arguments: &Value) -> Result<Value, CommandError> {
        require_no_arguments(arguments, "get_capabilities")?;
        let tools: Vec<Value> = burrata_service::catalog::registry()
            .list()
            .iter()
            // A network client's copy is narrowed again (`narrow_capabilities`).
            .filter(|spec| self.offers(spec, true))
            .map(|spec| json!({"name":spec.name,"scope":spec.scope.as_str()}))
            .collect();
        Ok(json!({
            "contractVersion":burrata_core::api_version::CONTRACT_VERSION,"schemaVersion":1,
            "server":crate::version::server_json(),
            "tools":tools,"guidance":GUIDANCE,
            "features":{"headless":true,
                "uiControl":LOCAL_ASSISTANT.try_with(|_| ()).is_ok()
                    && self.ctx.window_bridge.is_some()
                    && self.ui_control(),"playbackEngine":self.ctx.playback.is_some()}
        }))
    }

    /// Whether a tool listing offers `spec`. Desktop-window commands are left out, except the sign-in
    /// window of this host's own login surface (Android's WebView), offered only to the host's own
    /// local credential (`own_credential`), never to a paired or guest device.
    pub(crate) fn lists(&self, spec: &CommandSpec, own_credential: bool) -> bool {
        if handlers::window_only(&spec.name)
            && !burrata_service::tracks::CallerScope::current().shows_host_paths()
        {
            return false;
        }
        !spec.drives_ui()
            || (own_credential && spec.name == LOGIN_WINDOW_TOOL && self.opens_login_window())
            || self.asks_page(spec)
    }

    /// Whether this call is an assistant of this computer asking the window's page.
    fn asks_page(&self, spec: &CommandSpec) -> bool {
        LOCAL_ASSISTANT.try_with(|_| ()).is_ok()
            && self.ctx.window_bridge.is_some()
            && handlers::PAGE_TOOLS.contains(&spec.name.as_str())
    }

    /// What a listing shows: `lists`, and page tools only while the user allows them.
    pub(crate) fn offers(&self, spec: &CommandSpec, own_credential: bool) -> bool {
        self.lists(spec, own_credential) && (!self.asks_page(spec) || self.ui_control())
    }

    /// The user's "Allow agents to drive the UI" switch.
    fn ui_control(&self) -> bool {
        crate::off_worker(|| burrata_service::policy::ui_control_enabled(&self.ctx.store))
    }

    fn opens_login_window(&self) -> bool {
        self.ctx
            .provider_session
            .as_ref()
            .is_some_and(|host| host.opens_login_window())
    }

    /// Whether calling `spec` would open this host's sign-in window for someone `lists` does not
    /// offer it to. A host with no window opens nothing, so its sign-in hint stays callable.
    pub(crate) fn refuses_login_window(&self, spec: &CommandSpec, own_credential: bool) -> bool {
        spec.name == LOGIN_WINDOW_TOOL
            && self.opens_login_window()
            && !self.lists(spec, own_credential)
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
            .map(|playback| {
                let mut snapshot = playback.snapshot_page(0, 1);
                burrata_service::tracks::strip_native_playback_fields(&mut snapshot);
                snapshot
            })
            .unwrap_or_else(|| json!({"status":"idle"}));
        let mut status = json!({
            "running":true,"headless":true,
            "uptimeSeconds":self.started.elapsed().as_secs(),
            "permissions":{"read":permissions.read,"control":permissions.control,"manage":permissions.manage,"uiControl":false},
            "playback":playback,
        });
        if let Some(maintenance) = burrata_store::storage::maintenance::maintenance_status() {
            status["maintenance"] = maintenance;
        }
        if summary {
            status =
                json!({"running":true,"headless":true,"playback":status["playback"]["status"]});
        }
        let (downloads, analyses) = burrata_service::app_status::active_jobs(&self.ctx.store)
            .map_err(CommandError::failed)?;
        let playing = if summary {
            status["playback"].as_str()
        } else {
            status["playback"]["status"].as_str()
        }
        .unwrap_or("idle")
        .to_owned();
        let info = crate::version::server_info();
        burrata_service::app_status::add_build_and_busy(
            &mut status,
            &info.app_version,
            &info.build_id,
            burrata_service::app_status::is_busy(&playing, downloads, analyses),
        );
        status["burrataUpdate"] = burrata_service::app_update::status(&self.ctx.store);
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
        Ok(json!({"items":self.audit.latest(limit)?,"remote":self.remote_audit.latest(limit)}))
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
        Box::new(self.audit.begin(tool, principal))
    }

    fn check_arguments(
        &self,
        spec: &CommandSpec,
        principal: Principal,
        arguments: &Value,
    ) -> Result<(), CommandError> {
        if spec.name == "query_tracks" {
            burrata_service::policy::check_query_tracks(principal, arguments)?;
        }
        if handlers::window_only(&spec.name)
            && !burrata_service::tracks::CallerScope::current().shows_host_paths()
        {
            return Err(CommandError::new(
                ErrorCode::UnknownTool,
                format!("Unknown tool: {}", spec.name),
            ));
        }
        // Host availability applies to the embedded window too.
        // Anything `lists` offers to the host itself may be called. A host with no login window also
        // takes the sign-in call: its handler answers with a hint to sign in on a device and sync.
        // An assistant of a player with a window is not one of them: it is refused like every
        // other tool that drives the window, before its arguments are looked at.
        let login_hint = spec.name == LOGIN_WINDOW_TOOL
            && self.ctx.provider_session.is_some()
            && !(LOCAL_ASSISTANT.try_with(|_| ()).is_ok() && self.ctx.window_bridge.is_some());
        if !self.lists(spec, true) && !login_hint {
            return Err(unsupported(&format!(
                "{} (it drives the desktop window)",
                spec.name
            )));
        }
        Ok(())
    }

    fn check_permission(&self, spec: &CommandSpec) -> Result<(), CommandError> {
        let permissions = self.permissions()?;
        if self.asks_page(spec) {
            return permissions.check_assistant(spec, || self.ui_control());
        }
        Self::check_tool_permission(spec, permissions)
    }

    fn check_sync_wait_permission<'a>(
        &'a self,
        spec: &'a CommandSpec,
    ) -> BoxFuture<'a, Result<(), CommandError>> {
        Box::pin(async move {
            let store = Arc::downgrade(&self.ctx.store);
            let (queued, _request) = tokio::sync::oneshot::channel::<()>();
            let permissions = tokio::task::spawn_blocking(move || {
                let Some(store) = store.upgrade().filter(|_| !queued.is_closed()) else {
                    return Err(CommandError::failed("Sync wait cancelled"));
                };
                Self::read_permissions(&store)
            })
            .await
            .map_err(|_| CommandError::failed("Could not read permissions"))??;
            Self::check_tool_permission(spec, permissions)
        })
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
            // The window shows a brief notice while an assistant acts on it.
            if self.asks_page(spec) {
                if let Some(bridge) = &self.ctx.window_bridge {
                    bridge.notify_page("automation-ui-control", json!({"tool":spec.name}));
                }
            }
            // The queue belongs to the party while one runs: a device takes control of it as it is.
            if spec.name == "speakers_take" && self.party.is_active() {
                return handlers::take_speakers_as_they_are(&self.ctx, &arguments);
            }
            if spec.name == "detect_beat_again" && arguments.get("beatKey").is_some() {
                let audio = self.stream.beats.reset_target(&arguments, call.principal)?;
                return handlers::detect_again(&self.ctx, &arguments, Some(audio)).await;
            }
            if handlers::handles(&spec.name) {
                use burrata_service::Effect;
                // The guest mark is task-local and the file worker below is another task.
                let mut ctx = if burrata_store::storage::is_guest_call() {
                    self.ctx.without_host_accounts()
                } else {
                    self.ctx.clone()
                };
                // `Remote` unless the window's own route entered the local scope.
                ctx.caller = burrata_service::tracks::CallerScope::current();
                let mut result = if spec.effects.contains(Effect::Filesystem)
                    || spec.effects.contains(Effect::Downloads)
                {
                    // A disconnected HTTP caller can drop its future during a
                    // blocking write. The admitted task owns the lease receiver.
                    let admission = self.writers.subscribe();
                    if *admission.borrow() {
                        return Err(CommandError::failed("Daemon is stopping"));
                    }
                    let name = spec.name.clone();
                    // Who is calling stays behind on this task unless it is taken along.
                    let marks = handlers::CallerMarks::capture();
                    tokio::spawn(async move {
                        let _admission = admission;
                        marks
                            .scope(Box::pin(handlers::call(&ctx, &name, arguments)))
                            .await
                    })
                    .await
                    .map_err(|_| CommandError::failed("File worker stopped"))??
                } else {
                    handlers::call(&ctx, &spec.name, arguments).await?
                };
                // Queue entries carry who added them while a party runs.
                if matches!(
                    spec.name.as_str(),
                    "playback_state" | "queue_tracks" | "get_playback_snapshot"
                ) || result.get("queueRevision").is_some()
                {
                    self.party.decorate(&mut result);
                    self.party.redact_for_guest(&self.ctx, &mut result);
                }
                return Ok(result);
            }
            match spec.name.as_str() {
                "get_automation_audit" => self.audit_log(&arguments),
                "get_capabilities" => self.capabilities(&arguments),
                "get_app_status" => self.app_status(&arguments),
                "get_stream_beats" => {
                    let store = self.ctx.store.clone();
                    self.stream.beats.guest_answer(&arguments, &store).await;
                    self.stream.beats.command(arguments, call.principal, store)
                }
                name if self.app_share.get().is_some()
                    && crate::app_share::AppShare::handles(name) =>
                {
                    self.app_share
                        .get()
                        .unwrap()
                        .call(name, arguments)
                        .await
                }
                name if crate::party::TOOLS.contains(&name) => {
                    self.party.tool(&self.ctx, name, &arguments).await
                }
                "set_network_share" if self.share_manager.get().is_some() => {
                    self.share_manager.get().unwrap().set(&arguments).await
                }
                "get_server_visibility" if self.share_manager.get().is_some() => {
                    Ok(self.share_manager.get().unwrap().visibility().await)
                }
                "set_server_visibility" if self.share_manager.get().is_some() => {
                    self.share_manager
                        .get()
                        .unwrap()
                        .set_visibility(&arguments)
                        .await
                }
                "get_server_visibility" => {
                    let running = self.running_visibility();
                    crate::visibility::status(&self.data_dir, &running).map_err(CommandError::failed)
                }
                "set_server_visibility" => {
                    let running = self.running_visibility();
                    let tier = crate::party::CALLER.try_with(|device| device.tier).ok();
                    let (result, restart) =
                        crate::visibility::set(&self.data_dir, &running, &arguments, tier)
                            .map_err(CommandError::invalid_argument)?;
                    if restart {
                        if let Some(signal) = self.restart_signal.get().cloned() {
                            // After this answer has left, so the page sees it.
                            tokio::spawn(async move {
                                tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                                signal.request();
                            });
                        }
                    }
                    Ok(result)
                }
                "request_device_sync_access" if arguments["peer"].is_string() => {
                    self.ctx
                        .device_sync
                        .clone()
                        .ok_or_else(|| {
                            CommandError::new(ErrorCode::Unsupported, "Device sync is not available")
                        })?
                        .require_local_then()?
                        .request_access_from(arguments["peer"].as_str().unwrap_or_default())
                        .await
                }
                "get_network_share"
                | "create_share_invite"
                | "set_network_share"
                | "revoke_paired_device"
                | "set_device_sync_access"
                | "update_paired_device"
                | "list_paired_devices"
                | "get_guest_access"
                | "get_my_permissions"
                | "set_guest_access"
                | "give_guest_lasting_access"
                | "rename_this_device"
                | "request_device_sync_access" => {
                    let device_tool = matches!(
                        spec.name.as_str(),
                        // A headless server answers these itself: its own token store and web side.
                        "get_network_share"
                            | "create_share_invite"
                            | "list_paired_devices"
                            | "request_device_sync_access"
                            | "rename_this_device"
                            | "set_device_sync_access"
                            | "update_paired_device"
                            | "get_my_permissions"
                            | "get_guest_access"
                            | "set_guest_access"
                            | "give_guest_lasting_access"
                            | "revoke_paired_device"
                    );
                    let control = self
                        .share
                        .get()
                        .or_else(|| device_tool.then(|| self.device_tools.get()).flatten());
                    crate::embedded::share_tool(control, &spec.name, &arguments)
                }
                "get_server_link_status" | "link_server" | "unlink_server"
                    if arguments["kind"].as_str() == Some("device")
                        // Without a kind the status asks for every kind this host has; a server
                        // host only has device links, so that is the answer.
                        || (spec.name == "get_server_link_status"
                            && self.server_links.get().is_none()
                            && arguments.get("kind").map_or(true, Value::is_null)) =>
                {
                    let mut arguments = arguments.clone();
                    if spec.name == "get_server_link_status" {
                        arguments["kind"] = Value::from("device");
                    }
                    self.ctx
                        .device_sync
                        .clone()
                        .ok_or_else(|| {
                            CommandError::new(ErrorCode::Unsupported, "Device sync is not available")
                        })?
                        .require_local_then()?
                        .server_link_tool(&spec.name, &arguments)
                        .await
                }
                // The app's library keeps its links to other servers; only this machine's
                // own programs may change them.
                "get_server_link_status" | "link_server" | "unlink_server"
                    if self.server_links.get().is_some() =>
                {
                    let (dir, secrets) = self.server_links.get().expect("checked");
                    let sync = self
                        .ctx
                        .device_sync
                        .clone()
                        .ok_or_else(|| {
                            CommandError::new(ErrorCode::Unsupported, "Device sync is not available")
                        })?
                        .require_local_then()?;
                    let mut value = burrata_service::server_link::server_link_tool(
                        dir,
                        secrets.clone(),
                        &spec.name,
                        arguments.clone(),
                    )
                    .await
                    .map_err(CommandError::failed)?;
                    let every_kind = arguments.get("kind").map_or(true, Value::is_null);
                    if spec.name == "get_server_link_status" && every_kind {
                        value["devices"] = json!(sync.linked_devices());
                        if let Some(error) = sync.pairing_error() {
                            value["pairingError"] = json!(error);
                        }
                    }
                    Ok(value)
                }
                "get_server_link_status" | "link_server" | "unlink_server" => {
                    Err(CommandError::new(
                        ErrorCode::Unsupported,
                        "Linking a library or download server is only available in the desktop app; use kind device here".to_owned(),
                    ))
                }
                // Observes the engine, the store and the playback frontend,
                // woken early by any bus event.
                "wait_for" => {
                    let wake = self.bus.subscribe(None, NameFilter::parse(None));
                    burrata_service::wait::wait_for(&self.ctx, Some(wake), arguments).await
                }
                other => Err(CommandError::new(
                    ErrorCode::UnknownTool,
                    format!("Unknown tool: {other}"),
                )),
            }
        })
    }
}
