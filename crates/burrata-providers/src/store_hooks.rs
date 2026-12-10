//! The store's hook trait wired to the provider-side implementations. Shared
//! by the desktop app and the headless daemon, so both refuse a database
//! written by a newer Burrata and match local files identically.

use burrata_core::album_membership;
use burrata_core::models::Track;
use burrata_core::recording_match::{FlexibleMatchingOptions, MatchLevel};
use burrata_core::spotify_catalog_identity::SpotifyArtistCreditRef;
use burrata_store::hooks::{ArtistAliasContext, StoreHooks};
use burrata_store::reader_versions;
use rusqlite::Connection;
use serde_json::{Map, Value};
use std::path::Path;

pub struct HostStoreHooks;

impl StoreHooks for HostStoreHooks {
    fn latest_library_schema(&self) -> i64 {
        reader_versions::latest_library_schema()
    }
    fn profile_minimum_reader(&self, conn: &Connection) -> Result<Option<&'static str>, String> {
        reader_versions::profile_minimum_reader(conn)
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
        album_membership::recording_member(request, tracks)
    }
    fn hydrate_chapter_range(&self, track: &mut Track) -> Result<(), String> {
        crate::chapter_hydration::hydrate_chapter_range(track)
    }
}
