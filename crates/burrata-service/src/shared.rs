//! Typed service functions shared by the registry handlers and the Tauri
//! commands that have the same semantics. Each Tauri command stays a thin
//! wrapper (name, arguments and return value unchanged) over the function the
//! registry handler also calls, so the two surfaces cannot drift apart.

use burrata_core::models::{Candidate, DownloadJob, Track};
use burrata_providers::{
    acquisition::{AcquisitionManager, YtDlpMixSource},
    artists::{ArtistCredentials, ArtistRef, ArtistReleaseRef, ArtistService},
    playback_diagnostics::{self, DiagnosticsStatus},
    radio::{start_song_radio, SongRadioResult},
};
use burrata_store::storage::Store;
use serde_json::{json, Value};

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
            .map(|track| store.cache_track(track))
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

/// Re-queues a failed, cancelled or interrupted download job.
pub async fn retry_download(
    acquisition: &AcquisitionManager,
    store: &Store,
    job_id: &str,
) -> Result<DownloadJob, String> {
    acquisition.retry(job_id, store.settings()?).await
}

/// Tracks of a release from the right provider, saved to the library cache.
pub async fn release_tracks(
    store: &Store,
    artists: &ArtistService,
    release: &ArtistReleaseRef,
    artist: Option<&ArtistRef>,
    credentials: &ArtistCredentials,
) -> Result<Vec<Track>, String> {
    let tracks = if release.release.provider == "bandcamp" {
        burrata_providers::collection_sources::get_bandcamp_release_tracks(
            &release.source_url,
            &release.release.id,
        )
        .await?
    } else {
        artists
            .get_release_tracks_with_artist_hint(release, artist, credentials)
            .await?
    };
    tracks
        .iter()
        .map(|track| store.cache_track(track))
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
}

/// Moves one playlist entry from position `from` to position `to` (0-based).
/// `resolve` maps the requested playlist to the editable one (it may create a
/// personal copy of a synced playlist); a dry run never calls it. When
/// `expect_track` is given the move is refused unless that track currently
/// sits at `from`, which makes a retried call safe.
pub fn move_playlist_entry(
    store: &Store,
    collection_id: &str,
    from: usize,
    to: usize,
    expect_track: Option<&str>,
    dry_run: bool,
    resolve: impl FnOnce(&Store, &str) -> Result<String, String>,
) -> Result<MoveOutcome, String> {
    let _library_write = store.try_library_write()?;
    let id = if dry_run {
        collection_id.to_owned()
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
    if !dry_run {
        let track = tracks.remove(from);
        tracks.insert(to, track);
        store.replace_playlist_entries(&id, &tracks)?;
    }
    Ok(MoveOutcome {
        playlist_id: id,
        track_id,
        changed: from != to,
    })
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
    let id = if dry_run {
        collection_id.to_owned()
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

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn moving_an_entry_reorders_and_a_dry_run_changes_nothing() {
        let (store, dir) = test_store();
        let id = playlist_of(&store, &["a", "b", "c", "d"]);
        let plan = move_playlist_entry(&store, &id, 3, 1, None, true, same).unwrap();
        assert!(plan.changed);
        assert_eq!(order(&store, &id), ["a", "b", "c", "d"]);
        let done = move_playlist_entry(&store, &id, 3, 1, Some("catalog:d"), false, same).unwrap();
        assert_eq!(done.playlist_id, id);
        assert_eq!(order(&store, &id), ["a", "d", "b", "c"]);
        // A retry with the track guard is refused instead of moving another entry.
        assert!(move_playlist_entry(&store, &id, 3, 1, Some("catalog:d"), false, same).is_err());
        assert_eq!(order(&store, &id), ["a", "d", "b", "c"]);
        assert!(move_playlist_entry(&store, &id, 0, 9, None, false, same)
            .unwrap_err()
            .contains("out of range"));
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
}

/// The saved playlist folder/section hierarchy (the app's
/// `playlist_hierarchy::load` delegates here).
pub fn load_playlist_hierarchy(
    store: &burrata_store::storage::Store,
) -> Result<burrata_core::playlist_hierarchy::PlaylistHierarchy, String> {
    use burrata_core::playlist_hierarchy::{validate, PlaylistHierarchy};
    let Some(value) = store.get_json_preference("playlistHierarchy.v1")? else {
        return Ok(PlaylistHierarchy {
            schema_version: 1,
            ..PlaylistHierarchy::default()
        });
    };
    let hierarchy: PlaylistHierarchy = serde_json::from_value(value)
        .map_err(|error| format!("Saved playlist hierarchy is invalid: {error}"))?;
    validate(&hierarchy)?;
    Ok(hierarchy)
}
