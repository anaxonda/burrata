//! Window-only tools, group D: agents driving the window, and the window's replies to requests.
//! Names listed here are offered to the desktop window alone ([`super::window_only`]).
use crate::{
    args::str_arg, page_requests::PageBridge, policy, BoxFuture, CommandError, ErrorCode,
    ServiceCtx,
};
use serde_json::{json, Value};
use std::time::Duration;

/// What the host does for this group.
pub trait WindowBridgeHost: Send + Sync {
    /// The requests waiting for the page.
    fn page(&self) -> &PageBridge;
    /// An event for the page that waits for nothing; without a window it is dropped.
    fn notify_page(&self, event: &str, payload: Value);
    /// `set_automation_frontend_ready`, with the window's startup timings.
    fn page_ready(&self, arguments: &Value);
    fn startup_timings(&self) -> Option<Value>;
    /// Asks the window's own process (not the page) and waits for its one answer. No window, more
    /// than one, a window that closes and no answer in `timeout` are all errors.
    fn ask_app<'a>(
        &'a self,
        kind: &'a str,
        payload: Value,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<Value, CommandError>>;
    /// The answer to [`WindowBridgeHost::ask_app`]. Unknown and finished ids are ignored.
    fn app_replied(&self, request_id: &str, answer: Result<Value, String>);
    /// Whether a browser extension is connected to the window. Gone with the window.
    fn companion_connected(&self, connected: bool);
    /// "Keep playing when the window is closed" is on and somebody hears something.
    fn plays_on(&self) -> bool;
    /// What backups use while there is no window.
    fn keep_preferences(&self, preferences: &Value) -> Result<(), CommandError>;
}

/// The tools that work by asking the page. A daemon with a window offers these, and no other
/// UI-driving tool, to the assistant credential of its own computer.
pub const PAGE_TOOLS: &[&str] = &[
    "inspect_playback_layout",
    "interact_queue_ui",
    "set_player_panel",
    "search_ui",
    "inspect_search_ui",
    "inspect_search_cards",
    "open_search_card",
    "set_search_continuation",
    "play_search_result",
    "navigate_ui",
    "download_loaded_catalog_release_album",
    "download_loaded_local_playlist",
];

pub(super) const NAMES: &[&str] = &[
    "get_automation_status",
    "set_automation_permissions",
    "set_automation_frontend_ready",
    "automation_playback_complete",
    "automation_queued_playback_update",
    "automation_layout_complete",
    "automation_search_ui_complete",
    "automation_search_controls_complete",
    "automation_player_panel_complete",
    "automation_ui_navigation_complete",
    "window_reply",
    "window_companion",
    "window_closing",
];

fn switch(a: &Value, key: &str) -> Result<bool, CommandError> {
    a.get(key)
        .and_then(Value::as_bool)
        .ok_or_else(|| CommandError::invalid_argument(format!("{key} must be true or false")))
}

/// An optional text argument; JSON null and absence are the same.
fn text<'a>(a: &'a Value, key: &str) -> Option<&'a str> {
    a.get(key).and_then(Value::as_str)
}

fn status(ctx: &ServiceCtx) -> Result<Value, CommandError> {
    let p = policy::permissions(&ctx.store).unwrap_or_default();
    let playback = ctx
        .playback
        .as_ref()
        .map(|playback| playback.snapshot_page(0, 1))
        .unwrap_or_else(|| json!({"status":"idle"}));
    let mut status = json!({"running":true,"permissions":{
        "read":p.read,"control":p.control,"manage":p.manage,
        "uiControl":policy::ui_control_enabled(&ctx.store)},"playback":playback});
    if let Some(timings) = ctx
        .window_bridge
        .as_ref()
        .and_then(|host| host.startup_timings())
    {
        status["startupTimings"] = timings;
    }
    Ok(status)
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        match name {
            "get_automation_status" => return status(ctx),
            "set_automation_permissions" => {
                policy::set_permission_values(
                    &ctx.store,
                    switch(&a, "control")?,
                    switch(&a, "manage")?,
                    a.get("uiControl").and_then(Value::as_bool),
                )
                .map_err(CommandError::failed)?;
                return status(ctx);
            }
            // Replies of the old WebView playback engine. This host never asks it anything, so
            // every id is unknown.
            "automation_playback_complete" | "automation_queued_playback_update" => {
                return Ok(json!({"accepted":false}));
            }
            _ => {}
        }
        let host = ctx.window_bridge.as_deref().ok_or_else(|| {
            CommandError::new(ErrorCode::Unsupported, "This is unavailable on this host")
        })?;
        if name == "window_companion" {
            host.companion_connected(a["connected"] == true);
            return Ok(Value::Null);
        }
        if name == "window_closing" {
            if let Some(preferences) = a.get("frontendPreferences").filter(|v| !v.is_null()) {
                host.keep_preferences(preferences)?;
            }
            return Ok(json!({"keepPlaying": host.plays_on()}));
        }
        let page = host.page();
        if name == "set_automation_frontend_ready" {
            host.page_ready(&a);
            return Ok(Value::Null);
        }
        let id = str_arg(&a, "requestId", 200)?;
        match name {
            // The page's report is checked by the bridge; what only a native window can add to
            // the layout report is left out here.
            "automation_layout_complete" => {
                page.complete_layout_request(&id, a["layout"].clone(), |_| {})
            }
            "automation_search_ui_complete" => page.complete_search_ui_request(
                &id,
                &str_arg(&a, "status", 100)?,
                &str_arg(&a, "sourceId", 100)?,
                &str_arg(&a, "kind", 100)?,
                &a["resultCounts"],
                a.get("sourceCoverage").filter(|v| !v.is_null()),
                text(&a, "errorCode"),
            ),
            "automation_search_controls_complete" => {
                page.complete_search_control_request(&id, &a["result"])
            }
            "automation_player_panel_complete" => page.complete_player_panel_request(
                &id,
                &str_arg(&a, "panel", 100)?,
                &str_arg(&a, "status", 100)?,
            ),
            "automation_ui_navigation_complete" => page.complete_ui_navigation_request(
                &id,
                &str_arg(&a, "destination", 2000)?,
                &str_arg(&a, "status", 100)?,
                text(&a, "releaseRevision"),
                a.get("trackCount")
                    .and_then(Value::as_u64)
                    .map(|count| count as usize),
                text(&a, "collectionRevision"),
                a.get("classicalPage").filter(|v| !v.is_null()),
                a.get("navigationTimings").filter(|v| !v.is_null()),
            ),
            "window_reply" => host.app_replied(
                &id,
                match text(&a, "error") {
                    Some(error) => Err(error.chars().take(500).collect()),
                    None => Ok(a["result"].clone()),
                },
            ),
            _ => {
                return Err(CommandError::new(
                    ErrorCode::UnknownTool,
                    format!("Unknown tool: {name}"),
                ))
            }
        }
        Ok(Value::Null)
    })
}
