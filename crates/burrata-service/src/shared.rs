//! Typed service functions shared by the registry handlers and the Tauri
//! commands that have the same semantics. Each Tauri command stays a thin
//! wrapper (name, arguments and return value unchanged) over the function the
//! registry handler also calls, so the two surfaces cannot drift apart.

use burrata_core::models::{Candidate, DownloadJob, Settings, Track};
use burrata_providers::{
    acquisition::{AcquisitionManager, YtDlpMixSource},
    artists::{ArtistCredentials, ArtistRef, ArtistReleaseRef, ArtistService},
    playback_diagnostics::{self, DiagnosticsStatus},
    radio::{start_song_radio, SongRadioResult},
};
use burrata_store::storage::Store;
use serde_json::{json, Value};

pub(crate) fn catalog_result(store: &Store, track: &Track) -> Result<Track, String> {
    if crate::handlers::GUEST_CATALOG.try_with(|_| ()).is_ok() {
        if track.provider != "spotify" && !track.id.starts_with("spotify:") {
            store.cache_missing_tracks(std::slice::from_ref(track))?;
            store.remember_guest_catalog_track(track)?;
        }
        Ok(track.clone())
    } else if track.provenance["partialMetadata"] == true {
        // A partial copy never replaces what an earlier full read stored.
        store.cache_missing_tracks(std::slice::from_ref(track))?;
        Ok(store.get_track(&track.id)?.unwrap_or_else(|| track.clone()))
    } else {
        store.cache_track(track)
    }
}

/// Marks an imported track as playing from its own source or by lookup.
/// Callers validate `mode` and the track first (their messages differ).
pub fn with_playback_mode(mut track: Track, mode: &str) -> Track {
    if !track.provenance.is_object() {
        track.provenance = json!({});
    }
    track.provenance["playbackMode"] = json!(mode);
    if !track.provenance["manualFields"].is_object() {
        track.provenance["manualFields"] = json!({});
    }
    track.provenance["manualFields"]["playbackMode"] = json!(true);
    track
}

/// Starts a song radio from a YouTube seed and saves the resulting tracks.
pub async fn song_radio(
    store: &Store,
    track: &Track,
    candidate: &Candidate,
    limit: usize,
    persist: bool,
) -> Result<SongRadioResult, String> {
    let mut result =
        start_song_radio(track, candidate, &store.settings()?, limit, &YtDlpMixSource).await?;
    if persist {
        result.tracks = result
            .tracks
            .iter()
            .map(|track| catalog_result(store, track))
            .collect::<Result<Vec<_>, String>>()?;
    }
    Ok(result)
}

/// Persists the playback diagnostics switch and applies it.
pub fn set_playback_diagnostics_enabled(
    store: &Store,
    enabled: bool,
) -> Result<DiagnosticsStatus, String> {
    let mut settings = store.settings()?;
    settings.playback_diagnostics_enabled = enabled;
    store.save_settings(&settings)?;
    playback_diagnostics::set_enabled(enabled);
    Ok(playback_diagnostics::status())
}

/// Bookmarks a position in a track, keyed like the seek-bar context menu.
pub fn create_track_bookmark(
    store: &Store,
    track: &Track,
    position_seconds: f64,
    name: Option<&str>,
) -> Result<burrata_store::storage::bookmarks::TrackBookmark, String> {
    let key = burrata_providers::playing_track_detections::track_bookmark_source_key(store, track)?;
    let recording_id = (!track.id.is_empty()).then(|| track.id.as_str());
    store.create_track_bookmark(&key, recording_id, track, position_seconds, name)
}

/// The key of a track's beat correction, and whether other devices of the owner
/// can use it: only when it names the very same audio there.
pub fn beat_correction_audio(store: &Store, track: &Track) -> Result<(String, bool), String> {
    let exact = burrata_providers::playing_track_detections::saved_track_audio(store, track)
        .is_some_and(|(_, exact)| exact);
    Ok((beat_correction_key(store, track)?, exact))
}

/// The key of a track's beat correction: the audio its beat times count from,
/// so an excerpt of a longer source has its own.
pub fn beat_correction_key(store: &Store, track: &Track) -> Result<String, String> {
    let key = burrata_providers::playing_track_detections::track_bookmark_source_key(store, track)?;
    Ok(match &track.playback_range {
        Some(range) => format!("{key}@{}", range.start_time),
        None => key,
    })
}

/// Adds tracks to the end of a playlist, the way the playlist menus do. A
/// synced or protected playlist is edited through its personal copy (`edit`
/// supplies that rule; without it the playlist is edited in place). With
/// `unique` tracks already in the playlist are skipped; otherwise repeats are
/// kept. Returns the id of the playlist that was edited.
pub fn edit_collection_entries(
    store: &Store,
    edit: Option<&dyn crate::PlaylistEditHost>,
    collection_id: &str,
    tracks: &[Track],
    unique: bool,
) -> Result<String, String> {
    let _writer = store.try_library_write()?;
    let target = match edit {
        Some(edit) => edit.ensure_editable_collection(store, collection_id)?,
        None => collection_id.to_owned(),
    };
    // A guest never writes to a song of the host.
    let guest = crate::handlers::GUEST_CATALOG.try_with(|_| ()).is_ok();
    let mut prepared;
    let tracks = if !guest
        && tracks
            .iter()
            .any(|t| t.provenance["freshBroadcast"] == true)
    {
        prepared = tracks.to_vec();
        for track in &mut prepared {
            crate::radio_song::prepare_broadcast(track);
        }
        &prepared[..]
    } else {
        tracks
    };
    if guest {
        record_entry_origin(store, &target, tracks)?;
    }
    if unique {
        if guest {
            store.add_to_collection(&target, tracks)?;
        } else {
            store.add_imports_to_collection(&target, tracks)?;
        }
        burrata_providers::playlist_preferences::resync_favorite_flags_after_collection_change(
            store, &target,
        )?;
    } else if guest {
        store.append_playlist_entries(&target, tracks)?;
    } else {
        store.append_import_entries(&target, tracks)?;
    }
    Ok(target)
}

/// Call before adding tracks to a playlist: notes whether a guest or the host
/// is adding them. A guest's entry never shares the host's copy.
pub(crate) fn record_entry_origin(
    store: &Store,
    collection_id: &str,
    tracks: &[Track],
) -> Result<(), String> {
    let ids: Vec<String> = tracks.iter().map(|track| track.id.clone()).collect();
    if crate::handlers::GUEST_CATALOG.try_with(|_| ()).is_ok() {
        store.mark_guest_playlist_entries(collection_id, &ids)
    } else {
        store.clear_guest_playlist_entries(collection_id, &ids)
    }
}

/// Saves tracks to the library the way the Save buttons do: a radio song is
/// stored as its catalog recording, saved YouTube rows are queued for
/// enrichment and playback sources are prepared in the background. Returns
/// the ids that were saved.
pub async fn save_library_tracks(
    store: &std::sync::Arc<Store>,
    artists: &std::sync::Arc<burrata_providers::artists::ArtistService>,
    acquisition: &std::sync::Arc<AcquisitionManager>,
    connections: &std::sync::Arc<burrata_providers::connections::ConnectionManager>,
    mut tracks: Vec<Track>,
) -> Result<Vec<String>, String> {
    for track in tracks.iter_mut() {
        if let crate::radio_song::Resolution::Resolved(catalog) =
            crate::radio_song::resolve(store, artists, acquisition, connections, track).await
        {
            *track = *catalog;
        }
    }
    let for_store = store.clone();
    let to_save = tracks.clone();
    let saved = tokio::task::spawn_blocking(move || for_store.save_library_tracks(&to_save))
        .await
        .map_err(|error| error.to_string())??;
    for track in tracks
        .iter()
        .filter(|track| burrata_providers::youtube_enrichment::needs_enrichment(track))
    {
        burrata_providers::youtube_enrichment_runner::request(&track.id);
    }
    burrata_providers::source_preparation::schedule(acquisition.clone(), tracks);
    Ok(saved)
}

/// The bookmarks of one track, in position order.
pub fn list_track_bookmarks(
    store: &Store,
    track: &Track,
) -> Result<Vec<burrata_store::storage::bookmarks::TrackBookmark>, String> {
    let key = burrata_providers::playing_track_detections::track_bookmark_source_key(store, track)?;
    store.list_track_bookmarks(&key)
}

/// Renames or annotates a bookmark. A missing name or note keeps the current
/// one; an empty note clears it.
pub fn update_track_bookmark(
    store: &Store,
    id: &str,
    name: Option<String>,
    note: Option<String>,
) -> Result<burrata_store::storage::bookmarks::TrackBookmark, String> {
    let current = store
        .get_track_bookmark(id)?
        .ok_or_else(|| "Bookmark was not found".to_owned())?;
    let next_name = name
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| current.name.clone());
    let next_note = note.unwrap_or_else(|| current.note.clone());
    store.update_track_bookmark(id, &next_name, &next_note)
}

/// Re-queues a failed, cancelled or interrupted download job.
pub async fn retry_download(
    acquisition: &AcquisitionManager,
    store: &Store,
    job_id: &str,
) -> Result<DownloadJob, String> {
    acquisition.retry(job_id, store.settings()?).await
}

/// Tracks of a release from the right provider, saved to the library cache.
/// Matching uses this; it reads the official catalog only.
pub async fn release_tracks(
    store: &Store,
    artists: &ArtistService,
    release: &ArtistReleaseRef,
    artist: Option<&ArtistRef>,
    credentials: &ArtistCredentials,
) -> Result<Vec<Track>, String> {
    tracks_of_release(store, artists, release, artist, credentials, false).await
}

/// The same tracks for showing an album page, where a partial copy may answer.
pub async fn browse_release_tracks(
    store: &Store,
    artists: &ArtistService,
    release: &ArtistReleaseRef,
    artist: Option<&ArtistRef>,
    credentials: &ArtistCredentials,
) -> Result<Vec<Track>, String> {
    tracks_of_release(store, artists, release, artist, credentials, true).await
}

async fn tracks_of_release(
    store: &Store,
    artists: &ArtistService,
    release: &ArtistReleaseRef,
    artist: Option<&ArtistRef>,
    credentials: &ArtistCredentials,
    browse: bool,
) -> Result<Vec<Track>, String> {
    let tracks = if release.release.provider == "bandcamp" {
        burrata_providers::collection_sources::get_bandcamp_release_tracks(
            &release.source_url,
            &release.release.id,
        )
        .await?
    } else if release.release.provider == burrata_providers::archive78::PROVIDER {
        burrata_providers::archive78::record(
            &burrata_providers::archive78::default_fetch(),
            &release.release.id,
        )
        .await?
    } else if browse {
        artists
            .browse_release_tracks(release, artist, credentials)
            .await?
    } else {
        artists
            .get_release_tracks_with_artist_hint(release, artist, credentials)
            .await?
    };
    tracks
        .iter()
        .map(|track| catalog_result(store, track))
        .collect()
}

/// What a playlist reorder did (or, for a dry run, would do).
#[derive(Debug)]
pub struct MoveOutcome {
    /// The playlist that was edited; a protected or synced playlist is edited
    /// through its personal copy, so this can differ from the requested id.
    pub playlist_id: String,
    pub track_id: String,
    pub changed: bool,
    /// Order digest of the playlist before the move.
    pub digest_before: String,
    /// Order digest the playlist has (or, for a dry run, would have) after it.
    pub digest_after: String,
}

/// Stable digest (FNV-1a 64) of a playlist's ordered track ids, including
/// duplicate occurrences. Clients echo it as `expectedDigest` so a positional
/// write is refused unless the playlist is still exactly as they last read it,
/// which makes a retry after a lost response unable to move a different entry.
pub fn playlist_order_digest<'a>(ids: impl IntoIterator<Item = &'a str>) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut count = 0usize;
    for id in ids {
        for byte in id.bytes().chain(std::iter::once(0x1f)) {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        count += 1;
    }
    format!("{count}:{hash:016x}")
}

/// Moves one playlist entry from position `from` to position `to` (0-based).
/// `existing` names the editable personal copy of a synced or protected
/// playlist when one already exists (it never creates one); `resolve` maps the
/// requested playlist to the editable one and may create that copy. A dry run
/// never calls `resolve`. When `expect_track` is given the move is refused
/// unless that track currently sits at `from`. When `expect_digest` is given
/// (see `playlist_order_digest`) the move is refused unless the playlist that
/// would actually be edited (the existing copy, else the playlist itself) is
/// still in the order the client read, which also covers duplicate occurrences
/// of one track that a track guard cannot tell apart. The moved entry keeps its
/// identity, so its note and folder placement travel with it.
#[allow(clippy::too_many_arguments)]
pub fn move_playlist_entry(
    store: &Store,
    collection_id: &str,
    from: usize,
    to: usize,
    expect_track: Option<&str>,
    expect_digest: Option<&str>,
    dry_run: bool,
    existing: impl FnOnce(&Store, &str) -> Result<Option<String>, String>,
    resolve: impl FnOnce(&Store, &str) -> Result<String, String>,
) -> Result<MoveOutcome, String> {
    let _library_write = store.try_library_write()?;
    let editable = existing(store, collection_id)?.unwrap_or_else(|| collection_id.to_owned());
    if let Some(expected) = expect_digest {
        let current = playlist_order_digest(
            store
                .list_tracks("collection", Some(&editable))?
                .iter()
                .map(|track| track.id.as_str()),
        );
        if current != expected {
            return Err(format!(
                "Playlist order changed since it was read (digest {current}, expected {expected}); re-read it before moving"
            ));
        }
    }
    let id = if dry_run {
        editable
    } else {
        resolve(store, collection_id)?
    };
    let mut tracks = store.list_tracks("collection", Some(&id))?;
    if from >= tracks.len() || to >= tracks.len() {
        return Err("Playlist position is out of range".into());
    }
    let track_id = tracks[from].id.clone();
    if let Some(expected) = expect_track {
        if expected != track_id {
            return Err(format!(
                "Position {from} holds a different track than {expected}"
            ));
        }
    }
    let digest_before = playlist_order_digest(tracks.iter().map(|track| track.id.as_str()));
    let track = tracks.remove(from);
    tracks.insert(to, track);
    let digest_after = playlist_order_digest(tracks.iter().map(|track| track.id.as_str()));
    if !dry_run && from != to && !store.move_playlist_occurrence(&id, from, to)? {
        store.replace_playlist_entries(&id, &tracks)?;
    }
    Ok(MoveOutcome {
        playlist_id: id,
        track_id,
        changed: from != to,
        digest_before,
        digest_after,
    })
}

/// The playlist an edit would change: the personal copy when there already is one. A preview never makes one.
fn previewed_collection(store: &Store, collection_id: &str) -> Result<String, String> {
    Ok(
        burrata_engine::playlist_sync::existing_editable_collection(store, collection_id)?
            .unwrap_or_else(|| collection_id.to_owned()),
    )
}

/// A saved online playlist has editable membership and immutable capture snapshots.
/// Continue to use any personal copy already created by an earlier edit.
pub fn remove_in_place(store: &Store, id: &str) -> Result<bool, String> {
    Ok(store.is_captured_playlist(id)?
        && burrata_engine::playlist_sync::existing_editable_collection(store, id)?.is_none())
}

/// Removes tracks from a playlist. Tracks that are not in it are reported as
/// absent rather than failing, so repeating a call is harmless. Returns
/// `{playlistId, removed, absent}`; a dry run changes nothing.
pub fn remove_playlist_entries(
    store: &Store,
    collection_id: &str,
    track_ids: &[String],
    dry_run: bool,
    resolve: impl FnOnce(&Store, &str) -> Result<String, String>,
) -> Result<Value, String> {
    let _library_write = store.try_library_write()?;
    let id = if dry_run || remove_in_place(store, collection_id)? {
        previewed_collection(store, collection_id)?
    } else {
        resolve(store, collection_id)?
    };
    let present: std::collections::HashSet<String> = store
        .list_tracks("collection", Some(&id))?
        .into_iter()
        .map(|track| track.id)
        .collect();
    let mut removed: Vec<String> = Vec::new();
    let mut absent: Vec<String> = Vec::new();
    for track_id in track_ids {
        if removed.contains(track_id) || absent.contains(track_id) {
            continue;
        }
        if present.contains(track_id) {
            removed.push(track_id.clone());
        } else {
            absent.push(track_id.clone());
        }
    }
    if !dry_run && !removed.is_empty() {
        store.remove_from_collection(&id, &removed)?;
        burrata_providers::playlist_preferences::resync_favorite_flags_after_collection_change(
            store, &id,
        )?;
    }
    Ok(json!({"playlistId":id,"removed":removed,"absent":absent}))
}

/// One playlist entry to remove.
pub struct EntryToRemove {
    pub track_id: String,
    /// The `playlistEntryId` of a listed row. It alone decides, wherever the entry is now.
    pub entry_id: Option<String>,
    /// Without an id: the n-th (0-based, in playlist order) copy of the track.
    pub ordinal: Option<usize>,
}

/// Removes specific playlist entries. Other copies of the same track stay.
/// Entries that do not exist are reported as absent. Returns
/// `{playlistId, removed:[{trackId, ordinal, occurrenceId}], absent:[{trackId, ordinal}]}`,
/// with `entryId` for entries named by id.
pub fn remove_playlist_occurrence_entries(
    store: &Store,
    collection_id: &str,
    entries: &[EntryToRemove],
    dry_run: bool,
    resolve: impl FnOnce(
        &Store,
        &str,
    ) -> Result<(String, std::collections::HashMap<String, String>), String>,
) -> Result<Value, String> {
    let _library_write = store.try_library_write()?;
    let (id, copied) = if dry_run || remove_in_place(store, collection_id)? {
        (
            previewed_collection(store, collection_id)?,
            Default::default(),
        )
    } else {
        resolve(store, collection_id)?
    };
    if !dry_run {
        store.ensure_playlist_occurrence_ids(&id)?;
    }
    let occurrences = store.list_playlist_occurrences(&id)?;
    // Only a freshly created copy shares the source order and has an ID map.
    // For an existing copy, return its playlistId so the caller can reselect.
    let can_use_ordinal = id == collection_id || !copied.is_empty();
    let mut removed = Vec::new();
    let mut absent = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (index, entry) in entries.iter().enumerate() {
        let track_id = &entry.track_id;
        let found = match (&entry.entry_id, entry.ordinal) {
            (Some(wanted), _) => occurrences
                .iter()
                .position(|row| &row.occurrence_id == copied.get(wanted).unwrap_or(wanted))
                .filter(|place| &occurrences[*place].listing_id == track_id),
            (None, Some(ordinal)) if can_use_ordinal => occurrences
                .iter()
                .enumerate()
                .filter(|(_, row)| &row.listing_id == track_id)
                .nth(ordinal)
                .map(|(place, _)| place),
            (None, _) => None,
        };
        if !seen.insert((track_id, &entry.entry_id, entry.ordinal)) {
            continue;
        }
        let mut row = json!({"trackId":track_id,"ordinal":entry.ordinal});
        if let Some(wanted) = &entry.entry_id {
            row["entryId"] = json!(wanted);
        }
        match found {
            Some(place) => {
                // Guest replies omit track ids. Refer back to the submitted row.
                if burrata_store::storage::is_guest_call() {
                    row["requestIndex"] = json!(index);
                }
                row["occurrenceId"] = json!(occurrences[place].occurrence_id);
                removed.push(row);
            }
            None => absent.push(row),
        }
    }
    let mut undo = None;
    if !dry_run && !removed.is_empty() {
        let ids: Vec<String> = removed
            .iter()
            .filter_map(|row| row["occurrenceId"].as_str().map(str::to_owned))
            .collect();
        undo = store.remove_occurrences_with_undo(&id, &ids)?.1;
        burrata_providers::playlist_preferences::resync_favorite_flags_after_collection_change(
            store, &id,
        )?;
    }
    let mut result = json!({"playlistId":id,"removed":removed,"absent":absent});
    if let Some(token) = undo {
        result["undoToken"] = json!(token);
    }
    Ok(result)
}

pub(crate) fn undo_playlist_removal(
    store: &Store,
    id: &str,
    tokens: &[String],
) -> Result<usize, String> {
    let _writer = store.try_library_write()?;
    let restored = store.restore_playlist_occurrences(id, tokens)?;
    burrata_providers::playlist_preferences::resync_favorite_flags_after_collection_change(
        store, id,
    )?;
    Ok(restored)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recordings_of_one_name_imported_one_after_the_other_stay_two() {
        let read = |row: &str| {
            let text = format!("artist,title,isrc,duration\nExample,Song,{row}\n");
            burrata_core::imports::parse(&text, "csv").unwrap()
        };
        let (one, two) = ("USABC2400001,180", "USABC2400002,245");
        for unique in [false, true] {
            for order in [[one, two], [two, one]] {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("library.sqlite");
                let open = || burrata_engine::storage_open::open_store(&path).unwrap();
                let store = open();
                let bare = store.save_track(&read(",")[0]).unwrap();
                let list = store.create_collection("Imported").unwrap().id;
                drop(store);
                // Each import and its repetition open the library anew.
                for row in [order[0], order[1], order[0]] {
                    let store = open();
                    let songs = store.name_imported_songs(read(row)).unwrap();
                    edit_collection_entries(&store, None, &list, &songs, unique).unwrap();
                }
                let store = open();
                let members = store.list_tracks("collection", Some(&list)).unwrap();
                let told = members
                    .iter()
                    .map(|track| {
                        let isrc = track.isrc.clone().unwrap_or_default();
                        format!("{isrc},{}", track.duration_seconds.unwrap_or_default())
                    })
                    .collect::<Vec<_>>();
                let expected = if unique {
                    order.to_vec()
                } else {
                    vec![order[0], order[1], order[0]]
                };
                let sorted = |mut rows: Vec<String>| {
                    rows.sort();
                    rows
                };
                let expected = expected.into_iter().map(str::to_owned).collect();
                assert_eq!(sorted(told), sorted(expected), "{unique}");
                // The song known by its names became the first of them.
                let kept = members.iter().find(|track| track.id == bare.id).unwrap();
                assert!(order[0].starts_with(kept.isrc.as_deref().unwrap()));
                let ids = members.iter().map(|track| &track.id);
                assert_eq!(ids.collect::<std::collections::HashSet<_>>().len(), 2);
            }
        }
    }

    #[tokio::test]
    async fn only_guest_catalog_pages_make_a_catalog_row_public() {
        let dir = tempfile::tempdir().unwrap();
        let store = burrata_store::storage::Store::open(
            &dir.path().join("db"),
            std::sync::Arc::new(burrata_store::hooks::NoopStoreHooks),
        )
        .unwrap();
        let row = burrata_core::models::Track {
            id: "catalog:discogs:1:1:1:1:2".into(),
            provider: "catalog".into(),
            provider_id: "discogs:1:1:1:1:2".into(),
            title: "Song".into(),
            artist: "Artist".into(),
            ..Default::default()
        };
        super::catalog_result(&store, &row).unwrap();
        assert!(store.public_catalog_track(&row.id).unwrap().is_none());
        crate::handlers::GUEST_CATALOG
            .scope((), async { super::catalog_result(&store, &row).unwrap() })
            .await;
        assert_eq!(
            store.public_catalog_track(&row.id).unwrap().unwrap().title,
            "Song"
        );
    }

    fn patch_of(value: Value) -> serde_json::Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn settings_patch_validation_matches_the_ui_save_path() {
        let current = Settings::default();
        // Each case is accepted by the UI save validation iff the patch is accepted.
        let cases = [
            (json!({"playbackStartupTimeoutSeconds":20}), true),
            (json!({"playbackStartupTimeoutSeconds":30}), true),
            (json!({"playbackStartupTimeoutSeconds":45}), true),
            (json!({"playbackStartupTimeoutSeconds":25}), false),
            (json!({"playbackStartupTimeoutSeconds":0}), false),
            (json!({"crossfadeSeconds":12}), true),
            (json!({"crossfadeSeconds":13}), false),
            (json!({"crossfadeSeconds":0}), false),
            (json!({"theme":"light"}), true),
            (json!({"theme":"neon"}), false),
            (json!({"preferredStreamingSource":"soundcloud"}), true),
            (json!({"preferredStreamingSource":"soulseek"}), false),
            (json!({"preferredDownloadSource":"slskd"}), true),
            (json!({"preferredDownloadSource":"napster"}), false),
            (json!({"streamingFallbackDelayMs":10000}), true),
            (json!({"streamingFallbackDelayMs":10001}), false),
            (
                json!({"downloadFallbackSources":["youtube","youtube"]}),
                false,
            ),
            (
                json!({"downloadFallbackSources":["youtube","bandcamp"]}),
                true,
            ),
            (json!({"previewDelayMs":5000}), true),
            (json!({"previewDelayMs":5001}), false),
            (json!({"theme":7}), false),
        ];
        for (patch, accepted) in cases {
            let planned = plan_settings_patch(&current, &patch_of(patch.clone()));
            assert_eq!(planned.is_ok(), accepted, "{patch}: {planned:?}");
            if let Ok((next, _)) = planned {
                assert!(validate_settings_for_save(&next).is_ok(), "{patch}");
            }
        }
    }

    #[test]
    fn radio_delay_patch_uses_normalized_value_on_both_hosts() {
        for headless in [false, true] {
            let patch = |seconds| patch_of(json!({"radioBeatDelaySeconds":seconds}));
            let (enabled, _) =
                plan_settings_patch_for(&Settings::default(), &patch(10), headless).unwrap();
            assert_eq!(enabled.radio_beat_delay_seconds, 10);
            let (disabled, changes) =
                plan_settings_patch_for(&enabled, &patch(8), headless).unwrap();
            assert_eq!(disabled.radio_beat_delay_seconds, 0);
            assert_eq!(changes[0].2, json!(0));
        }
    }

    #[test]
    fn settings_patch_reports_only_real_changes() {
        let current = Settings::default();
        let (next, changes) = plan_settings_patch(
            &current,
            &patch_of(json!({"theme":current.theme.clone(),"autoPreview":!current.auto_preview})),
        )
        .unwrap();
        assert_eq!(next.auto_preview, !current.auto_preview);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].0, "autoPreview");
        assert_eq!(changes[0].1, json!(current.auto_preview));
        assert_eq!(changes[0].2, json!(!current.auto_preview));
    }

    #[test]
    fn headless_hosts_can_set_validated_music_and_playlist_folders() {
        let current = Settings::default();
        let dir =
            std::env::temp_dir().join(format!("burrata-headless-dir-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let canonical = std::fs::canonicalize(&dir).unwrap();
        // Desktop hosts keep refusing the key.
        let denied = plan_settings_patch(
            &current,
            &patch_of(json!({"musicDirectory": dir.to_str().unwrap()})),
        )
        .unwrap_err();
        assert!(denied.contains("cannot be changed"), "{denied}");
        let (next, changes) = plan_settings_patch_for(
            &current,
            &patch_of(json!({
                "musicDirectory": dir.to_str().unwrap(),
                "playlistDirectories": [dir.to_str().unwrap()],
            })),
            true,
        )
        .unwrap();
        assert_eq!(next.music_directory, canonical.to_str().unwrap());
        assert_eq!(
            next.playlist_directories,
            vec![canonical.to_str().unwrap().to_owned()]
        );
        assert_eq!(changes.len(), 2);
        // The write probe leaves nothing behind.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        for bad in [
            json!(""),
            json!("relative/music"),
            json!(format!("{}/../x", dir.display())),
            json!(dir.join("missing").to_str().unwrap()),
            json!("/"),
            json!(7),
        ] {
            let error =
                plan_settings_patch_for(&current, &patch_of(json!({"musicDirectory": bad})), true)
                    .unwrap_err();
            assert!(!error.is_empty());
        }
        let file = dir.join("file.txt");
        std::fs::write(&file, b"x").unwrap();
        assert!(validate_headless_directory(file.to_str().unwrap(), true)
            .unwrap_err()
            .contains("not a folder"));
        // Tool locations stay denied even on a headless host.
        let tool =
            plan_settings_patch_for(&current, &patch_of(json!({"ytDlpPath":"/bin/x"})), true)
                .unwrap_err();
        assert!(tool.contains("cannot be changed"), "{tool}");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn settings_patch_rejects_unknown_and_path_keys_listing_the_allowed_ones() {
        let current = Settings::default();
        let unknown =
            plan_settings_patch(&current, &patch_of(json!({"themee":"dark"}))).unwrap_err();
        assert!(unknown.contains("'themee'") && unknown.contains("Allowed keys:"));
        assert!(unknown.contains("theme") && unknown.contains("crossfadeSeconds"));
        for key in SETTINGS_PATCH_DENIED {
            let error = plan_settings_patch(&current, &patch_of(json!({ *key: "x" }))).unwrap_err();
            assert!(error.contains("cannot be changed"), "{key}: {error}");
            assert!(!patchable_settings_keys().iter().any(|k| k == key));
        }
        assert!(plan_settings_patch(&current, &patch_of(json!({}))).is_err());
    }

    #[test]
    fn playback_mode_is_recorded_as_a_manual_field() {
        let track = with_playback_mode(Track::default(), "lookup");
        assert_eq!(track.provenance["playbackMode"], "lookup");
        assert_eq!(track.provenance["manualFields"]["playbackMode"], true);
    }

    #[test]
    fn playback_mode_keeps_existing_provenance() {
        let mut track = Track::default();
        track.provenance = json!({"source":"import","manualFields":{"title":true}});
        let track = with_playback_mode(track, "source");
        assert_eq!(track.provenance["source"], "import");
        assert_eq!(track.provenance["manualFields"]["title"], true);
        assert_eq!(track.provenance["playbackMode"], "source");
    }

    fn test_store() -> (Store, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("burrata-shared-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::open(
            &dir.join("library.sqlite"),
            std::sync::Arc::new(burrata_store::hooks::NoopStoreHooks),
        )
        .unwrap();
        (store, dir)
    }

    fn playlist_of(store: &Store, names: &[&str]) -> String {
        let playlist = store.create_collection("Test").unwrap();
        let tracks: Vec<Track> = names
            .iter()
            .map(|name| {
                store
                    .cache_track(&Track {
                        id: format!("catalog:{name}"),
                        provider: "catalog".into(),
                        provider_id: (*name).into(),
                        artist: "Artist".into(),
                        title: (*name).into(),
                        ..Track::default()
                    })
                    .unwrap()
            })
            .collect();
        store
            .append_playlist_entries(&playlist.id, &tracks)
            .unwrap();
        playlist.id
    }

    fn order(store: &Store, id: &str) -> Vec<String> {
        store
            .list_tracks("collection", Some(id))
            .unwrap()
            .into_iter()
            .map(|track| track.title)
            .collect()
    }

    fn same(_: &Store, id: &str) -> Result<String, String> {
        Ok(id.to_owned())
    }

    fn no_copy(_: &Store, _: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    fn cached(store: &Store, name: &str) -> Track {
        store
            .cache_track(&Track {
                id: format!("catalog:{name}"),
                provider: "catalog".into(),
                provider_id: name.into(),
                artist: "Artist".into(),
                title: name.into(),
                ..Track::default()
            })
            .unwrap()
    }

    #[test]
    fn moving_a_duplicate_keeps_its_own_occurrence_and_note() {
        let (store, dir) = test_store();
        let playlist = store.create_collection("Dups").unwrap();
        let (a, b) = (cached(&store, "a"), cached(&store, "b"));
        store
            .replace_playlist_entries(&playlist.id, &[a.clone(), b.clone(), b])
            .unwrap();
        let before = store.list_playlist_occurrences(&playlist.id).unwrap();
        let last = before[2].occurrence_id.clone();
        move_playlist_entry(&store, &playlist.id, 2, 0, None, None, false, no_copy, same).unwrap();
        let after = store.list_playlist_occurrences(&playlist.id).unwrap();
        assert_eq!(
            after[0].occurrence_id, last,
            "the moved entry keeps its identity"
        );
        assert_eq!(after[1].occurrence_id, before[0].occurrence_id);
        assert_eq!(after[2].occurrence_id, before[1].occurrence_id);
        assert_eq!(order(&store, &playlist.id), ["b", "a", "b"]);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_digest_is_checked_against_the_existing_personal_copy() {
        let (store, dir) = test_store();
        let original = playlist_of(&store, &["a", "b", "c"]);
        let copy = playlist_of(&store, &["a", "b", "c"]);
        let digest = playlist_order_digest(["catalog:a", "catalog:b", "catalog:c"]);
        let existing = |_: &Store, _: &str| Ok(Some(copy.clone()));
        let resolve = |_: &Store, _: &str| Ok(copy.clone());
        let first = move_playlist_entry(
            &store,
            &original,
            2,
            0,
            None,
            Some(&digest),
            false,
            existing,
            resolve,
        )
        .unwrap();
        assert_eq!(first.playlist_id, copy);
        assert_eq!(order(&store, &copy), ["c", "a", "b"]);
        // The lost-response retry names the original but must be checked against the copy.
        let existing = |_: &Store, _: &str| Ok(Some(copy.clone()));
        let resolve = |_: &Store, _: &str| Ok(copy.clone());
        let again = move_playlist_entry(
            &store,
            &original,
            2,
            0,
            None,
            Some(&digest),
            false,
            existing,
            resolve,
        );
        assert!(again.unwrap_err().contains("order changed"));
        assert_eq!(order(&store, &copy), ["c", "a", "b"]);
        assert_eq!(order(&store, &original), ["a", "b", "c"]);
        // A dry run previews the copy's order, not the original's.
        let existing = |_: &Store, _: &str| Ok(Some(copy.clone()));
        let plan =
            move_playlist_entry(&store, &original, 0, 2, None, None, true, existing, same).unwrap();
        assert_eq!(plan.playlist_id, copy);
        assert_eq!(
            plan.digest_before,
            playlist_order_digest(["catalog:c", "catalog:a", "catalog:b"])
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn moving_an_entry_reorders_and_a_dry_run_changes_nothing() {
        let (store, dir) = test_store();
        let id = playlist_of(&store, &["a", "b", "c", "d"]);
        let plan = move_playlist_entry(&store, &id, 3, 1, None, None, true, no_copy, same).unwrap();
        assert!(plan.changed);
        assert_eq!(order(&store, &id), ["a", "b", "c", "d"]);
        let done = move_playlist_entry(
            &store,
            &id,
            3,
            1,
            Some("catalog:d"),
            None,
            false,
            no_copy,
            same,
        )
        .unwrap();
        assert_eq!(done.playlist_id, id);
        assert_eq!(order(&store, &id), ["a", "d", "b", "c"]);
        // A retry with the track guard is refused instead of moving another entry.
        assert!(move_playlist_entry(
            &store,
            &id,
            3,
            1,
            Some("catalog:d"),
            None,
            false,
            no_copy,
            same
        )
        .is_err());
        assert_eq!(order(&store, &id), ["a", "d", "b", "c"]);
        assert!(
            move_playlist_entry(&store, &id, 0, 9, None, None, false, no_copy, same)
                .unwrap_err()
                .contains("out of range")
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn digest_guard_refuses_a_replayed_positional_move_even_with_duplicates() {
        let (store, dir) = test_store();
        // Duplicate occurrences: a track guard cannot tell [A,B,B] moves apart.
        let id = playlist_of(&store, &["a", "b", "c"]);
        let plan = move_playlist_entry(&store, &id, 2, 0, None, None, true, no_copy, same).unwrap();
        assert_eq!(order(&store, &id), ["a", "b", "c"]);
        assert_ne!(plan.digest_before, plan.digest_after);
        let done = move_playlist_entry(
            &store,
            &id,
            2,
            0,
            None,
            Some(&plan.digest_before),
            false,
            no_copy,
            same,
        )
        .unwrap();
        assert_eq!(done.digest_after, plan.digest_after);
        assert_eq!(order(&store, &id), ["c", "a", "b"]);
        // Lost response, same request again: refused, order unchanged.
        let again = move_playlist_entry(
            &store,
            &id,
            2,
            0,
            None,
            Some(&plan.digest_before),
            false,
            no_copy,
            same,
        );
        assert!(again.unwrap_err().contains("order changed"));
        assert_eq!(order(&store, &id), ["c", "a", "b"]);
        // Stale dry run is refused too; matching digest after readback passes.
        let current = playlist_order_digest(
            store
                .list_tracks("collection", Some(&id))
                .unwrap()
                .iter()
                .map(|t| t.id.as_str()),
        );
        assert_eq!(current, plan.digest_after);
        assert!(playlist_order_digest(["x", "x", "y"]) != playlist_order_digest(["x", "y", "x"]));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn removing_entries_is_repeatable_and_reports_absent_tracks() {
        let (store, dir) = test_store();
        let id = playlist_of(&store, &["a", "b", "c"]);
        let ids = vec!["catalog:b".to_string(), "catalog:zzz".to_string()];
        let plan = remove_playlist_entries(&store, &id, &ids, true, same).unwrap();
        assert_eq!(plan["removed"], json!(["catalog:b"]));
        assert_eq!(order(&store, &id), ["a", "b", "c"]);
        let done = remove_playlist_entries(&store, &id, &ids, false, same).unwrap();
        assert_eq!(done["removed"], json!(["catalog:b"]));
        assert_eq!(done["absent"], json!(["catalog:zzz"]));
        assert_eq!(order(&store, &id), ["a", "c"]);
        let again = remove_playlist_entries(&store, &id, &ids, false, same).unwrap();
        assert_eq!(again["removed"], json!([]));
        assert_eq!(order(&store, &id), ["a", "c"]);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_removal_preview_reads_the_personal_copy_the_removal_would_change() {
        let (store, dir) = test_store();
        let original = playlist_of(&store, &["a", "b"]);
        let copy = playlist_of(&store, &["a"]);
        store
            .set_json_preference(
                "playlistSync.v1",
                &json!({"sources":{},"protectedCopies":{original.clone():copy.clone()}}),
            )
            .unwrap();
        let ids = ["catalog:a".to_string(), "catalog:b".to_string()];
        let to_copy = |_: &Store, _: &str| Ok(copy.clone());
        let plan = remove_playlist_entries(&store, &original, &ids, true, to_copy).unwrap();
        assert_eq!(plan["absent"], json!(["catalog:b"]));
        let done = remove_playlist_entries(&store, &original, &ids, false, to_copy).unwrap();
        assert_eq!(plan, done);
        let entry = [entry("b", 0)];
        let plan =
            remove_playlist_occurrence_entries(&store, &original, &entry, true, editable).unwrap();
        assert_eq!(plan["playlistId"], json!(copy));
        assert_eq!(plan["removed"], json!([]));
        std::fs::remove_dir_all(dir).ok();
    }

    fn entry(track: &str, ordinal: usize) -> EntryToRemove {
        EntryToRemove {
            track_id: format!("catalog:{track}"),
            entry_id: None,
            ordinal: Some(ordinal),
        }
    }

    fn editable(
        store: &Store,
        id: &str,
    ) -> Result<(String, std::collections::HashMap<String, String>), String> {
        burrata_engine::playlist_sync::editable_collection_entries(store, id)
    }

    fn protect(store: &Store, id: &str) {
        store
            .set_json_preference(
                "playlistSync.v1",
                &json!({"sources":{"fixture":{"collectionId":id,"snapshots":[]}}}),
            )
            .unwrap();
    }

    #[test]
    fn original_ids_and_ordinals_cannot_remove_reordered_duplicates_from_an_existing_copy() {
        let (store, dir) = test_store();
        let original = playlist_of(&store, &["a", "a", "b"]);
        protect(&store, &original);
        let source = store.list_playlist_occurrences(&original).unwrap();
        let (copy, map) = editable(&store, &original).unwrap();
        assert_eq!(map.len(), 3);
        let tracks = store.list_tracks("collection", Some(&copy)).unwrap();
        store
            .replace_playlist_entries_with_portable_sections(
                &copy,
                &tracks,
                &[burrata_core::portable_playlist::NamedItem {
                    id: "s1".into(),
                    name: "Intro".into(),
                    ..Default::default()
                }],
                &[Some("s1".into()), None, None],
            )
            .unwrap();
        let keys = [0, 1].map(|i| format!("{copy}/{}", map[&source[i].occurrence_id]));
        for (key, body) in keys.iter().zip(["first", "second"]) {
            store
                .set_note("playlist_entry", key, "A", body, None)
                .unwrap();
        }
        store.move_playlist_occurrence(&copy, 0, 1).unwrap();
        let before = store.list_playlist_occurrences(&copy).unwrap();
        assert_eq!(before[0].occurrence_id, map[&source[1].occurrence_id]);
        let layout = store.playlist_contents(&copy).unwrap();
        assert!(layout.iter().any(|line| line.starts_with("entry 1 ")));
        let entries = [0, 1].map(|i| EntryToRemove {
            entry_id: Some(source[i].occurrence_id.clone()),
            ..entry("a", i)
        });
        let ordinals = [entry("a", 0), entry("a", 1)];
        drop(store);
        for (request, dry_run) in [
            (&entries[..1], false),
            (&entries[..], false),
            (&ordinals[..1], true),
            (&ordinals[..1], false),
            (&ordinals[..1], false),
            (&ordinals[..], false),
            (&ordinals[..], false),
        ] {
            let store = Store::open(
                &dir.join("library.sqlite"),
                std::sync::Arc::new(burrata_store::hooks::NoopStoreHooks),
            )
            .unwrap();
            let result =
                remove_playlist_occurrence_entries(&store, &original, request, dry_run, editable)
                    .unwrap();
            assert_eq!(result["playlistId"], copy);
            assert_eq!(result["removed"], json!([]));
            assert_eq!(result["absent"].as_array().unwrap().len(), request.len());
            assert_eq!(store.list_playlist_occurrences(&copy).unwrap(), before);
            assert_eq!(store.playlist_contents(&copy).unwrap(), layout);
            for (key, body) in keys.iter().zip(["first", "second"]) {
                assert_eq!(
                    store.get_note("playlist_entry", key).unwrap().unwrap().body,
                    body
                );
            }
        }
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn ordinals_work_when_creating_a_copy_and_when_addressing_it_directly() {
        let (store, dir) = test_store();
        let original = playlist_of(&store, &["a", "b", "a"]);
        protect(&store, &original);
        let remove_first = |id: &str| {
            remove_playlist_occurrence_entries(&store, id, &[entry("a", 0)], false, editable)
                .unwrap()
        };
        let result = remove_first(&original);
        let copy = result["playlistId"].as_str().unwrap();
        assert_ne!(copy, original);
        assert_eq!(order(&store, copy), ["b", "a"]);
        assert_eq!(remove_first(&original)["removed"], json!([]));
        assert_eq!(order(&store, copy), ["b", "a"]);
        remove_first(copy);
        assert_eq!(order(&store, copy), ["b"]);
        assert_eq!(order(&store, &original), ["a", "b", "a"]);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn page_and_prefix_keep_their_ids_across_a_boundary_insertion() {
        let (store, dir) = test_store();
        let id = playlist_of(&store, &["a", "b", "a"]);
        let read = |offset, hydrate| {
            store
                .track_page_rows_filtered(
                    "collection",
                    Some(&id),
                    2,
                    offset,
                    None,
                    Some("sourceOrder"),
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    false,
                    hydrate,
                    false,
                    false,
                    None,
                )
                .unwrap()
                .0
        };
        let first = read(0, true);
        let last = read(2, false);
        let key = format!("{id}/{}", first[0].playlist_entry_id.as_ref().unwrap());
        store
            .set_note("playlist_entry", &key, "A", "keep", None)
            .unwrap();
        store
            .append_playlist_entries(&id, &[cached(&store, "a")])
            .unwrap();
        store.move_playlist_occurrence(&id, 3, 0).unwrap();
        let next = read(2, true);
        assert_eq!(first[1].playlist_entry_id, next[0].playlist_entry_id);
        assert_eq!(last[0].playlist_entry_id, next[1].playlist_entry_id);
        let before = store.list_playlist_occurrences(&id).unwrap();
        let batch = [&first[1], &last[0]].map(|row| EntryToRemove {
            track_id: row.listing_id.clone(),
            entry_id: row.playlist_entry_id.clone(),
            ordinal: None,
        });
        let result =
            remove_playlist_occurrence_entries(&store, &id, &batch, false, editable).unwrap();
        assert_eq!(result["removed"].as_array().unwrap().len(), 2);
        assert_eq!(store.list_playlist_occurrences(&id).unwrap(), before[..2]);
        assert_eq!(
            store
                .get_note("playlist_entry", &key)
                .unwrap()
                .unwrap()
                .body,
            "keep"
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn an_entry_named_by_id_is_removed_wherever_it_is_now() {
        let (store, dir) = test_store();
        let id = playlist_of(&store, &["a", "b", "a"]);
        let read = |hydrate| {
            store
                .track_page_rows_filtered(
                    "collection",
                    Some(&id),
                    3,
                    0,
                    None,
                    Some("sourceOrder"),
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    false,
                    hydrate,
                    false,
                    false,
                    None,
                )
                .unwrap()
                .0
        };
        let page = read(true);
        let prefix = read(false);
        let ids = [0, 2].map(|i| page[i].playlist_entry_id.clone().unwrap());
        assert_eq!(prefix[2].playlist_entry_id.as_ref(), Some(&ids[1]));
        assert_ne!(ids[0], ids[1]);
        // Another copy of the song now stands where the wanted one was.
        store.move_playlist_occurrence(&id, 0, 2).unwrap();
        let named = |track: &str, entry_id: &str| EntryToRemove {
            track_id: format!("catalog:{track}"),
            entry_id: Some(entry_id.to_owned()),
            ordinal: Some(0),
        };
        let wrong = [named("b", &ids[0]), named("a", "unknown")];
        let none =
            remove_playlist_occurrence_entries(&store, &id, &wrong, false, editable).unwrap();
        assert_eq!(none["removed"], json!([]));
        let wanted = [named("a", &ids[0])];
        for removed in [1, 0] {
            let done =
                remove_playlist_occurrence_entries(&store, &id, &wanted, false, editable).unwrap();
            assert_eq!(done["removed"].as_array().unwrap().len(), removed);
            let left = store.list_playlist_occurrences(&id).unwrap();
            assert_eq!(left.len(), 2);
            assert!(left.iter().any(|row| row.occurrence_id == ids[1]));
        }
        // An edit that first makes a personal copy finds the entry at the same place.
        protect(&store, &id);
        let last = [named("a", &ids[1])];
        let done = remove_playlist_occurrence_entries(&store, &id, &last, false, editable).unwrap();
        let copy = done["playlistId"].as_str().unwrap().to_owned();
        assert_ne!(id, copy);
        assert_eq!(order(&store, &copy), ["b"]);
        assert_eq!(order(&store, &id), ["b", "a"]);
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn guest_undo_uses_the_same_annotated_batches_and_checks_access_at_commit() {
        use burrata_store::storage::{GuestSearchScope, GUEST_CALLER};
        let dir = tempfile::tempdir().unwrap();
        let store =
            burrata_engine::storage_open::open_store(&dir.path().join("library.sqlite")).unwrap();
        let id = playlist_of(&store, &["a", "b", "a"]);
        let before = store.list_playlist_occurrences(&id).unwrap();
        let input = serde_json::from_value(json!({
            "name":"Imported","sections":[],"entries":[{"note":"first"},{},{"note":"second"}]
        }))
        .unwrap();
        burrata_engine::playlist_hierarchy::import_portable_metadata(&store, &id, &input).unwrap();
        let hierarchy = burrata_engine::playlist_hierarchy::load(&store).unwrap();
        let guest = |name: &str, removal_token: Option<String>, allowed: bool| GuestSearchScope {
            device_id: name.into(),
            removal_token,
            removal_access: Some(std::sync::Arc::new(|| true)),
            removal_commit: Some(std::sync::Arc::new(move |tx| {
                if !allowed {
                    return Err("revoked".into());
                }
                tx.commit().map_err(|e| e.to_string())
            })),
            ..Default::default()
        };
        let remove =
            || remove_playlist_occurrence_entries(&store, &id, &[entry("a", 0)], false, editable);
        assert!(GUEST_CALLER
            .scope(guest("one", None, false), async { remove() })
            .await
            .is_err());
        assert_eq!(store.list_playlist_occurrences(&id).unwrap(), before);
        let first = GUEST_CALLER
            .scope(guest("one", None, true), async { remove() })
            .await
            .unwrap();
        let token = first["undoToken"].as_str().unwrap().to_owned();
        let second = GUEST_CALLER
            .scope(guest("one", Some(token.clone()), true), async { remove() })
            .await
            .unwrap();
        assert_eq!(order(&store, &id), ["b"]);
        for scope in [
            guest("two", None, true),
            guest("one", Some(token), true),
            guest("one", None, false),
        ] {
            assert!(GUEST_CALLER
                .scope(scope, async { store.undo_guest_removal(&id, false) })
                .await
                .is_err());
            assert_eq!(order(&store, &id), ["b"]);
        }
        store.undo_guest_removal(&id, true).unwrap();
        assert_eq!(order(&store, &id), ["b"]);
        GUEST_CALLER
            .scope(
                guest(
                    "one",
                    Some(second["undoToken"].as_str().unwrap().into()),
                    true,
                ),
                async { store.undo_guest_removal(&id, false) },
            )
            .await
            .unwrap();
        assert_eq!(store.list_playlist_occurrences(&id).unwrap(), before);
        assert_eq!(
            burrata_engine::playlist_hierarchy::load(&store).unwrap(),
            hierarchy
        );
        assert!(store.guest_removal_playlist().is_none());

        protect(&store, &id);
        let count = store.list_collections().unwrap().len();
        assert!(GUEST_CALLER
            .scope(guest("one", None, true), async { remove() })
            .await
            .is_err());
        assert_eq!(store.list_collections().unwrap().len(), count);
        assert_eq!(store.list_playlist_occurrences(&id).unwrap(), before);
    }

    #[test]
    fn undo_restores_annotated_duplicates_atomically_and_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.sqlite");
        let open = || burrata_engine::storage_open::open_store(&path).unwrap();
        let store = open();
        let id = playlist_of(&store, &["a", "b", "a"]);
        let before = store.list_playlist_occurrences(&id).unwrap();
        let input = serde_json::from_value(json!({
            "name":"Imported",
            "sections":[{"id":"s1","name":"First"},{"id":"s2","name":"Second"}],
            "entries":[
                {"sectionId":"s1","note":"first","cuePoints":[1.25],"playbackRange":{"startSeconds":1.0,"endSeconds":4.0}},
                {},
                {"sectionId":"s2","note":"second","cuePoints":[5.25],"playbackRange":{"startSeconds":5.0,"endSeconds":8.0}}
            ]
        })).unwrap();
        burrata_engine::playlist_hierarchy::import_portable_metadata(&store, &id, &input).unwrap();
        let hierarchy = burrata_engine::playlist_hierarchy::load(&store).unwrap();
        let remove = |ordinal| {
            let result = remove_playlist_occurrence_entries(
                &store,
                &id,
                &[entry("a", ordinal)],
                false,
                editable,
            )
            .unwrap();
            result["undoToken"].as_str().unwrap().to_owned()
        };
        let first = remove(0);
        let second = remove(0);
        assert!(undo_playlist_removal(&store, &id, &[first.clone()]).is_err());
        assert!(undo_playlist_removal(&store, &id, &["invalid".into(), second.clone()]).is_err());
        assert_eq!(order(&store, &id), ["b"]);
        let tokens = [first, second];
        assert_eq!(undo_playlist_removal(&store, &id, &tokens).unwrap(), 2);
        assert!(undo_playlist_removal(&store, &id, &tokens).is_err());
        drop(store);
        let store = open();
        assert_eq!(store.list_playlist_occurrences(&id).unwrap(), before);
        assert_eq!(
            burrata_engine::playlist_hierarchy::load(&store).unwrap(),
            hierarchy
        );
    }

    #[test]
    fn removing_one_entry_keeps_other_copies_and_is_repeatable() {
        let (store, dir) = test_store();
        let id = playlist_of(&store, &["a", "b", "a"]);
        let plan = remove_playlist_occurrence_entries(
            &store,
            &id,
            &[entry("a", 1), entry("a", 2)],
            true,
            editable,
        )
        .unwrap();
        assert_eq!(plan["removed"].as_array().unwrap().len(), 1);
        assert_eq!(plan["absent"], json!([{"trackId":"catalog:a","ordinal":2}]));
        assert_eq!(order(&store, &id), ["a", "b", "a"]);
        let done =
            remove_playlist_occurrence_entries(&store, &id, &[entry("a", 1)], false, editable)
                .unwrap();
        assert_eq!(done["removed"].as_array().unwrap().len(), 1);
        assert_eq!(order(&store, &id), ["a", "b"]);
        let again =
            remove_playlist_occurrence_entries(&store, &id, &[entry("a", 1)], false, editable)
                .unwrap();
        assert_eq!(again["removed"], json!([]));
        assert_eq!(order(&store, &id), ["a", "b"]);
        std::fs::remove_dir_all(dir).ok();
    }
}

/// The saved playlist folder/section hierarchy (the app's
/// `playlist_hierarchy::load` delegates here).
pub fn load_playlist_hierarchy(
    store: &burrata_store::storage::Store,
) -> Result<burrata_core::playlist_hierarchy::PlaylistHierarchy, String> {
    burrata_engine::playlist_hierarchy::load(store)
}

/// Settings keys the registry never lets a patch touch: host paths and
/// executable locations (the Tauri UI changes these through native pickers and
/// its asset-scope handling) and an internal notice flag.
pub const SETTINGS_PATCH_DENIED: &[&str] = &[
    "musicDirectory",
    "playlistDirectories",
    "djXmlTargetMusicRoot",
    "ytDlpPath",
    "ffmpegPath",
    "ffprobePath",
    "jsRuntimePath",
    "flexibleMatchingNoticePending",
];

/// The exact validation the Settings UI save path (`save_settings`) runs on a
/// complete settings value, minus the music-directory handling that needs the
/// desktop asset scope.
pub fn validate_settings_for_save(settings: &Settings) -> Result<(), String> {
    settings.validate_playback_startup_timeout()?;
    settings.validate_download_clear_finished_days()?;
    settings.validate_playback_preferences()?;
    if !matches!(settings.theme.as_str(), "dark" | "light" | "system") {
        return Err("Invalid theme".into());
    }
    if !matches!(
        settings.preferred_streaming_source.as_str(),
        "youtube" | "soundcloud" | "monochrome"
    ) {
        return Err("Choose Monochrome, YouTube or SoundCloud as the streaming source".into());
    }
    if !burrata_providers::source_fallback::DOWNLOAD_SOURCE_PROVIDERS
        .contains(&settings.preferred_download_source.as_str())
    {
        return Err(
            "Choose YouTube, SoundCloud, Soulseek, Monochrome or Bandcamp as the download source"
                .into(),
        );
    }
    burrata_providers::source_fallback::validate(settings)?;
    if settings.playlist_directories.len() > 32
        || settings
            .playlist_directories
            .iter()
            .any(|root| !std::path::Path::new(root).is_absolute())
    {
        return Err("Playlist folders must be absolute paths (at most 32 folders)".into());
    }
    if settings.preview_delay_ms > 5000 {
        return Err("Preview delay must be at most 5000 ms".into());
    }
    Ok(())
}

/// The host-path settings a headless host (no desktop window, so no native
/// folder picker) lets `update_settings` change, with validation. Tool
/// locations and the DJ export root stay in [`SETTINGS_PATCH_DENIED`].
pub const HEADLESS_PATH_KEYS: &[&str] = &["musicDirectory", "playlistDirectories"];

/// Validates a folder the headless host will write to or read from: an
/// absolute path without `..`, not the filesystem root, an existing folder
/// that the daemon can create files in (probed with a throwaway file), and not
/// a symlink to somewhere else than what is reported. Returns the canonical
/// path.
pub fn validate_headless_directory(raw: &str, must_write: bool) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("The folder path is empty".into());
    }
    if trimmed.contains('\0') {
        return Err("The folder path contains an invalid character".into());
    }
    let path = std::path::Path::new(trimmed);
    if !path.is_absolute() {
        return Err(format!("'{trimmed}' must be an absolute path"));
    }
    if path
        .components()
        .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return Err("The folder path must not contain '..'".into());
    }
    let canonical = std::fs::canonicalize(path)
        .map_err(|error| format!("'{trimmed}' cannot be used: {error}"))?;
    if canonical.parent().is_none() {
        return Err("Choose a folder, not the filesystem root".into());
    }
    if !canonical.is_dir() {
        return Err(format!("'{trimmed}' is not a folder"));
    }
    if must_write {
        let probe = canonical.join(format!(
            ".burrata-write-check-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::File::create(&probe)
            .map_err(|error| format!("'{trimmed}' is not writable by the daemon: {error}"))?;
        let _ = std::fs::remove_file(&probe);
    }
    canonical
        .to_str()
        .map(str::to_owned)
        .ok_or_else(|| "The folder path is not valid UTF-8".into())
}

/// Keys `update_settings` also accepts that are not fields of `Settings`: the
/// Settings UI saves these through their own commands (radio, history,
/// loudness, playlist shortcuts, favorites playlist, auto-tagger). Shortcut
/// slots are 1 to 9.
pub const PREFERENCE_PATCH_KEYS: &[&str] = &[
    "autotagEnabled",
    "autotagShazamFallback",
    "favoritesPlaylistId",
    "includeRadioSongsInHistory",
    "loudness",
    "playlistShortcutBindings",
    "playlistShortcuts",
    "radioRecognitionEnabled",
];

/// Splits an `update_settings` patch into the `Settings` fields and the
/// preference keys of [`PREFERENCE_PATCH_KEYS`].
pub fn split_preference_patch(
    patch: &serde_json::Map<String, Value>,
) -> (
    serde_json::Map<String, Value>,
    serde_json::Map<String, Value>,
) {
    let mut settings = serde_json::Map::new();
    let mut preferences = serde_json::Map::new();
    for (key, value) in patch {
        if PREFERENCE_PATCH_KEYS.contains(&key.as_str()) {
            preferences.insert(key.clone(), value.clone());
        } else {
            settings.insert(key.clone(), value.clone());
        }
    }
    (settings, preferences)
}

/// Keys `update_settings` accepts, sorted.
pub fn patchable_settings_keys() -> Vec<String> {
    patchable_settings_keys_for(false)
}

/// As [`patchable_settings_keys`]; `headless_paths` adds [`HEADLESS_PATH_KEYS`].
pub fn patchable_settings_keys_for(headless_paths: bool) -> Vec<String> {
    let mut keys: Vec<String> = serde_json::to_value(Settings::default())
        .ok()
        .and_then(|value| value.as_object().map(|o| o.keys().cloned().collect()))
        .unwrap_or_default();
    keys.retain(|key| {
        !SETTINGS_PATCH_DENIED.contains(&key.as_str())
            || (headless_paths && HEADLESS_PATH_KEYS.contains(&key.as_str()))
    });
    keys.extend(PREFERENCE_PATCH_KEYS.iter().map(|key| (*key).to_owned()));
    keys.sort();
    keys
}

/// Applies a partial patch to `current` and validates the result like the UI
/// save. Returns the new settings and the changed keys as `(key, from, to)`.
pub fn plan_settings_patch(
    current: &Settings,
    patch: &serde_json::Map<String, Value>,
) -> Result<(Settings, Vec<(String, Value, Value)>), String> {
    plan_settings_patch_for(current, patch, false)
}

/// As [`plan_settings_patch`]. With `headless_paths` (a host without a
/// desktop window) `musicDirectory` and `playlistDirectories` can be set too,
/// after [`validate_headless_directory`]; the paths are stored canonical.
pub fn plan_settings_patch_for(
    current: &Settings,
    patch: &serde_json::Map<String, Value>,
    headless_paths: bool,
) -> Result<(Settings, Vec<(String, Value, Value)>), String> {
    let allowed = patchable_settings_keys_for(headless_paths);
    if patch.is_empty() {
        return Err(format!(
            "settings must contain at least one key. Allowed keys: {}",
            allowed.join(", ")
        ));
    }
    for key in patch.keys() {
        if !allowed.contains(key) {
            let why = if SETTINGS_PATCH_DENIED.contains(&key.as_str()) {
                if HEADLESS_PATH_KEYS.contains(&key.as_str()) {
                    "cannot be changed through automation on this host (it is set in the app)"
                } else {
                    "cannot be changed through automation (tool locations are set in the app)"
                }
            } else {
                "is not a setting"
            };
            return Err(format!(
                "'{key}' {why}. Allowed keys: {}",
                allowed.join(", ")
            ));
        }
    }
    let before = serde_json::to_value(current).map_err(|e| e.to_string())?;
    let mut after = before.clone();
    for (key, value) in patch {
        after[key] = value.clone();
    }
    if headless_paths {
        if let Some(value) = patch.get("musicDirectory") {
            let text = value
                .as_str()
                .ok_or("musicDirectory must be a folder path (text)")?;
            after["musicDirectory"] = Value::String(validate_headless_directory(text, true)?);
        }
        if let Some(value) = patch.get("playlistDirectories") {
            let list = value
                .as_array()
                .ok_or("playlistDirectories must be a list of folder paths")?;
            if list.len() > 32 {
                return Err("Playlist folders must be absolute paths (at most 32 folders)".into());
            }
            let mut folders = Vec::new();
            for item in list {
                let text = item
                    .as_str()
                    .ok_or("playlistDirectories must be a list of folder paths")?;
                folders.push(Value::String(validate_headless_directory(text, false)?));
            }
            after["playlistDirectories"] = Value::Array(folders);
        }
    }
    let next = Settings::from_persisted_value(after.clone())
        .map_err(|error| format!("Invalid setting value: {error}"))?;
    validate_settings_for_save(&next)?;
    // Compare normalised values so migrations (artistAlbum -> lidarrJellyfin)
    // and numeric forms do not report phantom changes.
    let normalized = serde_json::to_value(&next).map_err(|e| e.to_string())?;
    let changes = patch
        .keys()
        .filter(|key| before[key.as_str()] != normalized[key.as_str()])
        .map(|key| {
            (
                key.clone(),
                before[key.as_str()].clone(),
                normalized[key.as_str()].clone(),
            )
        })
        .collect();
    Ok((next, changes))
}
