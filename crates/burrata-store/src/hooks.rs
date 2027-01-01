//! App-side behaviour the store needs but must not own.
//!
//! Each method is named after the app function it replaces. `NoopStoreHooks`
//! gives conservative standalone defaults so the store works without the app.

use burrata_core::models::Track;
use burrata_core::recording_match::{FlexibleMatchingOptions, MatchLevel};
use burrata_core::spotify_catalog_identity::SpotifyArtistCreditRef;
use rusqlite::Connection;
use serde_json::{Map, Value};
use std::path::Path;

/// Verified artist-alias context used when deciding whether a local file
/// satisfies a playback request.
pub trait ArtistAliasContext: Send + Sync {
    fn tracks(&self) -> &[Track];
    fn matching_verified_credit_names(
        &self,
        source: &Track,
        candidate_artist: &str,
    ) -> Option<Vec<String>>;
}

/// An alias context with no verified aliases.
#[derive(Default)]
pub struct NoAliasContext;

impl ArtistAliasContext for NoAliasContext {
    fn tracks(&self) -> &[Track] {
        &[]
    }
    fn matching_verified_credit_names(&self, _: &Track, _: &str) -> Option<Vec<String>> {
        None
    }
}

pub trait StoreHooks: Send + Sync + 'static {
    /// `backup_state::latest_library_schema`.
    fn latest_library_schema(&self) -> i64;
    /// `backup_state::profile_minimum_reader`.
    fn profile_minimum_reader(&self, conn: &Connection) -> Result<Option<&'static str>, String>;
    /// `playback_diagnostics::is_enabled`.
    fn diagnostics_enabled(&self) -> bool;
    /// `playback_diagnostics::record_safe_event`.
    fn record_safe_event(&self, event: Value);
    /// `compilation_excerpt::asset_proof_is_eligible_with_options`.
    fn asset_proof_is_eligible_with_options(
        &self,
        track: &Track,
        value: &Value,
        level: MatchLevel,
        options: FlexibleMatchingOptions,
    ) -> bool;
    /// `media::merge_missing_track_fields_with_overrides`.
    fn merge_missing_track_fields_with_overrides(
        &self,
        target: &mut Track,
        source: &Track,
        manual_overrides: Option<&Map<String, Value>>,
    ) -> bool;
    /// `media::merge_embedded_tags_from_path`.
    fn merge_embedded_tags_from_path(
        &self,
        track: &Track,
        path: &Path,
        probed_duration: Option<f64>,
    ) -> Track;
    /// `artist_credit_aliases::cached_local_playback_artist_aliases`.
    /// This lookup must only read from the connection. A batch can share
    /// the file matching index across tracks in a single database snapshot.
    fn cached_local_playback_artist_aliases(
        &self,
        conn: &Connection,
        track: &Track,
    ) -> Box<dyn ArtistAliasContext>;
    /// `artist_credit_aliases::verified_spotify_request_credit_refs`.
    fn verified_spotify_request_credit_refs(
        &self,
        track: &Track,
    ) -> Option<Vec<SpotifyArtistCreditRef>>;
    /// `album_navigation::recording_member`.
    fn recording_member(&self, request: &Track, tracks: &[Track]) -> bool;
    /// `chapter_hydration::hydrate_chapter_range`.
    fn hydrate_chapter_range(&self, track: &mut Track) -> Result<(), String>;
}

/// Defaults for running the store without the application.
pub struct NoopStoreHooks;

impl StoreHooks for NoopStoreHooks {
    fn latest_library_schema(&self) -> i64 {
        i64::MAX
    }
    fn profile_minimum_reader(&self, _: &Connection) -> Result<Option<&'static str>, String> {
        Ok(None)
    }
    fn diagnostics_enabled(&self) -> bool {
        false
    }
    fn record_safe_event(&self, _: Value) {}
    fn asset_proof_is_eligible_with_options(
        &self,
        _: &Track,
        value: &Value,
        _: MatchLevel,
        _: FlexibleMatchingOptions,
    ) -> bool {
        // Without the app's proof validator only assets with no excerpt proof qualify.
        value.get("automaticExcerpt").is_none()
    }
    fn merge_missing_track_fields_with_overrides(
        &self,
        _: &mut Track,
        _: &Track,
        _: Option<&Map<String, Value>>,
    ) -> bool {
        false
    }
    fn merge_embedded_tags_from_path(&self, track: &Track, _: &Path, _: Option<f64>) -> Track {
        track.clone()
    }
    fn cached_local_playback_artist_aliases(
        &self,
        _: &Connection,
        _: &Track,
    ) -> Box<dyn ArtistAliasContext> {
        Box::new(NoAliasContext)
    }
    fn verified_spotify_request_credit_refs(
        &self,
        _: &Track,
    ) -> Option<Vec<SpotifyArtistCreditRef>> {
        None
    }
    fn recording_member(&self, _: &Track, _: &[Track]) -> bool {
        false
    }
    fn hydrate_chapter_range(&self, _: &mut Track) -> Result<(), String> {
        Ok(())
    }
}
