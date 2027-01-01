use super::{mutating, tool_call, Action, Call, CliError};
use serde_json::{json, Value};

const MAX_TRACK_IDS: usize = 500;
const MAX_TRACK_ID_BYTES: usize = 500;
const PAGE_SIZE: usize = 100;
const PLAY_USAGE: &str =
    "use play [TRACK_ID...], play --playlist PLAYLIST_ID, or play --query TITLE [--artist ARTIST]";
const SEARCH_GUIDANCE: &str = "use 'search' to find a track ID, then pass the ID to 'play'";
const PLAYLIST_GUIDANCE: &str =
    "use 'playlist' to list entries and pass selected track IDs to 'play'";

#[derive(Debug, PartialEq)]
pub(super) enum Selection {
    Playlist(String),
    Library {
        title: String,
        artist: Option<String>,
    },
}

pub(super) fn parse_play(args: &[String]) -> Result<Action, String> {
    let selection = match args {
        [] => return parse_resume(args),
        [option, id] if option == "--playlist" => {
            Selection::Playlist(selection_arg(option, id, 300)?)
        }
        [option, title] if option == "--query" => Selection::Library {
            title: selection_arg(option, title, 500)?,
            artist: None,
        },
        [query, title, artist_option, artist]
            if query == "--query" && artist_option == "--artist" =>
        {
            Selection::Library {
                title: selection_arg(query, title, 500)?,
                artist: Some(selection_arg(artist_option, artist, 500)?),
            }
        }
        ids if ids.iter().all(|id| !id.starts_with('-')) => {
            validate_track_ids(ids)?;
            return Ok(mutating("play_tracks", json!({"trackIds": ids})));
        }
        _ => return Err(PLAY_USAGE.into()),
    };
    Ok(Action::ResolvePlayback(selection))
}

pub(super) fn parse_resume(args: &[String]) -> Result<Action, String> {
    if !args.is_empty() {
        return Err("resume takes no arguments".into());
    }
    Ok(mutating("resume_playback", json!({})))
}

pub(super) fn valid_pause_entry(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('-')
        && id.trim() == id
        && id.len() <= 256
        && !id.chars().any(char::is_control)
}

pub(super) fn parse_pause_after(args: &[String]) -> Result<Action, String> {
    let target = match args {
        [] => json!({"target":"current"}),
        [clear] if clear == "--clear" => json!({"target":"clear"}),
        [id] if valid_pause_entry(id) => {
            json!({"target":"entry","entryId":id})
        }
        _ => return Err("use pause-after [QUEUE_ENTRY_ID | --clear]".into()),
    };
    Ok(mutating("set_pause_after", target))
}

pub(super) fn parse_queue(args: &[String]) -> Result<Action, String> {
    let Some((action, ids)) = args.split_first() else {
        return Err("use queue add TRACK_ID... or queue next TRACK_ID...".into());
    };
    let mode = match action.as_str() {
        "add" => "append",
        "next" => "next",
        "clear" => return Err("queue clear is unavailable through automation".into()),
        _ => return Err("use queue add TRACK_ID... or queue next TRACK_ID...".into()),
    };
    validate_track_ids(ids)?;
    Ok(mutating(
        "queue_tracks",
        json!({"trackIds": ids, "mode": mode}),
    ))
}

fn selection_arg(option: &str, value: &str, max: usize) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() || value.starts_with('-') || value.chars().count() > max {
        return Err(format!("{option} needs a value of 1 to {max} characters"));
    }
    Ok(value.to_owned())
}

fn valid_track_id(id: &str) -> bool {
    !id.trim().is_empty() && id.len() <= MAX_TRACK_ID_BYTES
}

fn validate_track_ids(ids: &[String]) -> Result<(), String> {
    if ids.is_empty() || ids.len() > MAX_TRACK_IDS {
        return Err(format!("supply 1 to {MAX_TRACK_IDS} track IDs"));
    }
    if ids
        .iter()
        .any(|id| id.starts_with('-') || !valid_track_id(id))
    {
        return Err(
            "track IDs must be nonempty, no longer than 500 bytes and may not start with '-'"
                .into(),
        );
    }
    Ok(())
}

pub(super) fn play_selection(
    selection: &Selection,
    mut call: impl FnMut(Call) -> Result<Value, CliError>,
    same_endpoint: impl FnOnce() -> bool,
) -> Result<Value, CliError> {
    let track_ids = match selection {
        Selection::Playlist(id) => {
            let (ids, snapshot) = playlist_ids(id, &mut call)?;
            // Browser snapshots are immutable and every subsequent page is pinned to
            // the first one's ID. A mutable playlist has no revision in this API.
            // Re-read multiple-page results to catch edits even when its size stays the same.
            if snapshot.is_none() && ids.len() > PAGE_SIZE {
                let (current, current_snapshot) = playlist_ids(id, &mut call)?;
                if current != ids || current_snapshot.is_some() {
                    return Err(playlist_error(
                        "the playlist changed while it was being read",
                    ));
                }
            }
            ids
        }
        Selection::Library { title, artist } => {
            vec![library_id(title, artist.as_deref(), &mut call)?]
        }
    };
    if !same_endpoint() {
        return Err(CliError::Tool(
            "automation connection changed while resolving playback; check the target and retry"
                .into(),
        ));
    }
    call(tool_call("play_tracks", json!({"trackIds": track_ids})))
}

fn library_error(message: &str) -> CliError {
    CliError::Tool(format!("{message}; {SEARCH_GUIDANCE}"))
}

fn library_id(
    title: &str,
    artist: Option<&str>,
    call: &mut impl FnMut(Call) -> Result<Value, CliError>,
) -> Result<String, CliError> {
    // search_library searches one literal substring. Searching the title by itself
    // also works for titles containing a dash and artist names with multiple words.
    let result = call(tool_call(
        "search_library",
        json!({"query": title, "limit": PAGE_SIZE}),
    ))?;
    let rows = result["items"]
        .as_array()
        .ok_or_else(|| library_error("invalid library search response"))?;
    if result["hasMore"].as_bool() == Some(true) || rows.len() > PAGE_SIZE {
        return Err(library_error(
            "too many library matches to verify a unique track",
        ));
    }
    if result["offset"].as_u64() != Some(0)
        || result["hasMore"].as_bool() != Some(false)
        || result["total"].as_u64() != Some(rows.len() as u64)
    {
        return Err(library_error("incomplete library search response"));
    }
    let title = title.to_lowercase();
    let artist = artist.map(str::to_lowercase);
    let mut selected = None;
    for row in rows {
        let id = track_id(row).ok_or_else(|| library_error("invalid library track ID"))?;
        let candidate_title = row["title"]
            .as_str()
            .ok_or_else(|| library_error("library track is missing its title"))?;
        let candidate_artist = row["artist"]
            .as_str()
            .ok_or_else(|| library_error("library track is missing its artist"))?;
        if candidate_title.trim().to_lowercase() != title
            || artist
                .as_ref()
                .is_some_and(|artist| candidate_artist.trim().to_lowercase() != *artist)
        {
            continue;
        }
        if selected.is_some_and(|previous| previous != id) {
            return Err(library_error("more than one exact library match"));
        }
        selected = Some(id);
    }
    selected
        .map(str::to_owned)
        .ok_or_else(|| library_error("no exact library match"))
}

fn playlist_error(message: &str) -> CliError {
    CliError::Tool(format!("{message}; {PLAYLIST_GUIDANCE}"))
}

fn track_id(track: &Value) -> Option<&str> {
    track["id"].as_str().filter(|id| valid_track_id(id))
}

fn playlist_ids(
    id: &str,
    call: &mut impl FnMut(Call) -> Result<Value, CliError>,
) -> Result<(Vec<String>, Option<String>), CliError> {
    let mut ids = Vec::new();
    let mut total = None;
    let mut snapshot_id: Option<String> = None;
    loop {
        let offset = ids.len();
        let mut args = json!({"playlistId": id, "offset": offset, "limit": PAGE_SIZE});
        if let Some(snapshot) = &snapshot_id {
            args["snapshotId"] = json!(snapshot);
        }
        let result = call(tool_call("get_playlist", args))?;
        if result["playlist"]["id"].as_str() != Some(id)
            || result["offset"].as_u64() != Some(offset as u64)
        {
            return Err(playlist_error(
                "the host returned a different playlist or page",
            ));
        }
        let page_total = result["total"]
            .as_u64()
            .ok_or_else(|| playlist_error("the playlist response is missing its track count"))?;
        if page_total == 0 || page_total > MAX_TRACK_IDS as u64 {
            return Err(playlist_error(if page_total == 0 {
                "the playlist is empty"
            } else {
                "the playlist exceeds the 500-track playback limit"
            }));
        }
        let page_total = page_total as usize;
        if total.is_some_and(|previous| previous != page_total) {
            return Err(playlist_error(
                "the playlist changed while it was being read",
            ));
        }
        total = Some(page_total);
        let page_snapshot_id =
            if let Some(snapshot) = result.get("snapshot").filter(|v| !v.is_null()) {
                if snapshot["complete"].as_bool() != Some(true) {
                    return Err(playlist_error(
                        "the saved browser playlist snapshot is incomplete",
                    ));
                }
                Some(
                    snapshot["snapshotId"]
                        .as_str()
                        .filter(|id| !id.is_empty())
                        .ok_or_else(|| {
                            playlist_error("the playlist response is missing its snapshot ID")
                        })?,
                )
            } else {
                None
            };
        if offset == 0 {
            snapshot_id = page_snapshot_id.map(str::to_owned);
        } else if page_snapshot_id != snapshot_id.as_deref() {
            return Err(playlist_error(
                "the playlist snapshot changed while it was being read",
            ));
        }
        let rows = result["tracks"]
            .as_array()
            .ok_or_else(|| playlist_error("the playlist response is missing its tracks"))?;
        let has_more = offset + PAGE_SIZE < page_total;
        if rows.len() != PAGE_SIZE.min(page_total.saturating_sub(offset))
            || result["hasMore"].as_bool() != Some(has_more)
        {
            return Err(playlist_error("the playlist page was incomplete"));
        }
        for row in rows {
            let id = track_id(row).ok_or_else(|| playlist_error("invalid playlist track ID"))?;
            ids.push(id.to_owned());
        }
        if !has_more {
            return Ok((ids, snapshot_id));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(rows: &[Value], total: usize) -> Value {
        json!({"items": rows, "offset": 0, "total": total, "hasMore": total > rows.len()})
    }

    fn track(id: &str, title: &str, artist: &str) -> Value {
        json!({"id": id, "title": title, "artist": artist})
    }

    fn page(ids: &[&str], offset: usize, total: usize) -> Value {
        let tracks = ids.iter().map(|id| json!({"id": id})).collect::<Vec<_>>();
        json!({"playlist": {"id": "p1"}, "tracks": tracks, "offset": offset,
            "total": total, "hasMore": offset + PAGE_SIZE < total})
    }

    #[test]
    fn library_query_uses_exact_title_and_optional_artist() {
        let selection = Selection::Library {
            title: "Song - Part II".into(),
            artist: Some("Björk".into()),
        };
        let rows = [
            track("a", "Song - Part II (Live)", "Björk"),
            track("b", "Song - Part II", "Another Artist"),
            track("c", "SONG - PART II", "BJÖRK"),
        ];
        let mut calls = Vec::new();
        let result = play_selection(
            &selection,
            |call| {
                let response = match call.tool.as_str() {
                    "search_library" => response(&rows, rows.len()),
                    "play_tracks" => json!({"status": "playing"}),
                    unexpected => panic!("unexpected tool {unexpected}"),
                };
                calls.push(call);
                Ok(response)
            },
            || true,
        );
        assert_eq!(result.unwrap(), json!({"status": "playing"}));
        assert_eq!(
            calls,
            [
                tool_call(
                    "search_library",
                    json!({"query": "Song - Part II", "limit": 100})
                ),
                tool_call("play_tracks", json!({"trackIds": ["c"]})),
            ]
        );
    }

    #[test]
    fn library_query_refuses_ambiguous_inexact_or_incomplete_results() {
        let selection = Selection::Library {
            title: "Song".into(),
            artist: None,
        };
        let one = [track("a", "Song", "A")];
        let two = [one[0].clone(), track("b", "SONG", "B")];
        let inexact = [track("a", "Another Song", "A")];
        for (result, message) in [
            (
                response(&two, two.len()),
                "more than one exact library match",
            ),
            (response(&inexact, inexact.len()), "no exact library match"),
            (response(&one, 101), "too many library matches"),
            (
                json!({"items": one, "offset": 0, "total": 2, "hasMore": false}),
                "incomplete library search response",
            ),
        ] {
            let error = play_selection(
                &selection,
                |call| {
                    assert_eq!(call.tool, "search_library");
                    Ok(result.clone())
                },
                || panic!("a failed search must exit before the playback request"),
            )
            .unwrap_err();
            assert!(error.message().contains(message), "{error:?}");
        }
    }

    #[test]
    fn discovery_session_change_prevents_playback_after_resolution() {
        let selection = Selection::Library {
            title: "Song".into(),
            artist: None,
        };
        let error = play_selection(
            &selection,
            |call| {
                assert_eq!(call.tool, "search_library");
                Ok(response(&[track("a", "Song", "A")], 1))
            },
            || false,
        )
        .unwrap_err();
        assert!(error.message().contains("automation connection changed"));
    }

    #[test]
    fn playlist_playback_pins_snapshot_and_preserves_repeats_and_order() {
        let selection = Selection::Playlist("p1".into());
        let first_ids = vec!["repeat"; PAGE_SIZE];
        let last_ids = ["last", "repeat"];
        let mut first = page(&first_ids, 0, 102);
        let mut last = page(&last_ids, 100, 102);
        first["snapshot"] = json!({"snapshotId": "s1", "complete": true});
        last["snapshot"] = first["snapshot"].clone();
        let mut receipts = [first, last, json!({"status": "playing"})].into_iter();
        let mut calls = Vec::new();
        play_selection(
            &selection,
            |call| {
                calls.push(call);
                Ok(receipts.next().expect("unexpected call"))
            },
            || true,
        )
        .unwrap();
        let mut ids = first_ids;
        ids.extend(last_ids);
        assert_eq!(
            calls,
            [
                tool_call(
                    "get_playlist",
                    json!({"playlistId": "p1", "offset": 0, "limit": 100})
                ),
                tool_call(
                    "get_playlist",
                    json!({"playlistId": "p1", "offset": 100, "limit": 100, "snapshotId": "s1"})
                ),
                tool_call("play_tracks", json!({"trackIds": ids})),
            ]
        );
    }

    #[test]
    fn playlist_playback_refuses_incomplete_or_changed_playlists() {
        let selection = Selection::Playlist("p1".into());
        let first = page(&["same"; PAGE_SIZE], 0, 101);
        let last = page(&["last"], 100, 101);
        let mut incomplete_snapshot = page(&["a"], 0, 1);
        incomplete_snapshot["snapshot"] = json!({"snapshotId": "s1", "complete": false});
        let mut snapshot_first = first.clone();
        snapshot_first["snapshot"] = json!({"snapshotId": "s1", "complete": true});
        let mut wrong_snapshot = last.clone();
        wrong_snapshot["snapshot"] = json!({"snapshotId": "s2", "complete": true});
        for (pages, message) in [
            (vec![page(&[], 0, 0)], "playlist is empty"),
            (
                vec![page(&["same"; PAGE_SIZE], 0, 501)],
                "exceeds the 500-track playback limit",
            ),
            (vec![incomplete_snapshot], "snapshot is incomplete"),
            (vec![snapshot_first, wrong_snapshot], "snapshot changed"),
            (
                vec![first.clone(), page(&[], 100, 101)],
                "page was incomplete",
            ),
            (
                vec![first.clone(), page(&["x", "y"], 100, 102)],
                "playlist changed",
            ),
            (
                vec![
                    first.clone(),
                    last,
                    first.clone(),
                    page(&["reordered"], 100, 101),
                ],
                "playlist changed",
            ),
        ] {
            let mut responses = pages.into_iter();
            let error = play_selection(
                &selection,
                |call| {
                    assert_eq!(call.tool, "get_playlist");
                    Ok(responses.next().expect("unexpected playlist read"))
                },
                || panic!("a failed playlist check must exit before the playback request"),
            )
            .unwrap_err();
            assert!(error.message().contains(message), "{error:?}");
            assert!(responses.next().is_none());
        }
    }
}
