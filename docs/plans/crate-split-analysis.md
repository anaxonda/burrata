# Rust crate split analysis

Baseline `0bb402c` in the isolated `codex-analysis` worktree. Proposed direction is core → store → providers → playback → automation → app in build order. A later layer may import an earlier layer.

## Extraction recommendation

First extract the leaf metadata normalization and track text sort primitives as a small Tauri-free core crate. Keep the existing module paths as re-exports. Add recording identity only after splitting the large shared DTOs and passing IDs, credits, and timing facts explicitly. Keep `playback_match` as an orchestration adapter until its Store, acquisition and parent resolver edges are inverted. Do not move the whole matcher on the first PR.

`models` is also not a clean first extraction. Its outbound edges below show settings defaults and playback/storage/provider DTO references. Separate persisted/API DTOs from control-plane types while keeping serialized field names and defaults. Test path fixtures and `pub(crate)` interfaces need migration or narrow public seams. Keep Tauri UI adapters in app and move headless logic out from behind them.

## CI estimate

| Green ci.yml run | npm test | Native test step (compile + execute) | Decode reuse | Direct compatibility check |
| --- | ---: | ---: | ---: | ---: |
| [46657953189](https://github.com/anaxonda/burrata/actions/runs/46657953189) | 57 s | 258 s | 0 s | 107 s |
| [46646980869](https://github.com/anaxonda/burrata/actions/runs/46646980869) | 74 s | 348 s | 0 s | 136 s |
| [46629853881](https://github.com/anaxonda/burrata/actions/runs/46629853881) | 72 s | 306 s | 0 s | 117 s |

Median native step 306 s; median compatibility check 117 s. The S2 native run executed the suite in 81.56 s, leaving about 176 s of compile/link and step overhead on that run. Full workspace test execution and the frontend steps remain. A first small leaf extraction could save 0–15 s on warm unrelated Rust changes if the affected leaf artifacts are reused. A wider stable-core split that reuses 10–25% of that observed compile/link overhead would save about 18–44 s on applicable warm native runs. Do not add the compatibility check to the estimate without measuring its distinct profile reuse. Shared-model edits, cold builds, extra test binaries and linkage can erase the saving. The timing data cannot separate code generation from link, or show the proposed cache hit rate. Benchmark two identical warm CI builds after a leaf edit and after a shell-only edit before treating this as a target.

## Scope and reading the graph

Static Rust source scan of root modules declared in lib.rs, including owned nested files via directory, #[path] and include!. `lib.rs` and `main.rs` are app roots. `playback_match` is shown separately at its proposed core seam. Each edge appears once with its first site per reference form. Imports, qualified paths and the explicit matcher parent/child pair are included. This is a lexical graph across cfgs, including tests. Local aliases, macro expansion and implicit trait dependencies require validation when extracting a crate. Unassigned Rust files (standalone binaries or unrecognized includes) are listed separately rather than attributed by name. Tests are counts of test attributes plus approximate lines inside cfg(test) blocks or whole recognized test files. Test-only helpers outside those spans can be undercounted.

## Dependency graph

### core

- `background_work_policy` → ∅
- `classical_movement_title` → `matching` (qualified), `recording_identity` (qualified)
- `legacy_discogs_credit` → `models` (use), `recording_identity` (qualified)
- `matching` → `models` (use), `recording_identity` (qualified), `recording_match` (qualified)
- `metadata_normalization` → `acquisition` (qualified), `models` (use), `recording_identity` (qualified)
- `models` → `playback_diagnostics` (qualified), `recording_match` (use/qualified)
- `playback_failure` → `playback_policy` (qualified)
- `playback_match` → `acoustid_verification` (qualified), `artist_credit_aliases` (qualified), `artists` (qualified), `bandcamp` (qualified), `classical_movement_title` (qualified), `matching` (qualified), `musicbrainz_apple_disc` (qualified), `playback_sources` (parent), `recording_identity` (qualified), `recording_match` (use/qualified), `recording_match_context` (qualified), `remote_playlists` (qualified), `source_fallback` (qualified), `spotify_catalog_identity` (qualified), `storage` (qualified), `youtube_recording_metadata` (qualified)
- `playback_policy` → ∅
- `provider_read_requests` → ∅
- `recognition_input` → `media` (qualified), `models` (use), `playback_sources` (qualified), `recording_match` (use)
- `recording_filename` → ∅
- `recording_identity` → `legacy_discogs_credit` (qualified), `matching` (qualified), `models` (use), `recording_match` (use)
- `recording_match` → `classical_movement_title` (qualified), `diagnostic_metrics` (qualified), `matching` (qualified), `models` (use/qualified), `recording_filename` (qualified), `recording_identity` (use/qualified), `search_plan` (use/qualified), `spotify_catalog_identity` (qualified), `youtube_recording_metadata` (qualified)
- `recording_match_aliases` → `matching` (qualified), `models` (use)
- `recording_timing_identity` → `matching` (qualified), `models` (use), `recording_identity` (use), `recording_match` (use), `recording_match_aliases` (qualified)
- `restore_work_policy` → `analysis` (use), `models` (use), `playlist_enrichment` (qualified), `source_preparation` (qualified), `storage` (use)
- `search_plan` → `legacy_discogs_credit` (qualified), `matching` (qualified), `models` (use/qualified), `recording_identity` (qualified), `recording_match` (qualified)
- `source_fallback` → `bandcamp` (qualified), `matching` (qualified), `media` (qualified), `models` (use/qualified), `recording_identity` (qualified)
- `track_sort_text` → ∅
- `verification_staging` → `models` (use/qualified)

### store

- `backup` → `backup_auxiliary` (use)
- `backup_archive` → `backup` (use/qualified), `backup_staging` (qualified), `models` (qualified)
- `backup_auxiliary` → `backup` (use/qualified), `models` (use/qualified)
- `backup_frontend_preferences` → `backup_state` (use), `storage` (use)
- `backup_manager` → `backup` (use/qualified), `backup_archive` (use/qualified), `backup_auxiliary` (qualified), `backup_frontend_preferences` (qualified), `backup_staging` (use), `backup_state` (use), `connections` (qualified), `factory_reset` (qualified), `media` (use), `models` (qualified), `playback` (use), `playback_history` (use/qualified), `restore_work_policy` (qualified), `storage` (use), `subsonic` (qualified)
- `backup_staging` → ∅
- `backup_state` → `acquisition` (qualified), `artists` (use), `autotag` (qualified), `backup` (qualified), `backup_archive` (qualified), `backup_frontend_preferences` (qualified), `connections` (qualified), `loudness` (use/qualified), `loudness_manager` (qualified), `lyrics` (qualified), `lyrics_discovery` (qualified), `models` (use/qualified), `playback_history` (qualified), `playing_track_detections` (qualified), `playlist_hierarchy` (qualified), `playlist_sync` (qualified), `portable_playlist` (qualified), `spotify_mb_crosswalk` (qualified), `storage` (use/qualified), `stream_analysis` (use/qualified)
- `factory_reset` → `app_root` (qualified), `backup_archive` (use)
- `native_session_migration` → `storage` (use)
- `playlist_files` → `acquisition` (qualified), `imports` (qualified), `models` (use), `playlist_hierarchy` (qualified), `portable_playlist` (qualified), `storage` (use)
- `playlist_hierarchy` → `models` (use), `portable_playlist` (use/qualified), `storage` (use)
- `playlist_incremental` → `playlist_files` (qualified), `playlist_sync` (use)
- `playlist_preferences` → `browser_bridge` (use/qualified), `models` (use), `sidebar_layout` (qualified), `storage` (use)
- `sidebar_layout` → `storage` (use)
- `storage` → `acquisition` (qualified), `album_navigation` (qualified), `analysis_stream_selection` (qualified), `artist_credit_aliases` (qualified), `artists` (use), `bandcamp_artist_http` (qualified), `browser_bridge` (use/qualified), `collection_imports` (qualified), `collection_sources` (qualified), `compilation_excerpt` (qualified), `import_metadata` (qualified), `media` (qualified), `metadata_normalization` (qualified), `models` (use/qualified), `playback_history` (qualified), `playback_sources` (qualified), `playlist_enrichment` (qualified), `playlist_hierarchy` (qualified), `playlist_incremental` (qualified), `playlist_sync` (qualified), `portable_playlist` (qualified), `radio` (qualified), `recording_identity` (qualified), `recording_match` (use/qualified), `spotify_catalog_identity` (qualified), `spotify_mb_crosswalk` (qualified), `stream_analysis` (use/qualified), `track_sort_sql` (qualified), `track_sort_text` (qualified)
- `track_sort_sql` → `track_sort_text` (qualified)

### providers

- `acoustid_verification` → `acquisition` (qualified), `artist_credit_aliases` (qualified), `matching` (qualified), `models` (use), `playback_sources` (qualified), `recording_identity` (qualified), `recording_match` (use), `storage` (use), `tools` (qualified)
- `acquisition` → `analysis` (qualified), `app_root` (qualified), `artist_credit_aliases` (qualified), `artists` (qualified), `autotag` (qualified), `backup_manager` (use), `bandcamp` (qualified), `bandcamp_artist_http` (use), `bandcamp_fallback` (qualified), `connections` (use/qualified), `diagnostic_metrics` (qualified), `directory_browser` (qualified), `discogs_duration_orchestration` (qualified), `download_verification` (qualified), `matching` (use/qualified), `media` (use/qualified), `metadata_normalization` (qualified), `models` (use/qualified), `monochrome` (qualified), `monochrome_playback` (qualified), `playback_diagnostics` (qualified), `playback_failure` (use/qualified), `playback_sources` (use/qualified), `providers` (qualified), `radio` (qualified), `recording_filename` (qualified), `recording_identity` (qualified), `recording_match` (use/qualified), `recording_match_context` (qualified), `remote_playlists` (qualified), `search_plan` (qualified), `slskd` (qualified), `source_fallback` (qualified), `spotify_catalog_identity` (qualified), `staged_recognition` (qualified), `storage` (use), `subsonic` (qualified), `tools` (qualified), `verification_staging` (qualified), `youtube_direct_experiment` (qualified), `youtube_download_recovery` (qualified), `youtube_music` (qualified), `youtube_recording_metadata` (qualified), `youtube_support` (qualified), `youtube_web_search` (qualified)
- `album_navigation` → `app_root` (qualified), `artists` (use/qualified), `models` (use), `recording_identity` (use/qualified), `spotify_mb_crosswalk` (use/qualified), `storage` (qualified), `youtube_music` (qualified)
- `artist_alias_discovery` → `artist_credit_aliases` (use), `artists` (qualified), `diagnostic_metrics` (qualified), `discogs_release_lexical_aliases` (qualified), `matching` (qualified), `models` (use/qualified), `playback_sources` (qualified), `recording_identity` (qualified), `recording_match` (qualified), `recording_match_context` (qualified), `remote_playlists` (qualified), `storage` (qualified)
- `artist_alias_lookup` → `acquisition` (use), `artist_alias_discovery` (qualified), `artist_credit_aliases` (qualified), `models` (use), `playback_sources` (use), `remote_playlists` (qualified), `storage` (qualified)
- `artist_credit_aliases` → `artist_alias_discovery` (qualified), `artists` (qualified), `autotag` (qualified), `discogs_release_lexical_aliases` (qualified), `download_verification` (qualified), `legacy_discogs_credit` (use), `matching` (qualified), `models` (use/qualified), `recording_identity` (use/qualified), `recording_match` (use/qualified), `recording_match_context` (qualified), `remote_playlists` (qualified), `source_fallback` (qualified), `spotify_catalog_identity` (use), `spotify_mb_crosswalk` (qualified), `storage` (qualified)
- `artists` → `album_navigation` (qualified), `artist_credit_aliases` (qualified), `bandcamp_artist_catalog` (qualified), `bandcamp_artist_http` (qualified), `catalog_artist_crosswalk` (use), `diagnostic_metrics` (qualified), `lidarr_metadata` (qualified), `matching` (use), `metadata` (qualified), `models` (use), `monochrome` (qualified), `playback_sources` (qualified), `recording_identity` (use/qualified), `spotify_mb_crosswalk` (use), `storage` (use), `youtube_music` (use/qualified), `youtube_web_search` (qualified)
- `bandcamp` → `acquisition` (qualified), `bandcamp_artist_http` (qualified), `collection_sources` (qualified), `import_metadata` (qualified), `matching` (qualified), `models` (use), `recording_identity` (qualified)
- `bandcamp_artist_catalog` → `artists` (use), `bandcamp_artist_http` (use), `bandcamp_artist_listing` (use), `storage` (use)
- `bandcamp_artist_http` → `acquisition` (qualified), `bandcamp` (qualified), `diagnostic_metrics` (qualified), `playback_sources` (qualified)
- `bandcamp_artist_listing` → `bandcamp_artist_http` (use), `collection_sources` (qualified)
- `catalog_artist_corroboration` → `artists` (use), `recording_identity` (use)
- `catalog_artist_crosswalk` → `artist_alias_discovery` (qualified), `artists` (use), `bandcamp_artist_http` (qualified), `spotify_mb_crosswalk` (qualified), `storage` (qualified), `youtube_music` (qualified)
- `catalog_artist_navigation` → `app_root` (use/qualified), `artists` (use), `bandcamp_artist_http` (qualified), `catalog_artist_corroboration` (use), `catalog_artist_crosswalk` (use), `discovery` (use), `models` (use), `storage` (use), `youtube_music` (qualified)
- `collection_imports` → `bandcamp` (qualified), `browser_bridge` (use/qualified), `collection_sources` (qualified), `import_metadata` (qualified), `models` (use/qualified), `playlist_hierarchy` (qualified), `playlist_sync` (qualified), `storage` (use)
- `collection_sources` → `artists` (qualified), `bandcamp` (qualified), `bandcamp_artist_http` (qualified), `browser_bridge` (use/qualified), `connections` (use), `import_metadata` (qualified), `models` (qualified), `recording_identity` (qualified), `storage` (qualified)
- `connections` → `artists` (qualified), `automation` (qualified), `storage` (use)
- `discogs_duration_orchestration` → `artists` (use/qualified), `compilation_excerpt` (qualified), `connections` (use), `models` (use), `playback_sources` (qualified), `recording_match` (qualified), `remote_playlists` (use), `storage` (use)
- `discogs_release_lexical_aliases` → `acquisition` (qualified), `artist_alias_discovery` (qualified), `artist_alias_lookup` (qualified), `artist_credit_aliases` (use/qualified), `artists` (use), `connections` (qualified), `matching` (qualified), `models` (use/qualified), `playback_sources` (qualified), `recording_identity` (qualified), `recording_match` (qualified), `recording_match_context` (qualified)
- `discovery` → `acquisition` (use), `artists` (use/qualified), `bandcamp` (qualified), `bandcamp_artist_catalog` (qualified), `browser_bridge` (use), `connections` (use), `isrc_crosswalk` (use), `matching` (use/qualified), `models` (use/qualified), `monochrome` (qualified), `providers` (qualified), `recording_identity` (use/qualified), `remote_playlists` (qualified), `spotify_mb_crosswalk` (qualified), `storage` (use), `youtube_music` (use/qualified)
- `download_verification` → `artist_credit_aliases` (qualified), `autotag` (qualified), `models` (qualified), `recording_identity` (use/qualified), `recording_match` (use/qualified), `recording_match_context` (qualified)
- `import_metadata` → `browser_bridge` (qualified), `models` (qualified), `storage` (qualified)
- `imports` → `matching` (qualified), `models` (use), `portable_playlist` (qualified)
- `isrc_crosswalk` → `matching` (qualified), `models` (use), `recording_identity` (use), `search_plan` (qualified), `storage` (use), `youtube_web_search` (qualified)
- `jellyfin_client` → `subsonic_client` (use)
- `lidarr_metadata` → `diagnostic_metrics` (qualified), `spotify_mb_crosswalk` (qualified)
- `lyrics` → `artists` (qualified), `local_lyrics` (qualified), `lyrics_aliases` (qualified), `lyrics_autoplay_metadata` (qualified), `lyrics_discovery` (qualified), `matching` (qualified), `metadata_normalization` (qualified), `models` (use/qualified), `playing_track_detections` (qualified)
- `lyrics_aliases` → `artist_credit_aliases` (use), `artists` (use), `lyrics` (use), `matching` (qualified), `models` (use), `recording_identity` (qualified)
- `lyrics_discovery` → `artists` (qualified), `connections` (qualified), `lyrics` (use), `lyrics_aliases` (qualified), `lyrics_translation` (qualified), `matching` (qualified), `models` (qualified), `recording_identity` (qualified)
- `lyrics_translation` → `connections` (use), `lyrics` (use)
- `managed_provider_session` → `app_root` (qualified), `browser_bridge` (use), `install_integration` (qualified), `tools` (use)
- `managed_slskd_settings` → `slskd` (use/qualified)
- `media_context_lookup` → `connections` (use/qualified), `lyrics_translation` (use)
- `metadata` → `artists` (use), `models` (use)
- `monochrome` → `acquisition` (qualified), `diagnostic_metrics` (qualified), `matching` (qualified), `models` (use), `playback_sources` (qualified), `recording_identity` (qualified), `recording_match` (qualified), `source_fallback` (qualified)
- `monochrome_resolver` → `diagnostic_metrics` (qualified), `models` (use), `recording_identity` (use), `recording_match` (use)
- `musicbrainz_apple_disc` → `artists` (qualified), `classical_movement_title` (qualified), `matching` (qualified), `models` (use), `playback_sources` (qualified), `recording_identity` (use/qualified), `remote_playlists` (qualified), `spotify_mb_crosswalk` (qualified), `storage` (use)
- `playlist_enrichment` → `acquisition` (use), `artist_alias_discovery` (qualified), `discogs_duration_orchestration` (qualified), `isrc_crosswalk` (qualified), `matching` (qualified), `models` (use), `recording_identity` (qualified), `recording_match` (qualified), `restore_work_policy` (use/qualified), `search_result_preparation` (qualified), `storage` (use)
- `playlist_sync` → `acquisition` (qualified), `browser_bridge` (qualified), `imports` (qualified), `models` (use/qualified), `playback_history` (qualified), `playlist_files` (use), `playlist_hierarchy` (qualified), `playlist_incremental` (qualified), `playlist_mirror_options` (use/qualified), `portable_playlist` (qualified), `recording_identity` (qualified), `recording_match` (qualified), `recording_match_context` (qualified), `sidebar_layout` (qualified), `storage` (use)
- `playlist_watch` → `models` (use), `playback_history` (use), `playlist_files` (qualified), `playlist_sync` (use), `storage` (use)
- `portable_playlist` → `models` (use), `recording_identity` (qualified)
- `providers` → `artists` (qualified), `bandcamp` (qualified), `bandcamp_artist_http` (qualified), `models` (use)
- `recording_match_context` → `artist_alias_discovery` (qualified), `artist_credit_aliases` (qualified), `matching` (qualified), `models` (use/qualified), `recording_filename` (qualified), `recording_identity` (qualified), `recording_match` (use/qualified), `recording_match_aliases` (qualified), `source_fallback` (qualified), `storage` (use)
- `recording_match_corpus` → `models` (use), `recording_match` (use)
- `recording_verification` → `background_work_policy` (qualified), `models` (qualified), `recording_identity` (qualified)
- `remote_playlists` → `artist_credit_aliases` (qualified), `artists` (qualified), `browser_bridge` (use/qualified), `diagnostic_metrics` (qualified), `matching` (qualified), `models` (use/qualified), `playback_failure` (qualified), `playback_sources` (use/qualified), `recording_identity` (use/qualified), `recording_match` (qualified), `source_fallback` (use/qualified), `storage` (use/qualified), `traxsource_duration_proof` (qualified)
- `search_result_preparation` → `acquisition` (use), `models` (use/qualified), `native_output` (qualified), `playback_sources` (use/qualified), `recording_identity` (qualified), `restore_work_policy` (use/qualified), `storage` (qualified)
- `slskd` → `media` (qualified), `models` (use/qualified), `recording_filename` (use/qualified), `storage` (qualified)
- `source_preparation` → `acquisition` (use), `background_work_policy` (qualified), `bandcamp_fallback` (qualified), `compilation_excerpt` (qualified), `models` (use), `playback_sources` (use/qualified), `recording_identity` (qualified), `recording_verification` (qualified), `remote_playlists` (qualified), `restore_work_policy` (use/qualified), `search_result_preparation` (qualified), `storage` (use)
- `spotify_catalog_identity` → `matching` (qualified), `models` (use), `recording_identity` (qualified)
- `spotify_mb_crosswalk` → ∅
- `subsonic` → `jellyfin_client` (qualified), `models` (use), `native_output` (use), `playback_sources` (use), `recording_match` (use), `storage` (use/qualified), `subsonic_cache` (use), `subsonic_client` (use), `subsonic_login` (qualified), `tools` (qualified)
- `subsonic_cache` → `subsonic_client` (use)
- `subsonic_client` → ∅
- `subsonic_login` → `subsonic_client` (use)
- `tools` → ∅
- `traxsource_duration_proof` → `acquisition` (use), `matching` (qualified), `models` (use), `playback_sources` (qualified), `providers` (use/qualified), `recording_identity` (use), `remote_playlists` (use/qualified), `storage` (use)
- `youtube_channel` → `acquisition` (use), `models` (use/qualified)
- `youtube_download_recovery` → `models` (use/qualified)
- `youtube_music` → `artists` (use), `diagnostic_metrics` (qualified), `matching` (qualified), `models` (use), `playback_sources` (qualified), `recording_match` (qualified), `spotify_catalog_identity` (qualified), `tools` (qualified), `youtube_recording_metadata` (use/qualified)
- `youtube_recording_metadata` → `matching` (qualified), `models` (use/qualified), `recording_identity` (qualified), `recording_match` (use), `spotify_catalog_identity` (qualified)
- `youtube_support` → `acquisition` (qualified), `playback_sources` (qualified), `shutdown_signal` (qualified), `tools` (qualified)
- `youtube_transcript` → `acquisition` (qualified), `lyrics` (use), `models` (qualified)
- `youtube_web_search` → `diagnostic_metrics` (qualified), `matching` (qualified), `playback_sources` (qualified)

### playback

- `album_excerpt_audio` → `acquisition` (qualified), `playback_sources` (qualified), `tools` (qualified)
- `analysis` → `media` (use), `models` (use), `restore_work_policy` (use/qualified)
- `analysis_selection` → `models` (use/qualified), `stream_analysis` (use/qualified)
- `analysis_stream_selection` → `acquisition` (use/qualified), `bandcamp` (qualified), `models` (use/qualified), `native_output` (qualified), `observed_analysis` (use/qualified), `playback_sources` (use/qualified), `storage` (qualified), `stream_analysis` (use/qualified), `tools` (qualified)
- `bandcamp_fallback` → `acquisition` (use/qualified), `artists` (qualified), `bandcamp` (qualified), `collection_sources` (qualified), `connections` (qualified), `diagnostic_metrics` (qualified), `import_metadata` (qualified), `matching` (qualified), `models` (use), `native_output` (use/qualified), `playback_sources` (use/qualified), `recording_identity` (qualified), `recording_match` (qualified), `recording_verification` (qualified), `source_fallback` (qualified), `storage` (use), `tools` (qualified)
- `compilation_excerpt` → `acquisition` (use/qualified), `album_excerpt_audio` (qualified), `background_work_policy` (qualified), `matching` (qualified), `media` (qualified), `models` (use/qualified), `playback_sources` (use/qualified), `recording_identity` (qualified), `recording_match` (qualified), `source_fallback` (qualified), `storage` (use)
- `live_analysis_gate` → ∅
- `live_bpm` → `media` (qualified)
- `live_key` → `media` (qualified), `stream_analysis` (qualified)
- `local_audio` → `compilation_excerpt` (qualified), `models` (use), `recording_match` (qualified), `storage` (use)
- `local_lyrics` → `media` (qualified), `models` (use/qualified)
- `loudness` → ∅
- `loudness_analysis` → `loudness` (use/qualified), `models` (use/qualified), `tools` (use)
- `loudness_manager` → `loudness` (use/qualified), `loudness_analysis` (qualified), `models` (use/qualified), `opus_decoder_capability` (qualified), `storage` (use)
- `lyrics_autoplay_metadata` → `models` (use)
- `media` → `local_lyrics` (qualified), `lyrics` (qualified), `lyrics_discovery` (qualified), `metadata_normalization` (qualified), `models` (use/qualified), `recording_identity` (qualified), `spotify_mb_crosswalk` (qualified), `storage` (qualified), `tools` (qualified), `youtube_music` (qualified)
- `monochrome_playback` → `models` (use), `monochrome_resolver` (use), `native_output` (use), `playback_sources` (use/qualified), `recording_match` (use/qualified), `webview_audio_transport` (qualified)
- `native_output` → `acquisition` (use/qualified), `artist_credit_aliases` (qualified), `connections` (qualified), `loudness` (use), `loudness_manager` (use/qualified), `models` (use/qualified), `opus_decoder_capability` (qualified), `opus_experiment` (qualified), `pcm_tap` (qualified), `playback` (use/qualified), `playback_failure` (qualified), `playback_history` (use), `playback_policy` (use/qualified), `playback_sources` (use/qualified), `recording_match` (qualified), `tools` (qualified), `webview_audio_transport` (qualified), `youtube_support` (qualified)
- `observed_analysis` → `models` (use/qualified), `pcm_tap` (use), `stream_analysis` (use/qualified)
- `opus_decoder_capability` → `tools` (qualified)
- `opus_experiment` → ∅
- `pcm_tap` → `live_bpm` (qualified)
- `playback` → `acquisition` (use/qualified), `app_root` (qualified), `artist_alias_lookup` (qualified), `artist_credit_aliases` (qualified), `discogs_duration_orchestration` (qualified), `live_analysis_gate` (qualified), `live_bpm` (qualified), `live_key` (qualified), `loudness` (use/qualified), `loudness_analysis` (qualified), `loudness_manager` (use/qualified), `metadata_normalization` (qualified), `models` (use/qualified), `native_output` (use/qualified), `native_session_migration` (qualified), `observed_analysis` (qualified), `opus_decoder_capability` (qualified), `pcm_tap` (qualified), `playback_diagnostics` (qualified), `playback_failure` (use/qualified), `playback_history` (use/qualified), `playback_policy` (qualified), `playback_radio` (use/qualified), `playback_sources` (use/qualified), `playing_track_detections` (qualified), `playing_track_identification` (use), `queued_playback` (use/qualified), `radio` (use/qualified), `recording_identity` (qualified), `recording_match` (qualified), `recording_timing_identity` (qualified), `remote_playlists` (qualified), `source_preparation` (qualified), `storage` (use/qualified), `stream_analysis` (qualified), `tools` (qualified), `track_sort_text` (qualified), `webview_audio_transport` (qualified)
- `playback_diagnostics` → `playback_diagnostics_context` (qualified), `recording_match` (qualified), `tools` (qualified)
- `playback_diagnostics_context` → `playback_failure` (qualified)
- `playback_history` → `models` (use/qualified), `radio` (use/qualified), `recording_identity` (qualified), `storage` (use/qualified), `track_sort_sql` (qualified), `track_sort_text` (qualified)
- `playback_radio` → `pcm_tap` (use), `playback_history` (use/qualified), `radio` (use), `storage` (use)
- `playback_sources` → `acoustid_verification` (qualified), `acquisition` (use/qualified), `artist_alias_discovery` (qualified), `artist_alias_lookup` (qualified), `artist_credit_aliases` (qualified), `artists` (use/qualified), `bandcamp` (qualified), `bandcamp_fallback` (use/qualified), `browser_bridge` (use/qualified), `catalog_artist_crosswalk` (qualified), `classical_movement_title` (qualified), `collection_sources` (qualified), `compilation_excerpt` (qualified), `connections` (qualified), `discogs_duration_orchestration` (qualified), `discogs_release_lexical_aliases` (qualified), `discovery` (qualified), `isrc_crosswalk` (qualified), `matching` (use/qualified), `models` (use/qualified), `monochrome` (qualified), `monochrome_playback` (qualified), `musicbrainz_apple_disc` (qualified), `native_output` (use/qualified), `playback_diagnostics` (qualified), `playback_failure` (use/qualified), `playback_match` (child), `playlist_files` (qualified), `playlist_sync` (qualified), `radio` (use), `recording_identity` (use/qualified), `recording_match` (use/qualified), `recording_match_context` (qualified), `remote_playlists` (qualified), `search_plan` (qualified), `search_result_preparation` (qualified), `source_fallback` (qualified), `source_preparation` (qualified), `spotify_catalog_identity` (use), `spotify_mb_crosswalk` (qualified), `storage` (use/qualified), `subsonic` (qualified), `tools` (qualified), `traxsource_duration_proof` (qualified), `youtube_direct_experiment` (use/qualified), `youtube_music` (qualified), `youtube_recording_metadata` (qualified), `youtube_support` (qualified), `youtube_web_search` (qualified)
- `playing_track_detections` → `media` (qualified), `models` (use), `radio` (use/qualified), `recording_identity` (qualified), `storage` (use)
- `playing_track_identification` → ∅
- `queued_playback` → ∅
- `radio` → `acquisition` (use/qualified), `lyrics` (qualified), `metadata_normalization` (qualified), `models` (use), `pcm_tap` (qualified), `playback_history` (qualified), `recording_identity` (qualified), `storage` (use/qualified), `tools` (use)
- `staged_recognition` → `autotag` (qualified), `download_verification` (qualified), `media` (qualified), `models` (use), `radio` (qualified), `recognition_input` (qualified), `recording_match` (use)
- `stream_analysis` → `media` (qualified), `models` (use)
- `waveform_analysis` → `media` (qualified), `models` (use), `storage` (use), `tools` (qualified)
- `webview_audio_transcode` → `playback_sources` (qualified), `tools` (qualified), `webview_audio_transport` (qualified)
- `webview_audio_transport` → `acquisition` (use), `native_output` (use/qualified), `playback_diagnostics` (qualified), `playback_policy` (qualified), `playback_sources` (use/qualified), `tools` (qualified)
- `webview_identification` → `acquisition` (qualified), `native_output` (use), `playback` (use), `playing_track_detections` (qualified), `radio` (use/qualified), `tools` (qualified)
- `webview_live_bpm` → ∅
- `webview_radio_pcm` → ∅
- `youtube_direct_experiment` → `acquisition` (qualified), `diagnostic_metrics` (qualified), `matching` (qualified), `native_output` (qualified), `playback_sources` (qualified), `tools` (qualified)

### automation

- `automation` → `acquisition` (use/qualified), `analysis` (use), `app_root` (qualified), `artist_credit_aliases` (qualified), `artists` (use/qualified), `artwork_resource_probe` (qualified), `autotag` (qualified), `bandcamp_artist_http` (qualified), `bandcamp_fallback` (qualified), `collection_imports` (qualified), `collection_sources` (qualified), `connections` (use/qualified), `discogs_duration_orchestration` (qualified), `discovery` (use/qualified), `download_verification` (qualified), `main_ui_capture` (qualified), `managed_provider_session` (qualified), `models` (use/qualified), `playback` (use/qualified), `playback_diagnostics` (qualified), `playback_diagnostics_context` (qualified), `playback_history` (use/qualified), `playback_sources` (qualified), `playing_track_identification` (qualified), `playlist_enrichment` (qualified), `playlist_preferences` (qualified), `playlist_sync` (qualified), `queued_playback` (use/qualified), `radio` (qualified), `recording_match` (use/qualified), `recording_match_context` (qualified), `remote_playlists` (qualified), `source_fallback` (qualified), `spotify_catalog_identity` (qualified), `webview_identification` (qualified), `youtube_channel` (qualified), `youtube_music` (qualified), `youtube_support` (qualified)
- `browser_bridge` → `app_root` (qualified), `collection_imports` (qualified), `collection_sources` (qualified), `import_metadata` (qualified), `models` (use), `playlist_preferences` (qualified), `playlist_sync` (qualified), `recording_identity` (qualified), `storage` (use/qualified)
- `diagnostic_metrics` → ∅

### app

- `app_binary` → ∅
- `app_root` → `acquisition` (qualified), `artist_alias_lookup` (qualified), `models` (qualified), `monochrome` (qualified), `native_output` (qualified), `playback` (qualified)
- `artwork_cache` → `media` (qualified)
- `artwork_display` → `media` (qualified)
- `artwork_protocol_trace` → ∅
- `artwork_resource_probe` → `artwork_protocol_trace` (qualified)
- `autotag` → `acquisition` (qualified), `artists` (use/qualified), `connections` (qualified), `directory_browser` (qualified), `media` (use), `models` (use/qualified), `monochrome` (qualified), `radio` (qualified), `recognition_input` (qualified), `recording_identity` (qualified), `recording_match` (qualified), `recording_match_context` (qualified), `restore_work_policy` (use/qualified), `tools` (qualified)
- `directory_browser` → `media` (use), `models` (use/qualified), `storage` (use), `track_sort_sql` (qualified), `track_sort_text` (qualified)
- `external_player` → `tools` (qualified), `youtube_support` (qualified)
- `import_drop` → `backup_manager` (qualified)
- `install_integration` → `media` (qualified), `tools` (qualified)
- `linux_webview_output` → `webview_radio_pcm` (qualified)
- `main_ui_capture` → ∅
- `mpris` → `automation` (use), `media` (qualified), `models` (qualified)
- `playlist_mirror_options` → `playlist_sync` (qualified), `storage` (use)
- `shutdown_signal` → ∅
- `system_media` → `models` (qualified), `playback` (use)

## Backward edges

Each distinct module pair violating the proposed layering is listed. The direction is importer → dependency. Sites are relative to `src-tauri/src`.

| Importer → dependency | Layer pair | Reference sites | Move or invert |
| --- | --- | --- | --- |
| `acoustid_verification` → `playback_sources` | providers → playback | qualified `acoustid_verification.rs:637` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `acquisition` → `analysis` | providers → playback | qualified `acquisition.rs:8424` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `acquisition` → `app_root` | providers → app | qualified `download_watches.rs:414` | Move shell glue to app and inject an event, path, credential, or command port as applicable. |
| `acquisition` → `autotag` | providers → app | qualified `acquisition.rs:8425` | Move shell glue to app and inject an event, path, credential, or command port as applicable. |
| `acquisition` → `bandcamp_fallback` | providers → playback | qualified `acquisition.rs:2590` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `acquisition` → `diagnostic_metrics` | providers → automation | qualified `acquisition.rs:1838` | Move shared contract types downward and keep automation dispatch or event routing above this consumer. |
| `acquisition` → `directory_browser` | providers → app | qualified `acquisition.rs:11304` | Move shell glue to app and inject an event, path, credential, or command port as applicable. |
| `acquisition` → `media` | providers → playback | use `acquisition.rs:4`, qualified `acquisition.rs:21878` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `acquisition` → `monochrome_playback` | providers → playback | qualified `acquisition.rs:8420` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `acquisition` → `playback_diagnostics` | providers → playback | qualified `acquisition.rs:13756` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `acquisition` → `playback_sources` | providers → playback | use `acquisition.rs:24309`, qualified `acquisition.rs:1052` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `acquisition` → `radio` | providers → playback | qualified `acquisition.rs:21835` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `acquisition` → `staged_recognition` | providers → playback | qualified `acquisition.rs:12208` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `acquisition` → `youtube_direct_experiment` | providers → playback | qualified `acquisition.rs:10414` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `album_navigation` → `app_root` | providers → app | qualified `album_navigation.rs:1624` | Move shell glue to app and inject an event, path, credential, or command port as applicable. |
| `artist_alias_discovery` → `diagnostic_metrics` | providers → automation | qualified `artist_alias_discovery.rs:116` | Move shared contract types downward and keep automation dispatch or event routing above this consumer. |
| `artist_alias_discovery` → `playback_sources` | providers → playback | qualified `artist_alias_discovery.rs:25` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `artist_alias_lookup` → `playback_sources` | providers → playback | use `artist_alias_lookup.rs:5` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `artist_credit_aliases` → `autotag` | providers → app | qualified `artist_credit_aliases.rs:3233` | Move shell glue to app and inject an event, path, credential, or command port as applicable. |
| `artists` → `diagnostic_metrics` | providers → automation | qualified `artists.rs:369` | Move shared contract types downward and keep automation dispatch or event routing above this consumer. |
| `artists` → `playback_sources` | providers → playback | qualified `artists.rs:733` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `automation` → `app_root` | automation → app | qualified `automation.rs:4103` | Move shell glue to app and inject an event, path, credential, or command port as applicable. |
| `automation` → `artwork_resource_probe` | automation → app | qualified `automation.rs:4454` | Move shell glue to app and inject an event, path, credential, or command port as applicable. |
| `automation` → `autotag` | automation → app | qualified `automation.rs:3875` | Move shell glue to app and inject an event, path, credential, or command port as applicable. |
| `automation` → `main_ui_capture` | automation → app | qualified `automation.rs:7294` | Move shell glue to app and inject an event, path, credential, or command port as applicable. |
| `backup_manager` → `connections` | store → providers | qualified `backup_manager.rs:3672` | Move remote work and service-aware reconciliation to provider/application adapters. Pass normalized evidence and IDs. |
| `backup_manager` → `media` | store → playback | use `backup_manager.rs:15` | Move playback coordination above Store. Persist DTOs and supply callbacks for runtime decisions. |
| `backup_manager` → `playback` | store → playback | use `backup_manager.rs:16` | Move playback coordination above Store. Persist DTOs and supply callbacks for runtime decisions. |
| `backup_manager` → `playback_history` | store → playback | use `backup_manager.rs:17`, qualified `backup_manager.rs:344` | Move playback coordination above Store. Persist DTOs and supply callbacks for runtime decisions. |
| `backup_manager` → `subsonic` | store → providers | qualified `backup_manager.rs:3677` | Move remote work and service-aware reconciliation to provider/application adapters. Pass normalized evidence and IDs. |
| `backup_state` → `acquisition` | store → providers | qualified `backup_state.rs:4207` | Move remote work and service-aware reconciliation to provider/application adapters. Pass normalized evidence and IDs. |
| `backup_state` → `artists` | store → providers | use `backup_state.rs:2649` | Move remote work and service-aware reconciliation to provider/application adapters. Pass normalized evidence and IDs. |
| `backup_state` → `autotag` | store → app | qualified `backup_state.rs:1714` | Move shell glue to app and inject an event, path, credential, or command port as applicable. |
| `backup_state` → `connections` | store → providers | qualified `backup_state.rs:10146` | Move remote work and service-aware reconciliation to provider/application adapters. Pass normalized evidence and IDs. |
| `backup_state` → `loudness` | store → playback | use `backup_state.rs:3296`, qualified `backup_state.rs:3295` | Move playback coordination above Store. Persist DTOs and supply callbacks for runtime decisions. |
| `backup_state` → `loudness_manager` | store → playback | qualified `backup_state.rs:3302` | Move playback coordination above Store. Persist DTOs and supply callbacks for runtime decisions. |
| `backup_state` → `lyrics` | store → providers | qualified `backup_state.rs:8128` | Move remote work and service-aware reconciliation to provider/application adapters. Pass normalized evidence and IDs. |
| `backup_state` → `lyrics_discovery` | store → providers | qualified `backup_state.rs:8157` | Move remote work and service-aware reconciliation to provider/application adapters. Pass normalized evidence and IDs. |
| `backup_state` → `playback_history` | store → playback | qualified `backup_state.rs:1345` | Move playback coordination above Store. Persist DTOs and supply callbacks for runtime decisions. |
| `backup_state` → `playing_track_detections` | store → playback | qualified `backup_state.rs:4242` | Move playback coordination above Store. Persist DTOs and supply callbacks for runtime decisions. |
| `backup_state` → `playlist_sync` | store → providers | qualified `backup_state.rs:10168` | Move remote work and service-aware reconciliation to provider/application adapters. Pass normalized evidence and IDs. |
| `backup_state` → `portable_playlist` | store → providers | qualified `backup_state.rs:4786` | Move remote work and service-aware reconciliation to provider/application adapters. Pass normalized evidence and IDs. |
| `backup_state` → `spotify_mb_crosswalk` | store → providers | qualified `backup_state.rs:5909` | Move remote work and service-aware reconciliation to provider/application adapters. Pass normalized evidence and IDs. |
| `backup_state` → `stream_analysis` | store → playback | use `backup_state.rs:4980`, qualified `backup_state.rs:3102` | Move playback coordination above Store. Persist DTOs and supply callbacks for runtime decisions. |
| `bandcamp_artist_http` → `diagnostic_metrics` | providers → automation | qualified `bandcamp_artist_http.rs:119` | Move shared contract types downward and keep automation dispatch or event routing above this consumer. |
| `bandcamp_artist_http` → `playback_sources` | providers → playback | qualified `bandcamp_artist_http.rs:392` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `bandcamp_fallback` → `diagnostic_metrics` | playback → automation | qualified `bandcamp_fallback.rs:245` | Move shared contract types downward and keep automation dispatch or event routing above this consumer. |
| `browser_bridge` → `app_root` | automation → app | qualified `browser_bridge.rs:1564` | Move shell glue to app and inject an event, path, credential, or command port as applicable. |
| `catalog_artist_navigation` → `app_root` | providers → app | use `catalog_artist_navigation.rs:11`, qualified `catalog_artist_navigation.rs:134` | Move shell glue to app and inject an event, path, credential, or command port as applicable. |
| `collection_imports` → `browser_bridge` | providers → automation | use `collection_imports.rs:3`, qualified `collection_imports.rs:42` | Move shared contract types downward and keep automation dispatch or event routing above this consumer. |
| `collection_sources` → `browser_bridge` | providers → automation | use `collection_sources.rs:6`, qualified `collection_sources.rs:1149` | Move shared contract types downward and keep automation dispatch or event routing above this consumer. |
| `connections` → `automation` | providers → automation | qualified `connections.rs:900` | Move shared contract types downward and keep automation dispatch or event routing above this consumer. |
| `discogs_duration_orchestration` → `compilation_excerpt` | providers → playback | qualified `discogs_duration_orchestration.rs:154` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `discogs_duration_orchestration` → `playback_sources` | providers → playback | qualified `discogs_duration_orchestration.rs:394` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `discogs_release_lexical_aliases` → `playback_sources` | providers → playback | qualified `discogs_release_lexical_aliases_tests.rs:664` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `discovery` → `browser_bridge` | providers → automation | use `discovery.rs:2376` | Move shared contract types downward and keep automation dispatch or event routing above this consumer. |
| `download_verification` → `autotag` | providers → app | qualified `download_verification.rs:121` | Move shell glue to app and inject an event, path, credential, or command port as applicable. |
| `factory_reset` → `app_root` | store → app | qualified `factory_reset.rs:391` | Move shell glue to app and inject an event, path, credential, or command port as applicable. |
| `import_metadata` → `browser_bridge` | providers → automation | qualified `import_metadata.rs:85` | Move shared contract types downward and keep automation dispatch or event routing above this consumer. |
| `lidarr_metadata` → `diagnostic_metrics` | providers → automation | qualified `lidarr_metadata.rs:30` | Move shared contract types downward and keep automation dispatch or event routing above this consumer. |
| `lyrics` → `local_lyrics` | providers → playback | qualified `lyrics.rs:768` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `lyrics` → `lyrics_autoplay_metadata` | providers → playback | qualified `lyrics.rs:1665` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `lyrics` → `playing_track_detections` | providers → playback | qualified `lyrics.rs:77` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `managed_provider_session` → `app_root` | providers → app | qualified `managed_provider_session.rs:1949` | Move shell glue to app and inject an event, path, credential, or command port as applicable. |
| `managed_provider_session` → `browser_bridge` | providers → automation | use `managed_provider_session.rs:16` | Move shared contract types downward and keep automation dispatch or event routing above this consumer. |
| `managed_provider_session` → `install_integration` | providers → app | qualified `managed_provider_session.rs:1956` | Move shell glue to app and inject an event, path, credential, or command port as applicable. |
| `metadata_normalization` → `acquisition` | core → providers | qualified `metadata_normalization.rs:51` | Pass provider facts or a parsed DTO into the comparison. Keep lookup and session policy above core. |
| `models` → `playback_diagnostics` | core → playback | qualified `models.rs:103` | Pass resolved facts and an optional diagnostics sink. Keep candidate orchestration in playback. |
| `monochrome` → `diagnostic_metrics` | providers → automation | qualified `monochrome.rs:168` | Move shared contract types downward and keep automation dispatch or event routing above this consumer. |
| `monochrome` → `playback_sources` | providers → playback | qualified `monochrome.rs:441` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `monochrome_resolver` → `diagnostic_metrics` | providers → automation | qualified `monochrome_resolver.rs:500` | Move shared contract types downward and keep automation dispatch or event routing above this consumer. |
| `musicbrainz_apple_disc` → `playback_sources` | providers → playback | qualified `musicbrainz_apple_disc.rs:992` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `playback` → `app_root` | playback → app | qualified `playback.rs:5480` | Move shell glue to app and inject an event, path, credential, or command port as applicable. |
| `playback_match` → `acoustid_verification` | core → providers | qualified `playback_match.rs:1378` | Pass provider facts or a parsed DTO into the comparison. Keep lookup and session policy above core. |
| `playback_match` → `artist_credit_aliases` | core → providers | qualified `playback_match.rs:2813` | Pass provider facts or a parsed DTO into the comparison. Keep lookup and session policy above core. |
| `playback_match` → `artists` | core → providers | qualified `playback_match.rs:2173` | Pass provider facts or a parsed DTO into the comparison. Keep lookup and session policy above core. |
| `playback_match` → `bandcamp` | core → providers | qualified `playback_match.rs:979` | Pass provider facts or a parsed DTO into the comparison. Keep lookup and session policy above core. |
| `playback_match` → `musicbrainz_apple_disc` | core → providers | qualified `playback_match.rs:542` | Pass provider facts or a parsed DTO into the comparison. Keep lookup and session policy above core. |
| `playback_match` → `playback_sources` | core → playback | parent `playback_match.rs:226` | Pass resolved facts and an optional diagnostics sink. Keep candidate orchestration in playback. |
| `playback_match` → `recording_match_context` | core → providers | qualified `playback_match.rs:135` | Pass provider facts or a parsed DTO into the comparison. Keep lookup and session policy above core. |
| `playback_match` → `remote_playlists` | core → providers | qualified `playback_match.rs:315` | Pass provider facts or a parsed DTO into the comparison. Keep lookup and session policy above core. |
| `playback_match` → `spotify_catalog_identity` | core → providers | qualified `playback_match.rs:365` | Pass provider facts or a parsed DTO into the comparison. Keep lookup and session policy above core. |
| `playback_match` → `storage` | core → store | qualified `playback_match.rs:1103` | Move persistence to caller or pass a narrow lookup trait and established evidence. |
| `playback_match` → `youtube_recording_metadata` | core → providers | qualified `playback_match.rs:848` | Pass provider facts or a parsed DTO into the comparison. Keep lookup and session policy above core. |
| `playback_sources` → `browser_bridge` | playback → automation | use `playback_catalog_refresh_orchestration_tests.rs:6`, qualified `playback_sources.rs:12084` | Move shared contract types downward and keep automation dispatch or event routing above this consumer. |
| `playlist_files` → `acquisition` | store → providers | qualified `playlist_files.rs:946` | Move remote work and service-aware reconciliation to provider/application adapters. Pass normalized evidence and IDs. |
| `playlist_files` → `imports` | store → providers | qualified `playlist_files.rs:695` | Move remote work and service-aware reconciliation to provider/application adapters. Pass normalized evidence and IDs. |
| `playlist_files` → `portable_playlist` | store → providers | qualified `playlist_files.rs:338` | Move remote work and service-aware reconciliation to provider/application adapters. Pass normalized evidence and IDs. |
| `playlist_hierarchy` → `portable_playlist` | store → providers | use `playlist_hierarchy.rs:9`, qualified `playlist_hierarchy.rs:597` | Move remote work and service-aware reconciliation to provider/application adapters. Pass normalized evidence and IDs. |
| `playlist_incremental` → `playlist_sync` | store → providers | use `playlist_incremental.rs:3` | Move remote work and service-aware reconciliation to provider/application adapters. Pass normalized evidence and IDs. |
| `playlist_preferences` → `browser_bridge` | store → automation | use `playlist_preferences.rs:289`, qualified `playlist_preferences.rs:407` | Move shared contract types downward and keep automation dispatch or event routing above this consumer. |
| `playlist_sync` → `browser_bridge` | providers → automation | qualified `playlist_sync.rs:3496` | Move shared contract types downward and keep automation dispatch or event routing above this consumer. |
| `playlist_sync` → `playback_history` | providers → playback | qualified `playlist_sync.rs:228` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `playlist_sync` → `playlist_mirror_options` | providers → app | use `playlist_sync.rs:8474`, qualified `playlist_sync.rs:181` | Move shell glue to app and inject an event, path, credential, or command port as applicable. |
| `playlist_watch` → `playback_history` | providers → playback | use `playlist_watch.rs:6` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `recognition_input` → `media` | core → playback | qualified `recognition_input.rs:61` | Pass resolved facts and an optional diagnostics sink. Keep candidate orchestration in playback. |
| `recognition_input` → `playback_sources` | core → playback | qualified `recognition_input.rs:77` | Pass resolved facts and an optional diagnostics sink. Keep candidate orchestration in playback. |
| `recording_match` → `diagnostic_metrics` | core → automation | qualified `recording_match.rs:3685` | Move shared contract types downward and keep automation dispatch or event routing above this consumer. |
| `recording_match` → `spotify_catalog_identity` | core → providers | qualified `recording_match.rs:4100` | Pass provider facts or a parsed DTO into the comparison. Keep lookup and session policy above core. |
| `recording_match` → `youtube_recording_metadata` | core → providers | qualified `recording_match.rs:1241` | Pass provider facts or a parsed DTO into the comparison. Keep lookup and session policy above core. |
| `remote_playlists` → `browser_bridge` | providers → automation | use `remote_playlists.rs:6`, qualified `remote_playlists.rs:828` | Move shared contract types downward and keep automation dispatch or event routing above this consumer. |
| `remote_playlists` → `diagnostic_metrics` | providers → automation | qualified `remote_playlists.rs:557` | Move shared contract types downward and keep automation dispatch or event routing above this consumer. |
| `remote_playlists` → `playback_sources` | providers → playback | qualified `catalog_duration_proof.rs:674`, use `remote_playlists.rs:3461` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `restore_work_policy` → `analysis` | core → playback | use `restore_work_policy.rs:7` | Pass resolved facts and an optional diagnostics sink. Keep candidate orchestration in playback. |
| `restore_work_policy` → `playlist_enrichment` | core → providers | qualified `restore_work_policy.rs:285` | Pass provider facts or a parsed DTO into the comparison. Keep lookup and session policy above core. |
| `restore_work_policy` → `source_preparation` | core → providers | qualified `restore_work_policy.rs:407` | Pass provider facts or a parsed DTO into the comparison. Keep lookup and session policy above core. |
| `restore_work_policy` → `storage` | core → store | use `restore_work_policy.rs:7` | Move persistence to caller or pass a narrow lookup trait and established evidence. |
| `search_result_preparation` → `native_output` | providers → playback | qualified `search_result_preparation.rs:327` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `search_result_preparation` → `playback_sources` | providers → playback | use `search_result_preparation.rs:9`, qualified `search_result_preparation.rs:35` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `slskd` → `media` | providers → playback | qualified `slskd.rs:2865` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `source_fallback` → `bandcamp` | core → providers | qualified `source_fallback.rs:58` | Pass provider facts or a parsed DTO into the comparison. Keep lookup and session policy above core. |
| `source_fallback` → `media` | core → playback | qualified `source_fallback.rs:1970` | Pass resolved facts and an optional diagnostics sink. Keep candidate orchestration in playback. |
| `source_preparation` → `bandcamp_fallback` | providers → playback | qualified `source_preparation.rs:235` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `source_preparation` → `compilation_excerpt` | providers → playback | qualified `source_preparation.rs:74` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `source_preparation` → `playback_sources` | providers → playback | use `source_preparation.rs:5`, qualified `source_preparation.rs:213` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `staged_recognition` → `autotag` | playback → app | qualified `staged_recognition.rs:98` | Move shell glue to app and inject an event, path, credential, or command port as applicable. |
| `storage` → `acquisition` | store → providers | qualified `storage_local_matches.rs:183` | Move remote work and service-aware reconciliation to provider/application adapters. Pass normalized evidence and IDs. |
| `storage` → `album_navigation` | store → providers | qualified `storage_library.rs:873` | Move remote work and service-aware reconciliation to provider/application adapters. Pass normalized evidence and IDs. |
| `storage` → `analysis_stream_selection` | store → playback | qualified `storage.rs:6963` | Move playback coordination above Store. Persist DTOs and supply callbacks for runtime decisions. |
| `storage` → `artist_credit_aliases` | store → providers | qualified `storage.rs:9283` | Move remote work and service-aware reconciliation to provider/application adapters. Pass normalized evidence and IDs. |
| `storage` → `artists` | store → providers | use `storage_artist_links.rs:2` | Move remote work and service-aware reconciliation to provider/application adapters. Pass normalized evidence and IDs. |
| `storage` → `bandcamp_artist_http` | store → providers | qualified `storage_artist_links.rs:39` | Move remote work and service-aware reconciliation to provider/application adapters. Pass normalized evidence and IDs. |
| `storage` → `browser_bridge` | store → automation | use `storage.rs:1`, qualified `storage.rs:6249` | Move shared contract types downward and keep automation dispatch or event routing above this consumer. |
| `storage` → `collection_imports` | store → providers | qualified `storage.rs:6123` | Move remote work and service-aware reconciliation to provider/application adapters. Pass normalized evidence and IDs. |
| `storage` → `collection_sources` | store → providers | qualified `storage_library.rs:400` | Move remote work and service-aware reconciliation to provider/application adapters. Pass normalized evidence and IDs. |
| `storage` → `compilation_excerpt` | store → playback | qualified `storage.rs:6535` | Move playback coordination above Store. Persist DTOs and supply callbacks for runtime decisions. |
| `storage` → `import_metadata` | store → providers | qualified `storage.rs:8608` | Move remote work and service-aware reconciliation to provider/application adapters. Pass normalized evidence and IDs. |
| `storage` → `media` | store → playback | qualified `storage.rs:2519` | Move playback coordination above Store. Persist DTOs and supply callbacks for runtime decisions. |
| `storage` → `playback_history` | store → playback | qualified `storage.rs:13469` | Move playback coordination above Store. Persist DTOs and supply callbacks for runtime decisions. |
| `storage` → `playback_sources` | store → playback | qualified `storage.rs:2528` | Move playback coordination above Store. Persist DTOs and supply callbacks for runtime decisions. |
| `storage` → `playlist_enrichment` | store → providers | qualified `storage.rs:4911` | Move remote work and service-aware reconciliation to provider/application adapters. Pass normalized evidence and IDs. |
| `storage` → `playlist_sync` | store → providers | qualified `storage.rs:1768` | Move remote work and service-aware reconciliation to provider/application adapters. Pass normalized evidence and IDs. |
| `storage` → `portable_playlist` | store → providers | qualified `storage.rs:5830` | Move remote work and service-aware reconciliation to provider/application adapters. Pass normalized evidence and IDs. |
| `storage` → `radio` | store → playback | qualified `storage.rs:13442` | Move playback coordination above Store. Persist DTOs and supply callbacks for runtime decisions. |
| `storage` → `spotify_catalog_identity` | store → providers | qualified `storage_library.rs:1120` | Move remote work and service-aware reconciliation to provider/application adapters. Pass normalized evidence and IDs. |
| `storage` → `spotify_mb_crosswalk` | store → providers | qualified `storage_local_albums.rs:67` | Move remote work and service-aware reconciliation to provider/application adapters. Pass normalized evidence and IDs. |
| `storage` → `stream_analysis` | store → playback | use `storage.rs:6801`, qualified `storage.rs:6798` | Move playback coordination above Store. Persist DTOs and supply callbacks for runtime decisions. |
| `subsonic` → `native_output` | providers → playback | use `subsonic.rs:4` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `subsonic` → `playback_sources` | providers → playback | use `subsonic.rs:5` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `traxsource_duration_proof` → `playback_sources` | providers → playback | qualified `traxsource_duration_proof.rs:353` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `youtube_direct_experiment` → `diagnostic_metrics` | playback → automation | qualified `youtube_direct_experiment.rs:420` | Move shared contract types downward and keep automation dispatch or event routing above this consumer. |
| `youtube_music` → `diagnostic_metrics` | providers → automation | qualified `youtube_music.rs:512` | Move shared contract types downward and keep automation dispatch or event routing above this consumer. |
| `youtube_music` → `playback_sources` | providers → playback | qualified `youtube_music.rs:423` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `youtube_support` → `playback_sources` | providers → playback | qualified `youtube_provider_broker.rs:222` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |
| `youtube_support` → `shutdown_signal` | providers → app | qualified `youtube_support.rs:1877` | Move shell glue to app and inject an event, path, credential, or command port as applicable. |
| `youtube_web_search` → `diagnostic_metrics` | providers → automation | qualified `youtube_web_search.rs:143` | Move shared contract types downward and keep automation dispatch or event routing above this consumer. |
| `youtube_web_search` → `playback_sources` | providers → playback | qualified `youtube_web_search.rs:74` | Move deadlines, transport DTOs, and telemetry contracts downward, and orchestrate verification in playback. |

## Cyclic components
- `acoustid_verification`, `acquisition`, `album_excerpt_audio`, `album_navigation`, `analysis`, `analysis_stream_selection`, `app_root`, `artist_alias_discovery`, `artist_alias_lookup`, `artist_credit_aliases`, `artists`, `automation`, `autotag`, `backup_frontend_preferences`, `backup_manager`, `backup_state`, `bandcamp`, `bandcamp_artist_catalog`, `bandcamp_artist_http`, `bandcamp_artist_listing`, `bandcamp_fallback`, `browser_bridge`, `catalog_artist_crosswalk`, `collection_imports`, `collection_sources`, `compilation_excerpt`, `connections`, `directory_browser`, `discogs_duration_orchestration`, `discogs_release_lexical_aliases`, `discovery`, `download_verification`, `factory_reset`, `import_metadata`, `install_integration`, `isrc_crosswalk`, `live_bpm`, `live_key`, `local_lyrics`, `loudness_manager`, `lyrics`, `lyrics_aliases`, `lyrics_discovery`, `lyrics_translation`, `managed_provider_session`, `media`, `metadata`, `metadata_normalization`, `monochrome`, `monochrome_playback`, `musicbrainz_apple_disc`, `native_output`, `native_session_migration`, `observed_analysis`, `pcm_tap`, `playback`, `playback_history`, `playback_match`, `playback_radio`, `playback_sources`, `playing_track_detections`, `playlist_enrichment`, `playlist_files`, `playlist_hierarchy`, `playlist_incremental`, `playlist_mirror_options`, `playlist_preferences`, `playlist_sync`, `providers`, `radio`, `recognition_input`, `recording_match_context`, `remote_playlists`, `restore_work_policy`, `search_result_preparation`, `sidebar_layout`, `slskd`, `source_fallback`, `source_preparation`, `staged_recognition`, `storage`, `stream_analysis`, `subsonic`, `traxsource_duration_proof`, `webview_audio_transport`, `webview_identification`, `youtube_channel`, `youtube_direct_experiment`, `youtube_music`, `youtube_support`, `youtube_web_search`.
- `classical_movement_title`, `legacy_discogs_credit`, `matching`, `models`, `playback_diagnostics`, `recording_identity`, `recording_match`, `search_plan`, `spotify_catalog_identity`, `youtube_recording_metadata`.
- `backup`, `backup_auxiliary`.

## Direct Tauri dependencies

Runtime sites require a shell adapter or a plain-data interface at the boundary. Test-only sites can remain app integration tests. One site per file and kind. Dependency through app-root imports is additionally visible above.

- `acquisition` (providers) — runtime `acquisition.rs:20`, runtime `download_watches.rs:5`.
- `analysis` (playback) — runtime `analysis.rs:13`.
- `analysis_selection` (playback) — runtime `analysis_selection.rs:133`.
- `analysis_stream_selection` (playback) — runtime `analysis_stream_selection.rs:469`.
- `app_root` (app) — runtime `lib.rs:180`, test `lib.rs:11382`.
- `artwork_display` (app) — runtime `artwork_display.rs:4`.
- `artwork_resource_probe` (app) — runtime `artwork_resource_probe.rs:8`.
- `automation` (automation) — runtime `automation.rs:32`, test `automation.rs:10991`.
- `autotag` (app) — runtime `autotag.rs:17`.
- `backup_manager` (store) — runtime `backup_manager.rs:36`.
- `browser_bridge` (automation) — runtime `browser_bridge.rs:25`.
- `compilation_excerpt` (playback) — runtime `compilation_excerpt.rs:439`.
- `main_ui_capture` (app) — runtime `main_ui_capture.rs:2`.
- `managed_provider_session` (providers) — runtime `managed_provider_session.rs:33`.
- `mpris` (app) — runtime `mpris.rs:16`.
- `native_output` (playback) — test `network_controller_fault_tests.rs:41`.
- `observed_analysis` (playback) — runtime `observed_analysis.rs:654`.
- `pcm_tap` (playback) — runtime `pcm_tap.rs:250`.
- `playback` (playback) — runtime `playback.rs:28`.
- `playback_radio` (playback) — runtime `playback_radio.rs:46`.
- `playlist_enrichment` (providers) — runtime `playlist_enrichment.rs:510`.
- `playlist_watch` (providers) — runtime `playlist_watch.rs:20`.
- `remote_playlists` (providers) — runtime `remote_playlists.rs:3889`.
- `search_result_preparation` (providers) — runtime `search_result_preparation.rs:198`.
- `shutdown_signal` (app) — runtime `shutdown_signal.rs:15`.
- `source_preparation` (providers) — runtime `source_preparation.rs:142`.
- `system_media` (app) — runtime `system_media.rs:12`.
- `waveform_analysis` (playback) — runtime `waveform_analysis.rs:179`.

## Test inventory

| Module | Layer | Source files | Source lines | Test functions | Approx. test lines | Test files and counts |
| --- | --- | ---: | ---: | ---: | ---: | --- |
| `background_work_policy` | core | 1 | 108 | 5 | 69 | `background_work_policy.rs` 5 / 69 |
| `classical_movement_title` | core | 1 | 2691 | 14 | 867 | `classical_movement_title.rs` 14 / 867 |
| `legacy_discogs_credit` | core | 1 | 135 | 0 | 0 | — |
| `matching` | core | 1 | 877 | 20 | 299 | `matching.rs` 20 / 299 |
| `metadata_normalization` | core | 1 | 644 | 7 | 264 | `metadata_normalization.rs` 7 / 264 |
| `models` | core | 1 | 1225 | 24 | 515 | `models.rs` 24 / 515 |
| `playback_failure` | core | 1 | 1109 | 14 | 344 | `playback_failure.rs` 14 / 344 |
| `playback_match` | core | 1 | 4479 | 33 | 2566 | `playback_match.rs` 33 / 2566 |
| `playback_policy` | core | 1 | 68 | 2 | 25 | `playback_policy.rs` 2 / 25 |
| `provider_read_requests` | core | 1 | 232 | 4 | 109 | `provider_read_requests.rs` 4 / 109 |
| `recognition_input` | core | 1 | 229 | 3 | 111 | `recognition_input.rs` 3 / 111 |
| `recording_filename` | core | 1 | 317 | 3 | 98 | `recording_filename.rs` 3 / 98 |
| `recording_identity` | core | 1 | 2511 | 35 | 1039 | `recording_identity.rs` 35 / 1039 |
| `recording_match` | core | 6 | 18590 | 192 | 11810 | `recording_match.rs` 99 / 6474, `recording_match_beatport_release.rs` 2 / 142, `recording_match_classical_tests.rs` 12 / 700, `recording_match_parser_regressions.rs` 39 / 2280, `recording_match_pattern_tests.rs` 27 / 1705, `recording_match_same_release_tests.rs` 13 / 509 |
| `recording_match_aliases` | core | 1 | 243 | 4 | 86 | `recording_match_aliases.rs` 4 / 86 |
| `recording_timing_identity` | core | 1 | 177 | 2 | 94 | `recording_timing_identity.rs` 2 / 94 |
| `restore_work_policy` | core | 1 | 605 | 4 | 196 | `restore_work_policy.rs` 4 / 196 |
| `search_plan` | core | 1 | 1351 | 24 | 812 | `search_plan.rs` 24 / 812 |
| `source_fallback` | core | 1 | 3510 | 39 | 1970 | `source_fallback.rs` 39 / 1970 |
| `track_sort_text` | core | 1 | 387 | 1 | 102 | `track_sort_text.rs` 1 / 102 |
| `verification_staging` | core | 1 | 203 | 2 | 78 | `verification_staging.rs` 2 / 78 |
| `backup` | store | 1 | 490 | 5 | 140 | `backup.rs` 5 / 140 |
| `backup_archive` | store | 1 | 1404 | 10 | 516 | `backup_archive.rs` 10 / 516 |
| `backup_auxiliary` | store | 1 | 276 | 2 | 96 | `backup_auxiliary.rs` 2 / 96 |
| `backup_frontend_preferences` | store | 1 | 409 | 6 | 219 | `backup_frontend_preferences.rs` 6 / 219 |
| `backup_manager` | store | 1 | 5877 | 36 | 2108 | `backup_manager.rs` 36 / 2108 |
| `backup_staging` | store | 1 | 719 | 6 | 135 | `backup_staging.rs` 6 / 135 |
| `backup_state` | store | 1 | 10517 | 42 | 4124 | `backup_state.rs` 42 / 4124 |
| `factory_reset` | store | 1 | 608 | 5 | 161 | `factory_reset.rs` 5 / 161 |
| `native_session_migration` | store | 1 | 135 | 3 | 107 | `native_session_migration.rs` 3 / 107 |
| `playlist_files` | store | 1 | 1653 | 15 | 607 | `playlist_files.rs` 15 / 607 |
| `playlist_hierarchy` | store | 1 | 681 | 0 | 0 | — |
| `playlist_incremental` | store | 1 | 371 | 1 | 28 | `playlist_incremental.rs` 1 / 28 |
| `playlist_preferences` | store | 1 | 438 | 5 | 153 | `playlist_preferences.rs` 5 / 153 |
| `sidebar_layout` | store | 1 | 174 | 3 | 84 | `sidebar_layout.rs` 3 / 84 |
| `storage` | store | 9 | 28356 | 211 | 14386 | `storage.rs` 148 / 10794, `storage_artist_links.rs` 2 / 77, `storage_bookmarks.rs` 4 / 120, `storage_library.rs` 36 / 2081, `storage_local_albums.rs` 4 / 256, `storage_local_matches_tests.rs` 15 / 883, `storage_playlist_artwork.rs` 1 / 49, `storage_server_library.rs` 1 / 126 |
| `track_sort_sql` | store | 1 | 883 | 9 | 371 | `track_sort_sql.rs` 9 / 371 |
| `acoustid_verification` | providers | 1 | 1174 | 8 | 433 | `acoustid_verification.rs` 8 / 433 |
| `acquisition` | providers | 3 | 26161 | 242 | 12077 | `acquisition.rs` 236 / 11932, `download_watches.rs` 5 / 145, `playback_test_transport.rs` 1 / 0 |
| `album_navigation` | providers | 1 | 2032 | 16 | 758 | `album_navigation.rs` 16 / 758 |
| `artist_alias_discovery` | providers | 1 | 3954 | 28 | 1249 | `artist_alias_discovery.rs` 28 / 1249 |
| `artist_alias_lookup` | providers | 1 | 602 | 10 | 316 | `artist_alias_lookup.rs` 10 / 316 |
| `artist_credit_aliases` | providers | 1 | 4293 | 30 | 1922 | `artist_credit_aliases.rs` 30 / 1922 |
| `artists` | providers | 2 | 11039 | 65 | 3332 | `artists.rs` 60 / 2970, `artists_discography_tests.rs` 5 / 362 |
| `bandcamp` | providers | 1 | 907 | 9 | 304 | `bandcamp.rs` 9 / 304 |
| `bandcamp_artist_catalog` | providers | 1 | 284 | 2 | 58 | `bandcamp_artist_catalog.rs` 2 / 58 |
| `bandcamp_artist_http` | providers | 1 | 624 | 8 | 155 | `bandcamp_artist_http.rs` 8 / 155 |
| `bandcamp_artist_listing` | providers | 1 | 569 | 7 | 219 | `bandcamp_artist_listing.rs` 7 / 219 |
| `catalog_artist_corroboration` | providers | 1 | 560 | 7 | 233 | `catalog_artist_corroboration.rs` 7 / 233 |
| `catalog_artist_crosswalk` | providers | 1 | 1098 | 6 | 470 | `catalog_artist_crosswalk.rs` 6 / 470 |
| `catalog_artist_navigation` | providers | 1 | 448 | 1 | 36 | `catalog_artist_navigation.rs` 1 / 36 |
| `collection_imports` | providers | 1 | 339 | 3 | 79 | `collection_imports.rs` 3 / 79 |
| `collection_sources` | providers | 1 | 2232 | 26 | 552 | `collection_sources.rs` 26 / 552 |
| `connections` | providers | 1 | 1251 | 13 | 489 | `connections.rs` 13 / 489 |
| `discogs_duration_orchestration` | providers | 1 | 1695 | 10 | 776 | `discogs_duration_orchestration.rs` 10 / 776 |
| `discogs_release_lexical_aliases` | providers | 2 | 2289 | 15 | 977 | `discogs_release_lexical_aliases_tests.rs` 15 / 977 |
| `discovery` | providers | 2 | 4325 | 36 | 1742 | `discovery.rs` 33 / 1632, `discovery/public_catalog.rs` 3 / 110 |
| `download_verification` | providers | 1 | 471 | 6 | 255 | `download_verification.rs` 6 / 255 |
| `import_metadata` | providers | 1 | 379 | 4 | 61 | `import_metadata.rs` 4 / 61 |
| `imports` | providers | 1 | 522 | 14 | 158 | `imports.rs` 14 / 158 |
| `isrc_crosswalk` | providers | 1 | 406 | 4 | 118 | `isrc_crosswalk.rs` 4 / 118 |
| `jellyfin_client` | providers | 1 | 740 | 3 | 253 | `jellyfin_client.rs` 3 / 253 |
| `lidarr_metadata` | providers | 1 | 308 | 4 | 73 | `lidarr_metadata.rs` 4 / 73 |
| `lyrics` | providers | 1 | 2512 | 34 | 988 | `lyrics.rs` 34 / 988 |
| `lyrics_aliases` | providers | 1 | 278 | 2 | 56 | `lyrics_aliases.rs` 2 / 56 |
| `lyrics_discovery` | providers | 1 | 1084 | 10 | 471 | `lyrics_discovery.rs` 10 / 471 |
| `lyrics_translation` | providers | 2 | 1535 | 15 | 682 | `google_lyrics.rs` 3 / 55, `lyrics_translation.rs` 12 / 627 |
| `managed_provider_session` | providers | 5 | 8159 | 76 | 2378 | `managed_provider_session.rs` 49 / 1454, `native_credential_read.rs` 4 / 139, `spotify_auth_cache.rs` 6 / 246, `spotify_auth_refresh_process.rs` 4 / 93, `verification_creation_intent.rs` 13 / 446 |
| `managed_slskd_settings` | providers | 1 | 675 | 5 | 234 | `managed_slskd_settings.rs` 5 / 234 |
| `media_context_lookup` | providers | 1 | 983 | 13 | 482 | `media_context_lookup.rs` 13 / 482 |
| `metadata` | providers | 1 | 878 | 4 | 114 | `metadata.rs` 4 / 114 |
| `monochrome` | providers | 1 | 1900 | 23 | 1104 | `monochrome.rs` 23 / 1104 |
| `monochrome_resolver` | providers | 1 | 1077 | 10 | 282 | `monochrome_resolver.rs` 10 / 282 |
| `musicbrainz_apple_disc` | providers | 1 | 1472 | 10 | 446 | `musicbrainz_apple_disc.rs` 10 / 446 |
| `playlist_enrichment` | providers | 1 | 1127 | 7 | 320 | `playlist_enrichment.rs` 7 / 320 |
| `playlist_sync` | providers | 3 | 11417 | 70 | 4700 | `dj_playlist_xml.rs` 2 / 63, `playlist_cross_local_tests.rs` 1 / 158, `playlist_sync.rs` 67 / 4479 |
| `playlist_watch` | providers | 1 | 548 | 5 | 115 | `playlist_watch.rs` 5 / 115 |
| `portable_playlist` | providers | 1 | 2089 | 14 | 436 | `portable_playlist.rs` 14 / 436 |
| `providers` | providers | 5 | 2491 | 24 | 573 | `providers/bandcamp.rs` 5 / 139, `providers/beatport.rs` 9 / 139, `providers/traxsource.rs` 7 / 153, `providers/traxsource_release.rs` 3 / 142 |
| `recording_match_context` | providers | 1 | 2682 | 10 | 1564 | `recording_match_context.rs` 10 / 1564 |
| `recording_match_corpus` | providers | 1 | 147 | 2 | 0 | `recording_match_corpus.rs` 2 / 0 |
| `recording_verification` | providers | 1 | 197 | 5 | 63 | `recording_verification.rs` 5 / 63 |
| `remote_playlists` | providers | 4 | 17647 | 156 | 7154 | `catalog_duration_proof.rs` 26 / 1070, `discogs_apple_duration_crosswalk.rs` 13 / 429, `remote_playlists.rs` 115 / 5461, `spotify_release_evidence.rs` 2 / 194 |
| `search_result_preparation` | providers | 1 | 388 | 3 | 90 | `search_result_preparation.rs` 3 / 90 |
| `slskd` | providers | 1 | 2901 | 25 | 992 | `slskd.rs` 25 / 992 |
| `source_preparation` | providers | 1 | 463 | 6 | 107 | `source_preparation.rs` 6 / 107 |
| `spotify_catalog_identity` | providers | 1 | 308 | 3 | 65 | `spotify_catalog_identity.rs` 3 / 65 |
| `spotify_mb_crosswalk` | providers | 1 | 642 | 7 | 174 | `spotify_mb_crosswalk.rs` 7 / 174 |
| `subsonic` | providers | 2 | 1972 | 8 | 576 | `subsonic.rs` 7 / 302, `subsonic_jellyfin_tests.rs` 1 / 274 |
| `subsonic_cache` | providers | 1 | 574 | 5 | 209 | `subsonic_cache.rs` 5 / 209 |
| `subsonic_client` | providers | 1 | 1140 | 9 | 226 | `subsonic_client.rs` 9 / 226 |
| `subsonic_login` | providers | 1 | 284 | 2 | 53 | `subsonic_login.rs` 2 / 53 |
| `tools` | providers | 1 | 148 | 2 | 18 | `tools.rs` 2 / 18 |
| `traxsource_duration_proof` | providers | 2 | 1342 | 10 | 495 | `traxsource_deezer_duration.rs` 4 / 219, `traxsource_duration_proof.rs` 6 / 276 |
| `youtube_channel` | providers | 1 | 712 | 11 | 285 | `youtube_channel.rs` 11 / 285 |
| `youtube_download_recovery` | providers | 1 | 587 | 8 | 412 | `youtube_download_recovery.rs` 8 / 412 |
| `youtube_music` | providers | 2 | 3569 | 27 | 911 | `youtube_music.rs` 22 / 708, `youtube_music/catalog.rs` 5 / 203 |
| `youtube_recording_metadata` | providers | 1 | 1180 | 9 | 331 | `youtube_recording_metadata.rs` 9 / 331 |
| `youtube_support` | providers | 2 | 3355 | 35 | 1250 | `youtube_provider_broker.rs` 6 / 234, `youtube_support.rs` 29 / 1016 |
| `youtube_transcript` | providers | 1 | 216 | 2 | 38 | `youtube_transcript.rs` 2 / 38 |
| `youtube_web_search` | providers | 1 | 920 | 13 | 448 | `youtube_web_search.rs` 13 / 448 |
| `album_excerpt_audio` | playback | 1 | 1086 | 9 | 242 | `album_excerpt_audio.rs` 9 / 242 |
| `analysis` | playback | 1 | 290 | 1 | 23 | `analysis.rs` 1 / 23 |
| `analysis_selection` | playback | 1 | 511 | 3 | 173 | `analysis_selection.rs` 3 / 173 |
| `analysis_stream_selection` | playback | 1 | 2146 | 15 | 860 | `analysis_stream_selection.rs` 15 / 860 |
| `bandcamp_fallback` | playback | 3 | 3169 | 22 | 1094 | `bandcamp_album_crosswalk.rs` 3 / 113, `bandcamp_fallback.rs` 14 / 665, `bandcamp_linked_album.rs` 5 / 316 |
| `compilation_excerpt` | playback | 1 | 2104 | 9 | 551 | `compilation_excerpt.rs` 9 / 551 |
| `live_analysis_gate` | playback | 1 | 49 | 1 | 22 | `live_analysis_gate.rs` 1 / 22 |
| `live_bpm` | playback | 1 | 578 | 12 | 338 | `live_bpm.rs` 12 / 338 |
| `live_key` | playback | 1 | 92 | 2 | 34 | `live_key.rs` 2 / 34 |
| `local_audio` | playback | 1 | 654 | 5 | 299 | `local_audio.rs` 5 / 299 |
| `local_lyrics` | playback | 1 | 302 | 4 | 226 | `local_lyrics.rs` 4 / 226 |
| `loudness` | playback | 1 | 1203 | 16 | 378 | `loudness.rs` 16 / 378 |
| `loudness_analysis` | playback | 1 | 1628 | 13 | 484 | `loudness_analysis.rs` 13 / 484 |
| `loudness_manager` | playback | 1 | 1377 | 11 | 339 | `loudness_manager.rs` 11 / 339 |
| `lyrics_autoplay_metadata` | playback | 1 | 199 | 3 | 109 | `lyrics_autoplay_metadata.rs` 3 / 109 |
| `media` | playback | 1 | 7232 | 49 | 2849 | `media.rs` 49 / 2849 |
| `monochrome_playback` | playback | 1 | 474 | 3 | 138 | `monochrome_playback.rs` 3 / 138 |
| `native_output` | playback | 16 | 17163 | 150 | 11210 | `decoder_worker.rs` 2 / 19, `native_crossfade.rs` 7 / 161, `native_direct_opus_tests.rs` 5 / 550, `native_direct_pcm_experiment.rs` 4 / 174, `native_http.rs` 17 / 718, `native_output.rs` 71 / 5686, `native_output_reserve_tests.rs` 10 / 719, `native_output_seek_range_tests.rs` 1 / 462, `native_pinned_preflight_recovery_tests.rs` 3 / 345, `native_plain_queue_completion_tests.rs` 4 / 178, `native_preload_tests.rs` 16 / 884, `native_remote_recovery_composition_tests.rs` 3 / 851, `native_resample.rs` 2 / 123, `native_storage_fault.rs` 2 / 100, `network_controller_fault_tests.rs` 1 / 206, `output_progress.rs` 2 / 34 |
| `observed_analysis` | playback | 1 | 1244 | 6 | 505 | `observed_analysis.rs` 6 / 505 |
| `opus_decoder_capability` | playback | 1 | 1073 | 9 | 195 | `opus_decoder_capability.rs` 9 / 195 |
| `opus_experiment` | playback | 1 | 287 | 0 | 0 | — |
| `pcm_tap` | playback | 1 | 1663 | 14 | 442 | `pcm_tap.rs` 14 / 442 |
| `playback` | playback | 3 | 17129 | 175 | 6981 | `failed_track_traversal.rs` 4 / 62, `playback.rs` 167 / 6765, `playback_paused_startup_resume_tests.rs` 4 / 154 |
| `playback_diagnostics` | playback | 1 | 2883 | 38 | 1235 | `playback_diagnostics.rs` 38 / 1235 |
| `playback_diagnostics_context` | playback | 1 | 1042 | 13 | 258 | `playback_diagnostics_context.rs` 13 / 258 |
| `playback_history` | playback | 1 | 1738 | 14 | 781 | `playback_history.rs` 14 / 781 |
| `playback_radio` | playback | 1 | 553 | 6 | 108 | `playback_radio.rs` 6 / 108 |
| `playback_sources` | playback | 13 | 30421 | 303 | 16770 | `explicit_preview_transport_tests.rs` 9 / 490, `musicbrainz_video_link.rs` 2 / 93, `play_anyway_regression_tests.rs` 6 / 300, `playback_bandcamp_exact_resolver_tests.rs` 7 / 400, `playback_catalog_refresh_orchestration_tests.rs` 10 / 751, `playback_direct_youtube_tests.rs` 18 / 977, `playback_mapped_direct_live_tests.rs` 1 / 308, `playback_release_live_tests.rs` 2 / 71, `playback_saved_startup_tests.rs` 2 / 292, `playback_sources.rs` 227 / 11800, `playback_split_extraction_tests.rs` 5 / 629, `spotify_role_context.rs` 14 / 659 |
| `playing_track_detections` | playback | 1 | 1502 | 14 | 561 | `playing_track_detections.rs` 14 / 561 |
| `playing_track_identification` | playback | 1 | 285 | 7 | 127 | `playing_track_identification.rs` 7 / 127 |
| `queued_playback` | playback | 1 | 512 | 17 | 227 | `queued_playback.rs` 17 / 227 |
| `radio` | playback | 4 | 5174 | 64 | 1767 | `radio.rs` 27 / 680, `radio_artwork.rs` 7 / 162, `radio_metadata.rs` 27 / 865, `radio_playlist.rs` 3 / 60 |
| `staged_recognition` | playback | 1 | 328 | 3 | 131 | `staged_recognition.rs` 3 / 131 |
| `stream_analysis` | playback | 1 | 2263 | 24 | 793 | `stream_analysis.rs` 24 / 793 |
| `waveform_analysis` | playback | 1 | 933 | 5 | 266 | `waveform_analysis.rs` 5 / 266 |
| `webview_audio_transcode` | playback | 1 | 663 | 5 | 285 | `webview_audio_transcode.rs` 5 / 285 |
| `webview_audio_transport` | playback | 4 | 5324 | 38 | 2173 | `webview_audio_transport.rs` 20 / 1185, `webview_hls_finite.rs` 3 / 214, `webview_hls_transport.rs` 6 / 174, `webview_progressive_transport.rs` 9 / 600 |
| `webview_identification` | playback | 1 | 877 | 12 | 305 | `webview_identification.rs` 12 / 305 |
| `webview_live_bpm` | playback | 1 | 141 | 3 | 64 | `webview_live_bpm.rs` 3 / 64 |
| `webview_radio_pcm` | playback | 1 | 182 | 3 | 108 | `webview_radio_pcm.rs` 3 / 108 |
| `youtube_direct_experiment` | playback | 2 | 2053 | 27 | 1210 | `youtube_direct_experiment.rs` 25 / 1012, `youtube_direct_pair_tests.rs` 2 / 198 |
| `automation` | automation | 1 | 14166 | 127 | 4610 | `automation.rs` 127 / 4610 |
| `browser_bridge` | automation | 1 | 3294 | 33 | 812 | `browser_bridge.rs` 33 / 812 |
| `diagnostic_metrics` | automation | 1 | 353 | 2 | 82 | `diagnostic_metrics.rs` 2 / 82 |
| `app_binary` | app | 1 | 18 | 0 | 0 | — |
| `app_root` | app | 1 | 11887 | 54 | 2114 | `lib.rs` 54 / 2114 |
| `artwork_cache` | app | 1 | 437 | 6 | 137 | `artwork_cache.rs` 6 / 137 |
| `artwork_display` | app | 1 | 138 | 3 | 53 | `artwork_display.rs` 3 / 53 |
| `artwork_protocol_trace` | app | 1 | 200 | 2 | 61 | `artwork_protocol_trace.rs` 2 / 61 |
| `artwork_resource_probe` | app | 1 | 390 | 5 | 115 | `artwork_resource_probe.rs` 5 / 115 |
| `autotag` | app | 1 | 4221 | 38 | 1189 | `autotag.rs` 38 / 1189 |
| `directory_browser` | app | 1 | 2474 | 23 | 1066 | `directory_browser.rs` 23 / 1066 |
| `external_player` | app | 1 | 522 | 8 | 147 | `external_player.rs` 8 / 147 |
| `import_drop` | app | 1 | 452 | 9 | 170 | `import_drop.rs` 9 / 170 |
| `install_integration` | app | 1 | 786 | 10 | 275 | `install_integration.rs` 10 / 275 |
| `linux_webview_output` | app | 1 | 1100 | 14 | 531 | `linux_webview_output.rs` 14 / 531 |
| `main_ui_capture` | app | 1 | 72 | 0 | 0 | — |
| `mpris` | app | 1 | 808 | 10 | 143 | `mpris.rs` 10 / 143 |
| `playlist_mirror_options` | app | 1 | 326 | 2 | 90 | `playlist_mirror_options.rs` 2 / 90 |
| `shutdown_signal` | app | 1 | 116 | 2 | 0 | `shutdown_signal.rs` 2 / 0 |
| `system_media` | app | 1 | 408 | 3 | 55 | `system_media.rs` 3 / 55 |

Unassigned Rust sources: `bin/burrata-browser-host.rs`, `bin/burrata-mcp.rs`.
