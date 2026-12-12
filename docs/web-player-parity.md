# Web player parity (item 74)

In web mode (browser to `burrata-daemon`) the UI runs commands through `src/lib/http-transport.ts`. A command runs on the web only when it is mapped in `src/lib/http-commands.ts` / `src/lib/http-commands-parity.ts` (to a registry tool in `crates/burrata-service/data/commands.json`), answered in the browser, or answered with an empty result. Anything else throws `UNSUPPORTED_ON_WEB`, and `transport.supports(command)` is false so the control is hidden.

`src/lib/http-commands.test.ts` now enumerates every Tauri command the UI names as a string literal and fails on any that is neither supported on the web nor in `DESKTOP_ONLY_COMMANDS`. A new UI command therefore has to be mapped or declared desktop-only with a reason, in `src/lib/http-commands-parity.ts`.

## Counts

- Newly mapped to a registry tool: **121** (70 unchanged shape, 51 with an argument or result adapter).
- Answered in the browser (no request): `cache_artwork`, `export_portable_playlist` and `export_current_track_lyrics_text` (browser downloads), `save_settings` (sends only the changed keys through `update_settings`).
- Answered with an empty result: `cache_asset_artwork`, `cancel_playback_resolution`, `cancel_remote_read`.
- New registry tools: 3 (`notes_album_summaries` read, guest-denied; `get_library_track_membership` read; `append_playlist_entries` control). Registry after merging party mode: 347 (read 172, control 98, manage 77).
- Existing lyrics tools (`get_lyrics`, `search_lyric_candidates`, `select_lyric_candidate`, `translate_lyrics`, `export_lyrics`) gained an optional `visibleTrack` argument so a web client can name the track it plays; without it they follow native playback as before. The server ignores any file path or live-detection claim in `visibleTrack` and takes the file from the saved track of that id. Embedding lyrics into a file still needs the track the server plays.
- Desktop-only, hidden or refused in web mode: **137**; not done (listed with reasons): **68**.

## Mapped commands

| UI command | Registry tool | Adaptation |
|---|---|---|
| `accept_enrichment_suggestion` | `accept_enrichment_suggestion` | none |
| `add_managed_slskd_share` | `add_managed_slskd_share` | none |
| `browse_soulseek_directory` | `browse_soulseek_directory` | none |
| `browse_youtube_channel_videos` | `browse_youtube_channel_videos` | none |
| `cancel_backup_job` | `cancel_backup_job` | none |
| `cancel_loudness_analysis` | `cancel_loudness_analysis` | none |
| `cancel_remote_playlist_import` | `cancel_remote_playlist_import` | none |
| `cancel_slskd_search` | `cancel_slskd_search` | none |
| `check_library_files` | `check_library_files` | none |
| `clear_playback_diagnostics` | `clear_playback_diagnostics` | none |
| `control_download_watch` | `control_download_watch` | none |
| `dismiss_enrichment_suggestion` | `dismiss_enrichment_suggestion` | none |
| `enrich_youtube_track` | `enrich_youtube_track` | none |
| `estimate_backup` | `estimate_backup` | none |
| `export_mp3` | `export_mp3` | none |
| `get_artist_overrides` | `get_artist_overrides` | none |
| `get_history_mirror_options` | `get_history_mirror_options` | none |
| `get_library_track_membership` | `get_library_track_membership` | none |
| `get_loudness_analysis_status` | `get_loudness_analysis_status` | none |
| `get_managed_provider_session_status` | `get_managed_provider_session_status` | none |
| `get_managed_slskd_download_settings` | `get_managed_slskd_download_settings` | none |
| `get_playback_diagnostics_status` | `get_playback_diagnostics_status` | none |
| `get_playlist_enrichment_status` | `get_playlist_enrichment_status` | none |
| `get_playlist_mirror_options` | `get_playlist_mirror_options` | none |
| `get_playlist_preferences` | `get_playlist_preferences` | none |
| `get_radio_playlist_option` | `get_radio_playlist_option` | none |
| `get_radio_song_track` | `get_radio_song_track` | none |
| `get_relocate_assets_undo` | `get_relocate_assets_undo` | none |
| `get_remote_playlist_import_job` | `get_remote_playlist_import_job` | none |
| `get_slskd_search` | `get_slskd_search` | none |
| `get_slskd_shares` | `get_slskd_shares` | none |
| `import_remote_playlists` | `import_remote_playlists` | none |
| `list_browser_imports` | `list_browser_imports` | none |
| `list_radio_playlist_targets` | `list_radio_playlist_targets` | none |
| `list_track_files` | `list_track_files` | none |
| `locate_missing_track_file` | `locate_missing_track_file` | none |
| `notes_album_summaries` | `notes_album_summaries` | none |
| `place_imported_playlist_items` | `place_imported_playlist_items` | none |
| `preview_collection_import` | `preview_collection_import` | none |
| `preview_history_playlist_export` | `preview_history_playlist_export` | none |
| `preview_portable_playlist_export` | `preview_portable_playlist_export` | none |
| `preview_relocate_assets` | `preview_relocate_assets` | none |
| `relocate_assets` | `relocate_assets` | none |
| `remove_managed_slskd_share` | `remove_managed_slskd_share` | none |
| `remove_missing_track_file_record` | `remove_missing_track_file_record` | none |
| `repair_download_source_tags` | `repair_download_source_tags` | none |
| `repair_soulseek_metadata` | `repair_soulseek_metadata` | none |
| `repair_spotify_durations_public` | `repair_spotify_durations_public` | none |
| `rescan_slskd_shares` | `rescan_slskd_shares` | none |
| `restore_collection` | `restore_collection` | none |
| `resume_playlist_mirror` | `resume_playlist_mirror` | none |
| `retry_import_failures` | `retry_import_failures` | none |
| `save_managed_slskd_download_settings` | `save_managed_slskd_download_settings` | none |
| `save_playlist_hierarchy` | `save_playlist_hierarchy` | none |
| `search_remote_playlist_writeback_candidates` | `search_remote_playlist_writeback_candidates` | none |
| `set_artist_override` | `set_artist_override` | none |
| `set_favorites_playlist` | `set_favorites_playlist` | none |
| `set_history_mirror_options` | `set_history_mirror_options` | none |
| `set_playback_diagnostics_enabled` | `set_playback_diagnostics_enabled` | none |
| `set_playlist_enrichment_enabled` | `set_playlist_enrichment_enabled` | none |
| `set_playlist_mirror_options` | `set_playlist_mirror_options` | none |
| `set_playlist_shortcut` | `set_playlist_shortcut` | none |
| `set_playlist_shortcut_binding` | `set_playlist_shortcut_binding` | none |
| `set_preferred_track_file` | `set_preferred_track_file` | none |
| `set_radio_playlist_option` | `set_radio_playlist_option` | none |
| `set_remote_playlist_write_sync_enabled` | `set_remote_playlist_write_sync_enabled` | none |
| `test_connections` | `test_connections` | none |
| `undo_enrichment` | `undo_enrichment` | none |
| `undo_relocate_assets` | `undo_relocate_assets` | none |
| `update_track_bookmark` | `update_track_bookmark` | none |
| `add_custom_radio_station` | `add_custom_radio_station` | result {stations} -> array |
| `add_radio_station` | `add_radio_station` | result {stations} -> array |
| `add_to_collection` | `add_tracks_to_playlist` | -> add_tracks_to_playlist (skips tracks already in the playlist) |
| `append_playlist_entries` | `append_playlist_entries` | NEW tool (repeats allowed) |
| `browse_remote_album_tracks` | `get_remote_album_tracks` | -> get_remote_album_tracks |
| `browse_remote_artist` | `get_remote_artist` | -> get_remote_artist |
| `browse_remote_artist_tracks` | `browse_remote_artist_tracks` | requestId dropped |
| `browse_remote_playlist` | `get_remote_playlist` | -> get_remote_playlist |
| `cancel_local_waveform_analysis` | `cancel_waveform_analysis` | -> cancel_waveform_analysis |
| `cancel_public_spotify_duration_repair` | `cancel_public_spotify_duration_repair` | {cancelled} -> boolean |
| `cancel_selected_asset_analysis` | `cancel_selected_analysis` | kind asset |
| `create_backup` | `create_backup` | options.includeMedia; owner (manage) |
| `create_track_bookmark` | `create_track_bookmark` | trackId from the track; manage tier |
| `delete_track_bookmark` | `delete_track_bookmark` | result {deleted} -> boolean |
| `edit_radio_station_url` | `edit_radio_station_url` | result {stations} -> array |
| `get_active_backup_job` | `get_backup_job` | get_backup_job without jobId; {job} -> job |
| `get_backup_job` | `get_backup_job` | {job} -> job |
| `get_chart_memberships` | `get_chart_memberships` | result {memberships} -> array |
| `get_current_track_lyrics` | `get_lyrics` | visibleTrack names the track the browser plays; file path and detection claim dropped |
| `get_local_waveform_analysis` | `get_waveform_analysis` | {cached:false} -> null |
| `get_local_waveform_analysis_status` | `get_waveform_analysis` | -> get_waveform_analysis by jobId |
| `get_selected_asset_analysis` | `get_selected_analysis` | kind asset |
| `get_song_radio` | `get_song_radio` | trackId from the track; persist dropped |
| `list_deleted_collections` | `list_deleted_collections` | argument names or result shape adapted |
| `list_download_watches` | `list_download_watches` | {items} -> array |
| `list_enrichment_suggestions` | `list_enrichment_suggestions` | status -> state |
| `list_remote_playlist_bindings` | `list_remote_playlist_bindings` | argument names or result shape adapted |
| `list_remote_playlists` | `list_remote_playlists` | requestId dropped |
| `list_track_bookmarks` | `list_track_bookmarks` | trackId from the track, page 100, items array |
| `prepare_download_match_identity` | `prepare_download_match_identity` | trackId from the track |
| `public_spotify_duration_repair_running` | `public_spotify_duration_repair_running` | {running} -> boolean |
| `queue_download_watch` | `queue_download_watch` | request.track -> trackId |
| `remove_missing_downloads` | `remove_missing_downloads` | {removed} -> count |
| `remove_radio_station` | `remove_radio_station` | result {stations} -> array |
| `rename_radio_station` | `rename_radio_station` | result {stations} -> array |
| `render_history_playlist_export` | `render_history_playlist_export` | {fileName,text} -> text |
| `render_portable_playlist_export` | `render_portable_playlist_export` | {fileName,text} -> text |
| `resolve_portable_playback_candidate` | `resolve_portable_playback_candidate` | trackId from the track; {candidate} -> candidate |
| `search_current_track_lyric_candidates` | `search_lyric_candidates` | visibleTrack |
| `select_current_track_lyric_candidate` | `select_lyric_candidate` | visibleTrack |
| `start_local_waveform_analysis` | `start_waveform_analysis` | -> start_waveform_analysis; {jobId} -> jobId |
| `start_loudness_analysis` | `start_loudness_analysis` | {jobId} -> jobId |
| `start_selected_asset_analysis` | `start_selected_analysis` | kind asset |
| `start_slskd_search` | `start_slskd_search` | {searchId} -> {id} |
| `translate_current_track_lyrics` | `translate_lyrics` | visibleTrack; lines dropped (the server reloads the lyrics and checks sourceHash) |
| `youtube_support_check` | `check_youtube_support_update` |  |
| `youtube_support_diagnose` | `diagnose_youtube_support` | owner read |
| `youtube_support_rollback` | `rollback_youtube_support` | owner (manage) |
| `youtube_support_set_auto_update` | `set_youtube_support_auto_update` | owner (manage) |
| `youtube_support_status` | `get_youtube_support_status` | owner read |
| `youtube_support_update` | `update_youtube_support` | operationId dropped; owner (manage) |

## Desktop-only (control hidden or disabled in web mode)

### Native file or folder dialogs (17)

`apply_local_audio_import`, `choose_backup_restore_root`, `choose_backup_schedule_destination`, `choose_directory_browser_root`, `choose_music_directory`, `export_backup_settings`, `export_playback_diagnostics`, `import_local_file`, `import_local_playlist`, `inspect_backup`, `inspect_backup_settings`, `pick_directory`, `pick_import_audio_sources`, `preview_local_audio_import`, `read_cached_artwork_display`, `save_current_track_lyrics_to_file`, `scan_local_playlists`

### Operating system integration (11)

`consume_import_drop`, `create_youtube_handoff_pairing_code`, `get_mpv_status`, `migrate_native_playback`, `open_in_file_manager`, `open_in_mpv`, `register_browser_host`, `seed_subsonic`, `set_now_playing_fullscreen`, `take_launch_spotify_link`, `unregister_browser_host`

### Test and automation hooks of the desktop app (12)

`automation_identify_complete`, `automation_layout_complete`, `automation_playback_complete`, `automation_playback_state`, `automation_player_panel_complete`, `automation_queued_playback_update`, `automation_search_controls_complete`, `automation_search_ui_complete`, `automation_ui_navigation_complete`, `get_automation_status`, `set_automation_frontend_ready`, `set_automation_permissions`

### Desktop remote mode plumbing (a browser is already a remote client) (13)

`remote_audio_control`, `remote_audio_load`, `remote_audio_preload`, `remote_events_close`, `remote_events_open`, `remote_forget`, `remote_http`, `remote_pair`, `remote_parse_pairing`, `remote_probe_fingerprint`, `remote_proxy_base`, `remote_set_enabled`, `remote_status`

### Destructive or local-only (the server refuses them from the network) (17)

`ack_backup_frontend_preferences`, `ack_backup_playback_restore`, `ack_factory_reset`, `apply_backup_settings`, `clear_playback_history`, `factory_reset`, `get_backup_frontend_preferences`, `get_backup_playback_restore`, `get_factory_reset_status`, `get_restore_work_policy`, `preview_restored_playlist_sync`, `reset_application_settings`, `restore_backup`, `resume_reviewed_restored_playlist_sync`, `review_restored_automatic_work`, `set_network_share`, `submit_backup_checkpoint`

### Desktop playback, capture and live recognition (29)

`cancel_playing_track_identification`, `cancel_selected_stream_analysis`, `choose_play_anyway_source`, `confirm_managed_provider_account`, `detect_playing_track_segment`, `enrich_chapters`, `get_browser_status`, `get_cached_stream_analysis`, `get_cached_stream_media_analysis`, `get_current_youtube_transcript`, `get_musicbrainz_recording_credits`, `get_playing_track_detections`, `get_radio_history_setting`, `get_saved_track_detections`, `get_selected_stream_analysis`, `identify_playing_track`, `identify_radio_station`, `poll_radio_station`, `redownload_legacy_chapters`, `register_chapter_track`, `set_loudness_settings`, `set_playing_track_detection_enabled`, `set_radio_history_setting`, `set_radio_recognition`, `start_managed_provider_background`, `start_managed_provider_login`, `start_selected_stream_analysis`, `start_stream_media_analysis`, `stop_managed_provider_session`

### Local library and folder management (host paths) (32)

`add_directory_browser_root`, `cancel_directory_browser_scan`, `cancel_directory_browser_sort_availability`, `cancel_organize_downloads`, `check_downloads_page`, `complete_release_setup`, `get_chart`, `get_directory_browser_scan`, `get_directory_browser_sort_availability`, `get_organize_downloads`, `get_release_setup`, `list_artist_local_assets_page`, `list_asset_presence_for_paths`, `list_assets_for_paths`, `list_local_album_matches`, `list_release_owned_tracks`, `list_snapshots`, `list_track_prefix`, `load_browser_import`, `load_snapshot`, `local_ownership`, `playlist_watcher_running`, `preview_organize_downloads`, `preview_unsorted_library_entries`, `read_analysis_cache_record`, `remove_directory_browser_root`, `remove_unsorted_library_entries`, `set_local_album_match`, `start_directory_browser_scan`, `start_directory_browser_sort_availability`, `start_organize_downloads`, `write_analysis_cache_record`

Controls hidden with `supports(...)` in this change: "Show file" / "Show local file" (`open_in_file_manager`), "Locate file" (`pick_import_audio_sources`), "Relink moved folder" (`pick_directory`), music folder "Choose..." (`choose_music_directory`), and the audio file/folder pickers of Import (`pick_import_audio_sources`). Other desktop-only commands are only reached from screens the web shell never shows (they are gated by `desktop()`).

## Not done

### Called through partyTool(), which reaches the tools directly on the web (6)

`get_party`, `party_block_guest`, `party_end`, `party_remove_queue_item`, `party_start`, `set_party_settings`

### Not done: a registry tool exists but its request or result shape differs from the app command (21)

| Command | Reason |
|---|---|
| `apply_autotag_review` | tool requires fieldKeys; the app passes an optional list. Autotag review UI is desktop-first. |
| `apply_portable_playlist_import` | import takes the playlist text and review ids; needs a text upload control (file upload not in scope). |
| `apply_selected_asset_analysis` | tool apply_selected_analysis takes id+fields+policies; the app sends a selection object. Needs an adapter. |
| `apply_selected_stream_analysis` | stream analysis needs native playback on the server. |
| `enqueue_download` | a browser has no download folder: web downloads go to the server through the server-downloads panel (`enqueue_download` with destination server, already wired). |
| `enrich_import_track` | tool takes trackId; result shape unverified. |
| `get_autotag_jobs` | tool exists; request or result shape not verified against the UI call site |
| `get_backup_schedule` | schedule_json carries a host destination folder; the schedule UI is a desktop folder picker. Owner backup creation is mapped; scheduling is not. |
| `preview_backup_restore` | restore stays on the desktop (local-only). |
| `preview_portable_playlist_import` | same: the import flow needs a text or file input. |
| `retry_autotag` | tool answers {queued}; the app reads a boolean. Autotag UI is desktop-first. |
| `review_autotag_candidate` | tool answers {job}; Autotag UI is desktop-first. |
| `save_library_tracks` | tool takes ids and answers {savedCount,savedTrackIds}; the app sends tracks and reads the same fields, but search results must be cached server-side first. Not verified. |
| `search_tracks` | the app searches Beatport and Traxsource, which the tool does not offer (library, MusicBrainz, YouTube, SoundCloud, Bandcamp, Soulseek, Monochrome only). |
| `set_backup_schedule` | same as get_backup_schedule. |
| `set_import_playback_mode` | tool answers {trackId,mode}; the app reads the updated Track. |
| `update_track` | tool takes a field patch (`fields`), the app sends the whole track; needs a diff adapter. |
| `save_connections` | tool takes `settings` plus separate write-only credentials; the app sends one `update` object. Needs a verified adapter (credentials). |
| `apply_collection_import` | tool takes only previewId; the app also sends the destination, duplicate policy, folder and section. |
| `request_browser_import` | tool answers {requestId,status}; the app reads a string. |
| `get_analysis_status` | tool `analysis_status` is paged and shaped for agents; the app reads a plain list of job states. |

### Not done: no registry tool yet (47)

| Command | Reason |
|---|---|
| `apply_recognition_review` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `apply_remote_playlist_sync_preview` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `assess_download_candidate` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `browse_spotify_track` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `cached_spotify_artist_ref` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `catalog_artist_corroborate` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `catalog_artist_crosswalk` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `catalog_artist_suggestions` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `catalog_search_identity_links` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `catalog_search_release_links` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `catalog_search_verified_playback_links` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `connect_remote_playlist_provider` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `disconnect_remote_playlist_provider` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `enrich_search_result` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `filter_owned_for_download` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `find_soulseek_album_candidates` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `get_autotag_settings` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `get_cached_track_album` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `get_lastfm_top_track_artwork` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `get_playback_waveform` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `get_remote_playlist_sync_preview` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `import_onetagger_discogs` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `inspect_youtube_source` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `load_youtube_video_description` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `lookup_media_context` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `lookup_recording_artwork` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `match_artist_playback_sources` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `merge_recordings` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `prepare_search_result_sources` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `preview_import_tracks` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `refresh_remote_playlist_binding` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `remember_track_album_choice` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `remote_playlist_connection_status` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `remove_library_entity_save` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `resolve_artist_biography_entities` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `resolve_bandcamp_artist_alias` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `resolve_classical_work_composer` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `resolve_radio_station_artwork` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `resolve_radio_station_artwork_large` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `resolve_recording_metadata` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `resolve_track_album` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `save_autotag_settings` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `save_library_album` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `save_library_artist` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `search_remote_playlists` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `set_disposition` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |
| `verify_spotify_album_membership` | no registry tool; the logic lives in the Tauri crate (`src-tauri/src/`), not in a shared crate, so a service handler would have to duplicate or move it |

Also not mapped: `get_current_youtube_transcript` (the tool follows native playback, which a web client does not use).
