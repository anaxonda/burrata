//! Small helpers shared by several tool groups (moved verbatim from the app).
use crate::{
    tracks::{required_track, strip_file_fields},
    CommandError,
};
use burrata_core::models::{Candidate, DownloadJob, DownloadLayout, Settings, Track};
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

pub fn radio_station_track(station: &burrata_providers::radio::RadioStation) -> Track {
    let is_radio_paradise = station.provider.as_deref() == Some("radio_paradise");
    Track {
        id: format!("radio:{}", station.id),
        provider: "radio".into(),
        provider_id: station.id.clone(),
        source_url: station
            .homepage_url
            .clone()
            .unwrap_or_else(|| station.source_url.clone()),
        artist: if is_radio_paradise {
            "Radio Paradise".into()
        } else {
            "Internet Radio".into()
        },
        title: station.name.clone(),
        genre: station.tags.clone(),
        artwork_url: station.favicon_url.clone(),
        provenance: json!({
            "sourceKind":"radio",
            "stationId":station.id,
            "stationName":station.name,
            "stationSourceUrl":station.source_url,
            "radioStreamUrl":station.stream_url,
            "radioProvider":station.provider,
            "country":station.country,
            "tags":station.tags,
            "homepageUrl":station.homepage_url,
            "codec":station.codec,
            "bitrateKbps":station.bitrate_kbps
        }),
        ..Track::default()
    }
}

pub fn update_acquisition_preferences(
    store: &Store,
    live_bpm_enabled: Option<bool>,
    download_layout: Option<DownloadLayout>,
) -> Result<Value, String> {
    // Always load a fresh complete settings value before changing these narrow
    // fields so secrets, paths, and unrelated user preferences stay intact.
    let mut settings = store.settings().map_err(|error| error.to_string())?;
    if let Some(enabled) = live_bpm_enabled {
        settings.live_bpm_enabled = enabled;
    }
    if let Some(layout) = download_layout {
        settings.download_layout = layout;
    }
    store
        .save_settings(&settings)
        .map_err(|error| error.to_string())?;
    Ok(acquisition_preferences(&settings))
}
