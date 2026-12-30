//! Beat corrections made by tapping along with a song: read one track's, save
//! one, remove it or request a new analysis. Audio files are never changed.
use crate::{tracks::track_arg, BoxFuture, CommandError, ErrorCode, ServiceCtx};
use burrata_store::storage::beat_corrections::BeatCorrection;
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &[
    "get_beat_correction",
    "set_beat_correction",
    "detect_beat_again",
];

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        match name {
            "detect_beat_again" => detect_again(ctx, &a).await,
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

async fn detect_again(ctx: &ServiceCtx, a: &Value) -> Result<Value, CommandError> {
    use crate::{
        args::optional_str_arg,
        support::{dry_run_requested, planned_change},
    };
    use burrata_core::{analysis_model::AnalysisResource, models::Candidate};
    let track = track_arg(&ctx.store, a)?;
    if track.playback_range.is_some()
        || track.id.is_empty()
        || matches!(
            track.provider.as_str(),
            "radio" | "internet-radio" | "radioparadise"
        )
    {
        return Err(CommandError::invalid_argument("Choose a whole song"));
    }
    let mut asset_id = optional_str_arg(a, "assetId", 300)?;
    if asset_id.is_none() && a.get("provider").is_none() {
        asset_id = track
            .asset_id
            .clone()
            .or_else(|| (track.provider == "local").then(|| track.provider_id.clone()));
        if asset_id.is_none() && track.provenance.get("audioCandidate").is_none() {
            let files = ctx
                .store
                .list_track_files(&track.id)
                .map_err(CommandError::failed)?;
            if let [only] = files.as_slice() {
                if ctx
                    .store
                    .owned_track_file(&track.id, &only.id)
                    .map_err(CommandError::failed)?
                    .is_some()
                {
                    asset_id = Some(only.id.clone());
                }
            }
        }
    }
    let later = json!({"deferred":true,"status":"The beat is detected the next time it plays."});
    let dry = dry_run_requested(a)?;
    let defer = || {
        if dry {
            return Ok(planned_change("detect_beat_again", later.clone()));
        }
        let _writer = ctx
            .store
            .try_library_write()
            .map_err(CommandError::failed)?;
        let (tap, shared) = crate::shared::beat_correction_audio(&ctx.store, &track)
            .map_err(CommandError::failed)?;
        ctx.store
            .defer_beat_reset(&track.id, &tap, shared)
            .map_err(CommandError::failed)?;
        Ok(later.clone())
    };
    let audio = if let Some(id) = asset_id {
        let Some(asset) = ctx
            .store
            .get_asset_by_id(&id)
            .map_err(CommandError::failed)?
        else {
            return defer();
        };
        if asset.track.playback_range.is_some()
            || (asset.track.id != track.id
                && asset.recording_id != track.id
                && ctx
                    .store
                    .owned_track_file(&track.id, &id)
                    .map_err(CommandError::failed)?
                    .is_none())
        {
            return Err(CommandError::invalid_argument(
                "Choose a file for this song",
            ));
        }
        AnalysisResource::RegisteredAsset {
            asset_id: id,
            recording_id: asset.recording_id,
            file_hash: asset.hash,
        }
    } else {
        let saved = &track.provenance["audioCandidate"];
        let candidate = Candidate {
            provider: optional_str_arg(a, "provider", 64)?.unwrap_or_else(|| {
                saved["provider"]
                    .as_str()
                    .unwrap_or(&track.provider)
                    .to_owned()
            }),
            id: optional_str_arg(a, "sourceId", 512)?.unwrap_or_else(|| {
                saved["id"]
                    .as_str()
                    .unwrap_or(&track.provider_id)
                    .to_owned()
            }),
            ..Default::default()
        };
        let Some(mut resource) =
            burrata_engine::observed_analysis::resource_for(&track, Some(&candidate))
        else {
            return defer();
        };
        if let AnalysisResource::Stream {
            audio_variant_sha256,
            ..
        } = &mut resource
        {
            *audio_variant_sha256 = optional_str_arg(a, "audioVariantSha256", 64)?;
        }
        resource
    };
    audio
        .cache_identity()
        .map_err(|_| CommandError::invalid_argument("Invalid audio identity"))?;
    if dry {
        return Ok(planned_change(
            "detect_beat_again",
            json!({"trackId":track.id}),
        ));
    }
    let store = ctx.store.clone();
    tokio::task::spawn_blocking(move || {
        let _writer = store.try_library_write().map_err(CommandError::failed)?;
        let (tap, shared) =
            crate::shared::beat_correction_audio(&store, &track).map_err(CommandError::failed)?;
        store
            .request_beat_reset(&audio, &tap, shared)
            .map_err(CommandError::failed)?;
        let AnalysisResource::RegisteredAsset {
            asset_id,
            file_hash,
            ..
        } = &audio
        else {
            return Ok(later);
        };
        let Some(asset) = store
            .get_asset_by_id(asset_id)
            .map_err(CommandError::failed)?
        else {
            return Ok(later);
        };
        if &asset.hash != file_hash
            || burrata_core::local_source::open(std::path::Path::new(&asset.path)).is_err()
        {
            return Ok(later);
        }
        let model = store
            .playback_settings()
            .map_err(CommandError::failed)?
            .beat_detection_mode
            .model_context();
        let Some(grid) =
            burrata_engine::stream_analysis::registered_grid(&store, asset_id, model, &|| true)
        else {
            store
                .cancel_beat_reset(&audio)
                .map_err(CommandError::failed)?;
            return Ok(json!({"status":"No steady beat found"}));
        };
        let bpm = if grid.accurate() {
            let mut gaps = grid
                .beat_deltas_ms
                .iter()
                .copied()
                .filter(|d| (231..=1500).contains(d))
                .collect::<Vec<_>>();
            gaps.sort_unstable();
            gaps.get(gaps.len() / 2).map(|d| 60000. / f64::from(*d))
        } else {
            grid.sections.first().map(|s| s.bpm)
        };
        let status = bpm.map_or_else(
            || "No steady beat found".to_string(),
            |b| format!("Beat detected ({b:.0} BPM)"),
        );
        Ok(json!({"status":status,"beatGrid":grid}))
    })
    .await
    .map_err(|_| CommandError::failed("Could not detect the beat."))?
}
