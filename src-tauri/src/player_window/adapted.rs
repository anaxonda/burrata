//! Commands whose tool takes or answers something else than the app's own command. Each mapping
//! follows what the command in `lib.rs` does with the same tool.
use super::Player;
use serde_json::{json, Map, Value};
use tauri::Emitter as _;

/// The commands answered here.
pub(super) const ADAPTED: &[&str] = &[
    "add_directory_browser_root",
    "locate_missing_track_file",
    "remove_missing_track_file_record",
    "set_network_share",
    "set_preferred_track_file",
    "apply_selected_asset_analysis",
    "apply_selected_stream_analysis",
    "automation_identify_complete",
    "automation_playback_state",
    "burrata_update_status",
    "cancel_selected_asset_analysis",
    "cancel_selected_stream_analysis",
    "check_dependencies",
    "clear_playback_history",
    "closed_window_report",
    "delete_track_bookmark",
    "factory_reset",
    "find_candidates",
    "find_download_candidates",
    "get_analysis_status",
    "get_autotag_jobs",
    "get_current_youtube_transcript",
    "get_local_waveform_analysis",
    "get_party",
    "get_radio_stations",
    "get_release_editions",
    "get_release_tracks",
    "get_selected_asset_analysis",
    "get_selected_stream_analysis",
    "inspect_candidate",
    "list_directory_browser_roots",
    "list_track_bookmarks",
    "lookup_media_context",
    "party_block_guest",
    "party_end",
    "party_start",
    "record_playback",
    "remove_download_job",
    "remove_missing_downloads",
    "remove_playback_history_entry",
    "reset_application_settings",
    "resolve_portable_playback_candidate",
    "restore_backup",
    "retry_download",
    "search_artists",
    "search_playback_history",
    "search_tracks",
    "set_party_settings",
    "start_loudness_analysis",
    "start_local_waveform_analysis",
    "start_selected_asset_analysis",
    "start_selected_stream_analysis",
    "start_slskd_search",
    "update_track",
    "youtube_support_check",
    "youtube_support_set_auto_update",
    "youtube_support_update",
];

/// What the page gets from the tool's result.
#[derive(Debug, PartialEq)]
enum Shape {
    Whole,
    Field(&'static str),
    Nothing,
    /// The candidates of `items[].candidate`.
    Candidates,
    /// `{"searchId"}` as `{"id"}`.
    Search,
    /// Null when the tool says `{<key>: false}`.
    NullWithout(&'static str),
    /// The items, and the warnings as the page's event.
    Warned,
    /// The whole result, also announced under this event.
    Announced(&'static str),
}

fn rename(arguments: &mut Map<String, Value>, from: &str, to: &str) {
    if let Some(value) = arguments.remove(from) {
        arguments.insert(to.to_owned(), value);
    }
}

fn keep(value: Option<&mut Value>, keys: &[&str]) {
    if let Some(Value::Object(object)) = value {
        object.retain(|key, value| keys.contains(&key.as_str()) && !value.is_null());
    }
}

/// The one tool call that answers `command`.
fn plan(
    command: &str,
    mut a: Map<String, Value>,
) -> Option<(&'static str, Map<String, Value>, Shape)> {
    use Shape::*;
    let kind = if command.contains("_stream_") {
        "stream"
    } else {
        "asset"
    };
    let (tool, shape) = match command {
        "record_playback" => ("record_playback", Field("recorded")),
        "update_track" => {
            if let Some(id) = a.get("track").map(|track| track["id"].clone()) {
                a.insert("trackId".into(), id);
            }
            ("update_track", Field("track"))
        }
        "remove_missing_downloads" => ("remove_missing_downloads", Field("removed")),
        "delete_track_bookmark" => ("delete_track_bookmark", Field("deleted")),
        "resolve_portable_playback_candidate" => {
            let id = a.get("track")?["id"].clone();
            a.insert("trackId".into(), id);
            ("resolve_portable_playback_candidate", Field("candidate"))
        }
        "find_candidates" => {
            a.retain(|_, value| !value.is_null());
            ("search_audio_sources", Field("items"))
        }
        "find_download_candidates" => ("find_download_candidates", Candidates),
        "inspect_candidate" => ("inspect_audio_source", Field("candidate")),
        "remove_download_job" => ("remove_download_job", Nothing),
        "retry_download" => ("retry_download", Field("job")),
        "start_slskd_search" => ("start_slskd_search", Search),
        "search_tracks" => {
            rename(&mut a, "providerIds", "providers");
            ("search_tracks", Warned)
        }
        "search_playback_history" => {
            a = match a.remove("options") {
                Some(Value::Object(options)) => options
                    .into_iter()
                    .filter(|(_, value)| !value.is_null())
                    .collect(),
                _ => Map::new(),
            };
            ("search_playback_history", Whole)
        }
        // The app's own command sends it for the owner who pressed the button.
        "lookup_media_context" => {
            a.insert("confirmed".into(), true.into());
            ("lookup_media_context", Whole)
        }
        "search_artists" => {
            a.remove("pageSize");
            ("search_artists", Whole)
        }
        "get_release_editions" | "get_release_tracks" => {
            keep(
                a.get_mut("release"),
                &[
                    "catalogNumber",
                    "country",
                    "credits",
                    "format",
                    "label",
                    "primaryType",
                    "release",
                    "releaseDate",
                    "sourceUrl",
                    "title",
                    "trackCount",
                    "tracks",
                    "year",
                ],
            );
            keep(a.get_mut("artist"), &["id", "provider"]);
            a.remove("requestId");
            if command == "get_release_editions" {
                ("get_release_editions", Whole)
            } else {
                ("get_release_tracks", Field("tracks"))
            }
        }
        "get_radio_stations" => ("list_radio_stations", Field("stations")),
        "check_dependencies" => ("check_dependencies", Field("items")),
        "burrata_update_status" => ("get_app_status", Field("burrataUpdate")),
        "list_directory_browser_roots" => ("list_directory_roots", Field("items")),
        "add_directory_browser_root" => ("add_directory_root", Field("root")),
        "get_current_youtube_transcript" => ("get_youtube_transcript", NullWithout("available")),
        "get_local_waveform_analysis" => ("get_waveform_analysis", NullWithout("cached")),
        "start_local_waveform_analysis" => ("start_waveform_analysis", Field("jobId")),
        "start_loudness_analysis" => ("start_loudness_analysis", Field("jobId")),
        "start_selected_asset_analysis" | "start_selected_stream_analysis" => {
            rename(&mut a, "assetIds", "ids");
            rename(&mut a, "trackIds", "ids");
            a.insert("kind".into(), kind.into());
            ("start_selected_analysis", Whole)
        }
        "get_selected_asset_analysis" | "get_selected_stream_analysis" => {
            a.insert("kind".into(), kind.into());
            ("get_selected_analysis", Whole)
        }
        "cancel_selected_asset_analysis" | "cancel_selected_stream_analysis" => {
            a.insert("kind".into(), kind.into());
            ("cancel_selected_analysis", Nothing)
        }
        "apply_selected_asset_analysis" | "apply_selected_stream_analysis" => {
            rename(&mut a, "assetId", "id");
            rename(&mut a, "trackId", "id");
            if let Some(Value::Object(selection)) = a.remove("selection") {
                a.extend(selection.into_iter().filter(|(_, value)| !value.is_null()));
            }
            a.insert("kind".into(), kind.into());
            ("apply_selected_analysis", Whole)
        }
        "youtube_support_set_auto_update" => (
            "set_youtube_support_auto_update",
            Announced("youtube-support-state"),
        ),
        "youtube_support_check" => (
            "check_youtube_support_update",
            Announced("youtube-support-state"),
        ),
        "youtube_support_update" => ("update_youtube_support", Announced("youtube-support-state")),
        "set_network_share" => ("set_network_share", Whole),
        // The page wraps these in `arguments`.
        "party_start" | "party_end" | "get_party" | "set_party_settings" | "party_block_guest" => {
            a = match a.remove("arguments") {
                Some(Value::Object(inner)) => inner,
                _ => Map::new(),
            };
            let tool = match command {
                "party_start" => "party_start",
                "party_end" => "party_end",
                "get_party" => "get_party",
                "set_party_settings" => "set_party_settings",
                _ => "party_block_guest",
            };
            (tool, Whole)
        }
        _ => return None,
    };
    Some((tool, a, shape))
}

fn shaped(shape: &Shape, mut result: Value) -> Value {
    match shape {
        Shape::Whole | Shape::Announced(_) => result,
        Shape::Field(name) => result[*name].take(),
        Shape::Nothing => Value::Null,
        Shape::Candidates => result["items"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|row| row["candidate"].clone())
            .collect(),
        Shape::Search => json!({"id": result["searchId"].take()}),
        Shape::NullWithout(key) => {
            if result[*key] == false {
                Value::Null
            } else {
                result
            }
        }
        Shape::Warned => result["items"].take(),
    }
}

fn find(value: &Value, key: &str) -> Option<String> {
    match value {
        Value::Object(object) => object
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| object.values().find_map(|child| find(child, key))),
        Value::Array(items) => items.iter().find_map(|child| find(child, key)),
        _ => None,
    }
}

impl Player {
    /// The page has already asked the owner: take the tool's preview and confirm it.
    async fn confirmed(&self, tool: &str, mut a: Map<String, Value>) -> Result<Value, String> {
        let mut preview = a.clone();
        preview.insert("dryRun".into(), true.into());
        let preview = self.call(tool, Value::Object(preview)).await?;
        let token = find(&preview, "confirmationToken")
            .ok_or("The player did not ask for a confirmation")?;
        a.insert("confirmationToken".into(), token.into());
        self.call(tool, Value::Object(a)).await
    }

    /// Every row of a paged tool, as the app's command answers.
    async fn every_page(&self, tool: &str, mut a: Map<String, Value>) -> Result<Value, String> {
        let mut rows = Vec::new();
        loop {
            a.insert("offset".into(), rows.len().into());
            a.insert("limit".into(), 100.into());
            let mut page = self.call(tool, Value::Object(a.clone())).await?;
            let Value::Array(items) = page["items"].take() else {
                return Err("The player sent a list that cannot be read".into());
            };
            let done = items.is_empty() || page["hasMore"] != true;
            rows.extend(items);
            if done {
                return Ok(Value::Array(rows));
            }
        }
    }
}

pub(super) async fn run(
    player: &Player,
    app: &tauri::AppHandle,
    command: &str,
    mut a: Map<String, Value>,
) -> Result<Value, String> {
    match command {
        // The player follows its own playback, and the webview capture stays unused.
        "automation_playback_state" => return Ok(json!({"accepted": true})),
        "automation_identify_complete" => return Ok(Value::Null),
        "closed_window_report" => {
            let report = serde_json::from_value(a.remove("report").unwrap_or_default())
                .map_err(|_| "closed_window_report needs the page's report".to_owned())?;
            super::lifecycle::page_report(app, player, report).await;
            return Ok(Value::Null);
        }
        // The app tells the page about the row it changed.
        "set_preferred_track_file"
        | "locate_missing_track_file"
        | "remove_missing_track_file_record" => {
            let track = a.get("trackId").cloned().unwrap_or_default();
            let result = player.call(command, Value::Object(a)).await?;
            let chosen = command == "set_preferred_track_file";
            let updated = if chosen {
                Some(result.clone())
            } else {
                // `get_tracks` gives the window the whole row; `get_track` is the agents' view.
                let rows = player.call("get_tracks", json!({"ids": [track]})).await;
                rows.ok()
                    .and_then(|mut rows| rows.get_mut(0).map(Value::take))
            };
            if let Some(updated) = updated {
                let _ = app.emit("library-updated", updated);
            }
            return Ok(if chosen { result } else { Value::Null });
        }
        "list_track_bookmarks" => return player.every_page("list_track_bookmarks", a).await,
        "get_autotag_jobs" => return player.every_page("get_autotag_status", a).await,
        "get_analysis_status" => return player.every_page("analysis_status", a).await,
        "clear_playback_history" => {
            player.confirmed("clear_playback_history", a).await?;
            return Ok(Value::Null);
        }
        "remove_playback_history_entry" => {
            return player.confirmed("remove_playback_history_entry", a).await
        }
        "factory_reset" => {
            player.confirmed("factory_reset", a).await?;
            return Ok(Value::Null);
        }
        "reset_application_settings" => {
            player.confirmed("reset_application_settings", a).await?;
            return player.call("get_settings", json!({})).await;
        }
        "restore_backup" => {
            if let Some(Value::Object(options)) = a.remove("options") {
                a.extend(options.into_iter().filter(|(_, value)| !value.is_null()));
            }
            let mut result = player.confirmed("restore_backup", a).await?;
            return Ok(json!({"jobId": result["jobId"].take()}));
        }
        _ => {}
    }
    let (tool, a, shape) = plan(command, a)
        .ok_or_else(|| format!("{command} is not available with the separate player yet"))?;
    let result = player.call(tool, Value::Object(a)).await?;
    if let Shape::Announced(event) = shape {
        let _ = app.emit(event, result.clone());
    }
    if shape == Shape::Warned {
        let warnings: Vec<&str> = result["warnings"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if !warnings.is_empty() {
            let _ = app.emit("provider-warning", warnings.join("; "));
        }
    }
    Ok(shaped(&shape, result))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn arguments_are_reshaped_as_the_app_command_does() {
        let (tool, a, shape) = plan(
            "apply_selected_stream_analysis",
            object(json!({"jobId": "j", "trackId": "t", "selection": {"fields": ["bpm"]}})),
        )
        .unwrap();
        assert_eq!(tool, "apply_selected_analysis");
        assert_eq!(
            Value::Object(a),
            json!({"kind": "stream", "jobId": "j", "id": "t", "fields": ["bpm"]})
        );
        assert_eq!(shape, Shape::Whole);
        let (_, a, _) = plan(
            "party_end",
            object(json!({"arguments": {"savePlaylist": true}})),
        )
        .unwrap();
        assert_eq!(Value::Object(a), json!({"savePlaylist": true}));
    }

    #[test]
    fn results_are_unwrapped() {
        assert_eq!(
            shaped(&Shape::Candidates, json!({"items": [{"candidate": 1}]})),
            json!([1])
        );
        assert_eq!(
            shaped(&Shape::NullWithout("cached"), json!({"cached": false})),
            Value::Null
        );
        assert_eq!(
            find(
                &json!({"plan": {"confirmationToken": "x"}}),
                "confirmationToken"
            ),
            Some("x".into())
        );
    }
}
