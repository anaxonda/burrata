//! Playback history reads.
use crate::{
    args::{optional_str_arg, str_arg, usize_arg},
    tracks::{safe_track, strip_file_fields},
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_core::models::Track;
use burrata_engine::playback_history::PlaybackHistorySearchOptions;
use serde::Serialize;
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &[
    "search_playback_history",
    "list_playback_history",
    "get_playback_history_entry",
    "record_playback",
];

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let result = match name {
            "search_playback_history" | "list_playback_history" => {
                let options = playback_history_search_options(&a)?;
                let page = ctx
                    .history
                    .search(&ctx.store, options)
                    .map_err(CommandError::failed)?;
                safe_playback_history_page_for(ctx.caller, page)
            }
            "record_playback" => {
                let object = a
                    .as_object()
                    .ok_or_else(|| CommandError::invalid_argument("arguments must be an object"))?;
                if let Some(key) = object.keys().find(|key| {
                    !matches!(key.as_str(), "sessionId" | "provider" | "track" | "chapter")
                }) {
                    return Err(CommandError::invalid_argument(format!(
                        "unknown argument {key:?}"
                    )));
                }
                let session_id = str_arg(&a, "sessionId", 128)?;
                let provider = str_arg(&a, "provider", 120)?;
                let track: Track =
                    serde_json::from_value(a.get("track").cloned().unwrap_or(Value::Null))
                        .map_err(|_| CommandError::invalid_argument("track must be a track"))?;
                let chapter = a.get("chapter").filter(|value| !value.is_null()).cloned();
                if ctx
                    .store
                    .get_track(&track.id)
                    .map_err(CommandError::failed)?
                    .is_none()
                {
                    ctx.store
                        .cache_track(&track)
                        .map_err(CommandError::failed)?;
                }
                let recorded = ctx
                    .history
                    .record_enriched(&ctx.store, &session_id, &provider, &track, chapter)
                    .map_err(CommandError::failed)?;
                json!({"recorded": recorded})
            }
            "get_playback_history_entry" => {
                let session_id = playback_history_session_id(&a)?;
                let entry = ctx
                    .history
                    .get_enriched(&ctx.store, &session_id)
                    .map_err(CommandError::failed)?
                    .ok_or_else(|| {
                        CommandError::new(
                            ErrorCode::NotFound,
                            "Playback history entry was not found",
                        )
                    })?;
                safe_playback_history_entry(entry)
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

pub fn safe_playback_history_entry(
    entry: burrata_engine::playback_history::PlaybackHistoryEntry,
) -> Value {
    let mut value = serde_json::to_value(entry).unwrap_or_else(|_| json!({}));
    if let Some(object) = value.as_object_mut() {
        if let Some(track) = object.remove("track") {
            let track: Track = serde_json::from_value(track).unwrap_or_default();
            object.insert("track".into(), safe_track(track));
        }
    }
    strip_file_fields(&mut value);
    value
}

pub fn safe_playback_history_page(page: impl Serialize) -> Value {
    safe_playback_history_page_for(crate::tracks::CallerScope::Remote, page)
}

/// The local app keeps file fields in its own history rows; network callers do not.
pub fn safe_playback_history_page_for(
    scope: crate::tracks::CallerScope,
    page: impl Serialize,
) -> Value {
    if scope.shows_host_paths() {
        return serde_json::to_value(page).unwrap_or_else(|_| json!({}));
    }
    let mut value = serde_json::to_value(page).unwrap_or_else(|_| json!({}));
    if let Some(items) = value.get_mut("items").and_then(Value::as_array_mut) {
        for item in items {
            strip_file_fields(item);
            if let Some(object) = item.as_object_mut() {
                if let Some(track) = object.remove("track") {
                    let track: Track = serde_json::from_value(track).unwrap_or_default();
                    object.insert("track".into(), safe_track(track));
                }
            }
        }
    }
    value
}

pub fn playback_history_search_options(
    arguments: &Value,
) -> Result<PlaybackHistorySearchOptions, CommandError> {
    let empty = Value::Object(serde_json::Map::new());
    let arguments = if arguments.is_null() {
        &empty
    } else {
        arguments
    };
    let object = arguments
        .as_object()
        .ok_or_else(|| CommandError::invalid_argument("arguments must be an object"))?;
    const ALLOWED: &[&str] = &[
        "availability",
        "query",
        "provider",
        "stationId",
        "from",
        "to",
        "sort",
        "sortField",
        "direction",
        "minDurationSeconds",
        "maxDurationSeconds",
        "limit",
        "offset",
    ];
    if object.keys().any(|key| !ALLOWED.contains(&key.as_str())) {
        return Err(CommandError::invalid_argument(
            "Unsupported playback history argument",
        ));
    }
    let query = optional_str_arg(arguments, "query", 300)?;
    let provider = optional_str_arg(arguments, "provider", 120)?;
    let station_id = optional_str_arg(arguments, "stationId", 120)?;
    if provider
        .as_deref()
        .is_some_and(|provider| provider.chars().any(char::is_control))
    {
        return Err(CommandError::invalid_argument(
            "provider contains invalid characters",
        ));
    }
    let from = optional_str_arg(arguments, "from", 64)?;
    let to = optional_str_arg(arguments, "to", 64)?;
    for (name, value) in [("from", &from), ("to", &to)] {
        if value
            .as_ref()
            .is_some_and(|value| !valid_history_date(value))
        {
            return Err(CommandError::invalid_argument(format!(
                "{name} must be YYYY-MM-DD or an RFC3339 timestamp"
            )));
        }
    }
    if let (Some(from), Some(to)) = (&from, &to) {
        if history_bound_millis(from, false) > history_bound_millis(to, true) {
            return Err(CommandError::invalid_argument(
                "from must not be later than to",
            ));
        }
    }
    let sort = optional_str_arg(arguments, "sort", 16)?;
    if sort
        .as_deref()
        .is_some_and(|sort| !matches!(sort, "newest" | "oldest"))
    {
        return Err(CommandError::invalid_argument(
            "sort must be newest or oldest",
        ));
    }
    let sort_field = optional_str_arg(arguments, "sortField", 32)?;
    if sort_field.as_deref().is_some_and(|field| {
        !matches!(
            field,
            "title"
                | "artist"
                | "album"
                | "duration"
                | "releaseDate"
                | "dateAdded"
                | "sourceOrder"
                | "bpm"
                | "key"
                | "plays"
                | "views"
        )
    }) {
        return Err(CommandError::invalid_argument("sortField is not supported"));
    }
    let direction = optional_str_arg(arguments, "direction", 8)?;
    if direction
        .as_deref()
        .is_some_and(|direction| !matches!(direction, "asc" | "desc"))
    {
        return Err(CommandError::invalid_argument(
            "direction must be asc or desc",
        ));
    }
    let duration_bound = |key: &str| -> Result<Option<f64>, CommandError> {
        let Some(value) = arguments.get(key) else {
            return Ok(None);
        };
        if value.is_null() {
            return Ok(None);
        }
        let number = value
            .as_f64()
            .filter(|number| number.is_finite() && *number >= 0.0)
            .ok_or_else(|| {
                CommandError::invalid_argument(format!("{key} must be a finite nonnegative number"))
            })?;
        Ok(Some(number))
    };
    let min_duration_seconds = duration_bound("minDurationSeconds")?;
    let max_duration_seconds = duration_bound("maxDurationSeconds")?;
    if min_duration_seconds
        .zip(max_duration_seconds)
        .is_some_and(|(minimum, maximum)| minimum > maximum)
    {
        return Err(CommandError::invalid_argument(
            "minDurationSeconds must not exceed maxDurationSeconds",
        ));
    }
    let limit = usize_arg(arguments, "limit", 1000)?.unwrap_or(25);
    if limit == 0 {
        return Err(CommandError::invalid_argument("limit must be at least 1"));
    }
    let limit = limit as u32;
    let offset = usize_arg(arguments, "offset", 1_000_000)?.unwrap_or(0) as u32;
    // The library views call these `local` and `not-local` (or `missing`); history keeps its own words.
    let availability =
        optional_str_arg(arguments, "availability", 24)?.map(|value| match value.as_str() {
            "local" => "downloaded".to_owned(),
            "not-local" | "missing" => "not-downloaded".to_owned(),
            _ => value,
        });
    if availability
        .as_deref()
        .is_some_and(|value| !matches!(value, "all" | "downloaded" | "not-downloaded"))
    {
        return Err(CommandError::invalid_argument(
            "availability must be all, downloaded, not-downloaded, local, not-local or missing",
        ));
    }
    Ok(PlaybackHistorySearchOptions {
        availability,
        query,
        provider,
        station_id,
        from,
        to,
        sort,
        sort_field,
        direction,
        min_duration_seconds,
        max_duration_seconds,
        limit,
        offset,
    })
}

pub fn playback_history_session_id(arguments: &Value) -> Result<String, CommandError> {
    let object = arguments
        .as_object()
        .ok_or_else(|| CommandError::invalid_argument("arguments must be an object"))?;
    if object.keys().any(|key| key != "sessionId") {
        return Err(CommandError::invalid_argument(
            "Unsupported playback history argument",
        ));
    }
    str_arg(arguments, "sessionId", 300)
}

fn valid_history_date(value: &str) -> bool {
    chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").is_ok()
        || chrono::DateTime::parse_from_rfc3339(value).is_ok()
}

fn history_bound_millis(value: &str, upper: bool) -> i64 {
    if let Ok(date) = chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d") {
        let time = if upper {
            chrono::NaiveTime::from_hms_milli_opt(23, 59, 59, 999).unwrap()
        } else {
            chrono::NaiveTime::from_hms_opt(0, 0, 0).unwrap()
        };
        date.and_time(time).and_utc().timestamp_millis()
    } else {
        chrono::DateTime::parse_from_rfc3339(value)
            .expect("bound validated before comparison")
            .timestamp_millis()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_history_search_options_are_bounded_and_validated() {
        let options = playback_history_search_options(&json!({
            "query":"  Night Drive ", "provider":"youtube", "stationId":"station-1", "from":"2026-01-02",
            "to":"2026-01-05T12:30:00Z", "sort":"oldest", "sortField":"duration", "direction":"desc",
            "minDurationSeconds":60, "maxDurationSeconds":240, "offset":4, "limit":9
        }))
        .unwrap();
        assert_eq!(options.query.as_deref(), Some("Night Drive"));
        assert_eq!(options.provider.as_deref(), Some("youtube"));
        assert_eq!(options.station_id.as_deref(), Some("station-1"));
        assert_eq!(options.sort.as_deref(), Some("oldest"));
        assert_eq!(options.sort_field.as_deref(), Some("duration"));
        assert_eq!(options.direction.as_deref(), Some("desc"));
        assert_eq!(options.min_duration_seconds, Some(60.0));
        assert_eq!(options.max_duration_seconds, Some(240.0));
        assert_eq!((options.limit, options.offset), (9, 4));
        assert!(playback_history_search_options(&json!({
            "from":"2026-01-02T12:30:00Z", "to":"2026-01-02"
        }))
        .is_ok());
        assert!(playback_history_search_options(&json!({"from":"yesterday"})).is_err());
        assert!(playback_history_search_options(&json!({"sort":"random"})).is_err());
        assert!(playback_history_search_options(&json!({"sortField":"title desc"})).is_err());
        assert!(playback_history_search_options(&json!({"direction":"sideways"})).is_err());
        assert!(playback_history_search_options(&json!({"minDurationSeconds":-1})).is_err());
        assert!(playback_history_search_options(
            &json!({"minDurationSeconds":120,"maxDurationSeconds":60})
        )
        .is_err());
        assert!(
            playback_history_search_options(&json!({"from":"2026-03-03","to":"2026-03-02"}))
                .is_err()
        );
        assert!(playback_history_search_options(&json!({"limit":1001})).is_err());
        assert_eq!(
            playback_history_search_options(&json!({"availability":"downloaded","limit":200}))
                .unwrap()
                .availability
                .as_deref(),
            Some("downloaded")
        );
        assert!(playback_history_search_options(&json!({"limit":0})).is_err());
        assert!(playback_history_search_options(&json!({"offset":1000001})).is_err());
        assert!(playback_history_search_options(&json!({"sql":"select *"})).is_err());
        assert!(playback_history_search_options(&Value::Null).is_ok());
        assert!(playback_history_search_options(&json!({"provider":"you\ntube"})).is_err());
        assert_eq!(
            playback_history_session_id(&json!({"sessionId":"session-123"})).unwrap(),
            "session-123"
        );
        assert_eq!(
            playback_history_session_id(&json!({"sessionId":"session-123","clear":true}))
                .unwrap_err()
                .code
                .as_str(),
            "INVALID_ARGUMENT"
        );
    }
    #[test]
    fn playback_history_output_hides_local_paths_and_keeps_stable_ids() {
        let entry = burrata_engine::playback_history::PlaybackHistoryEntry {
            session_id: "stable-session-id".into(),
            played_at: "2026-10-14T12:00:00Z".into(),
            provider: "local".into(),
            track: Track {
                id: "recording:stable-id".into(),
                artwork_url: Some(
                    "asset://localhost/%2Fhome%2Flistener%2FMusic%2Fcover.jpg".into(),
                ),
                local_path: Some("/secret/music/file.flac".into()),
                provenance: json!({"sourcePath":"/secret/music/file.flac","safe":"kept"}),
                ..Track::default()
            },
            chapter: Some(json!({"chapterId":"c1","path":"/secret/music/file.flac"})),
        };
        let value = safe_playback_history_entry(entry.clone());
        assert_eq!(value["sessionId"], "stable-session-id");
        assert_eq!(value["track"]["id"], "recording:stable-id");
        assert_eq!(value["track"]["provenance"]["safe"], "kept");
        assert!(value["track"].get("localPath").is_none());
        assert!(value["track"].get("artworkUrl").is_none());
        assert!(value["track"]["provenance"].get("sourcePath").is_none());
        assert!(value["chapter"].get("path").is_none());
        let page = burrata_engine::playback_history::PlaybackHistoryPage {
            items: vec![entry.clone()],
            total: 1,
            has_more: false,
        };
        let page = safe_playback_history_page(page);
        assert!(page["items"][0]["track"]["provenance"]
            .get("sourcePath")
            .is_none());
        assert!(page["items"][0]["chapter"].get("path").is_none());
        let local = safe_playback_history_page_for(
            crate::tracks::CallerScope::LocalApp,
            burrata_engine::playback_history::PlaybackHistoryPage {
                items: vec![entry.clone()],
                total: 1,
                has_more: false,
            },
        );
        assert_eq!(
            local["items"][0]["track"]["localPath"],
            "/secret/music/file.flac"
        );
        assert_eq!(
            local["items"][0]["chapter"]["path"],
            "/secret/music/file.flac"
        );

        let remote = safe_track(Track {
            artwork_url: Some("https://cdn.example.test/cover.jpg".into()),
            ..Track::default()
        });
        assert_eq!(remote["artworkUrl"], "https://cdn.example.test/cover.jpg");
        let file_url = safe_track(Track {
            artwork_url: Some("file:///secret/music/cover.jpg".into()),
            ..Track::default()
        });
        assert!(file_url.get("artworkUrl").is_none());
    }
}
