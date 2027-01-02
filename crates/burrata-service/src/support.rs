//! Small helpers shared by several tool groups (moved verbatim from the app).
use crate::{
    tracks::{required_track, strip_file_fields},
    CommandError, ErrorCode,
};
use burrata_core::models::{Candidate, DownloadJob, DownloadLayout, Settings, Track};
use burrata_store::storage::Store;
use serde_json::{json, Value};

/// Preference key of the saved per-key idempotency records.
pub const IDEMPOTENCY_KEY: &str = "automation.idempotency.v1";

pub fn acquisition_preferences(settings: &Settings) -> Value {
    json!({
        "liveBpmEnabled": settings.live_bpm_enabled,
        "liveKeyEnabled": settings.live_key_enabled,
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

/// A source assessed against a track the way the Download picker shows it
/// (the match plus whether the source may be identified). Used by the desktop
/// command and the `assess_download_source` tool.
pub fn assess_download_source(
    store: &Store,
    track: &Track,
    candidate: &Candidate,
) -> Result<burrata_providers::download_verification::DownloadAssessment, String> {
    let assessment = burrata_providers::download_verification::assess_with_saved_matching_settings(
        store, track, candidate,
    )?;
    Ok(
        burrata_providers::download_verification::DownloadAssessment::new(
            assessment, track, candidate,
        ),
    )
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
    live_key_enabled: Option<bool>,
    download_layout: Option<DownloadLayout>,
) -> Result<Value, String> {
    // Always load a fresh complete settings value before changing these narrow
    // fields so secrets, paths, and unrelated user preferences stay intact.
    let mut settings = store.settings().map_err(|error| error.to_string())?;
    if let Some(enabled) = live_bpm_enabled {
        settings.live_bpm_enabled = enabled;
    }
    if let Some(enabled) = live_key_enabled {
        settings.live_key_enabled = enabled;
    }
    if let Some(layout) = download_layout {
        settings.download_layout = layout;
    }
    store
        .save_settings(&settings)
        .map_err(|error| error.to_string())?;
    Ok(acquisition_preferences(&settings))
}

pub fn download_playlist_context(
    arguments: &Value,
) -> Result<Option<burrata_core::models::DownloadPlaylistContext>, CommandError> {
    let Some(value) = arguments.get("playlistContext") else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let context: burrata_core::models::DownloadPlaylistContext =
        serde_json::from_value(value.clone()).map_err(|error| {
            CommandError::invalid_argument(format!("Invalid playlist context: {error}"))
        })?;
    if context.id.trim().is_empty()
        || context.id.chars().count() > 300
        || context.name.trim().is_empty()
        || context.name.chars().count() > 160
        || context.id.chars().any(char::is_control)
        || context.name.chars().any(char::is_control)
    {
        return Err(CommandError::invalid_argument("Invalid playlist context"));
    }
    Ok(Some(context))
}

pub fn idempotent_id(
    db: &Value,
    key: &str,
    operation: &str,
    signature: &Value,
) -> Result<Option<String>, CommandError> {
    let Some(value) = db.get(key) else {
        return Ok(None);
    };
    if let Some(id) = value.as_str() {
        return Ok(Some(id.to_owned()));
    }
    let id = value
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| CommandError::failed("Saved idempotency record is invalid"))?;
    let signature_matches = if operation == "download_candidate" {
        let mut saved = value.get("signature").cloned().unwrap_or(Value::Null);
        let mut requested = signature.clone();
        if let Some(saved) = saved.as_object_mut() {
            saved.entry("playlistContext").or_insert(Value::Null);
        }
        if let Some(requested) = requested.as_object_mut() {
            requested.entry("playlistContext").or_insert(Value::Null);
        }
        saved == requested
    } else {
        value.get("signature") == Some(signature)
    };
    if value.get("operation").and_then(Value::as_str) != Some(operation) || !signature_matches {
        return Err(CommandError {
            code: ErrorCode::IdempotencyConflict,
            message: "Idempotency key was already used for a different request".into(),
        });
    }
    Ok(Some(id.to_owned()))
}

pub const DISCOVERY_SOURCE_IDS: &[&str] = &[
    "library",
    "musicbrainz",
    "deezer",
    "itunes",
    "discogs",
    "youtube",
    "youtube-music",
    "soundcloud",
    "bandcamp",
    "soulseek",
    "monochrome",
    "spotify",
    "jellyfin",
    "subsonic",
    "navidrome",
    "archive78",
];

pub fn validate_discovery_sources(sources: &[String]) -> Result<(), CommandError> {
    if sources
        .iter()
        .any(|source| !DISCOVERY_SOURCE_IDS.contains(&source.as_str()))
    {
        return Err(CommandError::invalid_argument(
            "sourceIds contains an unsupported source",
        ));
    }
    Ok(())
}

pub fn discovery_cursor_arg(a: &Value) -> Result<Option<String>, CommandError> {
    a.get("cursor")
        .map(|value| {
            value
                .as_str()
                .filter(|cursor| {
                    cursor.len() <= burrata_providers::discovery::MAX_DISCOVERY_CURSOR_LENGTH
                })
                .map(str::to_owned)
                .ok_or_else(|| {
                    CommandError::invalid_argument(format!(
                        "discovery cursor must be a string of at most {} bytes",
                        burrata_providers::discovery::MAX_DISCOVERY_CURSOR_LENGTH
                    ))
                })
        })
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idempotency_keys_reject_conflicting_signatures() {
        let db =
            json!({"k":{"operation":"create_playlist","signature":{"name":"One"},"id":"id-1"}});
        assert_eq!(
            idempotent_id(&db, "k", "create_playlist", &json!({"name":"One"}))
                .unwrap()
                .as_deref(),
            Some("id-1")
        );
        assert_eq!(
            idempotent_id(&db, "k", "create_playlist", &json!({"name":"Two"}))
                .unwrap_err()
                .code,
            ErrorCode::IdempotencyConflict
        );
    }
    #[test]
    fn download_idempotency_binds_playlist_context_and_treats_legacy_absence_as_none() {
        let old_signature = json!({"trackId":"track","candidateId":"candidate"});
        let old_db = json!({"old":{"operation":"download_candidate","signature":old_signature,"id":"job-old"}});
        let no_context =
            json!({"trackId":"track","candidateId":"candidate","playlistContext":null});
        assert_eq!(
            idempotent_id(&old_db, "old", "download_candidate", &no_context)
                .unwrap()
                .as_deref(),
            Some("job-old")
        );

        let playlist = json!({"id":"local-1","name":"Road Trip"});
        let signature =
            json!({"trackId":"track","candidateId":"candidate","playlistContext":playlist});
        let db =
            json!({"key":{"operation":"download_candidate","signature":signature,"id":"job-1"}});
        assert_eq!(
            idempotent_id(&db, "key", "download_candidate", &signature)
                .unwrap()
                .as_deref(),
            Some("job-1")
        );
        let other_playlist = json!({"trackId":"track","candidateId":"candidate","playlistContext":{"id":"local-2","name":"Road Trip"}});
        assert_eq!(
            idempotent_id(&db, "key", "download_candidate", &other_playlist)
                .unwrap_err()
                .code,
            ErrorCode::IdempotencyConflict
        );
    }

    #[test]
    fn download_playlist_context_is_typed_bounded_and_rejects_unknown_fields() {
        assert_eq!(
            download_playlist_context(
                &json!({"playlistContext":{"id":"local-1","name":"Road Trip"}})
            )
            .unwrap()
            .unwrap()
            .id,
            "local-1"
        );
        assert!(download_playlist_context(&json!({"playlistContext":{"id":"local-1"}})).is_err());
        assert!(download_playlist_context(
            &json!({"playlistContext":{"id":"local-1","name":"Road Trip","extra":true}})
        )
        .is_err());
        assert!(
            download_playlist_context(&json!({"playlistContext":{"id":"local-1","name":" "}}))
                .is_err()
        );
        assert!(download_playlist_context(&json!({})).unwrap().is_none());
    }

    #[test]
    fn discovery_sources_and_cursors_are_validated() {
        for source in DISCOVERY_SOURCE_IDS {
            assert!(validate_discovery_sources(&[(*source).to_owned()]).is_ok());
        }
        assert!(validate_discovery_sources(&["unrecognized-provider".into()]).is_err());
        let too_large = "x".repeat(burrata_providers::discovery::MAX_DISCOVERY_CURSOR_LENGTH + 1);
        assert!(discovery_cursor_arg(&json!({"cursor":too_large})).is_err());
        assert!(discovery_cursor_arg(&json!({"cursor":42})).is_err());
        assert_eq!(
            discovery_cursor_arg(&json!({"cursor":"abc"}))
                .unwrap()
                .as_deref(),
            Some("abc")
        );
        assert!(discovery_cursor_arg(&json!({})).unwrap().is_none());
    }
}
