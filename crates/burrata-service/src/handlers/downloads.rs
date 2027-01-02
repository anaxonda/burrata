//! Audio-source search, download job control and library analysis.
use crate::{
    args::{optional_str_arg, require_no_arguments, str_arg, string_array, usize_arg, MAX_PAGE},
    support::{
        acquisition_preferences, download_playlist_context, dry_run_requested, idempotent_id,
        planned_change, safe_job, IDEMPOTENCY_KEY,
    },
    tracks::{required_track, safe_track, track_arg},
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_core::models::{Candidate, DownloadRequest};
use burrata_providers::acquisition::AcquisitionProvider;
use burrata_providers::playback_sources::ai_match::soulseek;
use serde_json::{json, Value};

/// The `status` filter of `download_jobs`.
pub(crate) const DOWNLOAD_STATUSES: &[&str] = &[
    "queued",
    "downloading",
    "completed",
    "failed",
    "cancelled",
    "interrupted",
    "missing",
];

/// The extra filters of `download_jobs`, applied to every download before paging.
struct JobFilters {
    source: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    format: Option<String>,
    /// RFC 3339 time: only jobs created at or after it.
    since: Option<String>,
    query: Option<String>,
    operation_id: Option<String>,
}

fn job_format(job: &burrata_core::models::DownloadJob) -> String {
    let formats = &job.candidate.formats;
    formats
        .iter()
        .find(|format| Some(&format.id) == job.format_id.as_ref())
        .or_else(|| formats.first())
        .map(|format| format.extension.to_lowercase())
        .unwrap_or_default()
}

impl JobFilters {
    fn matches(&self, job: &burrata_core::models::DownloadJob) -> bool {
        let same =
            |wanted: &Option<String>, value: &str| wanted.as_deref().is_none_or(|w| w == value);
        let album = job.track.album.as_deref().unwrap_or("");
        if !same(&self.source, &job.candidate.provider)
            || !same(&self.artist, &job.track.artist)
            || !same(&self.album, album)
            || !same(&self.format, &job_format(job))
        {
            return false;
        }
        if self
            .since
            .as_deref()
            .is_some_and(|since| job.created_at.as_str() < since)
        {
            return false;
        }
        if let Some(id) = &self.operation_id {
            if job.track.provenance["downloadOperationId"].as_str() != Some(id) {
                return false;
            }
        }
        if let Some(query) = self.query.as_deref().map(str::to_lowercase) {
            let title = crate::download_ops::job_title(job);
            let hay = [&title, &job.track.artist, album, &job.candidate.provider]
                .map(|text| text.to_lowercase());
            if !hay.iter().any(|text| text.contains(&query)) {
                return false;
            }
        }
        true
    }
}

fn download_facets(jobs: &[burrata_core::models::DownloadJob]) -> Value {
    let distinct = |pick: &dyn Fn(&burrata_core::models::DownloadJob) -> String| {
        let mut values: Vec<String> = jobs
            .iter()
            .map(pick)
            .filter(|value| !value.is_empty())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        values.truncate(500);
        values
    };
    json!({
        "sources": distinct(&|job| job.candidate.provider.clone()),
        "artists": distinct(&|job| job.track.artist.clone()),
        "albums": distinct(&|job| job.track.album.clone().unwrap_or_default()),
        "formats": distinct(&job_format),
    })
}

/// How a finished download's library handoff stands: `imported`, `failed` (with the reason),
/// `running`, or `pending` (not handed off yet). None when it was never queued for one.
fn import_state(
    store: &burrata_store::storage::Store,
    job: &burrata_core::models::DownloadJob,
) -> Option<Value> {
    if job.state != "completed" {
        return None;
    }
    let row = store.download_import(&job.id).ok().flatten()?;
    if row["done"] == true {
        let verified = row["attempt"]
            .as_str()
            .and_then(|attempt| store.download_handoff(attempt).ok())
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .is_some_and(|manifest| manifest["result"]["jellyfin"] == "verified");
        return Some(json!({"status": "imported", "jellyfinVerified": verified}));
    }
    let Some(attempt) = row["attempt"].as_str() else {
        return Some(json!({"status": "pending"}));
    };
    let manifest: Value = store
        .download_handoff(attempt)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())?;
    let finished = matches!(
        manifest["phase"].as_str(),
        Some("Completed") | Some("Failed")
    );
    if !finished {
        return Some(json!({"status": "running"}));
    }
    let message = manifest["result"]["message"].clone();
    Some(json!({"status": "failed", "message": message}))
}

fn file_gone(job: &burrata_core::models::DownloadJob) -> bool {
    job.state == "completed"
        && job
            .output_path
            .as_deref()
            .is_some_and(|path| !std::path::Path::new(path).is_file())
}

fn matches_status(job: &burrata_core::models::DownloadJob, status: &str) -> bool {
    match status {
        "missing" => file_gone(job),
        "completed" => job.state == "completed" && !file_gone(job),
        other => job.state == other,
    }
}

/// A record worth clearing: the download failed or was cancelled, or its file is gone.
pub(crate) fn is_unavailable(job: &burrata_core::models::DownloadJob) -> bool {
    matches!(job.state.as_str(), "failed" | "cancelled" | "interrupted") || file_gone(job)
}

pub(super) const NAMES: &[&str] = &[
    "list_server_downloads",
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
    "remove_download_job",
    "remove_unavailable_downloads",
    "analyze_library",
    "analysis_status",
    "download_candidate",
];

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let result = match name {
            "search_audio_sources" => {
                // The app names the providers `providerIds` and passes its own track row.
                let providers = if a.get("providerIds").is_some() {
                    string_array(&a, "providerIds", 10)?
                } else {
                    string_array(&a, "providers", 10)?
                };
                let names_track = a.get("track").is_some_and(|v| !v.is_null())
                    || a.get("trackId").and_then(Value::as_str).is_some();
                if names_track {
                    let track = track_arg(&ctx.store, &a)?;
                    if a["soulseekHelp"] == true {
                        let mut items = json!([]);
                        if providers == ["slskd"]
                            && crate::dispatch::may_spend()
                            && crate::device_sync::CALLER
                                .try_with(|caller| caller.owner)
                                .unwrap_or(true)
                        {
                            if let Some((rows, choice)) =
                                soulseek::for_chooser(&ctx.acquisition, &track).await
                            {
                                items = json!(rows);
                                if let Some(index) = choice {
                                    items[index]["aiSuggestion"] = json!(true);
                                }
                            }
                        }
                        return Ok(json!({"items":items}));
                    }
                    // The app's warm-up search: a newer generation supersedes this one.
                    if let Some(generation) = a["requestGeneration"]
                        .as_u64()
                        .filter(|_| ctx.caller.shows_host_paths())
                    {
                        let items = ctx
                            .acquisition
                            .find_preview_candidates(
                                &track,
                                &providers,
                                &ctx.store.settings().map_err(CommandError::failed)?,
                                generation,
                            )
                            .await
                            .map_err(CommandError::failed)?;
                        return Ok(json!({"items":items}));
                    }
                    // The manager searches Soulseek through the configured slskd connection; the free
                    // function knows only the web providers.
                    let candidates = ctx
                        .acquisition
                        .find_candidates(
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
                let track = track_arg(&ctx.store, &a)?;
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
                let track = track_arg(&ctx.store, &a)?;
                let candidate: Candidate =
                    serde_json::from_value(a.get("candidate").cloned().ok_or_else(|| {
                        CommandError::invalid_argument("An explicit candidate is required")
                    })?)
                    .map_err(|e| CommandError::invalid_argument(e.to_string()))?;
                json!(
                    crate::support::assess_download_source(&ctx.store, &track, &candidate)
                        .map_err(CommandError::failed)?
                )
            }
            "browse_soulseek_directory" => {
                // A request id lets the caller cancel the browse (the app does when the panel closes).
                let (guard, receiver) =
                    match (&ctx.provider_reads, optional_str_arg(&a, "requestId", 64)?) {
                        (Some(reads), Some(id)) => {
                            let guard = reads.begin(id).map_err(CommandError::failed)?;
                            let receiver = guard.cancellation();
                            (Some(guard), receiver)
                        }
                        _ => {
                            let (_sender, receiver) = tokio::sync::watch::channel(false);
                            (None, receiver)
                        }
                    };
                let browse = ctx
                    .acquisition
                    .browse_soulseek_directory(
                        &str_arg(&a, "username", 128)?,
                        &str_arg(&a, "directory", 2048)?,
                        receiver,
                    )
                    .await;
                drop(guard);
                let browse = browse.map_err(CommandError::failed)?;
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
            "list_server_downloads" => {
                // Every download this server runs, whoever queued it. Only the
                // owner may see other devices' downloads: a guest or read-only
                // device is refused, the server's own UI (no caller) is the owner.
                if crate::device_sync::CALLER
                    .try_with(|caller| !caller.owner)
                    .unwrap_or(false)
                {
                    return Err(CommandError::new(
                        ErrorCode::TokenScopeDenied,
                        "Only the server's owner can see the downloads of other devices",
                    ));
                }
                let offset = usize_arg(&a, "offset", 100000)?.unwrap_or(0);
                let limit = usize_arg(&a, "limit", MAX_PAGE)?.unwrap_or(25).max(1);
                let requested_by = optional_str_arg(&a, "requestedBy", 128)?;
                let status = optional_str_arg(&a, "status", 16)?;
                if let Some(status) = status.as_deref() {
                    if !DOWNLOAD_STATUSES.contains(&status) {
                        return Err(CommandError::invalid_argument(format!(
                            "status must be one of {}",
                            DOWNLOAD_STATUSES.join(", ")
                        )));
                    }
                }
                let all = ctx.store.list_jobs().map_err(CommandError::failed)?;
                let requester = |job: &burrata_core::models::DownloadJob| {
                    job.track.provenance[crate::download_ops::PROVENANCE_REQUESTED_BY]
                        .as_str()
                        .unwrap_or("")
                        .to_owned()
                };
                // Counts per asking device, before the filters narrow the list.
                let mut devices = std::collections::BTreeMap::<String, usize>::new();
                for job in &all {
                    *devices.entry(requester(job)).or_default() += 1;
                }
                let mut jobs = all;
                jobs.retain(|job| {
                    requested_by
                        .as_deref()
                        .is_none_or(|wanted| requester(job) == wanted)
                        && status.as_deref().is_none_or(|s| matches_status(job, s))
                });
                let total = jobs.len();
                let items = jobs
                    .into_iter()
                    .skip(offset)
                    .take(limit)
                    .map(crate::download_ops::job_json)
                    .collect::<Vec<_>>();
                let devices = devices
                    .into_iter()
                    .map(|(name, count)| json!({"requestedBy": name, "count": count}))
                    .collect::<Vec<_>>();
                json!({"items":items,"offset":offset,"limit":limit,"total":total,"hasMore":offset.saturating_add(limit)<total,"devices":devices})
            }
            "download_jobs" => {
                let offset = usize_arg(&a, "offset", 100000)?.unwrap_or(0);
                let limit = usize_arg(&a, "limit", MAX_PAGE)?.unwrap_or(25).max(1);
                let status = optional_str_arg(&a, "status", 16)?;
                if let Some(status) = status.as_deref() {
                    if !DOWNLOAD_STATUSES.contains(&status) {
                        return Err(CommandError::invalid_argument(format!(
                            "status must be one of {}",
                            DOWNLOAD_STATUSES.join(", ")
                        )));
                    }
                }
                let mut all = ctx.store.list_jobs().map_err(CommandError::failed)?;
                // What the filters can choose from: every download, not just the page or the match.
                let facets = download_facets(&all);
                let filters = JobFilters {
                    source: optional_str_arg(&a, "source", 64)?,
                    artist: optional_str_arg(&a, "artist", 300)?,
                    album: optional_str_arg(&a, "album", 300)?,
                    format: optional_str_arg(&a, "format", 16)?,
                    since: optional_str_arg(&a, "since", 40)?,
                    query: optional_str_arg(&a, "query", 200)?,
                    operation_id: optional_str_arg(&a, "operationId", 64)?,
                };
                all.retain(|job| {
                    status.as_deref().is_none_or(|s| matches_status(job, s)) && filters.matches(job)
                });
                let total = all.len();
                let mut items = Vec::new();
                for job in all.into_iter().skip(offset).take(limit) {
                    let review = ctx
                        .store
                        .transfer_review(&job.id)
                        .map_err(CommandError::failed)?;
                    let import = import_state(&ctx.store, &job);
                    let mut item = crate::download_ops::job_json(job);
                    if let Some(import) = import {
                        item["import"] = import;
                    }
                    if !review.is_empty() {
                        item["transfers"] = json!(review);
                    }
                    items.push(item);
                }
                json!({"items":items,"offset":offset,"limit":limit,"total":total,"hasMore":offset.saturating_add(limit)<total,"facets":facets})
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
                let job = crate::shared::retry_download(&ctx.acquisition, &ctx.store, &job_id)
                    .await
                    .map_err(CommandError::failed)?;
                json!({"job":safe_job(job)})
            }
            "remove_download_job" => {
                let job_id = str_arg(&a, "jobId", 300)?;
                let job = ctx.store.get_job(&job_id).map_err(CommandError::failed)?;
                // A Soulseek watch that queued this job must learn how it ended before the record is gone.
                ctx.acquisition
                    .settle_watches_for_removed_job(&job)
                    .await
                    .map_err(CommandError::failed)?;
                if is_unavailable(&job) {
                    ctx.store
                        .delete_unavailable_job(&job_id)
                        .map_err(CommandError::failed)?;
                } else {
                    ctx.store
                        .delete_failed_job(&job_id)
                        .map_err(CommandError::failed)?;
                }
                json!({"removed":true})
            }
            "remove_unavailable_downloads" => {
                // Records only, never files: failed/cancelled/interrupted jobs and finished ones whose file is gone.
                let doomed_jobs: Vec<_> = ctx
                    .store
                    .list_jobs()
                    .map_err(CommandError::failed)?
                    .into_iter()
                    .filter(is_unavailable)
                    .collect();
                let doomed: Vec<_> = doomed_jobs.iter().map(|job| job.id.clone()).collect();
                if dry_run_requested(&a)? {
                    return Ok(planned_change(
                        "remove_unavailable_downloads",
                        json!({"removed": doomed.len(), "jobIds": doomed}),
                    ));
                }
                let mut removed = 0usize;
                for job in &doomed_jobs {
                    let id = &job.id;
                    let _ = ctx.acquisition.settle_watches_for_removed_job(job).await;
                    if ctx.store.delete_unavailable_job(id).is_ok() {
                        removed += 1;
                    }
                }
                json!({"removed": removed})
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
            "download_candidate" => {
                let track_id = str_arg(&a, "trackId", 300)?;
                let track = ctx
                    .store
                    .get_track(&track_id)
                    .map_err(CommandError::failed)?
                    .ok_or_else(|| CommandError {
                        code: ErrorCode::NotFound,
                        message: "Track was not found; add it to the library first".into(),
                    })?;
                let candidate: Candidate =
                    serde_json::from_value(a.get("candidate").cloned().ok_or_else(|| {
                        CommandError::invalid_argument("An explicit candidate is required")
                    })?)
                    .map_err(|e| CommandError::invalid_argument(e.to_string()))?;
                let playlist_context = download_playlist_context(&a)?;
                let _guard = ctx.mutations.lock().await;
                let key = a
                    .get("idempotencyKey")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let mut db = ctx
                    .store
                    .get_json_preference(IDEMPOTENCY_KEY)
                    .map_err(CommandError::failed)?
                    .unwrap_or_else(|| json!({}));
                if !db.is_object() {
                    db = json!({});
                }
                if !key.is_empty() {
                    if key.len() > 200 {
                        return Err(CommandError::invalid_argument("idempotencyKey too long"));
                    }
                    let signature = json!({"trackId":track.id,"candidateId":candidate.id,"formatId":a.get("formatId"),"outputProfile":a.get("outputProfile"),"chapterIds":a.get("chapterIds"),"disposition":a.get("disposition"),"playlistContext":playlist_context.clone()});
                    if let Some(job_id) = idempotent_id(&db, key, "download_candidate", &signature)?
                    {
                        let job = ctx.store.get_job(&job_id).map_err(CommandError::failed)?;
                        return Ok(json!({"job":safe_job(job),"reused":true}));
                    }
                }
                let format_id = a
                    .get("formatId")
                    .map(|v| {
                        v.as_str().map(str::to_owned).ok_or_else(|| {
                            CommandError::invalid_argument("formatId must be a string")
                        })
                    })
                    .transpose()?;
                let chapter_ids = a
                    .get("chapterIds")
                    .map(|_| string_array(&a, "chapterIds", 500))
                    .transpose()?;
                let req = DownloadRequest {
                    disposition: serde_json::from_value(
                        a.get("disposition")
                            .cloned()
                            .unwrap_or_else(|| json!({"mode":"keep"})),
                    )
                    .map_err(|e| {
                        CommandError::invalid_argument(format!("Invalid file disposition: {e}"))
                    })?,
                    track,
                    candidate,
                    format_id,
                    output_profile: a
                        .get("outputProfile")
                        .and_then(Value::as_str)
                        .unwrap_or("source")
                        .into(),
                    chapter_ids,
                    playlist_context: playlist_context.clone(),
                };
                let job = ctx
                    .acquisition
                    .enqueue(req, ctx.store.settings().map_err(CommandError::failed)?)
                    .await
                    .map_err(CommandError::failed)?;
                if !key.is_empty() {
                    db[key] = json!({"operation":"download_candidate","signature":{"trackId":job.track.id,"candidateId":job.candidate.id,"formatId":job.format_id,"outputProfile":job.output_profile,"chapterIds":job.chapter_ids,"disposition":a.get("disposition"),"playlistContext":job.playlist_context},"id":job.id});
                    ctx.store
                        .set_json_preference(IDEMPOTENCY_KEY, &db)
                        .map_err(CommandError::failed)?;
                }
                json!({"job":safe_job(job),"reused":false})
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
