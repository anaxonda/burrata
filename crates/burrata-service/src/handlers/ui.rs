//! Tools that drive or inspect the live webview UI, reached through
//! [`UiBridge`](crate::UiBridge). A host without a webview answers UNSUPPORTED.
use crate::{BoxFuture, CommandError, ErrorCode, ServiceCtx};
use serde_json::Value;

pub(super) const NAMES: &[&str] = &[
    "capture_main_ui",
    "inspect_playback_layout",
    "resize_app_window",
    "interact_queue_ui",
    "set_player_panel",
    "search_ui",
    "inspect_search_ui",
    "inspect_search_cards",
    "open_search_card",
    "set_search_continuation",
    "play_search_result",
    "navigate_ui",
    "identify_playing_track",
    "cancel_playing_track_identification",
];

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let bridge = ctx.ui_bridge.as_deref().ok_or_else(|| {
            CommandError::new(
                ErrorCode::Unsupported,
                "The UI bridge is unavailable on this host",
            )
        })?;
        match name {
            "capture_main_ui" => bridge.capture_main_ui(&a).await,
            "inspect_playback_layout" => bridge.inspect_playback_layout().await,
            "resize_app_window" => bridge.resize_app_window(&a).await,
            "interact_queue_ui" => bridge.interact_queue_ui(&a).await,
            "set_player_panel" => bridge.set_player_panel(&a).await,
            "search_ui" => bridge.search_ui(&a).await,
            "inspect_search_ui" => bridge.search_control("inspect", &a).await,
            "inspect_search_cards" => bridge.search_control("inspect_cards", &a).await,
            "open_search_card" => bridge.search_control("open_card", &a).await,
            "set_search_continuation" => bridge.search_control("set_continue", &a).await,
            "play_search_result" => bridge.search_control("play", &a).await,
            "navigate_ui" => bridge.navigate_ui(&a).await,
            "identify_playing_track" => bridge.identify_playing_track(&a).await,
            "cancel_playing_track_identification" => {
                bridge.cancel_playing_track_identification(&a).await
            }
            _ => Err(CommandError::new(
                ErrorCode::UnknownTool,
                format!("Unknown tool: {name}"),
            )),
        }
    })
}
