//! Store hooks for a host without the desktop app.
//!
//! The app's hooks (`src-tauri/src/store_hooks.rs`) call app-only modules.
//! None of those are reachable from a Tauri-free crate yet, so the daemon uses
//! the store crate's own defaults for every hook.
//!
//! TODO (step T), what the Noop defaults cost and what moves where:
//! - `latest_library_schema` / `profile_minimum_reader` (`backup_state`, 10k
//!   lines, depends on backup/lyrics/playlist modules): without them the
//!   daemon does NOT refuse a database written by a newer Burrata and does not
//!   report the profile's minimum reader version. Move the schema/reader table
//!   into `burrata-store`. Until then the daemon defaults to its own data dir.
//! - `diagnostics_enabled` / `record_safe_event` (`playback_diagnostics`):
//!   store-side playback diagnostics are always off.
//! - `asset_proof_is_eligible_with_options` (`compilation_excerpt`): assets
//!   with an automatic-excerpt proof never qualify as matches.
//! - `merge_missing_track_fields_with_overrides`, `merge_embedded_tags_from_path`
//!   (`media`): local-file tag merge into tracks is skipped.
//! - `cached_local_playback_artist_aliases`,
//!   `verified_spotify_request_credit_refs` (`artist_credit_aliases`): no
//!   artist-credit alias matching for local playback.
//! - `recording_member` (`album_navigation`): never true.
//! - `hydrate_chapter_range` (`chapter_hydration`): chapter ranges are not
//!   hydrated.
use burrata_store::hooks::{NoopStoreHooks, StoreHooks};
use std::sync::Arc;

pub fn store_hooks() -> Arc<dyn StoreHooks> {
    Arc::new(NoopStoreHooks)
}
