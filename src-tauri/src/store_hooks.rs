//! App implementation of the store's hook trait: delegates to existing app functions unchanged.

use crate::models::Track;
use crate::recording_match::{FlexibleMatchingOptions, MatchLevel};
use burrata_core::spotify_catalog_identity::SpotifyArtistCreditRef;
use burrata_store::hooks::{ArtistAliasContext, StoreHooks};
use rusqlite::Connection;
use serde_json::{Map, Value};
use std::path::Path;

pub(crate) struct AppStoreHooks;

impl ArtistAliasContext for crate::artist_credit_aliases::VerifiedPlaybackArtistAliases {
    fn tracks(&self) -> &[Track] {
        Self::tracks(self)
    }
    fn matching_verified_credit_names(
        &self,
        source: &Track,
        candidate_artist: &str,
    ) -> Option<Vec<String>> {
        Self::matching_verified_credit_names(self, source, candidate_artist)
    }
}

impl StoreHooks for AppStoreHooks {
    fn latest_library_schema(&self) -> i64 {
        crate::backup_state::latest_library_schema()
    }
    fn profile_minimum_reader(&self, conn: &Connection) -> Result<Option<&'static str>, String> {
        crate::backup_state::profile_minimum_reader(conn)
    }
    fn diagnostics_enabled(&self) -> bool {
        crate::playback_diagnostics::is_enabled()
    }
    fn record_safe_event(&self, event: Value) {
        crate::playback_diagnostics::record_safe_event(event)
    }
    fn asset_proof_is_eligible_with_options(
        &self,
        track: &Track,
        value: &Value,
        level: MatchLevel,
        options: FlexibleMatchingOptions,
    ) -> bool {
        crate::compilation_excerpt::asset_proof_is_eligible_with_options(
            track, value, level, options,
        )
    }
    fn merge_missing_track_fields_with_overrides(
        &self,
        target: &mut Track,
        source: &Track,
        manual_overrides: Option<&Map<String, Value>>,
    ) -> bool {
        crate::media::merge_missing_track_fields_with_overrides(target, source, manual_overrides)
    }
    fn merge_embedded_tags_from_path(
        &self,
        track: &Track,
        path: &Path,
        probed_duration: Option<f64>,
    ) -> Track {
        crate::media::merge_embedded_tags_from_path(track, path, probed_duration)
    }
    fn cached_local_playback_artist_aliases(
        &self,
        conn: &Connection,
        track: &Track,
    ) -> Box<dyn ArtistAliasContext> {
        Box::new(crate::artist_credit_aliases::cached_local_playback_artist_aliases(conn, track))
    }
    fn verified_spotify_request_credit_refs(
        &self,
        track: &Track,
    ) -> Option<Vec<SpotifyArtistCreditRef>> {
        crate::artist_credit_aliases::verified_spotify_request_credit_refs(track)
    }
    fn recording_member(&self, request: &Track, tracks: &[Track]) -> bool {
        crate::album_navigation::recording_member(request, tracks)
    }
    fn hydrate_chapter_range(&self, track: &mut Track) -> Result<(), String> {
        crate::chapter_hydration::hydrate_chapter_range(track)
    }
}
