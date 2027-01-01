//! `fromView` on a `playback_command` play: the host builds the queue from its own store.
//!
//! The UI used to send every row of a long list (megabytes of JSON) just to start one track, which
//! a daemon's request-body limit rejects and which the phone cannot afford. Now it sends the view
//! (the same arguments as `list_tracks_page`) plus the track to start, and every host (desktop IPC,
//! daemon HTTP, phone) expands it here into the exact occurrence order. Large views use
//! an immutable identity manifest; native playback hydrates bounded active/display batches.

use burrata_core::models::Track;
use burrata_store::storage::playback_views::{PlaybackViewLease, MAX_VIEW_IDENTITIES};
use burrata_store::storage::{Store, TrackPrefixEntry, DOWNLOADS_COLLECTION_ID};
use serde_json::{json, Value};
use std::sync::Arc;

use crate::{CommandError, ErrorCode, ServiceCtx};

const PAGE: usize = 1000;
const MAX_INLINE_TRACKS: usize = 10_000;

/// Replaces `command["fromView"]` with `tracks` and `index`. A command without `fromView` is untouched.
pub fn expand_play_from_view(
    store: &Store,
    command: &mut Value,
) -> Result<Option<Arc<PlaybackViewLease>>, CommandError> {
    let Some(view) = command
        .as_object_mut()
        .and_then(|object| object.remove("fromView"))
    else {
        return Ok(None);
    };
    let text = |key: &str| view.get(key).and_then(Value::as_str);
    let number = |key: &str| {
        view.get(key)
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok())
    };
    let name =
        text("view").ok_or_else(|| CommandError::invalid_argument("fromView.view is required"))?;
    let store_view = match name {
        "library" | "favorites" | "shortlist" => name,
        "collection" | "collections" => "collection",
        _ => {
            return Err(CommandError::invalid_argument(
                "fromView.view is not a playable list",
            ))
        }
    };
    let start_id = text("startTrackId")
        .ok_or_else(|| CommandError::invalid_argument("fromView.startTrackId is required"))?;
    let sort_field = text("sortField").map(|field| match field {
        "rank" => "sourceOrder",
        "durationSeconds" => "duration",
        other => other,
    });
    let release = crate::args::release_window(&view)?;
    let has_note = view
        .get("hasNote")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut tracks = Vec::new();
    loop {
        let (page, total, _, sort_pending) = store
            .list_tracks_page_filtered(
                store_view,
                text("collectionId"),
                // Only a small probe is needed to decide whether to use a
                // manifest. Avoid hydrating a thousand discarded rows.
                if tracks.is_empty() && command["action"] == "play" {
                    100
                } else {
                    PAGE
                },
                tracks.len(),
                text("query"),
                sort_field,
                text("direction"),
                number("minDurationSeconds"),
                number("maxDurationSeconds"),
                text("availability"),
                text("provider"),
                text("addedFrom"),
                has_note,
                release,
            )
            .map_err(CommandError::failed)?;
        if sort_pending {
            return Err(CommandError::failed(
                "The sort order is still being prepared. Try again in a moment.",
            ));
        }
        if total > MAX_INLINE_TRACKS && command["action"] == "play" {
            let (entries, expected) = store
                .list_track_prefix_filtered(
                    store_view,
                    text("collectionId"),
                    MAX_VIEW_IDENTITIES + 1,
                    text("query"),
                    sort_field,
                    text("direction"),
                    number("minDurationSeconds"),
                    number("maxDurationSeconds"),
                    text("availability"),
                    text("provider"),
                    text("addedFrom"),
                    has_note,
                    release,
                )
                .map_err(CommandError::failed)?;
            if entries.len() != expected || entries.len() > MAX_VIEW_IDENTITIES {
                return Err(CommandError::failed(
                    "This playback view is too large to capture completely.",
                ));
            }
            let index = start_occurrence(&entries, start_id, view.get("startIndex"), sort_field)?;
            let lease = install_manifest(
                store,
                command,
                &entries,
                index,
                text("collectionId"),
                view["shuffle"] == true,
            )?;
            return Ok(Some(lease));
        }
        let empty = page.is_empty();
        tracks.extend(page);
        if empty || tracks.len() >= total {
            break;
        }
    }
    let entries = tracks
        .iter()
        .map(|track| TrackPrefixEntry {
            listing_id: track.id.clone(),
            playlist_position: None,
        })
        .collect::<Vec<_>>();
    let index = start_occurrence(&entries, start_id, view.get("startIndex"), sort_field)?;
    let tracks = tracks
        .into_iter()
        .map(|track| serde_json::to_value(track).unwrap_or_else(|_| json!({})))
        .collect();
    command["tracks"] = Value::Array(tracks);
    command["index"] = json!(index);
    Ok(None)
}

/// A play recorded since the list was loaded moves rows of a "Last played" or "My plays" view,
/// so there the row the user chose is found again by id, nearest to where it was shown.
fn start_occurrence(
    entries: &[TrackPrefixEntry],
    start_id: &str,
    requested_index: Option<&Value>,
    sort_field: Option<&str>,
) -> Result<usize, CommandError> {
    let exact = selected_occurrence(entries, start_id, requested_index);
    if exact.is_ok() || !sort_field.is_some_and(burrata_store::storage::is_listening_sort) {
        return exact;
    }
    let shown = requested_index.and_then(Value::as_u64).unwrap_or(0) as usize;
    entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.listing_id == start_id)
        .min_by_key(|(index, _)| index.abs_diff(shown))
        .map_or(exact, |(index, _)| Ok(index))
}

fn selected_occurrence(
    entries: &[TrackPrefixEntry],
    start_id: &str,
    requested_index: Option<&Value>,
) -> Result<usize, CommandError> {
    let index = match requested_index {
        Some(value) => value
            .as_u64()
            .and_then(|value| usize::try_from(value).ok())
            .filter(|index| {
                entries
                    .get(*index)
                    .is_some_and(|entry| entry.listing_id == start_id)
            }),
        None => entries
            .iter()
            .position(|entry| entry.listing_id == start_id),
    };
    index.ok_or_else(|| {
        CommandError::new(
            ErrorCode::NotFound,
            "That track occurrence is no longer in this list.",
        )
    })
}

fn install_manifest(
    store: &Store,
    command: &mut Value,
    entries: &[TrackPrefixEntry],
    index: usize,
    playlist_id: Option<&str>,
    shuffled: bool,
) -> Result<Arc<PlaybackViewLease>, CommandError> {
    let (manifest, lease) = store
        .create_playback_view_manifest_leased(entries)
        .map_err(CommandError::failed)?;
    if let Some(playlist_id) = playlist_id.filter(|id| *id != DOWNLOADS_COLLECTION_ID) {
        let mut occurrences = store
            .list_playlist_occurrences(playlist_id)
            .map_err(CommandError::failed)?;
        if occurrences.is_empty()
            && entries
                .iter()
                .any(|entry| entry.playlist_position.is_some())
        {
            // A legacy membership-only playlist uses the same canonical order
            // when creating occurrence IDs as it did when capturing the prefix.
            store
                .ensure_playlist_occurrence_ids(playlist_id)
                .map_err(CommandError::failed)?;
            occurrences = store
                .list_playlist_occurrences(playlist_id)
                .map_err(CommandError::failed)?;
        }
        command["queueSources"] = Value::Array(
            entries
                .iter()
                .map(|entry| {
                    entry
                        .playlist_position
                        .and_then(|position| position.checked_sub(1))
                        .and_then(|position| {
                            occurrences
                                .binary_search_by_key(&position, |source| source.position)
                                .ok()
                        })
                        .map(|index| &occurrences[index])
                        .filter(|source| source.listing_id == entry.listing_id)
                        .map_or(Value::Null, |source| {
                            json!({"playlistId": playlist_id, "occurrenceId": source.occurrence_id})
                        })
                })
                .collect(),
        );
    }
    command
        .as_object_mut()
        .map(|object| object.remove("queueSource"));
    command["queueManifestId"] = json!(manifest);
    command["queueManifestShuffle"] = json!(shuffled);
    command["tracks"] = json!([]);
    command["index"] = json!(index);
    Ok(lease)
}

/// Views the store alone cannot list: the playback history and a folder of the folder browser. They
/// page through the same shared tools the UI lists with, so the queue is exactly the list on screen.
async fn expand_service_view(ctx: &ServiceCtx, command: &mut Value) -> Result<(), CommandError> {
    let view = command
        .as_object_mut()
        .and_then(|object| object.remove("fromView"))
        .unwrap_or(Value::Null);
    let kind = view["view"].as_str().unwrap_or_default().to_owned();
    let text = |key: &str| view.get(key).and_then(Value::as_str).map(str::to_owned);
    let mut seen = 0usize;
    let mut rows: Vec<(Option<String>, Value)> = Vec::new();
    loop {
        let (tool, mut arguments) = if kind == "history" {
            let mut options = view.get("options").cloned().unwrap_or_else(|| json!({}));
            if let Some(map) = options.as_object_mut() {
                map.retain(|_, value| !value.is_null());
            }
            ("search_playback_history", options)
        } else {
            let mut arguments = json!({
                "rootId": text("rootId").ok_or_else(|| CommandError::invalid_argument("fromView.rootId is required"))?,
                "relativePath": text("relativePath").unwrap_or_default(),
            });
            for key in [
                "query",
                "sortField",
                "sortDirection",
                "durationMin",
                "durationMax",
                "releaseFrom",
                "releaseTo",
            ] {
                if let Some(value) = view.get(key).filter(|value| !value.is_null()) {
                    arguments[key] = value.clone();
                }
            }
            ("browse_directory", arguments)
        };
        arguments["limit"] = json!(200);
        arguments["offset"] = json!(seen);
        let mut page = crate::handlers::call(ctx, tool, arguments).await?;
        let page_rows = match page
            .get_mut(if kind == "history" { "items" } else { "files" })
            .map(Value::take)
        {
            Some(Value::Array(rows)) => rows,
            _ => Vec::new(),
        };
        let empty = page_rows.is_empty();
        seen += page_rows.len();
        for mut row in page_rows {
            let id = row
                .get(if kind == "history" { "sessionId" } else { "id" })
                .and_then(Value::as_str)
                .map(str::to_owned);
            // A folder file without track metadata keeps its place in the paging count only.
            if let Some(track) = row.get_mut("track").filter(|track| track.is_object()) {
                if rows.len() >= MAX_VIEW_IDENTITIES {
                    return Err(CommandError::failed(
                        "This playback view is too large to capture completely.",
                    ));
                }
                rows.push((id, track.take()));
            }
        }
        let total = page.get("total").and_then(Value::as_u64).unwrap_or(0) as usize;
        if empty || seen >= total {
            break;
        }
    }
    if (rows.len() <= MAX_INLINE_TRACKS || command["action"] != "play")
        && view
            .get("shuffle")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    {
        shuffle(&mut rows);
    }
    let index = match (text("startItemId"), text("startTrackId")) {
        (Some(item), _) => rows
            .iter()
            .position(|(id, _)| id.as_deref() == Some(item.as_str())),
        (None, Some(track)) => rows
            .iter()
            .position(|(_, t)| t["id"].as_str() == Some(track.as_str())),
        (None, None) => Some(0),
    }
    .ok_or_else(|| {
        CommandError::new(ErrorCode::NotFound, "That track is no longer in this list.")
    })?;
    command["tracks"] = Value::Array(rows.into_iter().map(|(_, track)| track).collect());
    command["index"] = json!(index);
    Ok(())
}

/// A uniform shuffle without a random-number dependency: keys from the standard hasher's random seed.
fn shuffle<T>(rows: &mut Vec<T>) {
    use std::hash::{BuildHasher, Hasher};
    let state = std::collections::hash_map::RandomState::new();
    let mut keyed: Vec<(u64, T)> = std::mem::take(rows)
        .into_iter()
        .enumerate()
        .map(|(at, row)| {
            let mut hasher = state.build_hasher();
            hasher.write_usize(at);
            (hasher.finish(), row)
        })
        .collect();
    keyed.sort_by_key(|(key, _)| *key);
    rows.extend(keyed.into_iter().map(|(_, row)| row));
}

fn expand_artist_library(store: &Store, command: &mut Value) -> Result<(), CommandError> {
    let view = command
        .as_object_mut()
        .and_then(|object| object.remove("fromView"))
        .unwrap_or(Value::Null);
    let (mut tracks, _, _) = crate::handlers::ui_gaps::artist_library_tracks(store, &view, None)?;
    if (tracks.len() <= MAX_INLINE_TRACKS || command["action"] != "play") && view["shuffle"] == true
    {
        shuffle(&mut tracks);
    }
    let index = match view["startTrackId"].as_str() {
        Some(id) => tracks.iter().position(|track| track.id == id),
        None if !tracks.is_empty() => Some(0),
        None => None,
    }
    .ok_or_else(|| {
        CommandError::new(ErrorCode::NotFound, "That track is no longer in this list.")
    })?;
    command["tracks"] = json!(tracks);
    command["index"] = json!(index);
    Ok(())
}

fn reject_external_manifest(command: &Value) -> Result<(), CommandError> {
    if command.get("queueManifestId").is_some() || command.get("queueManifestShuffle").is_some() {
        return Err(CommandError::invalid_argument(
            "Playback view references are host-created only",
        ));
    }
    Ok(())
}

/// Expand a host-owned view. Inline queues retain the UI's radio catalog resolution step.
/// Large views defer it to native source resolution for the current or preloaded occurrence.
pub async fn expand_for_play(
    ctx: &ServiceCtx,
    command: &mut Value,
) -> Result<Option<Arc<PlaybackViewLease>>, CommandError> {
    // Both IPC and HTTP pass here. Internal host-created queue references must
    // never let a caller bypass the normal explicit-track payload limit.
    reject_external_manifest(command)?;
    if command.get("fromView").is_none() {
        return Ok(None);
    }
    let requested_shuffle = command["fromView"]["shuffle"] == true;
    let kind = command["fromView"]["view"].as_str().map(str::to_owned);
    let mut manifest_lease = None;
    match kind.as_deref() {
        Some("history" | "folder") => expand_service_view(ctx, command).await?,
        Some("artistLibrary") => {
            let store = ctx.store.clone();
            let mut playback = std::mem::take(command);
            *command = tokio::task::spawn_blocking(move || {
                expand_artist_library(&store, &mut playback)?;
                Ok::<_, CommandError>(playback)
            })
            .await
            .map_err(|error| CommandError::failed(error.to_string()))??;
        }
        _ => {
            let store = ctx.store.clone();
            let mut playback = std::mem::take(command);
            let (expanded, lease) = tokio::task::spawn_blocking(move || {
                let lease = expand_play_from_view(&store, &mut playback)?;
                Ok::<_, CommandError>((playback, lease))
            })
            .await
            .map_err(|error| CommandError::failed(error.to_string()))??;
            *command = expanded;
            manifest_lease = lease;
        }
    }
    if manifest_lease.is_some() {
        return Ok(manifest_lease);
    }
    let Some(tracks) = command.get("tracks").and_then(Value::as_array) else {
        return Ok(None);
    };
    if command["action"] == "play" && tracks.len() > MAX_INLINE_TRACKS {
        // Folder/history results are host-owned too, but can contain uncached
        // tracks. Cache them without adding them to the library before creating
        // a validated identity manifest. Explicit caller queues never reach here.
        let store = ctx.store.clone();
        let mut playback = std::mem::take(command);
        let (expanded, lease) = tokio::task::spawn_blocking(move || {
            let tracks: Vec<Track> = serde_json::from_value(playback["tracks"].take())
                .map_err(|error| CommandError::failed(error.to_string()))?;
            store
                .cache_missing_tracks(&tracks)
                .map_err(CommandError::failed)?;
            let entries = tracks
                .into_iter()
                .map(|track| TrackPrefixEntry {
                    listing_id: track.id,
                    playlist_position: None,
                })
                .collect::<Vec<_>>();
            let index = playback["index"].as_u64().unwrap_or(0) as usize;
            let lease = install_manifest(
                &store,
                &mut playback,
                &entries,
                index,
                None,
                requested_shuffle,
            )?;
            Ok::<_, CommandError>((playback, lease))
        })
        .await
        .map_err(|error| CommandError::failed(error.to_string()))??;
        *command = expanded;
        return Ok(Some(lease));
    }
    let only = (kind.as_deref() == Some("history"))
        .then(|| command["index"].as_u64().unwrap_or(0) as usize);
    let radio = radio_songs(tracks, only);
    let resolved = futures_util::future::join_all(radio.iter().map(|(at, track)| async move {
        let resolution = crate::radio_song::resolve(
            &ctx.store,
            &ctx.artists,
            &ctx.acquisition,
            &ctx.connections,
            track,
        )
        .await;
        (*at, resolution)
    }))
    .await;
    for (at, resolution) in resolved {
        if let crate::radio_song::Resolution::Resolved(track) = resolution {
            command["tracks"][at] = serde_json::to_value(track).unwrap_or_else(|_| json!({}));
        }
    }
    Ok(manifest_lease)
}

/// The radio songs to look up in the catalog before playback starts, with their queue positions.
///
/// `only` limits this to the chosen row. History holds every song ever heard on the radio, and
/// MusicBrainz answers one lookup a second, so looking all of them up kept Play waiting for most of a
/// minute. The other rows keep their place in the queue as History shows them; the engine looks each
/// one up when it is prepared or started, as it does for queues that are too large for this step.
fn radio_songs(tracks: &[Value], only: Option<usize>) -> Vec<(usize, Track)> {
    tracks
        .iter()
        .enumerate()
        .filter(|(at, _)| only.is_none_or(|only| only == *at))
        .filter(|(_, track)| track.get("provider").and_then(Value::as_str) == Some("radio_song"))
        .filter_map(|(at, track)| Some((at, serde_json::from_value(track.clone()).ok()?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_history_play_looks_up_only_the_chosen_radio_song() {
        let rows: Vec<Value> = (0..1000)
            .map(|n| {
                let provider = if n % 2 == 0 { "radio_song" } else { "catalog" };
                serde_json::to_value(Track {
                    id: format!("{provider}:{n}"),
                    provider: provider.into(),
                    ..Track::default()
                })
                .unwrap()
            })
            .collect();
        let positions = |only| {
            radio_songs(&rows, only)
                .into_iter()
                .map(|(at, _)| at)
                .collect::<Vec<_>>()
        };
        assert_eq!(positions(Some(400)), [400]);
        assert!(positions(Some(401)).is_empty());
        assert_eq!(positions(None).len(), 500, "other lists are unchanged");
    }

    fn store_with(count: usize) -> (Store, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("burrata-play-view-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::open(
            &dir.join("library.sqlite"),
            std::sync::Arc::new(burrata_store::hooks::NoopStoreHooks),
        )
        .unwrap();
        for n in 0..count {
            store
                .save_track(&Track {
                    id: format!("catalog:t{n:05}"),
                    provider: "catalog".into(),
                    provider_id: format!("t{n:05}"),
                    artist: "Artist".into(),
                    title: format!("Song {n:05}"),
                    release_date: Some("1985".into()),
                    ..Track::default()
                })
                .unwrap();
        }
        (store, dir)
    }

    #[test]
    fn the_host_expands_the_whole_view_past_one_page() {
        let (store, dir) = store_with(2500);
        let mut command = json!({"action":"play","position":0,"fromView":{
            "view":"library","sortField":"title","direction":"asc","startTrackId":"catalog:t02300"}});
        let _lease = expand_play_from_view(&store, &mut command).unwrap();
        let tracks = command["tracks"].as_array().unwrap();
        assert_eq!(tracks.len(), 2500, "the queue is not cut");
        assert_eq!(command["index"], 2300);
        assert_eq!(tracks[2300]["id"], "catalog:t02300");
        assert!(command.get("fromView").is_none());
        assert_eq!(command["position"], 0);
        let mut descending = json!({"action":"play","fromView":{
            "view":"library","sortField":"title","direction":"desc","startTrackId":"catalog:t02300"}});
        let _descending_lease = expand_play_from_view(&store, &mut descending).unwrap();
        assert_eq!(descending["index"], 199);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn large_view_keeps_every_identity_and_selected_offset_without_a_large_track_payload() {
        let (store, dir) = store_with(10_001);
        let mut command = json!({"action":"play","fromView":{
            "view":"library","sortField":"title","direction":"asc","startTrackId":"catalog:t10000","startIndex":10000,"shuffle":true}});
        let _lease = expand_play_from_view(&store, &mut command).unwrap();
        assert_eq!(command["tracks"], json!([]));
        assert_eq!(command["index"], 10000);
        assert_eq!(command["queueManifestShuffle"], true);
        let manifest = command["queueManifestId"].as_str().unwrap();
        let entries = store.playback_view_manifest(manifest).unwrap();
        assert_eq!(entries.len(), 10_001);
        assert_eq!(entries[0].listing_id, "catalog:t00000");
        assert_eq!(entries[10000].listing_id, "catalog:t10000");
        let current = store
            .playback_view_tracks(manifest, &[entries[10000].listing_id.clone()])
            .unwrap();
        assert_eq!(current[0].title, "Song 10000");
        let mut first = json!({"action":"play","fromView":{
            "view":"library","sortField":"title","direction":"asc","startTrackId":"catalog:t00000","startIndex":0}});
        let _first_lease = expand_play_from_view(&store, &mut first).unwrap();
        assert_eq!(first["queueManifestId"], command["queueManifestId"]);
        assert_eq!(first["index"], 0);
        assert!(command.to_string().len() < 1024);

        // One extra row ahead of the selected song must be excluded both
        // by the count probe and the manifest's unhydrated prefix.
        store
            .save_track(&Track {
                id: "catalog:before".into(),
                provider: "catalog".into(),
                provider_id: "before".into(),
                artist: "Artist".into(),
                title: "Before".into(),
                release_date: Some("1984".into()),
                ..Track::default()
            })
            .unwrap();
        let mut filtered = json!({"action":"play","fromView":{
            "view":"library","sortField":"title","direction":"asc","startTrackId":"catalog:t10000",
            "startIndex":10000,"shuffle":true,"releaseFrom":"1985-05","releaseTo":"1985-05-20"}});
        let _filtered = expand_play_from_view(&store, &mut filtered).unwrap();
        assert_eq!(filtered["queueManifestId"], command["queueManifestId"]);
        assert_eq!(filtered["queueManifestShuffle"], true);
        assert_eq!(filtered["index"], 10000);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn release_bounds_preserve_filtered_playlist_occurrences_and_reject_invalid_views() {
        let (store, dir) = store_with(2);
        let playlist = store.create_collection("Playlist").unwrap();
        let mut old = store.get_track("catalog:t00000").unwrap().unwrap();
        old.release_date = Some("1961-03".into());
        store.cache_track(&old).unwrap();
        let kept = store.get_track("catalog:t00001").unwrap().unwrap();
        store
            .replace_playlist_entries(
                &playlist.id,
                &[old.clone(), kept.clone(), old, kept.clone()],
            )
            .unwrap();
        let view = json!({"view":"collections","collectionId":playlist.id,"startTrackId":kept.id,
            "startIndex":1,"releaseFrom":"1985-07","sortField":"sourceOrder"});
        for action in ["play", "queue"] {
            let mut cmd = json!({"action":action,"fromView":view});
            expand_play_from_view(&store, &mut cmd).unwrap();
            assert_eq!(cmd["tracks"].as_array().unwrap().len(), 2);
            assert_eq!(cmd["index"], 1);
            assert_eq!(cmd["tracks"][0]["id"], kept.id);
            assert_eq!(cmd["tracks"][1]["id"], kept.id);
        }
        for bad in [json!("1985-02-29"), json!(1985), json!("1984")] {
            let mut cmd = json!({"action":"play","fromView":view});
            cmd["fromView"]["releaseTo"] = bad;
            assert!(expand_play_from_view(&store, &mut cmd).is_err());
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn manifest_sources_keep_canonical_positions_for_legacy_and_duplicate_entries() {
        let (store, dir) = store_with(2);
        let playlist = store.create_collection("Playlist").unwrap();
        let first = store.get_track("catalog:t00000").unwrap().unwrap();
        let second = store.get_track("catalog:t00001").unwrap().unwrap();
        store
            .add_to_collection(&playlist.id, &[first.clone(), second.clone()])
            .unwrap();
        assert!(store
            .list_playlist_occurrences(&playlist.id)
            .unwrap()
            .is_empty());

        // A filtered result can include only the second canonical position.
        let entries = [TrackPrefixEntry {
            listing_id: second.id.clone(),
            playlist_position: Some(2),
        }];
        let mut command = json!({"action": "play"});
        let _lease =
            install_manifest(&store, &mut command, &entries, 0, Some(&playlist.id), false).unwrap();
        let occurrences = store.list_playlist_occurrences(&playlist.id).unwrap();
        assert_eq!(
            command["queueSources"][0]["occurrenceId"],
            occurrences[1].occurrence_id
        );

        store
            .append_playlist_entries(&playlist.id, &[first.clone()])
            .unwrap();
        let occurrences = store.list_playlist_occurrences(&playlist.id).unwrap();
        let entries = [3, 1].map(|position| TrackPrefixEntry {
            listing_id: first.id.clone(),
            playlist_position: Some(position),
        });
        let _lease =
            install_manifest(&store, &mut command, &entries, 0, Some(&playlist.id), false).unwrap();
        assert_eq!(
            command["queueSources"][0]["occurrenceId"],
            occurrences[2].occurrence_id
        );
        assert_eq!(
            command["queueSources"][1]["occurrenceId"],
            occurrences[0].occurrence_id
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn explicit_occurrence_and_internal_reference_boundaries_are_preserved() {
        let entries = ["same", "other", "same"]
            .into_iter()
            .map(|id| TrackPrefixEntry {
                listing_id: id.into(),
                playlist_position: None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            selected_occurrence(&entries, "same", Some(&json!(2))).unwrap(),
            2
        );
        assert!(selected_occurrence(&entries, "same", Some(&json!(1))).is_err());
        assert!(selected_occurrence(&entries, "same", Some(&json!(-1))).is_err());
        assert!(
            reject_external_manifest(&json!({"action":"play","queueManifestId":"copied-id"}))
                .is_err()
        );
        assert!(reject_external_manifest(
            &json!({"action":"play","fromView":{"view":"library"},"queueManifestShuffle":true})
        )
        .is_err());
        assert!(reject_external_manifest(&json!({"action":"play","tracks":[]})).is_ok());
    }

    #[test]
    fn artist_library_play_uses_the_full_filtered_order() {
        let (store, dir) = store_with(225);
        store
            .save_track(&Track {
                id: "catalog:other".into(),
                provider: "catalog".into(),
                provider_id: "other".into(),
                title: "Song 99999".into(),
                artist: "Other Artist".into(),
                ..Track::default()
            })
            .unwrap();
        let mut command = json!({"action": "play", "fromView": {
            "view": "artistLibrary", "names": ["Artist"], "query": "Song 00",
            "sortField": "title", "direction": "desc", "startTrackId": "catalog:t00003"
        }});
        expand_artist_library(&store, &mut command).unwrap();
        let tracks = command["tracks"].as_array().unwrap();
        assert_eq!(tracks.len(), 225);
        assert_eq!(tracks[0]["id"], "catalog:t00224");
        assert_eq!(command["index"], 221);
        assert_eq!(tracks[221]["id"], "catalog:t00003");
        let mut changed = store.get_track("catalog:t00003").unwrap().unwrap();
        changed.release_date = Some("1956-06".into());
        store.cache_track(&changed).unwrap();
        let mut filtered = json!({"action":"play","fromView":{
            "view":"artistLibrary","names":["Artist"],"releaseFrom":"1956-06-30","releaseTo":"1956",
            "startTrackId":"catalog:t00003"}});
        expand_artist_library(&store, &mut filtered).unwrap();
        assert_eq!(filtered["tracks"].as_array().unwrap().len(), 1);
        assert_eq!(filtered["tracks"][0]["id"], "catalog:t00003");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_missing_start_track_and_a_plain_command_are_handled() {
        let (store, dir) = store_with(3);
        let mut gone =
            json!({"action":"play","fromView":{"view":"library","startTrackId":"catalog:nope"}});
        assert!(expand_play_from_view(&store, &mut gone).is_err());
        let mut plain = json!({"action":"play","tracks":[],"index":0});
        let _plain_lease = expand_play_from_view(&store, &mut plain).unwrap();
        assert_eq!(plain, json!({"action":"play","tracks":[],"index":0}));
        let mut bad = json!({"action":"play","fromView":{"view":"history","startTrackId":"x"}});
        assert!(expand_play_from_view(&store, &mut bad).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod shuffle_tests {
    #[test]
    fn the_host_shuffle_keeps_every_row_once() {
        let mut rows: Vec<u32> = (0..500).collect();
        super::shuffle(&mut rows);
        let mut sorted = rows.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..500).collect::<Vec<u32>>());
        assert_ne!(
            rows, sorted,
            "a 500-row shuffle that keeps the order is overwhelmingly unlikely"
        );
    }
}
