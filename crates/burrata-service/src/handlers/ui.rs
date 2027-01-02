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
        // Identifying what is playing taps the engine's own decoded audio, so a host that plays through the
        // engine (the Android app and the headless daemon) needs no window for it.
        if ctx.ui_bridge.is_none() || ctx.window_bridge.is_some() {
            if let Some(playback) = ctx.playback.clone().filter(|p| p.native_enabled()) {
                match name {
                    "identify_playing_track" => {
                        let capture_id = identification_capture_id(&a, false)?;
                        let found = playback
                            .identify_playing_track_for(capture_id)
                            .await
                            .map_err(CommandError::failed)?;
                        return serde_json::to_value(found)
                            .map_err(|e| CommandError::failed(e.to_string()));
                    }
                    "cancel_playing_track_identification" => {
                        let capture_id = identification_capture_id(&a, true)?.ok_or_else(|| {
                            CommandError::invalid_argument("captureId is required")
                        })?;
                        return Ok(serde_json::json!({
                            "cancelled": playback.cancel_playing_track_identification(&capture_id)
                        }));
                    }
                    _ => {}
                }
            } else if matches!(
                name,
                "identify_playing_track" | "cancel_playing_track_identification"
            ) {
                return Err(CommandError::new(
                    ErrorCode::Unsupported,
                    "Native playback is unavailable on this host",
                ));
            }
        }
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

/// The optional `captureId` (a canonical UUID) that scopes one identification so it can be cancelled.
fn identification_capture_id(a: &Value, required: bool) -> Result<Option<String>, CommandError> {
    let object = a.as_object().ok_or_else(|| {
        CommandError::invalid_argument("Audio identification arguments must be an object")
    })?;
    if object.keys().any(|key| key != "captureId") {
        return Err(CommandError::invalid_argument(
            "Audio identification accepts only a captureId UUID",
        ));
    }
    match object.get("captureId") {
        None if required => Err(CommandError::invalid_argument(
            "captureId is required to cancel audio identification",
        )),
        None => Ok(None),
        Some(value) => {
            let id = value
                .as_str()
                .filter(|id| {
                    id.len() == 36 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
                })
                .ok_or_else(|| {
                    CommandError::invalid_argument("captureId must be a canonical UUID")
                })?;
            Ok(Some(id.to_owned()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_ids_are_canonical_uuids_and_nothing_else_is_accepted() {
        let id = "123e4567-e89b-12d3-a456-426614174000";
        assert_eq!(
            identification_capture_id(&serde_json::json!({}), false).unwrap(),
            None
        );
        assert_eq!(
            identification_capture_id(&serde_json::json!({"captureId": id}), true)
                .unwrap()
                .as_deref(),
            Some(id)
        );
        assert!(identification_capture_id(&serde_json::json!({}), true).is_err());
        assert!(identification_capture_id(&serde_json::json!({"captureId": "x"}), false).is_err());
        assert!(identification_capture_id(&serde_json::json!({"other": 1}), false).is_err());
    }
}
