//! Beat corrections made by tapping along with a song: read one track's, save
//! one, or remove it. The audio file and its analysis are not touched.
use crate::{tracks::track_arg, BoxFuture, CommandError, ErrorCode, ServiceCtx};
use burrata_store::storage::beat_corrections::BeatCorrection;
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &["get_beat_correction", "set_beat_correction"];

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        match name {
            "get_beat_correction" => {
                let track = track_arg(&ctx.store, &a)?;
                let (key, exact) = crate::shared::beat_correction_audio(&ctx.store, &track)
                    .map_err(CommandError::failed)?;
                let correction = ctx
                    .store
                    .beat_correction(&key)
                    .map_err(CommandError::failed)?;
                // One made before this was recorded, or restored from a backup.
                if exact && correction.is_some() {
                    ctx.store
                        .share_beat_correction(&key)
                        .map_err(CommandError::failed)?;
                }
                Ok(json!({ "correction": correction }))
            }
            "set_beat_correction" => {
                let number = |field| a.get(field).and_then(Value::as_f64);
                let remove = a.get("remove").and_then(Value::as_bool) == Some(true);
                let correction = match (remove, number("referenceMs"), number("periodMs")) {
                    (true, None, None) => None,
                    (false, Some(reference_ms), Some(period_ms)) => Some(BeatCorrection {
                        reference_ms,
                        period_ms,
                    }),
                    _ => {
                        return Err(CommandError::invalid_argument(
                            "Give referenceMs and periodMs, or remove: true",
                        ))
                    }
                };
                let track = track_arg(&ctx.store, &a)?;
                let _guard = ctx.mutations.lock().await;
                let (key, exact) = crate::shared::beat_correction_audio(&ctx.store, &track)
                    .map_err(CommandError::failed)?;
                ctx.store
                    .set_beat_correction(&key, correction)
                    .map_err(CommandError::failed)?;
                if exact && correction.is_some() {
                    ctx.store
                        .share_beat_correction(&key)
                        .map_err(CommandError::failed)?;
                }
                Ok(json!({ "correction": correction }))
            }
            _ => Err(CommandError::new(ErrorCode::NotFound, "Unknown tool")),
        }
    })
}
