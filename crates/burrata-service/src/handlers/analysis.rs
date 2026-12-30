//! Explicit analysis jobs (loudness, waveform, selected BPM/key) and the
//! track-detection options of a recording. Jobs run in the host's shared
//! registries (`ServiceCtx::analysis_jobs`); results carry ids and values,
//! never host paths.
use super::library_files::{safe_message, strip_host_paths};
use crate::{
    analysis_jobs::AnalysisJobs,
    args::{optional_str_arg, str_arg, string_array, usize_arg},
    support::{dry_run_requested, planned_change},
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_core::analysis_model::{AnalysisMetric, ApplyAnalysisSelection, FieldPolicy};
use serde_json::{json, Value};
use std::{collections::BTreeMap, collections::BTreeSet, sync::Arc};

pub(super) const NAMES: &[&str] = &[
    "start_loudness_analysis",
    "get_loudness_analysis_status",
    "cancel_loudness_analysis",
    "get_album_loudness",
    "measure_album_loudness",
    "start_waveform_analysis",
    "get_waveform_analysis",
    "cancel_waveform_analysis",
    "start_selected_analysis",
    "get_selected_analysis",
    "cancel_selected_analysis",
    "apply_selected_analysis",
    "get_track_detections",
    "set_track_detection_enabled",
    "review_recognition",
    "get_cached_stream_analysis",
    "get_cached_stream_media_analysis",
    "start_stream_media_analysis",
    "detect_playing_track_segment",
];

type StreamMediaArgs = (
    burrata_engine::analysis_stream_selection::StreamMediaTrackContext,
    String,
    String,
    f64,
    Option<burrata_engine::stream_analysis::StreamAudioVariant>,
);

fn stream_media_args(a: &Value) -> Result<StreamMediaArgs, CommandError> {
    let track = serde_json::from_value(a.get("track").cloned().unwrap_or(Value::Null))
        .map_err(|_| CommandError::invalid_argument("Invalid track context"))?;
    let duration = a
        .get("durationSeconds")
        .and_then(Value::as_f64)
        .filter(|d| d.is_finite() && *d > 0.0)
        .ok_or_else(|| {
            CommandError::invalid_argument("durationSeconds must be a positive number")
        })?;
    let variant = match a.get("audioVariant") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            serde_json::from_value(value.clone())
                .map_err(|_| CommandError::invalid_argument("Invalid audioVariant"))?,
        ),
    };
    Ok((
        track,
        str_arg(a, "provider", 32)?,
        str_arg(a, "sourceId", 512)?,
        duration,
        variant,
    ))
}

fn album_jobs<'a>(
    ctx: &'a ServiceCtx,
    jobs: &'a AnalysisJobs,
) -> &'a Arc<burrata_engine::album_loudness::AlbumLoudnessJobs> {
    ctx.playback
        .as_ref()
        .map_or(&jobs.album, |playback| playback.album_jobs())
}

fn album_tracks(
    ctx: &ServiceCtx,
    a: &Value,
) -> Result<Vec<burrata_core::models::Track>, CommandError> {
    let items = a
        .get("tracks")
        .and_then(Value::as_array)
        .ok_or_else(|| CommandError::invalid_argument("tracks must be a list of album tracks"))?;
    if items.len() > burrata_engine::album_loudness::MAX_ALBUM_TRACKS {
        return Err(CommandError::invalid_argument("Too many album tracks"));
    }
    let mut contexts = items
        .iter()
        .map(|item| {
            serde_json::from_value::<burrata_engine::album_loudness::AlbumTrackContext>(
                item.clone(),
            )
            .map_err(|_| CommandError::invalid_argument("Invalid album track"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    // A saved track whose file is on this host is measured from that file.
    let unresolved = contexts
        .iter()
        .filter(|context| context.asset_id.as_deref().is_none_or(str::is_empty))
        .map(|context| context.id.clone())
        .collect::<Vec<_>>();
    if !unresolved.is_empty() {
        let groups = ctx
            .store
            .list_track_files_for_recordings(&unresolved)
            .map_err(CommandError::failed)?;
        for context in contexts
            .iter_mut()
            .filter(|context| context.asset_id.as_deref().is_none_or(str::is_empty))
        {
            context.asset_id = groups
                .iter()
                .find(|group| group.track_id == context.id)
                .and_then(|group| group.files.first())
                .map(|file| file.id.clone());
        }
    }
    contexts
        .into_iter()
        .map(|context| {
            context
                .into_track(&ctx.store)
                .map_err(CommandError::invalid_argument)
        })
        .collect()
}

fn jobs(ctx: &ServiceCtx) -> Result<Arc<AnalysisJobs>, CommandError> {
    ctx.analysis_jobs.clone().ok_or_else(|| {
        CommandError::new(
            ErrorCode::Unsupported,
            "Analysis jobs are not available on this host",
        )
    })
}

/// Removes the temporary slice when detection ends, however it ends.
struct TempSlice(std::path::PathBuf);

impl Drop for TempSlice {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Seconds of source audio one detection reads (the longest window the playback tap offers).
const SLICE_SECONDS: f64 = 12.0;

/// Detection for a client that plays the audio itself: read the slice just before `position`
/// from the track's resolved source, recognise it and record it like the native path does.
async fn detect_from_source(
    ctx: &ServiceCtx,
    id: &str,
    key: &burrata_providers::playing_track_detections::DetectionResourceKey,
    position: f64,
) -> Result<Value, CommandError> {
    let host = ctx.source_slices.clone().ok_or_else(|| {
        CommandError::new(
            ErrorCode::Unsupported,
            "Track detection needs an audio source on this host",
        )
    })?;
    if !burrata_providers::playing_track_detections::read(&ctx.store, key)
        .map_err(failed)?
        .enabled
    {
        return Err(CommandError::failed(
            "Track detection is turned off for this recording",
        ));
    }
    let settings = ctx
        .store
        .playback_settings()
        .map_err(|error| failed(error.to_string()))?;
    burrata_providers::recognition_pause::set_pause_minutes(settings.recognition_pause_minutes);
    let start = (position - SLICE_SECONDS).max(0.0);
    let path = std::env::temp_dir().join(format!("burrata-slice-{}.wav", uuid::Uuid::new_v4()));
    let _cleanup = TempSlice(path.clone());
    let range_start = host
        .capture_slice(id, start, SLICE_SECONDS, &path)
        .await
        .map_err(failed)?;
    let station = burrata_core::radio_types::RadioStation {
        id: format!("playing:{}", uuid::Uuid::new_v4()),
        name: "Currently playing audio".into(),
        stream_url: String::new(),
        source_url: String::new(),
        provider: Some("playback_source".into()),
        country: None,
        tags: None,
        homepage_url: None,
        favicon_url: None,
        bitrate_kbps: None,
        codec: None,
        language: None,
        is_custom: true,
    };
    // Dropped with this request: the recogniser stops when the caller gives up.
    let (_cancel, cancelled) = tokio::sync::watch::channel(false);
    let recognized = burrata_providers::radio::recognize_captured_sample_with_offset_cancellable(
        &station, &path, cancelled, true,
    )
    .await
    .map_err(failed)?;
    if let Some(recognized) = recognized {
        // Source-absolute time, as the native path records it, even for a chapter excerpt.
        let _ = burrata_providers::playing_track_detections::record_if_enabled(
            &ctx.store,
            key,
            &recognized.metadata,
            Some(id),
            start + range_start,
            SLICE_SECONDS.min(position - start).max(1.0),
        );
    }
    encode(&burrata_providers::playing_track_detections::read(&ctx.store, key).map_err(failed)?)
}

fn failed(message: String) -> CommandError {
    if message.contains("not found") {
        CommandError::new(ErrorCode::NotFound, safe_message(&message))
    } else {
        CommandError::failed(safe_message(&message))
    }
}

fn encode<T: serde::Serialize>(value: &T) -> Result<Value, CommandError> {
    let mut value = serde_json::to_value(value)
        .map_err(|_| CommandError::failed("Result could not be encoded"))?;
    strip_host_paths(&mut value);
    Ok(value)
}

fn metrics(a: &Value) -> Result<BTreeSet<AnalysisMetric>, CommandError> {
    let names = string_array(a, "fields", 2)?;
    if names.is_empty() {
        return Err(CommandError::invalid_argument(
            "fields must name bpm and/or key",
        ));
    }
    names
        .iter()
        .map(|name| match name.as_str() {
            "bpm" => Ok(AnalysisMetric::Bpm),
            "key" => Ok(AnalysisMetric::Key),
            _ => Err(CommandError::invalid_argument(
                "fields must name bpm and/or key",
            )),
        })
        .collect()
}

fn kind(a: &Value) -> Result<&str, CommandError> {
    match a.get("kind").and_then(Value::as_str) {
        Some(kind @ ("asset" | "stream")) => Ok(kind),
        _ => Err(CommandError::invalid_argument(
            "kind must be asset or stream",
        )),
    }
}

fn tool_paths(ctx: &ServiceCtx) -> Result<(std::path::PathBuf, std::path::PathBuf), CommandError> {
    let settings = ctx.store.settings().map_err(CommandError::failed)?;
    Ok((
        burrata_providers::tools::executable(&settings.ffmpeg_path, "ffmpeg"),
        burrata_providers::tools::executable(&settings.ffprobe_path, "ffprobe"),
    ))
}

/// A saved track and the key its detections are stored under.
/// The desktop app names the playing source by generation and seek serial; its guard maps that
/// to the same trackId-keyed detection key every other caller uses. `None` for every other caller.
async fn playing_key(
    ctx: &ServiceCtx,
    a: &Value,
) -> Result<Option<burrata_providers::playing_track_detections::DetectionResourceKey>, CommandError>
{
    let (Some(generation), Some(seek_serial)) = (
        a.get("generation").and_then(Value::as_u64),
        a.get("seekSerial").and_then(Value::as_u64),
    ) else {
        return Ok(None);
    };
    if let Some(guard) = ctx.local_guard.as_ref() {
        let track_id = str_arg(a, "trackId", 300)?;
        return guard
            .playing_detection_key(&track_id, generation, seek_serial)
            .map(Some)
            .map_err(CommandError::failed);
    }
    // A host with its own engine (the daemon, the Android app) keys detections by the audio
    // that engine plays, exactly as the desktop does; a client playing elsewhere falls back to
    // the saved track's identity.
    let Some(playback) = ctx.playback.as_ref().filter(|p| p.native_enabled()) else {
        return Ok(None);
    };
    let track_id = str_arg(a, "trackId", 300)?;
    Ok(playback
        .playing_detection_key(&track_id, generation, seek_serial)
        .await
        .ok())
}

fn detection_target(
    ctx: &ServiceCtx,
    a: &Value,
) -> Result<
    (
        String,
        burrata_providers::playing_track_detections::DetectionResourceKey,
    ),
    CommandError,
> {
    let id = match optional_str_arg(a, "trackId", 300)? {
        Some(id) => id,
        None => ctx
            .playback
            .as_ref()
            .and_then(|playback| {
                playback.snapshot_page(0, 1)["track"]["id"]
                    .as_str()
                    .map(str::to_owned)
            })
            .ok_or_else(|| {
                CommandError::invalid_argument("trackId is required when nothing is playing")
            })?,
    };
    let track = if a.get("track").is_some() {
        super::navigation::listing(&ctx.store, a)?
    } else {
        crate::tracks::required_track(&ctx.store, &id)?
    };
    let key =
        burrata_providers::playing_track_detections::saved_track_detection_key(&ctx.store, &track)
            .ok_or_else(|| {
                CommandError::failed(
                    "This track has no stable saved source identity for detections",
                )
            })?;
    Ok((id, key))
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        match name {
            "start_loudness_analysis" => {
                let asset_ids = string_array(&a, "assetIds", 200)?;
                if asset_ids.is_empty()
                    || asset_ids.iter().collect::<BTreeSet<_>>().len() != asset_ids.len()
                {
                    return Err(CommandError::invalid_argument(
                        "assetIds must be a non-empty list without repeats",
                    ));
                }
                let gaps = match a.get("interTrackGapsSeconds") {
                    None | Some(Value::Null) => None,
                    Some(Value::Array(items)) => Some(
                        items
                            .iter()
                            .map(|v| {
                                v.as_f64().ok_or_else(|| {
                                    CommandError::invalid_argument(
                                        "interTrackGapsSeconds must be numbers",
                                    )
                                })
                            })
                            .collect::<Result<Vec<_>, _>>()?,
                    ),
                    Some(_) => {
                        return Err(CommandError::invalid_argument(
                            "interTrackGapsSeconds must be an array",
                        ))
                    }
                };
                let jobs = jobs(ctx)?;
                let (ffmpeg, ffprobe) = tool_paths(ctx)?;
                if dry_run_requested(&a)? {
                    // Same validation the real start does, without starting.
                    let album = gaps.is_some();
                    let ok = if album {
                        (2..=200).contains(&asset_ids.len())
                            && gaps.as_ref().is_some_and(|g| {
                                g.len() + 1 == asset_ids.len()
                                    && g.iter().all(|gap| gap.is_finite() && *gap == 0.0)
                            })
                    } else {
                        (1..=50).contains(&asset_ids.len())
                    };
                    if !ok {
                        return Err(CommandError::invalid_argument(
                            "Select 1-50 tracks (or 2-200 with zero gaps for an album)",
                        ));
                    }
                    return Ok(planned_change(
                        name,
                        json!({"assets":asset_ids.len(),"album":album}),
                    ));
                }
                let job_id = jobs
                    .loudness
                    .start(ctx.store.clone(), asset_ids, gaps, ffmpeg, ffprobe)
                    .map_err(failed)?;
                Ok(json!({"jobId": job_id}))
            }
            "get_loudness_analysis_status" => {
                let job_id = str_arg(&a, "jobId", 300)?;
                let jobs = jobs(ctx)?;
                // An album measurement job is read here too, so one poll works for both.
                if let Some(job) = album_jobs(ctx, &jobs).get(&job_id) {
                    return encode(&job);
                }
                encode(&jobs.loudness.status(&job_id).map_err(failed)?)
            }
            "get_album_loudness" => {
                let tracks = album_tracks(ctx, &a)?;
                let members = tracks
                    .iter()
                    .map(burrata_engine::album_loudness::AlbumMemberRef::from_track)
                    .collect::<Vec<_>>();
                let expected = tracks
                    .iter()
                    .filter_map(|track| track.track_total)
                    .max()
                    .unwrap_or(0) as usize;
                let summary =
                    burrata_engine::album_loudness::summarize(&ctx.store, &members, expected);
                burrata_engine::album_loudness::remember(&ctx.store, &members, &summary);
                encode(&json!({ "album": summary }))
            }
            "measure_album_loudness" => {
                let tracks = album_tracks(ctx, &a)?;
                let jobs = jobs(ctx)?;
                let local_tools = tool_paths(ctx).ok();
                let job = album_jobs(ctx, &jobs)
                    .start(
                        ctx.store.clone(),
                        ctx.acquisition.clone(),
                        tracks,
                        local_tools,
                    )
                    .map_err(failed)?;
                encode(&job)
            }
            "cancel_loudness_analysis" => {
                let job_id = str_arg(&a, "jobId", 300)?;
                let jobs = jobs(ctx)?;
                if let Some(cancelled) = album_jobs(ctx, &jobs).cancel(&job_id) {
                    return Ok(json!({"cancelled": cancelled}));
                }
                let status = jobs.loudness.status(&job_id).map_err(failed)?;
                if matches!(status.status.as_str(), "completed" | "failed" | "cancelled") {
                    // Already over: cancelling again changes nothing.
                    return Ok(json!({"cancelled": false, "status": status.status}));
                }
                if jobs.loudness.cancel(&job_id).is_err() {
                    return Ok(json!({"cancelled": false, "status": status.status}));
                }
                Ok(json!({"cancelled": true}))
            }
            "get_cached_stream_analysis" => {
                let track_id = str_arg(&a, "trackId", 300)?;
                let generation = a
                    .get("generation")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| CommandError::invalid_argument("generation must be a number"))?;
                // Only an engine that plays on this host has observed the audio.
                let cached = ctx
                    .playback
                    .as_deref()
                    .and_then(|playback| playback.cached_stream_analysis(&track_id, generation));
                serde_json::to_value(cached)
                    .map_err(|_| CommandError::failed("Result could not be encoded"))
            }
            "get_cached_stream_media_analysis" => {
                let (track, provider, source_id, duration, variant) = stream_media_args(&a)?;
                let track = match ctx.local_guard.as_ref() {
                    // The app's own player may hold the active YouTube handoff the strict check refuses.
                    Some(guard) => guard
                        .stream_media_track(&track, duration, &provider, &source_id)
                        .map_err(CommandError::invalid_argument)?,
                    None => track
                        .into_sanitized_track(duration, &provider, &source_id)
                        .map_err(CommandError::invalid_argument)?,
                };
                let cached = if let Some(playback) = ctx.playback.as_deref() {
                    playback.observed_analysis_manager().cached_stream_media(
                        &track,
                        &provider,
                        &source_id,
                        duration,
                        variant.as_ref(),
                    )
                } else {
                    burrata_engine::observed_analysis::server_cache(
                        &ctx.store, &track, &provider, &source_id, duration,
                    )
                };
                serde_json::to_value(cached)
                    .map_err(|_| CommandError::failed("Result could not be encoded"))
            }
            "start_stream_media_analysis" => {
                let (track, provider, source_id, duration, variant) = stream_media_args(&a)?;
                let automatic = a.get("automatic").and_then(Value::as_bool).unwrap_or(false);
                burrata_engine::restore_work_policy::ensure_stream_media_analysis_allowed(
                    &ctx.store, automatic,
                )
                .map_err(CommandError::failed)?;
                let playback = ctx.playback.as_deref().ok_or_else(|| {
                    CommandError::new(
                        ErrorCode::Unsupported,
                        "Streamed-track analysis needs the audio engine on this host",
                    )
                })?;
                // Only the app's own web-view player has a stream generation; its guard resolves the
                // candidate it holds. Every other caller leaves the server to resolve the source.
                let webview_generation = ctx
                    .local_guard
                    .as_ref()
                    .and(a.get("webviewGeneration").and_then(Value::as_u64));
                let selected_candidate = match (ctx.local_guard.as_ref(), webview_generation) {
                    (Some(guard), Some(generation)) => guard
                        .stream_media_candidate(generation, &track, duration, &provider, &source_id)
                        .map_err(CommandError::failed)?,
                    _ => None,
                };
                let job = jobs(ctx)?
                    .stream_selection
                    .start_media_analysis(
                        ctx.store.clone(),
                        ctx.acquisition.clone(),
                        playback.observed_analysis_manager(),
                        burrata_engine::analysis_stream_selection::SelectedStreamMediaAnalysisRequest {
                            track,
                            provider,
                            source_id,
                            duration_seconds: duration,
                            audio_variant: variant,
                            webview_generation,
                        },
                        selected_candidate,
                    )
                    .map_err(failed)?;
                encode(&job)
            }
            "start_waveform_analysis" => {
                let asset_id = str_arg(&a, "assetId", 300)?;
                let bin_count = usize_arg(&a, "binCount", 4096)?
                    .filter(|n| *n >= 1)
                    .ok_or_else(|| CommandError::invalid_argument("binCount must be 1-4096"))?;
                let hash = hash_of(ctx, &a, &asset_id)?;
                let jobs = jobs(ctx)?;
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        name,
                        json!({"assetId":asset_id,"binCount":bin_count,"fileHash":hash}),
                    ));
                }
                let (ffmpeg, _) = tool_paths(ctx)?;
                let job_id = jobs
                    .waveform
                    .start(ctx.store.clone(), asset_id, hash, bin_count, ffmpeg)
                    .map_err(failed)?;
                Ok(json!({"jobId": job_id}))
            }
            "get_waveform_analysis" => {
                if let Some(job_id) = optional_str_arg(&a, "jobId", 300)? {
                    return encode(&jobs(ctx)?.waveform.status(&job_id).map_err(failed)?);
                }
                let asset_id = str_arg(&a, "assetId", 300)?;
                let bin_count = usize_arg(&a, "binCount", 4096)?
                    .filter(|n| *n >= 1)
                    .ok_or_else(|| CommandError::invalid_argument("binCount must be 1-4096"))?;
                let hash = hash_of(ctx, &a, &asset_id)?;
                let cached = burrata_engine::waveform_analysis::cached_waveform(
                    ctx.store.clone(),
                    asset_id,
                    hash,
                    bin_count,
                )
                .await
                .map_err(failed)?;
                Ok(match cached {
                    Some(waveform) => encode(&waveform)?,
                    None => json!({"cached": false}),
                })
            }
            "cancel_waveform_analysis" => {
                let job_id = str_arg(&a, "jobId", 300)?;
                jobs(ctx)?.waveform.cancel(&job_id).map_err(failed)?;
                Ok(json!({"cancelled": true}))
            }
            "start_selected_analysis" => {
                let kind = kind(&a)?;
                let ids = string_array(&a, "ids", 200)?;
                if ids.is_empty() || ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
                    return Err(CommandError::invalid_argument(
                        "ids must be a non-empty list without repeats",
                    ));
                }
                let fields = metrics(&a)?;
                let jobs = jobs(ctx)?;
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        name,
                        json!({"kind":kind,"items":ids.len(),"fields":fields.len()}),
                    ));
                }
                if kind == "asset" {
                    encode(
                        &jobs
                            .selection
                            .start(ctx.store.clone(), ids, fields)
                            .map_err(failed)?,
                    )
                } else {
                    let playback = ctx.playback.as_ref().ok_or_else(|| {
                        CommandError::new(
                            ErrorCode::Unsupported,
                            "Stream analysis needs native playback on this host",
                        )
                    })?;
                    encode(
                        &jobs
                            .stream_selection
                            .start(
                                ctx.store.clone(),
                                ctx.acquisition.clone(),
                                playback.observed_analysis_manager(),
                                ids,
                                fields,
                            )
                            .map_err(failed)?,
                    )
                }
            }
            "get_selected_analysis" => {
                let job_id = str_arg(&a, "jobId", 300)?;
                let jobs = jobs(ctx)?;
                if kind(&a)? == "asset" {
                    encode(&jobs.selection.get(&job_id).map_err(failed)?)
                } else {
                    encode(&jobs.stream_selection.get(&job_id).map_err(failed)?)
                }
            }
            "cancel_selected_analysis" => {
                let job_id = str_arg(&a, "jobId", 300)?;
                let jobs = jobs(ctx)?;
                if kind(&a)? == "asset" {
                    jobs.selection.cancel(&job_id).map_err(failed)?;
                } else {
                    jobs.stream_selection.cancel(&job_id).map_err(failed)?;
                }
                Ok(json!({"cancelled": true}))
            }
            "apply_selected_analysis" => {
                let kind = kind(&a)?;
                let job_id = str_arg(&a, "jobId", 300)?;
                let id = str_arg(&a, "id", 300)?;
                let fields = metrics(&a)?;
                let mut policies = BTreeMap::new();
                for field in &fields {
                    let key = match field {
                        AnalysisMetric::Bpm => "bpm",
                        AnalysisMetric::Key => "key",
                    };
                    let policy = match a["policies"][key].as_str() {
                        None | Some("fillMissing") => FieldPolicy::FillMissing,
                        Some("replace") => FieldPolicy::Replace,
                        Some(_) => {
                            return Err(CommandError::invalid_argument(
                                "policies must be fillMissing or replace",
                            ))
                        }
                    };
                    policies.insert(*field, policy);
                }
                let selection = ApplyAnalysisSelection { fields, policies };
                let jobs = jobs(ctx)?;
                // The job must exist and be finished enough to apply.
                let job_state = if kind == "asset" {
                    jobs.selection.get(&job_id).map_err(failed)?.state
                } else {
                    jobs.stream_selection.get(&job_id).map_err(failed)?.state
                };
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        name,
                        json!({"kind":kind,"id":id,"jobState":job_state,
                            "fields":selection.fields.len()}),
                    ));
                }
                let _guard = ctx.mutations.lock().await;
                let _writer = ctx
                    .store
                    .try_library_write()
                    .map_err(CommandError::failed)?;
                let track = if kind == "asset" {
                    jobs.selection
                        .apply(&ctx.store, &job_id, &id, &selection)
                        .await
                } else {
                    jobs.stream_selection
                        .apply(&ctx.store, &job_id, &id, &selection)
                        .await
                }
                .map_err(failed)?;
                ctx.notify_library();
                // The desktop app keeps the saved track's local paths; network callers never see them.
                let mut value = serde_json::to_value(&track)
                    .map_err(|_| CommandError::failed("Result could not be encoded"))?;
                crate::tracks::strip_file_fields_for(ctx.caller, &mut value);
                Ok(value)
            }
            "detect_playing_track_segment" => {
                let live_key = playing_key(ctx, &a).await?;
                let (id, key) = match live_key.clone() {
                    Some(key) => (str_arg(&a, "trackId", 300)?, key),
                    None => detection_target(ctx, &a)?,
                };
                let generation = a
                    .get("generation")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| CommandError::invalid_argument("generation must be a number"))?;
                let seek_serial = a
                    .get("seekSerial")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| CommandError::invalid_argument("seekSerial must be a number"))?;
                let capture_id = str_arg(&a, "captureId", 120)?;
                // A client that plays the audio itself (browser, phone) names the position it is at;
                // the host then reads that part of the source instead of listening to its own output.
                if let Some(position) = a.get("position") {
                    let position = position
                        .as_f64()
                        .filter(|p| p.is_finite() && *p >= 0.0 && *p <= 86_400.0)
                        .ok_or_else(|| {
                            CommandError::invalid_argument("position must be a number of seconds")
                        })?;
                    return detect_from_source(ctx, &id, &key, position).await;
                }
                // The host plays and listens to the audio itself; a host without its own engine cannot detect.
                let playback = ctx
                    .playback
                    .clone()
                    .filter(|playback| playback.native_enabled())
                    .ok_or_else(|| {
                        CommandError::new(
                            ErrorCode::Unsupported,
                            "Track detection needs the audio engine on this host",
                        )
                    })?;
                let snapshot = playback.snapshot();
                if snapshot["status"].as_str() != Some("playing") {
                    return Err(CommandError::failed(
                        "Resume this recording to detect tracks in it",
                    ));
                }
                if snapshot["trackId"].as_str() != Some(id.as_str())
                    && snapshot["track"]["id"].as_str() != Some(id.as_str())
                {
                    return Err(CommandError::failed(
                        "Playback changed before track detection started",
                    ));
                }
                if !burrata_providers::playing_track_detections::read(&ctx.store, &key)
                    .map_err(failed)?
                    .enabled
                {
                    return Err(CommandError::failed(
                        "Track detection is turned off for this recording",
                    ));
                }
                if live_key.is_some() && playing_key(ctx, &a).await?.as_ref() != Some(&key) {
                    return Err(CommandError::failed(
                        "Playback source changed before track detection started",
                    ));
                }
                let candidate = snapshot["candidate"]["provider"]
                    .as_str()
                    .zip(snapshot["candidate"]["id"].as_str());
                playback
                    .identify_playing_track_for_owner(
                        Some(capture_id),
                        &id,
                        generation,
                        seek_serial,
                        candidate,
                    )
                    .await
                    .map_err(failed)?;
                if live_key.is_some() && playing_key(ctx, &a).await?.as_ref() != Some(&key) {
                    return Err(CommandError::failed(
                        "Playback source changed during track detection",
                    ));
                }
                encode(
                    &burrata_providers::playing_track_detections::read(&ctx.store, &key)
                        .map_err(failed)?,
                )
            }
            "get_track_detections" => {
                if let Some(key) = playing_key(ctx, &a).await? {
                    let view = burrata_providers::playing_track_detections::read(&ctx.store, &key)
                        .map_err(failed)?;
                    if playing_key(ctx, &a).await?.as_ref() != Some(&key) {
                        return Err(CommandError::failed(
                            "Playback source changed while detection options were read",
                        ));
                    }
                    return encode(&view);
                }
                let (_, key) = detection_target(ctx, &a)?;
                encode(
                    &burrata_providers::playing_track_detections::read(&ctx.store, &key)
                        .map_err(failed)?,
                )
            }
            "set_track_detection_enabled" => {
                let enabled = a
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| CommandError::invalid_argument("enabled must be a boolean"))?;
                let live_key = playing_key(ctx, &a).await?;
                let (id, key) = match live_key.clone() {
                    Some(key) => (str_arg(&a, "trackId", 300)?, key),
                    None => detection_target(ctx, &a)?,
                };
                if dry_run_requested(&a)? {
                    let current =
                        burrata_providers::playing_track_detections::read(&ctx.store, &key)
                            .map_err(failed)?;
                    return Ok(planned_change(
                        name,
                        json!({"from":current.enabled,"to":enabled}),
                    ));
                }
                let view = burrata_providers::playing_track_detections::set_enabled(
                    &ctx.store,
                    &key,
                    enabled,
                    Some(&id),
                )
                .map_err(failed)?;
                if live_key.is_some() && playing_key(ctx, &a).await?.as_ref() != Some(&key) {
                    return Err(CommandError::failed(
                        "Playback source changed while detection options were updated",
                    ));
                }
                encode(&view)
            }
            "review_recognition" => {
                let asset_id = str_arg(&a, "assetId", 300)?;
                let fields = string_array(&a, "fieldKeys", 8)?;
                let autotag = ctx
                    .autotag
                    .clone()
                    .ok_or_else(|| CommandError::failed("Autotag manager is not configured"))?;
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        name,
                        json!({"assetId":asset_id,"fieldKeys":fields}),
                    ));
                }
                let mut value = autotag
                    .apply_recognition_review(&asset_id, &fields)
                    .await
                    .map_err(failed)?;
                // The desktop app keeps the asset's paths; network callers never see them.
                if !ctx.caller.shows_host_paths() {
                    if let Some(obj) = value.as_object_mut() {
                        obj.remove("path");
                        if let Some(track) = obj.get_mut("track").and_then(Value::as_object_mut) {
                            track.remove("localPath");
                            crate::tracks::strip_file_fields(&mut track["provenance"]);
                        }
                    }
                    strip_host_paths(&mut value);
                }
                Ok(value)
            }
            other => Err(CommandError::new(
                ErrorCode::UnknownTool,
                format!("Unknown tool: {other}"),
            )),
        }
    })
}

/// The file hash the asset must still have: given, or the registered one.
fn hash_of(ctx: &ServiceCtx, a: &Value, asset_id: &str) -> Result<String, CommandError> {
    if let Some(hash) = optional_str_arg(a, "expectedHash", 128)? {
        return Ok(hash);
    }
    ctx.store
        .get_asset_by_id(asset_id)
        .map_err(CommandError::failed)?
        .map(|asset| asset.hash)
        .ok_or_else(|| CommandError::new(ErrorCode::NotFound, "Audio asset was not found"))
}
