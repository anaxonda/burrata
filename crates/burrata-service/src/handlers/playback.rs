//! Playback control tools. Native playback is reached through
//! `ServiceCtx::playback`; everything that depends on the frontend (webview
//! player fallback, queued receipts, queue undo) goes through the app's
//! `PlaybackFrontend`.
use crate::{
    args::{require_no_arguments, str_arg, string_array},
    support::radio_station_track,
    tracks::required_track,
    BoxFuture, CommandError, ErrorCode, PauseAfterTarget, PlaybackFrontend, ServiceCtx,
};
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &[
    "play_chapter",
    "play_radio_station",
    "playback_state",
    "play_tracks_queued",
    "get_playback_operation",
    "cancel_playback_operation",
    "play_tracks",
    "pause_playback",
    "set_pause_after",
    "resume_playback",
    "queue_tracks",
    "restore_queue",
    "snapshot_queue",
    "restore_queue_snapshot",
    "seek_playback",
    "set_volume",
    "inspect_native_output",
    "get_live_bpm",
    "set_waveform_demand",
];

fn frontend(ctx: &ServiceCtx) -> Result<&dyn PlaybackFrontend, CommandError> {
    ctx.playback_frontend.as_deref().ok_or_else(|| {
        CommandError::new(
            ErrorCode::Unsupported,
            "Playback control is unavailable on this host",
        )
    })
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let result = match name {
            "play_chapter" => {
                let id = str_arg(&a, "trackId", 300)?;
                let track = required_track(&ctx.store, &id)?;
                if track.playback_range.is_none() {
                    return Err(CommandError::invalid_argument(
                        "trackId must identify a registered chapter",
                    ));
                }
                frontend(ctx)?
                    .playback("play", vec![id], None, None, None)
                    .await?
            }
            "play_radio_station" => {
                let station_id = str_arg(&a, "stationId", 120)?;
                let station = burrata_providers::radio::get_radio_stations_saved(&ctx.store)
                    .map_err(CommandError::failed)?
                    .into_iter()
                    .find(|station| station.id == station_id)
                    .ok_or_else(|| {
                        CommandError::new(ErrorCode::NotFound, "Radio station was not found")
                    })?;
                let saved = ctx
                    .store
                    .cache_track(&radio_station_track(&station))
                    .map_err(CommandError::failed)?;
                frontend(ctx)?
                    .playback("play", vec![saved.id], None, None, None)
                    .await?
            }
            "inspect_native_output" => {
                require_no_arguments(&a, name)?;
                ctx.playback
                    .as_ref()
                    .ok_or_else(|| CommandError::failed("Native playback unavailable"))?
                    .inspect_native_output()
                    .await
                    .map_err(CommandError::failed)?
            }
            "get_live_bpm" => {
                require_no_arguments(&a, name)?;
                match ctx.playback.as_ref() {
                    Some(playback) => {
                        json!(playback.live_bpm().await.map_err(CommandError::failed)?)
                    }
                    None => Value::Null,
                }
            }
            "playback_state" => {
                let offset = a.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
                let limit = a.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
                frontend(ctx)?.playback_snapshot_page(offset, limit)
            }
            "play_tracks_queued" => {
                let ids = string_array(&a, "trackIds", 500)?;
                // It starts later and outside this call, where nobody knows a guest asked for it.
                if burrata_store::storage::is_guest_call() {
                    ctx.store
                        .remember_guest_songs(ids.iter().map(String::as_str))
                        .map_err(CommandError::failed)?;
                }
                frontend(ctx)?
                    .queued_play_tracks(queued_operation_id(&a)?, ids)
                    .await?
            }
            "get_playback_operation" => {
                frontend(ctx)?.queued_playback_status(&queued_operation_id(&a)?)
            }
            "cancel_playback_operation" => {
                frontend(ctx)?
                    .cancel_queued_playback(queued_operation_id(&a)?)
                    .await?
            }
            "play_tracks" => {
                let ids = string_array(&a, "trackIds", 500)?;
                frontend(ctx)?
                    .playback(
                        "play",
                        ids,
                        a.get("mode").and_then(Value::as_str).map(str::to_owned),
                        None,
                        None,
                    )
                    .await?
            }
            "set_pause_after" => {
                let player = frontend(ctx)?;
                // Bind "current" to one occurrence. Do not follow a track ID if
                // the queue changes between the snapshot and the command.
                let target = pause_after_target(&a, || player.playback_snapshot_page(0, 1))?;
                let state = player.set_pause_after(target).await?;
                json!({
                    "pauseAfterEntryId": state["pauseAfterEntryId"],
                    "entryId": state["entryId"],
                    "status": state["status"]
                })
            }
            "pause_playback" | "resume_playback" => {
                let full = playback_detail_full(&a)?;
                let action = if name == "pause_playback" {
                    "pause"
                } else {
                    "resume"
                };
                let fade = a.get("fade").and_then(Value::as_bool) == Some(true);
                let state = frontend(ctx)?
                    .playback(action, vec![], fade.then(|| "fade".to_owned()), None, None)
                    .await?;
                if full {
                    state
                } else {
                    compact_playback_summary(&state)
                }
            }
            "queue_tracks" => {
                frontend(ctx)?
                    .queue_tracks(
                        string_array(&a, "trackIds", 500)?,
                        queue_mode(&a)?,
                        queue_origin(&a)?,
                    )
                    .await?
            }
            "restore_queue" => frontend(ctx)?.restore_queue(queue_undo_token(&a)?).await?,
            "snapshot_queue" => frontend(ctx)?.snapshot_queue().await?,
            "restore_queue_snapshot" => {
                let resume = match a.get("resume") {
                    None | Some(Value::Null) => None,
                    Some(Value::Bool(resume)) => Some(*resume),
                    Some(_) => {
                        return Err(CommandError::invalid_argument("resume must be a boolean"))
                    }
                };
                frontend(ctx)?
                    .restore_queue_snapshot(queue_snapshot_id(&a)?, resume)
                    .await?
            }
            "seek_playback" => {
                let n = a.get("position").and_then(Value::as_f64).ok_or_else(|| {
                    CommandError::invalid_argument("position must be a number of seconds")
                })?;
                if !n.is_finite() || n < 0. {
                    return Err(CommandError::invalid_argument(
                        "position must be a finite, nonnegative number of seconds",
                    ));
                }
                frontend(ctx)?
                    .playback("seek", vec![], None, Some(n), None)
                    .await?
            }
            "set_waveform_demand" => {
                let active = a
                    .get("active")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| CommandError::invalid_argument("active must be a boolean"))?;
                let client = match a.get("clientId") {
                    None | Some(Value::Null) => "default",
                    Some(Value::String(id)) if !id.is_empty() && id.len() <= 64 => id,
                    Some(_) => {
                        return Err(CommandError::invalid_argument(
                            "clientId must be a string of 1 to 64 characters",
                        ))
                    }
                };
                burrata_engine::stream_ahead::set_waveform_demand(client, active);
                json!({"active":active,"leaseSeconds":burrata_engine::stream_ahead::DEMAND_LEASE.as_secs()})
            }
            "set_volume" => {
                let n = a
                    .get("volume")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && (0. ..=1.).contains(v))
                    .ok_or_else(|| CommandError::invalid_argument("volume must be from 0 to 1"))?;
                frontend(ctx)?
                    .playback("volume", vec![], None, None, Some(n))
                    .await?
            }
            _ => {
                return Err(CommandError::new(
                    ErrorCode::UnknownTool,
                    format!("Unknown tool: {name}"),
                ))
            }
        };
        Ok(result)
    })
}

fn queued_operation_id(a: &Value) -> Result<String, CommandError> {
    let raw = a
        .get("operationId")
        .and_then(Value::as_str)
        .ok_or_else(|| CommandError::invalid_argument("operationId UUID is required"))?;
    if raw.len() != 36 {
        return Err(CommandError::invalid_argument("operationId must be a UUID"));
    }
    uuid::Uuid::parse_str(raw)
        .map(|id| id.to_string())
        .map_err(|_| CommandError::invalid_argument("operationId must be a UUID"))
}

/// `detail` for playback control tools: omitted or `summary` is compact.
fn playback_detail_full(arguments: &Value) -> Result<bool, CommandError> {
    if arguments.is_null() {
        return Ok(false);
    }
    let object = arguments
        .as_object()
        .ok_or_else(|| CommandError::invalid_argument("Playback arguments must be an object"))?;
    match (object.len(), object.get("detail").and_then(Value::as_str)) {
        (0, None) | (1, Some("summary")) => Ok(false),
        (1, Some("full")) => Ok(true),
        _ => Err(CommandError::invalid_argument(
            "detail must be summary or full",
        )),
    }
}

/// Small acknowledgement for pause/resume instead of the whole queue.
fn compact_playback_summary(state: &Value) -> Value {
    json!({
        "status": state["status"],
        "position": state["position"],
        "trackId": state["trackId"],
        "title": state["track"]["title"],
        "currentIndex": state["currentIndex"],
        "queueTotal": state["queueTotal"].as_u64().or_else(|| state["queue"].as_array().map(|queue| queue.len() as u64)),
        "queueUndo": state["queueUndo"],
        "detail": "summary",
    })
}

fn pause_after_target(
    args: &Value,
    current: impl FnOnce() -> Value,
) -> Result<PauseAfterTarget, CommandError> {
    let invalid = || {
        CommandError::invalid_argument(
            "Use target current, clear, or entry with a queueEntryIds value from playback_state",
        )
    };
    let fields = args.as_object().ok_or_else(invalid)?;
    let entry = match (args["target"].as_str(), fields.len()) {
        (Some("clear"), 1) => return Ok(PauseAfterTarget::Clear),
        (Some("current"), 1) => current()
            .get("entryId")
            .cloned()
            .ok_or_else(|| CommandError::invalid_argument("There is no current queue entry"))?,
        (Some("entry"), 2) => args["entryId"].clone(),
        _ => return Err(invalid()),
    };
    let id = entry.as_str().filter(|id| {
        !id.is_empty() && id.len() <= 256 && id.trim() == *id && !id.chars().any(char::is_control)
    });
    let id = id.ok_or_else(invalid)?.to_owned();
    Ok(if args["target"] == "current" {
        PauseAfterTarget::Current(id)
    } else {
        PauseAfterTarget::Entry(id)
    })
}

fn queue_mode(arguments: &Value) -> Result<Option<String>, CommandError> {
    arguments
        .get("mode")
        .map(|value| {
            value
                .as_str()
                .filter(|mode| matches!(*mode, "append" | "replace" | "next"))
                .map(str::to_owned)
                .ok_or_else(|| {
                    CommandError::invalid_argument("mode must be append, replace, or next")
                })
        })
        .transpose()
}

/// Tracks an automation client queues are the user's own additions ("Next
/// up") unless the caller says they continue the current context.
fn queue_origin(arguments: &Value) -> Result<&'static str, CommandError> {
    match arguments.get("origin") {
        None => Ok("userQueued"),
        Some(value) => match value.as_str() {
            Some("userQueued") => Ok("userQueued"),
            Some("context") => Ok("context"),
            _ => Err(CommandError::invalid_argument(
                "origin must be userQueued or context",
            )),
        },
    }
}

fn queue_snapshot_id(arguments: &Value) -> Result<String, CommandError> {
    arguments
        .get("snapshotId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| {
            !id.is_empty()
                && id.len() <= 64
                && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
        .map(str::to_owned)
        .ok_or_else(|| {
            CommandError::invalid_argument(
                "snapshotId must be the snapshotId returned by snapshot_queue",
            )
        })
}

fn queue_undo_token(arguments: &Value) -> Result<String, CommandError> {
    arguments
        .get("token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|token| {
            !token.is_empty()
                && token.len() <= 64
                && token.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
        .map(str::to_owned)
        .ok_or_else(|| {
            CommandError::invalid_argument("token must be the queueUndo.token from playback_state")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_after_requires_an_unambiguous_occurrence_or_explicit_clear() {
        let current = || json!({"entryId":"occ-2","trackId":"repeated"});
        assert_eq!(
            pause_after_target(&json!({"target":"current"}), current)
                .unwrap()
                .command(),
            json!({"action":"pause_after","entryId":"occ-2","expectedEntryId":"occ-2"})
        );
        assert_eq!(
            pause_after_target(&json!({"target":"entry","entryId":"occ-3"}), || panic!())
                .unwrap()
                .command(),
            json!({"action":"pause_after","entryId":"occ-3"})
        );
        assert_eq!(
            pause_after_target(&json!({"target":"clear"}), || panic!())
                .unwrap()
                .command(),
            json!({"action":"pause_after","entryId":null})
        );
        assert!(
            pause_after_target(&json!({"target":"current"}), || json!({"entryId":null})).is_err()
        );
        for args in [
            json!({}),
            json!({"target":"unknown"}),
            json!({"target":"clear","entryId":null}),
            json!({"target":"current","extra":true}),
            json!({"target":"entry"}),
            json!({"target":"entry","trackId":"repeated"}),
            json!({"target":"entry","entryId":" "}),
            json!({"target":"entry","entryId":"a\nb"}),
            json!({"target":"entry","entryId":"x".repeat(257)}),
        ] {
            assert!(pause_after_target(&args, current).is_err(), "{args}");
        }
    }

    #[test]
    fn playback_detail_defaults_to_summary() {
        assert!(!playback_detail_full(&json!({})).unwrap());
        assert!(!playback_detail_full(&Value::Null).unwrap());
        assert!(playback_detail_full(&json!({"detail":"full"})).unwrap());
        assert!(playback_detail_full(&json!({"detail":"x"})).is_err());
        let state = json!({"status":"paused","position":12.5,"trackId":"t1",
            "track":{"title":"Song"},"currentIndex":3,"queueTotal":900,
            "queue":[{"id":"a"},{"id":"b"}],"queueUndo":{"token":"u"}});
        let summary = compact_playback_summary(&state);
        assert_eq!(summary["status"], "paused");
        assert_eq!(summary["title"], "Song");
        assert_eq!(summary["currentIndex"], 3);
        assert_eq!(summary["queueTotal"], 900);
        assert_eq!(summary["queueUndo"]["token"], "u");
        assert!(summary.get("queue").is_none());
    }

    #[test]
    fn queue_arguments_are_validated() {
        assert_eq!(
            queue_mode(&json!({"mode":"replace"})).unwrap(),
            Some("replace".into())
        );
        assert!(queue_mode(&json!({})).unwrap().is_none());
        assert_eq!(
            queue_mode(&json!({"mode":"unsupported"})).unwrap_err().code,
            ErrorCode::InvalidArgument
        );
        assert_eq!(queue_origin(&json!({})).unwrap(), "userQueued");
        assert_eq!(
            queue_origin(&json!({"origin":"userQueued"})).unwrap(),
            "userQueued"
        );
        assert_eq!(
            queue_origin(&json!({"origin":"context"})).unwrap(),
            "context"
        );
        assert_eq!(
            queue_origin(&json!({"origin":"radio"})).unwrap_err().code,
            ErrorCode::InvalidArgument
        );
        assert_eq!(
            queue_undo_token(&json!({"token":"3f1c2a6e-1b2c-4d5e-8f90-a1b2c3d4e5f6"})).unwrap(),
            "3f1c2a6e-1b2c-4d5e-8f90-a1b2c3d4e5f6"
        );
        for invalid in [
            json!({}),
            json!({"token":""}),
            json!({"token":"a/b"}),
            json!({"token":"x".repeat(65)}),
        ] {
            assert!(queue_undo_token(&invalid).is_err(), "{invalid}");
        }
        assert!(queue_snapshot_id(&json!({"snapshotId":"3f1c-2a6e"})).is_ok());
        assert!(queue_snapshot_id(&json!({"snapshotId":"a/b"})).is_err());
        assert!(queue_snapshot_id(&json!({})).is_err());
    }

    #[test]
    fn operation_ids_must_be_uuids() {
        assert!(queued_operation_id(&json!({})).is_err());
        assert!(queued_operation_id(&json!({"operationId":"nope"})).is_err());
        assert_eq!(
            queued_operation_id(&json!({"operationId":"123E4567-E89B-42D3-A456-426614174000"}))
                .unwrap(),
            "123e4567-e89b-42d3-a456-426614174000"
        );
    }
}
