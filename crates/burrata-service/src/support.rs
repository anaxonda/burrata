//! Small helpers shared by several tool groups (moved verbatim from the app).
use crate::{
    tracks::{required_track, strip_file_fields},
    CommandError,
};
use burrata_core::models::{Candidate, DownloadJob, Settings};
use burrata_store::storage::Store;
use serde_json::{json, Value};

pub fn acquisition_preferences(settings: &Settings) -> Value {
    json!({
        "liveBpmEnabled": settings.live_bpm_enabled,
        "downloadLayout": settings.download_layout,
    })
}

pub fn dry_run_requested(arguments: &Value) -> Result<bool, CommandError> {
    arguments.get("dryRun").map_or(Ok(false), |value| {
        value
            .as_bool()
            .ok_or_else(|| CommandError::invalid_argument("dryRun must be a boolean"))
    })
}

pub fn planned_change(operation: &str, plan: Value) -> Value {
    json!({"dryRun":true,"operation":operation,"planned":plan})
}

pub fn safe_job(job: DownloadJob) -> Value {
    let mut value = serde_json::to_value(job).unwrap_or_else(|_| json!({}));
    if let Some(object) = value.as_object_mut() {
        object.remove("outputPath");
        if let Some(track) = object.get_mut("track") {
            if let Some(track) = track.as_object_mut() {
                track.remove("localPath");
                if let Some(p) = track.get_mut("provenance") {
                    strip_file_fields(p);
                }
            }
        }
    }
    value
}

pub fn assess_download_source_with_saved_settings(
    store: &Store,
    track_id: &str,
    candidate: &Candidate,
) -> Result<burrata_providers::recording_match::MatchAssessment, CommandError> {
    let track = required_track(store, track_id)?;
    burrata_providers::download_verification::assess_with_saved_matching_settings(
        store, &track, candidate,
    )
    .map_err(CommandError::failed)
}
