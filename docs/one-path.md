# One path for every feature

Goal: each feature exists once in the shared crates (burrata-service handlers and registry tools); the desktop commands call the same service functions in-process, the daemon exposes the same tools, and the HTTP adapters pass arguments through unchanged. src-tauri keeps only what is desktop-only by nature.

## Status

<!-- one-path-summary:begin -->
| | Count |
|---|---|
| UI commands | 408 |
| Reach a shared tool over HTTP | 317 (pass-through 274, adapted 43) |
| Adapted mappings with a recorded reason | 43 of 43 |
| Desktop command calls the shared service code | 309 of 317 |
| Desktop command still has its own copy of the logic | 8 of 317 |
| Own copy, reason recorded below | 8 |
| Own copy, no reason recorded | 0 |
| Browser-local or empty result | 13 |
| Desktop-only by nature | 78 |
| Open (no shared tool yet) | 0 |
<!-- one-path-summary:end -->

The table above is generated: run `scripts/dev/one-path-summary.py` after editing rows (`--check` fails when it is stale); never edit the table by hand, and edit only your own rows. Two separate gaps remain and are tracked apart: (1) the open commands, and (2) commands that have a shared tool for HTTP but whose desktop command in src-tauri still holds its own copy of the logic. The script counts a desktop command as calling the shared code when its body contains `service_tool(` or `burrata_service::`; a command that reaches the service through another helper counts as its own copy until it is changed to call it directly. Adapted rows are the lossy reshaping to remove next (nine still reduce a track to its id; the vitest "does not add an adapter that reduces a track to its id" pins that list so it can only shrink).

## Commands

| Command | Path | Tool or reason | HTTP adapter |
|---|---|---|---|
| `accept_enrichment_suggestion` | shared tool | accept_enrichment_suggestion (exact) | pass-through |
| `ack_backup_frontend_preferences` | desktop-only by nature | destructive or local-only (the server refuses them from the network) | n/a |
| `ack_backup_playback_restore` | desktop-only by nature | destructive or local-only (the server refuses them from the network) | n/a |
| `ack_factory_reset` | desktop-only by nature | destructive or local-only (the server refuses them from the network) | n/a |
| `add_custom_radio_station` | shared tool | add_custom_radio_station (result unwrapped) | pass-through arguments, result unwrapped |
| `add_directory_browser_root` | shared tool | add_directory_root (result unwrapped) | pass-through arguments, result unwrapped |
| `add_managed_slskd_share` | shared tool | add_managed_slskd_share (exact) | pass-through |
| `add_radio_station` | shared tool | add_radio_station (result unwrapped) | pass-through arguments, result unwrapped |
| `add_to_collection` | shared tool | add_to_collection (exact) | pass-through |
| `append_playlist_entries` | shared tool | append_playlist_entries (exact) | pass-through |
| `apply_autotag_review` | shared tool | apply_autotag_review (exact) | pass-through |
| `apply_backup_settings` | desktop-only by nature | destructive or local-only (the server refuses them from the network) | n/a |
| `apply_collection_import` | shared tool | apply_collection_import (exact) | pass-through |
| `apply_local_audio_import` | desktop-only by nature | native file or folder dialogs | n/a |
| `apply_portable_playlist_import` | shared tool | apply_portable_playlist_import (exact) | pass-through |
| `apply_recognition_review` | shared tool | review_recognition (exact) | pass-through |
| `apply_remote_playlist_sync_preview` | shared tool | apply_playlist_sync_preview (exact) | pass-through |
| `apply_selected_asset_analysis` | shared tool | apply_selected_analysis (adapted) | adapted arguments |
| `apply_selected_stream_analysis` | shared tool | apply_selected_analysis (adapted) | adapted arguments |
| `assess_download_candidate` | shared tool | assess_download_source (exact) | pass-through |
| `automation_identify_complete` | desktop-only by nature | test and automation hooks of the desktop app | n/a |
| `automation_layout_complete` | desktop-only by nature | test and automation hooks of the desktop app | n/a |
| `automation_playback_complete` | desktop-only by nature | test and automation hooks of the desktop app | n/a |
| `automation_playback_state` | desktop-only by nature | test and automation hooks of the desktop app | n/a |
| `automation_player_panel_complete` | desktop-only by nature | test and automation hooks of the desktop app | n/a |
| `automation_queued_playback_update` | desktop-only by nature | test and automation hooks of the desktop app | n/a |
| `automation_search_controls_complete` | desktop-only by nature | test and automation hooks of the desktop app | n/a |
| `automation_search_ui_complete` | desktop-only by nature | test and automation hooks of the desktop app | n/a |
| `automation_ui_navigation_complete` | desktop-only by nature | test and automation hooks of the desktop app | n/a |
| `browse_directory_browser` | shared tool | browse_directory (adapted) | adapter reshapes arguments or result |
| `browse_remote_album_tracks` | shared tool | get_remote_album_tracks (exact) | pass-through |
| `browse_remote_artist` | shared tool | get_remote_artist (exact) | pass-through |
| `browse_remote_artist_tracks` | shared tool | browse_remote_artist_tracks (exact) | pass-through |
| `browse_remote_playlist` | shared tool | get_remote_playlist (exact) | pass-through |
| `browse_soulseek_directory` | shared tool | browse_soulseek_directory (exact) | pass-through |
| `browse_spotify_track` | shared tool | browse_spotify_track (exact) | pass-through |
| `browse_youtube_channel_videos` | shared tool | browse_youtube_channel_videos (exact) | pass-through |
| `cache_artwork` | browser-local | answered in the page | n/a |
| `cache_asset_artwork` | empty result | no server equivalent | n/a |
| `cached_spotify_artist_ref` | shared tool | cached_spotify_artist_ref (exact) | pass-through |
| `cancel_backup_job` | shared tool | cancel_backup_job (exact) | pass-through |
| `cancel_directory_browser_scan` | shared tool | cancel_directory_scan (exact) | pass-through |
| `cancel_directory_browser_sort_availability` | shared tool | cancel_directory_sort_availability (exact) | pass-through |
| `cancel_download` | shared tool | cancel_download (exact) | pass-through |
| `cancel_local_waveform_analysis` | shared tool | cancel_waveform_analysis (exact) | pass-through |
| `cancel_loudness_analysis` | shared tool | cancel_loudness_analysis (exact) | pass-through |
| `cancel_organize_downloads` | shared tool | cancel_organize_downloads (exact) | pass-through |
| `cancel_playback_resolution` | empty result | no server equivalent | n/a |
| `cancel_playing_track_identification` | shared tool | cancel_playing_track_identification (exact) | pass-through |
| `cancel_public_spotify_duration_repair` | shared tool | cancel_public_spotify_duration_repair (result unwrapped) | pass-through arguments, result unwrapped |
| `cancel_remote_playlist_import` | shared tool | cancel_remote_playlist_import (exact) | pass-through |
| `cancel_remote_read` | empty result | no server equivalent | n/a |
| `cancel_selected_asset_analysis` | shared tool | cancel_selected_analysis (adapted) | adapter reshapes arguments or result |
| `cancel_selected_stream_analysis` | shared tool | cancel_selected_analysis (adapted) | adapter reshapes arguments or result |
| `cancel_slskd_search` | shared tool | cancel_slskd_search (exact) | pass-through |
| `catalog_artist_corroborate` | shared tool | catalog_artist_corroborate (adapted) | adapter reshapes arguments or result |
| `catalog_artist_crosswalk` | shared tool | catalog_artist_crosswalk (exact) | pass-through |
| `catalog_artist_suggestions` | shared tool | catalog_artist_suggestions (exact) | pass-through |
| `catalog_search_identity_links` | shared tool | catalog_search_identity_links (exact) | pass-through |
| `catalog_search_release_links` | shared tool | catalog_search_release_links (exact) | pass-through |
| `catalog_search_verified_playback_links` | shared tool | catalog_search_verified_playback_links (exact) | pass-through |
| `check_dependencies` | empty result | no server equivalent | n/a |
| `check_downloads_page` | shared tool | check_downloads_page (exact) | pass-through |
| `check_library_files` | shared tool | check_library_files (exact) | pass-through |
| `choose_backup_restore_root` | desktop-only by nature | native file or folder dialogs | n/a |
| `choose_backup_schedule_destination` | desktop-only by nature | native file or folder dialogs | n/a |
| `choose_directory_browser_root` | desktop-only by nature | native file or folder dialogs | n/a |
| `choose_music_directory` | desktop-only by nature | native file or folder dialogs | n/a |
| `choose_play_anyway_source` | shared tool | choose_play_anyway_source (exact) | pass-through |
| `clear_playback_diagnostics` | shared tool | clear_playback_diagnostics (exact) | pass-through |
| `clear_playback_history` | desktop-only by nature | destructive or local-only (the server refuses them from the network) | n/a |
| `complete_release_setup` | shared tool | complete_release_setup (exact) | pass-through |
| `confirm_managed_provider_account` | desktop-only by nature | opens a provider sign-in window on the machine running Burrata | n/a |
| `connect_remote_playlist_provider` | shared tool | connect_remote_playlist_provider (exact) | pass-through |
| `consume_import_drop` | desktop-only by nature | operating system integration | n/a |
| `control_download_watch` | shared tool | control_download_watch (exact) | pass-through |
| `count_assets` | shared tool | count_assets (exact) | pass-through |
| `create_backup` | shared tool | create_backup (exact) | pass-through |
| `create_collection` | shared tool | create_collection (exact) | pass-through |
| `create_share_invite` | shared tool | create_share_invite (exact) | pass-through |
| `create_track_bookmark` | shared tool | create_track_bookmark (exact) | pass-through |
| `create_youtube_handoff_pairing_code` | desktop-only by nature | operating system integration | n/a |
| `delete_collection` | shared tool | delete_collection (exact) | pass-through |
| `delete_track_bookmark` | shared tool | delete_track_bookmark (result unwrapped) | pass-through arguments, result unwrapped |
| `detect_playing_track_segment` | shared tool | detect_playing_track_segment (adapted) | adapter reshapes arguments or result |
| `disconnect_remote_playlist_provider` | shared tool | disconnect_remote_playlist_provider (exact) | pass-through |
| `dismiss_enrichment_suggestion` | shared tool | dismiss_enrichment_suggestion (exact) | pass-through |
| `edit_radio_station_url` | shared tool | edit_radio_station_url (result unwrapped) | pass-through arguments, result unwrapped |
| `enqueue_download` | shared tool | enqueue_download (result unwrapped) | pass-through arguments, result unwrapped |
| `enrich_chapters` | shared tool | enrich_chapters (exact) | pass-through |
| `enrich_import_track` | shared tool | enrich_import_track (exact) | pass-through |
| `enrich_search_result` | shared tool | enrich_search_result (adapted) | adapter reshapes arguments or result |
| `enrich_youtube_track` | shared tool | enrich_youtube_track (exact) | pass-through |
| `estimate_backup` | shared tool | estimate_backup (exact) | pass-through |
| `export_backup_settings` | desktop-only by nature | native file or folder dialogs | n/a |
| `export_current_track_lyrics_text` | browser-local | answered in the page | n/a |
| `export_mp3` | shared tool | export_mp3 (exact) | pass-through |
| `export_playback_diagnostics` | desktop-only by nature | native file or folder dialogs | n/a |
| `export_portable_playlist` | browser-local | answered in the page | n/a |
| `factory_reset` | desktop-only by nature | destructive or local-only (the server refuses them from the network) | n/a |
| `filter_owned_for_download` | shared tool | filter_owned_for_download (exact) | pass-through |
| `find_candidates` | shared tool | search_audio_sources (result unwrapped) | pass-through arguments, result unwrapped |
| `find_download_candidates` | shared tool | find_download_candidates (result unwrapped) | pass-through arguments, result unwrapped |
| `find_soulseek_album_candidates` | shared tool | find_soulseek_album_candidates (exact) | pass-through |
| `get_active_backup_job` | shared tool | get_backup_job (result unwrapped) | pass-through arguments, result unwrapped |
| `get_analysis_status` | shared tool | analysis_status (adapted) | adapter reshapes arguments or result |
| `get_analysis_status_for_assets` | empty result | no server equivalent | n/a |
| `get_artist_artwork` | shared tool | get_artist_artwork (exact) | pass-through |
| `get_artist_collaborations` | shared tool | get_artist_collaborations (exact) | pass-through |
| `get_artist_discography` | shared tool | get_artist_discography (exact) | pass-through |
| `get_artist_overrides` | shared tool | get_artist_overrides (exact) | pass-through |
| `get_artist_profile` | shared tool | get_artist_profile (exact) | pass-through |
| `get_artist_releases` | shared tool | get_artist_releases (exact) | pass-through |
| `get_artist_top_tracks` | shared tool | get_artist_top_tracks (exact) | pass-through |
| `get_artist_tracks` | shared tool | get_artist_tracks (exact) | pass-through |
| `get_asset_by_id` | shared tool | get_asset_by_id (exact) | pass-through |
| `get_automation_status` | desktop-only by nature | test and automation hooks of the desktop app | n/a |
| `get_autotag_jobs` | shared tool | get_autotag_status (adapted) | adapter reshapes arguments or result |
| `get_autotag_settings` | shared tool | get_autotag_settings (exact) | pass-through |
| `get_backup_frontend_preferences` | desktop-only by nature | destructive or local-only (the server refuses them from the network) | n/a |
| `get_backup_job` | shared tool | get_backup_job (result unwrapped) | pass-through arguments, result unwrapped |
| `get_backup_playback_restore` | desktop-only by nature | destructive or local-only (the server refuses them from the network) | n/a |
| `get_backup_schedule` | shared tool | get_backup_schedule (exact) | pass-through |
| `get_browser_status` | desktop-only by nature | watches the machine running Burrata (browser companion, playlist folder watcher); the UI asks only when supported | n/a |
| `get_cached_stream_analysis` | shared tool | get_cached_stream_analysis (exact) | pass-through |
| `get_cached_stream_media_analysis` | shared tool | get_cached_stream_media_analysis (exact) | pass-through |
| `get_cached_track_album` | shared tool | get_cached_track_album (adapted) | adapter reshapes arguments or result |
| `get_chart` | shared tool | get_chart (exact) | pass-through |
| `get_chart_memberships` | shared tool | get_chart_memberships (result unwrapped) | pass-through arguments, result unwrapped |
| `get_connections` | shared tool | get_connections (exact) | pass-through |
| `get_current_track_lyrics` | shared tool | get_lyrics (adapted) | adapter reshapes arguments or result |
| `get_current_youtube_transcript` | shared tool | load_youtube_transcript (exact) | pass-through |
| `get_diagnostics` | empty result | no server equivalent | n/a |
| `get_directory_browser_scan` | shared tool | get_directory_scan (exact) | pass-through |
| `get_directory_browser_sort_availability` | shared tool | get_directory_sort_availability (exact) | pass-through |
| `get_factory_reset_status` | desktop-only by nature | destructive or local-only (the server refuses them from the network) | n/a |
| `get_history_mirror_options` | shared tool | get_history_mirror_options (exact) | pass-through |
| `get_lastfm_top_track_artwork` | shared tool | get_lastfm_top_track_artwork (adapted) | adapter reshapes arguments or result |
| `get_library_entity` | shared tool | get_library_entity (exact) | pass-through |
| `get_library_track_membership` | shared tool | get_library_track_membership (exact) | pass-through |
| `get_live_playback_estimates` | shared tool | get_live_playback_estimates (exact) | pass-through |
| `get_local_waveform_analysis` | shared tool | get_waveform_analysis (adapted) | adapter reshapes arguments or result |
| `get_local_waveform_analysis_status` | shared tool | get_waveform_analysis (exact) | pass-through |
| `get_loudness_analysis_status` | shared tool | get_loudness_analysis_status (exact) | pass-through |
| `get_loudness_settings` | shared tool | get_loudness_settings (exact) | pass-through |
| `get_managed_provider_session_status` | shared tool | get_managed_provider_session_status (exact) | pass-through |
| `get_managed_slskd_download_settings` | shared tool | get_managed_slskd_download_settings (exact) | pass-through |
| `get_mpv_status` | desktop-only by nature | operating system integration | n/a |
| `get_musicbrainz_recording_credits` | shared tool | get_musicbrainz_recording_credits (exact) | pass-through |
| `get_network_share` | shared tool | get_network_share (exact) | pass-through |
| `get_organize_downloads` | shared tool | get_organize_downloads (exact) | pass-through |
| `get_party` | shared tool | get_party (party tool) | pass-through |
| `get_playback_diagnostics_status` | shared tool | get_playback_diagnostics_status (exact) | pass-through |
| `get_playback_snapshot` | shared tool | get_playback_snapshot (exact) | pass-through |
| `get_playback_waveform` | shared tool | get_playback_waveform (exact) | pass-through |
| `get_playing_track_detections` | shared tool | get_track_detections (adapted) | adapter reshapes arguments or result |
| `get_playlist_artwork` | shared tool | get_playlist_artwork (exact) | pass-through |
| `get_playlist_enrichment_status` | shared tool | get_playlist_enrichment_status (exact) | pass-through |
| `get_playlist_hierarchy` | shared tool | get_playlist_hierarchy (exact) | pass-through |
| `get_playlist_mirror_options` | shared tool | get_playlist_mirror_options (exact) | pass-through |
| `get_playlist_preferences` | shared tool | get_playlist_preferences (exact) | pass-through |
| `get_radio_history_setting` | shared tool | get_radio_history_setting (exact) | pass-through |
| `get_radio_playlist_option` | shared tool | get_radio_playlist_option (exact) | pass-through |
| `get_radio_song_track` | shared tool | get_radio_song_track (exact) | pass-through |
| `get_radio_stations` | shared tool | list_radio_stations (result unwrapped) | pass-through (the tool wraps the stations; the UI reads the array) |
| `get_release_editions` | shared tool | get_release_editions (adapted) | adapter reshapes arguments or result |
| `get_release_setup` | shared tool | get_release_setup (exact) | pass-through |
| `get_release_tracks` | shared tool | get_release_tracks (adapted) | adapter reshapes arguments or result |
| `get_relocate_assets_undo` | shared tool | get_relocate_assets_undo (exact) | pass-through |
| `get_remote_playlist_import_job` | shared tool | get_remote_playlist_import_job (exact) | pass-through |
| `get_remote_playlist_sync_preview` | shared tool | get_playlist_sync_preview (exact) | pass-through |
| `get_restore_work_policy` | desktop-only by nature | destructive or local-only (the server refuses them from the network) | n/a |
| `get_saved_track_detections` | shared tool | get_track_detections (adapted) | adapter reshapes arguments or result |
| `get_selected_asset_analysis` | shared tool | get_selected_analysis (adapted) | adapter reshapes arguments or result |
| `get_selected_stream_analysis` | shared tool | get_selected_analysis (adapted) | adapter reshapes arguments or result |
| `get_settings` | shared tool | get_settings (exact) | pass-through |
| `get_sidebar_layout` | shared tool | get_sidebar_layout (exact) | pass-through |
| `get_slskd_search` | shared tool | get_slskd_search (exact) | pass-through |
| `get_slskd_shares` | shared tool | get_slskd_shares (exact) | pass-through |
| `get_song_radio` | shared tool | get_song_radio (adapted) | adapter reshapes arguments or result |
| `get_station_details` | shared tool | get_station_details (exact) | pass-through |
| `get_track_details` | shared tool | get_track_details (exact) | pass-through |
| `get_track_library_summary` | shared tool | get_track_library_summary (exact) | pass-through |
| `get_tracks` | shared tool | get_tracks (exact) | pass-through |
| `identify_playing_track` | shared tool | identify_playing_track (exact) | pass-through |
| `identify_radio_station` | shared tool | identify_radio_station (adapted) | adapter reshapes arguments or result |
| `import_local_file` | desktop-only by nature | native file or folder dialogs | n/a |
| `import_local_playlist` | desktop-only by nature | native file or folder dialogs | n/a |
| `import_onetagger_discogs` | shared tool | import_onetagger_discogs (exact) | pass-through |
| `import_remote_playlists` | shared tool | import_remote_playlists (exact) | pass-through |
| `inspect_backup` | desktop-only by nature | native file or folder dialogs | n/a |
| `inspect_backup_settings` | desktop-only by nature | native file or folder dialogs | n/a |
| `inspect_candidate` | shared tool | inspect_audio_source (result unwrapped) | pass-through arguments, result unwrapped |
| `inspect_youtube_source` | shared tool | inspect_youtube_source (exact) | pass-through |
| `list_all_track_bookmarks` | shared tool | list_track_bookmarks (exact) | pass-through |
| `list_artist_local_assets_page` | shared tool | list_artist_local_assets_page (exact) | pass-through |
| `list_asset_presence_for_paths` | desktop-only by nature | uses file paths of the machine running Burrata (a web client never holds them) | n/a |
| `list_assets` | shared tool | list_assets (exact) | pass-through |
| `list_assets_by_ids` | shared tool | list_assets_by_ids (exact) | pass-through |
| `list_assets_for_paths` | desktop-only by nature | uses file paths of the machine running Burrata (a web client never holds them) | n/a |
| `list_browser_imports` | shared tool | list_browser_imports (exact) | pass-through |
| `list_collections` | shared tool | list_collections (exact) | pass-through |
| `list_deleted_collections` | shared tool | list_deleted_collections (result unwrapped) | pass-through arguments, result unwrapped |
| `list_directory_browser_children` | shared tool | list_directory_children (exact) | pass-through |
| `list_directory_browser_roots` | shared tool | list_directory_roots (adapted) | adapter reshapes arguments or result |
| `list_download_watches` | shared tool | list_download_watches (result unwrapped) | pass-through arguments, result unwrapped |
| `list_enrichment_suggestions` | shared tool | list_enrichment_suggestions (exact) | pass-through |
| `list_favorite_track_ids` | shared tool | list_favorite_track_ids (exact) | pass-through |
| `list_genres` | shared tool | list_genres (exact) | pass-through |
| `list_jobs` | empty result | no server equivalent | n/a |
| `list_library_albums_for_track` | shared tool | list_library_albums_for_track (exact) | pass-through |
| `list_library_entities` | shared tool | ui_list_library_entities (exact) | pass-through |
| `list_library_entity_tracks` | shared tool | list_library_entity_tracks (exact) | pass-through |
| `list_local_album_matches` | shared tool | list_local_album_matches (exact) | pass-through |
| `list_radio_playlist_targets` | shared tool | list_radio_playlist_targets (exact) | pass-through |
| `list_release_owned_tracks` | shared tool | list_release_owned_tracks (exact) | pass-through |
| `list_remote_playlist_bindings` | shared tool | list_remote_playlist_bindings (result unwrapped) | pass-through arguments, result unwrapped |
| `list_remote_playlists` | shared tool | list_remote_playlists (exact) | pass-through |
| `list_search_sources` | shared tool | list_search_sources (exact) | pass-through |
| `list_snapshots` | shared tool | list_snapshots (exact) | pass-through |
| `list_track_bookmarks` | shared tool | list_track_bookmarks (result unwrapped) | pass-through arguments, result unwrapped |
| `list_track_files` | shared tool | list_track_files (exact) | pass-through |
| `list_track_files_for_recordings` | shared tool | list_track_files_for_recordings (exact) | pass-through |
| `list_track_info_files` | shared tool | list_track_info_files (exact) | pass-through |
| `list_track_prefix` | shared tool | list_track_prefix (exact) | pass-through |
| `list_tracks` | shared tool | list_tracks (exact) | pass-through |
| `list_tracks_page` | shared tool | ui_list_tracks_page (exact) | pass-through |
| `load_browser_import` | shared tool | load_browser_import (exact) | pass-through |
| `load_snapshot` | shared tool | load_snapshot (exact) | pass-through |
| `load_youtube_video_description` | shared tool | load_youtube_video_description (exact) | pass-through |
| `local_ownership` | shared tool | local_ownership (exact) | pass-through |
| `locate_missing_track_file` | shared tool | locate_missing_track_file (exact) | pass-through |
| `lookup_media_context` | shared tool | lookup_media_context (adapted) | adapter reshapes arguments or result |
| `lookup_recording_artwork` | shared tool | lookup_recording_artwork (exact) | pass-through |
| `match_artist_playback_sources` | shared tool | match_artist_playback_sources (exact) | pass-through |
| `merge_recordings` | shared tool | merge_recordings (exact) | pass-through |
| `migrate_native_playback` | desktop-only by nature | operating system integration | n/a |
| `migrate_radio_songs` | shared tool | migrate_radio_songs (exact) | pass-through |
| `move_playlist_entry` | shared tool | move_playlist_entry (result unwrapped) | pass-through arguments, result unwrapped |
| `notes_album_summaries` | shared tool | notes_album_summaries (exact) | pass-through |
| `notes_delete` | shared tool | delete_note (exact) | pass-through |
| `notes_get` | shared tool | get_notes (exact) | pass-through |
| `notes_list` | shared tool | list_notes (exact) | pass-through |
| `notes_markers` | shared tool | notes_markers (exact) | pass-through |
| `notes_set` | shared tool | set_note (exact) | pass-through |
| `open_external_url` | browser-local | answered in the page | n/a |
| `open_in_file_manager` | desktop-only by nature | operating system integration | n/a |
| `open_in_mpv` | desktop-only by nature | operating system integration | n/a |
| `party_block_guest` | shared tool | party_block_guest (party tool) | pass-through |
| `party_end` | shared tool | party_end (party tool) | pass-through |
| `party_start` | shared tool | party_start (party tool) | pass-through |
| `pick_directory` | desktop-only by nature | native file or folder dialogs | n/a |
| `pick_import_audio_sources` | desktop-only by nature | native file or folder dialogs | n/a |
| `place_imported_playlist_items` | shared tool | place_imported_playlist_items (exact) | pass-through |
| `playback_command` | shared tool | playback_command (exact) | pass-through |
| `playlist_watcher_running` | desktop-only by nature | watches the machine running Burrata (browser companion, playlist folder watcher); the UI asks only when supported | n/a |
| `poll_radio_station` | shared tool | poll_radio_station (exact) | pass-through |
| `poll_search_source` | shared tool | poll_search_source (exact) | pass-through |
| `prepare_download_match_identity` | shared tool | prepare_download_match_identity (exact) | pass-through |
| `prepare_search_result_sources` | shared tool | prepare_search_result_sources (adapted) | adapter reshapes arguments or result |
| `preview_backup_restore` | shared tool | preview_backup_restore (exact) | pass-through |
| `preview_collection_import` | shared tool | preview_collection_import (exact) | pass-through |
| `preview_history_playlist_export` | shared tool | preview_history_playlist_export (exact) | pass-through |
| `preview_import_tracks` | shared tool | preview_import_tracks (exact) | pass-through |
| `preview_local_audio_import` | desktop-only by nature | native file or folder dialogs | n/a |
| `preview_organize_downloads` | shared tool | preview_organize_downloads (exact) | pass-through |
| `preview_portable_playlist_export` | shared tool | preview_portable_playlist_export (exact) | pass-through |
| `preview_portable_playlist_import` | shared tool | preview_portable_playlist_import (exact) | pass-through |
| `preview_relocate_assets` | shared tool | preview_relocate_assets (exact) | pass-through |
| `preview_restored_playlist_sync` | desktop-only by nature | destructive or local-only (the server refuses them from the network) | n/a |
| `preview_unsorted_library_entries` | shared tool | preview_unsorted_library_entries (exact) | pass-through |
| `public_spotify_duration_repair_running` | shared tool | public_spotify_duration_repair_running (result unwrapped) | pass-through arguments, result unwrapped |
| `queue_download_watch` | shared tool | queue_download_watch (result unwrapped) | pass-through arguments, result unwrapped |
| `read_analysis_cache_record` | shared tool | read_analysis_cache_record (exact) | pass-through |
| `read_cached_artwork_display` | desktop-only by nature | native file or folder dialogs | n/a |
| `redownload_legacy_chapters` | shared tool | redownload_legacy_chapters (exact) | pass-through |
| `refresh_remote_playlist_binding` | shared tool | refresh_remote_playlist (exact) | pass-through |
| `register_browser_host` | desktop-only by nature | operating system integration | n/a |
| `register_chapter_track` | shared tool | register_chapter_track (exact) | pass-through |
| `relocate_assets` | shared tool | relocate_assets (exact) | pass-through |
| `remember_track_album_choice` | shared tool | remember_track_album_choice (adapted) | adapter reshapes arguments or result |
| `remote_audio_control` | desktop-only by nature | desktop remote mode plumbing (a browser is already a remote client) | n/a |
| `remote_audio_load` | desktop-only by nature | desktop remote mode plumbing (a browser is already a remote client) | n/a |
| `remote_audio_preload` | desktop-only by nature | desktop remote mode plumbing (a browser is already a remote client) | n/a |
| `remote_events_close` | desktop-only by nature | desktop remote mode plumbing (a browser is already a remote client) | n/a |
| `remote_events_open` | desktop-only by nature | desktop remote mode plumbing (a browser is already a remote client) | n/a |
| `remote_forget` | desktop-only by nature | desktop remote mode plumbing (a browser is already a remote client) | n/a |
| `remote_http` | desktop-only by nature | desktop remote mode plumbing (a browser is already a remote client) | n/a |
| `remote_pair` | desktop-only by nature | desktop remote mode plumbing (a browser is already a remote client) | n/a |
| `remote_parse_pairing` | desktop-only by nature | desktop remote mode plumbing (a browser is already a remote client) | n/a |
| `remote_playlist_connection_status` | shared tool | remote_playlist_connection_status (exact) | pass-through |
| `remote_probe_fingerprint` | desktop-only by nature | desktop remote mode plumbing (a browser is already a remote client) | n/a |
| `remote_proxy_base` | desktop-only by nature | desktop remote mode plumbing (a browser is already a remote client) | n/a |
| `remote_set_enabled` | desktop-only by nature | desktop remote mode plumbing (a browser is already a remote client) | n/a |
| `remote_status` | desktop-only by nature | desktop remote mode plumbing (a browser is already a remote client) | n/a |
| `remove_directory_browser_root` | shared tool | remove_directory_root (exact) | pass-through |
| `remove_from_collection` | shared tool | remove_from_collection (exact) | pass-through |
| `remove_library_entity_save` | shared tool | remove_library_entity_save (exact) | pass-through |
| `remove_managed_slskd_share` | shared tool | remove_managed_slskd_share (exact) | pass-through |
| `remove_missing_downloads` | shared tool | remove_missing_downloads (result unwrapped) | pass-through arguments, result unwrapped |
| `remove_missing_track_file_record` | shared tool | remove_missing_track_file_record (exact) | pass-through |
| `remove_radio_station` | shared tool | remove_radio_station (result unwrapped) | pass-through arguments, result unwrapped |
| `remove_unsorted_library_entries` | shared tool | remove_unsorted_library_entries (exact) | pass-through |
| `rename_collection` | shared tool | rename_collection (exact) | pass-through |
| `rename_radio_station` | shared tool | rename_radio_station (result unwrapped) | pass-through arguments, result unwrapped |
| `render_history_playlist_export` | shared tool | render_history_playlist_export (result unwrapped) | pass-through arguments, result unwrapped |
| `render_portable_playlist_export` | shared tool | render_portable_playlist_export (result unwrapped) | pass-through arguments, result unwrapped |
| `repair_download_source_tags` | shared tool | repair_download_source_tags (exact) | pass-through |
| `repair_soulseek_metadata` | shared tool | repair_soulseek_metadata (exact) | pass-through |
| `repair_spotify_durations_public` | shared tool | repair_spotify_durations_public (exact) | pass-through |
| `request_browser_import` | shared tool | request_browser_import (result unwrapped) | pass-through arguments, result unwrapped |
| `rescan_slskd_shares` | shared tool | rescan_slskd_shares (exact) | pass-through |
| `reset_application_settings` | desktop-only by nature | destructive or local-only (the server refuses them from the network) | n/a |
| `resolve_artist_biography_entities` | shared tool | resolve_artist_biography_entities (exact) | pass-through |
| `resolve_bandcamp_artist_alias` | shared tool | resolve_bandcamp_artist_alias (exact) | pass-through |
| `resolve_classical_work_composer` | shared tool | resolve_classical_work_composer (exact) | pass-through |
| `resolve_portable_playback_candidate` | shared tool | resolve_portable_playback_candidate (adapted) | adapter reshapes arguments or result |
| `resolve_radio_song` | shared tool | resolve_radio_song (adapted) | adapter reshapes arguments or result |
| `resolve_radio_station_artwork` | shared tool | resolve_radio_station_artwork (exact) | pass-through |
| `resolve_radio_station_artwork_large` | shared tool | resolve_radio_station_artwork_large (exact) | pass-through |
| `resolve_recording_metadata` | shared tool | resolve_recording_metadata (adapted) | adapter reshapes arguments or result |
| `resolve_track_album` | shared tool | resolve_track_album (adapted) | adapter reshapes arguments or result |
| `restore_backup` | desktop-only by nature | destructive or local-only (the server refuses them from the network) | n/a |
| `restore_collection` | shared tool | restore_collection (exact) | pass-through |
| `resume_playlist_mirror` | shared tool | resume_playlist_mirror (exact) | pass-through |
| `resume_reviewed_restored_playlist_sync` | desktop-only by nature | destructive or local-only (the server refuses them from the network) | n/a |
| `retry_autotag` | shared tool | retry_autotag (exact) | pass-through |
| `retry_download` | shared tool | retry_download (exact) | pass-through |
| `retry_import_failures` | shared tool | retry_import_failures (exact) | pass-through |
| `review_autotag_candidate` | shared tool | review_autotag_candidate (result unwrapped) | pass-through arguments, result unwrapped |
| `review_restored_automatic_work` | desktop-only by nature | destructive or local-only (the server refuses them from the network) | n/a |
| `save_autotag_settings` | shared tool | save_autotag_settings (exact) | pass-through |
| `save_connections` | shared tool | save_connections (exact) | pass-through |
| `save_current_track_lyrics_to_file` | desktop-only by nature | native file or folder dialogs | n/a |
| `save_library_album` | shared tool | save_library_album (exact) | pass-through |
| `save_library_artist` | shared tool | save_library_artist (exact) | pass-through |
| `save_library_tracks` | shared tool | save_library_tracks (exact) | pass-through |
| `save_managed_slskd_download_settings` | shared tool | save_managed_slskd_download_settings (exact) | pass-through |
| `save_playlist_hierarchy` | shared tool | save_playlist_hierarchy (exact) | pass-through |
| `save_settings` | browser-local | answered in the page | n/a |
| `save_sidebar_layout` | shared tool | save_sidebar_layout (exact) | pass-through |
| `scan_local_playlists` | desktop-only by nature | native file or folder dialogs | n/a |
| `search_albums` | shared tool | search_albums (exact) | pass-through |
| `search_artists` | shared tool | search_artists (adapted) | adapter reshapes arguments or result |
| `search_current_track_lyric_candidates` | shared tool | search_lyric_candidates (adapted) | adapter reshapes arguments or result |
| `search_playback_history` | shared tool | search_playback_history (adapted) | adapter reshapes arguments or result |
| `search_radio_stations` | shared tool | search_radio_stations (result unwrapped) | pass-through (the tool wraps the stations; the UI reads the array) |
| `search_remote_playlist_writeback_candidates` | shared tool | search_remote_playlist_writeback_candidates (exact) | pass-through |
| `search_remote_playlists` | shared tool | search_remote_playlists (exact) | pass-through |
| `search_source` | shared tool | search_source (exact) | pass-through |
| `search_tracks` | shared tool | search_tracks (adapted) | adapter reshapes arguments or result |
| `seed_subsonic` | desktop-only by nature | operating system integration | n/a |
| `select_current_track_lyric_candidate` | shared tool | select_lyric_candidate (adapted) | adapter reshapes arguments or result |
| `set_artist_override` | shared tool | set_artist_override (exact) | pass-through |
| `set_automation_frontend_ready` | desktop-only by nature | test and automation hooks of the desktop app | n/a |
| `set_automation_permissions` | desktop-only by nature | test and automation hooks of the desktop app | n/a |
| `set_backup_schedule` | shared tool | set_backup_schedule (exact) | pass-through |
| `set_disposition` | shared tool | set_disposition (adapted) | adapter reshapes arguments or result |
| `set_favorite` | shared tool | set_favorite (exact) | pass-through |
| `set_favorites_playlist` | shared tool | set_favorites_playlist (exact) | pass-through |
| `set_history_mirror_options` | shared tool | set_history_mirror_options (exact) | pass-through |
| `set_import_playback_mode` | shared tool | set_import_playback_mode (exact) | pass-through |
| `set_local_album_match` | shared tool | set_local_album_match (exact) | pass-through |
| `set_loudness_settings` | shared tool | set_loudness_settings (exact) | pass-through |
| `set_network_share` | desktop-only by nature | destructive or local-only (the server refuses them from the network) | n/a |
| `set_now_playing_fullscreen` | desktop-only by nature | operating system integration | n/a |
| `set_party_settings` | shared tool | set_party_settings (party tool) | pass-through |
| `set_playback_diagnostics_enabled` | shared tool | set_playback_diagnostics_enabled (exact) | pass-through |
| `set_playing_track_detection_enabled` | shared tool | set_track_detection_enabled (adapted) | adapter reshapes arguments or result |
| `set_playlist_enrichment_enabled` | shared tool | set_playlist_enrichment_enabled (exact) | pass-through |
| `set_playlist_mirror_options` | shared tool | set_playlist_mirror_options (exact) | pass-through |
| `set_playlist_shortcut` | shared tool | set_playlist_shortcut (exact) | pass-through |
| `set_playlist_shortcut_binding` | shared tool | set_playlist_shortcut_binding (exact) | pass-through |
| `set_preferred_track_file` | shared tool | set_preferred_track_file (exact) | pass-through |
| `set_radio_history_setting` | shared tool | set_radio_history_setting (exact) | pass-through |
| `set_radio_playlist_option` | shared tool | set_radio_playlist_option (exact) | pass-through |
| `set_radio_recognition` | shared tool | set_radio_recognition (exact) | pass-through |
| `set_remote_playlist_write_sync_enabled` | shared tool | set_remote_playlist_write_sync_enabled (exact) | pass-through |
| `start_directory_browser_scan` | shared tool | start_directory_scan (exact) | pass-through |
| `start_directory_browser_sort_availability` | shared tool | start_directory_sort_availability (exact) | pass-through |
| `start_local_waveform_analysis` | shared tool | start_waveform_analysis (adapted) | adapter reshapes arguments or result |
| `start_loudness_analysis` | shared tool | start_loudness_analysis (adapted) | adapter reshapes arguments or result |
| `start_managed_provider_background` | desktop-only by nature | opens a provider sign-in window on the machine running Burrata | n/a |
| `start_managed_provider_login` | desktop-only by nature | opens a provider sign-in window on the machine running Burrata | n/a |
| `start_organize_downloads` | shared tool | start_organize_downloads (exact) | pass-through |
| `start_selected_asset_analysis` | shared tool | start_selected_analysis (adapted) | adapter reshapes arguments or result |
| `start_selected_stream_analysis` | shared tool | start_selected_analysis (adapted) | adapter reshapes arguments or result |
| `start_slskd_search` | shared tool | start_slskd_search (result unwrapped) | pass-through arguments, result unwrapped |
| `start_stream_media_analysis` | shared tool | start_stream_media_analysis (exact) | pass-through |
| `stop_managed_provider_session` | desktop-only by nature | opens a provider sign-in window on the machine running Burrata | n/a |
| `submit_backup_checkpoint` | desktop-only by nature | destructive or local-only (the server refuses them from the network) | n/a |
| `sync_playlists` | empty result | no server equivalent | n/a |
| `take_launch_spotify_link` | desktop-only by nature | operating system integration | n/a |
| `test_connections` | shared tool | test_connections (exact) | pass-through |
| `translate_current_track_lyrics` | shared tool | translate_lyrics (adapted) | adapter reshapes arguments or result |
| `undo_enrichment` | shared tool | undo_enrichment (exact) | pass-through |
| `undo_relocate_assets` | shared tool | undo_relocate_assets (exact) | pass-through |
| `unregister_browser_host` | desktop-only by nature | operating system integration | n/a |
| `update_track` | shared tool | update_track (result unwrapped) | pass-through arguments, result unwrapped |
| `update_track_bookmark` | shared tool | update_track_bookmark (exact) | pass-through |
| `verify_spotify_album_membership` | shared tool | verify_spotify_album_membership (adapted) | adapter reshapes arguments or result |
| `write_analysis_cache_record` | shared tool | write_analysis_cache_record (exact) | pass-through |
| `youtube_support_check` | shared tool | check_youtube_support_update (exact) | pass-through |
| `youtube_support_diagnose` | shared tool | diagnose_youtube_support (exact) | pass-through |
| `youtube_support_rollback` | shared tool | rollback_youtube_support (exact) | pass-through |
| `youtube_support_set_auto_update` | shared tool | set_youtube_support_auto_update (exact) | pass-through |
| `youtube_support_status` | shared tool | get_youtube_support_status (exact) | pass-through |
| `youtube_support_update` | shared tool | update_youtube_support (exact) | pass-through |

## Design note: host-path commands (local_ownership, filter_owned_for_download, list_assets_for_paths, list_asset_presence_for_paths)

These take absolute paths of the machine running the UI and ask which files the library already owns.
In web and Android mode the UI's paths are meaningless to the server, and the server must never return host paths.

Decision:
- Core logic stays in one shared function that takes a set of identifiers and returns ownership, not paths. The desktop commands keep accepting paths and translate them to library asset ids before calling that function.
- The server tools take `assetIds` or `trackIds` (never paths) and return `{id, owned, assetId}` rows. The HTTP adapter sends ids from the rows the UI already holds; when the UI holds only a path (a desktop folder pick), the feature is desktop-only by nature and is hidden in web and Android.
- Scope is read; the tools are not guest-allowed; no CacheWrite, so they go in the CLI `PURE_READ_TOOLS` list.
- Implementation waits on this being agreed with the second agent, who owns downloads and imports; until then these four remain open and are listed under "open" in the ledger.

## Radio songs (shared step)

`crates/burrata-service/src/radio_song.rs` resolves an unverified radio song to one confident catalog recording (MusicBrainz first, Deezer as the no-account fallback), links it back to the radio observation, and `migrate_saved` merges existing saved radio songs into their recordings (favorites and playlists kept). The identity policy is unchanged. Songs that match nothing stay as they are; playing one shows the existing failure notice with "Choose a source". Used on like, save, queue and play in every device; the UI also runs `migrate_radio_songs` once, 30 s after start.

## Media servers

`browse_jellyfin`, `refresh_jellyfin`, `browse_subsonic` and `refresh_subsonic` are shared tools; the desktop commands call them (`service_tool`). The server sessions stay in the app behind `ServerLibraryHost` (like the playback guard, a host seam: the session, keyring and streaming leases are app state). Unsaved `jellyfin:`/`subsonic:` ids resolve on demand in `AutomationService::playback_tracks` through `Service::catalog_track`; tests: `server_library::tests` (fake host, arguments and errors), `an_unsaved_jellyfin_id_resolves_from_the_server_then_the_cache` (mock Jellyfin server: server first, then cache, foreign account/protocol refused).

## Dual-path harness (one source for both sides)

`crates/burrata-service/data/ui-requests.json` holds the four track kinds (library, catalog-only, radio song, local file) and the UI arguments for each migrated command. `src/lib/dual-path.ts` and `dual-path.test.ts` read it: the web mapping must send each request unchanged to the right tool with no descriptor lost (`compareFlow`, `descriptorLoss`). `crates/burrata-daemon/tests/one_path.rs` reads the same file and sends each request through HTTP (nulls dropped) and through the in-process call the desktop makes (typed arguments serialised again) on two identical stores, and requires the same answer. Add a command by adding one entry to the JSON. Mapping shape `result` means arguments pass through and only the result is unwrapped.


## Current state (refresh at claude-web-gaps)

The vitest "one path" count (`npm test -- http-commands`) reports: UI commands 407, reaching a shared tool 285, desktop-only by nature 76, open 41. Earlier in this branch: 173 unmapped, then 70 open.

Closed since the table above: charts and snapshots (`get_chart`, `list_snapshots`, `load_snapshot`), analysis cache reads and writes, MusicBrainz recording credits, `list_track_prefix`, ownership (`local_ownership`, `filter_owned_for_download`, now in `crates/burrata-service/src/ownership.rs` with the desktop commands as wrappers), radio recognition and history settings (`get_release_setup`, `complete_release_setup`, `set_radio_recognition`, `get/set_radio_history_setting`), `poll_radio_station`, `identify_radio_station`, and the second agent's `update_track`, backup schedule and `enqueue_download`.

Reclassified as desktop-only by nature: the four managed-provider sign-in commands (the window opens on the machine running Burrata) and `list_assets_for_paths` and `list_asset_presence_for_paths` (they take file paths a web client never holds).

Open (41): cancel_playing_track_identification, cancel_selected_stream_analysis, choose_play_anyway_source, detect_playing_track_segment, enrich_chapters, get_browser_status, get_cached_stream_analysis, get_cached_stream_media_analysis, get_current_youtube_transcript, get_playing_track_detections, get_selected_stream_analysis, identify_playing_track, redownload_legacy_chapters, register_chapter_track, set_loudness_settings, set_playing_track_detection_enabled, start_selected_stream_analysis, start_stream_media_analysis, cancel_directory_browser_sort_availability, cancel_organize_downloads, check_downloads_page, get_directory_browser_sort_availability, get_organize_downloads, list_local_album_matches, load_browser_import, playlist_watcher_running, preview_organize_downloads, preview_unsorted_library_entries, remove_unsorted_library_entries, set_local_album_match, start_directory_browser_sort_availability, start_organize_downloads, apply_selected_asset_analysis, apply_selected_stream_analysis, connect_remote_playlist_provider, disconnect_remote_playlist_provider, find_soulseek_album_candidates, get_playback_waveform, import_onetagger_discogs, merge_recordings, preview_import_tracks.

Radio recognition on Android: recognition runs through the shared `poll_radio_station` / `identify_radio_station` tools and the shared stream capture (HLS included). The recognizer itself is the external `songrec` program found through `tools::executable`; nothing in `android-shell/` or the Android scripts bundles or builds it, so on a phone it reports "not installed" (`recognizerAvailable: false` in `get_release_setup`, shown in Settings). It needs either an Android arm64 build of the songrec CLI bundled with the app or a pure-Rust fingerprint path; neither exists yet.

### Track-row commands and the caller-visibility context

The shared tools strip host paths unless the caller is the desktop app (`ServiceCtx.caller`, `CallerScope::LocalApp`, set only by the in-process `service_tool`). With that context `get_artist_tracks`, `get_artist_top_tracks`, `get_artist_profile`, `search_playback_history`, `search_source`, `get_radio_song_track` and `list_snapshots` now run the shared code on desktop and keep local paths there; HTTP callers still never see them. Still on their own copy: `list_tracks_page` (the desktop result carries sort-availability state and a different shape, owned with the directory-browser sort work), `search_tracks` (legacy provider ids on desktop) and `browse_remote_album_tracks` / `load_snapshot` (already shared).

### Playback-bound commands and the local playback guard

`LocalPlaybackGuard` (set only on the desktop app's in-process context) holds the checks that tie a call to the app's live playback: the lyrics snapshot and detection-claim authorization, the playing detection key (source generation and seek serial map to the same trackId-keyed key every caller uses, re-checked after the read or write), the streamed-media track lookup and the web-view stream candidate. The lyrics, detection, streamed-media analysis, selected-analysis and apply commands call the shared tools. `identify_playing_track` and `detect_playing_track_segment` call the shared tools when the engine plays; the web-view capture branch stays on the desktop because it records audio inside the app window.

### Own-copy rows and why

Every command whose desktop body does not call the shared service code has a reason here (the Status table counts the rows without one). Only DIALOG, WEBVIEW and STATE (window or OS state) are permanent. DIFF rows need a decision. WRAP, EMIT and PATH are not accepted reasons: those commands call the tool (EMIT: then emit the desktop event from the wrapper; PATH: the tool is caller-aware, so the desktop keeps paths).

<!-- own-copy-reasons:begin -->
| Command | Code | Reason |
|---|---|---|
| `create_backup` | DIALOG | Opens a native save dialog to choose the file, then runs the shared backup |
| `create_share_invite` | STATE | Manages this desktop app's own network-share server (settings window state); the web client is served by that server |
| `get_managed_provider_session_status` | STATE | Also records the observed provider session into the app's playback state |
| `get_network_share` | STATE | Reads this desktop app's own network-share server state; the web client is served by that server |
| `detect_playing_track_segment` | STATE | Calls the shared tool when native playback is on; with the webview player it listens through the webview's own capture, which only the desktop has |
| `get_release_setup` | STATE | Needs the desktop app handle to find the bundled tools |
| `youtube_support_check` | STATE | Desktop-owned yt-dlp manager; emits its state event to the window |
| `youtube_support_set_auto_update` | STATE | Desktop-owned yt-dlp manager; the tool strips the status path the desktop shows |
| `youtube_support_update` | STATE | Desktop-owned yt-dlp manager; streams update progress events to the window |
<!-- own-copy-reasons:end -->

### Adapted HTTP mappings and why

A mapping is pass-through when the UI's request and the tool's result are used as they are. The mappings below still reshape one side; each has a recorded reason (`http-commands-adapters.test.ts` fails for an adapted mapping without a row, and for a row whose mapping is no longer adapted). NAMES and KIND are design decisions; TRIM, UNWRAP, LIMIT, PATHS, CLIENT, PROVIDERS and CONSENT are small reshapes at the HTTP seam that stay there until the tool or the UI changes shape.

<!-- adapter-reasons:begin -->
| Command | Code | Reason |
|---|---|---|
| `apply_selected_asset_analysis` | KIND | One shared tool serves two UI commands; the adapter supplies the kind (asset or stream) and renames the id field |
| `apply_selected_stream_analysis` | KIND | One shared tool serves two UI commands; the adapter supplies the kind (asset or stream) and renames the id field |
| `browse_directory_browser` | PATHS | A server never returns host paths: folder roots and files are identified by id and root-relative path, and the UI's `path` is filled from that |
| `cancel_selected_asset_analysis` | KIND | One shared tool serves two UI commands; the adapter supplies the kind (asset or stream) and renames the id field |
| `cancel_selected_stream_analysis` | KIND | One shared tool serves two UI commands; the adapter supplies the kind (asset or stream) and renames the id field |
| `catalog_artist_corroborate` | TRIM | The tool schema is strict; the app's release or seed object carries extra fields (artwork URLs, identity links) that are dropped (the tool also wraps the tracks, which the UI reads as an array) |
| `detect_playing_track_segment` | KIND | The playing-track commands carry a stale-result guard (generation, seek serial, capture id) that only the desktop playback uses; the tool takes the track id (and the enabled flag) |
| `enrich_search_result` | NAMES | The app's row carries host file fields and artwork; only the id and the visible names (title, artist, album, version, duration) go to the server, so no local path leaves the device (the adapter and `dual-path.test.ts` pin this) |
| `get_analysis_status` | LIMIT | The app asks for the whole list; the tool pages (the adapter asks for the largest page) and wraps it in `{items}` |
| `get_autotag_jobs` | LIMIT | The app asks for the whole list; the tool pages (the adapter asks for the largest page) and wraps it in `{items}` |
| `get_cached_track_album` | NAMES | The app's row carries host file fields and artwork; only the id and the visible names (title, artist, album, version, duration) go to the server, so no local path leaves the device (the adapter and `dual-path.test.ts` pin this) |
| `get_current_track_lyrics` | TRIM | The tool schema is strict and the app's request carries extra fields (the shown track's file path and detection claim); only the lyrics fields are sent |
| `get_lastfm_top_track_artwork` | NAMES | The app's row carries host file fields and artwork; only the id and the visible names (title, artist, album, version, duration) go to the server, so no local path leaves the device (the adapter and `dual-path.test.ts` pin this) |
| `get_local_waveform_analysis` | TRIM | The tool takes fewer fields than the app sends (page size, expected hash and bin count, gap seconds); the app's own extras are dropped |
| `get_playing_track_detections` | KIND | The playing-track commands carry a stale-result guard (generation, seek serial, capture id) that only the desktop playback uses; the tool takes the track id (and the enabled flag) |
| `get_release_editions` | TRIM | The tool schema is strict; the app's release or seed object carries extra fields (artwork URLs, identity links) that are dropped (the tool also wraps the tracks, which the UI reads as an array) |
| `get_release_tracks` | TRIM | The tool schema is strict; the app's release or seed object carries extra fields (artwork URLs, identity links) that are dropped (the tool also wraps the tracks, which the UI reads as an array) |
| `get_saved_track_detections` | NAMES | The app's row carries host file fields and artwork; only the id and the visible names (title, artist, album, version, duration) go to the server, so no local path leaves the device (the adapter and `dual-path.test.ts` pin this) |
| `get_selected_asset_analysis` | KIND | One shared tool serves two UI commands; the adapter supplies the kind (asset or stream) and renames the id field |
| `get_selected_stream_analysis` | KIND | One shared tool serves two UI commands; the adapter supplies the kind (asset or stream) and renames the id field |
| `get_song_radio` | NAMES | The app's row carries host file fields and artwork; only the id and the visible names (title, artist, album, version, duration) go to the server, so no local path leaves the device (the adapter and `dual-path.test.ts` pin this) |
| `identify_radio_station` | KIND | The playing-track commands carry a stale-result guard (generation, seek serial, capture id) that only the desktop playback uses; the tool takes the track id (and the enabled flag) |
| `list_directory_browser_roots` | PATHS | A server never returns host paths: folder roots and files are identified by id and root-relative path, and the UI's `path` is filled from that |
| `lookup_media_context` | CONSENT | The web client's click is the confirmation the tool requires (`confirmed: true`) |
| `prepare_search_result_sources` | UNWRAP | The app sends a list of rows and reads back a count or an id; the tool takes ids and answers with a wrapper |
| `remember_track_album_choice` | NAMES | The app's row carries host file fields and artwork; only the id and the visible names (title, artist, album, version, duration) go to the server, so no local path leaves the device (the adapter and `dual-path.test.ts` pin this) |
| `resolve_portable_playback_candidate` | NAMES | The app's row carries host file fields and artwork; only the id and the visible names (title, artist, album, version, duration) go to the server, so no local path leaves the device (the adapter and `dual-path.test.ts` pin this) |
| `resolve_radio_song` | NAMES | The app's row carries host file fields and artwork; only the id and the visible names (title, artist, album, version, duration) go to the server, so no local path leaves the device (the adapter and `dual-path.test.ts` pin this) |
| `resolve_recording_metadata` | NAMES | The app's row carries host file fields and artwork; only the id and the visible names (title, artist, album, version, duration) go to the server, so no local path leaves the device (the adapter and `dual-path.test.ts` pin this) |
| `resolve_track_album` | NAMES | The app's row carries host file fields and artwork; only the id and the visible names (title, artist, album, version, duration) go to the server, so no local path leaves the device (the adapter and `dual-path.test.ts` pin this) |
| `search_artists` | TRIM | The tool takes fewer fields than the app sends (page size, expected hash and bin count, gap seconds); the app's own extras are dropped |
| `search_current_track_lyric_candidates` | TRIM | The tool schema is strict and the app's request carries extra fields (the shown track's file path and detection claim); only the lyrics fields are sent |
| `search_playback_history` | CLIENT | The app nests its filters under `options` and filters downloaded rows itself on the web; the adapter flattens them and caps the page |
| `search_tracks` | PROVIDERS | The app names chart providers too; the adapter keeps the sources the server searches and unwraps `{items}` |
| `select_current_track_lyric_candidate` | TRIM | The tool schema is strict and the app's request carries extra fields (the shown track's file path and detection claim); only the lyrics fields are sent |
| `set_disposition` | NAMES | The app's row carries host file fields and artwork; only the id and the visible names (title, artist, album, version, duration) go to the server, so no local path leaves the device (the adapter and `dual-path.test.ts` pin this) |
| `set_playing_track_detection_enabled` | KIND | The playing-track commands carry a stale-result guard (generation, seek serial, capture id) that only the desktop playback uses; the tool takes the track id (and the enabled flag) |
| `start_local_waveform_analysis` | TRIM | The tool takes fewer fields than the app sends (page size, expected hash and bin count, gap seconds); the app's own extras are dropped |
| `start_loudness_analysis` | TRIM | The tool takes fewer fields than the app sends (page size, expected hash and bin count, gap seconds); the app's own extras are dropped |
| `start_selected_asset_analysis` | KIND | One shared tool serves two UI commands; the adapter supplies the kind (asset or stream) and renames the id field |
| `start_selected_stream_analysis` | KIND | One shared tool serves two UI commands; the adapter supplies the kind (asset or stream) and renames the id field |
| `translate_current_track_lyrics` | TRIM | The tool schema is strict and the app's request carries extra fields (the shown track's file path and detection claim); only the lyrics fields are sent |
| `verify_spotify_album_membership` | NAMES | The app's row carries host file fields and artwork; only the id and the visible names (title, artist, album, version, duration) go to the server, so no local path leaves the device (the adapter and `dual-path.test.ts` pin this) |
<!-- adapter-reasons:end -->

## DIFF rows resolved (enqueue_download, list_tracks_page, poll_radio_station)

- `enqueue_download`: the desktop command now calls the shared `enqueue_download` tool with the app's `{request}` form and returns its `job`; the tool's destination, release-group and track-number steps run for every client.
- `list_tracks_page`: the desktop command calls `ui_list_tracks_page` (debug-only paint delay stays in the wrapper). The tool asks the host to run the sort-availability backfill through `LibraryBackfillHost` when the sort state is pending, as the desktop copy did.
- `poll_radio_station`: the tool re-checks playback before and after the poll (native engine snapshot; the app's webview player through `LocalPlaybackGuard::playback_tracking_snapshot`), refuses a poll that overlapped a playback change, and reconciles the played-radio metadata. The desktop command calls it.

## Media-server connection tools

`get_*_status`, `connect_*`, `disconnect_*`, `set_*_preferences` and `get_*_track_artwork` for `jellyfin` and `subsonic` are shared tools over `ServerLibraryHost` (the desktop commands call them). Status and artwork are read tools denied to party guests; connect/disconnect/preferences are manage tools (the password is write-only). `seed_subsonic` (native file dialog / Strawberry import) stays desktop-only.

## Media-server sessions live in the shared crate

The Subsonic/Navidrome and Jellyfin session service (sign-in, catalog refresh, browse, audio leases, the loopback audio relay, device-sync sign-ins) moved from `src-tauri/src/subsonic.rs` to `crates/burrata-service/src/media_server.rs`; the desktop and the daemon run the same code. Passwords go through `ServerSecrets`: the desktop passes `KeyringSecrets` (the legacy `org.burrata.discovery.*` keyring entries, unchanged), the daemon passes `StoreSecrets` over its credential store (OS keyring, the encrypted file store or an injected Keystore store). The daemon builds both services by default, registers them with the acquisition manager (so playback resolves their tracks), mounts their relay routes on the loopback listener, gives device sync the sign-ins, and hands the tools `MediaServers` as the `ServerLibraryHost`. A host can still inject its own through `DaemonConfig.server_library`. Tests: the moved service tests (including the mock Jellyfin refresh/play flow and the unsaved-id resolution) run in burrata-service; `media_server_tools.rs` covers the daemon default and the fake host. The desktop-only part left in src-tauri is `KeyringSecrets`, the Strawberry file dialog (`seed_subsonic`) and the cover-art cache (`cache_server_track_artwork`; its end-to-end assertion was dropped from the moved Jellyfin test because it needs the app context).

## Blocking work and the async workers

Handlers read SQLite and the filesystem inline, and a daemon on a small runtime (Android runs two workers) stops
accepting connections while a worker is blocked in a big query. Policy:

- `handlers::call` (the one entry for every migrated tool, desktop and daemon) runs the whole handler on a
  blocking-pool thread and drives its awaits there (`Handle::block_on`). Network and timer waits inside the handler
  are still driven by the runtime. No per-handler routing is needed, so a new handler cannot forget it.
- Code that is not a handler and does store work in an async fn (the device sync exchange, the daemon's stream and
  artwork routes) uses `spawn_blocking` / `on_store` itself. Threshold: anything that scans or pages a table,
  writes a batch, or touches a file larger than a few KB. A single-row read or settings read in such code may stay
  inline.
- The daemon's own token store is an in-memory map with a small file write; it stays inline.
- Task-locals do not cross to the blocking thread, so `handlers::call` carries the device-sync caller itself and a host registers its own with `handlers::register_task_context` (the daemon registers the party caller).
- Test: `a_two_worker_daemon_accepts_new_connections_during_a_large_sync` (crates/burrata-daemon/tests/device_sync.rs)
  runs a 4,800 entry sync with two clients listing the whole library, searching and estimating a backup, and
  requires fresh TLS connections to be answered in under 2 s.

First sync: the exchange runs in batches of 500, each its own call (so the per-call timeout applies to a batch, not
the whole sync; the sync's own client allows a batch 5 minutes, since a batch can queue behind the peer's other exchange) and each batch's progress is saved. Confirming a new link waits up to 20 s for the first sync, then
returns `syncing: true` and the background loop carries on at once. The status carries `syncing` per peer
(`received`, `sent`, `rounds`), and the device sync settings show it ("Syncing: 1,500 received, 500 sent").
