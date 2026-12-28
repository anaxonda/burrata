//! The daemon's speakers as an output target (step U6).
//!
//! A client keeps its queue and position as a saved session (`session_save`,
//! keyed by its device id). `speakers_take` hands that session to the
//! daemon's own playback engine, which plays it on the machine's speakers
//! while the client turns into a remote control (`playback_command`, the
//! playback events). `speakers_release` pauses the engine and writes the
//! engine's queue and position back into the client's session so the client
//! resumes exactly there. Control scope: guests (read tier) never reach them.
use super::webui::{find_session, put_session};
use crate::{
    args::str_arg,
    tracks::{strip_file_fields, strip_native_playback_fields},
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &["speakers_status", "speakers_take", "speakers_release"];

const OWNER_KEY: &str = "speakers.v1";
const EVENT: &str = "speakers-changed";

fn failed(error: impl ToString) -> CommandError {
    CommandError::failed(error.to_string())
}

fn owner(ctx: &ServiceCtx) -> Result<Value, CommandError> {
    Ok(ctx
        .store
        .get_json_preference(OWNER_KEY)
        .map_err(failed)?
        .filter(Value::is_object)
        .unwrap_or(Value::Null))
}

fn set_owner(ctx: &ServiceCtx, owner: &Value) -> Result<(), CommandError> {
    ctx.store
        .set_json_preference(OWNER_KEY, owner)
        .map_err(failed)?;
    let _ = ctx.emit_event(EVENT, json!({"owner": owner}));
    Ok(())
}

fn unavailable(reason: Option<String>) -> CommandError {
    CommandError::new(
        ErrorCode::Unsupported,
        reason.unwrap_or_else(|| "The server speakers are not available".into()),
    )
}

fn available(
    ctx: &ServiceCtx,
) -> Result<std::sync::Arc<burrata_engine::playback::PlaybackService>, CommandError> {
    let info = ctx
        .playback_frontend
        .as_deref()
        .map(|frontend| frontend.speakers())
        .ok_or_else(|| unavailable(Some("Playback is unavailable on this host".into())))?;
    if !info.available {
        return Err(unavailable(info.reason));
    }
    ctx.playback
        .clone()
        .ok_or_else(|| unavailable(Some("Playback is unavailable on this host".into())))
}

fn device_name(ctx: &ServiceCtx, device_id: &str) -> Result<(String, Option<Value>), CommandError> {
    let entry = find_session(ctx, |entry| {
        entry.get("deviceId").and_then(Value::as_str) == Some(device_id)
    })?;
    let name = entry
        .as_ref()
        .and_then(|entry| entry.get("deviceName").and_then(Value::as_str))
        .unwrap_or("Browser")
        .to_owned();
    Ok((name, entry))
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        match name {
            "speakers_status" => {
                let info = ctx
                    .playback_frontend
                    .as_deref()
                    .map(|frontend| frontend.speakers())
                    .unwrap_or_else(|| {
                        crate::SpeakerInfo::unavailable("Playback is unavailable on this host")
                    });
                Ok(json!({
                    "available": info.available,
                    "reason": info.reason,
                    "serverName": info.server_name,
                    "ownDevice": info.own_device,
                    "owner": owner(ctx)?,
                }))
            }
            "speakers_take" => take(ctx, &a).await,
            "speakers_release" => release(ctx, &a).await,
            other => Err(CommandError::new(
                ErrorCode::UnknownTool,
                format!("Unknown tool: {other}"),
            )),
        }
    })
}

async fn take(ctx: &ServiceCtx, a: &Value) -> Result<Value, CommandError> {
    let playback = available(ctx)?;
    let device_id = str_arg(a, "deviceId", 80)?;
    let play = a.get("play").and_then(Value::as_bool).unwrap_or(true);
    let expected = match a.get("expectedRevision") {
        None | Some(Value::Null) => None,
        Some(value) => Some(value.as_u64().ok_or_else(|| {
            CommandError::invalid_argument("expectedRevision must be a whole number")
        })?),
    };
    let (device_name, entry) = {
        // No save lands between the check and what is played below.
        let _guard = ctx.mutations.lock().await;
        device_name(ctx, &device_id)?
    };
    let session = entry
        .and_then(|entry| entry.get("session").cloned())
        .ok_or_else(|| {
            CommandError::new(
                ErrorCode::NotFound,
                "Save this device's session (session_save) before handing it to the speakers",
            )
        })?;
    // The client names the session it just saved: another one, saved since by
    // another tab, must not start instead.
    if expected.is_some_and(|expected| session["revision"].as_u64() != Some(expected)) {
        return Err(CommandError::new(
            ErrorCode::Busy,
            "Your playback queue couldn't be saved. You can continue listening, but changes may be lost after restarting Burrata.",
        ));
    }
    let queue = session
        .get("queue")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let wanted = session
        .get("index")
        .and_then(Value::as_i64)
        .filter(|index| *index >= 0)
        .unwrap_or(0) as usize;
    // Library tracks only: the engine plays the server's own copy (with its
    // local file), never a client-supplied description of one.
    let mut tracks = Vec::new();
    let mut skipped = 0usize;
    let mut index = None;
    for (position, item) in queue.iter().enumerate() {
        let id = item.get("id").and_then(Value::as_str).unwrap_or_default();
        match ctx.store.get_track(id).map_err(failed)? {
            Some(track) => {
                if position == wanted {
                    index = Some(tracks.len());
                }
                tracks.push(track);
            }
            None => {
                skipped += 1;
            }
        }
    }
    if tracks.is_empty() {
        return Err(CommandError::new(
            ErrorCode::NotFound,
            "None of the queued tracks are in the server's library",
        ));
    }
    let index = match index {
        Some(index) => index,
        // The current track is not on the server: continue with the next one
        // that is, from its start.
        None => tracks
            .iter()
            .position(|track| {
                queue
                    .iter()
                    .skip(wanted)
                    .any(|item| item.get("id").and_then(Value::as_str) == Some(&track.id))
            })
            .unwrap_or(0),
    };
    let position = if queue
        .get(wanted)
        .and_then(|item| item.get("id").and_then(Value::as_str))
        == tracks.get(index).map(|track| track.id.as_str())
    {
        session
            .get("position")
            .and_then(Value::as_f64)
            .filter(|p| p.is_finite() && *p >= 0.0)
            .unwrap_or(0.0)
    } else {
        0.0
    };
    let mut command = json!({
        "action": "play",
        "tracks": tracks,
        "index": index,
        "position": position,
        "mode": "replace",
    });
    if let Some(name) = session.get("contextName").filter(|v| v.is_string()) {
        command["contextName"] = name.clone();
    }
    playback.execute(command).await.map_err(failed)?;
    if !play {
        playback
            .execute(json!({"action": "pause"}))
            .await
            .map_err(failed)?;
    }
    let repeat = match session.get("repeat").and_then(Value::as_str) {
        Some(mode @ ("all" | "one")) => mode,
        _ => "off",
    };
    playback
        .execute(json!({"action": "repeat", "mode": repeat}))
        .await
        .map_err(failed)?;
    playback
        .execute(json!({"action": "shuffle", "enabled": session.get("shuffle").and_then(Value::as_bool).unwrap_or(false)}))
        .await
        .map_err(failed)?;
    claim(ctx, &device_id, &device_name)?;
    let mut snapshot = playback.snapshot_page(0, 50);
    strip_native_playback_fields(&mut snapshot);
    Ok(json!({"skipped": skipped, "playback": snapshot}))
}

/// Make a device the speakers' remote control without touching what they play: no session is read
/// and the queue, position and pause state stay.
pub fn take_as_they_are(ctx: &ServiceCtx, a: &Value) -> Result<Value, CommandError> {
    let playback = available(ctx)?;
    let device_id = str_arg(a, "deviceId", 80)?;
    let (device_name, _) = device_name(ctx, &device_id)?;
    claim(ctx, &device_id, &device_name)?;
    let mut snapshot = playback.snapshot_page(0, 50);
    strip_native_playback_fields(&mut snapshot);
    Ok(json!({"skipped": 0, "playback": snapshot}))
}

fn claim(ctx: &ServiceCtx, device_id: &str, device_name: &str) -> Result<(), CommandError> {
    set_owner(
        ctx,
        &json!({"deviceId": device_id, "deviceName": device_name,
            "since": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)}),
    )
}

async fn release(ctx: &ServiceCtx, a: &Value) -> Result<Value, CommandError> {
    let playback = available(ctx)?;
    let device_id = str_arg(a, "deviceId", 80)?;
    let current = owner(ctx)?;
    match current.get("deviceId").and_then(Value::as_str) {
        Some(id) if id == device_id => {}
        Some(_) => {
            return Err(CommandError::new(
                ErrorCode::Busy,
                format!(
                    "The server speakers are used by {}",
                    current["deviceName"].as_str().unwrap_or("another device")
                ),
            ))
        }
        None => {
            return Err(CommandError::new(
                ErrorCode::Busy,
                "The server speakers are not used by this device",
            ))
        }
    }
    // Buffering after a seek or while resolving still means "was playing".
    let was_playing = matches!(
        playback.snapshot()["status"].as_str(),
        Some("playing" | "buffering" | "resolving")
    );
    playback
        .execute(json!({"action": "pause"}))
        .await
        .map_err(failed)?;
    let mut snapshot = playback.snapshot();
    strip_native_playback_fields(&mut snapshot);
    let (device_name, entry) = device_name(ctx, &device_id)?;
    let previous = entry
        .and_then(|entry| entry.get("session").cloned())
        .unwrap_or(Value::Null);
    let queue = snapshot
        .get("queue")
        .cloned()
        .filter(Value::is_array)
        .unwrap_or_else(|| json!([]));
    let empty = queue.as_array().is_none_or(Vec::is_empty);
    let mut session = json!({
        "queue": queue,
        "index": if empty { -1 } else { snapshot["currentIndex"].as_i64().unwrap_or(0) },
        "position": snapshot["position"].as_f64().unwrap_or(0.0),
        "repeat": snapshot["repeat"].as_str().unwrap_or("off"),
        "shuffle": snapshot["shuffle"].as_bool().unwrap_or(false),
        // The client keeps its own volume; the speakers keep theirs.
        "volume": previous.get("volume").cloned().unwrap_or(json!(1)),
        "contextName": snapshot.get("queueContextName").cloned().unwrap_or(Value::Null),
    });
    strip_file_fields(&mut session);
    put_session(ctx, &device_id, &device_name, session.clone()).await?;
    set_owner(ctx, &Value::Null)?;
    Ok(json!({"session": session, "wasPlaying": was_playing}))
}
