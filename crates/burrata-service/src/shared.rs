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
use serde_json::json;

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
}
