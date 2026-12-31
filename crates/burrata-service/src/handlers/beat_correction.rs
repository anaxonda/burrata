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
            "detect_beat_again" => detect_again(ctx, &a, None).await,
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

/// Only the daemon can supply the audio behind an authenticated browser ticket.
pub async fn detect_again(
    ctx: &ServiceCtx,
    a: &Value,
    served: Option<burrata_core::analysis_model::AnalysisResource>,
) -> Result<Value, CommandError> {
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
    let invalid = || CommandError::invalid_argument("Choose a file for this song");
    let saved = &track.provenance["audioCandidate"];
    let provider = saved["provider"].as_str().unwrap_or(&track.provider);
    let source = saved["id"].as_str().unwrap_or(&track.provider_id);
    let mut asset_id = optional_str_arg(a, "assetId", 300)?;
    let stream = optional_str_arg(a, "provider", 64)?;
    let source_id = optional_str_arg(a, "sourceId", 512)?;
    let variant = optional_str_arg(a, "audioVariantSha256", 64)?;
    if stream.is_some() != source_id.is_some()
        || stream.as_deref().is_some_and(|v| v != provider)
        || source_id.as_deref().is_some_and(|v| v != source)
        || a.get("trackId")
            .and_then(Value::as_str)
            .is_some_and(|v| v != track.id)
    {
        return Err(invalid());
    }
    if a.get("beatKey").is_some() != served.is_some() {
        return Err(invalid());
    }
    if let Some(AnalysisResource::RegisteredAsset { asset_id: id, .. }) = &served {
        if asset_id.as_ref().is_some_and(|v| v != id) {
            return Err(invalid());
        }
        asset_id = Some(id.clone());
    }
    let named = track
        .asset_id
        .as_deref()
        .or_else(|| (provider == "local").then_some(source));
    if let Some(id) = named {
        if asset_id.as_deref().is_some_and(|v| v != id) {
            return Err(invalid());
        }
        asset_id = Some(id.to_owned());
    } else if served.is_none() && asset_id.is_none() && stream.is_none() && saved.is_null() {
        let files = ctx
            .store
            .list_track_files(&track.id)
            .map_err(CommandError::failed)?;
        match files.as_slice() {
            [only] => asset_id = Some(only.id.clone()),
            [] => (),
            _ => return Err(invalid()),
        }
    }
    let later = json!({"deferred":true,"status":"The beat is detected the next time it plays."});
    let dry = dry_run_requested(a)?;
    let audio = if let Some(id) = asset_id {
        if stream.is_some()
            || variant.is_some()
            || (!saved.is_null() && (provider != "local" || source != id))
        {
            return Err(invalid());
        }
        let asset = ctx
            .store
            .owned_track_file(&track.id, &id)
            .map_err(CommandError::failed)?
            .filter(|asset| asset.track.playback_range.is_none())
            .ok_or_else(invalid)?;
        AnalysisResource::RegisteredAsset {
            asset_id: id,
            recording_id: asset.recording_id,
            file_hash: asset.hash,
        }
    } else if let Some(
        ticket @ AnalysisResource::Stream {
            recording_id,
            provider: actual,
            source_identity_sha256,
            audio_variant_sha256,
            ..
        },
    ) = &served
    {
        // A verified web stream need not expose its candidate to the browser.
        // The signed plan names the recording and encoding. Reject conflicting
        // source hints rather than inferring an encoding from the native cache.
        if recording_id != &track.id
            || !ticket.names_exact_audio()
            || variant
                .as_ref()
                .is_some_and(|v| Some(v) != audio_variant_sha256.as_ref())
            || ((stream.is_some() || !saved.is_null() || provider == actual.as_str())
                && (provider != actual.as_str()
                    || burrata_core::analysis_model::stream_source_identity_digest(
                        provider, source,
                    )
                    .ok()
                    .as_ref()
                        != Some(source_identity_sha256)))
        {
            return Err(invalid());
        }
        ticket.clone()
    } else {
        let candidate = Candidate {
            provider: provider.to_owned(),
            id: source.to_owned(),
            ..Default::default()
        };
        let Some(mut resource) =
            burrata_engine::observed_analysis::resource_for(&track, Some(&candidate))
        else {
            // A catalog listing with no resolved audio can only have a local
            // tap. Never guess which future stream or file it will play.
            if stream.is_some() || variant.is_some() || !saved.is_null() {
                return Err(invalid());
            }
            let (tap, exact) = crate::shared::beat_correction_audio(&ctx.store, &track)
                .map_err(CommandError::failed)?;
            if exact {
                return Err(invalid());
            }
            if dry {
                return Ok(planned_change("detect_beat_again", later));
            }
            let _guard = ctx.mutations.lock().await;
            let _writer = ctx
                .store
                .try_library_write()
                .map_err(CommandError::failed)?;
            ctx.store
                .set_beat_correction(&tap, None)
                .map_err(CommandError::failed)?;
            return Ok(later);
        };
        if let AnalysisResource::Stream {
            audio_variant_sha256,
            ..
        } = &mut resource
        {
            *audio_variant_sha256 = variant;
        }
        resource
    };
    if served.as_ref().is_some_and(|ticket| ticket != &audio) {
        return Err(invalid());
    }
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
    {
        let _guard = ctx.mutations.lock().await;
        let _writer = store.try_library_write().map_err(CommandError::failed)?;
        let (tap, shared) = match &audio {
            AnalysisResource::RegisteredAsset { file_hash, .. } => {
                // Use the registered bytes even while offline. The transaction
                // checks that the selected file still has exactly this hash.
                let key =
                    burrata_providers::playing_track_detections::DetectionResourceKey::for_track(
                        &track,
                        Some(file_hash),
                    )
                    .ok_or_else(|| CommandError::invalid_argument("Invalid audio identity"))?;
                (key.as_str().to_owned(), true)
            }
            AnalysisResource::Stream { .. } => crate::shared::beat_correction_audio(&store, &track)
                .map_err(CommandError::failed)?,
        };
        store
            .reset_beats(&audio, &tap, shared)
            .map_err(CommandError::failed)?;
    }
    tokio::task::spawn_blocking(move || {
        let _writer = store.try_library_write().map_err(CommandError::failed)?;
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
