//! Audio-source search, download job control and library analysis.
use crate::{
    args::{require_no_arguments, str_arg, string_array, usize_arg, MAX_PAGE},
    support::{
        acquisition_preferences, assess_download_source_with_saved_settings, dry_run_requested,
        planned_change, safe_job,
    },
    tracks::{required_track, safe_track},
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_core::models::Candidate;
use burrata_providers::acquisition::AcquisitionProvider;
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &[
    "search_audio_sources",
    "inspect_audio_source",
    "assess_download_source",
    "browse_soulseek_directory",
    "get_acquisition_preferences",
    "start_slskd_search",
    "get_slskd_search",
    "cancel_slskd_search",
    "download_jobs",
    "retry_download",
    "cancel_download",
    "analyze_library",
    "analysis_status",
];

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let result = match name {
            "search_audio_sources" => {
                let providers = string_array(&a, "providers", 10)?;
                if let Some(track_id) = a.get("trackId").and_then(Value::as_str) {
                    let track = required_track(&ctx.store, track_id)?;
                    let candidates = burrata_providers::acquisition::find_candidates(
                        &track,
                        &providers,
                        &ctx.store.settings().map_err(CommandError::failed)?,
                    )
                    .await
                    .map_err(CommandError::failed)?;
                    json!({"items":candidates})
                } else {
                    let mut tracks = ctx
                        .acquisition
                        .search_audio_tracks(
                            &str_arg(&a, "query", 500)?,
                            &providers,
                            &ctx.store.settings().map_err(CommandError::failed)?,
                        )
                        .await
                        .map_err(CommandError::failed)?;
                    let mut warnings = Vec::new();
                    for track in &mut tracks {
                        match ctx.store.cache_track(track) {
                            Ok(saved) => *track = saved,
                            Err(e) => warnings.push(e),
                        }
                    }
                    tracks.truncate(100);
                    json!({"items":tracks.into_iter().map(safe_track).collect::<Vec<_>>(),"warnings":warnings})
                }
            }
            "inspect_audio_source" => {
                let track = required_track(&ctx.store, &str_arg(&a, "trackId", 300)?)?;
                let candidate: Candidate =
                    serde_json::from_value(a.get("candidate").cloned().ok_or_else(|| {
                        CommandError::invalid_argument("An explicit candidate is required")
                    })?)
                    .map_err(|e| CommandError::invalid_argument(e.to_string()))?;
                let inspected = ctx
                    .acquisition
                    .inspect_formats(
                        &track,
                        &candidate,
                        &ctx.store.settings().map_err(CommandError::failed)?,
                    )
                    .await
                    .map_err(CommandError::failed)?;
                json!({"candidate":inspected})
            }
            "assess_download_source" => {
                let track_id = str_arg(&a, "trackId", 300)?;
                let candidate: Candidate =
                    serde_json::from_value(a.get("candidate").cloned().ok_or_else(|| {
                        CommandError::invalid_argument("An explicit candidate is required")
                    })?)
                    .map_err(|e| CommandError::invalid_argument(e.to_string()))?;
                json!(assess_download_source_with_saved_settings(
                    &ctx.store, &track_id, &candidate,
                )?)
            }
            "browse_soulseek_directory" => {
                let (_cancel, receiver) = tokio::sync::watch::channel(false);
                let browse = ctx
                    .acquisition
                    .browse_soulseek_directory(
                        &str_arg(&a, "username", 128)?,
                        &str_arg(&a, "directory", 2048)?,
                        receiver,
                    )
                    .await
                    .map_err(CommandError::failed)?;
                // Browsed peer rows remain catalog cache entries, not Library
                // membership. This makes returned IDs usable by the explicit
                // download tool without silently adding them to the Library.
                for track in &browse.tracks {
                    ctx.store.cache_track(track).map_err(CommandError::failed)?;
                }
                json!(browse)
            }
            "get_acquisition_preferences" => {
                require_no_arguments(&a, name)?;
                let settings = ctx.store.settings().map_err(CommandError::failed)?;
                acquisition_preferences(&settings)
            }
            "start_slskd_search" => {
                json!({"searchId":ctx.acquisition.start_slskd_search(&str_arg(&a,"query",500)?).await.map_err(CommandError::failed)?})
            }
            "get_slskd_search" => json!(ctx
                .acquisition
                .poll_slskd_search(&str_arg(&a, "searchId", 300)?)
                .await
                .map_err(CommandError::failed)?),
            "cancel_slskd_search" => {
                ctx.acquisition
                    .cancel_slskd_search(&str_arg(&a, "searchId", 300)?)
                    .await
                    .map_err(CommandError::failed)?;
                json!({"cancelled":true})
            }
            "download_jobs" => {
                let offset = usize_arg(&a, "offset", 100000)?.unwrap_or(0);
                let limit = usize_arg(&a, "limit", MAX_PAGE)?.unwrap_or(25).max(1);
                let all = ctx.store.list_jobs().map_err(CommandError::failed)?;
                let total = all.len();
                json!({"items":all.into_iter().skip(offset).take(limit).map(safe_job).collect::<Vec<_>>(),"offset":offset,"limit":limit,"total":total,"hasMore":offset.saturating_add(limit)<total})
            }
            "retry_download" => {
                let job_id = str_arg(&a, "jobId", 300)?;
                if dry_run_requested(&a)? {
                    let job = ctx.store.get_job(&job_id).map_err(CommandError::failed)?;
                    if !matches!(job.state.as_str(), "failed" | "cancelled" | "interrupted") {
                        return Err(CommandError::failed(
                            "Only failed, cancelled or interrupted jobs can be retried",
                        ));
                    }
                    return Ok(planned_change(
                        "retry_download",
                        json!({
                            "jobId":job.id, "previousState":job.state, "state":"queued", "progress":0,
                            "providerValidationOnApply":true
                        }),
                    ));
                }
                let job = ctx
                    .acquisition
                    .retry(&job_id, ctx.store.settings().map_err(CommandError::failed)?)
                    .await
                    .map_err(CommandError::failed)?;
                json!({"job":safe_job(job)})
            }
            "cancel_download" => {
                ctx.acquisition
                    .cancel(&str_arg(&a, "jobId", 300)?)
                    .await
                    .map_err(CommandError::failed)?;
                json!({"cancelled":true})
            }
            "analyze_library" => {
                let ids = a
                    .get("assetIds")
                    .map(|_| string_array(&a, "assetIds", 1000))
                    .transpose()?;
                let force = a.get("force").and_then(Value::as_bool).unwrap_or(false);
                json!({"queued":ctx.analysis.queue(ids,force).map_err(CommandError::failed)?})
            }
            "analysis_status" => {
                let offset = usize_arg(&a, "offset", 100000)?.unwrap_or(0);
                let limit = usize_arg(&a, "limit", MAX_PAGE)?.unwrap_or(25).max(1);
                let all = ctx.analysis.status().map_err(CommandError::failed)?;
                let total = all.len();
                json!({"items":all.into_iter().skip(offset).take(limit).collect::<Vec<_>>(),"offset":offset,"limit":limit,"total":total,"hasMore":offset.saturating_add(limit)<total})
            }
            _ => {
                return Err(CommandError::new(
                    ErrorCode::UnknownTool,
                    format!("Unknown tool: {name}"),
                ));
            }
        };
        Ok(result)
    })
}
